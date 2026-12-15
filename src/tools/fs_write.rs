use rmcp::schemars;
use serde::Deserialize;
use tokio::io::AsyncWriteExt;

use crate::approval::{ApprovalAction, ApprovalDecision, ApprovalGate, ApprovalRequest};
use crate::sandbox::WorkspaceSandbox;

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

/// Write or append a file inside the sandbox after approval check.
pub async fn write_file_impl(
    sandbox: &WorkspaceSandbox,
    approval: &dyn ApprovalGate,
    actor: &str,
    params: &WriteFileParams,
) -> Result<String, String> {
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

    ensure_approved(
        approval,
        actor,
        ApprovalAction::WriteFile,
        resolved.display().to_string(),
        serde_json::json!({
            "path": resolved.display().to_string(),
            "bytes": params.content.len(),
            "overwrite": overwrite,
            "append": append,
        }),
    )
    .await?;

    if let Some(parent) = resolved.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| format!("failed to create parent directories: {e}"))?;
    }

    if append {
        let mut file = tokio::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&resolved)
            .await
            .map_err(|e| format!("failed to open file for append: {e}"))?;
        file.write_all(params.content.as_bytes())
            .await
            .map_err(|e| format!("failed to append file: {e}"))?;
        Ok(format!(
            "Appended {} bytes to {}",
            params.content.len(),
            resolved.display()
        ))
    } else {
        tokio::fs::write(&resolved, params.content.as_bytes())
            .await
            .map_err(|e| format!("failed to write file: {e}"))?;
        Ok(format!(
            "Wrote {} bytes to {}",
            params.content.len(),
            resolved.display()
        ))
    }
}

/// Perform an exact search-and-replace edit on a text file inside the sandbox.
pub async fn edit_file_impl(
    sandbox: &WorkspaceSandbox,
    approval: &dyn ApprovalGate,
    actor: &str,
    params: &EditFileParams,
) -> Result<String, String> {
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

    ensure_approved(
        approval,
        actor,
        ApprovalAction::EditFile,
        resolved.display().to_string(),
        serde_json::json!({
            "path": resolved.display().to_string(),
            "matches": matches,
            "replace_all": replace_all,
        }),
    )
    .await?;

    let updated = if replace_all {
        current.replace(&params.target, &params.replacement)
    } else {
        current.replacen(&params.target, &params.replacement, 1)
    };

    tokio::fs::write(&resolved, updated.as_bytes())
        .await
        .map_err(|e| format!("failed to write edited file: {e}"))?;
    let count = if replace_all { matches } else { 1 };
    Ok(format!(
        "Replaced {count} occurrence(s) in {}",
        resolved.display()
    ))
}

async fn ensure_approved(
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

        write_file_impl(
            &sandbox,
            &gate,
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

        let dup_err = write_file_impl(
            &sandbox,
            &gate,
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

        edit_file_impl(
            &sandbox,
            &gate,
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

        let content = std::fs::read_to_string(dir.path().join("notes.txt")).expect("read");
        assert_eq!(content, "gamma\nbeta\nalpha\n");
    }
}
