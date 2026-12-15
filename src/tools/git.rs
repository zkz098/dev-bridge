//! Structured, shell-free Git MCP tools with workspace sandbox and approval enforcement.

use std::path::Path;

use rmcp::schemars;
use serde::Deserialize;

use crate::approval::{ApprovalAction, ApprovalDecision, ApprovalGate, ApprovalRequest};
use crate::sandbox::WorkspaceSandbox;

pub use super::git_parse::{
    GitBlameLine, GitCommitSummary, GitDiffOutput, GitStatusEntry, GitStatusOutput,
};
use super::git_parse::{
    filter_denied_diff_hunks, parse_git_blame, parse_git_log, parse_porcelain_v2_z,
    resolve_path_filters, resolve_repo_dir, run_git_bytes, run_git_text, to_repo_relative,
    truncate_single_line, truncate_utf8, validate_non_flag,
};

const DEFAULT_DIFF_MAX_BYTES: usize = 65_536;
const HARD_DIFF_MAX_BYTES: usize = 262_144;

/// Parameters for `git_status`.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct GitStatusParams {
    /// Optional repository directory inside the workspace (defaults to primary workspace root).
    pub path: Option<String>,
}

/// Parameters for `git_diff`.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct GitDiffParams {
    /// Optional repository directory inside the workspace.
    pub path: Option<String>,
    /// Show staged changes (`--staged`) instead of working tree changes.
    pub staged: Option<bool>,
    /// Optional base revision/commit/branch to diff against (must not start with `-`).
    pub base: Option<String>,
    /// Optional file/directory paths to restrict the diff to.
    pub paths: Option<Vec<String>>,
    /// Return diffstat summary (`--stat`) instead of full patch lines.
    pub stat_only: Option<bool>,
    /// Maximum UTF-8 bytes returned in `diff` (default 65536, max 262144).
    pub max_bytes: Option<usize>,
}

/// Parameters for `git_log`.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct GitLogParams {
    /// Optional repository directory inside the workspace.
    pub path: Option<String>,
    /// Maximum number of commits to return (default 20, range 1..=100).
    pub limit: Option<usize>,
    /// Optional revision/branch/range (must not start with `-`).
    pub rev: Option<String>,
    /// Optional file path to filter commit history.
    pub file: Option<String>,
    /// Include changed file paths for each commit.
    pub include_files: Option<bool>,
}

/// Parameters for `git_blame`.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct GitBlameParams {
    /// File path inside the workspace.
    pub path: String,
    /// Optional 1-based starting line number.
    pub start_line: Option<usize>,
    /// Optional 1-based ending line number.
    pub end_line: Option<usize>,
}

/// Parameters for `git_stage`.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct GitStageParams {
    /// Optional repository directory inside the workspace.
    pub path: Option<String>,
    /// Workspace file/directory paths to stage or unstage.
    pub paths: Vec<String>,
    /// When true, unstage paths (`git restore --staged`) instead of staging (`git add`).
    pub unstage: Option<bool>,
}

/// Parameters for `git_commit`.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct GitCommitParams {
    /// Optional repository directory inside the workspace.
    pub path: Option<String>,
    /// Commit message (must be non-empty).
    pub message: String,
    /// Automatically stage modified/deleted tracked files (`git commit -a`).
    pub all: Option<bool>,
}

/// Parameters for `git_branch`.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct GitBranchParams {
    /// Optional repository directory inside the workspace.
    pub path: Option<String>,
    /// Branch action: `list`, `create`, or `checkout`.
    pub action: String,
    /// Branch name (required for `create` and `checkout`).
    pub name: Option<String>,
    /// Optional start point for `create`.
    pub start_point: Option<String>,
}

/// Inspect repository branch, ahead/behind counts, and working tree status.
pub async fn git_status_impl(
    sandbox: &WorkspaceSandbox,
    params: &GitStatusParams,
) -> Result<GitStatusOutput, String> {
    let repo_dir = resolve_repo_dir(sandbox, params.path.as_deref())?;
    let args = vec![
        "status".to_string(),
        "--porcelain=v2".to_string(),
        "--branch".to_string(),
        "-z".to_string(),
    ];
    let raw = run_git_bytes(&repo_dir, &args, true).await?;
    Ok(parse_porcelain_v2_z(&repo_dir, sandbox, &raw))
}

