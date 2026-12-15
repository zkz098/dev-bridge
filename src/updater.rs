use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::Serialize;
use sigilup::manifest::{FileEpochStore, MemoryEpochStore, semver};
use sigilup::replace::install_portable_update;
use sigilup::transport::ReqwestUpdater;
use sigilup::{
    AvailableUpdate, KeyPinFile, TrustStore, UpdateDecision, UpdateEvaluator, UrlPolicy,
    VerifyContext,
};
use tokio::sync::{Mutex, RwLock};
use tracing::{error, info};

use crate::config::{AppConfig, UpdateConfig};

/// Lifecycle state of the self-updater.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateStateKind {
    Idle,
    Checking,
    UpdateAvailable,
    UpToDate,
    Downloading,
    InstalledRestartRequired,
    Error,
}

/// Public snapshot returned by `/api/update` and CLI `dev-bridge update`.
#[derive(Debug, Clone, Serialize)]
pub struct UpdateStatusSnapshot {
    pub current_version: String,
    pub state: UpdateStateKind,
    pub available_version: Option<String>,
    pub asset_url: Option<String>,
    pub asset_size: Option<u64>,
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    pub manifest_url: String,
    pub pins_configured: bool,
    pub last_checked_at: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
}

struct UpdateInner {
    state: UpdateStateKind,
    available_version: Option<String>,
    asset_url: Option<String>,
    asset_size: Option<u64>,
    downloaded: Arc<AtomicU64>,
    total: Arc<AtomicU64>,
    last_checked_at: Option<DateTime<Utc>>,
    last_error: Option<String>,
    in_flight: bool,
}

/// Manages `sigilup` post-quantum verified update checks and atomic binary replacement.
pub struct UpdateManager {
    config: Arc<RwLock<AppConfig>>,
    inner: Arc<Mutex<UpdateInner>>,
}

impl UpdateManager {
    /// Create a new [`UpdateManager`] backed by live [`AppConfig`].
    pub fn new(config: Arc<RwLock<AppConfig>>) -> Self {
        Self {
            config,
            inner: Arc::new(Mutex::new(UpdateInner {
                state: UpdateStateKind::Idle,
                available_version: None,
                asset_url: None,
                asset_size: None,
                downloaded: Arc::new(AtomicU64::new(0)),
                total: Arc::new(AtomicU64::new(0)),
                last_checked_at: None,
                last_error: None,
                in_flight: false,
            })),
        }
    }

    /// Return the current update status snapshot.
    pub async fn status(&self) -> UpdateStatusSnapshot {
        let cfg = self.config.read().await.update.clone();
        let guard = self.inner.lock().await;
        snapshot_from(&cfg, &guard)
    }

    /// Check the signed manifest for an available update without installing.
    pub async fn check(&self) -> Result<UpdateStatusSnapshot, String> {
        let cfg = self.config.read().await.update.clone();
        {
            let mut guard = self.inner.lock().await;
            if guard.in_flight {
                return Ok(snapshot_from(&cfg, &guard));
            }
            guard.state = UpdateStateKind::Checking;
            guard.last_error = None;
        }

        match evaluate_manifest(&cfg).await {
            Ok(Some(update)) => {
                let mut guard = self.inner.lock().await;
                guard.state = UpdateStateKind::UpdateAvailable;
                guard.available_version = Some(update.version.to_string());
                guard.asset_url = Some(update.asset.url);
                guard.asset_size = Some(update.asset.digest.size);
                guard.last_checked_at = Some(Utc::now());
                guard.last_error = None;
                Ok(snapshot_from(&cfg, &guard))
            }
            Ok(None) => {
                let mut guard = self.inner.lock().await;
                guard.state = UpdateStateKind::UpToDate;
                guard.available_version = None;
                guard.asset_url = None;
                guard.asset_size = None;
                guard.last_checked_at = Some(Utc::now());
                guard.last_error = None;
                Ok(snapshot_from(&cfg, &guard))
            }
            Err(err) => {
                let mut guard = self.inner.lock().await;
                guard.state = UpdateStateKind::Error;
                guard.last_checked_at = Some(Utc::now());
                guard.last_error = Some(err.clone());
                Err(err)
            }
        }
    }

