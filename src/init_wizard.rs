use std::io::{self, BufRead, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};

use crate::config::{AppConfig, ApprovalMode, LogFormat};

/// Options controlling `dev-bridge init`.
#[derive(Debug, Clone)]
pub struct InitOptions {
    /// Destination path for the generated TOML config file.
    pub output: PathBuf,
    /// Overwrite `output` without prompting if it already exists.
    pub force: bool,
    /// Skip interactive prompts and write a ready-to-edit default config.
    pub non_interactive: bool,
}

/// Run the `dev-bridge init` wizard against standard input/output.
pub fn run_init_wizard(opts: &InitOptions) -> Result<PathBuf, anyhow::Error> {
    let stdin = io::stdin();
    let mut reader = stdin.lock();
    let mut stdout = io::stdout();
    run_init_wizard_io(opts, &mut reader, &mut stdout)
}

/// Testable core of the `dev-bridge init` wizard using injected reader/writer.
pub fn run_init_wizard_io<R: BufRead, W: Write>(
    opts: &InitOptions,
    reader: &mut R,
    writer: &mut W,
) -> Result<PathBuf, anyhow::Error> {
    check_overwrite(opts, reader, writer)?;

    let cfg = if opts.non_interactive {
        build_default_non_interactive()?
    } else {
        collect_interactive_config(reader, writer)?
    };

    cfg.validate()
        .context("generated configuration failed validation")?;
    cfg.save_to_file(&opts.output)?;
    restrict_permissions_if_secret(&opts.output, cfg.tunnel.token.is_some())?;

    print_summary(writer, &opts.output, &cfg)?;
    Ok(opts.output.clone())
}

fn check_overwrite<R: BufRead, W: Write>(
    opts: &InitOptions,
    reader: &mut R,
    writer: &mut W,
) -> Result<(), anyhow::Error> {
    if !opts.output.exists() || opts.force {
        return Ok(());
    }
    if opts.non_interactive {
        bail!(
            "refusing to overwrite existing `{}` in non-interactive mode (pass --force)",
            opts.output.display()
        );
    }
    let msg = format!(
        "Config file `{}` already exists. Overwrite?",
        opts.output.display()
    );
    if !prompt_bool(reader, writer, &msg, false)? {
        bail!("aborted by user without overwriting existing config");
    }
    Ok(())
}

fn build_default_non_interactive() -> Result<AppConfig, anyhow::Error> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let mut cfg = AppConfig {
        workspaces: vec![cwd],
        ..Default::default()
    };
    cfg.auth.enabled = false;
    Ok(cfg)
}

fn collect_interactive_config<R: BufRead, W: Write>(
    reader: &mut R,
    writer: &mut W,
) -> Result<AppConfig, anyhow::Error> {
    writeln!(writer, "=== dev-bridge Configuration Wizard ===")?;
    writeln!(
        writer,
        "Press Enter to accept the default value in [brackets].\n"
    )?;

    let mut cfg = AppConfig::default();
    let bind_raw = prompt_str(reader, writer, "Bind address", "127.0.0.1:8787")?;
    cfg.bind_addr = bind_raw
        .parse::<SocketAddr>()
        .with_context(|| format!("invalid bind address `{bind_raw}`"))?;

    let default_ws = std::env::current_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
        .display()
        .to_string();
    let ws_raw = prompt_str(
        reader,
        writer,
        "Workspace directories (comma-separated)",
        &default_ws,
    )?;
    cfg.workspaces = parse_csv_paths(&ws_raw);

    let public_host = prompt_optional(
        reader,
        writer,
        "Public Cloudflare Tunnel hostname (optional, e.g. mcp.yourdomain.com)",
    )?;
    if let Some(host) = public_host {
        let clean = strip_scheme_and_path(&host);
        if !clean.is_empty() && !cfg.allowed_hosts.contains(&clean) {
            cfg.allowed_hosts.push(clean);
        }
    }

    configure_auth(reader, writer, &mut cfg)?;
    configure_tunnel(reader, writer, &mut cfg)?;
    configure_approval(reader, writer, &mut cfg)?;
    configure_logging(reader, writer, &mut cfg)?;

    Ok(cfg)
}

fn configure_auth<R: BufRead, W: Write>(
    reader: &mut R,
    writer: &mut W,
    cfg: &mut AppConfig,
) -> Result<(), anyhow::Error> {
    cfg.auth.enabled = prompt_bool(
        reader,
        writer,
        "Enable Cloudflare Zero Trust Access JWT verification?",
        true,
    )?;
    if !cfg.auth.enabled {
        return Ok(());
    }

    let domain = prompt_required(
        reader,
        writer,
        "Cloudflare Access team domain (e.g. myteam.cloudflareaccess.com)",
    )?;
    let aud = prompt_required(
        reader,
        writer,
        "Cloudflare Access Application AUD tag for /mcp",
    )?;
    let ui_aud = prompt_optional(
        reader,
        writer,
        "Optional separate AUD tag for /ui & /api (leave blank to reuse /mcp AUD)",
    )?;

    cfg.auth.cf_team_domain = Some(domain);
    cfg.auth.cf_aud = Some(aud);
    cfg.auth.ui_cf_aud = ui_aud;
    Ok(())
}

