//! OS-level subprocess isolation for shell commands (`landlock` and `bubblewrap`).

use std::path::{Path, PathBuf};
use std::process::Stdio;

use tokio::process::Command;
use tracing::warn;

use crate::config::{ShellConfig, ShellIsolationMode};

const SYSTEM_RO_DIRS: &[&str] = &[
    "/usr", "/bin", "/sbin", "/lib", "/lib64", "/etc", "/proc", "/sys",
];

const BWRAP_SYSTEM_RO_DIRS: &[&str] = &["/usr", "/bin", "/sbin", "/lib", "/lib64", "/etc"];

/// Build a configured `tokio::process::Command` with env scrubbing, process group, and OS isolation.
pub fn configure_isolated_shell_command(
    command: &str,
    cwd: &Path,
    workspace_roots: &[PathBuf],
    cfg: &ShellConfig,
) -> Result<Command, String> {
    let mut cmd = match cfg.isolation {
        ShellIsolationMode::None => base_sh_command(command, cwd),
        ShellIsolationMode::Bwrap => build_bwrap_command(command, cwd, workspace_roots, cfg)?,
        ShellIsolationMode::Landlock => build_landlock_command(command, cwd, workspace_roots, cfg)?,
    };

    scrub_environment(&mut cmd, &cfg.scrub_env_prefixes);
    #[cfg(unix)]
    {
        // Put child in its own process group so `kill_task` can clean up descendants safely.
        cmd.process_group(0);
    }

    Ok(cmd)
}

fn base_sh_command(command: &str, cwd: &Path) -> Command {
    let mut cmd = Command::new("sh");
    cmd.arg("-c")
        .arg(command)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    cmd
}

fn scrub_environment(cmd: &mut Command, scrub_prefixes: &[String]) {
    for (key, _) in std::env::vars() {
        if scrub_prefixes
            .iter()
            .any(|prefix| key.starts_with(prefix.as_str()))
        {
            cmd.env_remove(&key);
        }
    }
}

fn build_bwrap_command(
    command: &str,
    cwd: &Path,
    workspace_roots: &[PathBuf],
    cfg: &ShellConfig,
) -> Result<Command, String> {
    let bin = cfg.bwrap_bin.trim();
    let bwrap_bin = if bin.is_empty() { "bwrap" } else { bin };
    if !binary_available(bwrap_bin) {
        if cfg.isolation_fail_closed {
            return Err(format!(
                "bwrap isolation enabled, but `{bwrap_bin}` was not found"
            ));
        }
        warn!(
            bin = bwrap_bin,
            "bwrap binary not found; falling back to unisolated shell"
        );
        return Ok(base_sh_command(command, cwd));
    }

    let args = build_bwrap_args(command, cwd, workspace_roots, cfg);
    let mut cmd = Command::new(bwrap_bin);
    cmd.args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    Ok(cmd)
}

/// Construct `bwrap` CLI arguments binding workspace roots RW and system paths RO.
pub fn build_bwrap_args(
    command: &str,
    cwd: &Path,
    workspace_roots: &[PathBuf],
    cfg: &ShellConfig,
) -> Vec<String> {
    let mut args = vec![
        "--die-with-parent".to_string(),
        "--unshare-pid".to_string(),
        "--proc".to_string(),
        "/proc".to_string(),
        "--dev".to_string(),
        "/dev".to_string(),
        "--tmpfs".to_string(),
        "/tmp".to_string(),
    ];
    if cfg.bwrap_unshare_net {
        args.push("--unshare-net".to_string());
    }

    for dir in BWRAP_SYSTEM_RO_DIRS {
        let path = Path::new(dir);
        if path.exists() {
            args.push("--ro-bind".to_string());
            args.push((*dir).to_string());
            args.push((*dir).to_string());
        }
    }
    for path in &cfg.sandbox_ro_paths {
        if path.exists() {
            let s = path.display().to_string();
            args.push("--ro-bind".to_string());
            args.push(s.clone());
            args.push(s);
        }
    }
    for root in workspace_roots.iter().chain(cfg.sandbox_rw_paths.iter()) {
        if root.exists() {
            let s = root.display().to_string();
            args.push("--bind".to_string());
            args.push(s.clone());
            args.push(s);
        }
    }

    args.push("--chdir".to_string());
    args.push(cwd.display().to_string());
    args.push("--".to_string());
    args.push("sh".to_string());
    args.push("-c".to_string());
    args.push(command.to_string());
    args
}

