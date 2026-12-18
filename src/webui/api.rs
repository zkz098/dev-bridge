use std::convert::Infallible;
use std::time::Duration;

use axum::extract::{Extension, Path, Query, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use tokio_stream::StreamExt;
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::wrappers::errors::BroadcastStreamRecvError;

use crate::approval_queue::{ApprovalResolution, InteractiveApprovalGate};
use crate::audit::AuditFilter;
use crate::auth::AuthenticatedUser;
use crate::config::AppConfig;
use crate::state::{AppState, ConfigUpdate};
use crate::tunnel::TunnelStateKind;

/// Build the `/api/*` router for WebUI status, config, approvals, tasks, tunnel, audit, and SSE.
pub fn api_router() -> Router<AppState> {
    Router::new()
        .route("/status", get(get_status))
        .route("/config", get(get_config).put(put_config))
        .route("/approvals", get(get_approvals))
        .route("/approvals/{id}/resolve", post(resolve_approval))
        .route("/approvals/session-rules", delete(clear_session_rules))
        .route(
            "/approvals/session-rules/{idx}",
            delete(remove_session_rule),
        )
        .route("/tasks", get(get_tasks))
        .route("/tasks/{id}/kill", post(kill_task))
        .route("/tunnel", get(get_tunnel))
        .route("/tunnel/start", post(start_tunnel))
        .route("/tunnel/stop", post(stop_tunnel))
        .route("/tunnel/restart", post(restart_tunnel))
        .route("/update", get(get_update))
        .route("/update/check", post(check_update))
        .route("/update/apply", post(apply_update))
        .route("/audit", get(get_audit))
        .route("/audit/{id}/rollback", post(rollback_audit))
        .route("/logs", get(get_logs))
        .route("/events", get(events_sse))
}

#[derive(Serialize)]
struct StatusResponse {
    version: &'static str,
    auth_enabled: bool,
    user: String,
    pending_approvals: usize,
    running_tasks: usize,
    read_only: bool,
    tunnel_state: TunnelStateKind,
    config_path: Option<String>,
    storage_path: Option<String>,
}

#[derive(Serialize)]
struct ConfigResponse {
    config: AppConfig,
    tunnel_token_configured: bool,
    config_path: Option<String>,
}

#[derive(Deserialize)]
struct AuditQuery {
    limit: Option<usize>,
    tool: Option<String>,
    actor: Option<String>,
    outcome: Option<String>,
}

#[derive(Deserialize)]
struct LogsQuery {
    limit: Option<usize>,
    level: Option<String>,
}

async fn get_status(
    State(state): State<AppState>,
    Extension(user): Extension<AuthenticatedUser>,
) -> Json<StatusResponse> {
    let tunnel_state = state.tunnel.status().await.state;
    let cfg = state.config.read().await;
    let pending_approvals = match &state.approval_queue {
        Some(q) => q.pending_count().await,
        None => 0,
    };
    let running_tasks = state.tasks.running_task_count().await;

    Json(StatusResponse {
        version: env!("CARGO_PKG_VERSION"),
        auth_enabled: cfg.auth.enabled,
        user: user.email,
        pending_approvals,
        running_tasks,
        read_only: cfg.approval.read_only,
        tunnel_state,
        config_path: state.config_path.as_ref().map(|p| p.display().to_string()),
        storage_path: state.storage_path.as_ref().map(|p| p.display().to_string()),
    })
}

async fn get_config(State(state): State<AppState>) -> Json<ConfigResponse> {
    let cfg = state.config.read().await;
    let tunnel_token_configured = cfg
        .tunnel
        .token
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty());
    Json(ConfigResponse {
        config: cfg.redacted_for_api(),
        tunnel_token_configured,
        config_path: state.config_path.as_ref().map(|p| p.display().to_string()),
    })
}

async fn put_config(
    State(state): State<AppState>,
    Json(update): Json<ConfigUpdate>,
) -> impl IntoResponse {
    match state.apply_config_update(update).await {
        Ok(resp) => (
            StatusCode::OK,
            Json(serde_json::to_value(resp).unwrap_or_default()),
        )
            .into_response(),
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": err })),
        )
            .into_response(),
    }
}

async fn get_approvals(State(state): State<AppState>) -> impl IntoResponse {
    let Some(queue) = &state.approval_queue else {
        return (
            StatusCode::OK,
            Json(serde_json::json!({ "pending": [], "session_rules": [] })),
        );
    };
    let pending = queue.list_pending().await;
    let session_rules = queue.list_session_rules().await;
    (
        StatusCode::OK,
        Json(serde_json::json!({ "pending": pending, "session_rules": session_rules })),
    )
}