fn configure_tunnel<R: BufRead, W: Write>(
    reader: &mut R,
    writer: &mut W,
    cfg: &mut AppConfig,
) -> Result<(), anyhow::Error> {
    cfg.tunnel.enabled = prompt_bool(
        reader,
        writer,
        "Enable built-in Cloudflare Tunnel (cloudflared) supervisor on startup?",
        false,
    )?;
    if !cfg.tunnel.enabled {
        return Ok(());
    }

    cfg.tunnel.cloudflared_bin = prompt_str(
        reader,
        writer,
        "cloudflared binary path",
        &cfg.tunnel.cloudflared_bin,
    )?;
    cfg.tunnel.token = prompt_optional(
        reader,
        writer,
        "Cloudflare Tunnel token (optional; leave blank to pass CLOUDFLARE_TUNNEL_TOKEN env var)",
    )?;
    Ok(())
}

fn configure_approval<R: BufRead, W: Write>(
    reader: &mut R,
    writer: &mut W,
    cfg: &mut AppConfig,
) -> Result<(), anyhow::Error> {
    writeln!(writer, "\nApproval policy modes:")?;
    writeln!(
        writer,
        "  1) shell_and_overwrite (prompt for shell commands & file overwrites) [default]"
    )?;
    writeln!(
        writer,
        "  2) all_mutations (prompt for all writes, edits, and shell)"
    )?;
    writeln!(
        writer,
        "  3) auto_approve (auto-approve all sandboxed operations)"
    )?;

    let choice = prompt_str(reader, writer, "Select approval mode [1/2/3]", "1")?;
    cfg.approval.mode = match choice.trim() {
        "2" | "all_mutations" => ApprovalMode::AllMutations,
        "3" | "auto_approve" => ApprovalMode::AutoApprove,
        _ => ApprovalMode::ShellAndOverwrite,
    };
    Ok(())
}

fn configure_logging<R: BufRead, W: Write>(
    reader: &mut R,
    writer: &mut W,
    cfg: &mut AppConfig,
) -> Result<(), anyhow::Error> {
    let enable_file = prompt_bool(reader, writer, "Enable rolling file logs?", false)?;
    if enable_file {
        let dir = prompt_str(reader, writer, "Log file directory", "./logs")?;
        cfg.logging.file_dir = Some(PathBuf::from(dir));
    }
    let fmt_raw = prompt_str(
        reader,
        writer,
        "Log output format (compact/pretty/json)",
        "compact",
    )?;
    cfg.logging.format = match fmt_raw.trim().to_ascii_lowercase().as_str() {
        "pretty" => LogFormat::Pretty,
        "json" => LogFormat::Json,
        _ => LogFormat::Compact,
    };
    Ok(())
}

fn prompt_str<R: BufRead, W: Write>(
    reader: &mut R,
    writer: &mut W,
    label: &str,
    default: &str,
) -> Result<String, anyhow::Error> {
    write!(writer, "{label} [{default}]: ")?;
    writer.flush()?;
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let trimmed = line.trim();
    if trimmed.is_empty() {
        Ok(default.to_string())
    } else {
        Ok(trimmed.to_string())
    }
}

fn prompt_optional<R: BufRead, W: Write>(
    reader: &mut R,
    writer: &mut W,
    label: &str,
) -> Result<Option<String>, anyhow::Error> {
    write!(writer, "{label}: ")?;
    writer.flush()?;
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let trimmed = line.trim();
    if trimmed.is_empty() {
        Ok(None)
    } else {
        Ok(Some(trimmed.to_string()))
    }
}

fn prompt_required<R: BufRead, W: Write>(
    reader: &mut R,
    writer: &mut W,
    label: &str,
) -> Result<String, anyhow::Error> {
    loop {
        if let Some(val) = prompt_optional(reader, writer, label)? {
            return Ok(val);
        }
        writeln!(writer, "Value cannot be empty. Please try again.")?;
    }
}

fn prompt_bool<R: BufRead, W: Write>(
    reader: &mut R,
    writer: &mut W,
    label: &str,
    default: bool,
) -> Result<bool, anyhow::Error> {
    let hint = if default { "Y/n" } else { "y/N" };
    write!(writer, "{label} [{hint}]: ")?;
    writer.flush()?;
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let trimmed = line.trim().to_ascii_lowercase();
    if trimmed.is_empty() {
        return Ok(default);
    }
    match trimmed.as_str() {
        "y" | "yes" | "true" | "1" => Ok(true),
        "n" | "no" | "false" | "0" => Ok(false),
        _ => Ok(default),
    }
}

