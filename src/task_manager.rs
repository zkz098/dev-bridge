use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::Serialize;
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;
use tokio::sync::{Mutex, Notify, RwLock};
use uuid::Uuid;

use crate::config::ShellConfig;

/// Execution lifecycle state of a shell command task.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Running,
    Completed,
    Killed,
    TimedOut,
    FailedToSpawn,
}

/// Snapshot returned to MCP callers for `run_command`, `get_command_status`, and `kill_command`.
#[derive(Debug, Clone, Serialize)]
pub struct TaskSnapshot {
    pub task_id: String,
    pub command: String,
    pub status: TaskStatus,
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub truncated: bool,
    pub dropped_bytes: usize,
}

/// Errors produced by [`TaskManager`].
#[derive(Debug, Error)]
pub enum TaskError {
    #[error("command cannot be empty")]
    EmptyCommand,
    #[error("task `{0}` not found")]
    NotFound(String),
    #[error("failed to spawn command: {0}")]
    Spawn(#[from] std::io::Error),
}

struct TaskRecord {
    command: String,
    pid: Option<u32>,
    status: TaskStatus,
    exit_code: Option<i32>,
    stdout: OutputBuffer,
    stderr: OutputBuffer,
    finished_at: Option<Instant>,
    done_notify: Arc<Notify>,
}

/// Ring/tail byte buffer retaining the most recent `max_bytes` of stream output.
struct OutputBuffer {
    bytes: VecDeque<u8>,
    max_bytes: usize,
    truncated: bool,
    dropped_bytes: usize,
}

impl OutputBuffer {
    fn new(max_bytes: usize) -> Self {
        let cap = max_bytes.max(1024);
        Self {
            bytes: VecDeque::with_capacity(cap.min(65_536)),
            max_bytes: cap,
            truncated: false,
            dropped_bytes: 0,
        }
    }

    fn push(&mut self, chunk: &[u8]) {
        if chunk.is_empty() {
            return;
        }
        if chunk.len() >= self.max_bytes {
            let overflow = self.bytes.len() + (chunk.len() - self.max_bytes);
            self.bytes.clear();
            self.bytes.extend(&chunk[chunk.len() - self.max_bytes..]);
            self.truncated = true;
            self.dropped_bytes = self.dropped_bytes.saturating_add(overflow);
            return;
        }

        let total = self.bytes.len() + chunk.len();
        if total > self.max_bytes {
            let drop_count = total - self.max_bytes;
            self.bytes.drain(..drop_count);
            self.truncated = true;
            self.dropped_bytes = self.dropped_bytes.saturating_add(drop_count);
        }
        self.bytes.extend(chunk);
    }

