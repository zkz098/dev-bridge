use std::fmt::Write as _;
use std::io::{BufRead, BufReader, Cursor, Read};
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use base64::Engine;
use globset::Glob;
use grep_regex::{RegexMatcher, RegexMatcherBuilder};
use grep_searcher::{BinaryDetection, Searcher, SearcherBuilder, Sink, SinkMatch};
use ignore::{WalkBuilder, WalkState};
use rmcp::schemars;
use serde::Deserialize;

use crate::sandbox::WorkspaceSandbox;

const DEFAULT_MAX_READ_BYTES: usize = 65_536;
const HARD_MAX_READ_BYTES: usize = 512 * 1024;
const MAX_IMAGE_READ_BYTES: u64 = 5 * 1024 * 1024;
const MAX_SEARCH_FILE_BYTES: u64 = 16 * 1024 * 1024;
const BINARY_SNIFF_BYTES: usize = 8192;

/// Output returned by [`read_file_impl`] supporting UTF-8 text and multimodal images.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadFileOutput {
    Text(String),
    Image {
        mime_type: String,
        data_base64: String,
        description: String,
    },
}

/// Parameters for `read_file`.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ReadFileParams {
    /// File path (absolute inside workspace or relative to primary workspace root).
    pub path: String,
    /// Optional 1-based starting line number (inclusive, text files only).
    pub start_line: Option<usize>,
    /// Optional 1-based ending line number (inclusive, text files only).
    pub end_line: Option<usize>,
    /// Maximum UTF-8 bytes to return (default 65536, max 524288, text files only).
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

/// Parameters for `glob_files`.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct GlobFilesParams {
    /// Glob pattern matched against relative paths (e.g. `**/*.rs`, `src/**/*.tsx`).
    pub pattern: String,
    /// Base directory to search (defaults to primary workspace root).
    pub path: Option<String>,
    /// Include hidden files and directories (default false).
    pub include_hidden: Option<bool>,
    /// Maximum number of matching paths to return (default 200, max 1000).
    pub max_results: Option<usize>,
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

/// Read a UTF-8 text file (or supported image file) within the sandbox.
pub async fn read_file_impl(
    sandbox: &WorkspaceSandbox,
    params: &ReadFileParams,
) -> Result<ReadFileOutput, String> {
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
) -> Result<ReadFileOutput, String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("failed to stat file: {e}"))?;
    if !meta.is_file() {
        return Err(format!("`{}` is not a regular file", path.display()));
    }

    let mut file = std::fs::File::open(path).map_err(|e| format!("failed to open file: {e}"))?;
    let mut head = [0u8; BINARY_SNIFF_BYTES];
    let n = file
        .read(&mut head)
        .map_err(|e| format!("failed to read file: {e}"))?;

    if let Some(mime) = detect_supported_image_mime(path, &head[..n]) {
        return read_image_sync(path, &head[..n], file, mime, meta.len());
    }

    if head[..n].contains(&0) {
        let mime = mime_guess::from_path(path).first_or_octet_stream();
        return Err(format!(
            "refusing to read binary file `{}` (mime: {}, size: {} bytes)",
            path.display(),
            mime,
            meta.len()
        ));
    }

    let mut reader = BufReader::new(Cursor::new(&head[..n]).chain(file));
    let mut out = String::with_capacity(max_bytes.min(meta.len() as usize).min(65_536));
    let mut line_buf = String::new();
    let mut formatted = String::new();
    let mut truncated = false;
    let mut total_lines = 0usize;

    loop {
        line_buf.clear();
        let bytes_read = reader
            .read_line(&mut line_buf)
            .map_err(|e| format!("file is not valid UTF-8 text: {e}"))?;
        if bytes_read == 0 {
            break;
        }
        let line_no = total_lines + 1;
        total_lines = line_no;
        if line_no < start_line {
            continue;
        }
        if end_line.is_some_and(|end| line_no > end) {
            break;
        }
        let line = line_buf.strip_suffix('\n').unwrap_or(&line_buf);
        let line = line.strip_suffix('\r').unwrap_or(line);

        formatted.clear();
        let _ = writeln!(&mut formatted, "{line_no:>5} | {line}");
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
    Ok(ReadFileOutput::Text(out))
}