async fn resolve_approval(
    State(state): State<AppState>,
    Extension(user): Extension<AuthenticatedUser>,
    Path(id): Path<String>,
    Json(resolution): Json<ApprovalResolution>,
) -> impl IntoResponse {
    let Some(queue) = require_queue(&state) else {
        return (
            StatusCode::NOT_IMPLEMENTED,
            Json(serde_json::json!({ "error": "interactive approval queue disabled" })),
        )
            .into_response();
    };
    match queue.resolve(&id, resolution, &user.email).await {
        Ok(()) => (StatusCode::OK, Json(serde_json::json!({ "ok": true }))).into_response(),
        Err(err) => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

async fn clear_session_rules(State(state): State<AppState>) -> impl IntoResponse {
    if let Some(queue) = require_queue(&state) {
        queue.clear_session_rules().await;
    }
    Json(serde_json::json!({ "ok": true }))
}

async fn remove_session_rule(
    State(state): State<AppState>,
    Path(idx): Path<usize>,
) -> impl IntoResponse {
    let Some(queue) = require_queue(&state) else {
        return StatusCode::NO_CONTENT.into_response();
    };
    match queue.remove_session_rule(idx).await {
        Ok(()) => (StatusCode::OK, Json(serde_json::json!({ "ok": true }))).into_response(),
        Err(err) => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

async fn get_tasks(State(state): State<AppState>) -> impl IntoResponse {
    let tasks = state.tasks.list_tasks().await;
    Json(serde_json::json!({ "tasks": tasks }))
}

async fn kill_task(State(state): State<AppState>, Path(id): Path<String>) -> impl IntoResponse {
    match state.tasks.kill_task(&id).await {
        Ok(snap) => (StatusCode::OK, Json(serde_json::json!({ "task": snap }))).into_response(),
        Err(err) => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

async fn get_tunnel(State(state): State<AppState>) -> impl IntoResponse {
    Json(state.tunnel.status().await)
}

async fn start_tunnel(State(state): State<AppState>) -> impl IntoResponse {
    match state.tunnel.start().await {
        Ok(snap) => (
            StatusCode::OK,
            Json(serde_json::to_value(snap).unwrap_or_default()),
        )
            .into_response(),
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": err })),
        )
            .into_response(),
    }
}

async fn stop_tunnel(State(state): State<AppState>) -> impl IntoResponse {
    Json(state.tunnel.stop().await)
}

async fn restart_tunnel(State(state): State<AppState>) -> impl IntoResponse {
    match state.tunnel.restart().await {
        Ok(snap) => (
            StatusCode::OK,
            Json(serde_json::to_value(snap).unwrap_or_default()),
        )
            .into_response(),
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": err })),
        )
            .into_response(),
    }
}

async fn get_update(State(state): State<AppState>) -> impl IntoResponse {
    Json(state.updater.status().await)
}

async fn check_update(State(state): State<AppState>) -> impl IntoResponse {
    match state.updater.check().await {
        Ok(snap) => (
            StatusCode::OK,
            Json(serde_json::to_value(snap).unwrap_or_default()),
        )
            .into_response(),
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": err })),
        )
            .into_response(),
    }
}

async fn apply_update(State(state): State<AppState>) -> impl IntoResponse {
    match state.updater.start_apply_background().await {
        Ok(snap) => (
            StatusCode::ACCEPTED,
            Json(serde_json::to_value(snap).unwrap_or_default()),
        )
            .into_response(),
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": err })),
        )
            .into_response(),
    }
}

async fn get_audit(
    State(state): State<AppState>,
    Query(query): Query<AuditQuery>,
) -> impl IntoResponse {
    let limit = query.limit.unwrap_or(100).clamp(1, 500);
    let entries = state
        .audit
        .query(AuditFilter {
            limit,
            tool: query.tool,
            actor: query.actor,
            outcome: query.outcome,
        })
        .await;
    Json(serde_json::json!({ "entries": entries }))
}

async fn rollback_audit(
    State(state): State<AppState>,
    Extension(user): Extension<AuthenticatedUser>,
    Path(id): Path<String>,
) -> impl IntoResponse {
    let started = std::time::Instant::now();
    let sandbox = state.sandbox.read().await.clone();
    match state.rollback.rollback(&id, &sandbox).await {
        Ok(res) => {
            state.audit.mark_rolled_back(&id).await;
            state
                .audit
                .record(crate::audit::AuditEntry {
                    timestamp: chrono::Utc::now(),
                    actor: user.email,
                    tool: "webui_rollback".to_string(),
                    summary: format!(
                        "{} (restored {}, removed {})",
                        res.tool,
                        res.restored.len(),
                        res.removed.len()
                    ),
                    outcome: "ok".to_string(),
                    duration_ms: started.elapsed().as_millis() as u64,
                    rollback_id: None,
                    rolled_back: false,
                })
                .await;
            (
                StatusCode::OK,
                Json(serde_json::to_value(res).unwrap_or_default()),
            )
                .into_response()
        }
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": err })),
        )
            .into_response(),
    }
}

async fn get_logs(
    State(state): State<AppState>,
    Query(query): Query<LogsQuery>,
) -> impl IntoResponse {
    let limit = query.limit.unwrap_or(200).clamp(1, 1000);
    let min_level = query
        .level
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("ALL"));
    let entries = state.logs.recent(limit, min_level);
    Json(serde_json::json!({ "entries": entries }))
}

async fn events_sse(
    State(state): State<AppState>,
) -> Sse<impl tokio_stream::Stream<Item = Result<Event, Infallible>>> {
    let rx = state
        .approval_queue
        .as_ref()
        .map(|q| q.subscribe())
        .unwrap_or_else(|| {
            let (tx, rx) = tokio::sync::broadcast::channel(1);
            drop(tx);
            rx
        });

    let stream = BroadcastStream::new(rx).filter_map(|msg| match msg {
        Ok(event) => serde_json::to_string(&event)
            .ok()
            .map(|data| Ok(Event::default().event("approval").data(data))),
        Err(BroadcastStreamRecvError::Lagged(_)) => {
            Some(Ok(Event::default().event("resync").data("{}")))
        }
    });

    Sse::new(stream).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(15))
            .text("ping"),
    )
}

fn require_queue(state: &AppState) -> Option<&InteractiveApprovalGate> {
    state.approval_queue.as_deref()
}
