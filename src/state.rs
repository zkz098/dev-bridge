use std::path::PathBuf;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;

use crate::approval::ApprovalGate;
use crate::approval_queue::InteractiveApprovalGate;
use crate::audit::AuditLog;
use crate::config::{
    AppConfig, ApprovalConfig, SandboxConfig, ShellConfig, TunnelConfig, UpdateConfig,
};
use crate::logging::LogBuffer;
use crate::rollback::RollbackStore;
use crate::sandbox::WorkspaceSandbox;
use crate::storage::RedbStore;
use crate::task_manager::TaskManager;
use crate::tunnel::TunnelManager;
use crate::updater::UpdateManager;

/// Optional tunnel configuration fields editable via the WebUI.
#[derive(Debug, Clone, Deserialize)]
pub struct TunnelConfigUpdate {
    pub enabled: bool,
    pub cloudflared_bin: String,
    pub extra_args: Vec<String>,
    #[serde(default)]
    pub token: Option<String>,
    #[serde(default)]
    pub clear_token: bool,
}

/// Hot-reloadable configuration subset editable from the WebUI.
#[derive(Debug, Clone, Deserialize)]
pub struct ConfigUpdate {
    pub workspaces: Vec<PathBuf>,
    pub allowed_hosts: Vec<String>,
    pub approval: ApprovalConfig,
    #[serde(default)]
    pub sandbox: Option<SandboxConfig>,
    pub shell: ShellConfig,
    #[serde(default)]
    pub tunnel: Option<TunnelConfigUpdate>,
    #[serde(default)]
    pub update: Option<UpdateConfig>,
}

/// Response returned after applying a live configuration update.
#[derive(Debug, Clone, Serialize)]
pub struct ConfigUpdateResponse {
    pub config: AppConfig,
    pub tunnel_token_configured: bool,
    pub persisted: bool,
    pub message: String,
}

/// Shared server state passed across MCP tools and Phase 2 WebUI handlers.
#[derive(Clone)]
pub struct AppState {
    pub config: Arc<RwLock<AppConfig>>,
    pub config_path: Option<PathBuf>,
    pub storage_path: Option<PathBuf>,
    pub sandbox: Arc<RwLock<WorkspaceSandbox>>,
    pub approval: Arc<dyn ApprovalGate>,
    pub approval_queue: Option<Arc<InteractiveApprovalGate>>,
    pub audit: Arc<AuditLog>,
    pub rollback: Arc<RollbackStore>,
    pub logs: Arc<LogBuffer>,
    pub tasks: Arc<TaskManager>,
    pub tunnel: Arc<TunnelManager>,
    pub updater: Arc<UpdateManager>,
}

impl AppState {
    /// Build [`AppState`] with an interactive WebUI approval queue and live-reloadable config.
    pub fn with_interactive_gate(
        config: AppConfig,
        config_path: Option<PathBuf>,
        logs: Arc<LogBuffer>,
    ) -> anyhow::Result<Self> {
        let sandbox = WorkspaceSandbox::with_config(config.workspaces.clone(), &config.sandbox)?;
        let storage_path = if config.storage.enabled {
            config
                .storage
                .path
                .clone()
                .or_else(|| config_path.as_ref().map(|p| p.with_extension("redb")))
        } else {
            None
        };
        let store = match &storage_path {
            Some(path) => Some(Arc::new(RedbStore::open(path)?)),
            None => None,
        };
        let audit = AuditLog::with_storage(config.audit_capacity, store.clone());
        let rollback = RollbackStore::with_storage(config.storage.rollback_capacity, store);
        let tasks = TaskManager::new(config.shell.clone());
        let shared_config = Arc::new(RwLock::new(config));
        let queue = Arc::new(InteractiveApprovalGate::new(Arc::clone(&shared_config)));
        let approval: Arc<dyn ApprovalGate> = queue.clone();
        let tunnel = Arc::new(TunnelManager::new(Arc::clone(&shared_config)));
        let updater = Arc::new(UpdateManager::new(Arc::clone(&shared_config)));

        Ok(Self {
            config: shared_config,
            config_path,
            storage_path,
            sandbox: Arc::new(RwLock::new(sandbox)),
            approval,
            approval_queue: Some(queue),
            audit: Arc::new(audit),
            rollback: Arc::new(rollback),
            logs,
            tasks: Arc::new(tasks),
            tunnel,
            updater,
        })
    }

    /// Validate, hot-reload, and optionally persist editable configuration fields.
    pub async fn apply_config_update(
        &self,
        update: ConfigUpdate,
    ) -> Result<ConfigUpdateResponse, String> {
        let next_cfg = {
            let current = self.config.read().await;
            let mut candidate = current.clone();
            candidate.workspaces = update.workspaces;
            candidate.allowed_hosts = update.allowed_hosts;
            candidate.approval = update.approval;
            if let Some(sandbox_cfg) = update.sandbox {
                candidate.sandbox = sandbox_cfg;
            }
            candidate.shell = update.shell;
            if let Some(tunnel_upd) = update.tunnel {
                candidate.tunnel = merge_tunnel_config(&current.tunnel, tunnel_upd);
            }
            if let Some(upd_cfg) = update.update {
                candidate.update = upd_cfg;
            }
            candidate.validate().map_err(|e| e.to_string())?;
            candidate
        };

        let new_sandbox =
            WorkspaceSandbox::with_config(next_cfg.workspaces.clone(), &next_cfg.sandbox)
                .map_err(|e| e.to_string())?;

        *self.sandbox.write().await = new_sandbox;
        self.tasks.update_config(next_cfg.shell.clone()).await;
        *self.config.write().await = next_cfg.clone();

        let (persisted, message) = match &self.config_path {
            Some(path) => {
                next_cfg.save_to_file(path).map_err(|e| e.to_string())?;
                (
                    true,
                    format!("Configuration hot-reloaded and saved to {}", path.display()),
                )
            }
            None => (
                false,
                "Configuration hot-reloaded in memory (pass --config to persist across restarts)"
                    .to_string(),
            ),
        };

        let tunnel_token_configured = next_cfg
            .tunnel
            .token
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty());

        Ok(ConfigUpdateResponse {
            config: next_cfg.redacted_for_api(),
            tunnel_token_configured,
            persisted,
            message,
        })
    }
}

fn merge_tunnel_config(existing: &TunnelConfig, upd: TunnelConfigUpdate) -> TunnelConfig {
    let token = if upd.clear_token {
        None
    } else if let Some(raw) = upd
        .token
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
    {
        Some(raw)
    } else {
        existing.token.clone()
    };

    let bin = upd.cloudflared_bin.trim();
    TunnelConfig {
        enabled: upd.enabled,
        token,
        cloudflared_bin: if bin.is_empty() {
            "cloudflared".to_string()
        } else {
            bin.to_string()
        },
        extra_args: upd.extra_args,
    }
}
