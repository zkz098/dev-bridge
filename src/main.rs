use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Result;
use axum::response::Redirect;
use axum::routing::get;
use axum::{Json, Router, middleware};
use clap::Parser;
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use serde_json::json;
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};

use dev_bridge::auth::{CfAccessVerifier, cf_access_middleware, host_check_middleware};
use dev_bridge::config::AppConfig;
use dev_bridge::state::AppState;
use dev_bridge::tools::DevBridgeServer;
use dev_bridge::webui::{api, assets};

/// CLI arguments for `dev-bridge`.
#[derive(Debug, Parser)]
#[command(name = "dev-bridge", version, about)]
struct Cli {
    /// Optional path to a TOML configuration file.
    #[arg(long, env = "DEV_BRIDGE_CONFIG")]
    config: Option<PathBuf>,

    /// Bind address (default from config or 127.0.0.1:8787).
    #[arg(long, env = "DEV_BRIDGE_BIND")]
    bind: Option<SocketAddr>,

    /// Allowed workspace directory (repeatable).
    #[arg(
        long = "workspace",
        env = "DEV_BRIDGE_WORKSPACES",
        value_delimiter = ','
    )]
    workspaces: Vec<PathBuf>,

    /// Additional allowed HTTP Host headers (repeatable, e.g. mcp.example.com).
    #[arg(
        long = "allowed-host",
        env = "DEV_BRIDGE_ALLOWED_HOSTS",
        value_delimiter = ','
    )]
    allowed_hosts: Vec<String>,

    /// Disable Cloudflare Access JWT verification (local testing ONLY).
    #[arg(long)]
    no_auth: bool,

    /// Cloudflare Access team domain (e.g. myteam.cloudflareaccess.com).
    #[arg(long, env = "CF_ACCESS_TEAM_DOMAIN")]
    cf_team_domain: Option<String>,

    /// Cloudflare Access application Audience (AUD) tag for `/mcp`.
    #[arg(long, env = "CF_ACCESS_AUD")]
    cf_aud: Option<String>,

    /// Optional separate Cloudflare Access AUD tag for `/ui` and `/api`.
    #[arg(long, env = "CF_ACCESS_UI_AUD")]
    ui_cf_aud: Option<String>,

    /// Cloudflare Tunnel token for built-in managed `cloudflared`.
    #[arg(long, env = "CLOUDFLARE_TUNNEL_TOKEN")]
    tunnel_token: Option<String>,

    /// Auto-start the built-in Cloudflare Tunnel supervisor on startup.
    #[arg(long, env = "DEV_BRIDGE_TUNNEL_ENABLE")]
    tunnel_enable: bool,
}

#[tokio::main]
async fn main() -> Result<()> {
    init_tracing();
    let cli = Cli::parse();
    let config = load_and_merge_config(&cli)?;
    config.validate()?;

    let mcp_verifier = Arc::new(CfAccessVerifier::from_config(&config.auth)?);
    let ui_verifier = Arc::new(CfAccessVerifier::from_config_for_ui(&config.auth)?);
    let state = AppState::with_interactive_gate(config.clone(), cli.config.clone())?;
    let ct = CancellationToken::new();

    if config.tunnel.enabled
        && let Err(err) = state.tunnel.start().await
    {
        warn!(error = %err, "failed to auto-start managed cloudflared tunnel");
    }

    let app = build_router(
        &config,
        state.clone(),
        mcp_verifier,
        ui_verifier,
        ct.clone(),
    );
    let listener = tokio::net::TcpListener::bind(config.bind_addr).await?;
    info!(
        bind = %config.bind_addr,
        auth_enabled = config.auth.enabled,
        stateless_mcp = config.stateless_mcp,
        tunnel_enabled = config.tunnel.enabled,
        workspaces = ?config.workspaces,
        "dev-bridge listening (MCP at /mcp, WebUI at /ui/)"
    );

    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal(ct, state))
        .await?;
    Ok(())
}

fn init_tracing() {
    tracing_subscriber::registry()
        .with(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "dev_bridge=info,rmcp=info,tower_http=info".into()),
        )
        .with(tracing_subscriber::fmt::layer())
        .init();
}

fn load_and_merge_config(cli: &Cli) -> Result<AppConfig> {
    let mut cfg = AppConfig::from_optional_file(cli.config.as_deref())?;
    if let Some(bind) = cli.bind {
        cfg.bind_addr = bind;
    }
    if !cli.workspaces.is_empty() {
        cfg.workspaces = cli.workspaces.clone();
    }
    for host in &cli.allowed_hosts {
        if !host.trim().is_empty() && !cfg.allowed_hosts.contains(host) {
            cfg.allowed_hosts.push(host.clone());
        }
    }
    if cli.no_auth {
        cfg.auth.enabled = false;
    }
    if let Some(domain) = &cli.cf_team_domain {
        cfg.auth.cf_team_domain = Some(domain.clone());
    }
    if let Some(aud) = &cli.cf_aud {
        cfg.auth.cf_aud = Some(aud.clone());
    }
    if let Some(ui_aud) = &cli.ui_cf_aud {
        cfg.auth.ui_cf_aud = Some(ui_aud.clone());
    }
    if let Some(token) = &cli.tunnel_token
        && !token.trim().is_empty()
    {
        cfg.tunnel.token = Some(token.trim().to_string());
    }
    if cli.tunnel_enable {
        cfg.tunnel.enabled = true;
    }
    Ok(cfg)
}

fn build_router(
    config: &AppConfig,
    state: AppState,
    mcp_verifier: Arc<CfAccessVerifier>,
    ui_verifier: Arc<CfAccessVerifier>,
    ct: CancellationToken,
) -> Router {
    let mut mcp_cfg = StreamableHttpServerConfig::default();
    mcp_cfg.legacy_session_mode = !config.stateless_mcp;
    mcp_cfg.cancellation_token = ct;
    // Dynamic Host validation is enforced globally via `host_check_middleware` so WebUI updates take effect live.
    mcp_cfg = mcp_cfg.disable_allowed_hosts();

    let mcp_state = state.clone();
    let mcp_service = StreamableHttpService::new(
        move || Ok(DevBridgeServer::new(mcp_state.clone())),
        LocalSessionManager::default().into(),
        mcp_cfg,
    );

    let protected_mcp = Router::new().nest_service("/mcp", mcp_service).route_layer(
        middleware::from_fn_with_state(mcp_verifier, cf_access_middleware),
    );

    let protected_ui = Router::new()
        .nest("/api", api::api_router().with_state(state.clone()))
        .route("/ui", get(assets::ui_redirect))
        .route("/ui/", get(assets::ui_index))
        .route("/ui/{*path}", get(assets::ui_asset))
        .route_layer(middleware::from_fn_with_state(
            ui_verifier,
            cf_access_middleware,
        ));

    Router::new()
        .route("/", get(|| async { Redirect::temporary("/ui/") }))
        .route("/health", get(health_handler))
        .merge(protected_mcp)
        .merge(protected_ui)
        .layer(middleware::from_fn_with_state(
            state.config,
            host_check_middleware,
        ))
}

async fn health_handler() -> Json<serde_json::Value> {
    Json(json!({
        "status": "ok",
        "service": "dev-bridge",
        "version": env!("CARGO_PKG_VERSION"),
    }))
}

async fn shutdown_signal(ct: CancellationToken, state: AppState) {
    let _ = tokio::signal::ctrl_c().await;
    info!("received Ctrl+C, shutting down gracefully");
    let _ = state.tunnel.stop().await;
    ct.cancel();
}
