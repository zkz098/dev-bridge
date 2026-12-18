use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::{Mutex, RwLock, broadcast, oneshot};
use tracing::{info, warn};
use uuid::Uuid;

use crate::approval::{ApprovalAction, ApprovalDecision, ApprovalGate, ApprovalRequest};
use crate::command_policy::{
    CommandPolicyOutcome, ParsedCommandAnalysis, analyze_shell_command,
    evaluate_shell_policy_with_analysis, matches_session_command_prefix_with_analysis,
};
use crate::config::{AppConfig, ApprovalConfig, ApprovalMode};

/// Session-scoped approval rule added when a reviewer clicks "Approve for Session".
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum SessionRule {
    /// Approve all requests of a given action type for this session.
    Action(ApprovalAction),
    /// Approve `run_command` requests whose trimmed command starts with this prefix.
    CommandPrefix(String),
}

/// Public snapshot of a pending approval request shown in the WebUI.
#[derive(Debug, Clone, Serialize)]
pub struct PendingApprovalView {
    pub id: String,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub request: ApprovalRequest,
    pub suggested_rule: Option<String>,
}

/// Decision kind submitted from the WebUI.
#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ResolutionKind {
    ApproveOnce,
    ApproveSession,
    Deny,
}

/// Payload submitted to resolve a pending approval request.
#[derive(Debug, Clone, Deserialize)]
pub struct ApprovalResolution {
    pub decision: ResolutionKind,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub session_rule: Option<String>,
}

/// Real-time SSE event broadcast when the approval queue changes.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ApprovalEvent {
    Requested {
        approval: PendingApprovalView,
    },
    Resolved {
        id: String,
        outcome: String,
        reviewer: String,
    },
    Expired {
        id: String,
    },
    RulesChanged,
}

/// Errors returned when resolving or removing approval queue entries.
#[derive(Debug, Error)]
pub enum ApprovalQueueError {
    #[error("pending approval `{0}` not found or already resolved")]
    NotFound(String),
    #[error("session rule index {0} out of bounds")]
    RuleNotFound(usize),
}

struct PendingEntry {
    view: PendingApprovalView,
    responder: oneshot::Sender<ApprovalDecision>,
}

/// Tiered, interactive [`ApprovalGate`] backed by live [`AppConfig`] and WebUI resolution.
pub struct InteractiveApprovalGate {
    config: Arc<RwLock<AppConfig>>,
    pending: Mutex<HashMap<String, PendingEntry>>,
    session_rules: RwLock<Vec<SessionRule>>,
    events: broadcast::Sender<ApprovalEvent>,
}

impl InteractiveApprovalGate {
    /// Construct a new interactive approval gate reading live policy from `config`.
    pub fn new(config: Arc<RwLock<AppConfig>>) -> Self {
        let (events, _) = broadcast::channel(128);
        Self {
            config,
            pending: Mutex::new(HashMap::new()),
            session_rules: RwLock::new(Vec::new()),
            events,
        }
    }

    /// Subscribe to real-time approval queue events for WebUI SSE streaming.
    pub fn subscribe(&self) -> broadcast::Receiver<ApprovalEvent> {
        self.events.subscribe()
    }

    /// Return the number of currently pending approval requests without cloning views.
    pub async fn pending_count(&self) -> usize {
        self.pending.lock().await.len()
    }

    /// List currently pending approval requests sorted oldest-first.
    pub async fn list_pending(&self) -> Vec<PendingApprovalView> {
        let guard = self.pending.lock().await;
        let mut items: Vec<PendingApprovalView> =
            guard.values().map(|entry| entry.view.clone()).collect();
        items.sort_by_key(|item| item.created_at);
        items
    }

    /// List active session-scoped auto-approval rules.
    pub async fn list_session_rules(&self) -> Vec<SessionRule> {
        self.session_rules.read().await.clone()
    }

    /// Remove a single session rule by index.
    pub async fn remove_session_rule(&self, index: usize) -> Result<(), ApprovalQueueError> {
        let mut guard = self.session_rules.write().await;
        if index >= guard.len() {
            return Err(ApprovalQueueError::RuleNotFound(index));
        }
        guard.remove(index);
        let _ = self.events.send(ApprovalEvent::RulesChanged);
        Ok(())
    }

