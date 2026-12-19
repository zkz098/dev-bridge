use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Result;
use axum::response::Redirect;
use axum::routing::get;
use axum::{Json, Router, middleware};
use clap::{Parser, Subcommand, ValueEnum};
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use serde_json::json;
use tokio_util::sync::CancellationToken;
use tower_http::CompressionLevel;
use tower_http::compression::CompressionLayer;
use tower_http::trace::TraceLayer;
use tracing::{info, warn};

use dev_bridge::auth::{CfAccessVerifier, cf_access_middleware, host_check_middleware};
use dev_bridge::config::{AppConfig, LogFormat};
use dev_bridge::init_wizard::{InitOptions, run_init_wizard};
use dev_bridge::logging::init_logging;
use dev_bridge::state::AppState;
use dev_bridge::tools::DevBridgeServer;
use dev_bridge::updater::{UpdateManager, UpdateStateKind};
use dev_bridge::webui::{api, assets};

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CliLogFormat {
    Compact,
    Pretty,
    Json,
}

impl From<CliLogFormat> for LogFormat {
    fn from(value: CliLogFormat) -> Self {
        match value {
            CliLogFormat::Compact => Self::Compact,
            CliLogFormat::Pretty => Self::Pretty,
            CliLogFormat::Json => Self::Json,
        }
    }
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Interactive wizard to generate a dev-bridge.toml configuration file.
    Init {
        /// Output path for the generated TOML file.
        #[arg(short, long, default_value = "dev-bridge.toml")]
        output: PathBuf,

        /// Overwrite existing config file without prompting.
        #[arg(short, long)]
        force: bool,

        /// Generate default configuration without interactive prompts.
        #[arg(long)]
        non_interactive: bool,
    },
    /// Check for or install verified updates using sigilup.
    Update {
        /// Check for available updates without downloading or installing.
        #[arg(long)]
        check: bool,

        /// Override update manifest URL (`latest.hsig.json`).
        #[arg(long)]
        manifest_url: Option<String>,

        /// Override path to `sigilup-pins.json` trust root file.
        #[arg(long)]
        pins_file: Option<PathBuf>,
    },
    /// Validate configuration and check local environment readiness (alias: doctor).
    #[command(visible_alias = "doctor")]
    Check,
}

/// CLI arguments for `dev-bridge`.
#[derive(Debug, Parser)]
#[command(name = "dev-bridge", version, about)]
struct Cli {
    /// Optional subcommand (defaults to starting the MCP + WebUI server).
    #[command(subcommand)]
    command: Option<Commands>,

    /// Optional path to a TOML configuration file.
    #[arg(long, env = "DEV_BRIDGE_CONFIG", global = true)]
    config: Option<PathBuf>,

    /// Bind address (default from config or 127.0.0.1:8787).
    #[arg(long, env = "DEV_BRIDGE_BIND")]
    bind: Option<SocketAddr>,

