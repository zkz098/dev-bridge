use std::collections::VecDeque;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;
use tracing::{info, warn};

use crate::storage::{RedbStore, StoredAuditEntry};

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
}

impl AuditLog {
    /// Create an in-memory audit log retaining at most `capacity` recent entries.
    pub fn new(capacity: usize) -> Self {
        Self::with_storage(capacity, None)
    }

    /// Create an audit log optionally backed by persistent `RedbStore`.
    pub fn with_storage(capacity: usize, store: Option<Arc<RedbStore>>) -> Self {
        Self {
            capacity: capacity.max(1),
            entries: RwLock::new(VecDeque::with_capacity(capacity.min(1024))),
            store,
        }
    }

    /// Record an entry to structured logs and either `redb` or the in-memory ring buffer.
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
        if let Some(store) = &self.store {
            let store = Arc::clone(store);
            let stored = to_stored(&entry);
            let cap = self.capacity;
            if let Err(err) =
                tokio::task::spawn_blocking(move || store.insert_audit(&stored, cap)).await
            {
                warn!(error = %err, "audit persistence task panicked");
            }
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
        if let Some(store) = &self.store {
            let store = Arc::clone(store);
            let rb_id = rollback_id.to_string();
            if let Err(err) =
                tokio::task::spawn_blocking(move || store.mark_audit_rolled_back(&rb_id)).await
            {
                warn!(error = %err, "audit rollback mark task panicked");
            }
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
