use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::mpsc::{self, RecvTimeoutError, SyncSender, TrySendError};
use std::thread::JoinHandle;
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tokio::sync::{RwLock, oneshot};
use tracing::{info, warn};

use crate::storage::{RedbStore, StoredAuditEntry};

const AUDIT_QUEUE_CAPACITY: usize = 1024;
const AUDIT_BATCH_MAX: usize = 32;
const AUDIT_BATCH_COALESCE_MS: u64 = 25;

enum AuditWriteMsg {
    Insert(Box<StoredAuditEntry>),
    MarkRolledBack(String, oneshot::Sender<()>),
    Flush(oneshot::Sender<()>),
}

struct AuditWriter {
    tx: Option<SyncSender<AuditWriteMsg>>,
    handle: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for AuditWriter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuditWriter")
            .field("active", &self.tx.is_some())
            .finish()
    }
}

impl AuditWriter {
    fn spawn(store: Arc<RedbStore>, capacity: usize) -> Self {
        let (tx, rx) = mpsc::sync_channel::<AuditWriteMsg>(AUDIT_QUEUE_CAPACITY);
        let handle = std::thread::Builder::new()
            .name("dev-bridge-audit-writer".to_string())
            .spawn(move || run_audit_writer(store, capacity, rx))
            .expect("spawn audit writer thread");
        Self {
            tx: Some(tx),
            handle: Some(handle),
        }
    }

    fn enqueue(&self, entry: StoredAuditEntry) {
        let Some(tx) = &self.tx else {
            return;
        };
        match tx.try_send(AuditWriteMsg::Insert(Box::new(entry))) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => {
                warn!("audit persistence queue full; dropping persisted audit entry");
            }
            Err(TrySendError::Disconnected(_)) => {
                warn!("audit persistence worker disconnected");
            }
        }
    }

    async fn flush(&self) {
        let Some(tx) = &self.tx else {
            return;
        };
        let (ack_tx, ack_rx) = oneshot::channel();
        let tx_clone = tx.clone();
        let sent = tokio::task::spawn_blocking(move || {
            tx_clone.send(AuditWriteMsg::Flush(ack_tx)).is_ok()
        })
        .await;
        if matches!(sent, Ok(true)) {
            let _ = ack_rx.await;
        }
    }

    async fn mark_rolled_back(&self, rollback_id: String) {
        let Some(tx) = &self.tx else {
            return;
        };
        let (ack_tx, ack_rx) = oneshot::channel();
        let tx_clone = tx.clone();
        let sent = tokio::task::spawn_blocking(move || {
            tx_clone
                .send(AuditWriteMsg::MarkRolledBack(rollback_id, ack_tx))
                .is_ok()
        })
        .await;
        if matches!(sent, Ok(true)) {
            let _ = ack_rx.await;
        }
    }
}