    /// Allowed workspace directory (repeatable).
    #[arg(
        long = "workspace",
        env = "DEV_BRIDGE_WORKSPACES",
        value_delimiter = ','
    )]
    workspaces: Vec<PathBuf>,

    /// Additional allowed HTTP Host headers (repeatable, e.g. mcp.example.com).
    #[arg(
        long = "allowed-host",
        env = "DEV_BRIDGE_ALLOWED_HOSTS",
        value_delimiter = ','
    )]
    allowed_hosts: Vec<String>,

    /// Disable Cloudflare Access JWT verification (local testing ONLY).
    #[arg(long, global = true)]
    no_auth: bool,

    /// Cloudflare Access team domain (e.g. myteam.cloudflareaccess.com).
    #[arg(long, env = "CF_ACCESS_TEAM_DOMAIN")]
    cf_team_domain: Option<String>,

    /// Cloudflare Access application Audience (AUD) tag for `/mcp`.
    #[arg(long, env = "CF_ACCESS_AUD")]
    cf_aud: Option<String>,

    /// Optional separate Cloudflare Access AUD tag for `/ui` and `/api`.
    #[arg(long, env = "CF_ACCESS_UI_AUD")]
    ui_cf_aud: Option<String>,

    /// Cloudflare Tunnel token for built-in managed `cloudflared`.
    #[arg(long, env = "CLOUDFLARE_TUNNEL_TOKEN")]
    tunnel_token: Option<String>,

    /// Auto-start the built-in Cloudflare Tunnel supervisor on startup.
    #[arg(long, env = "DEV_BRIDGE_TUNNEL_ENABLE")]
    tunnel_enable: bool,

    /// Log level (`error`, `warn`, `info`, `debug`, `trace`).
    #[arg(long, env = "DEV_BRIDGE_LOG_LEVEL")]
    log_level: Option<String>,

    /// Log output format (`compact`, `pretty`, `json`).
    #[arg(long, env = "DEV_BRIDGE_LOG_FORMAT", value_enum)]
    log_format: Option<CliLogFormat>,

    /// Directory for rolling log files (enables file logging when set).
    #[arg(long, env = "DEV_BRIDGE_LOG_DIR")]
    log_dir: Option<PathBuf>,

    /// Path to persistent `redb` storage file.
    #[arg(long, env = "DEV_BRIDGE_STORAGE_PATH")]
    storage_path: Option<PathBuf>,

    /// Disable persistent `redb` storage (in-memory only).
    #[arg(long, env = "DEV_BRIDGE_NO_PERSIST")]
    no_persist: bool,
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    match &cli.command {
        Some(Commands::Init {
            output,
            force,
            non_interactive,
        }) => {
            run_init_wizard(&InitOptions {
                output: output.clone(),
                force: *force,
                non_interactive: *non_interactive,
            })?;
            return Ok(());
        }
        Some(Commands::Update {
            check,
            manifest_url,
            pins_file,
        }) => {
            return run_cli_update(&cli, *check, manifest_url.as_deref(), pins_file.as_deref())
                .await;
        }
        Some(Commands::Check) => {
            return run_cli_check(&cli);
        }
        None => {}
    }

    let config = load_and_merge_config(&cli)?;
    let (_log_guard, log_buffer) = init_logging(&config.logging)?;
    config.validate()?;

    let mcp_verifier = Arc::new(CfAccessVerifier::from_config(&config.auth)?);
    let ui_verifier = Arc::new(CfAccessVerifier::from_config_for_ui(&config.auth)?);
    let state = AppState::with_interactive_gate(config.clone(), cli.config.clone(), log_buffer)?;
    let ct = CancellationToken::new();

    if config.tunnel.enabled
        && let Err(err) = state.tunnel.start().await
    {
        warn!(error = %err, "failed to auto-start managed cloudflared tunnel");
    }

    let app = build_router(
        &config,
        state.clone(),
        mcp_verifier,
        ui_verifier,
        ct.clone(),
    );
    let listener = tokio::net::TcpListener::bind(config.bind_addr).await?;
    info!(
        bind = %config.bind_addr,
        auth_enabled = config.auth.enabled,
        stateless_mcp = config.stateless_mcp,
        tunnel_enabled = config.tunnel.enabled,
        log_dir = ?config.logging.file_dir,
        workspaces = ?config.workspaces,
        "dev-bridge listening (MCP at /mcp, WebUI at /ui/)"
    );

    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal(ct, state))
        .await?;
    Ok(())
}

fn load_and_merge_config(cli: &Cli) -> Result<AppConfig> {
    let mut cfg = AppConfig::from_optional_file(cli.config.as_deref())?;
    if let Some(bind) = cli.bind {
        cfg.bind_addr = bind;
    }
    if !cli.workspaces.is_empty() {
        cfg.workspaces = cli.workspaces.clone();
    }
    for host in &cli.allowed_hosts {
        if !host.trim().is_empty() && !cfg.allowed_hosts.contains(host) {
            cfg.allowed_hosts.push(host.clone());
        }
    }
    if cli.no_auth {
        cfg.auth.enabled = false;
    }
    if let Some(domain) = &cli.cf_team_domain {
        cfg.auth.cf_team_domain = Some(domain.clone());
    }
    if let Some(aud) = &cli.cf_aud {
        cfg.auth.cf_aud = Some(aud.clone());
    }
    if let Some(ui_aud) = &cli.ui_cf_aud {
        cfg.auth.ui_cf_aud = Some(ui_aud.clone());
    }
    if let Some(token) = &cli.tunnel_token
        && !token.trim().is_empty()
    {
        cfg.tunnel.token = Some(token.trim().to_string());
    }
    if cli.tunnel_enable {
        cfg.tunnel.enabled = true;
    }
    if let Some(level) = &cli.log_level {
        cfg.logging.level = level.clone();
    }
    if let Some(format) = cli.log_format {
        cfg.logging.format = format.into();
    }
    if let Some(dir) = &cli.log_dir {
        cfg.logging.file_dir = Some(dir.clone());
    }
    if let Some(path) = &cli.storage_path {
        cfg.storage.path = Some(path.clone());
    }
    if cli.no_persist {
        cfg.storage.enabled = false;
    }
    Ok(cfg)
}

