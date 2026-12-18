use std::path::Path;

use rmcp::schemars;
use serde::Deserialize;
use tokio::io::AsyncWriteExt;

use crate::approval::{ApprovalAction, ApprovalDecision, ApprovalGate, ApprovalRequest};
use crate::diff::{MAX_APPROVAL_DIFF_BYTES, unified_diff};
use crate::rollback::{RollbackStore, backup_from_bytes, capture_file_backup};
use crate::sandbox::WorkspaceSandbox;

/// Result returned by mutating file tools, pairing a message with an optional rollback ID.
#[derive(Debug, Clone)]
pub struct MutationOutput {
    pub message: String,
    pub rollback_id: Option<String>,
}

/// Parameters for `write_file`.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct WriteFileParams {
    /// File path inside the workspace.
    pub path: String,
    /// Full content to write or append.
    pub content: String,
    /// Allow overwriting an existing file (default false).
    pub overwrite: Option<bool>,
    /// Append to the end of the file instead of replacing (default false).
    pub append: Option<bool>,
}

/// Parameters for `edit_file`.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct EditFileParams {
    /// Existing file path inside the workspace.
    pub path: String,
    /// Exact text to find and replace.
    pub target: String,
    /// Replacement text.
    pub replacement: String,
    /// Replace all occurrences instead of requiring a unique match (default false).
    pub replace_all: Option<bool>,
}

/// Parameters for `delete_file`.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct DeleteFileParams {
    /// Existing file or directory path inside the workspace.
    pub path: String,
    /// Allow deleting a non-empty directory recursively (default false).
    pub recursive: Option<bool>,
}

/// Parameters for `move_file`.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct MoveFileParams {
    /// Existing source file or directory path inside the workspace.
    pub from: String,
    /// Destination path inside the workspace.
    pub to: String,
    /// Allow overwriting an existing destination file (default false).
    pub overwrite: Option<bool>,
}

/// Write or append a file inside the sandbox after approval check.
pub async fn write_file_impl(
    sandbox: &WorkspaceSandbox,
    approval: &dyn ApprovalGate,
    rollback: &RollbackStore,
    actor: &str,
    params: &WriteFileParams,
) -> Result<MutationOutput, String> {
    let overwrite = params.overwrite.unwrap_or(false);
    let append = params.append.unwrap_or(false);
    if overwrite && append {
        return Err("`overwrite` and `append` cannot both be true".to_string());
    }

    let resolved = sandbox
        .resolve_for_write(&params.path)
        .map_err(|e| e.to_string())?;

    if !append && !overwrite && resolved.exists() {
        return Err(format!(
            "file `{}` already exists; set overwrite=true or append=true",
            resolved.display()
        ));
    }

    let backup = capture_file_backup(&resolved).await.ok();
    let needs_diff = approval
        .requires_diff_preview(&ApprovalAction::WriteFile, overwrite, false)
        .await;
    let mut details = serde_json::json!({
        "path": resolved.display().to_string(),
        "bytes": params.content.len(),
        "overwrite": overwrite,
        "append": append,
    });
    if needs_diff {
        let existing_text = backup
            .as_ref()
            .and_then(|b| b.previous.as_deref())
            .filter(|b| b.len() <= 1024 * 1024)
            .and_then(|b| std::str::from_utf8(b).ok());
        let next_text;
        let target_text: &str = if append {
            let mut combined = existing_text.unwrap_or("").to_string();
            combined.push_str(&params.content);
            next_text = combined;
            &next_text
        } else {
            &params.content
        };
        let diff = unified_diff(
            &params.path,
            existing_text.unwrap_or(""),
            target_text,
            MAX_APPROVAL_DIFF_BYTES,
        );
        details["diff"] = serde_json::Value::String(diff);
    }

    ensure_approved(
        approval,
        actor,
        ApprovalAction::WriteFile,
        resolved.display().to_string(),
        details,
    )
    .await?;

    if let Some(parent) = resolved.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| format!("failed to create parent directories: {e}"))?;
    }

    let message = if append {
        let mut file = tokio::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&resolved)
            .await
            .map_err(|e| format!("failed to open file for append: {e}"))?;
        file.write_all(params.content.as_bytes())
            .await
            .map_err(|e| format!("failed to append file: {e}"))?;
        format!(
            "Appended {} bytes to {}",
            params.content.len(),
            resolved.display()
        )
    } else {
        tokio::fs::write(&resolved, params.content.as_bytes())
            .await
            .map_err(|e| format!("failed to write file: {e}"))?;
        format!(
            "Wrote {} bytes to {}",
            params.content.len(),
            resolved.display()
        )
    };

    let rollback_id = match backup {
        Some(entry) => {
            rollback
                .record("write_file", resolved.display().to_string(), vec![entry])
                .await
        }
        None => None,
    };

    Ok(MutationOutput {
        message,
        rollback_id,
    })
}

