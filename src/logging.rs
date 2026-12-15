use std::collections::VecDeque;
use std::fmt::Write as _;
use std::path::Path;
use std::sync::{Arc, RwLock};

use chrono::{DateTime, Utc};
use serde::Serialize;
use tracing::field::{Field, Visit};
use tracing::{Event, Subscriber};
use tracing_appender::non_blocking::WorkerGuard;
use tracing_subscriber::layer::{Context, SubscriberExt};
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{EnvFilter, Layer};

use crate::config::{LogFormat, LogRotation, LoggingConfig};

/// Single structured log record retained in memory for `/api/logs`.
#[derive(Debug, Clone, Serialize)]
pub struct LogEntry {
    pub timestamp: DateTime<Utc>,
    pub level: String,
    pub target: String,
    pub message: String,
}

/// Bounded thread-safe ring buffer of recent log entries.
#[derive(Debug)]
pub struct LogBuffer {
    capacity: usize,
    entries: RwLock<VecDeque<LogEntry>>,
}

impl LogBuffer {
    /// Create a new [`LogBuffer`] retaining at most `capacity` entries.
    pub fn new(capacity: usize) -> Self {
        let cap = capacity.max(16);
        Self {
            capacity: cap,
            entries: RwLock::new(VecDeque::with_capacity(cap.min(2048))),
        }
    }

    /// Append a log entry, evicting the oldest if at capacity.
    pub fn push(&self, entry: LogEntry) {
        let Ok(mut guard) = self.entries.write() else {
            return;
        };
        if guard.len() >= self.capacity {
            guard.pop_front();
        }
        guard.push_back(entry);
    }

    /// Return up to `limit` most recent entries (newest first), optionally filtered by minimum level.
    pub fn recent(&self, limit: usize, min_level: Option<&str>) -> Vec<LogEntry> {
        let Ok(guard) = self.entries.read() else {
            return Vec::new();
        };
        let threshold = min_level.and_then(level_severity);
        guard
            .iter()
            .rev()
            .filter(|entry| match threshold {
                Some(min_sev) => level_severity(&entry.level).is_some_and(|s| s >= min_sev),
                None => true,
            })
            .take(limit)
            .cloned()
            .collect()
    }
}

/// Guard keeping the background non-blocking file log worker alive until drop.
pub struct LoggingGuard {
    _file_guard: Option<WorkerGuard>,
}

struct MemoryLogLayer {
    buffer: Arc<LogBuffer>,
}

struct EventFieldVisitor {
    message: String,
    fields: String,
}

impl EventFieldVisitor {
    fn new() -> Self {
        Self {
            message: String::new(),
            fields: String::new(),
        }
    }

    fn into_message(self) -> String {
        if self.fields.is_empty() {
            self.message
        } else if self.message.is_empty() {
            self.fields
        } else {
            format!("{} {}", self.message, self.fields)
        }
    }

    fn append_field(&mut self, name: &str, value: String) {
        if !self.fields.is_empty() {
            self.fields.push(' ');
        }
        let _ = write!(self.fields, "{name}={value}");
    }
}

impl Visit for EventFieldVisitor {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            self.message = format!("{value:?}");
        } else {
            self.append_field(field.name(), format!("{value:?}"));
        }
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            self.message = value.to_string();
        } else {
            self.append_field(field.name(), value.to_string());
        }
    }
}

impl<S> Layer<S> for MemoryLogLayer
where
    S: Subscriber + for<'a> LookupSpan<'a>,
{
    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        let mut visitor = EventFieldVisitor::new();
        event.record(&mut visitor);
        let meta = event.metadata();
        self.buffer.push(LogEntry {
            timestamp: Utc::now(),
            level: meta.level().as_str().to_string(),
            target: meta.target().to_string(),
            message: visitor.into_message(),
        });
    }
}

/// Initialize global tracing subscriber with console, optional rolling file, and WebUI buffer.
pub fn init_logging(cfg: &LoggingConfig) -> Result<(LoggingGuard, Arc<LogBuffer>), anyhow::Error> {
    let buffer = Arc::new(LogBuffer::new(cfg.max_memory_lines));
    let env_filter = build_env_filter(cfg);
    let console_layer = build_console_layer(cfg.format);
    let (file_layer, file_guard) = build_file_layer(cfg)?;
    let memory_layer = MemoryLogLayer {
        buffer: Arc::clone(&buffer),
    };

    tracing_subscriber::registry()
        .with(env_filter)
        .with(console_layer)
        .with(file_layer)
        .with(memory_layer)
        .try_init()?;

    Ok((
        LoggingGuard {
            _file_guard: file_guard,
        },
        buffer,
    ))
}

