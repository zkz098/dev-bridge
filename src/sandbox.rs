use std::path::{Component, Path, PathBuf};

use thiserror::Error;

/// Enforces that all file and shell operations stay inside configured workspace roots.
#[derive(Debug, Clone)]
pub struct WorkspaceSandbox {
    roots: Vec<PathBuf>,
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
}

impl WorkspaceSandbox {
    /// Create a new sandbox by canonicalizing every configured workspace root.
    pub fn new(roots: Vec<PathBuf>) -> Result<Self, SandboxError> {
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
        Ok(Self { roots: canonical })
    }

    /// Return the canonicalized workspace roots.
    pub fn roots(&self) -> &[PathBuf] {
        &self.roots
    }

    /// Return the primary (first) canonical workspace root.
    pub fn primary_root(&self) -> &Path {
        &self.roots[0]
    }

    /// Resolve an existing path (file or directory), rejecting symlink/traversal escapes.
    pub fn resolve_existing(&self, raw: &str) -> Result<PathBuf, SandboxError> {
        let candidate = self.to_candidate(raw)?;
        let canonical =
            std::fs::canonicalize(&candidate).map_err(|source| SandboxError::ResolveFailed {
                path: candidate.display().to_string(),
                source,
            })?;
        self.ensure_within_roots(&canonical)?;
        Ok(canonical)
    }

    /// Resolve a target path for write/create operations (file may not exist yet).
    pub fn resolve_for_write(&self, raw: &str) -> Result<PathBuf, SandboxError> {
        let candidate = self.to_candidate(raw)?;
        if candidate.exists() || std::fs::symlink_metadata(&candidate).is_ok() {
            return self.resolve_existing_for_write(&candidate);
        }
        self.resolve_nonexistent_for_write(&candidate)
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
        if self.roots.iter().any(|root| canonical.starts_with(root)) {
            Ok(())
        } else {
            Err(SandboxError::OutsideWorkspace(
                canonical.display().to_string(),
            ))
        }
    }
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
}
