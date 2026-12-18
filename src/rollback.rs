//! In-memory file-mutation snapshots enabling one-click rollback from the WebUI Audit tab.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use serde::Serialize;
use tokio::sync::RwLock;
use tracing::warn;
use uuid::Uuid;

use crate::sandbox::WorkspaceSandbox;
use crate::storage::{RedbStore, StoredBackupEntry, StoredRollbackSnapshot};

const DEFAULT_SNAPSHOT_CAPACITY: usize = 100;
/// Maximum size in bytes of a single file captured in a rollback snapshot.
pub const MAX_BACKUP_FILE_BYTES: usize = 2 * 1024 * 1024;

/// Build a [`FileBackup`] from already-read bytes without re-reading disk, enforcing the size cap.
pub fn backup_from_bytes(path: PathBuf, previous: Option<Vec<u8>>) -> Option<FileBackup> {
    if previous
        .as_ref()
        .is_some_and(|bytes| bytes.len() > MAX_BACKUP_FILE_BYTES)
    {
        return None;
    }
    Some(FileBackup { path, previous })
}

/// Captured pre-mutation state of a single file path.
#[derive(Debug, Clone)]
pub struct FileBackup {
    /// Canonical or workspace-validated file path.
    pub path: PathBuf,
    /// `Some(bytes)` if the file existed before the operation, `None` if it was newly created.
    pub previous: Option<Vec<u8>>,
}

/// Stored rollback snapshot for a single mutating tool call.
#[derive(Debug, Clone)]
pub struct RollbackSnapshot {
    pub id: String,
    pub created_at: DateTime<Utc>,
    pub tool: String,
    pub summary: String,
    pub rolled_back: bool,
    pub entries: Vec<FileBackup>,
}

/// Outcome summary returned to the WebUI after executing a rollback.
#[derive(Debug, Clone, Serialize)]
pub struct RollbackResult {
    pub id: String,
    pub tool: String,
    pub restored: Vec<String>,
    pub removed: Vec<String>,
}

/// Bounded store of recent file-mutation snapshots (backed by `redb` or in-memory).
#[derive(Debug)]
pub struct RollbackStore {
    capacity: usize,
    inner: RwLock<StoreInner>,
    store: Option<Arc<RedbStore>>,
}

#[derive(Debug, Default)]
struct StoreInner {
    order: VecDeque<String>,
    snapshots: HashMap<String, RollbackSnapshot>,
}

impl Default for RollbackStore {
    fn default() -> Self {
        Self::new(DEFAULT_SNAPSHOT_CAPACITY)
    }
}

impl RollbackStore {
    /// Create an in-memory rollback store retaining at most `capacity` recent snapshots.
    pub fn new(capacity: usize) -> Self {
        Self::with_storage(capacity, None)
    }

    /// Create a rollback store optionally backed by persistent `RedbStore`.
    pub fn with_storage(capacity: usize, store: Option<Arc<RedbStore>>) -> Self {
        Self {
            capacity: capacity.max(1),
            inner: RwLock::new(StoreInner::default()),
            store,
        }
    }

    /// Capture a snapshot of file states before a mutation and return its snapshot ID.
    ///
    /// Returns `None` if `entries` is empty or any entry exceeds the per-file size cap.
    pub async fn record(
        &self,
        tool: impl Into<String>,
        summary: impl Into<String>,
        entries: Vec<FileBackup>,
    ) -> Option<String> {
        if entries.is_empty() {
            return None;
        }
        let oversized = entries.iter().any(|entry| {
            entry
                .previous
                .as_ref()
                .is_some_and(|b| b.len() > MAX_BACKUP_FILE_BYTES)
        });
        if oversized {
            return None;
        }

        let id = Uuid::new_v4().to_string();
        let snap = RollbackSnapshot {
            id: id.clone(),
            created_at: Utc::now(),
            tool: tool.into(),
            summary: summary.into(),
            rolled_back: false,
            entries,
        };

        if let Some(store) = &self.store {
            let store = Arc::clone(store);
            let stored = to_stored(&snap);
            let cap = self.capacity;
            match tokio::task::spawn_blocking(move || store.insert_rollback(&stored, cap)).await {
                Ok(Ok(())) => return Some(id),
                Ok(Err(err)) => {
                    warn!(error = %err, "failed to persist rollback snapshot");
                    return None;
                }
                Err(err) => {
                    warn!(error = %err, "rollback persistence task panicked");
                    return None;
                }
            }
        }

        let mut guard = self.inner.write().await;
        while guard.order.len() >= self.capacity {
            if let Some(oldest) = guard.order.pop_front() {
                guard.snapshots.remove(&oldest);
            }
        }
        guard.order.push_back(id.clone());
        guard.snapshots.insert(id.clone(), snap);
        Some(id)
    }

