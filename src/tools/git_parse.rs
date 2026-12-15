//! Shell-free git subprocess runner, path helpers, and structured output parsers.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde::Serialize;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::process::Command;

use crate::sandbox::WorkspaceSandbox;

const GIT_TIMEOUT_SECS: u64 = 30;
const GIT_STDERR_CAP_BYTES: usize = 16_384;

#[derive(Debug, Serialize, Default)]
pub struct GitStatusEntry {
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub orig_path: Option<String>,
    pub status: String,
}

#[derive(Debug, Serialize, Default)]
pub struct GitStatusOutput {
    pub cwd: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub oid: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub upstream: Option<String>,
    pub ahead: usize,
    pub behind: usize,
    pub clean: bool,
    pub staged: Vec<GitStatusEntry>,
    pub unstaged: Vec<GitStatusEntry>,
    pub untracked: Vec<String>,
    pub unmerged: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct GitDiffOutput {
    pub cwd: String,
    pub staged: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    pub stat_only: bool,
    pub truncated: bool,
    pub diff: String,
}

#[derive(Debug, Serialize)]
pub struct GitCommitSummary {
    pub hash: String,
    pub short_hash: String,
    pub author: String,
    pub date: String,
    pub subject: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct GitBlameLine {
    pub line: usize,
    pub commit: String,
    pub author: String,
    pub timestamp: i64,
    pub summary: String,
    pub code: String,
}

pub fn resolve_repo_dir(sandbox: &WorkspaceSandbox, raw: Option<&str>) -> Result<PathBuf, String> {
    let dir = match raw.map(str::trim).filter(|s| !s.is_empty()) {
        Some(p) => sandbox.resolve_existing(p).map_err(|e| e.to_string())?,
        None => sandbox.primary_root().to_path_buf(),
    };
    if !dir.is_dir() {
        return Err(format!("`{}` is not a directory", dir.display()));
    }
    Ok(dir)
}

pub fn resolve_path_filters(
    sandbox: &WorkspaceSandbox,
    repo_dir: &Path,
    paths: Option<&[String]>,
) -> Result<Vec<String>, String> {
    let Some(items) = paths else {
        return Ok(Vec::new());
    };
    let mut rels = Vec::with_capacity(items.len());
    for raw in items {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let resolved = sandbox
            .resolve_for_write(trimmed)
            .map_err(|e| e.to_string())?;
        rels.push(to_repo_relative(repo_dir, &resolved)?);
    }
    Ok(rels)
}

pub fn to_repo_relative(repo_dir: &Path, target: &Path) -> Result<String, String> {
    let rel = target.strip_prefix(repo_dir).map_err(|_| {
        format!(
            "path `{}` is outside repository `{}`",
            target.display(),
            repo_dir.display()
        )
    })?;
    let s = rel.to_string_lossy().replace('\\', "/");
    Ok(if s.is_empty() { ".".to_string() } else { s })
}

pub fn validate_non_flag(value: &str, field: &str) -> Result<(), String> {
    if value.is_empty() || value.starts_with('-') || value.contains('\0') {
        return Err(format!(
            "invalid `{field}`: must be non-empty and must not start with `-`"
        ));
    }
    Ok(())
}

pub async fn run_git_text(cwd: &Path, args: &[String], read_only: bool) -> Result<String, String> {
    let bytes = run_git_bytes(cwd, args, read_only).await?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

pub async fn run_git_bytes(
    cwd: &Path,
    args: &[String],
    read_only: bool,
) -> Result<Vec<u8>, String> {
    let mut cmd = Command::new("git");
    cmd.arg("-c").arg("core.quotepath=false");
    if read_only {
        cmd.arg("--no-optional-locks");
    }
    cmd.args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let output = tokio::time::timeout(Duration::from_secs(GIT_TIMEOUT_SECS), cmd.output())
        .await
        .map_err(|_| format!("git command timed out after {GIT_TIMEOUT_SECS}s"))?
        .map_err(|e| format!("failed to execute git: {e}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(if stderr.is_empty() {
            format!("git exited with status {}", output.status)
        } else {
            stderr
        });
    }
    Ok(output.stdout)
}

pub fn parse_porcelain_v2_z(
    repo_dir: &Path,
    sandbox: &WorkspaceSandbox,
    raw: &[u8],
) -> GitStatusOutput {
    let mut out = GitStatusOutput {
        cwd: repo_dir.display().to_string(),
        ..Default::default()
    };
    let tokens: Vec<&[u8]> = raw.split(|&b| b == 0).filter(|s| !s.is_empty()).collect();
    let mut i = 0;
    while i < tokens.len() {
        let rec = String::from_utf8_lossy(tokens[i]);
        i += 1;
        if rec.starts_with("# ") {
            parse_branch_header(&rec, &mut out);
        } else if rec.starts_with("1 ") {
            parse_ordinary_entry(repo_dir, sandbox, &rec, &mut out);
        } else if rec.starts_with("2 ") {
            let orig = tokens
                .get(i)
                .map(|b| String::from_utf8_lossy(b).into_owned());
            i += usize::from(orig.is_some());
            parse_rename_entry(repo_dir, sandbox, &rec, orig, &mut out);
        } else if let Some(path) = rec.strip_prefix("? ") {
            if !sandbox.is_denied(&repo_dir.join(path)) {
                out.untracked.push(path.to_string());
            }
        } else if rec.starts_with("u ")
            && let Some(path) = rec.splitn(11, ' ').nth(10)
            && !sandbox.is_denied(&repo_dir.join(path))
        {
            out.unmerged.push(path.to_string());
        }
    }
    out.clean = out.staged.is_empty()
        && out.unstaged.is_empty()
        && out.untracked.is_empty()
        && out.unmerged.is_empty();
    out
}

fn parse_branch_header(rec: &str, out: &mut GitStatusOutput) {
    if let Some(v) = rec.strip_prefix("# branch.oid ") {
        out.oid = Some(v.to_string());
    } else if let Some(v) = rec.strip_prefix("# branch.head ") {
        out.branch = Some(v.to_string());
    } else if let Some(v) = rec.strip_prefix("# branch.upstream ") {
        out.upstream = Some(v.to_string());
    } else if let Some(v) = rec.strip_prefix("# branch.ab ") {
        let mut parts = v.split_whitespace();
        if let Some(a) = parts.next().and_then(|s| s.strip_prefix('+')) {
            out.ahead = a.parse().unwrap_or(0);
        }
        if let Some(b) = parts.next().and_then(|s| s.strip_prefix('-')) {
            out.behind = b.parse().unwrap_or(0);
        }
    }
}

fn parse_ordinary_entry(
    repo_dir: &Path,
    sandbox: &WorkspaceSandbox,
    rec: &str,
    out: &mut GitStatusOutput,
) {
    let mut parts = rec.splitn(9, ' ');
    let _tag = parts.next();
    let Some(xy) = parts.next() else { return };
    let Some(path) = parts.nth(6) else { return };
    if sandbox.is_denied(&repo_dir.join(path)) {
        return;
    }
    push_xy_status(xy, path, None, out);
}

fn parse_rename_entry(
    repo_dir: &Path,
    sandbox: &WorkspaceSandbox,
    rec: &str,
    orig: Option<String>,
    out: &mut GitStatusOutput,
) {
    let mut parts = rec.splitn(10, ' ');
    let _tag = parts.next();
    let Some(xy) = parts.next() else { return };
    let Some(path) = parts.nth(7) else { return };
    let denied_dst = sandbox.is_denied(&repo_dir.join(path));
    let denied_src = orig
        .as_deref()
        .is_some_and(|p| sandbox.is_denied(&repo_dir.join(p)));
    if denied_dst || denied_src {
        return;
    }
    push_xy_status(xy, path, orig, out);
}

fn push_xy_status(xy: &str, path: &str, orig_path: Option<String>, out: &mut GitStatusOutput) {
    let mut chars = xy.chars();
    let x = chars.next().unwrap_or('.');
    let y = chars.next().unwrap_or('.');
    if x != '.' {
        out.staged.push(GitStatusEntry {
            path: path.to_string(),
            orig_path: orig_path.clone(),
            status: x.to_string(),
        });
    }
    if y != '.' {
        out.unstaged.push(GitStatusEntry {
            path: path.to_string(),
            orig_path,
            status: y.to_string(),
        });
    }
}

/// Stream `git diff` stdout line-by-line, filtering denied hunks on the fly and stopping early at `max_bytes`.
pub async fn run_git_diff_streaming(
    repo_dir: &Path,
    sandbox: &WorkspaceSandbox,
    args: &[String],
    filter_denied: bool,
    max_bytes: usize,
) -> Result<(String, bool), String> {
    let mut cmd = Command::new("git");
    cmd.arg("-c")
        .arg("core.quotepath=false")
        .arg("--no-optional-locks")
        .args(args)
        .current_dir(repo_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("failed to execute git: {e}"))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "failed to capture git stdout".to_string())?;
    let stderr = child.stderr.take();