/// Return structured git status rendered as pretty JSON text.
pub async fn git_status_json(
    sandbox: &WorkspaceSandbox,
    params: &GitStatusParams,
) -> Result<String, String> {
    let out = git_status_impl(sandbox, params).await?;
    serde_json::to_string_pretty(&out).map_err(|e| e.to_string())
}

/// Show staged, unstaged, or base-comparison git diff without invoking a shell.
pub async fn git_diff_impl(
    sandbox: &WorkspaceSandbox,
    params: &GitDiffParams,
) -> Result<GitDiffOutput, String> {
    let repo_dir = resolve_repo_dir(sandbox, params.path.as_deref())?;
    let staged = params.staged.unwrap_or(false);
    let stat_only = params.stat_only.unwrap_or(false);
    let max_bytes = params
        .max_bytes
        .unwrap_or(DEFAULT_DIFF_MAX_BYTES)
        .clamp(1024, HARD_DIFF_MAX_BYTES);

    let mut args = vec!["diff".to_string(), "--no-ext-diff".to_string()];
    if staged {
        args.push("--staged".to_string());
    }
    if stat_only {
        args.push("--stat".to_string());
    }
    if let Some(base) = params
        .base
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        validate_non_flag(base, "base")?;
        args.push(base.to_string());
    }
    let resolved_paths = resolve_path_filters(sandbox, &repo_dir, params.paths.as_deref())?;
    if !resolved_paths.is_empty() {
        args.push("--".to_string());
        args.extend(resolved_paths);
    }

    let raw = run_git_text(&repo_dir, &args, true).await?;
    let filtered = if stat_only {
        raw
    } else {
        filter_denied_diff_hunks(&repo_dir, sandbox, &raw)
    };
    let (diff, truncated) = truncate_utf8(&filtered, max_bytes);

    Ok(GitDiffOutput {
        cwd: repo_dir.display().to_string(),
        staged,
        base: params.base.clone(),
        stat_only,
        truncated,
        diff,
    })
}

/// Return recent git commit history as structured JSON.
pub async fn git_log_impl(
    sandbox: &WorkspaceSandbox,
    params: &GitLogParams,
) -> Result<String, String> {
    let repo_dir = resolve_repo_dir(sandbox, params.path.as_deref())?;
    let limit = params.limit.unwrap_or(20).clamp(1, 100);
    let include_files = params.include_files.unwrap_or(false);

    let mut args = vec![
        "log".to_string(),
        format!("-n{limit}"),
        "--format=%x1e%H%x1f%h%x1f%an%x1f%aI%x1f%s%x1f".to_string(),
    ];
    if include_files {
        args.push("--name-only".to_string());
    }
    if let Some(rev) = params
        .rev
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        validate_non_flag(rev, "rev")?;
        args.push(rev.to_string());
    }
    if let Some(file) = params
        .file
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let resolved = sandbox.resolve_for_write(file).map_err(|e| e.to_string())?;
        let rel = to_repo_relative(&repo_dir, &resolved)?;
        args.push("--".to_string());
        args.push(rel);
    }

    let raw = run_git_text(&repo_dir, &args, true).await?;
    let commits = parse_git_log(&repo_dir, sandbox, &raw, include_files);
    serde_json::to_string_pretty(&serde_json::json!({
        "cwd": repo_dir.display().to_string(),
        "commits": commits,
    }))
    .map_err(|e| e.to_string())
}

/// Annotate file lines with last-modifying commit metadata.
pub async fn git_blame_impl(
    sandbox: &WorkspaceSandbox,
    params: &GitBlameParams,
) -> Result<String, String> {
    let resolved = sandbox
        .resolve_existing(&params.path)
        .map_err(|e| e.to_string())?;
    let repo_dir = resolved
        .parent()
        .ok_or_else(|| "cannot determine parent directory".to_string())?;
    let mut args = vec!["blame".to_string(), "--line-porcelain".to_string()];

    if let Some(start) = params.start_line {
        let s = start.max(1);
        let e = params.end_line.unwrap_or(s.saturating_add(199)).max(s);
        args.push(format!("-L{s},{e}"));
    }
    args.push("--".to_string());
    args.push(resolved.display().to_string());

    let raw = run_git_text(repo_dir, &args, true).await?;
    let lines = parse_git_blame(&raw);
    serde_json::to_string_pretty(&serde_json::json!({
        "path": resolved.display().to_string(),
        "lines": lines,
    }))
    .map_err(|e| e.to_string())
}

