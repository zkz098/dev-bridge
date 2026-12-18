use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use globset::{Glob, GlobSet, GlobSetBuilder};
use thiserror::Error;

use crate::config::SandboxConfig;

#[derive(Debug)]
struct SandboxInner {
    roots: Vec<PathBuf>,
    deny_set: GlobSet,
    allow_set: GlobSet,
}

/// Enforces that all file and shell operations stay inside configured workspace roots.
///
/// Cloning is an O(1) `Arc` reference-count increment so hot-path tool calls and parallel
/// directory walkers can share compiled glob automata without deep copying.
#[derive(Debug, Clone)]
pub struct WorkspaceSandbox {
    inner: Arc<SandboxInner>,
}

/// Errors returned when validating or resolving paths against the sandbox.
#[derive(Debug, Error)]
pub enum SandboxError {
    #[error("sandbox requires at least one workspace root")]
    EmptyRoots,
    #[error("workspace root `{path}` is invalid: {source}")]
    InvalidRoot {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("invalid sandbox glob `{pattern}`: {source}")]
    InvalidGlob {
        pattern: String,
        #[source]
        source: globset::Error,
    },
    #[error("empty path is not allowed")]
    EmptyPath,
    #[error("path `{0}` contains parent traversal `..` outside existing segments")]
    ParentTraversal(String),
    #[error("failed to resolve path `{path}`: {source}")]
    ResolveFailed {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("path `{0}` is outside all configured workspace roots")]
    OutsideWorkspace(String),
    #[error("path `{0}` is protected by sandbox deny_globs")]
    SensitivePathDenied(String),
}

impl WorkspaceSandbox {
    /// Create a new sandbox by canonicalizing every configured workspace root.
    pub fn new(roots: Vec<PathBuf>) -> Result<Self, SandboxError> {
        Self::with_config(
            roots,
            &SandboxConfig {
                deny_globs: Vec::new(),
                allow_globs: Vec::new(),
            },
        )
    }

    /// Create a new sandbox with workspace roots and `deny_globs`/`allow_globs` rules.
    pub fn with_config(roots: Vec<PathBuf>, cfg: &SandboxConfig) -> Result<Self, SandboxError> {
        if roots.is_empty() {
            return Err(SandboxError::EmptyRoots);
        }
        let mut canonical = Vec::with_capacity(roots.len());
        for root in roots {
            let resolved =
                std::fs::canonicalize(&root).map_err(|source| SandboxError::InvalidRoot {
                    path: root.display().to_string(),
                    source,
                })?;
            canonical.push(resolved);
        }
        let deny_set = build_glob_set(&cfg.deny_globs)?;
        let allow_set = build_glob_set(&cfg.allow_globs)?;
        Ok(Self {
            inner: Arc::new(SandboxInner {
                roots: canonical,
                deny_set,
                allow_set,
            }),
        })
    }

    /// Return the canonicalized workspace roots.
    pub fn roots(&self) -> &[PathBuf] {
        &self.inner.roots
    }

    /// Return the primary (first) canonical workspace root.
    pub fn primary_root(&self) -> &Path {
        &self.inner.roots[0]
    }

    /// Resolve an existing path (file or directory), rejecting symlink/traversal escapes.
    pub fn resolve_existing(&self, raw: &str) -> Result<PathBuf, SandboxError> {
        let candidate = self.to_candidate(raw)?;
        self.ensure_candidate_not_denied(&candidate)?;
        let canonical =
            std::fs::canonicalize(&candidate).map_err(|source| SandboxError::ResolveFailed {
                path: candidate.display().to_string(),
                source,
            })?;
        self.ensure_within_roots(&canonical)?;
        self.ensure_not_denied(&canonical)?;
        Ok(canonical)
    }

    /// Resolve a target path for write/create operations (file may not exist yet).
    pub fn resolve_for_write(&self, raw: &str) -> Result<PathBuf, SandboxError> {
        let candidate = self.to_candidate(raw)?;
        self.ensure_candidate_not_denied(&candidate)?;
        let resolved = if candidate.exists() || std::fs::symlink_metadata(&candidate).is_ok() {
            self.resolve_existing_for_write(&candidate)?
        } else {
            self.resolve_nonexistent_for_write(&candidate)?
        };
        self.ensure_not_denied(&resolved)?;
        Ok(resolved)
    }