    /// Clear all session-scoped rules.
    pub async fn clear_session_rules(&self) {
        self.session_rules.write().await.clear();
        let _ = self.events.send(ApprovalEvent::RulesChanged);
    }

    /// Resolve a pending approval request from the WebUI.
    pub async fn resolve(
        &self,
        id: &str,
        resolution: ApprovalResolution,
        reviewer: &str,
    ) -> Result<(), ApprovalQueueError> {
        let entry = self
            .pending
            .lock()
            .await
            .remove(id)
            .ok_or_else(|| ApprovalQueueError::NotFound(id.to_string()))?;

        let (decision, outcome_label) = match resolution.decision {
            ResolutionKind::ApproveOnce => (ApprovalDecision::Approved, "approved_once"),
            ResolutionKind::ApproveSession => {
                self.add_session_rule(&entry.view.request, resolution.session_rule)
                    .await;
                (ApprovalDecision::Approved, "approved_session")
            }
            ResolutionKind::Deny => {
                let reason = resolution
                    .reason
                    .map(|r| r.trim().to_string())
                    .filter(|r| !r.is_empty())
                    .unwrap_or_else(|| format!("denied by {reviewer}"));
                (ApprovalDecision::Denied(reason), "denied")
            }
        };

        let _ = entry.responder.send(decision);
        let _ = self.events.send(ApprovalEvent::Resolved {
            id: id.to_string(),
            outcome: outcome_label.to_string(),
            reviewer: reviewer.to_string(),
        });
        Ok(())
    }

    async fn add_session_rule(&self, req: &ApprovalRequest, custom_rule: Option<String>) {
        let rule = build_session_rule(req, custom_rule);
        let mut guard = self.session_rules.write().await;
        if !guard.contains(&rule) {
            guard.push(rule);
            let _ = self.events.send(ApprovalEvent::RulesChanged);
        }
    }

    async fn evaluate_fast_path(
        &self,
        cfg: &ApprovalConfig,
        req: &ApprovalRequest,
        shell_analysis: Option<&ParsedCommandAnalysis>,
    ) -> Option<ApprovalDecision> {
        if cfg.read_only {
            return Some(ApprovalDecision::Denied(
                "read-only mode is enabled in WebUI".to_string(),
            ));
        }

        if let Some(analysis) = shell_analysis {
            match evaluate_shell_policy_with_analysis(req.summary.trim(), analysis, cfg) {
                CommandPolicyOutcome::Deny(reason) => {
                    return Some(ApprovalDecision::Denied(reason));
                }
                CommandPolicyOutcome::Allow => return Some(ApprovalDecision::Approved),
                CommandPolicyOutcome::Ask => {}
            }
        }

        if self
            .matches_session_rule(req, shell_analysis, cfg.allow_shell_metachars_auto_approve)
            .await
        {
            return Some(ApprovalDecision::Approved);
        }

        if !requires_human_approval(cfg.mode, req) {
            return Some(ApprovalDecision::Approved);
        }

        None
    }

    async fn matches_session_rule(
        &self,
        req: &ApprovalRequest,
        shell_analysis: Option<&ParsedCommandAnalysis>,
        allow_metachars: bool,
    ) -> bool {
        let rules = self.session_rules.read().await;
        rules.iter().any(|rule| match rule {
            SessionRule::Action(action) => *action == req.action,
            SessionRule::CommandPrefix(prefix) => shell_analysis.is_some_and(|analysis| {
                matches_session_command_prefix_with_analysis(analysis, prefix, allow_metachars)
            }),
        })
    }
}

#[async_trait]
impl ApprovalGate for InteractiveApprovalGate {
    async fn requires_diff_preview(
        &self,
        action: &ApprovalAction,
        overwrite: bool,
        deletes_files: bool,
    ) -> bool {
        let (read_only, mode) = {
            let cfg = self.config.read().await;
            (cfg.approval.read_only, cfg.approval.mode)
        };
        if read_only || !action_requires_human_approval(mode, action, overwrite, deletes_files) {
            return false;
        }
        let rules = self.session_rules.read().await;
        !rules
            .iter()
            .any(|rule| matches!(rule, SessionRule::Action(a) if a == action))
    }

