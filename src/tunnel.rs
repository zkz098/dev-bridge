use std::collections::VecDeque;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::process::Command;
use tokio::sync::{Mutex, Notify, RwLock, oneshot};
use tracing::{info, warn};

use crate::config::{AppConfig, TunnelConfig};

const MAX_TUNNEL_LOG_LINES: usize = 100;

/// Lifecycle state of the managed `cloudflared` tunnel process.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TunnelStateKind {
    Stopped,
    Starting,
    Running,
    Error,
}

/// Snapshot exposed to `/api/tunnel` and `/api/status`.
#[derive(Debug, Clone, Serialize)]
pub struct TunnelStatusSnapshot {
    pub state: TunnelStateKind,
    pub pid: Option<u32>,
    pub cloudflared_bin: String,
    pub has_token: bool,
    pub enabled: bool,
    pub last_error: Option<String>,
    pub recent_logs: Vec<String>,
}

struct TunnelInner {
    state: TunnelStateKind,
    pid: Option<u32>,
    last_error: Option<String>,
    recent_logs: VecDeque<String>,
    stop_tx: Option<oneshot::Sender<()>>,
    done_notify: Option<Arc<Notify>>,
    generation: u64,
}

/// Supervises an optional managed `cloudflared tunnel run` child process.
pub struct TunnelManager {
    config: Arc<RwLock<AppConfig>>,
    inner: Arc<Mutex<TunnelInner>>,
}

impl TunnelManager {
    /// Create a new [`TunnelManager`] reading settings from live [`AppConfig`].
    pub fn new(config: Arc<RwLock<AppConfig>>) -> Self {
        Self {
            config,
            inner: Arc::new(Mutex::new(TunnelInner {
                state: TunnelStateKind::Stopped,
                pid: None,
                last_error: None,
                recent_logs: VecDeque::with_capacity(MAX_TUNNEL_LOG_LINES),
                stop_tx: None,
                done_notify: None,
                generation: 0,
            })),
        }
    }

    /// Return the current tunnel status snapshot.
    pub async fn status(&self) -> TunnelStatusSnapshot {
        let tunnel_cfg = self.config.read().await.tunnel.clone();
        let guard = self.inner.lock().await;
        snapshot_from(&tunnel_cfg, &guard)
    }

    /// Start the managed `cloudflared` process using the configured tunnel token.
    pub async fn start(&self) -> Result<TunnelStatusSnapshot, String> {
        let tunnel_cfg = self.config.read().await.tunnel.clone();
        let token = tunnel_cfg
            .token
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "tunnel token is not configured".to_string())?
            .to_string();

        {
            let guard = self.inner.lock().await;
            if matches!(
                guard.state,
                TunnelStateKind::Starting | TunnelStateKind::Running
            ) {
                return Ok(snapshot_from(&tunnel_cfg, &guard));
            }
        }

        let bin = if tunnel_cfg.cloudflared_bin.trim().is_empty() {
            "cloudflared"
        } else {
            tunnel_cfg.cloudflared_bin.trim()
        };

        let mut cmd = Command::new(bin);
        cmd.args(["tunnel", "--no-autoupdate", "run"])
            .args(&tunnel_cfg.extra_args)
            .env("TUNNEL_TOKEN", &token)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let mut child = cmd.spawn().map_err(|err| {
            let msg = format!("failed to spawn `{bin}`: {err}");
            msg
        })?;
        let pid = child.id();
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let (stop_tx, stop_rx) = oneshot::channel();
        let done_notify = Arc::new(Notify::new());

        let generation = {
            let mut guard = self.inner.lock().await;
            guard.generation = guard.generation.wrapping_add(1);
            guard.state = TunnelStateKind::Starting;
            guard.pid = pid;
            guard.last_error = None;
            guard.recent_logs.clear();
            guard.stop_tx = Some(stop_tx);
            guard.done_notify = Some(Arc::clone(&done_notify));
            guard.generation
        };

        info!(?pid, bin, "started managed cloudflared tunnel");
        spawn_tunnel_monitor(
            child,
            stdout,
            stderr,
            stop_rx,
            done_notify,
            Arc::clone(&self.inner),
            generation,
        );

        Ok(self.status().await)
    }

    /// Stop the managed `cloudflared` process if running.
    pub async fn stop(&self) -> TunnelStatusSnapshot {
        let notify = {
            let mut guard = self.inner.lock().await;
            if let Some(tx) = guard.stop_tx.take() {
                let _ = tx.send(());
            }
            guard.done_notify.clone()
        };

        if let Some(notify) = notify {
            let _ = tokio::time::timeout(Duration::from_secs(3), notify.notified()).await;
        }
        self.status().await
    }

    /// Stop and restart the managed `cloudflared` process.
    pub async fn restart(&self) -> Result<TunnelStatusSnapshot, String> {
        let _ = self.stop().await;
        self.start().await
    }
}

