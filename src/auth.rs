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
use tracing::warn;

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

#[derive(Clone)]
struct CachedJwks {
    keys: HashMap<String, DecodingKey>,
    fetched_at: Option<Instant>,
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
            })),
            refresh_lock: Arc::new(Mutex::new(())),
        })
    }

    /// Returns true if JWT verification is enforced.
    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// Verify a raw token string, refreshing JWKS cache on expiry or unknown `kid`.
    pub async fn verify(&self, token: &str) -> Result<AuthenticatedUser, AuthError> {
        if !self.enabled {
            return Ok(AuthenticatedUser {
                email: "local-dev".to_string(),
            });
        }

        let header = decode_header(token).map_err(AuthError::InvalidHeader)?;
        let kid = header.kid.ok_or(AuthError::MissingKid)?;

        if let Some(key) = self.cached_key(&kid).await {
            return verify_token_with_key(token, &key, &self.issuer, &self.aud);
        }

        // Singleflight JWKS refresh: serialize concurrent cache misses and re-check cache first.
        {
            let _refresh_guard = self.refresh_lock.lock().await;
            if let Some(key) = self.cached_key(&kid).await {
                return verify_token_with_key(token, &key, &self.issuer, &self.aud);
            }
            self.refresh_jwks().await?;
        }
        let key = self
            .cached_key(&kid)
            .await
            .ok_or_else(|| AuthError::UnknownKey(kid.clone()))?;
        verify_token_with_key(token, &key, &self.issuer, &self.aud)
    }

    async fn cached_key(&self, kid: &str) -> Option<DecodingKey> {
        let guard = self.cache.read().await;
        let fetched_at = guard.fetched_at?;
        if fetched_at.elapsed() > self.ttl {
            return None;
        }
        guard.keys.get(kid).cloned()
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
}