fn build_router(
    config: &AppConfig,
    state: AppState,
    mcp_verifier: Arc<CfAccessVerifier>,
    ui_verifier: Arc<CfAccessVerifier>,
    ct: CancellationToken,
) -> Router {
    let mut mcp_cfg = StreamableHttpServerConfig::default();
    mcp_cfg.legacy_session_mode = !config.stateless_mcp;
    mcp_cfg.json_response = true;
    mcp_cfg.cancellation_token = ct;
    // Dynamic Host validation is enforced globally via `host_check_middleware` so WebUI updates take effect live.
    mcp_cfg = mcp_cfg.disable_allowed_hosts();

    let mcp_server = DevBridgeServer::new(state.clone());
    let mcp_service = StreamableHttpService::new(
        move || Ok(mcp_server.clone()),
        LocalSessionManager::default().into(),
        mcp_cfg,
    );

    let protected_mcp = Router::new().nest_service("/mcp", mcp_service).route_layer(
        middleware::from_fn_with_state(mcp_verifier, cf_access_middleware),
    );

    let protected_ui = Router::new()
        .nest("/api", api::api_router().with_state(state.clone()))
        .route("/ui", get(assets::ui_redirect))
        .route("/ui/", get(assets::ui_index))
        .route("/ui/{*path}", get(assets::ui_asset))
        .route_layer(middleware::from_fn_with_state(
            ui_verifier,
            cf_access_middleware,
        ));

    Router::new()
        .route("/", get(|| async { Redirect::temporary("/ui/") }))
        .route("/health", get(health_handler))
        .merge(protected_mcp)
        .merge(protected_ui)
        .layer(middleware::from_fn_with_state(
            state.config,
            host_check_middleware,
        ))
        .layer(CompressionLayer::new().quality(CompressionLevel::Fastest))
        .layer(TraceLayer::new_for_http())
}

async fn health_handler() -> Json<serde_json::Value> {
    Json(json!({
        "status": "ok",
        "service": "dev-bridge",
        "version": env!("CARGO_PKG_VERSION"),
    }))
}

async fn shutdown_signal(ct: CancellationToken, state: AppState) {
    let _ = tokio::signal::ctrl_c().await;
    info!("received Ctrl+C, shutting down gracefully");
    let _ = state.tunnel.stop().await;
    ct.cancel();
}

async fn run_cli_update(
    cli: &Cli,
    check_only: bool,
    manifest_url: Option<&str>,
    pins_file: Option<&std::path::Path>,
) -> Result<()> {
    let mut cfg = load_and_merge_config(cli)?;
    if let Some(url) = manifest_url {
        cfg.update.manifest_url = url.to_string();
    }
    if let Some(pins) = pins_file {
        cfg.update.pins_file = Some(pins.to_path_buf());
    }
    let mgr = UpdateManager::new(Arc::new(tokio::sync::RwLock::new(cfg)));

    let snap = if check_only {
        mgr.check().await.map_err(anyhow::Error::msg)?
    } else {
        mgr.apply().await.map_err(anyhow::Error::msg)?
    };

    match snap.state {
        UpdateStateKind::UpToDate => {
            println!("dev-bridge {} is already up to date.", snap.current_version);
        }
        UpdateStateKind::UpdateAvailable => {
            println!(
                "Update available: {} -> {} ({})",
                snap.current_version,
                snap.available_version.as_deref().unwrap_or("unknown"),
                snap.asset_url.as_deref().unwrap_or_default()
            );
        }
        UpdateStateKind::InstalledRestartRequired => {
            println!(
                "Updated dev-bridge {} -> {}. Please restart dev-bridge.",
                snap.current_version,
                snap.available_version.as_deref().unwrap_or("new")
            );
        }
        other => {
            println!("Update status: {other:?}");
        }
    }
    Ok(())
}

