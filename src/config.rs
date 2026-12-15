use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Top-level configuration for the `dev-bridge` MCP server.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    /// Socket address to bind the HTTP server to.
    pub bind_addr: SocketAddr,
    /// Explicitly allow binding to a non-loopback address.
    pub allow_non_loopback: bool,
    /// Allowed workspace root directories for file and shell operations.
    pub workspaces: Vec<PathBuf>,
    /// Allowed HTTP `Host` header values for DNS rebinding protection.
    pub allowed_hosts: Vec<String>,
    /// Use stateless Streamable HTTP mode (recommended behind tunnels).
    pub stateless_mcp: bool,
    /// Cloudflare Zero Trust Access authentication settings.
    pub auth: AuthConfig,
    /// Optional built-in Cloudflare Tunnel (`cloudflared`) supervisor settings.
    pub tunnel: TunnelConfig,
    /// Interactive permission approval policy settings.
    pub approval: ApprovalConfig,
    /// Shell execution limits and environment filtering settings.
    pub shell: ShellConfig,
    /// Structured logging, rolling file output, and memory buffer settings.
    pub logging: LoggingConfig,
    /// Self-update settings powered by `sigilup`.
    pub update: UpdateConfig,
    /// Maximum number of entries retained in the in-memory audit log.
    pub audit_capacity: usize,
}

/// Cloudflare Zero Trust Access authentication configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AuthConfig {
    /// Require `Cf-Access-Jwt-Assertion` JWT verification on `/mcp` and `/ui` + `/api`.
    pub enabled: bool,
    /// Cloudflare Access team domain, e.g. `myteam.cloudflareaccess.com`.
    pub cf_team_domain: Option<String>,
    /// Cloudflare Access application Audience (AUD) tag for `/mcp`.
    pub cf_aud: Option<String>,
    /// Optional separate Audience (AUD) tag for `/ui` and `/api` browser access.
    /// Falls back to `cf_aud` when unset.
    pub ui_cf_aud: Option<String>,
    /// JWKS cache TTL in seconds.
    pub jwks_ttl_secs: u64,
}

/// Built-in Cloudflare Tunnel (`cloudflared`) process supervisor settings.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct TunnelConfig {
    /// Automatically start the managed `cloudflared` tunnel on server startup.
    pub enabled: bool,
    /// Cloudflare Zero Trust Tunnel token (passed via `TUNNEL_TOKEN` env var, never logged).
    pub token: Option<String>,
    /// Path or binary name of `cloudflared`.
    pub cloudflared_bin: String,
    /// Additional arguments passed to `cloudflared tunnel run`.
    pub extra_args: Vec<String>,
}

/// Policy tier governing when human approval is required for mutating/shell tools.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalMode {
    /// Approve all sandboxed operations automatically.
    AutoApprove,
    /// Require approval for `run_command`, `kill_command`, and `write_file` with `overwrite=true`.
    #[default]
    ShellAndOverwrite,
    /// Require approval for all file writes, edits, and shell commands.
    AllMutations,
}

/// Approval policy and shell command allow/deny prefix rules.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ApprovalConfig {
    /// Active policy tier.
    pub mode: ApprovalMode,
    /// Global emergency switch rejecting all write, edit, and shell mutations.
    pub read_only: bool,
    /// Seconds to wait for human approval via WebUI before rejecting (clamped 5..=90).
    pub timeout_secs: u64,
    /// Command prefixes automatically approved without prompting (unless matched by deny list).
    pub shell_allow_prefixes: Vec<String>,
    /// Command prefixes/substrings always denied immediately.
    pub shell_deny_prefixes: Vec<String>,
}

/// Shell command execution policy and resource bounds.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ShellConfig {
    /// Default synchronous wait duration in seconds before moving to background.
    pub default_wait_secs: u64,
    /// Maximum allowed synchronous wait duration per request in seconds.
    pub max_wait_secs: u64,
    /// Default output byte limit returned per tool call.
    pub default_max_output_bytes: usize,
    /// Maximum number of concurrent or retained background tasks.
    pub max_tasks: usize,
    /// Maximum total runtime in seconds before a background task is automatically killed (`0` disables).
    pub max_runtime_secs: u64,
    /// Seconds to retain finished tasks before automatic eviction (`0` disables TTL cleanup).
    pub completed_task_ttl_secs: u64,
    /// Environment variable prefixes/names stripped from child shell processes.
    pub scrub_env_prefixes: Vec<String>,
}

/// Output format for console and file logs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum LogFormat {
    #[default]
    Compact,
    Pretty,
    Json,
}

/// Rolling rotation cadence for log files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum LogRotation {
    #[default]
    Daily,
    Hourly,
    Never,
}