    /// Return `true` when `path` matches `deny_globs` and is not exempted by `allow_globs`.
    pub fn is_denied(&self, path: &Path) -> bool {
        if self.inner.deny_set.is_empty() {
            return false;
        }
        #[cfg(unix)]
        {
            let mut denied = self.inner.deny_set.is_match(path);
            if !denied {
                for root in &self.inner.roots {
                    if let Ok(rel) = path.strip_prefix(root)
                        && !rel.as_os_str().is_empty()
                        && self.inner.deny_set.is_match(rel)
                    {
                        denied = true;
                        break;
                    }
                }
            }
            if !denied {
                return false;
            }
            if self.inner.allow_set.is_empty() {
                return true;
            }
            if self.inner.allow_set.is_match(path) {
                return false;
            }
            for root in &self.inner.roots {
                if let Ok(rel) = path.strip_prefix(root)
                    && !rel.as_os_str().is_empty()
                    && self.inner.allow_set.is_match(rel)
                {
                    return false;
                }
            }
            true
        }
        #[cfg(not(unix))]
        {
            let candidates = self.match_candidates(path);
            let denied = candidates.iter().any(|c| self.inner.deny_set.is_match(c));
            if !denied {
                return false;
            }
            let allowed = candidates.iter().any(|c| self.inner.allow_set.is_match(c));
            !allowed
        }
    }

    fn ensure_candidate_not_denied(&self, candidate: &Path) -> Result<(), SandboxError> {
        let normalized = lexical_normalize(candidate);
        if self.is_denied(&normalized) {
            return Err(SandboxError::SensitivePathDenied(
                normalized.display().to_string(),
            ));
        }
        Ok(())
    }

    fn ensure_not_denied(&self, path: &Path) -> Result<(), SandboxError> {
        if self.is_denied(path) {
            return Err(SandboxError::SensitivePathDenied(
                path.display().to_string(),
            ));
        }
        Ok(())
    }

    #[cfg(not(unix))]
    fn match_candidates(&self, path: &Path) -> Vec<String> {
        let mut out = Vec::with_capacity(2);
        for root in &self.inner.roots {
            if let Ok(rel) = path.strip_prefix(root) {
                let norm = rel.to_string_lossy().replace('\\', "/");
                if !norm.is_empty() {
                    out.push(norm);
                }
            }
        }
        out.push(path.to_string_lossy().replace('\\', "/"));
        out
    }

    fn to_candidate(&self, raw: &str) -> Result<PathBuf, SandboxError> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(SandboxError::EmptyPath);
        }
        let path = Path::new(trimmed);
        if path.is_absolute() {
            Ok(path.to_path_buf())
        } else {
            Ok(self.primary_root().join(path))
        }
    }

    fn resolve_existing_for_write(&self, candidate: &Path) -> Result<PathBuf, SandboxError> {
        let canonical =
            std::fs::canonicalize(candidate).map_err(|source| SandboxError::ResolveFailed {
                path: candidate.display().to_string(),
                source,
            })?;
        self.ensure_within_roots(&canonical)?;
        Ok(canonical)
    }

    fn resolve_nonexistent_for_write(&self, candidate: &Path) -> Result<PathBuf, SandboxError> {
        let mut tail_segments: Vec<std::ffi::OsString> = Vec::new();
        let mut cursor = candidate;

        while !cursor.exists() && std::fs::symlink_metadata(cursor).is_err() {
            let Some(name) = cursor.file_name() else {
                return Err(SandboxError::OutsideWorkspace(
                    candidate.display().to_string(),
                ));
            };
            tail_segments.push(name.to_os_string());
            let Some(parent) = cursor.parent() else {
                return Err(SandboxError::OutsideWorkspace(
                    candidate.display().to_string(),
                ));
            };
            cursor = parent;
        }

        // Reject any `..` in the non-existent tail or raw components after canonical ancestor check.
        if tail_segments.iter().any(|seg| seg == "..") {
            return Err(SandboxError::ParentTraversal(
                candidate.display().to_string(),
            ));
        }
        if candidate
            .components()
            .any(|c| matches!(c, Component::ParentDir))
            && tail_segments.is_empty()
        {
            return Err(SandboxError::ParentTraversal(
                candidate.display().to_string(),
            ));
        }

        let canonical_ancestor =
            std::fs::canonicalize(cursor).map_err(|source| SandboxError::ResolveFailed {
                path: cursor.display().to_string(),
                source,
            })?;
        self.ensure_within_roots(&canonical_ancestor)?;

        let mut resolved = canonical_ancestor;
        for seg in tail_segments.into_iter().rev() {
            resolved.push(seg);
        }
        Ok(resolved)
    }

    fn ensure_within_roots(&self, canonical: &Path) -> Result<(), SandboxError> {
        if self
            .inner
            .roots
            .iter()
            .any(|root| canonical.starts_with(root))
        {
            Ok(())
        } else {
            Err(SandboxError::OutsideWorkspace(
                canonical.display().to_string(),
            ))
        }
    }
}

