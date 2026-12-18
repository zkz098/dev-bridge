//! Multi-file unified diff patch application with dry-run validation and rollback snapshots.

use std::path::PathBuf;

use rmcp::schemars;
use serde::Deserialize;

use crate::approval::{ApprovalAction, ApprovalGate};
use crate::diff::MAX_APPROVAL_DIFF_BYTES;
use crate::rollback::{FileBackup, RollbackStore, backup_from_bytes};
use crate::sandbox::WorkspaceSandbox;

use super::fs_write::{MutationOutput, ensure_approved};

/// Parameters for `apply_patch`.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ApplyPatchParams {
    /// Unified diff patch (single or multi-file, with `---`/`+++` headers and `@@` hunks).
    pub patch: String,
}

#[derive(Debug)]
struct FilePatch {
    old_path: Option<String>,
    new_path: Option<String>,
    hunks: Vec<Hunk>,
}

#[derive(Debug)]
struct Hunk {
    old_start: usize,
    lines: Vec<HunkLine>,
}

#[derive(Debug)]
enum HunkLine {
    Context(String),
    Remove(String),
    Add(String),
}

enum PlannedAction {
    Write { path: PathBuf, content: String },
    Delete { path: PathBuf },
}

/// Validate and apply a unified diff patch across one or more workspace files.
pub async fn apply_patch_impl(
    sandbox: &WorkspaceSandbox,
    approval: &dyn ApprovalGate,
    rollback: &RollbackStore,
    actor: &str,
    params: &ApplyPatchParams,
) -> Result<MutationOutput, String> {
    let file_patches = parse_unified_patch(&params.patch)?;
    if file_patches.is_empty() {
        return Err("patch contains no file entries".to_string());
    }

    // Dry-run every file patch in memory before approval or disk mutation.
    let mut plan = Vec::with_capacity(file_patches.len());
    let mut backups = Vec::with_capacity(file_patches.len());
    let mut file_summaries = Vec::with_capacity(file_patches.len());
    let mut deletes_files = false;

    for fp in &file_patches {
        let (planned, backup) = plan_file_patch(sandbox, fp).await?;
        match &planned {
            PlannedAction::Write { path, .. } => file_summaries.push(path.display().to_string()),
            PlannedAction::Delete { path } => {
                deletes_files = true;
                file_summaries.push(format!("DELETE {}", path.display()));
            }
        }
        plan.push(planned);
        if let Some(bak) = backup {
            backups.push(bak);
        }
    }

    let summary = format!("{} file(s): {}", plan.len(), file_summaries.join(", "));
    let needs_diff = approval
        .requires_diff_preview(&ApprovalAction::ApplyPatch, false, deletes_files)
        .await;
    let mut details = serde_json::json!({
        "files": file_summaries,
        "deletes_files": deletes_files,
    });
    if needs_diff {
        details["diff"] =
            serde_json::Value::String(truncate_diff(&params.patch, MAX_APPROVAL_DIFF_BYTES));
    }
    ensure_approved(
        approval,
        actor,
        ApprovalAction::ApplyPatch,
        summary.clone(),
        details,
    )
    .await?;

    for action in &plan {
        match action {
            PlannedAction::Write { path, content } => {
                if let Some(parent) = path.parent() {
                    tokio::fs::create_dir_all(parent)
                        .await
                        .map_err(|e| format!("failed to create parent dir: {e}"))?;
                }
                tokio::fs::write(path, content.as_bytes())
                    .await
                    .map_err(|e| format!("failed to write `{}`: {e}", path.display()))?;
            }
            PlannedAction::Delete { path } => {
                tokio::fs::remove_file(path)
                    .await
                    .map_err(|e| format!("failed to delete `{}`: {e}", path.display()))?;
            }
        }
    }

    let rollback_id = rollback
        .record("apply_patch", summary.clone(), backups)
        .await;
    Ok(MutationOutput {
        message: format!("Applied patch to {summary}"),
        rollback_id,
    })
}