/// Perform an exact search-and-replace edit on a text file inside the sandbox.
pub async fn edit_file_impl(
    sandbox: &WorkspaceSandbox,
    approval: &dyn ApprovalGate,
    rollback: &RollbackStore,
    actor: &str,
    params: &EditFileParams,
) -> Result<MutationOutput, String> {
    if params.target.is_empty() {
        return Err("`target` cannot be empty".to_string());
    }
    let resolved = sandbox
        .resolve_existing(&params.path)
        .map_err(|e| e.to_string())?;
    let current = tokio::fs::read_to_string(&resolved)
        .await
        .map_err(|e| format!("failed to read UTF-8 file: {e}"))?;

    let replace_all = params.replace_all.unwrap_or(false);
    let matches = current.matches(&params.target).count();
    if matches == 0 {
        return Err(format!("target text not found in `{}`", resolved.display()));
    }
    if !replace_all && matches > 1 {
        return Err(format!(
            "target text matched {matches} times in `{}`; provide more surrounding lines or set replace_all=true",
            resolved.display()
        ));
    }

    let updated = if replace_all {
        current.replace(&params.target, &params.replacement)
    } else {
        current.replacen(&params.target, &params.replacement, 1)
    };
    let needs_diff = approval
        .requires_diff_preview(&ApprovalAction::EditFile, false, false)
        .await;
    let mut details = serde_json::json!({
        "path": resolved.display().to_string(),
        "matches": matches,
        "replace_all": replace_all,
    });
    if needs_diff {
        let diff = unified_diff(&params.path, &current, &updated, MAX_APPROVAL_DIFF_BYTES);
        details["diff"] = serde_json::Value::String(diff);
    }

    ensure_approved(
        approval,
        actor,
        ApprovalAction::EditFile,
        resolved.display().to_string(),
        details,
    )
    .await?;

    let backup = backup_from_bytes(resolved.clone(), Some(current.into_bytes()));
    tokio::fs::write(&resolved, updated.as_bytes())
        .await
        .map_err(|e| format!("failed to write edited file: {e}"))?;

    let rollback_id = match backup {
        Some(entry) => {
            rollback
                .record("edit_file", resolved.display().to_string(), vec![entry])
                .await
        }
        None => None,
    };

    let count = if replace_all { matches } else { 1 };
    Ok(MutationOutput {
        message: format!("Replaced {count} occurrence(s) in {}", resolved.display()),
        rollback_id,
    })
}