fn build_glob_set(patterns: &[String]) -> Result<GlobSet, SandboxError> {
    let mut builder = GlobSetBuilder::new();
    for raw in patterns {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let glob = Glob::new(trimmed).map_err(|source| SandboxError::InvalidGlob {
            pattern: trimmed.to_string(),
            source,
        })?;
        builder.add(glob);
    }
    builder.build().map_err(|source| SandboxError::InvalidGlob {
        pattern: "<globset>".to_string(),
        source,
    })
}

fn lexical_normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    use tempfile::TempDir;

    #[test]
    fn resolves_relative_and_blocks_parent_escape() {
        let root = TempDir::new().expect("tempdir");
        let outside = TempDir::new().expect("outside tempdir");
        std::fs::write(root.path().join("hello.txt"), "hi").expect("write");
        std::fs::write(outside.path().join("secret.txt"), "secret").expect("write outside");

        let sandbox = WorkspaceSandbox::new(vec![root.path().to_path_buf()]).expect("sandbox");

        let ok = sandbox.resolve_existing("hello.txt").expect("in root");
        assert!(ok.ends_with("hello.txt"));

        let escaped_rel = format!(
            "../{}/secret.txt",
            outside.path().file_name().expect("name").to_string_lossy()
        );
        assert!(matches!(
            sandbox.resolve_existing(&escaped_rel),
            Err(SandboxError::OutsideWorkspace(_))
        ));
    }

    #[test]
    fn blocks_symlink_escape_for_read_and_write() {
        let root = TempDir::new().expect("tempdir");
        let outside = TempDir::new().expect("outside tempdir");
        let link_path = root.path().join("escape_link");
        symlink(outside.path(), &link_path).expect("symlink");

        let sandbox = WorkspaceSandbox::new(vec![root.path().to_path_buf()]).expect("sandbox");
        assert!(matches!(
            sandbox.resolve_for_write("escape_link/new.txt"),
            Err(SandboxError::OutsideWorkspace(_))
        ));
    }

    #[test]
    fn allows_new_nested_file_inside_root() {
        let root = TempDir::new().expect("tempdir");
        let sandbox = WorkspaceSandbox::new(vec![root.path().to_path_buf()]).expect("sandbox");

        let resolved = sandbox
            .resolve_for_write("nested/dir/new_file.rs")
            .expect("resolve new nested file");
        assert!(resolved.starts_with(std::fs::canonicalize(root.path()).expect("canon")));
        assert!(resolved.ends_with("nested/dir/new_file.rs"));
    }

    #[test]
    fn blocks_sensitive_files_and_symlinks_while_honoring_allow_globs() {
        let root = TempDir::new().expect("tempdir");
        std::fs::create_dir_all(root.path().join("sub")).expect("mkdir sub");
        std::fs::create_dir_all(root.path().join(".git")).expect("mkdir .git");
        std::fs::create_dir_all(root.path().join("certs")).expect("mkdir certs");
        std::fs::write(root.path().join(".env"), "SECRET=1").expect("write .env");
        std::fs::write(root.path().join("sub/.env.local"), "SECRET=2").expect("write .env.local");
        std::fs::write(root.path().join(".env.example"), "SECRET=example").expect("write example");
        std::fs::write(root.path().join("certs/server.key"), "KEY").expect("write key");
        std::fs::write(root.path().join(".git/config"), "[core]").expect("write git config");
        symlink(root.path().join(".env"), root.path().join("safe.txt")).expect("symlink");

        let sandbox = WorkspaceSandbox::with_config(
            vec![root.path().to_path_buf()],
            &SandboxConfig::default(),
        )
        .expect("sandbox");

        for blocked in [
            ".env",
            "sub/.env.local",
            "certs/server.key",
            ".git/config",
            "safe.txt",
        ] {
            assert!(
                matches!(
                    sandbox.resolve_existing(blocked),
                    Err(SandboxError::SensitivePathDenied(_))
                ),
                "expected `{blocked}` to be blocked"
            );
        }
        assert!(matches!(
            sandbox.resolve_for_write("sub/.env.prod"),
            Err(SandboxError::SensitivePathDenied(_))
        ));
        assert!(sandbox.resolve_existing(".env.example").is_ok());
    }
}
