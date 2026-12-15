use std::io::Read;
use std::path::Path;

use ignore::WalkBuilder;
use regex::Regex;
use rmcp::schemars;
use serde::Deserialize;

use crate::sandbox::WorkspaceSandbox;

const DEFAULT_MAX_READ_BYTES: usize = 65_536;
const HARD_MAX_READ_BYTES: usize = 512 * 1024;
const BINARY_SNIFF_BYTES: usize = 8192;

/// Parameters for `read_file`.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ReadFileParams {
    /// File path (absolute inside workspace or relative to primary workspace root).
    pub path: String,
    /// Optional 1-based starting line number (inclusive).
    pub start_line: Option<usize>,
    /// Optional 1-based ending line number (inclusive).
    pub end_line: Option<usize>,
    /// Maximum UTF-8 bytes to return (default 65536, max 524288).
    pub max_bytes: Option<usize>,
}

/// Parameters for `list_dir`.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ListDirParams {
    /// Directory path (defaults to primary workspace root).
    pub path: Option<String>,
    /// Maximum recursion depth (default 2, max 5).
    pub max_depth: Option<usize>,
    /// Include hidden files and directories (default false).
    pub include_hidden: Option<bool>,
}

/// Parameters for `search_files`.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SearchFilesParams {
    /// Regular expression pattern to search for.
    pub pattern: String,
    /// Directory or file path to search (defaults to primary workspace root).
    pub path: Option<String>,
    /// Maximum number of matching lines to return (default 100, max 500).
    pub max_results: Option<usize>,
}

/// Read a UTF-8 text file (or line range) within the sandbox.
pub async fn read_file_impl(
    sandbox: &WorkspaceSandbox,
    params: &ReadFileParams,
) -> Result<String, String> {
    let resolved = sandbox
        .resolve_existing(&params.path)
        .map_err(|e| e.to_string())?;
    let max_bytes = params
        .max_bytes
        .unwrap_or(DEFAULT_MAX_READ_BYTES)
        .clamp(256, HARD_MAX_READ_BYTES);
    let start_line = params.start_line.unwrap_or(1).max(1);
    let end_line = params.end_line;

    if let Some(end) = end_line
        && end < start_line
    {
        return Err(format!(
            "end_line ({end}) must be >= start_line ({start_line})"
        ));
    }

    tokio::task::spawn_blocking(move || read_file_sync(&resolved, start_line, end_line, max_bytes))
        .await
        .map_err(|e| format!("read task failed: {e}"))?
}

fn read_file_sync(
    path: &Path,
    start_line: usize,
    end_line: Option<usize>,
    max_bytes: usize,
) -> Result<String, String> {
    let mut file = std::fs::File::open(path).map_err(|e| format!("failed to open file: {e}"))?;
    let mut head = [0u8; BINARY_SNIFF_BYTES];
    let n = file
        .read(&mut head)
        .map_err(|e| format!("failed to read file: {e}"))?;
    if head[..n].contains(&0) {
        return Err(format!(
            "refusing to read binary file `{}` (contains NUL bytes)",
            path.display()
        ));
    }

    let content =
        std::fs::read_to_string(path).map_err(|e| format!("file is not valid UTF-8 text: {e}"))?;
    let mut out = String::new();
    let mut truncated = false;
    let mut total_lines = 0usize;

    for (idx, line) in content.lines().enumerate() {
        let line_no = idx + 1;
        total_lines = line_no;
        if line_no < start_line {
            continue;
        }
        if end_line.is_some_and(|end| line_no > end) {
            continue;
        }
        let formatted = format!("{line_no:>5} | {line}\n");
        if out.len() + formatted.len() > max_bytes {
            truncated = true;
            break;
        }
        out.push_str(&formatted);
    }

    if out.is_empty() && total_lines > 0 && start_line > total_lines {
        return Err(format!(
            "start_line ({start_line}) exceeds total lines ({total_lines})"
        ));
    }
    if truncated {
        out.push_str("\n... [output truncated at max_bytes]\n");
    }
    Ok(out)
}

/// List directory entries respecting `.gitignore` within the sandbox.
pub async fn list_dir_impl(
    sandbox: &WorkspaceSandbox,
    params: &ListDirParams,
) -> Result<String, String> {
    let target = match params.path.as_deref() {
        Some(p) if !p.trim().is_empty() => {
            sandbox.resolve_existing(p).map_err(|e| e.to_string())?
        }
        _ => sandbox.primary_root().to_path_buf(),
    };
    let max_depth = params.max_depth.unwrap_or(2).clamp(1, 5);
    let include_hidden = params.include_hidden.unwrap_or(false);

    tokio::task::spawn_blocking(move || list_dir_sync(&target, max_depth, include_hidden))
        .await
        .map_err(|e| format!("list_dir task failed: {e}"))?
}