fn read_image_sync(
    path: &Path,
    head: &[u8],
    mut rest: std::fs::File,
    mime: &'static str,
    size: u64,
) -> Result<ReadFileOutput, String> {
    if size > MAX_IMAGE_READ_BYTES {
        return Err(format!(
            "image `{}` is too large ({size} bytes; max {MAX_IMAGE_READ_BYTES} bytes)",
            path.display()
        ));
    }
    let mut bytes = Vec::with_capacity(size as usize);
    bytes.extend_from_slice(head);
    rest.read_to_end(&mut bytes)
        .map_err(|e| format!("failed to read image: {e}"))?;
    let data_base64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
    Ok(ReadFileOutput::Image {
        mime_type: mime.to_string(),
        data_base64,
        description: format!("Image `{}` ({mime}, {} bytes)", path.display(), bytes.len()),
    })
}

fn detect_supported_image_mime(path: &Path, head: &[u8]) -> Option<&'static str> {
    if head.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some("image/png");
    }
    if head.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Some("image/jpeg");
    }
    if head.starts_with(b"GIF87a") || head.starts_with(b"GIF89a") {
        return Some("image/gif");
    }
    if head.len() >= 12 && &head[0..4] == b"RIFF" && &head[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        _ => None,
    }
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
    let sandbox = sandbox.clone();

    tokio::task::spawn_blocking(move || list_dir_sync(&sandbox, &target, max_depth, include_hidden))
        .await
        .map_err(|e| format!("list_dir task failed: {e}"))?
}

fn list_dir_sync(
    sandbox: &WorkspaceSandbox,
    root: &Path,
    max_depth: usize,
    include_hidden: bool,
) -> Result<String, String> {
    if !root.is_dir() {
        return Err(format!("`{}` is not a directory", root.display()));
    }
    let mut entries = Vec::new();
    let filter_sandbox = sandbox.clone();
    let walker = WalkBuilder::new(root)
        .max_depth(Some(max_depth))
        .hidden(!include_hidden)
        .git_ignore(true)
        .sort_by_file_name(|a, b| a.cmp(b))
        .filter_entry(move |entry| entry.depth() == 0 || !filter_sandbox.is_denied(entry.path()))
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
        let suffix = if entry.file_type().is_some_and(|ft| ft.is_dir()) {
            "/"
        } else {
            ""
        };
        entries.push(format!("{}{}", rel.display(), suffix));
        if entries.len() >= 500 {
            entries.push("... [truncated at 500 entries]".to_string());
            break;
        }
    }
    Ok(entries.join("\n"))
}

/// Find files matching a glob pattern within the sandbox, respecting `.gitignore`.
pub async fn glob_files_impl(
    sandbox: &WorkspaceSandbox,
    params: &GlobFilesParams,
) -> Result<String, String> {
    let matcher = Glob::new(params.pattern.trim())
        .map_err(|e| format!("invalid glob pattern: {e}"))?
        .compile_matcher();
    let target = match params.path.as_deref() {
        Some(p) if !p.trim().is_empty() => {
            sandbox.resolve_existing(p).map_err(|e| e.to_string())?
        }
        _ => sandbox.primary_root().to_path_buf(),
    };
    let include_hidden = params.include_hidden.unwrap_or(false);
    let max_results = params.max_results.unwrap_or(200).clamp(1, 1000);
    let sandbox = sandbox.clone();

    tokio::task::spawn_blocking(move || {
        glob_files_sync(&sandbox, &target, &matcher, include_hidden, max_results)
    })
    .await
    .map_err(|e| format!("glob_files task failed: {e}"))?
}