    async fn check(&self, mut req: ApprovalRequest) -> ApprovalDecision {
        let approval_cfg = self.config.read().await.approval.clone();
        let shell_analysis = if req.action == ApprovalAction::RunCommand && !approval_cfg.read_only
        {
            Some(analyze_shell_command(req.summary.trim()))
        } else {
            None
        };
        if let Some(decision) = self
            .evaluate_fast_path(&approval_cfg, &req, shell_analysis.as_ref())
            .await
        {
            info!(
                actor = %req.actor,
                action = ?req.action,
                summary = %req.summary,
                decision = ?decision,
                "policy fast-path decision"
            );
            return decision;
        }

        if let Some(analysis) = &shell_analysis {
            enrich_run_command_details(&mut req, analysis);
        }

        let timeout_secs = approval_cfg.timeout_secs.clamp(5, 90);
        let id = Uuid::new_v4().to_string();
        let now = Utc::now();
        let expires_at = now + chrono::Duration::seconds(timeout_secs as i64);
        let suggested_rule = suggest_rule_string(&req);
        let view = PendingApprovalView {
            id: id.clone(),
            created_at: now,
            expires_at,
            request: req,
            suggested_rule,
        };

        let (tx, rx) = oneshot::channel();
        self.pending.lock().await.insert(
            id.clone(),
            PendingEntry {
                view: view.clone(),
                responder: tx,
            },
        );
        let _ = self
            .events
            .send(ApprovalEvent::Requested { approval: view });

        match tokio::time::timeout(Duration::from_secs(timeout_secs), rx).await {
            Ok(Ok(decision)) => decision,
            Ok(Err(_)) => ApprovalDecision::Denied("approval channel closed".to_string()),
            Err(_) => {
                self.pending.lock().await.remove(&id);
                let _ = self.events.send(ApprovalEvent::Expired { id: id.clone() });
                warn!(approval_id = %id, timeout_secs, "approval request timed out");
                ApprovalDecision::Denied(format!(
                    "approval timed out after {timeout_secs}s; ask user to review WebUI and retry"
                ))
            }
        }
    }
}

fn requires_human_approval(mode: ApprovalMode, req: &ApprovalRequest) -> bool {
    let overwrite = req
        .details
        .get("overwrite")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let deletes_files = req
        .details
        .get("deletes_files")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    action_requires_human_approval(mode, &req.action, overwrite, deletes_files)
}

fn action_requires_human_approval(
    mode: ApprovalMode,
    action: &ApprovalAction,
    overwrite: bool,
    deletes_files: bool,
) -> bool {
    match mode {
        ApprovalMode::AutoApprove => false,
        ApprovalMode::ShellAndOverwrite => match action {
            ApprovalAction::RunCommand
            | ApprovalAction::KillCommand
            | ApprovalAction::DeleteFile
            | ApprovalAction::GitMutate => true,
            ApprovalAction::WriteFile | ApprovalAction::MoveFile => overwrite,
            ApprovalAction::ApplyPatch => deletes_files,
            ApprovalAction::EditFile => false,
        },
        ApprovalMode::AllMutations => true,
    }
}

fn enrich_run_command_details(req: &mut ApprovalRequest, analysis: &ParsedCommandAnalysis) {
    if let Some(obj) = req.details.as_object_mut() {
        obj.insert(
            "parsed_commands".to_string(),
            serde_json::to_value(&analysis.commands).unwrap_or(serde_json::Value::Null),
        );
        obj.insert(
            "has_risky_construct".to_string(),
            serde_json::Value::Bool(analysis.has_risky_construct),
        );
        obj.insert(
            "parse_error".to_string(),
            serde_json::Value::Bool(analysis.parse_error),
        );
    }
}

fn suggest_rule_string(req: &ApprovalRequest) -> Option<String> {
    if req.action != ApprovalAction::RunCommand {
        return None;
    }
    let mut parts = req.summary.split_whitespace();
    let first = parts.next()?;
    let second = parts.next();
    match second {
        Some(arg) if !arg.starts_with('-') && !arg.contains('/') => Some(format!("{first} {arg}")),
        _ => Some(first.to_string()),
    }
}