/// Stage or unstage workspace paths after approval check.
pub async fn git_stage_impl(
    sandbox: &WorkspaceSandbox,
    approval: &dyn ApprovalGate,
    actor: &str,
    params: &GitStageParams,
) -> Result<String, String> {
    if params.paths.is_empty() {
        return Err("`paths` must contain at least one path".to_string());
    }
    let repo_dir = resolve_repo_dir(sandbox, params.path.as_deref())?;
    let rel_paths = resolve_path_filters(sandbox, &repo_dir, Some(&params.paths))?;
    let unstage = params.unstage.unwrap_or(false);
    let op = if unstage { "unstage" } else { "stage" };

    require_git_approval(
        approval,
        actor,
        format!("git {op} ({} path(s))", rel_paths.len()),
        serde_json::json!({
            "op": op,
            "cwd": repo_dir.display().to_string(),
            "paths": rel_paths,
        }),
    )
    .await?;

    let mut args = if unstage {
        vec![
            "restore".to_string(),
            "--staged".to_string(),
            "--".to_string(),
        ]
    } else {
        vec!["add".to_string(), "--".to_string()]
    };
    args.extend(rel_paths.clone());

    run_git_text(&repo_dir, &args, false).await?;
    serde_json::to_string_pretty(&serde_json::json!({
        "ok": true,
        "op": op,
        "paths": rel_paths,
    }))
    .map_err(|e| e.to_string())
}

/// Create a git commit with an explicit message after approval check (never passes `--no-verify`).
pub async fn git_commit_impl(
    sandbox: &WorkspaceSandbox,
    approval: &dyn ApprovalGate,
    actor: &str,
    params: &GitCommitParams,
) -> Result<String, String> {
    let msg = params.message.trim();
    if msg.is_empty() {
        return Err("commit `message` cannot be empty".to_string());
    }
    let repo_dir = resolve_repo_dir(sandbox, params.path.as_deref())?;
    let all = params.all.unwrap_or(false);
    let status_before = git_status_impl(
        sandbox,
        &GitStatusParams {
            path: params.path.clone(),
        },
    )
    .await?;

    require_git_approval(
        approval,
        actor,
        format!("git commit: {}", truncate_single_line(msg, 60)),
        serde_json::json!({
            "op": "commit",
            "cwd": repo_dir.display().to_string(),
            "message": msg,
            "all": all,
            "staged": status_before.staged,
        }),
    )
    .await?;

    let mut args = vec!["commit".to_string()];
    if all {
        args.push("-a".to_string());
    }
    args.push("-m".to_string());
    args.push(msg.to_string());

    let output = run_git_text(&repo_dir, &args, false).await?;
    serde_json::to_string_pretty(&serde_json::json!({
        "ok": true,
        "output": output.trim(),
    }))
    .map_err(|e| e.to_string())
}

/// List, create, or checkout git branches (`create` and `checkout` require approval).
pub async fn git_branch_impl(
    sandbox: &WorkspaceSandbox,
    approval: &dyn ApprovalGate,
    actor: &str,
    params: &GitBranchParams,
) -> Result<String, String> {
    let repo_dir = resolve_repo_dir(sandbox, params.path.as_deref())?;
    match params.action.trim() {
        "list" => list_branches(&repo_dir).await,
        "create" => create_branch(&repo_dir, approval, actor, params).await,
        "checkout" => checkout_branch(&repo_dir, approval, actor, params).await,
        other => Err(format!(
            "unsupported git_branch action `{other}`; expected `list`, `create`, or `checkout`"
        )),
    }
}