impl Drop for AuditWriter {
    fn drop(&mut self) {
        // Drop sender first so the writer thread flushes any queued batch and exits cleanly.
        self.tx.take();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn run_audit_writer(store: Arc<RedbStore>, capacity: usize, rx: mpsc::Receiver<AuditWriteMsg>) {
    let mut batch: Vec<StoredAuditEntry> = Vec::with_capacity(AUDIT_BATCH_MAX);
    let coalesce = Duration::from_millis(AUDIT_BATCH_COALESCE_MS);

    loop {
        let first = match rx.recv() {
            Ok(msg) => msg,
            Err(_) => {
                flush_batch(&store, &mut batch, capacity);
                break;
            }
        };

        match first {
            AuditWriteMsg::Insert(entry) => {
                batch.push(*entry);
                let deadline = std::time::Instant::now() + coalesce;
                while batch.len() < AUDIT_BATCH_MAX {
                    let Some(remaining) =
                        deadline.checked_duration_since(std::time::Instant::now())
                    else {
                        break;
                    };
                    match rx.recv_timeout(remaining) {
                        Ok(AuditWriteMsg::Insert(next)) => batch.push(*next),
                        Ok(AuditWriteMsg::MarkRolledBack(rb_id, ack)) => {
                            flush_batch(&store, &mut batch, capacity);
                            if let Err(err) = store.mark_audit_rolled_back(&rb_id) {
                                warn!(error = %err, "failed to mark audit entry rolled back");
                            }
                            let _ = ack.send(());
                            break;
                        }
                        Ok(AuditWriteMsg::Flush(ack)) => {
                            flush_batch(&store, &mut batch, capacity);
                            let _ = ack.send(());
                            break;
                        }
                        Err(RecvTimeoutError::Timeout) => break,
                        Err(RecvTimeoutError::Disconnected) => {
                            flush_batch(&store, &mut batch, capacity);
                            return;
                        }
                    }
                }
                flush_batch(&store, &mut batch, capacity);
            }
            AuditWriteMsg::MarkRolledBack(rb_id, ack) => {
                flush_batch(&store, &mut batch, capacity);
                if let Err(err) = store.mark_audit_rolled_back(&rb_id) {
                    warn!(error = %err, "failed to mark audit entry rolled back");
                }
                let _ = ack.send(());
            }
            AuditWriteMsg::Flush(ack) => {
                flush_batch(&store, &mut batch, capacity);
                let _ = ack.send(());
            }
        }
    }
}

fn flush_batch(store: &RedbStore, batch: &mut Vec<StoredAuditEntry>, capacity: usize) {
    if batch.is_empty() {
        return;
    }
    if let Err(err) = store.insert_audit_batch(batch, capacity) {
        warn!(error = %err, count = batch.len(), "failed to persist audit batch");
    }
    batch.clear();
}

/// Single recorded MCP tool invocation for auditability and Phase 2 WebUI display.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditEntry {
    pub timestamp: DateTime<Utc>,
    pub actor: String,
    pub tool: String,
    pub summary: String,
    pub outcome: String,
    pub duration_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rollback_id: Option<String>,
    pub rolled_back: bool,
}

/// Optional query parameters for filtering audit log results.
#[derive(Debug, Clone, Default)]
pub struct AuditFilter {
    pub limit: usize,
    pub tool: Option<String>,
    pub actor: Option<String>,
    pub outcome: Option<String>,
}

/// Bounded audit log backed by `redb` when configured or an in-memory ring buffer otherwise.
#[derive(Debug)]
pub struct AuditLog {
    capacity: usize,
    entries: RwLock<VecDeque<AuditEntry>>,
    store: Option<Arc<RedbStore>>,
    writer: Option<AuditWriter>,
}

impl AuditLog {
    /// Create an in-memory audit log retaining at most `capacity` recent entries.
    pub fn new(capacity: usize) -> Self {
        Self::with_storage(capacity, None)
    }

    /// Create an audit log optionally backed by persistent `RedbStore`.
    pub fn with_storage(capacity: usize, store: Option<Arc<RedbStore>>) -> Self {
        let cap = capacity.max(1);
        let writer = store
            .as_ref()
            .map(|s| AuditWriter::spawn(Arc::clone(s), cap));
        Self {
            capacity: cap,
            entries: RwLock::new(VecDeque::with_capacity(cap.min(1024))),
            store,
            writer,
        }
    }

    /// Record an entry to structured logs and either `redb` (non-blocking background batch) or the in-memory ring buffer.
    pub async fn record(&self, entry: AuditEntry) {
        info!(
            actor = %entry.actor,
            tool = %entry.tool,
            summary = %entry.summary,
            outcome = %entry.outcome,
            duration_ms = entry.duration_ms,
            rollback_id = ?entry.rollback_id,
            "mcp_audit"
        );
        if let Some(writer) = &self.writer {
            writer.enqueue(to_stored(&entry));
            return;
        }
        let mut guard = self.entries.write().await;
        if guard.len() >= self.capacity {
            guard.pop_front();
        }
        guard.push_back(entry);
    }

    /// Mark the audit entry matching `rollback_id` as rolled back.
    pub async fn mark_rolled_back(&self, rollback_id: &str) {
        if let Some(writer) = &self.writer {
            writer.mark_rolled_back(rollback_id.to_string()).await;
            return;
        }
        let mut guard = self.entries.write().await;
        for entry in guard.iter_mut() {
            if entry.rollback_id.as_deref() == Some(rollback_id) {
                entry.rolled_back = true;
            }
        }
    }

    /// Return up to `limit` most recent audit entries (newest first).
    pub async fn recent(&self, limit: usize) -> Vec<AuditEntry> {
        self.query(AuditFilter {
            limit,
            ..Default::default()
        })
        .await
    }

