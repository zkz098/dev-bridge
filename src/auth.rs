use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use jsonwebtoken::{Algorithm, DecodingKey, Validation, decode, decode_header};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::{Mutex, RwLock};
use tracing::{debug, warn};

use crate::config::{AppConfig, AuthConfig};

/// Header injected by Cloudflare Access on authenticated requests.
pub const CF_ACCESS_JWT_HEADER: &str = "Cf-Access-Jwt-Assertion";

/// Identity attached to each request after authentication.
#[derive(Debug, Clone)]
pub struct AuthenticatedUser {
    pub email: String,
}

/// Errors produced during Cloudflare Access JWT verification.
#[derive(Debug, Error)]
pub enum AuthError {
    #[error("missing `{CF_ACCESS_JWT_HEADER}` header")]
    MissingHeader,
    #[error("invalid JWT header: {0}")]
    InvalidHeader(#[source] jsonwebtoken::errors::Error),
    #[error("JWT header missing `kid`")]
    MissingKid,
    #[error("signing key `{0}` not found in Cloudflare JWKS")]
    UnknownKey(String),
    #[error("JWT validation failed: {0}")]
    InvalidToken(#[source] jsonwebtoken::errors::Error),
    #[error("failed to fetch Cloudflare JWKS: {0}")]
    JwksFetch(String),
}

#[derive(Debug, Clone, Deserialize)]
pub struct JwksDocument {
    pub keys: Vec<JwkEntry>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct JwkEntry {
    pub kid: Option<String>,
    pub kty: String,
    pub n: Option<String>,
    pub e: Option<String>,
}

#[derive(Debug, Deserialize, Serialize)]
struct CfClaims {
    #[serde(default)]
    email: Option<String>,
    #[serde(default)]
    sub: Option<String>,
    #[serde(default)]
    iss: Option<String>,
    #[serde(default)]
    aud: serde_json::Value,
    exp: usize,
}

/// Minimum cooldown between failed background JWKS refresh attempts.
const BG_REFRESH_COOLDOWN: Duration = Duration::from_secs(10);

#[derive(Clone)]
struct CachedJwks {
    keys: HashMap<String, DecodingKey>,
    fetched_at: Option<Instant>,
    last_bg_attempt: Option<Instant>,
}

enum CacheLookup {
    Fresh(DecodingKey),
    Stale {
        key: DecodingKey,
        should_refresh: bool,
    },
    Miss,
}

/// Verifies `Cf-Access-Jwt-Assertion` tokens against Cloudflare Access JWKS.
#[derive(Clone)]
pub struct CfAccessVerifier {
    enabled: bool,
    issuer: String,
    aud: String,
    jwks_url: String,
    ttl: Duration,
    client: reqwest::Client,
    cache: Arc<RwLock<CachedJwks>>,
    refresh_lock: Arc<Mutex<()>>,
}

impl CfAccessVerifier {
    /// Construct a verifier from `AuthConfig` using `cf_aud`.
    pub fn from_config(cfg: &AuthConfig) -> Result<Self, anyhow::Error> {
        Self::build(cfg, cfg.cf_aud.as_deref())
    }

    /// Construct a verifier for `/ui` and `/api`, using `ui_cf_aud` with fallback to `cf_aud`.
    pub fn from_config_for_ui(cfg: &AuthConfig) -> Result<Self, anyhow::Error> {
        let aud = cfg
            .ui_cf_aud
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .or(cfg.cf_aud.as_deref());
        Self::build(cfg, aud)
    }

    fn build(cfg: &AuthConfig, aud_override: Option<&str>) -> Result<Self, anyhow::Error> {
        let team_domain = cfg
            .cf_team_domain
            .as_deref()
            .unwrap_or_default()
            .trim()
            .trim_start_matches("https://")
            .trim_end_matches('/')
            .to_string();
        let aud = aud_override.unwrap_or_default().trim().to_string();
        let issuer = format!("https://{team_domain}");
        let jwks_url = format!("{issuer}/cdn-cgi/access/certs");
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .build()?;

        Ok(Self {
            enabled: cfg.enabled,
            issuer,
            aud,
            jwks_url,
            ttl: Duration::from_secs(cfg.jwks_ttl_secs.max(30)),
            client,
            cache: Arc::new(RwLock::new(CachedJwks {
                keys: HashMap::new(),
                fetched_at: None,
                last_bg_attempt: None,
            })),
            refresh_lock: Arc::new(Mutex::new(())),
        })
    }

    /// Returns true if JWT verification is enforced.
    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// Soft refresh threshold (80% of TTL) after which background pre-refresh is triggered.
    fn refresh_after(&self) -> Duration {
        let secs = (self.ttl.as_secs().saturating_mul(4)) / 5;
        Duration::from_secs(secs.max(1))
    }

    /// Hard upper bound for serving stale cached keys while refreshing in the background.
    fn stale_limit(&self) -> Duration {
        self.ttl.saturating_mul(4)
    }

    /// Verify a raw token string, using stale-while-revalidate background JWKS refresh
    /// and falling back to singleflight synchronous refresh on cold cache or unknown `kid`.
    pub async fn verify(&self, token: &str) -> Result<AuthenticatedUser, AuthError> {
        if !self.enabled {
            return Ok(AuthenticatedUser {
                email: "local-dev".to_string(),
            });
        }

        let header = decode_header(token).map_err(AuthError::InvalidHeader)?;
        let kid = header.kid.ok_or(AuthError::MissingKid)?;

        match self.lookup_cached_key(&kid).await {
            CacheLookup::Fresh(key) => {
                return verify_token_with_key(token, &key, &self.issuer, &self.aud);
            }
            CacheLookup::Stale {
                key,
                should_refresh,
            } => {
                if should_refresh {
                    self.trigger_background_refresh();
                }
                return verify_token_with_key(token, &key, &self.issuer, &self.aud);
            }
            CacheLookup::Miss => {}
        }

        // Singleflight JWKS refresh: serialize concurrent cache misses and re-check cache first.
        {
            let _refresh_guard = self.refresh_lock.lock().await;
            if let CacheLookup::Fresh(key) = self.lookup_cached_key(&kid).await {
                return verify_token_with_key(token, &key, &self.issuer, &self.aud);
            }
            self.refresh_jwks().await?;
        }
        let key = {
            let guard = self.cache.read().await;
            guard
                .keys
                .get(&kid)
                .cloned()
                .ok_or_else(|| AuthError::UnknownKey(kid.clone()))?
        };
        verify_token_with_key(token, &key, &self.issuer, &self.aud)
    }

    async fn lookup_cached_key(&self, kid: &str) -> CacheLookup {
        let guard = self.cache.read().await;
        let Some(fetched_at) = guard.fetched_at else {
            return CacheLookup::Miss;
        };
        let elapsed = fetched_at.elapsed();
        if elapsed >= self.stale_limit() {
            return CacheLookup::Miss;
        }
        let Some(key) = guard.keys.get(kid).cloned() else {
            return CacheLookup::Miss;
        };
        if elapsed < self.refresh_after() {
            CacheLookup::Fresh(key)
        } else {
            let should_refresh = guard
                .last_bg_attempt
                .is_none_or(|t| t.elapsed() >= BG_REFRESH_COOLDOWN);
            CacheLookup::Stale {
                key,
                should_refresh,
            }
        }
    }

    async fn is_cache_fresh(&self) -> bool {
        let guard = self.cache.read().await;
        guard
            .fetched_at
            .is_some_and(|t| t.elapsed() < self.refresh_after())
    }

    /// Spawn at most one background JWKS refresh task without blocking the current request.
    fn trigger_background_refresh(&self) {
        let Ok(guard) = Arc::clone(&self.refresh_lock).try_lock_owned() else {
            return;
        };
        let verifier = self.clone();
        tokio::spawn(async move {
            let _guard = guard;
            if verifier.is_cache_fresh().await {
                return;
            }
            {
                let mut cache = verifier.cache.write().await;
                cache.last_bg_attempt = Some(Instant::now());
            }
            match verifier.refresh_jwks().await {
                Ok(()) => debug!("background Cloudflare JWKS refresh succeeded"),
                Err(err) => warn!(error = %err, "background Cloudflare JWKS refresh failed"),
            }
        });
    }

    async fn refresh_jwks(&self) -> Result<(), AuthError> {
        let resp = self
            .client
            .get(&self.jwks_url)
            .send()
            .await
            .map_err(|err| AuthError::JwksFetch(err.to_string()))?;
        if !resp.status().is_success() {
            return Err(AuthError::JwksFetch(format!(
                "JWKS endpoint returned HTTP {}",
                resp.status()
            )));
        }
        let doc: JwksDocument = resp
            .json()
            .await
            .map_err(|err| AuthError::JwksFetch(err.to_string()))?;
        let keys = build_decoding_keys(&doc);
        let mut guard = self.cache.write().await;
        guard.keys = keys;
        guard.fetched_at = Some(Instant::now());
        guard.last_bg_attempt = None;
        Ok(())
    }
}

/// Build an RSA `DecodingKey` map from a parsed JWKS document.
pub fn build_decoding_keys(doc: &JwksDocument) -> HashMap<String, DecodingKey> {
    let mut keys = HashMap::new();
    for entry in &doc.keys {
        if entry.kty != "RSA" {
            continue;
        }
        let (Some(kid), Some(n), Some(e)) = (&entry.kid, &entry.n, &entry.e) else {
            continue;
        };
        if let Ok(key) = DecodingKey::from_rsa_components(n, e) {
            keys.insert(kid.clone(), key);
        }
    }
    keys
}

/// Pure verification helper used by [`CfAccessVerifier`] and unit tests.
pub fn verify_token_with_key(
    token: &str,
    key: &DecodingKey,
    expected_issuer: &str,
    expected_aud: &str,
) -> Result<AuthenticatedUser, AuthError> {
    let mut validation = Validation::new(Algorithm::RS256);
    validation.set_audience(&[expected_aud]);
    validation.set_issuer(&[expected_issuer]);
    validation.validate_exp = true;

    let data = decode::<CfClaims>(token, key, &validation).map_err(AuthError::InvalidToken)?;
    let email = data
        .claims
        .email
        .or(data.claims.sub)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "cf-access-user".to_string());

    Ok(AuthenticatedUser { email })
}

/// Axum middleware enforcing Cloudflare Access JWT verification when enabled.
pub async fn cf_access_middleware(
    State(verifier): State<Arc<CfAccessVerifier>>,
    mut req: Request,
    next: Next,
) -> Response {
    if !verifier.is_enabled() {
        req.extensions_mut().insert(AuthenticatedUser {
            email: "local-dev".to_string(),
        });
        return next.run(req).await;
    }

    let Some(token) = req
        .headers()
        .get(CF_ACCESS_JWT_HEADER)
        .and_then(|v| v.to_str().ok())
    else {
        return (
            StatusCode::UNAUTHORIZED,
            "missing Cf-Access-Jwt-Assertion header",
        )
            .into_response();
    };

    match verifier.verify(token).await {
        Ok(user) => {
            req.extensions_mut().insert(user);
            next.run(req).await
        }
        Err(err) => {
            warn!(error = %err, "rejected unauthenticated MCP request");
            (StatusCode::UNAUTHORIZED, format!("unauthorized: {err}")).into_response()
        }
    }
}

/// Dynamic DNS-rebinding protection checking incoming `Host` against live `allowed_hosts`.
pub async fn host_check_middleware(
    State(config): State<Arc<RwLock<AppConfig>>>,
    req: Request,
    next: Next,
) -> Response {
    let check_result = {
        let cfg = config.read().await;
        if cfg.allowed_hosts.is_empty() {
            Ok(())
        } else {
            match req
                .headers()
                .get(axum::http::header::HOST)
                .and_then(|v| v.to_str().ok())
            {
                None => Err((StatusCode::FORBIDDEN, "missing Host header")),
                Some(raw_host) if host_matches_allowlist(raw_host, &cfg.allowed_hosts) => Ok(()),
                Some(raw_host) => {
                    warn!(host = %raw_host, "rejected request with disallowed Host header");
                    Err((StatusCode::FORBIDDEN, "Host header not in allowed_hosts"))
                }
            }
        }
    };

    match check_result {
        Ok(()) => next.run(req).await,
        Err(resp) => resp.into_response(),
    }
}

fn host_matches_allowlist(raw_host: &str, allowed: &[String]) -> bool {
    let host_only = strip_host_port(raw_host);
    allowed.iter().any(|entry| {
        let e = entry.trim();
        e.eq_ignore_ascii_case(raw_host) || e.eq_ignore_ascii_case(host_only)
    })
}

fn strip_host_port(raw_host: &str) -> &str {
    if let Some(rest) = raw_host.strip_prefix('[')
        && let Some((bracketed, _)) = rest.split_once(']')
    {
        return bracketed;
    }
    raw_host.rsplit_once(':').map_or(raw_host, |(host, _)| host)
}

#[cfg(test)]
mod tests {
    use super::*;
    use jsonwebtoken::{EncodingKey, Header, encode};
    use rsa::RsaPrivateKey;
    use rsa::pkcs8::{EncodePrivateKey, EncodePublicKey, LineEnding};

    fn test_rsa_pair() -> (EncodingKey, DecodingKey) {
        let mut rng = rsa::rand_core::OsRng;
        let private = RsaPrivateKey::new(&mut rng, 2048).expect("rsa keygen");
        let priv_pem = private
            .to_pkcs8_pem(LineEnding::LF)
            .expect("priv pem")
            .to_string();
        let pub_pem = private
            .to_public_key()
            .to_public_key_pem(LineEnding::LF)
            .expect("pub pem");
        let enc = EncodingKey::from_rsa_pem(priv_pem.as_bytes()).expect("enc key");
        let dec = DecodingKey::from_rsa_pem(pub_pem.as_bytes()).expect("dec key");
        (enc, dec)
    }

    fn sign_claims(enc: &EncodingKey, claims: &CfClaims) -> String {
        let mut header = Header::new(Algorithm::RS256);
        header.kid = Some("kid-1".to_string());
        encode(&header, claims, enc).expect("sign jwt")
    }

    #[test]
    fn valid_jwt_extracts_email() {
        let (enc, dec) = test_rsa_pair();
        let exp = (chrono::Utc::now().timestamp() + 300) as usize;
        let claims = CfClaims {
            email: Some("dev@example.com".into()),
            sub: Some("sub-1".into()),
            iss: Some("https://team.cloudflareaccess.com".into()),
            aud: serde_json::json!(["aud-123"]),
            exp,
        };
        let token = sign_claims(&enc, &claims);
        let user =
            verify_token_with_key(&token, &dec, "https://team.cloudflareaccess.com", "aud-123")
                .expect("valid jwt");
        assert_eq!(user.email, "dev@example.com");
    }

    #[test]
    fn rejects_wrong_audience_and_expired_jwt() {
        let (enc, dec) = test_rsa_pair();
        let future = (chrono::Utc::now().timestamp() + 300) as usize;
        let wrong_aud = CfClaims {
            email: Some("dev@example.com".into()),
            sub: None,
            iss: Some("https://team.cloudflareaccess.com".into()),
            aud: serde_json::json!(["other-aud"]),
            exp: future,
        };
        let token = sign_claims(&enc, &wrong_aud);
        assert!(matches!(
            verify_token_with_key(&token, &dec, "https://team.cloudflareaccess.com", "aud-123"),
            Err(AuthError::InvalidToken(_))
        ));

        let expired = CfClaims {
            email: Some("dev@example.com".into()),
            sub: None,
            iss: Some("https://team.cloudflareaccess.com".into()),
            aud: serde_json::json!(["aud-123"]),
            exp: 1_000_000,
        };
        let expired_token = sign_claims(&enc, &expired);
        assert!(matches!(
            verify_token_with_key(
                &expired_token,
                &dec,
                "https://team.cloudflareaccess.com",
                "aud-123"
            ),
            Err(AuthError::InvalidToken(_))
        ));
    }

    #[tokio::test]
    async fn jwks_cache_lookup_handles_fresh_stale_cooldown_and_expiry() {
        let (_enc, dec) = test_rsa_pair();
        let cfg = AuthConfig {
            enabled: true,
            cf_team_domain: Some("team.cloudflareaccess.com".into()),
            cf_aud: Some("aud-123".into()),
            ui_cf_aud: None,
            jwks_ttl_secs: 100,
        };
        let verifier = CfAccessVerifier::from_config(&cfg).expect("build verifier");

        // Fresh hit (< 80s).
        {
            let mut guard = verifier.cache.write().await;
            guard.keys.insert("kid-1".into(), dec.clone());
            guard.fetched_at = Some(Instant::now() - Duration::from_secs(10));
            guard.last_bg_attempt = None;
        }
        assert!(matches!(
            verifier.lookup_cached_key("kid-1").await,
            CacheLookup::Fresh(_)
        ));
        assert!(matches!(
            verifier.lookup_cached_key("unknown-kid").await,
            CacheLookup::Miss
        ));

        // Stale hit (>= 80s and < 400s) triggers refresh when no cooldown is active.
        {
            let mut guard = verifier.cache.write().await;
            guard.fetched_at = Some(Instant::now() - Duration::from_secs(85));
            guard.last_bg_attempt = None;
        }
        assert!(matches!(
            verifier.lookup_cached_key("kid-1").await,
            CacheLookup::Stale {
                should_refresh: true,
                ..
            }
        ));

        // Recent background refresh attempt suppresses immediate re-trigger during cooldown.
        {
            let mut guard = verifier.cache.write().await;
            guard.last_bg_attempt = Some(Instant::now());
        }
        assert!(matches!(
            verifier.lookup_cached_key("kid-1").await,
            CacheLookup::Stale {
                should_refresh: false,
                ..
            }
        ));

        // Past stale_limit (>= 400s) forces synchronous miss.
        {
            let mut guard = verifier.cache.write().await;
            guard.fetched_at = Some(Instant::now() - Duration::from_secs(405));
            guard.last_bg_attempt = None;
        }
        assert!(matches!(
            verifier.lookup_cached_key("kid-1").await,
            CacheLookup::Miss
        ));
    }
}