async fn plan_file_patch(
    sandbox: &WorkspaceSandbox,
    fp: &FilePatch,
) -> Result<(PlannedAction, Option<FileBackup>), String> {
    match (&fp.old_path, &fp.new_path) {
        (Some(old_p), None) => {
            let resolved = sandbox.resolve_existing(old_p).map_err(|e| e.to_string())?;
            let current = tokio::fs::read_to_string(&resolved)
                .await
                .map_err(|e| format!("failed to read `{}`: {e}", resolved.display()))?;
            let _ = apply_hunks(&current, &fp.hunks, old_p)?;
            let backup = backup_from_bytes(resolved.clone(), Some(current.into_bytes()));
            Ok((PlannedAction::Delete { path: resolved }, backup))
        }
        (None, Some(new_p)) => {
            let resolved = sandbox
                .resolve_for_write(new_p)
                .map_err(|e| e.to_string())?;
            let content = apply_hunks("", &fp.hunks, new_p)?;
            let backup = backup_from_bytes(resolved.clone(), None);
            Ok((
                PlannedAction::Write {
                    path: resolved,
                    content,
                },
                backup,
            ))
        }
        (Some(_), Some(new_p)) => {
            let resolved = sandbox.resolve_existing(new_p).map_err(|e| e.to_string())?;
            let current = tokio::fs::read_to_string(&resolved)
                .await
                .map_err(|e| format!("failed to read `{}`: {e}", resolved.display()))?;
            let content = apply_hunks(&current, &fp.hunks, new_p)?;
            let backup = backup_from_bytes(resolved.clone(), Some(current.into_bytes()));
            Ok((
                PlannedAction::Write {
                    path: resolved,
                    content,
                },
                backup,
            ))
        }
        (None, None) => Err("invalid patch entry: both --- and +++ are /dev/null".to_string()),
    }
}

fn parse_unified_patch(input: &str) -> Result<Vec<FilePatch>, String> {
    let lines: Vec<&str> = input.lines().collect();
    let mut patches = Vec::new();
    let mut i = 0usize;

    while i < lines.len() {
        if !lines[i].starts_with("--- ") {
            i += 1;
            continue;
        }
        let old_path = parse_header_path(lines[i].trim_start_matches("--- "));
        i += 1;
        if i >= lines.len() || !lines[i].starts_with("+++ ") {
            return Err("expected `+++ ` header immediately after `--- `".to_string());
        }
        let new_path = parse_header_path(lines[i].trim_start_matches("+++ "));
        i += 1;

        let hunks = parse_file_hunks(&lines, &mut i)?;
        if hunks.is_empty() {
            return Err("file patch entry has no `@@` hunks".to_string());
        }
        patches.push(FilePatch {
            old_path,
            new_path,
            hunks,
        });
    }
    Ok(patches)
}

fn parse_file_hunks(lines: &[&str], idx: &mut usize) -> Result<Vec<Hunk>, String> {
    let mut hunks = Vec::new();
    while *idx < lines.len() && !is_file_boundary(lines[*idx]) {
        if lines[*idx].starts_with("@@ ") {
            let old_start = parse_hunk_old_start(lines[*idx])?;
            *idx += 1;
            let hunk_lines = parse_hunk_lines(lines, idx)?;
            hunks.push(Hunk {
                old_start,
                lines: hunk_lines,
            });
        } else {
            *idx += 1;
        }
    }
    Ok(hunks)
}

fn parse_hunk_lines(lines: &[&str], idx: &mut usize) -> Result<Vec<HunkLine>, String> {
    let mut out = Vec::new();
    while *idx < lines.len() {
        let line = lines[*idx];
        if line.starts_with("@@ ") || is_file_boundary(line) {
            break;
        }
        *idx += 1;
        if line.starts_with("\\ No newline at end of file") {
            continue;
        }
        out.push(classify_hunk_line(line)?);
    }
    Ok(out)
}

fn is_file_boundary(line: &str) -> bool {
    line.starts_with("--- ") || line.starts_with("diff --git ")
}

fn classify_hunk_line(line: &str) -> Result<HunkLine, String> {
    if let Some(rest) = line.strip_prefix(' ') {
        Ok(HunkLine::Context(rest.to_string()))
    } else if let Some(rest) = line.strip_prefix('-') {
        Ok(HunkLine::Remove(rest.to_string()))
    } else if let Some(rest) = line.strip_prefix('+') {
        Ok(HunkLine::Add(rest.to_string()))
    } else if line.is_empty() {
        Ok(HunkLine::Context(String::new()))
    } else {
        Err(format!("unexpected hunk line: `{line}`"))
    }
}

fn parse_header_path(raw: &str) -> Option<String> {
    let trimmed = raw.split('\t').next().unwrap_or(raw).trim();
    if trimmed == "/dev/null" {
        return None;
    }
    let stripped = trimmed
        .strip_prefix("a/")
        .or_else(|| trimmed.strip_prefix("b/"))
        .unwrap_or(trimmed);
    Some(stripped.to_string())
}

fn parse_hunk_old_start(header: &str) -> Result<usize, String> {
    let rest = header
        .strip_prefix("@@ -")
        .ok_or_else(|| format!("malformed hunk header: `{header}`"))?;
    let num_part = rest
        .split([',', ' '])
        .next()
        .ok_or_else(|| format!("malformed hunk header: `{header}`"))?;
    num_part
        .parse::<usize>()
        .map_err(|_| format!("invalid hunk line number in `{header}`"))
}