    let stderr_task = tokio::spawn(async move {
        let mut buf = Vec::new();
        if let Some(err_pipe) = stderr {
            let _ = err_pipe
                .take(GIT_STDERR_CAP_BYTES as u64)
                .read_to_end(&mut buf)
                .await;
        }
        buf
    });

    let stream_fut = async {
        let mut reader = BufReader::new(stdout);
        let mut line_bytes = Vec::new();
        let mut kept = String::with_capacity(max_bytes.min(65_536));
        let mut skipping = false;
        let mut truncated = false;

        loop {
            line_bytes.clear();
            let n = reader
                .read_until(b'\n', &mut line_bytes)
                .await
                .map_err(|e| format!("failed to read git diff output: {e}"))?;
            if n == 0 {
                break;
            }
            let line = String::from_utf8_lossy(&line_bytes);
            if filter_denied && let Some(rest) = line.strip_prefix("diff --git ") {
                skipping = diff_header_hits_denied(repo_dir, sandbox, rest);
            }
            if skipping {
                continue;
            }
            if kept.len() + line.len() > max_bytes {
                let remaining = max_bytes.saturating_sub(kept.len());
                let mut end = remaining.min(line.len());
                while end > 0 && !line.is_char_boundary(end) {
                    end -= 1;
                }
                kept.push_str(&line[..end]);
                kept.push_str(&format!("\n... [diff truncated at {max_bytes} bytes]"));
                truncated = true;
                break;
            }
            kept.push_str(&line);
        }

        drop(reader);
        if truncated {
            let _ = child.kill().await;
            let _ = child.wait().await;
            stderr_task.abort();
            return Ok((kept, true));
        }

        let status = child
            .wait()
            .await
            .map_err(|e| format!("failed to wait on git: {e}"))?;
        let stderr_bytes = stderr_task.await.unwrap_or_default();
        if !status.success() {
            let err_text = String::from_utf8_lossy(&stderr_bytes).trim().to_string();
            return Err(if err_text.is_empty() {
                format!("git exited with status {status}")
            } else {
                err_text
            });
        }
        Ok((kept, false))
    };