    /// Query audit entries newest-first with optional substring filters.
    pub async fn query(&self, filter: AuditFilter) -> Vec<AuditEntry> {
        let limit = filter.limit.max(1);
        if let Some(store) = &self.store {
            if let Some(writer) = &self.writer {
                writer.flush().await;
            }
            let store = Arc::clone(store);
            let res = tokio::task::spawn_blocking(move || {
                store.query_audit(
                    limit,
                    filter.tool.as_deref(),
                    filter.actor.as_deref(),
                    filter.outcome.as_deref(),
                )
            })
            .await;
            return match res {
                Ok(Ok(items)) => items.into_iter().map(from_stored).collect(),
                Ok(Err(err)) => {
                    warn!(error = %err, "failed to query persistent audit log");
                    Vec::new()
                }
                Err(err) => {
                    warn!(error = %err, "audit query task panicked");
                    Vec::new()
                }
            };
        }

        let guard = self.entries.read().await;
        guard
            .iter()
            .rev()
            .filter(|entry| {
                matches_substr(&entry.tool, filter.tool.as_deref())
                    && matches_substr(&entry.actor, filter.actor.as_deref())
                    && matches_substr(&entry.outcome, filter.outcome.as_deref())
            })
            .take(limit)
            .cloned()
            .collect()
    }
}

fn to_stored(entry: &AuditEntry) -> StoredAuditEntry {
    StoredAuditEntry {
        timestamp: entry.timestamp,
        actor: entry.actor.clone(),
        tool: entry.tool.clone(),
        summary: entry.summary.clone(),
        outcome: entry.outcome.clone(),
        duration_ms: entry.duration_ms,
        rollback_id: entry.rollback_id.clone(),
        rolled_back: entry.rolled_back,
    }
}

fn from_stored(entry: StoredAuditEntry) -> AuditEntry {
    AuditEntry {
        timestamp: entry.timestamp,
        actor: entry.actor,
        tool: entry.tool,
        summary: entry.summary,
        outcome: entry.outcome,
        duration_ms: entry.duration_ms,
        rollback_id: entry.rollback_id,
        rolled_back: entry.rolled_back,
    }
}

fn matches_substr(haystack: &str, needle: Option<&str>) -> bool {
    match needle.map(str::trim).filter(|s| !s.is_empty()) {
        None => true,
        Some(q) => haystack.to_lowercase().contains(&q.to_lowercase()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[tokio::test]
    async fn audit_log_caps_capacity_and_returns_newest_first() {
        let log = AuditLog::new(2);
        for i in 1..=3 {
            log.record(AuditEntry {
                timestamp: Utc::now(),
                actor: "user@example.com".into(),
                tool: "read_file".into(),
                summary: format!("file_{i}"),
                outcome: "ok".into(),
                duration_ms: i,
                rollback_id: None,
                rolled_back: false,
            })
            .await;
        }
        let recent = log.recent(10).await;
        assert_eq!(recent.len(), 2);
        assert_eq!(recent[0].summary, "file_3");
        assert_eq!(recent[1].summary, "file_2");
    }

    #[tokio::test]
    async fn persistent_audit_log_survives_restart() {
        let dir = TempDir::new().expect("tempdir");
        let db_path = dir.path().join("audit.redb");
        {
            let store = Arc::new(RedbStore::open(&db_path).expect("open"));
            let log = AuditLog::with_storage(10, Some(store));
            log.record(AuditEntry {
                timestamp: Utc::now(),
                actor: "alice@example.com".into(),
                tool: "edit_file".into(),
                summary: "src/lib.rs".into(),
                outcome: "ok".into(),
                duration_ms: 5,
                rollback_id: Some("rb-1".into()),
                rolled_back: false,
            })
            .await;
            log.mark_rolled_back("rb-1").await;
        }

        let store = Arc::new(RedbStore::open(&db_path).expect("reopen"));
        let log = AuditLog::with_storage(10, Some(store));
        let rows = log
            .query(AuditFilter {
                limit: 10,
                tool: Some("edit".into()),
                ..Default::default()
            })
            .await;
        assert_eq!(rows.len(), 1);
        assert!(rows[0].rolled_back);
    }
}
