//! Pure-Rust embedded persistence backed by `redb` for audit entries and rollback snapshots.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use chrono::{DateTime, Utc};
use redb::{Database, ReadableDatabase, ReadableTable, ReadableTableMetadata, TableDefinition};
use serde::{Deserialize, Serialize};
use thiserror::Error;

const AUDIT_ENTRIES: TableDefinition<(u64, u64), &[u8]> = TableDefinition::new("audit_entries");
const AUDIT_ROLLBACK_INDEX: TableDefinition<&str, (u64, u64)> =
    TableDefinition::new("audit_rollback_index");
const META: TableDefinition<&str, u64> = TableDefinition::new("meta");
const ROLLBACK_META: TableDefinition<&str, &[u8]> = TableDefinition::new("rollback_meta");
const ROLLBACK_BLOBS: TableDefinition<(&str, u32), &[u8]> = TableDefinition::new("rollback_blobs");
const ROLLBACK_ORDER: TableDefinition<u64, &str> = TableDefinition::new("rollback_order");
const META_KEY_MAX_SEQ: &str = "max_seq";

/// Errors produced by [`RedbStore`].
#[derive(Debug, Error)]
pub enum StorageError {
    #[error("failed to create storage directory `{path}`: {source}")]
    CreateDir {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("redb database error: {0}")]
    Database(#[from] redb::DatabaseError),
    #[error("redb transaction error: {0}")]
    Transaction(#[from] redb::TransactionError),
    #[error("redb table error: {0}")]
    Table(#[from] redb::TableError),
    #[error("redb storage error: {0}")]
    Storage(#[from] redb::StorageError),
    #[error("redb commit error: {0}")]
    Commit(#[from] redb::CommitError),
    #[error("serialization error: {0}")]
    Serde(#[from] serde_json::Error),
}

/// Persisted audit record schema.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredAuditEntry {
    pub timestamp: DateTime<Utc>,
    pub actor: String,
    pub tool: String,
    pub summary: String,
    pub outcome: String,
    pub duration_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rollback_id: Option<String>,
    #[serde(default)]
    pub rolled_back: bool,
}

/// Persisted rollback file backup entry (with optional raw bytes).
#[derive(Debug, Clone)]
pub struct StoredBackupEntry {
    pub path: PathBuf,
    pub previous: Option<Vec<u8>>,
}

/// Persisted rollback snapshot payload.
#[derive(Debug, Clone)]
pub struct StoredRollbackSnapshot {
    pub id: String,
    pub created_at: DateTime<Utc>,
    pub tool: String,
    pub summary: String,
    pub rolled_back: bool,
    pub entries: Vec<StoredBackupEntry>,
}

#[derive(Debug, Serialize, Deserialize)]
struct StoredBackupEntryMeta {
    path: PathBuf,
    has_previous: bool,
}

#[derive(Debug, Serialize, Deserialize)]
struct StoredRollbackMeta {
    id: String,
    created_at: DateTime<Utc>,
    tool: String,
    summary: String,
    rolled_back: bool,
    entries: Vec<StoredBackupEntryMeta>,
}

/// Thread-safe handle around a single-file `redb` database.
#[derive(Debug, Clone)]
pub struct RedbStore {
    path: PathBuf,
    db: Arc<Database>,
    next_seq: Arc<AtomicU64>,
}

impl RedbStore {
    /// Open or create a `redb` database at `path` and initialize required tables.
    pub fn open(path: &Path) -> Result<Self, StorageError> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent).map_err(|source| StorageError::CreateDir {
                path: parent.display().to_string(),
                source,
            })?;
        }

        let db = Database::create(path)?;
        {
            let write_txn = db.begin_write()?;
            write_txn.open_table(AUDIT_ENTRIES)?;
            write_txn.open_table(AUDIT_ROLLBACK_INDEX)?;
            write_txn.open_table(META)?;
            write_txn.open_table(ROLLBACK_META)?;
            write_txn.open_table(ROLLBACK_BLOBS)?;
            write_txn.open_table(ROLLBACK_ORDER)?;
            write_txn.commit()?;
        }

        let max_seq = read_or_init_max_sequence(&db)?;
        Ok(Self {
            path: path.to_path_buf(),
            db: Arc::new(db),
            next_seq: Arc::new(AtomicU64::new(max_seq.saturating_add(1))),
        })
    }

    /// Path to the backing `.redb` file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Insert an audit entry and prune oldest entries exceeding `capacity`.
    pub fn insert_audit(
        &self,
        entry: &StoredAuditEntry,
        capacity: usize,
    ) -> Result<(), StorageError> {
        self.insert_audit_batch(std::slice::from_ref(entry), capacity)
    }

    /// Insert a batch of audit entries in a single transaction and prune oldest entries exceeding `capacity`.
    pub fn insert_audit_batch(
        &self,
        entries: &[StoredAuditEntry],
        capacity: usize,
    ) -> Result<(), StorageError> {
        if entries.is_empty() {
            return Ok(());
        }
        let cap = capacity.max(1) as u64;
        let mut encoded = Vec::with_capacity(entries.len());
        let mut max_seq = 0u64;
        for entry in entries {
            let ts_ms = entry.timestamp.timestamp_millis().max(0) as u64;
            let seq = self.next_seq.fetch_add(1, Ordering::Relaxed);
            max_seq = max_seq.max(seq);
            let payload = serde_json::to_vec(entry)?;
            encoded.push(((ts_ms, seq), entry.rollback_id.as_deref(), payload));
        }

        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(AUDIT_ENTRIES)?;
            let mut rb_idx = write_txn.open_table(AUDIT_ROLLBACK_INDEX)?;
            let mut meta = write_txn.open_table(META)?;
            for (key, rollback_id, payload) in &encoded {
                table.insert(*key, payload.as_slice())?;
                if let Some(rb_id) = rollback_id {
                    rb_idx.insert(*rb_id, *key)?;
                }
            }
            while table.len()? > cap {
                let Some((_, evicted_val)) = table.pop_first()? else {
                    break;
                };
                if let Ok(evicted) = serde_json::from_slice::<StoredAuditEntry>(evicted_val.value())
                    && let Some(rb_id) = evicted.rollback_id.as_deref()
                {
                    rb_idx.remove(rb_id)?;
                }
            }
            let current_max = meta.get(META_KEY_MAX_SEQ)?.map(|g| g.value()).unwrap_or(0);
            if max_seq > current_max {
                meta.insert(META_KEY_MAX_SEQ, max_seq)?;
            }
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Mark any stored audit entry referencing `rollback_id` as rolled back.
    pub fn mark_audit_rolled_back(&self, rollback_id: &str) -> Result<(), StorageError> {
        let write_txn = self.db.begin_write()?;
        let indexed_key = {
            let rb_idx = write_txn.open_table(AUDIT_ROLLBACK_INDEX)?;
            rb_idx.get(rollback_id)?.map(|g| g.value())
        };

        if let Some(key) = indexed_key {
            let mut table = write_txn.open_table(AUDIT_ENTRIES)?;
            let updated = {
                if let Some(val_guard) = table.get(key)? {
                    let mut entry: StoredAuditEntry = serde_json::from_slice(val_guard.value())?;
                    if !entry.rolled_back {
                        entry.rolled_back = true;
                        Some(serde_json::to_vec(&entry)?)
                    } else {
                        None
                    }
                } else {
                    None
                }
            };
            if let Some(payload) = updated {
                table.insert(key, payload.as_slice())?;
            }
        } else {
            // Backwards-compatible fallback for legacy databases created before AUDIT_ROLLBACK_INDEX.
            let updates = {
                let table = write_txn.open_table(AUDIT_ENTRIES)?;
                collect_audit_rollback_updates(&table, rollback_id)?
            };
            if !updates.is_empty() {
                let mut table = write_txn.open_table(AUDIT_ENTRIES)?;
                for (key, payload) in updates {
                    table.insert(key, payload.as_slice())?;
                }
            }
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Query audit entries newest-first with optional substring filters.
    pub fn query_audit(
        &self,
        limit: usize,
        tool: Option<&str>,
        actor: Option<&str>,
        outcome: Option<&str>,
    ) -> Result<Vec<StoredAuditEntry>, StorageError> {
        let tool_q = normalize_needle(tool);
        let actor_q = normalize_needle(actor);
        let outcome_q = normalize_needle(outcome);

        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(AUDIT_ENTRIES)?;
        let mut results = Vec::new();
        for item in table.iter()?.rev() {
            let (_, val_guard) = item?;
            let entry: StoredAuditEntry = serde_json::from_slice(val_guard.value())?;
            if audit_matches(
                &entry,
                tool_q.as_deref(),
                actor_q.as_deref(),
                outcome_q.as_deref(),
            ) {
                results.push(entry);
                if results.len() >= limit {
                    break;
                }
            }
        }
        Ok(results)
    }

    /// Persist a rollback snapshot and prune oldest snapshots exceeding `capacity`.
    pub fn insert_rollback(
        &self,
        snap: &StoredRollbackSnapshot,
        capacity: usize,
    ) -> Result<(), StorageError> {
        let cap = capacity.max(1) as u64;
        let meta = StoredRollbackMeta {
            id: snap.id.clone(),
            created_at: snap.created_at,
            tool: snap.tool.clone(),
            summary: snap.summary.clone(),
            rolled_back: snap.rolled_back,
            entries: snap
                .entries
                .iter()
                .map(|e| StoredBackupEntryMeta {
                    path: e.path.clone(),
                    has_previous: e.previous.is_some(),
                })
                .collect(),
        };
        let meta_bytes = serde_json::to_vec(&meta)?;
        let seq = self.next_seq.fetch_add(1, Ordering::Relaxed);

        let write_txn = self.db.begin_write()?;
        {
            let mut meta_table = write_txn.open_table(ROLLBACK_META)?;
            let mut blobs_table = write_txn.open_table(ROLLBACK_BLOBS)?;
            let mut order_table = write_txn.open_table(ROLLBACK_ORDER)?;

            meta_table.insert(snap.id.as_str(), meta_bytes.as_slice())?;
            for (idx, entry) in snap.entries.iter().enumerate() {
                if let Some(bytes) = &entry.previous {
                    blobs_table.insert((snap.id.as_str(), idx as u32), bytes.as_slice())?;
                }
            }
            order_table.insert(seq, snap.id.as_str())?;
            let mut meta_tbl = write_txn.open_table(META)?;
            let current_max = meta_tbl
                .get(META_KEY_MAX_SEQ)?
                .map(|g| g.value())
                .unwrap_or(0);
            if seq > current_max {
                meta_tbl.insert(META_KEY_MAX_SEQ, seq)?;
            }

            prune_old_rollbacks(&mut order_table, &mut meta_table, &mut blobs_table, cap)?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Load a persisted rollback snapshot and its file backup bytes by ID.
    pub fn load_rollback(&self, id: &str) -> Result<Option<StoredRollbackSnapshot>, StorageError> {
        let read_txn = self.db.begin_read()?;
        let meta_table = read_txn.open_table(ROLLBACK_META)?;
        let blobs_table = read_txn.open_table(ROLLBACK_BLOBS)?;

        let Some(meta_guard) = meta_table.get(id)? else {
            return Ok(None);
        };
        let meta: StoredRollbackMeta = serde_json::from_slice(meta_guard.value())?;
        let mut entries = Vec::with_capacity(meta.entries.len());
        for (idx, item) in meta.entries.into_iter().enumerate() {
            let previous = if item.has_previous {
                blobs_table
                    .get((id, idx as u32))?
                    .map(|g| g.value().to_vec())
            } else {
                None
            };
            entries.push(StoredBackupEntry {
                path: item.path,
                previous,
            });
        }

        Ok(Some(StoredRollbackSnapshot {
            id: meta.id,
            created_at: meta.created_at,
            tool: meta.tool,
            summary: meta.summary,
            rolled_back: meta.rolled_back,
            entries,
        }))
    }

    /// Mark snapshot `id` as rolled back in persistent metadata.
    pub fn mark_rollback_done(&self, id: &str) -> Result<(), StorageError> {
        let write_txn = self.db.begin_write()?;
        {
            let mut meta_table = write_txn.open_table(ROLLBACK_META)?;
            let updated = {
                let Some(meta_guard) = meta_table.get(id)? else {
                    return Ok(());
                };
                let mut meta: StoredRollbackMeta = serde_json::from_slice(meta_guard.value())?;
                meta.rolled_back = true;
                serde_json::to_vec(&meta)?
            };
            meta_table.insert(id, updated.as_slice())?;
        }
        write_txn.commit()?;
        Ok(())
    }
}

fn read_or_init_max_sequence(db: &Database) -> Result<u64, StorageError> {
    {
        let read_txn = db.begin_read()?;
        let meta_table = read_txn.open_table(META)?;
        if let Some(guard) = meta_table.get(META_KEY_MAX_SEQ)? {
            return Ok(guard.value());
        }
    }

    // One-time migration fallback for existing databases without META_KEY_MAX_SEQ.
    let mut max_seq = 0u64;
    {
        let read_txn = db.begin_read()?;
        let audit_table = read_txn.open_table(AUDIT_ENTRIES)?;
        let order_table = read_txn.open_table(ROLLBACK_ORDER)?;
        for item in audit_table.iter()? {
            let (k, _) = item?;
            max_seq = max_seq.max(k.value().1);
        }
        if let Some(last) = order_table.last()? {
            max_seq = max_seq.max(last.0.value());
        }
    }
    let write_txn = db.begin_write()?;
    {
        let mut meta_table = write_txn.open_table(META)?;
        meta_table.insert(META_KEY_MAX_SEQ, max_seq)?;
    }
    write_txn.commit()?;
    Ok(max_seq)
}

type AuditKeyValue = ((u64, u64), Vec<u8>);

fn collect_audit_rollback_updates(
    table: &redb::Table<'_, (u64, u64), &[u8]>,
    rollback_id: &str,
) -> Result<Vec<AuditKeyValue>, StorageError> {
    let mut updates = Vec::new();
    for item in table.iter()? {
        let (key_guard, val_guard) = item?;
        let mut entry: StoredAuditEntry = serde_json::from_slice(val_guard.value())?;
        if entry.rollback_id.as_deref() == Some(rollback_id) && !entry.rolled_back {
            entry.rolled_back = true;
            updates.push((key_guard.value(), serde_json::to_vec(&entry)?));
        }
    }
    Ok(updates)
}

fn prune_old_rollbacks(
    order_table: &mut redb::Table<'_, u64, &str>,
    meta_table: &mut redb::Table<'_, &str, &[u8]>,
    blobs_table: &mut redb::Table<'_, (&str, u32), &[u8]>,
    cap: u64,
) -> Result<(), StorageError> {
    while order_table.len()? > cap {
        let Some((_, old_id_guard)) = order_table.pop_first()? else {
            break;
        };
        let old_id = old_id_guard.value().to_string();
        meta_table.remove(old_id.as_str())?;
        blobs_table.retain_in(
            (old_id.as_str(), 0)..=(old_id.as_str(), u32::MAX),
            |_, _| false,
        )?;
    }
    Ok(())
}

fn normalize_needle(needle: Option<&str>) -> Option<String> {
    needle
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase)
}

fn audit_matches(
    entry: &StoredAuditEntry,
    tool_lower: Option<&str>,
    actor_lower: Option<&str>,
    outcome_lower: Option<&str>,
) -> bool {
    matches_substr(&entry.tool, tool_lower)
        && matches_substr(&entry.actor, actor_lower)
        && matches_substr(&entry.outcome, outcome_lower)
}

fn matches_substr(haystack: &str, needle_lower: Option<&str>) -> bool {
    match needle_lower {
        None => true,
        Some(q) => haystack.to_lowercase().contains(q),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn sample_audit(tool: &str, rollback_id: Option<&str>) -> StoredAuditEntry {
        StoredAuditEntry {
            timestamp: Utc::now(),
            actor: "dev@example.com".to_string(),
            tool: tool.to_string(),
            summary: format!("summary:{tool}"),
            outcome: "ok".to_string(),
            duration_ms: 12,
            rollback_id: rollback_id.map(str::to_string),
            rolled_back: false,
        }
    }

    #[test]
    fn redb_store_persists_and_prunes_audit_across_reopen() {
        let dir = TempDir::new().expect("tempdir");
        let db_path = dir.path().join("state.redb");

        {
            let store = RedbStore::open(&db_path).expect("open store");
            store
                .insert_audit(&sample_audit("read_file", None), 2)
                .expect("insert 1");
            store
                .insert_audit(&sample_audit("edit_file", Some("rb-1")), 2)
                .expect("insert 2");
            store
                .insert_audit(&sample_audit("write_file", None), 2)
                .expect("insert 3");
            store.mark_audit_rolled_back("rb-1").expect("mark rb");
        }

        let reopened = RedbStore::open(&db_path).expect("reopen store");
        let all = reopened.query_audit(10, None, None, None).expect("query");
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].tool, "write_file");
        assert_eq!(all[1].tool, "edit_file");
        assert!(all[1].rolled_back);

        let filtered = reopened
            .query_audit(10, Some("edit"), None, None)
            .expect("filter");
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].tool, "edit_file");
    }

    #[test]
    fn redb_store_persists_and_prunes_rollbacks() {
        let dir = TempDir::new().expect("tempdir");
        let db_path = dir.path().join("rb.redb");

        {
            let store = RedbStore::open(&db_path).expect("open");
            for i in 1..=3 {
                store
                    .insert_rollback(
                        &StoredRollbackSnapshot {
                            id: format!("snap-{i}"),
                            created_at: Utc::now(),
                            tool: "write_file".into(),
                            summary: format!("file_{i}"),
                            rolled_back: false,
                            entries: vec![StoredBackupEntry {
                                path: PathBuf::from(format!("/tmp/f{i}")),
                                previous: Some(format!("bytes-{i}").into_bytes()),
                            }],
                        },
                        2,
                    )
                    .expect("insert rb");
            }
            store.mark_rollback_done("snap-3").expect("mark done");
        }

        let reopened = RedbStore::open(&db_path).expect("reopen");
        assert!(reopened.load_rollback("snap-1").expect("load 1").is_none());
        let snap2 = reopened
            .load_rollback("snap-2")
            .expect("load 2")
            .expect("snap2 exists");
        assert_eq!(snap2.entries[0].previous.as_deref(), Some(&b"bytes-2"[..]));
        let snap3 = reopened
            .load_rollback("snap-3")
            .expect("load 3")
            .expect("snap3 exists");
        assert!(snap3.rolled_back);
    }
}