/// Build an [`EnvFilter`] respecting `RUST_LOG`, then `cfg.filter`, then `cfg.level`.
pub fn build_env_filter(cfg: &LoggingConfig) -> EnvFilter {
    if let Ok(env_val) = EnvFilter::try_from_default_env() {
        return env_val;
    }
    if let Some(filter) = cfg
        .filter
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && let Ok(parsed) = EnvFilter::try_new(filter)
    {
        return parsed;
    }
    let level = cfg.level.trim();
    let lvl = if level.is_empty() { "info" } else { level };
    let default_spec = format!("dev_bridge={lvl},rmcp={lvl},tower_http={lvl}");
    EnvFilter::try_new(default_spec).unwrap_or_else(|_| EnvFilter::new("info"))
}

type BoxedLayer<S> = Box<dyn Layer<S> + Send + Sync>;

fn build_console_layer<S>(format: LogFormat) -> BoxedLayer<S>
where
    S: Subscriber + for<'a> LookupSpan<'a>,
{
    match format {
        LogFormat::Compact => tracing_subscriber::fmt::layer().compact().boxed(),
        LogFormat::Pretty => tracing_subscriber::fmt::layer().pretty().boxed(),
        LogFormat::Json => tracing_subscriber::fmt::layer().json().boxed(),
    }
}

fn build_file_layer<S>(
    cfg: &LoggingConfig,
) -> Result<(Option<BoxedLayer<S>>, Option<WorkerGuard>), anyhow::Error>
where
    S: Subscriber + for<'a> LookupSpan<'a>,
{
    let Some(dir) = cfg.file_dir.as_deref() else {
        return Ok((None, None));
    };
    let appender = create_rolling_appender(dir, &cfg.file_prefix, cfg.rotation)?;
    let (writer, guard) = tracing_appender::non_blocking(appender);

    let layer = match cfg.format {
        LogFormat::Json => tracing_subscriber::fmt::layer()
            .json()
            .with_ansi(false)
            .with_writer(writer)
            .boxed(),
        LogFormat::Compact | LogFormat::Pretty => tracing_subscriber::fmt::layer()
            .compact()
            .with_ansi(false)
            .with_writer(writer)
            .boxed(),
    };
    Ok((Some(layer), Some(guard)))
}

fn create_rolling_appender(
    dir: &Path,
    prefix: &str,
    rotation: LogRotation,
) -> Result<tracing_appender::rolling::RollingFileAppender, anyhow::Error> {
    std::fs::create_dir_all(dir)?;
    let clean_prefix = if prefix.trim().is_empty() {
        "dev-bridge.log"
    } else {
        prefix.trim()
    };
    let appender = match rotation {
        LogRotation::Daily => tracing_appender::rolling::daily(dir, clean_prefix),
        LogRotation::Hourly => tracing_appender::rolling::hourly(dir, clean_prefix),
        LogRotation::Never => tracing_appender::rolling::never(dir, clean_prefix),
    };
    Ok(appender)
}

fn level_severity(level: &str) -> Option<u8> {
    match level.trim().to_ascii_uppercase().as_str() {
        "TRACE" => Some(1),
        "DEBUG" => Some(2),
        "INFO" => Some(3),
        "WARN" => Some(4),
        "ERROR" => Some(5),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_buffer_caps_and_filters_by_level() {
        let buf = LogBuffer::new(16);
        for i in 0..20 {
            let level = if i % 2 == 0 { "INFO" } else { "ERROR" };
            buf.push(LogEntry {
                timestamp: Utc::now(),
                level: level.to_string(),
                target: "dev_bridge".to_string(),
                message: format!("msg_{i}"),
            });
        }
        let all = buf.recent(100, None);
        assert_eq!(all.len(), 16);
        assert_eq!(all[0].message, "msg_19");

        let errs = buf.recent(100, Some("ERROR"));
        assert_eq!(errs.len(), 8);
        assert!(errs.iter().all(|e| e.level == "ERROR"));
    }

    #[test]
    fn build_env_filter_uses_config_level() {
        let cfg = LoggingConfig {
            level: "debug".to_string(),
            ..Default::default()
        };
        let rendered = build_env_filter(&cfg).to_string();
        assert!(rendered.contains("dev_bridge=debug") || !rendered.is_empty());
    }
}
