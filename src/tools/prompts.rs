//! MCP Prompts providing context-enriched remote development workflows.

use rmcp::ErrorData;
use rmcp::model::{
    GetPromptResponse, GetPromptResult, JsonObject, ListPromptsResult, Prompt, PromptArgument,
    PromptMessage, Role,
};

use crate::state::AppState;
use crate::tools::git::{GitDiffParams, GitStatusParams, git_diff_impl, git_status_impl};
use crate::tools::outline::{FileOutlineParams, file_outline_impl};

/// List built-in MCP prompts offered by `dev-bridge`.
pub fn list_prompts_impl() -> ListPromptsResult {
    ListPromptsResult::with_all_items(vec![
        Prompt::new(
            "review_changes",
            Some(
                "Review current git working tree or staged changes with live status and diff context.",
            ),
            Some(vec![
                PromptArgument::new("staged")
                    .with_description(
                        "Set to \"true\" to inspect staged changes instead of unstaged.",
                    )
                    .with_required(false),
                PromptArgument::new("base")
                    .with_description("Optional base commit or branch name to diff against.")
                    .with_required(false),
            ]),
        ),
        Prompt::new(
            "debug_task",
            Some(
                "Diagnose a failing or slow background shell task using its captured stdout/stderr.",
            ),
            Some(vec![
                PromptArgument::new("task_id")
                    .with_description("Background task ID returned by run_command.")
                    .with_required(true),
            ]),
        ),
        Prompt::new(
            "explain_file",
            Some("Explain a source file starting from its AST symbol outline."),
            Some(vec![
                PromptArgument::new("path")
                    .with_description("Workspace file path to inspect.")
                    .with_required(true),
            ]),
        ),
        Prompt::new(
            "plan_refactor",
            Some(
                "Design a safe, incremental refactor plan for a file based on its symbol outline.",
            ),
            Some(vec![
                PromptArgument::new("path")
                    .with_description("Workspace file path to refactor.")
                    .with_required(true),
                PromptArgument::new("goal")
                    .with_description("Optional refactoring objective or constraint.")
                    .with_required(false),
            ]),
        ),
    ])
}

/// Render a prompt with live workspace/task/git context.
pub async fn get_prompt_impl(
    state: &AppState,
    name: &str,
    arguments: Option<&JsonObject>,
) -> Result<GetPromptResponse, ErrorData> {
    match name {
        "review_changes" => build_review_changes(state, arguments).await,
        "debug_task" => build_debug_task(state, arguments).await,
        "explain_file" => build_explain_file(state, arguments).await,
        "plan_refactor" => build_plan_refactor(state, arguments).await,
        _ => Err(ErrorData::invalid_params(
            format!("unknown prompt `{name}`"),
            None,
        )),
    }
}

async fn build_review_changes(
    state: &AppState,
    arguments: Option<&JsonObject>,
) -> Result<GetPromptResponse, ErrorData> {
    let staged = get_bool_arg(arguments, "staged").unwrap_or(false);
    let base = get_str_arg(arguments, "base").map(str::to_string);
    let sandbox = state.sandbox.read().await.clone();

    let status_text = match git_status_impl(&sandbox, &GitStatusParams { path: None }).await {
        Ok(s) => serde_json::to_string_pretty(&s).unwrap_or_default(),
        Err(err) => format!("(git_status unavailable: {err})"),
    };
    let diff_text = match git_diff_impl(
        &sandbox,
        &GitDiffParams {
            path: None,
            staged: Some(staged),
            base: base.clone(),
            paths: None,
            stat_only: Some(false),
            max_bytes: Some(32_768),
        },
    )
    .await
    {
        Ok(d) => {
            if d.diff.trim().is_empty() {
                "(no diff lines)".to_string()
            } else {
                d.diff
            }
        }
        Err(err) => format!("(git_diff unavailable: {err})"),
    };

    let body = format!(
        "Review the current repository changes carefully for correctness, security, edge cases, and test coverage.\n\n\
         Git status:\n```json\n{status_text}\n```\n\n\
         Git diff (staged={staged}, base={}):\n```diff\n{diff_text}\n```\n\n\
         Provide concrete findings ordered by severity with file paths and line references.",
        base.as_deref().unwrap_or("HEAD/working-tree")
    );

    Ok(
        GetPromptResult::new(vec![PromptMessage::new_text(Role::User, body)])
            .with_description("Code review prompt with live git status and diff")
            .into(),
    )
}

