use rmcp::schemars;
use serde::Deserialize;

use crate::approval::{ApprovalAction, ApprovalDecision, ApprovalGate, ApprovalRequest};
use crate::sandbox::WorkspaceSandbox;
use crate::task_manager::{TaskManager, TaskSnapshot};

/// Parameters for `run_command`.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct RunCommandParams {
    /// Shell command executed via `sh -c`.
    pub command: String,
    /// Optional working directory inside the workspace (defaults to primary workspace root).
    pub cwd: Option<String>,
    /// Seconds to wait synchronously before returning as background task (default 30, max 60).
    pub wait_secs: Option<u64>,
    /// Maximum stdout/stderr bytes captured per stream (default 32768).
    pub max_output_bytes: Option<usize>,
}

/// Parameters for `get_command_status`.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct GetCommandStatusParams {
    /// Task ID returned when `run_command` continued in the background.
    pub task_id: String,
}

/// Parameters for `kill_command`.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct KillCommandParams {
    /// Task ID of the running command to terminate.
    pub task_id: String,
}

/// Execute a shell command inside the sandboxed working directory.
pub async fn run_command_impl(
    sandbox: &WorkspaceSandbox,
    approval: &dyn ApprovalGate,
    tasks: &TaskManager,
    actor: &str,
    params: &RunCommandParams,
) -> Result<TaskSnapshot, String> {
    let cwd = match params.cwd.as_deref() {
        Some(p) if !p.trim().is_empty() => {
            sandbox.resolve_existing(p).map_err(|e| e.to_string())?
        }
        _ => sandbox.primary_root().to_path_buf(),
    };
    if !cwd.is_dir() {
        return Err(format!("cwd `{}` is not a directory", cwd.display()));
    }

    let decision = approval
        .check(ApprovalRequest {
            actor: actor.to_string(),
            action: ApprovalAction::RunCommand,
            summary: params.command.clone(),
            details: serde_json::json!({
                "command": params.command,
                "cwd": cwd.display().to_string(),
            }),
        })
        .await;
    if let ApprovalDecision::Denied(reason) = decision {
        return Err(format!("command denied: {reason}"));
    }

    tasks
        .run_command(
            &params.command,
            &cwd,
            sandbox.roots(),
            params.wait_secs,
            params.max_output_bytes,
        )
        .await
        .map_err(|e| e.to_string())
}

/// Check status and output of a background shell task.
pub async fn get_command_status_impl(
    tasks: &TaskManager,
    params: &GetCommandStatusParams,
) -> Result<TaskSnapshot, String> {
    tasks
        .get_status(&params.task_id)
        .await
        .map_err(|e| e.to_string())
}

/// Terminate a running background shell task after approval check.
pub async fn kill_command_impl(
    approval: &dyn ApprovalGate,
    tasks: &TaskManager,
    actor: &str,
    params: &KillCommandParams,
) -> Result<TaskSnapshot, String> {
    let decision = approval
        .check(ApprovalRequest {
            actor: actor.to_string(),
            action: ApprovalAction::KillCommand,
            summary: params.task_id.clone(),
            details: serde_json::json!({ "task_id": params.task_id }),
        })
        .await;
    if let ApprovalDecision::Denied(reason) = decision {
        return Err(format!("kill denied: {reason}"));
    }

    tasks
        .kill_task(&params.task_id)
        .await
        .map_err(|e| e.to_string())
}