    /// Restore all files captured by snapshot `id` inside the current `sandbox`.
    pub async fn rollback(
        &self,
        id: &str,
        sandbox: &WorkspaceSandbox,
    ) -> Result<RollbackResult, String> {
        let snapshot = self.load_snapshot(id).await?;
        if snapshot.rolled_back {
            return Err(format!("snapshot `{id}` has already been rolled back"));
        }

        let mut restored = Vec::new();
        let mut removed = Vec::new();

        // Validate every target path against the active sandbox before mutating disk.
        let mut validated = Vec::with_capacity(snapshot.entries.len());
        for entry in snapshot.entries.iter().rev() {
            let path_str = entry.path.to_string_lossy();
            let resolved = sandbox
                .resolve_for_write(&path_str)
                .map_err(|e| format!("sandbox rejected rollback path `{path_str}`: {e}"))?;
            validated.push((resolved, &entry.previous));
        }

        for (resolved, previous) in validated {
            match previous {
                Some(bytes) => {
                    if let Some(parent) = resolved.parent() {
                        tokio::fs::create_dir_all(parent)
                            .await
                            .map_err(|e| format!("failed to recreate parent dir: {e}"))?;
                    }
                    tokio::fs::write(&resolved, bytes)
                        .await
                        .map_err(|e| format!("failed to restore `{}`: {e}", resolved.display()))?;
                    restored.push(resolved.display().to_string());
                }
                None => {
                    if resolved.exists() {
                        tokio::fs::remove_file(&resolved).await.map_err(|e| {
                            format!("failed to remove `{}`: {e}", resolved.display())
                        })?;
                    }
                    removed.push(resolved.display().to_string());
                }
            }
        }

        self.mark_done(id).await?;

        Ok(RollbackResult {
            id: id.to_string(),
            tool: snapshot.tool,
            restored,
            removed,
        })
    }

    async fn load_snapshot(&self, id: &str) -> Result<RollbackSnapshot, String> {
        if let Some(store) = &self.store {
            let store = Arc::clone(store);
            let target_id = id.to_string();
            let loaded = tokio::task::spawn_blocking(move || store.load_rollback(&target_id))
                .await
                .map_err(|e| format!("rollback load task failed: {e}"))?
                .map_err(|e| format!("failed to load rollback snapshot: {e}"))?;
            return loaded
                .map(from_stored)
                .ok_or_else(|| format!("rollback snapshot `{id}` not found or expired"));
        }

        let guard = self.inner.read().await;
        guard
            .snapshots
            .get(id)
            .cloned()
            .ok_or_else(|| format!("rollback snapshot `{id}` not found or expired"))
    }

    async fn mark_done(&self, id: &str) -> Result<(), String> {
        if let Some(store) = &self.store {
            let store = Arc::clone(store);
            let target_id = id.to_string();
            tokio::task::spawn_blocking(move || store.mark_rollback_done(&target_id))
                .await
                .map_err(|e| format!("rollback update task failed: {e}"))?
                .map_err(|e| format!("failed to mark rollback done: {e}"))?;
            return Ok(());
        }

        if let Some(snap) = self.inner.write().await.snapshots.get_mut(id) {
            snap.rolled_back = true;
        }
        Ok(())
    }
}

