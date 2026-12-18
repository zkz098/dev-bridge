use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tracing::info;

/// Categories of mutating or privileged actions subject to approval checks.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalAction {
    WriteFile,
    EditFile,
    ApplyPatch,
    DeleteFile,
    MoveFile,
    RunCommand,
    KillCommand,
    GitMutate,
}

/// Request metadata passed to an [`ApprovalGate`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApprovalRequest {
    /// Authenticated caller identity (e.g. email from Cloudflare Access JWT).
    pub actor: String,
    /// Action category.
    pub action: ApprovalAction,
    /// Short human-readable summary (e.g. path or command).
    pub summary: String,
    /// Additional structured context for WebUI inspection.
    pub details: serde_json::Value,
}

/// Outcome returned by an [`ApprovalGate`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApprovalDecision {
    Approved,
    Denied(String),
}

/// Extension point for Phase 2 interactive WebUI permission approval.
#[async_trait]
pub trait ApprovalGate: Send + Sync {
    /// Evaluate whether the requested action should proceed.
    async fn check(&self, req: ApprovalRequest) -> ApprovalDecision;

    /// Fast pre-check indicating whether a human approval prompt (and thus a diff preview)
    /// is likely required for this file mutation.
    async fn requires_diff_preview(
        &self,
        _action: &ApprovalAction,
        _overwrite: bool,
        _deletes_files: bool,
    ) -> bool {
        false
    }
}

/// Phase 1 default gate that logs and approves all sandboxed requests.
#[derive(Debug, Default)]
pub struct AutoApproveGate;

#[async_trait]
impl ApprovalGate for AutoApproveGate {
    async fn check(&self, req: ApprovalRequest) -> ApprovalDecision {
        info!(
            actor = %req.actor,
            action = ?req.action,
            summary = %req.summary,
            "auto-approved action"
        );
        ApprovalDecision::Approved
    }
}