async fn list_branches(repo_dir: &Path) -> Result<String, String> {
    let args = vec![
        "branch".to_string(),
        "--format=%(HEAD)\t%(refname:short)".to_string(),
    ];
    let raw = run_git_text(repo_dir, &args, true).await?;
    let mut current = None;
    let mut branches = Vec::new();
    for line in raw.lines() {
        let Some((head, name)) = line.split_once('\t') else {
            continue;
        };
        if head.trim() == "*" {
            current = Some(name.to_string());
        }
        branches.push(name.to_string());
    }
    serde_json::to_string_pretty(&serde_json::json!({
        "current": current,
        "branches": branches,
    }))
    .map_err(|e| e.to_string())
}

async fn create_branch(
    repo_dir: &Path,
    approval: &dyn ApprovalGate,
    actor: &str,
    params: &GitBranchParams,
) -> Result<String, String> {
    let name = params
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "`name` is required for `create`".to_string())?;
    validate_non_flag(name, "name")?;

    let mut args = vec!["branch".to_string(), name.to_string()];
    if let Some(sp) = params
        .start_point
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        validate_non_flag(sp, "start_point")?;
        args.push(sp.to_string());
    }

    require_git_approval(
        approval,
        actor,
        format!("git branch {name}"),
        serde_json::json!({
            "op": "branch_create",
            "cwd": repo_dir.display().to_string(),
            "name": name,
            "start_point": params.start_point,
        }),
    )
    .await?;

    run_git_text(repo_dir, &args, false).await?;
    serde_json::to_string_pretty(&serde_json::json!({
        "ok": true,
        "action": "create",
        "branch": name,
    }))
    .map_err(|e| e.to_string())
}

async fn checkout_branch(
    repo_dir: &Path,
    approval: &dyn ApprovalGate,
    actor: &str,
    params: &GitBranchParams,
) -> Result<String, String> {
    let name = params
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "`name` is required for `checkout`".to_string())?;
    validate_non_flag(name, "name")?;

    require_git_approval(
        approval,
        actor,
        format!("git checkout {name}"),
        serde_json::json!({
            "op": "checkout",
            "cwd": repo_dir.display().to_string(),
            "name": name,
        }),
    )
    .await?;

    let args = vec!["checkout".to_string(), name.to_string()];
    let out = run_git_text(repo_dir, &args, false).await?;
    serde_json::to_string_pretty(&serde_json::json!({
        "ok": true,
        "action": "checkout",
        "branch": name,
        "output": out.trim(),
    }))
    .map_err(|e| e.to_string())
}

