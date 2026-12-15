use std::collections::VecDeque;

use chrono::{DateTime, Utc};
use serde::Serialize;
use tokio::sync::RwLock;
use tracing::info;

/// Single recorded MCP tool invocation for auditability and Phase 2 WebUI display.
#[derive(Debug, Clone, Serialize)]
pub struct AuditEntry {
    pub timestamp: DateTime<Utc>,
    pub actor: String,
    pub tool: String,
    pub summary: String,
    pub outcome: String,
    pub duration_ms: u64,
}

/// Bounded in-memory ring-buffer audit log paired with structured tracing output.
#[derive(Debug)]
pub struct AuditLog {
    capacity: usize,
    entries: RwLock<VecDeque<AuditEntry>>,
}

impl AuditLog {
    /// Create an audit log retaining at most `capacity` recent entries.
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            entries: RwLock::new(VecDeque::with_capacity(capacity.min(1024))),
        }
    }

    /// Record an entry to both structured logs and the in-memory ring buffer.
    pub async fn record(&self, entry: AuditEntry) {
        info!(
            actor = %entry.actor,
            tool = %entry.tool,
            summary = %entry.summary,
            outcome = %entry.outcome,
            duration_ms = entry.duration_ms,
            "mcp_audit"
        );
        let mut guard = self.entries.write().await;
        if guard.len() >= self.capacity {
            guard.pop_front();
        }
        guard.push_back(entry);
    }

    /// Return up to `limit` most recent audit entries (newest first).
    pub async fn recent(&self, limit: usize) -> Vec<AuditEntry> {
        let guard = self.entries.read().await;
        guard.iter().rev().take(limit).cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
            })
            .await;
        }
        let recent = log.recent(10).await;
        assert_eq!(recent.len(), 2);
        assert_eq!(recent[0].summary, "file_3");
        assert_eq!(recent[1].summary, "file_2");
    }
}