/// Logging configuration for console, rolling files, and WebUI log buffer.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct LoggingConfig {
    /// Default log level (`error`, `warn`, `info`, `debug`, `trace`).
    pub level: String,
    /// Optional explicit `RUST_LOG`-style filter string overriding `level`.
    pub filter: Option<String>,
    /// Output format (`compact`, `pretty`, `json`).
    pub format: LogFormat,
    /// Directory for rolling log files (disabled when `None`).
    pub file_dir: Option<PathBuf>,
    /// File name prefix for rolling log files.
    pub file_prefix: String,
    /// Rolling rotation interval (`daily`, `hourly`, `never`).
    pub rotation: LogRotation,
    /// Maximum lines retained in the in-memory buffer for WebUI `/api/logs`.
    pub max_memory_lines: usize,
}

/// Self-update configuration using `sigilup` hybrid signature verification.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdateConfig {
    /// Signed update manifest URL (`latest.hsig.json`).
    pub manifest_url: String,
    /// HTTPS URL prefixes allowed for update asset downloads.
    pub allowed_url_prefixes: Vec<String>,
    /// Path to `sigilup-pins.json` containing trusted release public keys.
    pub pins_file: Option<PathBuf>,
    /// Optional path to `epoch.json` for persistent anti-rollback state.
    pub epoch_file: Option<PathBuf>,
    /// Maximum allowed archive/binary size in bytes during installation.
    pub max_archive_bytes: u64,
}

/// Errors produced while loading, validating, or saving `AppConfig`.
#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("failed to read config file `{path}`: {source}")]
    ReadFile {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("failed to parse TOML config `{path}`: {source}")]
    ParseToml {
        path: String,
        #[source]
        source: toml::de::Error,
    },
    #[error("failed to serialize TOML config: {0}")]
    SerializeToml(#[from] toml::ser::Error),
    #[error("failed to write config file `{path}`: {source}")]
    WriteFile {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("refusing to bind to non-loopback address `{0}` without allow_non_loopback = true")]
    NonLoopbackForbidden(SocketAddr),
    #[error("at least one workspace directory must be configured")]
    NoWorkspaces,
    #[error("auth is enabled, but `cf_team_domain` is missing")]
    MissingTeamDomain,
    #[error("auth is enabled, but `cf_aud` is missing")]
    MissingAudience,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            bind_addr: SocketAddr::from(([127, 0, 0, 1], 8787)),
            allow_non_loopback: false,
            workspaces: Vec::new(),
            allowed_hosts: vec![
                "localhost".to_string(),
                "127.0.0.1".to_string(),
                "::1".to_string(),
            ],
            stateless_mcp: true,
            auth: AuthConfig::default(),
            tunnel: TunnelConfig::default(),
            approval: ApprovalConfig::default(),
            shell: ShellConfig::default(),
            logging: LoggingConfig::default(),
            update: UpdateConfig::default(),
            audit_capacity: 500,
        }
    }
}

impl Default for AuthConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            cf_team_domain: None,
            cf_aud: None,
            ui_cf_aud: None,
            jwks_ttl_secs: 300,
        }
    }
}

impl Default for TunnelConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            token: None,
            cloudflared_bin: "cloudflared".to_string(),
            extra_args: Vec::new(),
        }
    }
}

impl Default for ApprovalConfig {
    fn default() -> Self {
        Self {
            mode: ApprovalMode::ShellAndOverwrite,
            read_only: false,
            timeout_secs: 60,
            shell_allow_prefixes: vec![
                "git status".to_string(),
                "git diff".to_string(),
                "git log".to_string(),
                "ls".to_string(),
                "cargo check".to_string(),
            ],
            shell_deny_prefixes: vec![
                "rm -rf /".to_string(),
                "mkfs".to_string(),
                "dd if=".to_string(),
                "shutdown".to_string(),
                "reboot".to_string(),
            ],
        }
    }
}

impl Default for ShellConfig {
    fn default() -> Self {
        Self {
            default_wait_secs: 30,
            max_wait_secs: 60,
            default_max_output_bytes: 32 * 1024,
            max_tasks: 64,
            max_runtime_secs: 600,
            completed_task_ttl_secs: 1800,
            scrub_env_prefixes: vec![
                "CF_".to_string(),
                "CLOUDFLARE_".to_string(),
                "TUNNEL_TOKEN".to_string(),
                "AWS_SECRET".to_string(),
                "AWS_SESSION_TOKEN".to_string(),
                "GITHUB_TOKEN".to_string(),
                "GH_TOKEN".to_string(),
                "GOOGLE_APPLICATION_CREDENTIALS".to_string(),
                "OPENAI_API_KEY".to_string(),
                "ANTHROPIC_API_KEY".to_string(),
                "GEMINI_API_KEY".to_string(),
            ],
        }
    }
}

