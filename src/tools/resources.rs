//! MCP Resources and Resource Templates exposing live workspace, git, task, audit, and file views.

use rmcp::ErrorData;
use rmcp::model::{
    ListResourceTemplatesResult, ListResourcesResult, ReadResourceResponse, ReadResourceResult,
    Resource, ResourceContents, ResourceTemplate,
};

use crate::state::AppState;
use crate::tools::fs_read::{ReadFileOutput, ReadFileParams, read_file_impl};
use crate::tools::git::{GitStatusParams, git_status_json};

/// List static/well-known MCP resources exposed by `dev-bridge`.
pub fn list_resources_impl() -> ListResourcesResult {
    ListResourcesResult::with_all_items(vec![
        Resource::new("devbridge://workspace/overview", "workspace_overview")
            .with_title("Workspace Overview")
            .with_description(
                "Configured workspace roots, read-only status, approval mode, shell isolation, and storage state.",
            )
            .with_mime_type("application/json"),
        Resource::new("devbridge://git/status", "git_status")
            .with_title("Git Working Tree Status")
            .with_description("Structured git branch and working tree status for the primary workspace.")
            .with_mime_type("application/json"),
        Resource::new("devbridge://tasks", "shell_tasks")
            .with_title("Shell Tasks")
            .with_description("Running and recently completed background shell tasks.")
            .with_mime_type("application/json"),
        Resource::new("devbridge://audit/recent", "recent_audit")
            .with_title("Recent Audit Log")
            .with_description("Most recent MCP tool invocations recorded by dev-bridge.")
            .with_mime_type("application/json"),
    ])
}

/// List parameterized RFC 6570 resource templates exposed by `dev-bridge`.
pub fn list_resource_templates_impl() -> ListResourceTemplatesResult {
    ListResourceTemplatesResult::with_all_items(vec![
        ResourceTemplate::new("devbridge://file/{+path}", "workspace_file")
            .with_title("Workspace File")
            .with_description(
                "Read a file inside the workspace sandbox (enforces deny_globs sensitive path protection).",
            )
            .with_mime_type("text/plain"),
        ResourceTemplate::new("devbridge://task/{task_id}/output", "task_output")
            .with_title("Shell Task Output")
            .with_description("Inspect status, exit code, stdout, and stderr for a shell task by task_id.")
            .with_mime_type("application/json"),
    ])
}

/// Resolve and read a `devbridge://` resource URI.
pub async fn read_resource_impl(
    state: &AppState,
    uri: &str,
) -> Result<ReadResourceResponse, ErrorData> {
    match uri {
        "devbridge://workspace/overview" => read_workspace_overview(state, uri).await,
        "devbridge://git/status" => read_git_status_resource(state, uri).await,
        "devbridge://tasks" => read_tasks_resource(state, uri).await,
        "devbridge://audit/recent" => read_audit_resource(state, uri).await,
        _ if uri.starts_with("devbridge://file/") => read_file_resource(state, uri).await,
        _ if uri.starts_with("devbridge://task/") && uri.ends_with("/output") => {
            read_task_output_resource(state, uri).await
        }
        _ => Err(ErrorData::resource_not_found(
            format!("unknown resource URI: {uri}"),
            None,
        )),
    }
}

async fn read_workspace_overview(
    state: &AppState,
    uri: &str,
) -> Result<ReadResourceResponse, ErrorData> {
    let cfg = state.config.read().await;
    let sandbox = state.sandbox.read().await;
    let roots: Vec<String> = sandbox
        .roots()
        .iter()
        .map(|p| p.display().to_string())
        .collect();
    let payload = serde_json::json!({
        "version": env!("CARGO_PKG_VERSION"),
        "primary_root": sandbox.primary_root().display().to_string(),
        "workspaces": roots,
        "read_only": cfg.approval.read_only,
        "approval_mode": cfg.approval.mode,
        "shell_isolation": cfg.shell.isolation,
        "deny_globs": cfg.sandbox.deny_globs,
        "allow_globs": cfg.sandbox.allow_globs,
        "storage_path": state.storage_path.as_ref().map(|p| p.display().to_string()),
    });
    let text = serde_json::to_string_pretty(&payload)
        .map_err(|e| ErrorData::internal_error(e.to_string(), None))?;
    Ok(ReadResourceResult::new(vec![
        ResourceContents::text(text, uri).with_mime_type("application/json"),
    ])
    .into())
}

async fn read_git_status_resource(
    state: &AppState,
    uri: &str,
) -> Result<ReadResourceResponse, ErrorData> {
    let sandbox = state.sandbox.read().await.clone();
    let text = match git_status_json(&sandbox, &GitStatusParams { path: None }).await {
        Ok(json) => json,
        Err(err) => serde_json::to_string_pretty(&serde_json::json!({
            "available": false,
            "error": err,
        }))
        .map_err(|e| ErrorData::internal_error(e.to_string(), None))?,
    };
    Ok(ReadResourceResult::new(vec![
        ResourceContents::text(text, uri).with_mime_type("application/json"),
    ])
    .into())
}