async fn build_debug_task(
    state: &AppState,
    arguments: Option<&JsonObject>,
) -> Result<GetPromptResponse, ErrorData> {
    let task_id = require_str_arg(arguments, "task_id")?;
    let snap = state
        .tasks
        .get_status(task_id)
        .await
        .map_err(|e| ErrorData::invalid_params(e.to_string(), None))?;
    let snap_json = serde_json::to_string_pretty(&snap)
        .map_err(|e| ErrorData::internal_error(e.to_string(), None))?;

    let body = format!(
        "Analyze the shell task below, identify why it failed or stalled, and propose a minimal fix.\n\n\
         Task snapshot:\n```json\n{snap_json}\n```"
    );

    Ok(
        GetPromptResult::new(vec![PromptMessage::new_text(Role::User, body)])
            .with_description("Shell task debugging prompt")
            .into(),
    )
}

async fn build_explain_file(
    state: &AppState,
    arguments: Option<&JsonObject>,
) -> Result<GetPromptResponse, ErrorData> {
    let path = require_str_arg(arguments, "path")?;
    let sandbox = state.sandbox.read().await.clone();
    let outline = file_outline_impl(
        &sandbox,
        &FileOutlineParams {
            path: path.to_string(),
            max_depth: Some(3),
        },
    )
    .await
    .map_err(|e| ErrorData::invalid_params(e, None))?;

    let body = format!(
        "Explain the purpose, control flow, and key types/functions in `{path}`.\n\n\
         AST symbol outline:\n```\n{outline}\n```\n\n\
         Use `read_file` with specific line ranges when you need to inspect implementation details."
    );

    Ok(
        GetPromptResult::new(vec![PromptMessage::new_text(Role::User, body)])
            .with_description("File explanation prompt preloaded with AST outline")
            .into(),
    )
}

async fn build_plan_refactor(
    state: &AppState,
    arguments: Option<&JsonObject>,
) -> Result<GetPromptResponse, ErrorData> {
    let path = require_str_arg(arguments, "path")?;
    let goal = get_str_arg(arguments, "goal").unwrap_or("improve clarity and maintainability");
    let sandbox = state.sandbox.read().await.clone();
    let outline = file_outline_impl(
        &sandbox,
        &FileOutlineParams {
            path: path.to_string(),
            max_depth: Some(3),
        },
    )
    .await
    .map_err(|e| ErrorData::invalid_params(e, None))?;

    let body = format!(
        "Plan an incremental refactoring for `{path}` with goal: {goal}.\n\n\
         AST symbol outline:\n```\n{outline}\n```\n\n\
         Inspect relevant sections with `read_file`, check callers via `search_files`, and propose small verifiable steps before editing."
    );

    Ok(
        GetPromptResult::new(vec![PromptMessage::new_text(Role::User, body)])
            .with_description("Refactoring planning prompt preloaded with AST outline")
            .into(),
    )
}

fn require_str_arg<'a>(arguments: Option<&'a JsonObject>, key: &str) -> Result<&'a str, ErrorData> {
    get_str_arg(arguments, key).ok_or_else(|| {
        ErrorData::invalid_params(format!("missing required argument `{key}`"), None)
    })
}

fn get_str_arg<'a>(arguments: Option<&'a JsonObject>, key: &str) -> Option<&'a str> {
    arguments
        .and_then(|map| map.get(key))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn get_bool_arg(arguments: Option<&JsonObject>, key: &str) -> Option<bool> {
    let val = arguments?.get(key)?;
    if let Some(b) = val.as_bool() {
        return Some(b);
    }
    val.as_str().and_then(|s| match s.trim() {
        "true" | "1" | "yes" => Some(true),
        "false" | "0" | "no" => Some(false),
        _ => None,
    })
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
    async fn lists_and_renders_prompts_and_rejects_invalid_args() {
        let dir = TempDir::new().expect("tempdir");
        std::fs::write(dir.path().join("lib.rs"), "pub fn demo() {}\n").expect("write rs");
        let state = test_state(&dir);

        let listed = list_prompts_impl();
        assert_eq!(listed.prompts.len(), 4);

        let mut args = JsonObject::new();
        args.insert("path".into(), serde_json::Value::String("lib.rs".into()));
        let explained = get_prompt_impl(&state, "explain_file", Some(&args))
            .await
            .expect("explain_file");
        let GetPromptResponse::Complete(res) = explained else {
            panic!("expected complete prompt");
        };
        assert_eq!(res.messages.len(), 1);

        // Missing required argument fails cleanly.
        assert!(get_prompt_impl(&state, "debug_task", None).await.is_err());
        // Unknown prompt fails cleanly.
        assert!(get_prompt_impl(&state, "nonexistent", None).await.is_err());
    }
}