/// Delete a file or directory inside the sandbox after approval check.
pub async fn delete_file_impl(
    sandbox: &WorkspaceSandbox,
    approval: &dyn ApprovalGate,
    rollback: &RollbackStore,
    actor: &str,
    params: &DeleteFileParams,
) -> Result<MutationOutput, String> {
    let resolved = sandbox
        .resolve_existing(&params.path)
        .map_err(|e| e.to_string())?;
    if is_workspace_root(sandbox, &resolved) {
        return Err("refusing to delete a configured workspace root".to_string());
    }

    let meta = tokio::fs::metadata(&resolved)
        .await
        .map_err(|e| format!("failed to stat `{}`: {e}", resolved.display()))?;
    let recursive = params.recursive.unwrap_or(false);
    if meta.is_dir() && !recursive {
        return Err(format!(
            "`{}` is a directory; set recursive=true to delete directories",
            resolved.display()
        ));
    }

    let backup = if meta.is_file() {
        capture_file_backup(&resolved).await.ok()
    } else {
        None
    };
    let needs_diff = approval
        .requires_diff_preview(&ApprovalAction::DeleteFile, false, true)
        .await;
    let diff = if needs_diff {
        backup
            .as_ref()
            .and_then(|b| b.previous.as_deref())
            .filter(|b| b.len() <= 1024 * 1024)
            .and_then(|b| std::str::from_utf8(b).ok())
            .map(|text| unified_diff(&params.path, text, "", MAX_APPROVAL_DIFF_BYTES))
    } else {
        None
    };

    let mut details = serde_json::json!({
        "path": resolved.display().to_string(),
        "is_dir": meta.is_dir(),
        "recursive": recursive,
    });
    if let Some(d) = diff {
        details["diff"] = serde_json::Value::String(d);
    }

    ensure_approved(
        approval,
        actor,
        ApprovalAction::DeleteFile,
        resolved.display().to_string(),
        details,
    )
    .await?;

    if meta.is_dir() {
        tokio::fs::remove_dir_all(&resolved)
            .await
            .map_err(|e| format!("failed to delete directory: {e}"))?;
    } else {
        tokio::fs::remove_file(&resolved)
            .await
            .map_err(|e| format!("failed to delete file: {e}"))?;
    }

    let rollback_id = match backup {
        Some(entry) => {
            rollback
                .record("delete_file", resolved.display().to_string(), vec![entry])
                .await
        }
        None => None,
    };

    Ok(MutationOutput {
        message: format!("Deleted {}", resolved.display()),
        rollback_id,
    })
}

/// Move or rename a file/directory inside the sandbox after approval check.
pub async fn move_file_impl(
    sandbox: &WorkspaceSandbox,
    approval: &dyn ApprovalGate,
    rollback: &RollbackStore,
    actor: &str,
    params: &MoveFileParams,
) -> Result<MutationOutput, String> {
    let src = sandbox
        .resolve_existing(&params.from)
        .map_err(|e| e.to_string())?;
    if is_workspace_root(sandbox, &src) {
        return Err("refusing to move a configured workspace root".to_string());
    }
    let dst = sandbox
        .resolve_for_write(&params.to)
        .map_err(|e| e.to_string())?;
    let overwrite = params.overwrite.unwrap_or(false);

    if dst.exists() && !overwrite {
        return Err(format!(
            "destination `{}` already exists; set overwrite=true to replace it",
            dst.display()
        ));
    }

    let mut backups = Vec::new();
    if src.is_file()
        && let Ok(src_bak) = capture_file_backup(&src).await
        && let Ok(dst_bak) = capture_file_backup(&dst).await
    {
        backups.push(src_bak);
        backups.push(dst_bak);
    }

    let mut details = serde_json::json!({
        "from": src.display().to_string(),
        "to": dst.display().to_string(),
        "overwrite": overwrite,
    });
    let needs_diff = approval
        .requires_diff_preview(&ApprovalAction::MoveFile, overwrite, false)
        .await;
    if needs_diff
        && backups.len() == 2
        && let (Some(new_src), Some(old_dst)) = (
            backups[0]
                .previous
                .as_deref()
                .filter(|b| b.len() <= 1024 * 1024)
                .and_then(|b| std::str::from_utf8(b).ok()),
            backups[1]
                .previous
                .as_deref()
                .filter(|b| b.len() <= 1024 * 1024)
                .and_then(|b| std::str::from_utf8(b).ok()),
        )
    {
        details["diff"] = serde_json::Value::String(unified_diff(
            &params.to,
            old_dst,
            new_src,
            MAX_APPROVAL_DIFF_BYTES,
        ));
    }

    ensure_approved(
        approval,
        actor,
        ApprovalAction::MoveFile,
        format!("{} -> {}", src.display(), dst.display()),
        details,
    )
    .await?;

    if let Some(parent) = dst.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| format!("failed to create destination parent directories: {e}"))?;
    }

    tokio::fs::rename(&src, &dst).await.map_err(|e| {
        format!(
            "failed to move `{}` to `{}`: {e}",
            src.display(),
            dst.display()
        )
    })?;

    let rollback_id = if !backups.is_empty() {
        rollback
            .record(
                "move_file",
                format!("{} -> {}", src.display(), dst.display()),
                backups,
            )
            .await
    } else {
        None
    };

    Ok(MutationOutput {
        message: format!("Moved {} to {}", src.display(), dst.display()),
        rollback_id,
    })
}

fn is_workspace_root(sandbox: &WorkspaceSandbox, path: &Path) -> bool {
    sandbox.roots().iter().any(|root| root == path)
}