fn glob_files_sync(
    sandbox: &WorkspaceSandbox,
    root: &Path,
    matcher: &globset::GlobMatcher,
    include_hidden: bool,
    max_results: usize,
) -> Result<String, String> {
    if !root.is_dir() {
        return Err(format!("`{}` is not a directory", root.display()));
    }
    let matches = Mutex::new(Vec::<String>::new());
    let found_count = AtomicUsize::new(0);
    let truncated = AtomicBool::new(false);
    let filter_sandbox = sandbox.clone();

    let walker = WalkBuilder::new(root)
        .hidden(!include_hidden)
        .git_ignore(true)
        .filter_entry(move |entry| entry.depth() == 0 || !filter_sandbox.is_denied(entry.path()))
        .build_parallel();

    walker.run(|| {
        Box::new(|result| {
            visit_glob_entry(
                result,
                root,
                matcher,
                max_results,
                &found_count,
                &truncated,
                &matches,
            )
        })
    });

    let mut collected = matches.into_inner().unwrap_or_default();
    collected.sort();
    if collected.len() > max_results {
        collected.truncate(max_results);
        truncated.store(true, Ordering::Relaxed);
    }

    if collected.is_empty() {
        Ok("No matching files found.".to_string())
    } else {
        if truncated.load(Ordering::Relaxed) {
            collected.push(format!("... [truncated at {max_results} entries]"));
        }
        Ok(collected.join("\n"))
    }
}

fn visit_glob_entry(
    result: Result<ignore::DirEntry, ignore::Error>,
    root: &Path,
    matcher: &globset::GlobMatcher,
    max_results: usize,
    found_count: &AtomicUsize,
    truncated: &AtomicBool,
    matches: &Mutex<Vec<String>>,
) -> WalkState {
    if found_count.load(Ordering::Relaxed) >= max_results {
        truncated.store(true, Ordering::Relaxed);
        return WalkState::Quit;
    }
    let Ok(entry) = result else {
        return WalkState::Continue;
    };
    let path = entry.path();
    if path == root {
        return WalkState::Continue;
    }
    let rel = path.strip_prefix(root).unwrap_or(path);
    let Some(normalized) = match_relative_glob(rel, matcher) else {
        return WalkState::Continue;
    };

    let prev = found_count.fetch_add(1, Ordering::Relaxed);
    if prev >= max_results {
        truncated.store(true, Ordering::Relaxed);
        return WalkState::Quit;
    }
    let suffix = if entry.file_type().is_some_and(|ft| ft.is_dir()) {
        "/"
    } else {
        ""
    };
    if let Ok(mut guard) = matches.lock() {
        guard.push(format!("{normalized}{suffix}"));
    }
    if prev + 1 >= max_results {
        truncated.store(true, Ordering::Relaxed);
        return WalkState::Quit;
    }
    WalkState::Continue
}

fn match_relative_glob(rel: &Path, matcher: &globset::GlobMatcher) -> Option<String> {
    #[cfg(unix)]
    {
        matcher
            .is_match(rel)
            .then(|| rel.to_string_lossy().into_owned())
    }
    #[cfg(not(unix))]
    {
        let normalized = rel.to_string_lossy().replace('\\', "/");
        matcher.is_match(&normalized).then_some(normalized)
    }
}

/// Search text files in the workspace using a regular expression powered by ripgrep's engine.
pub async fn search_files_impl(
    sandbox: &WorkspaceSandbox,
    params: &SearchFilesParams,
) -> Result<String, String> {
    let matcher = RegexMatcherBuilder::new()
        .build(&params.pattern)
        .map_err(|e| format!("invalid regex: {e}"))?;
    let target = match params.path.as_deref() {
        Some(p) if !p.trim().is_empty() => {
            sandbox.resolve_existing(p).map_err(|e| e.to_string())?
        }
        _ => sandbox.primary_root().to_path_buf(),
    };
    let max_results = params.max_results.unwrap_or(100).clamp(1, 500);
    let sandbox = sandbox.clone();

    tokio::task::spawn_blocking(move || search_files_sync(&sandbox, &target, &matcher, max_results))
        .await
        .map_err(|e| format!("search task failed: {e}"))?
}