async fn read_tasks_resource(
    state: &AppState,
    uri: &str,
) -> Result<ReadResourceResponse, ErrorData> {
    let tasks = state.tasks.list_tasks().await;
    let text = serde_json::to_string_pretty(&serde_json::json!({ "tasks": tasks }))
        .map_err(|e| ErrorData::internal_error(e.to_string(), None))?;
    Ok(ReadResourceResult::new(vec![
        ResourceContents::text(text, uri).with_mime_type("application/json"),
    ])
    .into())
}

async fn read_audit_resource(
    state: &AppState,
    uri: &str,
) -> Result<ReadResourceResponse, ErrorData> {
    let entries = state.audit.recent(50).await;
    let text = serde_json::to_string_pretty(&serde_json::json!({ "entries": entries }))
        .map_err(|e| ErrorData::internal_error(e.to_string(), None))?;
    Ok(ReadResourceResult::new(vec![
        ResourceContents::text(text, uri).with_mime_type("application/json"),
    ])
    .into())
}

async fn read_file_resource(
    state: &AppState,
    uri: &str,
) -> Result<ReadResourceResponse, ErrorData> {
    let raw_path = uri.strip_prefix("devbridge://file/").unwrap_or_default();
    let decoded = percent_decode_basic(raw_path);
    if decoded.trim().is_empty() {
        return Err(ErrorData::invalid_params(
            "file resource URI missing path",
            None,
        ));
    }

    let sandbox = state.sandbox.read().await.clone();
    let output = read_file_impl(
        &sandbox,
        &ReadFileParams {
            path: decoded.clone(),
            start_line: None,
            end_line: None,
            max_bytes: None,
        },
    )
    .await
    .map_err(|e| ErrorData::resource_not_found(e, None))?;

    let contents = match output {
        ReadFileOutput::Text(text) => {
            let mime = mime_guess::from_path(&decoded)
                .first_or_text_plain()
                .to_string();
            ResourceContents::text(text, uri).with_mime_type(mime)
        }
        ReadFileOutput::Image {
            mime_type,
            data_base64,
            ..
        } => ResourceContents::blob(data_base64, uri).with_mime_type(mime_type),
    };
    Ok(ReadResourceResult::new(vec![contents]).into())
}

async fn read_task_output_resource(
    state: &AppState,
    uri: &str,
) -> Result<ReadResourceResponse, ErrorData> {
    let task_id = uri
        .strip_prefix("devbridge://task/")
        .and_then(|s| s.strip_suffix("/output"))
        .unwrap_or_default()
        .trim();
    if task_id.is_empty() {
        return Err(ErrorData::invalid_params(
            "task resource URI missing task_id",
            None,
        ));
    }
    let snap = state
        .tasks
        .get_status(task_id)
        .await
        .map_err(|e| ErrorData::resource_not_found(e.to_string(), None))?;
    let text = serde_json::to_string_pretty(&snap)
        .map_err(|e| ErrorData::internal_error(e.to_string(), None))?;
    Ok(ReadResourceResult::new(vec![
        ResourceContents::text(text, uri).with_mime_type("application/json"),
    ])
    .into())
}

fn percent_decode_basic(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(hex_str) = std::str::from_utf8(&bytes[i + 1..i + 3])
            && let Ok(val) = u8::from_str_radix(hex_str, 16)
        {
            out.push(val);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{AppConfig, AuthConfig, StorageConfig};
    use crate::logging::LogBuffer;
    use std::sync::Arc;
    use tempfile::TempDir;

    fn test_state(dir: &TempDir) -> AppState {
        let cfg = AppConfig {
            workspaces: vec![dir.path().to_path_buf()],
            auth: AuthConfig {
                enabled: false,
                ..Default::default()
            },
            storage: StorageConfig {
                enabled: false,
                ..Default::default()
            },
            ..Default::default()
        };
        AppState::with_interactive_gate(cfg, None, Arc::new(LogBuffer::new(16)))
            .expect("build state")
    }

    #[tokio::test]
    async fn lists_and_reads_workspace_file_and_blocks_sensitive_resources() {
        let dir = TempDir::new().expect("tempdir");
        std::fs::write(dir.path().join("README.md"), "# hello\n").expect("write readme");
        std::fs::write(dir.path().join(".env"), "SECRET=123\n").expect("write env");
        let state = test_state(&dir);

        let listed = list_resources_impl();
        assert_eq!(listed.resources.len(), 4);
        assert_eq!(list_resource_templates_impl().resource_templates.len(), 2);

        let overview = read_resource_impl(&state, "devbridge://workspace/overview")
            .await
            .expect("read overview");
        let ReadResourceResponse::Complete(res) = overview else {
            panic!("expected complete overview");
        };
        assert_eq!(res.contents.len(), 1);

        let file_res = read_resource_impl(&state, "devbridge://file/README.md")
            .await
            .expect("read README");
        let ReadResourceResponse::Complete(file_complete) = file_res else {
            panic!("expected complete file");
        };
        match &file_complete.contents[0] {
            ResourceContents::TextResourceContents { text, .. } => {
                assert!(text.contains("# hello"));
            }
            _ => panic!("expected text contents"),
        }

        assert!(
            read_resource_impl(&state, "devbridge://file/.env")
                .await
                .is_err()
        );
        assert!(
            read_resource_impl(&state, "devbridge://unknown/item")
                .await
                .is_err()
        );
    }
}