impl Default for LoggingConfig {
    fn default() -> Self {
        Self {
            level: "info".to_string(),
            filter: None,
            format: LogFormat::Compact,
            file_dir: None,
            file_prefix: "dev-bridge.log".to_string(),
            rotation: LogRotation::Daily,
            max_memory_lines: 500,
        }
    }
}

impl Default for UpdateConfig {
    fn default() -> Self {
        Self {
            manifest_url:
                "https://github.com/zkz098/dev-bridge/releases/latest/download/latest.hsig.json"
                    .to_string(),
            allowed_url_prefixes: vec![
                "https://github.com/zkz098/dev-bridge/releases/".to_string(),
            ],
            pins_file: None,
            epoch_file: None,
            max_archive_bytes: 256 * 1024 * 1024,
        }
    }
}

impl AppConfig {
    /// Load configuration from a TOML file if provided, otherwise return defaults.
    pub fn from_optional_file(path: Option<&Path>) -> Result<Self, ConfigError> {
        let Some(path) = path else {
            return Ok(Self::default());
        };
        let raw = std::fs::read_to_string(path).map_err(|source| ConfigError::ReadFile {
            path: path.display().to_string(),
            source,
        })?;
        toml::from_str(&raw).map_err(|source| ConfigError::ParseToml {
            path: path.display().to_string(),
            source,
        })
    }

    /// Persist configuration atomically to `path` via a temporary sibling file.
    pub fn save_to_file(&self, path: &Path) -> Result<(), ConfigError> {
        let serialized = toml::to_string_pretty(self)?;
        let tmp_path = path.with_extension("toml.tmp");
        std::fs::write(&tmp_path, serialized).map_err(|source| ConfigError::WriteFile {
            path: tmp_path.display().to_string(),
            source,
        })?;
        std::fs::rename(&tmp_path, path).map_err(|source| ConfigError::WriteFile {
            path: path.display().to_string(),
            source,
        })?;
        Ok(())
    }

    /// Return a copy of `AppConfig` safe to serialize to the WebUI API (secrets redacted).
    pub fn redacted_for_api(&self) -> Self {
        let mut copy = self.clone();
        copy.tunnel.token = None;
        copy
    }

    /// Validate security invariants before starting the server.
    pub fn validate(&self) -> Result<(), ConfigError> {
        if !self.bind_addr.ip().is_loopback() && !self.allow_non_loopback {
            return Err(ConfigError::NonLoopbackForbidden(self.bind_addr));
        }
        if self.workspaces.is_empty() {
            return Err(ConfigError::NoWorkspaces);
        }
        if self.auth.enabled {
            let has_domain = self
                .auth
                .cf_team_domain
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty());
            if !has_domain {
                return Err(ConfigError::MissingTeamDomain);
            }
            let has_aud = self
                .auth
                .cf_aud
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty());
            if !has_aud {
                return Err(ConfigError::MissingAudience);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn validate_rejects_non_loopback_by_default() {
        let cfg = AppConfig {
            bind_addr: "0.0.0.0:8787".parse().expect("valid addr"),
            workspaces: vec![PathBuf::from(".")],
            auth: AuthConfig {
                enabled: false,
                ..Default::default()
            },
            ..Default::default()
        };
        assert!(matches!(
            cfg.validate(),
            Err(ConfigError::NonLoopbackForbidden(_))
        ));
    }

    #[test]
    fn validate_requires_cf_fields_when_auth_enabled() {
        let mut cfg = AppConfig {
            workspaces: vec![PathBuf::from(".")],
            ..Default::default()
        };
        assert!(matches!(
            cfg.validate(),
            Err(ConfigError::MissingTeamDomain)
        ));

        cfg.auth.cf_team_domain = Some("demo.cloudflareaccess.com".into());
        assert!(matches!(cfg.validate(), Err(ConfigError::MissingAudience)));

        cfg.auth.cf_aud = Some("aud-tag".into());
        assert!(cfg.validate().is_ok());
    }

    #[test]
    fn save_and_reload_roundtrip() {
        let dir = TempDir::new().expect("tempdir");
        let path = dir.path().join("dev-bridge.toml");
        let cfg = AppConfig {
            workspaces: vec![dir.path().to_path_buf()],
            auth: AuthConfig {
                enabled: false,
                ..Default::default()
            },
            ..Default::default()
        };
        cfg.save_to_file(&path).expect("save config");
        let loaded = AppConfig::from_optional_file(Some(&path)).expect("reload");
        assert_eq!(loaded.workspaces, cfg.workspaces);
        assert_eq!(loaded.approval.mode, ApprovalMode::ShellAndOverwrite);
    }
}