fn snapshot_from(cfg: &TunnelConfig, inner: &TunnelInner) -> TunnelStatusSnapshot {
    let has_token = cfg.token.as_deref().is_some_and(|s| !s.trim().is_empty());
    TunnelStatusSnapshot {
        state: inner.state,
        pid: inner.pid,
        cloudflared_bin: cfg.cloudflared_bin.clone(),
        has_token,
        enabled: cfg.enabled,
        last_error: inner.last_error.clone(),
        recent_logs: inner.recent_logs.iter().cloned().collect(),
    }
}

fn spawn_tunnel_monitor(
    mut child: tokio::process::Child,
    stdout: Option<tokio::process::ChildStdout>,
    stderr: Option<tokio::process::ChildStderr>,
    stop_rx: oneshot::Receiver<()>,
    done_notify: Arc<Notify>,
    inner: Arc<Mutex<TunnelInner>>,
    generation: u64,
) {
    tokio::spawn(async move {
        if let Some(out) = stdout {
            let inner_out = Arc::clone(&inner);
            tokio::spawn(async move {
                pump_log_lines(out, inner_out, generation).await;
            });
        }
        if let Some(err) = stderr {
            let inner_err = Arc::clone(&inner);
            tokio::spawn(async move {
                pump_log_lines(err, inner_err, generation).await;
            });
        }

        let mut stopped_by_request = false;
        let exit_result = tokio::select! {
            res = child.wait() => Some(res),
            _ = stop_rx => {
                stopped_by_request = true;
                let _ = child.kill().await;
                Some(child.wait().await)
            }
        };

        let mut guard = inner.lock().await;
        if guard.generation == generation {
            guard.pid = None;
            guard.stop_tx = None;
            if stopped_by_request {
                guard.state = TunnelStateKind::Stopped;
            } else {
                match exit_result {
                    Some(Ok(status)) if status.success() => {
                        guard.state = TunnelStateKind::Stopped;
                    }
                    Some(Ok(status)) => {
                        let msg = format!("cloudflared exited with status {status}");
                        warn!("{msg}");
                        guard.state = TunnelStateKind::Error;
                        guard.last_error = Some(msg);
                    }
                    Some(Err(err)) => {
                        let msg = format!("cloudflared wait failed: {err}");
                        warn!("{msg}");
                        guard.state = TunnelStateKind::Error;
                        guard.last_error = Some(msg);
                    }
                    None => {
                        guard.state = TunnelStateKind::Stopped;
                    }
                }
            }
        }
        done_notify.notify_waiters();
    });
}

async fn pump_log_lines<R: AsyncRead + Unpin>(
    reader: R,
    inner: Arc<Mutex<TunnelInner>>,
    generation: u64,
) {
    let mut lines = BufReader::new(reader).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let mut guard = inner.lock().await;
        if guard.generation != generation {
            break;
        }
        if guard.state == TunnelStateKind::Starting && is_tunnel_connected_line(&line) {
            guard.state = TunnelStateKind::Running;
        }
        if guard.recent_logs.len() >= MAX_TUNNEL_LOG_LINES {
            guard.recent_logs.pop_front();
        }
        guard.recent_logs.push_back(line);
    }
}

fn is_tunnel_connected_line(line: &str) -> bool {
    line.contains("Registered tunnel connection")
        || line.contains("Connection registered")
        || line.contains("tunnel connection established")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use tempfile::TempDir;

    fn test_config(token: Option<&str>, bin: &str) -> Arc<RwLock<AppConfig>> {
        let cfg = AppConfig {
            workspaces: vec![PathBuf::from(".")],
            tunnel: TunnelConfig {
                enabled: false,
                token: token.map(str::to_string),
                cloudflared_bin: bin.to_string(),
                extra_args: Vec::new(),
            },
            ..Default::default()
        };
        Arc::new(RwLock::new(cfg))
    }

    #[tokio::test]
    async fn start_without_token_returns_error() {
        let mgr = TunnelManager::new(test_config(None, "cloudflared"));
        let err = mgr.start().await.expect_err("should fail without token");
        assert!(err.contains("token"));
    }

    #[tokio::test]
    async fn start_and_stop_managed_process_tracks_state_and_logs() {
        let dir = TempDir::new().expect("tempdir");
        let script = dir.path().join("fake_cloudflared.sh");
        std::fs::write(
            &script,
            "#!/bin/sh\necho \"INF Registered tunnel connection\"\nsleep 10\n",
        )
        .expect("write script");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&script).expect("meta").permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&script, perms).expect("chmod");
        }

        let mgr = TunnelManager::new(test_config(
            Some("secret-token"),
            &script.display().to_string(),
        ));
        let started = mgr.start().await.expect("start fake cloudflared");
        assert!(matches!(
            started.state,
            TunnelStateKind::Starting | TunnelStateKind::Running
        ));

        tokio::time::sleep(Duration::from_millis(120)).await;
        let running = mgr.status().await;
        assert_eq!(running.state, TunnelStateKind::Running);
        assert!(
            running
                .recent_logs
                .iter()
                .any(|l| l.contains("Registered tunnel connection"))
        );

        let stopped = mgr.stop().await;
        assert_eq!(stopped.state, TunnelStateKind::Stopped);
        assert_eq!(stopped.pid, None);
    }
}