    /// Check, download, verify (`BLAKE3 + SHA-512`), and atomically replace the running binary.
    pub async fn apply(&self) -> Result<UpdateStatusSnapshot, String> {
        let cfg = self.config.read().await.update.clone();
        let (dl_counter, total_counter) = {
            let mut guard = self.inner.lock().await;
            if guard.in_flight {
                return Err("an update is already in progress".to_string());
            }
            guard.in_flight = true;
            guard.state = UpdateStateKind::Checking;
            guard.last_error = None;
            guard.downloaded.store(0, Ordering::Relaxed);
            guard.total.store(0, Ordering::Relaxed);
            (Arc::clone(&guard.downloaded), Arc::clone(&guard.total))
        };

        let result = run_apply_pipeline(&cfg, &self.inner, dl_counter, total_counter).await;
        let mut guard = self.inner.lock().await;
        guard.in_flight = false;
        match result {
            Ok(new_state) => {
                guard.state = new_state;
                guard.last_checked_at = Some(Utc::now());
                guard.last_error = None;
                Ok(snapshot_from(&cfg, &guard))
            }
            Err(err) => {
                guard.state = UpdateStateKind::Error;
                guard.last_checked_at = Some(Utc::now());
                guard.last_error = Some(err.clone());
                Err(err)
            }
        }
    }

    /// Spawn a background download/install task for WebUI (avoids Cloudflare 100s timeout).
    pub async fn start_apply_background(self: &Arc<Self>) -> Result<UpdateStatusSnapshot, String> {
        let cfg = self.config.read().await.update.clone();
        let _ = load_trust_store(&cfg)?;

        {
            let guard = self.inner.lock().await;
            if guard.in_flight {
                return Ok(snapshot_from(&cfg, &guard));
            }
        }

        let this = Arc::clone(self);
        tokio::spawn(async move {
            if let Err(err) = this.apply().await {
                error!(error = %err, "background self-update failed");
            }
        });

        tokio::time::sleep(Duration::from_millis(20)).await;
        Ok(self.status().await)
    }
}

async fn run_apply_pipeline(
    cfg: &UpdateConfig,
    inner: &Arc<Mutex<UpdateInner>>,
    dl_counter: Arc<AtomicU64>,
    total_counter: Arc<AtomicU64>,
) -> Result<UpdateStateKind, String> {
    let Some(update) = evaluate_manifest(cfg).await? else {
        return Ok(UpdateStateKind::UpToDate);
    };

    {
        let mut guard = inner.lock().await;
        guard.state = UpdateStateKind::Downloading;
        guard.available_version = Some(update.version.to_string());
        guard.asset_url = Some(update.asset.url.clone());
        guard.asset_size = Some(update.asset.digest.size);
        total_counter.store(update.asset.digest.size, Ordering::Relaxed);
    }

    let client = build_http_client(Duration::from_secs(120))?;
    let updater = ReqwestUpdater::new(client).with_max_artifact_bytes(cfg.max_archive_bytes);
    let staging = tempfile::tempdir().map_err(|e| format!("failed to create staging dir: {e}"))?;

    let archive = updater
        .download_and_verify(&update, staging.path(), |downloaded, total| {
            dl_counter.store(downloaded, Ordering::Relaxed);
            if let Some(t) = total {
                total_counter.store(t, Ordering::Relaxed);
            }
        })
        .await
        .map_err(|e| format!("download/verification failed: {e}"))?;

    let staging_path = staging.path().to_path_buf();
    let max_bytes = cfg.max_archive_bytes;
    tokio::task::spawn_blocking(move || {
        install_portable_update(&archive, &staging_path, "dev-bridge", max_bytes)
    })
    .await
    .map_err(|e| format!("install task panicked: {e}"))?
    .map_err(|e| format!("failed to replace binary: {e}"))?;

    info!(
        version = %update.version,
        "installed verified update; restart dev-bridge to activate"
    );
    Ok(UpdateStateKind::InstalledRestartRequired)
}