async fn require_git_approval(
    approval: &dyn ApprovalGate,
    actor: &str,
    summary: String,
    details: serde_json::Value,
) -> Result<(), String> {
    let decision = approval
        .check(ApprovalRequest {
            actor: actor.to_string(),
            action: ApprovalAction::GitMutate,
            summary,
            details,
        })
        .await;
    match decision {
        ApprovalDecision::Approved => Ok(()),
        ApprovalDecision::Denied(reason) => Err(format!("git action denied: {reason}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::approval::AutoApproveGate;
    use crate::approval_queue::InteractiveApprovalGate;
    use crate::config::{AppConfig, ApprovalConfig, ApprovalMode, SandboxConfig};
    use std::sync::Arc;
    use tempfile::TempDir;
    use tokio::sync::RwLock;

    async fn init_temp_git_repo() -> (TempDir, WorkspaceSandbox) {
        let dir = TempDir::new().expect("tempdir");
        run_git_text(dir.path(), &["init".into()], false)
            .await
            .expect("git init");
        run_git_text(
            dir.path(),
            &[
                "config".into(),
                "user.email".into(),
                "test@example.com".into(),
            ],
            false,
        )
        .await
        .expect("git email");
        run_git_text(
            dir.path(),
            &["config".into(), "user.name".into(), "Test User".into()],
            false,
        )
        .await
        .expect("git name");

        std::fs::write(dir.path().join("hello.txt"), "line1\n").expect("seed file");
        run_git_text(dir.path(), &["add".into(), "hello.txt".into()], false)
            .await
            .expect("add");
        run_git_text(
            dir.path(),
            &["commit".into(), "-m".into(), "initial commit".into()],
            false,
        )
        .await
        .expect("commit");

        let sandbox = WorkspaceSandbox::with_config(
            vec![dir.path().to_path_buf()],
            &SandboxConfig::default(),
        )
        .expect("sandbox");
        (dir, sandbox)
    }

    #[tokio::test]
    async fn read_git_tools_filter_sensitive_files_and_block_flag_injection() {
        let (dir, sandbox) = init_temp_git_repo().await;
        std::fs::write(dir.path().join("hello.txt"), "line1\nline2\n").expect("modify");
        std::fs::write(dir.path().join(".env"), "SECRET=123\n").expect("write env");
        std::fs::write(dir.path().join("notes.txt"), "note\n").expect("write note");

        let status = git_status_impl(&sandbox, &GitStatusParams { path: None })
            .await
            .expect("status");
        assert!(!status.clean);
        assert!(status.unstaged.iter().any(|e| e.path == "hello.txt"));
        assert!(status.untracked.contains(&"notes.txt".to_string()));
        assert!(!status.untracked.contains(&".env".to_string()));

        let diff = git_diff_impl(
            &sandbox,
            &GitDiffParams {
                path: None,
                staged: Some(false),
                base: None,
                paths: None,
                stat_only: None,
                max_bytes: None,
            },
        )
        .await
        .expect("diff");
        assert!(diff.diff.contains("+line2"));

        let err = git_diff_impl(
            &sandbox,
            &GitDiffParams {
                path: None,
                staged: None,
                base: Some("--upload-pack=evil".into()),
                paths: None,
                stat_only: None,
                max_bytes: None,
            },
        )
        .await
        .expect_err("flag injection rejected");
        assert!(err.contains("must not start with `-`"));

        let log = git_log_impl(
            &sandbox,
            &GitLogParams {
                path: None,
                limit: Some(5),
                rev: None,
                file: None,
                include_files: Some(true),
            },
        )
        .await
        .expect("log");
        assert!(log.contains("initial commit"));

        let blame = git_blame_impl(
            &sandbox,
            &GitBlameParams {
                path: "hello.txt".into(),
                start_line: Some(1),
                end_line: Some(1),
            },
        )
        .await
        .expect("blame");
        assert!(blame.contains("Test User"));
    }

    #[tokio::test]
    async fn mutating_git_tools_require_approval_and_commit_changes() {
        let (dir, sandbox) = init_temp_git_repo().await;
        std::fs::write(dir.path().join("hello.txt"), "line1\nupdated\n").expect("modify");

        let cfg = Arc::new(RwLock::new(AppConfig {
            workspaces: vec![dir.path().to_path_buf()],
            approval: ApprovalConfig {
                mode: ApprovalMode::ShellAndOverwrite,
                read_only: true,
                ..Default::default()
            },
            ..Default::default()
        }));
        let ro_gate = InteractiveApprovalGate::new(cfg);
        assert!(
            git_stage_impl(
                &sandbox,
                &ro_gate,
                "dev@example.com",
                &GitStageParams {
                    path: None,
                    paths: vec!["hello.txt".into()],
                    unstage: None,
                },
            )
            .await
            .is_err()
        );

        let approve_gate = AutoApproveGate;
        git_stage_impl(
            &sandbox,
            &approve_gate,
            "dev@example.com",
            &GitStageParams {
                path: None,
                paths: vec!["hello.txt".into()],
                unstage: None,
            },
        )
        .await
        .expect("stage");

        let committed = git_commit_impl(
            &sandbox,
            &approve_gate,
            "dev@example.com",
            &GitCommitParams {
                path: None,
                message: "update hello".into(),
                all: None,
            },
        )
        .await
        .expect("commit");
        assert!(committed.contains("\"ok\": true"));

        git_branch_impl(
            &sandbox,
            &approve_gate,
            "dev@example.com",
            &GitBranchParams {
                path: None,
                action: "create".into(),
                name: Some("feature-x".into()),
                start_point: None,
            },
        )
        .await
        .expect("create branch");

        let listed = git_branch_impl(
            &sandbox,
            &approve_gate,
            "dev@example.com",
            &GitBranchParams {
                path: None,
                action: "list".into(),
                name: None,
                start_point: None,
            },
        )
        .await
        .expect("list branches");
        assert!(listed.contains("feature-x"));
    }
}
