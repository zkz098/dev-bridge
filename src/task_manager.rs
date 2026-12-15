use std::collections::HashMap;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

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
    done_notify: Arc<Notify>,
}

struct OutputBuffer {
    bytes: Vec<u8>,
    max_bytes: usize,
    truncated: bool,
}

impl OutputBuffer {
    fn new(max_bytes: usize) -> Self {
        Self {
            bytes: Vec::new(),
            max_bytes: max_bytes.max(1024),
            truncated: false,
        }
    }

    fn push(&mut self, chunk: &[u8]) {
        if self.bytes.len() >= self.max_bytes {
            self.truncated = true;
            return;
        }
        let remaining = self.max_bytes - self.bytes.len();
        if chunk.len() <= remaining {
            self.bytes.extend_from_slice(chunk);
        } else {
            self.bytes.extend_from_slice(&chunk[..remaining]);
            self.truncated = true;
        }
    }

    fn as_lossy_string(&self) -> String {
        String::from_utf8_lossy(&self.bytes).into_owned()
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

    /// Return snapshots of all tracked tasks (for WebUI inspection).
    pub async fn list_tasks(&self) -> Vec<TaskSnapshot> {
        let entries: Vec<(String, Arc<Mutex<TaskRecord>>)> = {
            let guard = self.tasks.lock().await;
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
            done_notify: Arc::clone(&done_notify),
        }));

        self.insert_record(task_id.clone(), Arc::clone(&record), cfg.max_tasks)
            .await;
        spawn_task_monitors(child, stdout_pipe, stderr_pipe, Arc::clone(&record));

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
    ) {
        let mut guard = self.tasks.lock().await;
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

        let wait_res = child.wait().await;
        if let Some(h) = out_handle {
            let _ = h.await;
        }
        if let Some(h) = err_handle {
            let _ = h.await;
        }

        let mut guard = record.lock().await;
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
        guard.done_notify.notify_waiters();
    });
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
}