async fn evaluate_manifest(
    cfg: &UpdateConfig,
) -> Result<Option<AvailableUpdate<serde_json::Value>>, String> {
    let trust_store = load_trust_store(cfg)?;
    let current_ver = semver::Version::parse(env!("CARGO_PKG_VERSION"))
        .map_err(|e| format!("invalid package semver: {e}"))?;

    let mut evaluator = UpdateEvaluator::new(trust_store, current_ver)
        .with_expected_kind("portable")
        .with_url_policy(build_url_policy(&cfg.allowed_url_prefixes));

    let client = build_http_client(Duration::from_secs(20))?;
    let updater = ReqwestUpdater::new(client);
    let ctx = VerifyContext::now();

    let decision = match &cfg.epoch_file {
        Some(path) => {
            let mut store = FileEpochStore::new(path);
            updater
                .check_for_update::<serde_json::Value, _>(
                    &cfg.manifest_url,
                    &mut evaluator,
                    &mut store,
                    ctx,
                )
                .await
                .map_err(|e| format!("update check failed: {e}"))?
        }
        None => {
            let mut store = MemoryEpochStore::default();
            updater
                .check_for_update::<serde_json::Value, _>(
                    &cfg.manifest_url,
                    &mut evaluator,
                    &mut store,
                    ctx,
                )
                .await
                .map_err(|e| format!("update check failed: {e}"))?
        }
    };

    match decision {
        UpdateDecision::UpdateAvailable(update) => Ok(Some(*update)),
        UpdateDecision::UpToDate => Ok(None),
    }
}

fn load_trust_store(cfg: &UpdateConfig) -> Result<TrustStore, String> {
    let Some(path) = cfg.pins_file.as_deref() else {
        return Err(
            "update.pins_file is not configured; point it to sigilup-pins.json from release keys"
                .to_string(),
        );
    };
    let raw = std::fs::read_to_string(path)
        .map_err(|e| format!("failed to read sigilup pins file `{}`: {e}", path.display()))?;
    let pins = KeyPinFile::from_json_str(&raw)
        .map_err(|e| format!("invalid sigilup-pins.json `{}`: {e}", path.display()))?;
    Ok(pins.to_trust_store())
}

fn build_url_policy(prefixes: &[String]) -> UrlPolicy {
    if prefixes.is_empty() {
        UrlPolicy::with_prefixes(["https://github.com/zkz098/dev-bridge/releases/"])
    } else {
        UrlPolicy::with_prefixes(prefixes.iter().map(String::as_str))
    }
}

fn build_http_client(timeout: Duration) -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .timeout(timeout)
        .user_agent(concat!("dev-bridge/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| format!("failed to build HTTP client: {e}"))
}

fn snapshot_from(cfg: &UpdateConfig, inner: &UpdateInner) -> UpdateStatusSnapshot {
    let total_val = inner.total.load(Ordering::Relaxed);
    let total_bytes = if total_val > 0 {
        Some(total_val)
    } else {
        inner.asset_size
    };
    UpdateStatusSnapshot {
        current_version: env!("CARGO_PKG_VERSION").to_string(),
        state: inner.state,
        available_version: inner.available_version.clone(),
        asset_url: inner.asset_url.clone(),
        asset_size: inner.asset_size,
        downloaded_bytes: inner.downloaded.load(Ordering::Relaxed),
        total_bytes,
        manifest_url: cfg.manifest_url.clone(),
        pins_configured: cfg.pins_file.is_some(),
        last_checked_at: inner.last_checked_at,
        last_error: inner.last_error.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[tokio::test]
    async fn check_without_pins_file_returns_clear_error() {
        let cfg = AppConfig {
            workspaces: vec![PathBuf::from(".")],
            ..Default::default()
        };
        let mgr = UpdateManager::new(Arc::new(RwLock::new(cfg)));
        let err = mgr.check().await.expect_err("missing pins_file");
        assert!(err.contains("pins_file"));
    }

    #[tokio::test]
    async fn check_with_missing_pins_file_returns_error() {
        let mut cfg = AppConfig {
            workspaces: vec![PathBuf::from(".")],
            ..Default::default()
        };
        cfg.update.pins_file = Some(PathBuf::from("/nonexistent/sigilup-pins.json"));
        let mgr = UpdateManager::new(Arc::new(RwLock::new(cfg)));
        let err = mgr.check().await.expect_err("unreadable pins_file");
        assert!(err.contains("sigilup pins file"));
    }
}