    tokio::time::timeout(Duration::from_secs(GIT_TIMEOUT_SECS), stream_fut)
        .await
        .map_err(|_| format!("git command timed out after {GIT_TIMEOUT_SECS}s"))?
}

fn diff_header_hits_denied(repo_dir: &Path, sandbox: &WorkspaceSandbox, rest: &str) -> bool {
    let parts: Vec<&str> = rest.trim().split(" b/").collect();
    let path_a = parts.first().and_then(|s| s.strip_prefix("a/"));
    let path_b = parts.get(1).copied();
    path_a.is_some_and(|p| sandbox.is_denied(&repo_dir.join(p)))
        || path_b.is_some_and(|p| sandbox.is_denied(&repo_dir.join(p)))
}

pub fn parse_git_log(
    repo_dir: &Path,
    sandbox: &WorkspaceSandbox,
    raw: &str,
    include_files: bool,
) -> Vec<GitCommitSummary> {
    let mut commits = Vec::new();
    for record in raw.split('\x1e') {
        let trimmed = record.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut fields = trimmed.split('\x1f');
        let Some(hash) = fields.next() else { continue };
        let short_hash = fields.next().unwrap_or_default().to_string();
        let author = fields.next().unwrap_or_default().to_string();
        let date = fields.next().unwrap_or_default().to_string();
        let subject = fields.next().unwrap_or_default().to_string();
        let files_raw = fields.next().unwrap_or_default();
        let files = if include_files {
            files_raw
                .lines()
                .map(str::trim)
                .filter(|p| !p.is_empty() && !sandbox.is_denied(&repo_dir.join(p)))
                .map(str::to_string)
                .collect()
        } else {
            Vec::new()
        };
        commits.push(GitCommitSummary {
            hash: hash.to_string(),
            short_hash,
            author,
            date,
            subject,
            files,
        });
    }
    commits
}

pub fn parse_git_blame(raw: &str) -> Vec<GitBlameLine> {
    let mut result = Vec::new();
    let mut commit = String::new();
    let mut line_no = 0usize;
    let mut author = String::new();
    let mut timestamp = 0i64;
    let mut summary = String::new();

    for line in raw.lines() {
        if let Some(code) = line.strip_prefix('\t') {
            result.push(GitBlameLine {
                line: line_no,
                commit: commit.clone(),
                author: author.clone(),
                timestamp,
                summary: summary.clone(),
                code: code.to_string(),
            });
        } else if let Some(val) = line.strip_prefix("author ") {
            author = val.to_string();
        } else if let Some(val) = line.strip_prefix("author-time ") {
            timestamp = val.parse().unwrap_or(0);
        } else if let Some(val) = line.strip_prefix("summary ") {
            summary = val.to_string();
        } else if is_blame_header_line(line) {
            let mut parts = line.split_whitespace();
            commit = parts.next().unwrap_or_default().to_string();
            let _orig = parts.next();
            line_no = parts
                .next()
                .and_then(|s| s.parse().ok())
                .unwrap_or(line_no + 1);
        }
    }
    result
}

fn is_blame_header_line(line: &str) -> bool {
    let Some(first) = line.split_whitespace().next() else {
        return false;
    };
    first.len() == 40 && first.bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn truncate_single_line(input: &str, max_chars: usize) -> String {
    let line = input.lines().next().unwrap_or_default().trim();
    if line.chars().count() <= max_chars {
        line.to_string()
    } else {
        let prefix: String = line.chars().take(max_chars).collect();
        format!("{prefix}...")
    }
}