fn list_dir_sync(root: &Path, max_depth: usize, include_hidden: bool) -> Result<String, String> {
    if !root.is_dir() {
        return Err(format!("`{}` is not a directory", root.display()));
    }
    let mut entries = Vec::new();
    let walker = WalkBuilder::new(root)
        .max_depth(Some(max_depth))
        .hidden(!include_hidden)
        .git_ignore(true)
        .sort_by_file_name(|a, b| a.cmp(b))
        .build();

    for result in walker {
        let Ok(entry) = result else {
            continue;
        };
        let path = entry.path();
        if path == root {
            continue;
        }
        let rel = path.strip_prefix(root).unwrap_or(path);
        let suffix = if path.is_dir() { "/" } else { "" };
        entries.push(format!("{}{}", rel.display(), suffix));
        if entries.len() >= 500 {
            entries.push("... [truncated at 500 entries]".to_string());
            break;
        }
    }
    Ok(entries.join("\n"))
}

/// Search text files in the workspace using a regular expression.
pub async fn search_files_impl(
    sandbox: &WorkspaceSandbox,
    params: &SearchFilesParams,
) -> Result<String, String> {
    let regex = Regex::new(&params.pattern).map_err(|e| format!("invalid regex: {e}"))?;
    let target = match params.path.as_deref() {
        Some(p) if !p.trim().is_empty() => {
            sandbox.resolve_existing(p).map_err(|e| e.to_string())?
        }
        _ => sandbox.primary_root().to_path_buf(),
    };
    let max_results = params.max_results.unwrap_or(100).clamp(1, 500);

    tokio::task::spawn_blocking(move || search_files_sync(&target, &regex, max_results))
        .await
        .map_err(|e| format!("search task failed: {e}"))?
}

fn search_files_sync(root: &Path, regex: &Regex, max_results: usize) -> Result<String, String> {
    let mut matches = Vec::new();
    let walker = WalkBuilder::new(root)
        .hidden(false)
        .git_ignore(true)
        .sort_by_file_name(|a, b| a.cmp(b))
        .build();

    for result in walker {
        let Ok(entry) = result else {
            continue;
        };
        if !entry.file_type().is_some_and(|ft| ft.is_file()) {
            continue;
        }
        collect_file_matches(root, entry.path(), regex, max_results, &mut matches);
        if matches.len() >= max_results {
            break;
        }
    }

    if matches.is_empty() {
        Ok("No matches found.".to_string())
    } else {
        Ok(matches.join("\n"))
    }
}

fn collect_file_matches(
    root: &Path,
    file_path: &Path,
    regex: &Regex,
    max_results: usize,
    matches: &mut Vec<String>,
) {
    let Ok(bytes) = std::fs::read(file_path) else {
        return;
    };
    if bytes.iter().take(BINARY_SNIFF_BYTES).any(|&b| b == 0) {
        return;
    }
    let Ok(text) = std::str::from_utf8(&bytes) else {
        return;
    };
    let rel = file_path.strip_prefix(root).unwrap_or(file_path);
    for (idx, line) in text.lines().enumerate() {
        if regex.is_match(line) {
            matches.push(format!("{}:{}: {}", rel.display(), idx + 1, line));
            if matches.len() >= max_results {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[tokio::test]
    async fn read_file_ranges_and_rejects_binary() {
        let dir = TempDir::new().expect("tempdir");
        std::fs::write(dir.path().join("a.txt"), "one\ntwo\nthree\nfour\n").expect("write text");
        std::fs::write(dir.path().join("bin.dat"), b"\x00\x01\x02").expect("write bin");
        let sandbox = WorkspaceSandbox::new(vec![dir.path().to_path_buf()]).expect("sandbox");

        let slice = read_file_impl(
            &sandbox,
            &ReadFileParams {
                path: "a.txt".into(),
                start_line: Some(2),
                end_line: Some(3),
                max_bytes: None,
            },
        )
        .await
        .expect("read slice");
        assert!(slice.contains("2 | two"));
        assert!(slice.contains("3 | three"));
        assert!(!slice.contains("1 | one"));

        let bin_err = read_file_impl(
            &sandbox,
            &ReadFileParams {
                path: "bin.dat".into(),
                start_line: None,
                end_line: None,
                max_bytes: None,
            },
        )
        .await
        .expect_err("binary rejected");
        assert!(bin_err.contains("binary"));
    }

    #[tokio::test]
    async fn list_and_search_work_inside_workspace() {
        let dir = TempDir::new().expect("tempdir");
        std::fs::create_dir_all(dir.path().join("src")).expect("mkdir");
        std::fs::write(dir.path().join("src/lib.rs"), "pub fn ping() {}\n").expect("write");
        let sandbox = WorkspaceSandbox::new(vec![dir.path().to_path_buf()]).expect("sandbox");

        let listing = list_dir_impl(
            &sandbox,
            &ListDirParams {
                path: None,
                max_depth: None,
                include_hidden: None,
            },
        )
        .await
        .expect("list");
        assert!(listing.contains("src/"));
        assert!(listing.contains("src/lib.rs"));

        let found = search_files_impl(
            &sandbox,
            &SearchFilesParams {
                pattern: "fn ping".into(),
                path: None,
                max_results: None,
            },
        )
        .await
        .expect("search");
        assert!(found.contains("src/lib.rs:1: pub fn ping() {}"));
    }
}