fn build_session_rule(req: &ApprovalRequest, custom_rule: Option<String>) -> SessionRule {
    if req.action == ApprovalAction::RunCommand {
        let prefix = custom_rule
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .or_else(|| suggest_rule_string(req))
            .unwrap_or_else(|| req.summary.trim().to_string());
        SessionRule::CommandPrefix(prefix)
    } else {
        SessionRule::Action(req.action.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn test_config(mode: ApprovalMode) -> Arc<RwLock<AppConfig>> {
        let cfg = AppConfig {
            workspaces: vec![PathBuf::from(".")],
            approval: ApprovalConfig {
                mode,
                timeout_secs: 5,
                ..Default::default()
            },
            ..Default::default()
        };
        Arc::new(RwLock::new(cfg))
    }

    fn cmd_req(cmd: &str) -> ApprovalRequest {
        ApprovalRequest {
            actor: "dev@example.com".into(),
            action: ApprovalAction::RunCommand,
            summary: cmd.into(),
            details: serde_json::json!({ "command": cmd }),
        }
    }

    #[tokio::test]
    async fn read_only_and_shell_lists_enforce_policy() {
        let cfg = test_config(ApprovalMode::ShellAndOverwrite);
        let gate = InteractiveApprovalGate::new(Arc::clone(&cfg));

        assert_eq!(
            gate.check(cmd_req("git status")).await,
            ApprovalDecision::Approved
        );
        assert!(matches!(
            gate.check(cmd_req("rm -rf /tmp/test && rm -rf /")).await,
            ApprovalDecision::Denied(_)
        ));

        cfg.write().await.approval.read_only = true;
        assert!(matches!(
            gate.check(cmd_req("git status")).await,
            ApprovalDecision::Denied(_)
        ));
    }

    #[tokio::test]
    async fn tiered_mode_auto_approves_edit_but_queues_shell() {
        let cfg = test_config(ApprovalMode::ShellAndOverwrite);
        let gate = Arc::new(InteractiveApprovalGate::new(cfg));

        let edit_req = ApprovalRequest {
            actor: "dev@example.com".into(),
            action: ApprovalAction::EditFile,
            summary: "src/lib.rs".into(),
            details: serde_json::json!({}),
        };
        assert_eq!(gate.check(edit_req).await, ApprovalDecision::Approved);

        let gate_clone = Arc::clone(&gate);
        let handle = tokio::spawn(async move { gate_clone.check(cmd_req("cargo test")).await });

        tokio::time::sleep(Duration::from_millis(40)).await;
        let pending = gate.list_pending().await;
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].suggested_rule.as_deref(), Some("cargo test"));

        gate.resolve(
            &pending[0].id,
            ApprovalResolution {
                decision: ResolutionKind::ApproveSession,
                reason: None,
                session_rule: None,
            },
            "reviewer@example.com",
        )
        .await
        .expect("resolve");

        assert_eq!(handle.await.expect("join"), ApprovalDecision::Approved);
        // Subsequent matching command is auto-approved by session rule.
        assert_eq!(
            gate.check(cmd_req("cargo test --lib")).await,
            ApprovalDecision::Approved
        );
        // Chained commands cannot bypass the session rule.
        assert!(matches!(
            gate.check(cmd_req("cargo test && rm -rf /")).await,
            ApprovalDecision::Denied(_)
        ));
    }

    #[tokio::test]
    async fn deny_returns_custom_reason() {
        let cfg = test_config(ApprovalMode::AllMutations);
        let gate = Arc::new(InteractiveApprovalGate::new(cfg));

        let gate_clone = Arc::clone(&gate);
        let handle = tokio::spawn(async move { gate_clone.check(cmd_req("cargo build")).await });

        tokio::time::sleep(Duration::from_millis(40)).await;
        let pending = gate.list_pending().await;
        gate.resolve(
            &pending[0].id,
            ApprovalResolution {
                decision: ResolutionKind::Deny,
                reason: Some("please run cargo check instead".into()),
                session_rule: None,
            },
            "reviewer@example.com",
        )
        .await
        .expect("resolve");

        assert_eq!(
            handle.await.expect("join"),
            ApprovalDecision::Denied("please run cargo check instead".into())
        );
    }
}