fn apply_hunks(original: &str, hunks: &[Hunk], label: &str) -> Result<String, String> {
    let had_trailing_newline = original.ends_with('\n') || original.is_empty();
    let mut lines: Vec<String> = if original.is_empty() {
        Vec::new()
    } else {
        original.lines().map(ToString::to_string).collect()
    };

    let mut offset: isize = 0;
    for (idx, hunk) in hunks.iter().enumerate() {
        let base_idx = hunk.old_start.saturating_sub(1) as isize + offset;
        let start = usize::try_from(base_idx)
            .map_err(|_| format!("hunk #{} in `{label}` starts before line 1", idx + 1))?;

        let expected: Vec<&str> = hunk
            .lines
            .iter()
            .filter_map(|l| match l {
                HunkLine::Context(s) | HunkLine::Remove(s) => Some(s.as_str()),
                HunkLine::Add(_) => None,
            })
            .collect();

        let match_pos = find_hunk_position(&lines, &expected, start).ok_or_else(|| {
            format!(
                "hunk #{} failed to match expected context in `{label}` near line {}",
                idx + 1,
                hunk.old_start
            )
        })?;

        let replacement: Vec<String> = hunk
            .lines
            .iter()
            .filter_map(|l| match l {
                HunkLine::Context(s) | HunkLine::Add(s) => Some(s.clone()),
                HunkLine::Remove(_) => None,
            })
            .collect();

        let delta = replacement.len() as isize - expected.len() as isize;
        lines.splice(match_pos..match_pos + expected.len(), replacement);
        offset += delta;
    }

    let mut out = lines.join("\n");
    if had_trailing_newline && !out.is_empty() {
        out.push('\n');
    }
    Ok(out)
}

fn find_hunk_position(lines: &[String], expected: &[&str], hint: usize) -> Option<usize> {
    if expected.is_empty() {
        return Some(hint.min(lines.len()));
    }
    if matches_at(lines, expected, hint) {
        return Some(hint);
    }
    // Allow small line-number drift (+/- 20 lines) while preferring nearest match.
    for delta in 1..=20usize {
        if let Some(up) = hint.checked_sub(delta)
            && matches_at(lines, expected, up)
        {
            return Some(up);
        }
        let down = hint + delta;
        if matches_at(lines, expected, down) {
            return Some(down);
        }
    }
    None
}

fn matches_at(lines: &[String], expected: &[&str], pos: usize) -> bool {
    if pos + expected.len() > lines.len() {
        return false;
    }
    lines[pos..pos + expected.len()]
        .iter()
        .zip(expected.iter())
        .all(|(a, b)| a == b)
}

fn truncate_diff(diff: &str, max_bytes: usize) -> String {
    if diff.len() <= max_bytes {
        return diff.to_string();
    }
    let mut cut = max_bytes;
    while cut > 0 && !diff.is_char_boundary(cut) {
        cut -= 1;
    }
    format!("{}\n... [diff truncated]\n", &diff[..cut])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::approval::AutoApproveGate;
    use tempfile::TempDir;

    #[tokio::test]
    async fn apply_patch_edits_creates_deletes_and_rolls_back() {
        let dir = TempDir::new().expect("tempdir");
        std::fs::write(dir.path().join("a.txt"), "one\ntwo\nthree\n").expect("seed a");
        std::fs::write(dir.path().join("old.txt"), "bye\n").expect("seed old");
        let sandbox = WorkspaceSandbox::new(vec![dir.path().to_path_buf()]).expect("sandbox");
        let gate = AutoApproveGate;
        let rollback = RollbackStore::default();

        let patch = "\
--- a/a.txt
+++ b/a.txt
@@ -1,3 +1,3 @@
 one
-two
+TWO
 three
--- /dev/null
+++ b/new.txt
@@ -0,0 +1,2 @@
+hello
+world
--- a/old.txt
+++ /dev/null
@@ -1,1 +0,0 @@
-bye
";

        let res = apply_patch_impl(
            &sandbox,
            &gate,
            &rollback,
            "tester",
            &ApplyPatchParams {
                patch: patch.into(),
            },
        )
        .await
        .expect("apply patch");

        assert_eq!(
            std::fs::read_to_string(dir.path().join("a.txt")).expect("read a"),
            "one\nTWO\nthree\n"
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("new.txt")).expect("read new"),
            "hello\nworld\n"
        );
        assert!(!dir.path().join("old.txt").exists());

        rollback
            .rollback(res.rollback_id.as_deref().expect("snap id"), &sandbox)
            .await
            .expect("rollback patch");
        assert_eq!(
            std::fs::read_to_string(dir.path().join("a.txt")).expect("restored a"),
            "one\ntwo\nthree\n"
        );
        assert!(!dir.path().join("new.txt").exists());
        assert_eq!(
            std::fs::read_to_string(dir.path().join("old.txt")).expect("restored old"),
            "bye\n"
        );
    }
}