struct CollectSink<'a> {
    rel: &'a str,
    max_results: usize,
    found_count: &'a AtomicUsize,
    local_matches: &'a mut Vec<(String, usize, String)>,
}

impl Sink for CollectSink<'_> {
    type Error = std::io::Error;

    fn matched(&mut self, _searcher: &Searcher, mat: &SinkMatch<'_>) -> Result<bool, Self::Error> {
        let prev = self.found_count.fetch_add(1, Ordering::Relaxed);
        if prev >= self.max_results {
            return Ok(false);
        }
        let line_no = mat.line_number().unwrap_or(0) as usize;
        let trimmed = strip_line_ending(mat.bytes());
        let line = String::from_utf8_lossy(trimmed).into_owned();
        self.local_matches
            .push((self.rel.to_string(), line_no, line));
        Ok(prev + 1 < self.max_results)
    }
}

fn strip_line_ending(bytes: &[u8]) -> &[u8] {
    let bytes = bytes.strip_suffix(b"\n").unwrap_or(bytes);
    bytes.strip_suffix(b"\r").unwrap_or(bytes)
}

fn search_files_sync(
    sandbox: &WorkspaceSandbox,
    root: &Path,
    matcher: &RegexMatcher,
    max_results: usize,
) -> Result<String, String> {
    let matches = Mutex::new(Vec::<(String, usize, String)>::new());
    let found_count = AtomicUsize::new(0);
    let filter_sandbox = sandbox.clone();

    let walker = WalkBuilder::new(root)
        .hidden(false)
        .git_ignore(true)
        .filter_entry(move |entry| {
            if entry.depth() == 0 {
                return true;
            }
            if entry.file_name() == ".git" && entry.file_type().is_some_and(|ft| ft.is_dir()) {
                return false;
            }
            !filter_sandbox.is_denied(entry.path())
        })
        .build_parallel();

    walker.run(|| {
        // Allocate one reusable 64 KiB read-buffered Searcher per worker thread.
        // Keep mmap disabled to avoid SIGBUS if another process truncates a workspace file.
        let mut searcher = SearcherBuilder::new()
            .binary_detection(BinaryDetection::quit(b'\x00'))
            .line_number(true)
            .build();
        let mut local = Vec::new();
        let matches = &matches;
        let found_count = &found_count;
        Box::new(move |result| {
            if found_count.load(Ordering::Relaxed) >= max_results {
                return WalkState::Quit;
            }
            let Ok(entry) = result else {
                return WalkState::Continue;
            };
            if !entry.file_type().is_some_and(|ft| ft.is_file()) {
                return WalkState::Continue;
            }
            if entry
                .metadata()
                .is_ok_and(|m| m.len() > MAX_SEARCH_FILE_BYTES)
            {
                return WalkState::Continue;
            }

            let file_path = entry.path();
            let rel_path = file_path
                .strip_prefix(root)
                .ok()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or_else(|| file_path.file_name().map(Path::new).unwrap_or(file_path));
            let rel = rel_path.to_string_lossy();

            local.clear();
            let mut sink = CollectSink {
                rel: &rel,
                max_results,
                found_count,
                local_matches: &mut local,
            };
            let _ = searcher.search_path(matcher, file_path, &mut sink);
            if !local.is_empty()
                && let Ok(mut guard) = matches.lock()
            {
                guard.extend(local.drain(..));
            }
            if found_count.load(Ordering::Relaxed) >= max_results {
                WalkState::Quit
            } else {
                WalkState::Continue
            }
        })
    });

    let mut collected = matches.into_inner().unwrap_or_default();
    if collected.is_empty() {
        return Ok("No matches found.".to_string());
    }
    collected.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    collected.truncate(max_results);
    let formatted: Vec<String> = collected
        .into_iter()
        .map(|(rel, line_no, line)| format!("{rel}:{line_no}: {line}"))
        .collect();
    Ok(formatted.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[tokio::test]
    async fn read_file_ranges_image_and_rejects_other_binary() {
        let dir = TempDir::new().expect("tempdir");
        std::fs::write(dir.path().join("a.txt"), "one\ntwo\nthree\nfour\n").expect("write text");
        std::fs::write(dir.path().join("bin.dat"), b"\x00\x01\x02").expect("write bin");
        let tiny_png = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR";
        std::fs::write(dir.path().join("shot.png"), tiny_png).expect("write png");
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
        let ReadFileOutput::Text(slice_text) = slice else {
            panic!("expected text output");
        };
        assert!(slice_text.contains("2 | two"));
        assert!(slice_text.contains("3 | three"));
        assert!(!slice_text.contains("1 | one"));

        let img = read_file_impl(
            &sandbox,
            &ReadFileParams {
                path: "shot.png".into(),
                start_line: None,
                end_line: None,
                max_bytes: None,
            },
        )
        .await
        .expect("read image");
        match img {
            ReadFileOutput::Image {
                mime_type,
                data_base64,
                ..
            } => {
                assert_eq!(mime_type, "image/png");
                assert!(!data_base64.is_empty());
            }
            _ => panic!("expected image output"),
        }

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
    async fn list_glob_and_search_work_inside_workspace() {
        let dir = TempDir::new().expect("tempdir");
        std::fs::create_dir_all(dir.path().join("src")).expect("mkdir");
        std::fs::write(dir.path().join("src/lib.rs"), "pub fn ping() {}\n").expect("write");
        std::fs::write(dir.path().join("README.md"), "# demo\n").expect("write readme");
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

        let globbed = glob_files_impl(
            &sandbox,
            &GlobFilesParams {
                pattern: "**/*.rs".into(),
                path: None,
                include_hidden: None,
                max_results: None,
            },
        )
        .await
        .expect("glob");
        assert_eq!(globbed.trim(), "src/lib.rs");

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

    #[tokio::test]
    async fn sensitive_files_are_skipped_by_list_glob_search_and_read() {
        let dir = TempDir::new().expect("tempdir");
        std::fs::write(dir.path().join(".env"), "API_KEY=secret123\n").expect("write env");
        std::fs::write(dir.path().join(".env.example"), "API_KEY=example\n")
            .expect("write example");
        std::fs::write(dir.path().join("ok.txt"), "API_KEY=public\n").expect("write ok");
        let sandbox = WorkspaceSandbox::with_config(
            vec![dir.path().to_path_buf()],
            &crate::config::SandboxConfig::default(),
        )
        .expect("sandbox");

        let listing = list_dir_impl(
            &sandbox,
            &ListDirParams {
                path: None,
                max_depth: None,
                include_hidden: Some(true),
            },
        )
        .await
        .expect("list");
        assert!(!listing.lines().any(|line| line == ".env"));
        assert!(listing.contains(".env.example"));
        assert!(listing.contains("ok.txt"));

        let globbed = glob_files_impl(
            &sandbox,
            &GlobFilesParams {
                pattern: "**/.env*".into(),
                path: None,
                include_hidden: Some(true),
                max_results: None,
            },
        )
        .await
        .expect("glob");
        assert_eq!(globbed.trim(), ".env.example");

        let found = search_files_impl(
            &sandbox,
            &SearchFilesParams {
                pattern: "API_KEY".into(),
                path: None,
                max_results: None,
            },
        )
        .await
        .expect("search");
        assert!(!found.contains("secret123"));
        assert!(found.contains("ok.txt"));

        assert!(
            read_file_impl(
                &sandbox,
                &ReadFileParams {
                    path: ".env".into(),
                    start_line: None,
                    end_line: None,
                    max_bytes: None,
                },
            )
            .await
            .is_err()
        );
    }
}