pub(crate) async fn ensure_approved(
    approval: &dyn ApprovalGate,
    actor: &str,
    action: ApprovalAction,
    summary: String,
    details: serde_json::Value,
) -> Result<(), String> {
    match approval
        .check(ApprovalRequest {
            actor: actor.to_string(),
            action,
            summary,
            details,
        })
        .await
    {
        ApprovalDecision::Approved => Ok(()),
        ApprovalDecision::Denied(reason) => Err(format!("action denied: {reason}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::approval::AutoApproveGate;
    use tempfile::TempDir;

    #[tokio::test]
    async fn write_guards_overwrite_and_edit_requires_unique_target() {
        let dir = TempDir::new().expect("tempdir");
        let sandbox = WorkspaceSandbox::new(vec![dir.path().to_path_buf()]).expect("sandbox");
        let gate = AutoApproveGate;
        let rollback = RollbackStore::default();

        let w = write_file_impl(
            &sandbox,
            &gate,
            &rollback,
            "tester",
            &WriteFileParams {
                path: "notes.txt".into(),
                content: "alpha\nbeta\nalpha\n".into(),
                overwrite: None,
                append: None,
            },
        )
        .await
        .expect("initial write");
        assert!(w.rollback_id.is_some());

        let dup_err = write_file_impl(
            &sandbox,
            &gate,
            &rollback,
            "tester",
            &WriteFileParams {
                path: "notes.txt".into(),
                content: "new".into(),
                overwrite: Some(false),
                append: None,
            },
        )
        .await
        .expect_err("refuse overwrite");
        assert!(dup_err.contains("already exists"));

        let ambig_err = edit_file_impl(
            &sandbox,
            &gate,
            &rollback,
            "tester",
            &EditFileParams {
                path: "notes.txt".into(),
                target: "alpha".into(),
                replacement: "gamma".into(),
                replace_all: Some(false),
            },
        )
        .await
        .expect_err("ambiguous match");
        assert!(ambig_err.contains("matched 2 times"));

        let e = edit_file_impl(
            &sandbox,
            &gate,
            &rollback,
            "tester",
            &EditFileParams {
                path: "notes.txt".into(),
                target: "alpha\nbeta".into(),
                replacement: "gamma\nbeta".into(),
                replace_all: None,
            },
        )
        .await
        .expect("unique edit");
        assert!(e.rollback_id.is_some());

        let content = std::fs::read_to_string(dir.path().join("notes.txt")).expect("read");
        assert_eq!(content, "gamma\nbeta\nalpha\n");
    }

    #[tokio::test]
    async fn move_and_delete_file_support_rollback() {
        let dir = TempDir::new().expect("tempdir");
        let sandbox = WorkspaceSandbox::new(vec![dir.path().to_path_buf()]).expect("sandbox");
        let gate = AutoApproveGate;
        let rollback = RollbackStore::default();

        std::fs::write(dir.path().join("src.txt"), "hello").expect("seed");

        let moved = move_file_impl(
            &sandbox,
            &gate,
            &rollback,
            "tester",
            &MoveFileParams {
                from: "src.txt".into(),
                to: "sub/dst.txt".into(),
                overwrite: None,
            },
        )
        .await
        .expect("move");
        assert!(!dir.path().join("src.txt").exists());
        assert_eq!(
            std::fs::read_to_string(dir.path().join("sub/dst.txt")).expect("read dst"),
            "hello"
        );

        let deleted = delete_file_impl(
            &sandbox,
            &gate,
            &rollback,
            "tester",
            &DeleteFileParams {
                path: "sub/dst.txt".into(),
                recursive: None,
            },
        )
        .await
        .expect("delete");
        assert!(!dir.path().join("sub/dst.txt").exists());

        // Rollback delete then move.
        rollback
            .rollback(deleted.rollback_id.as_deref().expect("del id"), &sandbox)
            .await
            .expect("rollback delete");
        assert!(dir.path().join("sub/dst.txt").exists());

        rollback
            .rollback(moved.rollback_id.as_deref().expect("move id"), &sandbox)
            .await
            .expect("rollback move");
        assert!(dir.path().join("src.txt").exists());
        assert!(!dir.path().join("sub/dst.txt").exists());
    }
}