    fn as_lossy_string(&self) -> String {
        let mut raw: Vec<u8> = self.bytes.iter().copied().collect();
        if self.truncated {
            // Skip any orphaned UTF-8 continuation bytes at the ring-buffer cut boundary.
            let skip = raw
                .iter()
                .take(4)
                .take_while(|&&b| (b & 0b1100_0000) == 0b1000_0000)
                .count();
            if skip > 0 {
                raw.drain(..skip);
            }
        }
        String::from_utf8_lossy(&raw).into_owned()
    }
}

/// Manages foreground-bounded and background shell executions.
pub struct TaskManager {
    config: RwLock<ShellConfig>,
    tasks: Arc<Mutex<HashMap<String, Arc<Mutex<TaskRecord>>>>>,
}

impl TaskManager {
    /// Create a new [`TaskManager`] enforcing the given [`ShellConfig`].
    pub fn new(config: ShellConfig) -> Self {
        Self {
            config: RwLock::new(config),
            tasks: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Hot-reload the [`ShellConfig`] used for future commands.
    pub async fn update_config(&self, config: ShellConfig) {
        *self.config.write().await = config;
    }

    /// Return snapshots of all tracked tasks (for WebUI inspection), pruning expired ones first.
    pub async fn list_tasks(&self) -> Vec<TaskSnapshot> {
        let ttl_secs = self.config.read().await.completed_task_ttl_secs;
        let entries: Vec<(String, Arc<Mutex<TaskRecord>>)> = {
            let mut guard = self.tasks.lock().await;
            prune_expired_tasks(&mut guard, ttl_secs);
            guard
                .iter()
                .map(|(id, rec)| (id.clone(), Arc::clone(rec)))
                .collect()
        };
        let mut snapshots = Vec::with_capacity(entries.len());
        for (id, rec) in entries {
            let guard = rec.lock().await;
            snapshots.push(snapshot_from_record(&id, &guard));
        }
        snapshots.sort_by(|a, b| a.task_id.cmp(&b.task_id));
        snapshots
    }

    /// Run a shell command, waiting up to `wait_secs` before returning it as background.
    pub async fn run_command(
        &self,
        command: &str,
        cwd: &Path,
        wait_secs: Option<u64>,
        max_output_bytes: Option<usize>,
    ) -> Result<TaskSnapshot, TaskError> {
        if command.trim().is_empty() {
            return Err(TaskError::EmptyCommand);
        }

        let cfg = self.config.read().await.clone();
        let wait_limit = wait_secs
            .unwrap_or(cfg.default_wait_secs)
            .clamp(1, cfg.max_wait_secs.max(1));
        let output_cap = max_output_bytes
            .unwrap_or(cfg.default_max_output_bytes)
            .clamp(1024, 512 * 1024);

        let mut cmd = build_shell_command(command, cwd, &cfg.scrub_env_prefixes);
        let mut child = cmd.spawn()?;
        let pid = child.id();
        let stdout_pipe = child.stdout.take();
        let stderr_pipe = child.stderr.take();

        let task_id = Uuid::new_v4().to_string();
        let done_notify = Arc::new(Notify::new());
        let record = Arc::new(Mutex::new(TaskRecord {
            command: command.to_string(),
            pid,
            status: TaskStatus::Running,
            exit_code: None,
            stdout: OutputBuffer::new(output_cap),
            stderr: OutputBuffer::new(output_cap),
            finished_at: None,
            done_notify: Arc::clone(&done_notify),
        }));

        self.insert_record(
            task_id.clone(),
            Arc::clone(&record),
            cfg.max_tasks,
            cfg.completed_task_ttl_secs,
        )
        .await;
        spawn_task_monitors(
            child,
            stdout_pipe,
            stderr_pipe,
            Arc::clone(&record),
            cfg.max_runtime_secs,
        );

        let _ = tokio::time::timeout(Duration::from_secs(wait_limit), done_notify.notified()).await;
        let guard = record.lock().await;
        Ok(snapshot_from_record(&task_id, &guard))
    }

    /// Retrieve current status and captured output for a task ID.
    pub async fn get_status(&self, task_id: &str) -> Result<TaskSnapshot, TaskError> {
        let record = self.lookup_record(task_id).await?;
        let guard = record.lock().await;
        Ok(snapshot_from_record(task_id, &guard))
    }

    /// Terminate a running task and its process group.
    pub async fn kill_task(&self, task_id: &str) -> Result<TaskSnapshot, TaskError> {
        let record = self.lookup_record(task_id).await?;
        let pid = {
            let mut guard = record.lock().await;
            if guard.status != TaskStatus::Running {
                return Ok(snapshot_from_record(task_id, &guard));
            }
            // Mark Killed before signaling so `child.wait()` does not overwrite it with Completed.
            guard.status = TaskStatus::Killed;
            guard.finished_at = Some(Instant::now());
            guard.pid
        };

        if let Some(pid) = pid {
            terminate_process_group(pid).await;
        }

        let guard = record.lock().await;
        guard.done_notify.notify_waiters();
        Ok(snapshot_from_record(task_id, &guard))
    }

    async fn insert_record(
        &self,
        task_id: String,
        record: Arc<Mutex<TaskRecord>>,
        max_tasks: usize,
        ttl_secs: u64,
    ) {
        let mut guard = self.tasks.lock().await;
        prune_expired_tasks(&mut guard, ttl_secs);
        if guard.len() >= max_tasks {
            prune_finished_tasks(&mut guard);
        }
        guard.insert(task_id, record);
    }

    async fn lookup_record(&self, task_id: &str) -> Result<Arc<Mutex<TaskRecord>>, TaskError> {
        let guard = self.tasks.lock().await;
        guard
            .get(task_id)
            .cloned()
            .ok_or_else(|| TaskError::NotFound(task_id.to_string()))
    }
}

fn build_shell_command(command: &str, cwd: &Path, scrub_prefixes: &[String]) -> Command {
    let mut cmd = Command::new("sh");
    cmd.arg("-c")
        .arg(command)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    for (key, _) in std::env::vars() {
        if scrub_prefixes
            .iter()
            .any(|prefix| key.starts_with(prefix.as_str()))
        {
            cmd.env_remove(&key);
        }
    }

    #[cfg(unix)]
    {
        // Put child in its own process group so `kill_task` can clean up descendants safely.
        configure_process_group(&mut cmd);
    }

    cmd
}

#[cfg(unix)]
fn configure_process_group(cmd: &mut Command) {
    // `Command::process_group` on tokio::process::Command is safe without unsafe blocks.
    cmd.process_group(0);
}

fn spawn_task_monitors(
    mut child: tokio::process::Child,
    stdout_pipe: Option<tokio::process::ChildStdout>,
    stderr_pipe: Option<tokio::process::ChildStderr>,
    record: Arc<Mutex<TaskRecord>>,
    max_runtime_secs: u64,
) {
    tokio::spawn(async move {
        let out_handle = stdout_pipe.map(|pipe| {
            let rec = Arc::clone(&record);
            tokio::spawn(async move {
                pump_stream(pipe, rec, true).await;
            })
        });
        let err_handle = stderr_pipe.map(|pipe| {
            let rec = Arc::clone(&record);
            tokio::spawn(async move {
                pump_stream(pipe, rec, false).await;
            })
        });

        let pid = child.id();
        let (timed_out, wait_res) =
            wait_with_runtime_limit(&mut child, pid, max_runtime_secs).await;

        if let Some(h) = out_handle {
            let _ = h.await;
        }
        if let Some(h) = err_handle {
            let _ = h.await;
        }

        let mut guard = record.lock().await;
        if timed_out {
            if guard.status == TaskStatus::Running {
                guard.status = TaskStatus::TimedOut;
                let msg = format!(
                    "\n[dev-bridge] task terminated after max_runtime_secs ({max_runtime_secs}s)\n"
                );
                guard.stderr.push(msg.as_bytes());
            }
        } else {
            match wait_res {
                Ok(status) => {
                    if guard.status == TaskStatus::Running {
                        guard.status = TaskStatus::Completed;
                    }
                    guard.exit_code = status.code();
                }
                Err(_) => {
                    if guard.status == TaskStatus::Running {
                        guard.status = TaskStatus::FailedToSpawn;
                    }
                }
            }
        }
        if guard.finished_at.is_none() {
            guard.finished_at = Some(Instant::now());
        }
        guard.done_notify.notify_waiters();
    });
}

async fn wait_with_runtime_limit(
    child: &mut tokio::process::Child,
    pid: Option<u32>,
    max_runtime_secs: u64,
) -> (bool, std::io::Result<std::process::ExitStatus>) {
    if max_runtime_secs == 0 {
        return (false, child.wait().await);
    }
    match tokio::time::timeout(Duration::from_secs(max_runtime_secs), child.wait()).await {
        Ok(res) => (false, res),
        Err(_) => {
            if let Some(pid) = pid {
                terminate_process_group(pid).await;
            }
            let res = child.wait().await;
            (true, res)
        }
    }
}

async fn pump_stream<R: AsyncRead + Unpin>(
    mut reader: R,
    record: Arc<Mutex<TaskRecord>>,
    is_stdout: bool,
) {
    let mut buf = [0u8; 4096];
    while let Ok(n) = reader.read(&mut buf).await {
        if n == 0 {
            break;
        }
        let mut guard = record.lock().await;
        if is_stdout {
            guard.stdout.push(&buf[..n]);
        } else {
            guard.stderr.push(&buf[..n]);
        }
    }
}

async fn terminate_process_group(pid: u32) {
    #[cfg(unix)]
    {
        let pgid_target = format!("-{pid}");
        let _ = Command::new("kill")
            .args(["-TERM", &pgid_target])
            .status()
            .await;
        tokio::time::sleep(Duration::from_millis(150)).await;
        let _ = Command::new("kill")
            .args(["-KILL", &pgid_target])
            .status()
            .await;
    }
    #[cfg(not(unix))]
    {
        let _ = Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .status()
            .await;
    }
}

fn snapshot_from_record(task_id: &str, guard: &TaskRecord) -> TaskSnapshot {
    TaskSnapshot {
        task_id: task_id.to_string(),
        command: guard.command.clone(),
        status: guard.status,
        exit_code: guard.exit_code,
        stdout: guard.stdout.as_lossy_string(),
        stderr: guard.stderr.as_lossy_string(),
        truncated: guard.stdout.truncated || guard.stderr.truncated,
        dropped_bytes: guard
            .stdout
            .dropped_bytes
            .saturating_add(guard.stderr.dropped_bytes),
    }
}

fn prune_expired_tasks(tasks: &mut HashMap<String, Arc<Mutex<TaskRecord>>>, ttl_secs: u64) {
    if ttl_secs == 0 {
        return;
    }
    let ttl = Duration::from_secs(ttl_secs);
    let expired_keys: Vec<String> = tasks
        .iter()
        .filter_map(|(k, v)| {
            v.try_lock().ok().and_then(|g| {
                (g.status != TaskStatus::Running
                    && g.finished_at.is_some_and(|t| t.elapsed() >= ttl))
                .then(|| k.clone())
            })
        })
        .collect();
    for key in expired_keys {
        tasks.remove(&key);
    }
}

fn prune_finished_tasks(tasks: &mut HashMap<String, Arc<Mutex<TaskRecord>>>) {
    let finished_keys: Vec<String> = tasks
        .iter()
        .filter_map(|(k, v)| {
            v.try_lock()
                .ok()
                .filter(|g| g.status != TaskStatus::Running)
                .map(|_| k.clone())
        })
        .collect();
    for key in finished_keys {
        tasks.remove(&key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn output_buffer_retains_tail_and_tracks_dropped_bytes() {
        let mut buf = OutputBuffer::new(1024);
        let head = "A".repeat(900);
        let tail = "TAIL_MARKER_12345";
        buf.push(head.as_bytes());
        buf.push("B".repeat(1100).as_bytes());
        buf.push(tail.as_bytes());

        assert!(buf.truncated);
        assert_eq!(buf.dropped_bytes, 900 + 1100 + tail.len() - 1024);
        let rendered = buf.as_lossy_string();
        assert!(rendered.ends_with(tail));
        assert!(!rendered.starts_with('A'));
    }

    #[tokio::test]
    async fn fast_command_completes_synchronously() {
        let dir = TempDir::new().expect("tempdir");
        let mgr = TaskManager::new(ShellConfig::default());
        let snap = mgr
            .run_command("printf 'hello-dev-bridge'", dir.path(), Some(5), None)
            .await
            .expect("run command");
        assert_eq!(snap.status, TaskStatus::Completed);
        assert_eq!(snap.exit_code, Some(0));
        assert_eq!(snap.stdout, "hello-dev-bridge");
    }

    #[tokio::test]
    async fn slow_command_transitions_to_background_and_can_be_killed() {
        let dir = TempDir::new().expect("tempdir");
        let mgr = TaskManager::new(ShellConfig::default());
        let snap = mgr
            .run_command("sleep 10", dir.path(), Some(1), None)
            .await
            .expect("spawn slow command");
        assert_eq!(snap.status, TaskStatus::Running);

        let killed = mgr.kill_task(&snap.task_id).await.expect("kill task");
        assert_eq!(killed.status, TaskStatus::Killed);
    }

    #[tokio::test]
    async fn max_runtime_kills_task_with_timed_out_status() {
        let dir = TempDir::new().expect("tempdir");
        let cfg = ShellConfig {
            max_runtime_secs: 1,
            ..Default::default()
        };
        let mgr = TaskManager::new(cfg);
        let snap = mgr
            .run_command("sleep 10", dir.path(), Some(5), None)
            .await
            .expect("run timed out command");
        assert_eq!(snap.status, TaskStatus::TimedOut);
        assert!(snap.stderr.contains("max_runtime_secs"));
    }

    #[tokio::test]
    async fn completed_tasks_evicted_after_ttl() {
        let dir = TempDir::new().expect("tempdir");
        let cfg = ShellConfig {
            completed_task_ttl_secs: 1,
            ..Default::default()
        };
        let mgr = TaskManager::new(cfg);
        let snap = mgr
            .run_command("printf 'done'", dir.path(), Some(5), None)
            .await
            .expect("run command");
        assert_eq!(snap.status, TaskStatus::Completed);
        assert_eq!(mgr.list_tasks().await.len(), 1);

        tokio::time::sleep(Duration::from_millis(1100)).await;
        assert!(mgr.list_tasks().await.is_empty());
    }
}