fn binary_available(bin: &str) -> bool {
    let candidate = Path::new(bin);
    if candidate.components().count() > 1 {
        return candidate.is_file();
    }
    let Some(path_var) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path_var).any(|dir| dir.join(bin).is_file())
}

#[cfg(target_os = "linux")]
fn build_landlock_command(
    command: &str,
    cwd: &Path,
    workspace_roots: &[PathBuf],
    cfg: &ShellConfig,
) -> Result<Command, String> {
    let mut cmd = base_sh_command(command, cwd);
    let fail_closed = cfg.isolation_fail_closed;

    match prepare_landlock_ruleset(workspace_roots, cfg) {
        Ok(ruleset) => {
            let mut slot = Some(ruleset);
            // SAFETY: `slot.take()` + `restrict_self()` does not allocate or acquire locks
            // between `fork()` and `execve()`, and signals failure via raw errno.
            unsafe {
                cmd.pre_exec(move || apply_landlock_in_child(slot.take(), fail_closed));
            }
            Ok(cmd)
        }
        Err(err) => {
            if fail_closed {
                Err(format!("failed to prepare landlock ruleset: {err}"))
            } else {
                warn!(error = %err, "landlock preparation failed; running without landlock");
                Ok(cmd)
            }
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn build_landlock_command(
    command: &str,
    cwd: &Path,
    _workspace_roots: &[PathBuf],
    cfg: &ShellConfig,
) -> Result<Command, String> {
    if cfg.isolation_fail_closed {
        return Err("landlock isolation is only supported on Linux".to_string());
    }
    warn!("landlock isolation requested on non-Linux target; running unisolated");
    Ok(base_sh_command(command, cwd))
}

#[cfg(target_os = "linux")]
fn prepare_landlock_ruleset(
    workspace_roots: &[PathBuf],
    cfg: &ShellConfig,
) -> Result<landlock::RulesetCreated, landlock::RulesetError> {
    use landlock::{
        ABI, Access, AccessFs, PathBeneath, PathFd, Ruleset, RulesetAttr, RulesetCreatedAttr,
    };

    let abi = ABI::V5;
    let all_fs = AccessFs::from_all(abi);
    let ro_dir_fs = AccessFs::from_read(abi);
    let ro_file_fs = AccessFs::ReadFile | AccessFs::Execute;
    let rw_file_fs = AccessFs::ReadFile | AccessFs::WriteFile;

    let mut ruleset = Ruleset::default().handle_access(all_fs)?.create()?;

    for dir in SYSTEM_RO_DIRS {
        let p = Path::new(dir);
        if p.exists()
            && let Ok(fd) = PathFd::new(p)
        {
            ruleset = ruleset.add_rule(PathBeneath::new(fd, ro_dir_fs))?;
        }
    }

    if let Ok(fd) = PathFd::new("/dev") {
        let dev_access = AccessFs::ReadDir | AccessFs::ReadFile | AccessFs::WriteFile;
        ruleset = ruleset.add_rule(PathBeneath::new(fd, dev_access))?;
    }

    for path in cfg.sandbox_ro_paths.iter() {
        if path.exists()
            && let Ok(fd) = PathFd::new(path)
        {
            let access = if path.is_dir() { ro_dir_fs } else { ro_file_fs };
            ruleset = ruleset.add_rule(PathBeneath::new(fd, access))?;
        }
    }

    let tmp_path = PathBuf::from("/tmp");
    for path in workspace_roots
        .iter()
        .chain(std::iter::once(&tmp_path))
        .chain(cfg.sandbox_rw_paths.iter())
    {
        if path.exists()
            && let Ok(fd) = PathFd::new(path)
        {
            let access = if path.is_dir() { all_fs } else { rw_file_fs };
            ruleset = ruleset.add_rule(PathBeneath::new(fd, access))?;
        }
    }

    Ok(ruleset)
}

#[cfg(target_os = "linux")]
fn apply_landlock_in_child(
    ruleset: Option<landlock::RulesetCreated>,
    fail_closed: bool,
) -> std::io::Result<()> {
    use landlock::RulesetStatus;

    let Some(ruleset) = ruleset else {
        return Err(std::io::Error::from_raw_os_error(libc::EINVAL));
    };

    match ruleset.restrict_self() {
        Ok(status) => {
            if fail_closed && status.ruleset == RulesetStatus::NotEnforced {
                return Err(std::io::Error::from_raw_os_error(libc::ENOSYS));
            }
            Ok(())
        }
        Err(_) => {
            if fail_closed {
                Err(std::io::Error::from_raw_os_error(libc::EPERM))
            } else {
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[tokio::test]
    async fn none_mode_runs_command_normally() {
        let ws = TempDir::new().expect("tempdir");
        let cfg = ShellConfig::default();
        let mut cmd = configure_isolated_shell_command(
            "printf 'ok'",
            ws.path(),
            &[ws.path().to_path_buf()],
            &cfg,
        )
        .expect("configure");
        let out = cmd.output().await.expect("run");
        assert!(out.status.success());
        assert_eq!(String::from_utf8_lossy(&out.stdout), "ok");
    }

    #[test]
    fn build_bwrap_args_binds_workspaces_and_unshares_net_when_configured() {
        let ws = TempDir::new().expect("tempdir");
        let cfg = ShellConfig {
            isolation: ShellIsolationMode::Bwrap,
            bwrap_unshare_net: true,
            ..Default::default()
        };
        let args = build_bwrap_args("echo hi", ws.path(), &[ws.path().to_path_buf()], &cfg);
        assert!(args.contains(&"--unshare-net".to_string()));
        assert!(args.contains(&"--bind".to_string()));
        assert!(args.contains(&ws.path().display().to_string()));
        assert_eq!(&args[args.len() - 4..], &["--", "sh", "-c", "echo hi"]);
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn landlock_blocks_writes_outside_workspace_when_supported() {
        use landlock::{ABI, Access, AccessFs, Ruleset, RulesetAttr, RulesetStatus};

        let ws = TempDir::new().expect("ws");
        let outside_base = Path::new(env!("CARGO_MANIFEST_DIR")).join("target");
        let _ = std::fs::create_dir_all(&outside_base);
        let outside = TempDir::new_in(&outside_base).expect("outside");
        let outside_file = outside.path().join("blocked.txt");
        let inside_file = ws.path().join("allowed.txt");

        let cfg = ShellConfig {
            isolation: ShellIsolationMode::Landlock,
            isolation_fail_closed: false,
            ..Default::default()
        };

        let probe_enforced = Ruleset::default()
            .handle_access(AccessFs::from_all(ABI::V5))
            .and_then(|r| r.create())
            .is_ok();

        let script = format!(
            "echo ok > '{}' && echo bad > '{}'",
            inside_file.display(),
            outside_file.display()
        );
        let mut cmd =
            configure_isolated_shell_command(&script, ws.path(), &[ws.path().to_path_buf()], &cfg)
                .expect("configure landlock");
        let out = cmd.output().await.expect("spawn landlock cmd");
        assert!(inside_file.exists(), "workspace write should succeed");

        if probe_enforced {
            // Confirm kernel actually enforces Landlock rather than returning NotEnforced.
            let kernel_enforces = std::thread::spawn(|| {
                let status = Ruleset::default()
                    .handle_access(AccessFs::from_all(ABI::V5))
                    .ok()?
                    .create()
                    .ok()?
                    .restrict_self()
                    .ok()?;
                Some(status.ruleset != RulesetStatus::NotEnforced)
            })
            .join()
            .ok()
            .flatten()
            .unwrap_or(false);

            if kernel_enforces {
                assert!(
                    !out.status.success(),
                    "outside write should fail under landlock"
                );
                assert!(!outside_file.exists(), "outside file must not be created");
            }
        }
    }
}