fn parse_csv_paths(raw: &str) -> Vec<PathBuf> {
    raw.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .collect()
}

fn strip_scheme_and_path(raw: &str) -> String {
    let no_scheme = raw
        .trim()
        .trim_start_matches("https://")
        .trim_start_matches("http://");
    no_scheme
        .split('/')
        .next()
        .unwrap_or_default()
        .trim()
        .to_string()
}

fn restrict_permissions_if_secret(path: &Path, has_secret: bool) -> Result<(), anyhow::Error> {
    if !has_secret {
        return Ok(());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let perms = std::fs::Permissions::from_mode(0o600);
        std::fs::set_permissions(path, perms)?;
    }
    Ok(())
}

fn print_summary<W: Write>(
    writer: &mut W,
    output: &Path,
    cfg: &AppConfig,
) -> Result<(), anyhow::Error> {
    writeln!(writer, "\nWrote configuration to {}", output.display())?;
    writeln!(writer, "Next steps:")?;
    writeln!(
        writer,
        "  1. In Cloudflare Zero Trust -> Networks -> Tunnels -> Public Hostname, set Service Type = HTTP and URL = {}",
        cfg.bind_addr
    )?;
    writeln!(
        writer,
        "  2. Start the server: dev-bridge --config {}",
        output.display()
    )?;
    writeln!(
        writer,
        "  3. Full Cloudflare & Gemini Web setup guide: docs/cloudflare-setup.md"
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use tempfile::TempDir;

    #[test]
    fn interactive_wizard_generates_valid_reloadable_config() {
        let dir = TempDir::new().expect("tempdir");
        let output = dir.path().join("dev-bridge.toml");
        let ws = dir.path().display().to_string();

        let input = format!(
            "127.0.0.1:9999\n{ws}\nhttps://mcp.example.com/mcp\ny\nteam.cloudflareaccess.com\nmcp-aud-1\nui-aud-2\ny\n/usr/bin/cloudflared\neyJh-token\n2\ny\n./logs\njson\n"
        );
        let mut reader = Cursor::new(input.into_bytes());
        let mut out = Vec::new();

        let opts = InitOptions {
            output: output.clone(),
            force: false,
            non_interactive: false,
        };
        run_init_wizard_io(&opts, &mut reader, &mut out).expect("wizard succeeds");

        let loaded = AppConfig::from_optional_file(Some(&output)).expect("reload toml");
        assert_eq!(loaded.bind_addr.to_string(), "127.0.0.1:9999");
        assert!(
            loaded
                .allowed_hosts
                .contains(&"mcp.example.com".to_string())
        );
        assert_eq!(
            loaded.auth.cf_team_domain.as_deref(),
            Some("team.cloudflareaccess.com")
        );
        assert_eq!(loaded.auth.cf_aud.as_deref(), Some("mcp-aud-1"));
        assert_eq!(loaded.auth.ui_cf_aud.as_deref(), Some("ui-aud-2"));
        assert!(loaded.tunnel.enabled);
        assert_eq!(loaded.tunnel.token.as_deref(), Some("eyJh-token"));
        assert_eq!(loaded.approval.mode, ApprovalMode::AllMutations);
        assert_eq!(loaded.logging.file_dir, Some(PathBuf::from("./logs")));
        assert_eq!(loaded.logging.format, LogFormat::Json);
    }

    #[test]
    fn wizard_refuses_overwrite_when_declined() {
        let dir = TempDir::new().expect("tempdir");
        let output = dir.path().join("dev-bridge.toml");
        std::fs::write(&output, "existing").expect("seed file");

        let mut reader = Cursor::new(b"n\n".to_vec());
        let mut out = Vec::new();
        let opts = InitOptions {
            output: output.clone(),
            force: false,
            non_interactive: false,
        };
        let err = run_init_wizard_io(&opts, &mut reader, &mut out).expect_err("should abort");
        assert!(err.to_string().contains("aborted"));
        assert_eq!(std::fs::read_to_string(&output).expect("read"), "existing");
    }

    #[test]
    fn non_interactive_wizard_writes_default_config() {
        let dir = TempDir::new().expect("tempdir");
        let output = dir.path().join("dev-bridge.toml");
        let mut reader = Cursor::new(Vec::new());
        let mut out = Vec::new();

        let opts = InitOptions {
            output: output.clone(),
            force: false,
            non_interactive: true,
        };
        run_init_wizard_io(&opts, &mut reader, &mut out).expect("non-interactive wizard");
        let loaded = AppConfig::from_optional_file(Some(&output)).expect("reload");
        assert!(!loaded.auth.enabled);
        assert!(!loaded.workspaces.is_empty());
    }
}