fn to_stored(snap: &RollbackSnapshot) -> StoredRollbackSnapshot {
    StoredRollbackSnapshot {
        id: snap.id.clone(),
        created_at: snap.created_at,
        tool: snap.tool.clone(),
        summary: snap.summary.clone(),
        rolled_back: snap.rolled_back,
        entries: snap
            .entries
            .iter()
            .map(|e| StoredBackupEntry {
                path: e.path.clone(),
                previous: e.previous.clone(),
            })
            .collect(),
    }
}

fn from_stored(snap: StoredRollbackSnapshot) -> RollbackSnapshot {
    RollbackSnapshot {
        id: snap.id,
        created_at: snap.created_at,
        tool: snap.tool,
        summary: snap.summary,
        rolled_back: snap.rolled_back,
        entries: snap
            .entries
            .into_iter()
            .map(|e| FileBackup {
                path: e.path,
                previous: e.previous,
            })
            .collect(),
    }
}

/// Helper to read existing file bytes (returns `None` when the file does not exist).
pub async fn capture_file_backup(path: &std::path::Path) -> Result<FileBackup, String> {
    let previous = if tokio::fs::try_exists(path).await.unwrap_or(false) {
        let meta = tokio::fs::metadata(path)
            .await
            .map_err(|e| format!("failed to stat `{}`: {e}", path.display()))?;
        if meta.is_file() && meta.len() <= MAX_BACKUP_FILE_BYTES as u64 {
            Some(
                tokio::fs::read(path)
                    .await
                    .map_err(|e| format!("failed to read backup `{}`: {e}", path.display()))?,
            )
        } else {
            return Err(format!(
                "file `{}` is too large or not a regular file for rollback snapshot",
                path.display()
            ));
        }
    } else {
        None
    };

    Ok(FileBackup {
        path: path.to_path_buf(),
        previous,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[tokio::test]
    async fn rollback_restores_modified_and_removes_created_files() {
        let dir = TempDir::new().expect("tempdir");
        let sandbox = WorkspaceSandbox::new(vec![dir.path().to_path_buf()]).expect("sandbox");
        let store = RollbackStore::new(10);

        let existing = dir.path().join("a.txt");
        let created = dir.path().join("b.txt");
        std::fs::write(&existing, b"before").expect("seed existing");

        let b1 = capture_file_backup(&existing)
            .await
            .expect("backup existing");
        let b2 = capture_file_backup(&created).await.expect("backup created");
        let id = store
            .record("apply_patch", "2 files", vec![b1, b2])
            .await
            .expect("snapshot id");

        std::fs::write(&existing, b"after").expect("mutate");
        std::fs::write(&created, b"new").expect("create");

        let res = store.rollback(&id, &sandbox).await.expect("rollback");
        assert_eq!(res.restored.len(), 1);
        assert_eq!(res.removed.len(), 1);
        assert_eq!(std::fs::read(&existing).expect("read"), b"before");
        assert!(!created.exists());

        // Second rollback of same snapshot is rejected.
        assert!(store.rollback(&id, &sandbox).await.is_err());
    }

    #[tokio::test]
    async fn persistent_rollback_survives_restart() {
        let dir = TempDir::new().expect("tempdir");
        let db_path = dir.path().join("rollback.redb");
        let sandbox = WorkspaceSandbox::new(vec![dir.path().to_path_buf()]).expect("sandbox");
        let target = dir.path().join("data.txt");
        std::fs::write(&target, b"v1").expect("seed");

        let snap_id = {
            let db = Arc::new(RedbStore::open(&db_path).expect("open"));
            let store = RollbackStore::with_storage(10, Some(db));
            let backup = capture_file_backup(&target).await.expect("backup");
            let id = store
                .record("edit_file", "data.txt", vec![backup])
                .await
                .expect("record");
            std::fs::write(&target, b"v2").expect("mutate");
            id
        };

        let db = Arc::new(RedbStore::open(&db_path).expect("reopen"));
        let store = RollbackStore::with_storage(10, Some(db));
        let res = store.rollback(&snap_id, &sandbox).await.expect("rollback");
        assert_eq!(res.restored.len(), 1);
        assert_eq!(std::fs::read(&target).expect("read"), b"v1");
        assert!(store.rollback(&snap_id, &sandbox).await.is_err());
    }
}