fn run_cli_check(cli: &Cli) -> Result<()> {
    let mut errors = 0usize;
    let mut warnings = 0usize;

    println!(
        "dev-bridge v{} environment check",
        env!("CARGO_PKG_VERSION")
    );
    let cfg = match load_and_merge_config(cli) {
        Ok(c) => {
            println!(
                "  [OK]   Config loaded ({})",
                cli.config.as_ref().map_or_else(
                    || "defaults / env / CLI".to_string(),
                    |p| p.display().to_string()
                )
            );
            c
        }
        Err(err) => {
            println!("  [FAIL] Config load failed: {err}");
            anyhow::bail!("configuration check failed");
        }
    };

    if let Err(err) = cfg.validate() {
        println!("  [FAIL] Config validation: {err}");
        errors += 1;
    } else {
        println!(
            "  [OK]   Config valid (bind={}, auth={}, mode={:?}, isolation={:?})",
            cfg.bind_addr, cfg.auth.enabled, cfg.approval.mode, cfg.shell.isolation
        );
    }

    check_workspaces(&cfg, &mut errors);
    check_external_tools(&cfg, &mut errors, &mut warnings);
    check_storage_and_tunnel(&cfg, cli.config.as_deref(), &mut warnings);

    println!("Summary: {errors} error(s), {warnings} warning(s).");
    if errors > 0 {
        anyhow::bail!("dev-bridge check found {errors} error(s)");
    }
    Ok(())
}

fn check_workspaces(cfg: &AppConfig, errors: &mut usize) {
    if cfg.workspaces.is_empty() {
        println!("  [FAIL] No workspace roots configured");
        *errors += 1;
        return;
    }
    for ws in &cfg.workspaces {
        if ws.is_dir() {
            println!("  [OK]   Workspace: {}", ws.display());
        } else {
            println!(
                "  [FAIL] Workspace missing or not a directory: {}",
                ws.display()
            );
            *errors += 1;
        }
    }
}

fn check_external_tools(cfg: &AppConfig, errors: &mut usize, warnings: &mut usize) {
    if command_available("git", &["--version"]) {
        println!("  [OK]   git available");
    } else {
        println!("  [WARN] git not found in PATH (git_* tools will fail)");
        *warnings += 1;
    }

    if matches!(
        cfg.shell.isolation,
        dev_bridge::config::ShellIsolationMode::Bwrap
    ) {
        if command_available(&cfg.shell.bwrap_bin, &["--version"]) {
            println!("  [OK]   bwrap available ({})", cfg.shell.bwrap_bin);
        } else if cfg.shell.isolation_fail_closed {
            println!(
                "  [FAIL] bwrap not found ({}) while isolation_fail_closed=true",
                cfg.shell.bwrap_bin
            );
            *errors += 1;
        } else {
            println!(
                "  [WARN] bwrap not found ({}); commands will fall back to unisolated sh",
                cfg.shell.bwrap_bin
            );
            *warnings += 1;
        }
    }

    if cfg.tunnel.enabled {
        if command_available(&cfg.tunnel.cloudflared_bin, &["--version"]) {
            println!(
                "  [OK]   cloudflared available ({})",
                cfg.tunnel.cloudflared_bin
            );
        } else {
            println!(
                "  [FAIL] cloudflared not found ({}) while tunnel.enabled=true",
                cfg.tunnel.cloudflared_bin
            );
            *errors += 1;
        }
    }
}

fn check_storage_and_tunnel(
    cfg: &AppConfig,
    config_path: Option<&std::path::Path>,
    warnings: &mut usize,
) {
    if cfg.tunnel.enabled
        && cfg
            .tunnel
            .token
            .as_deref()
            .is_none_or(|t| t.trim().is_empty())
    {
        println!("  [WARN] tunnel.enabled=true but no tunnel token is configured");
        *warnings += 1;
    }
    if cfg.storage.enabled {
        let resolved = cfg
            .storage
            .path
            .clone()
            .or_else(|| config_path.map(|p| p.with_extension("redb")));
        if let Some(path) = resolved {
            println!("  [OK]   Persistent storage path: {}", path.display());
        } else {
            println!(
                "  [WARN] Persistent storage enabled, but no --config or --storage-path given (running in-memory)"
            );
            *warnings += 1;
        }
    } else {
        println!("  [WARN] Persistent storage disabled (in-memory audit/rollback only)");
        *warnings += 1;
    }
}

fn command_available(bin: &str, args: &[&str]) -> bool {
    std::process::Command::new(bin)
        .args(args)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}
