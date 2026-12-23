//! Live HTTPS OIDC Discovery (`/.well-known/openid-configuration`) & Background JWKS Auto-Refresh
//! for Enterprise SSO (Okta, Microsoft Entra ID, Auth0, Keycloak, Google Workspace).
//!
//! Security invariants:
//! - DNS-rebind-safe SSRF validation on every discovery and JWKS fetch (`resolve_and_pin_webhook_target`).
//! - Native pure-Rust `rustls` TLS 1.2/1.3 with SNI verification (no redirect following).
//! - RFC 8414 / OIDC Core §4.3 issuer mix-up defense (`discovery.issuer == expected_issuer`).
//! - Bounded 5s fetch timeout and 512 KiB response body cap (fail closed on overflow).
//! - `If-None-Match` ETag conditional GET + bounded `Cache-Control: max-age` support.
//! - Fail-closed startup (`bootstrap`) and fail-safe background refresh (transient IdP errors
//!   preserve previously cached valid JWKS keys in `AuthConfig`).

use std::sync::Arc;
use std::time::Duration;

use http_body_util::{BodyExt, Empty};
use hyper::body::Bytes;
use hyper::{Method, Request};
use hyper_util::rt::TokioIo;
use rustls_pki_types::ServerName;
use serde::{Deserialize, Serialize};
use tokio::net::TcpStream;
use tokio::sync::watch;
use tokio_rustls::TlsConnector;

use crate::WorkshareError;
use crate::auth::AuthConfig;
use crate::phase5::validate_webhook_url;
use crate::webhook_worker::{WebhookTlsConfig, resolve_and_pin_webhook_target};

pub const DEFAULT_OIDC_REFRESH_SECS: u64 = 300;
pub const MIN_OIDC_REFRESH_SECS: u64 = 30;
pub const MAX_OIDC_REFRESH_SECS: u64 = 86_400;
pub const OIDC_FETCH_TIMEOUT_SECS: u64 = 5;
pub const MAX_OIDC_RESPONSE_BYTES: usize = 512 * 1024;
const MAX_ETAG_BYTES: usize = 256;

/// Minimal OIDC Discovery document (`/.well-known/openid-configuration`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OidcDiscoveryDocument {
    pub issuer: String,
    pub jwks_uri: String,
}

/// Configuration for live remote OIDC discovery and/or JWKS auto-refresh.
#[derive(Clone)]
pub struct RemoteOidcSource {
    pub issuer: String,
    pub audience: String,
    pub user_claim: Option<String>,
    /// Explicit OIDC discovery endpoint (e.g. `https://idp.example/.well-known/openid-configuration`).
    /// Mutually exclusive with `jwks_url`.
    pub discovery_url: Option<String>,
    /// Direct JWKS endpoint (e.g. `https://idp.example/oauth2/v1/keys`).
    /// Mutually exclusive with `discovery_url`.
    pub jwks_url: Option<String>,
    /// Background refresh interval in seconds (`MIN_OIDC_REFRESH_SECS..=MAX_OIDC_REFRESH_SECS`).
    pub refresh_interval_s: u64,
    /// Must remain `false` in production; only `true` for local loopback tests.
    pub allow_loopback_http: bool,
    /// Optional custom `rustls` TLS config (defaults to `WebhookTlsConfig::default_webpki()`).
    pub tls_config: Option<WebhookTlsConfig>,
}

/// Outcome of a single JWKS refresh attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JwksRefreshOutcome {
    Updated { jwks_url: String, key_count: usize, etag: Option<String>, cache_max_age_s: Option<u64> },
    NotModified { jwks_url: String, etag: Option<String>, cache_max_age_s: Option<u64> },
}

enum HttpJsonResponse {
    Ok { body: Vec<u8>, etag: Option<String>, cache_max_age_s: Option<u64> },
    NotModified { etag: Option<String>, cache_max_age_s: Option<u64> },
}

/// Builds the standard RFC 8414 / OIDC Core discovery URL for an issuer.
pub fn default_discovery_url_for_issuer(issuer: &str) -> String {
    format!("{}/.well-known/openid-configuration", issuer.trim().trim_end_matches('/'))
}

/// Parses `Cache-Control: max-age=<seconds>` and clamps it into
/// `[MIN_OIDC_REFRESH_SECS, MAX_OIDC_REFRESH_SECS]`.
pub fn parse_cache_control_max_age(header_val: &str) -> Option<u64> {
    for part in header_val.split(',') {
        let trimmed = part.trim();
        let Some((k, v)) = trimmed.split_once('=') else {
            continue;
        };
        if k.trim().eq_ignore_ascii_case("max-age") {
            let unquoted = v.trim().trim_matches('"');
            if let Ok(secs) = unquoted.parse::<u64>() {
                return Some(secs.clamp(MIN_OIDC_REFRESH_SECS, MAX_OIDC_REFRESH_SECS));
            }
        }
    }
    None
}

fn sanitize_etag(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_ETAG_BYTES || trimmed.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return None;
    }
    Some(trimmed.to_string())
}

async fn fetch_oidc_json_with_tls(
    url: &str,
    if_none_match: Option<&str>,
    allow_loopback_http: bool,
    tls_config: Option<WebhookTlsConfig>,
) -> Result<HttpJsonResponse, WorkshareError> {
    let url_owned = url.to_string();
    let etag_req = if_none_match.and_then(sanitize_etag);

    let fut = async move {
        let target = resolve_and_pin_webhook_target(&url_owned, allow_loopback_http).await?;
        if !target.is_https && !allow_loopback_http {
            return Err(WorkshareError::InvalidInput("OIDC endpoints must use https://".to_string()));
        }
        let mut req_builder = Request::builder()
            .method(Method::GET)
            .uri(&target.path_and_query)
            .header("host", &target.host_header)
            .header("accept", "application/json")
            .header("user-agent", "RevCraft-Cloud-Workshare/0.1");
        if let Some(ref etag) = etag_req {
            req_builder = req_builder.header("if-none-match", etag.as_str());
        }
        let req =
            req_builder.body(Empty::<Bytes>::new()).map_err(|e| WorkshareError::InvalidInput(format!("OIDC request build failed: {e}")))?;

        let stream =
            TcpStream::connect(target.addr).await.map_err(|e| WorkshareError::Persistence(format!("OIDC TCP connect failed: {e}")))?;
        let resp = if target.is_https {
            let tls_cfg = match tls_config {
                Some(c) => c,
                None => WebhookTlsConfig::default_webpki()?,
            };
            let server_name = ServerName::try_from(target.sni_host.clone())
                .map_err(|e| WorkshareError::InvalidInput(format!("invalid OIDC TLS SNI host: {e}")))?;
            let connector = TlsConnector::from(tls_cfg.client_config());
            let tls_stream = connector
                .connect(server_name, stream)
                .await
                .map_err(|e| WorkshareError::Persistence(format!("OIDC TLS handshake failed: {e}")))?;
            let io = TokioIo::new(tls_stream);
            let (mut sender, conn) = hyper::client::conn::http1::handshake(io)
                .await
                .map_err(|e| WorkshareError::Persistence(format!("OIDC HTTP/1.1 handshake failed: {e}")))?;
            tokio::spawn(async move {
                let _ = conn.await;
            });
            sender.send_request(req).await.map_err(|e| WorkshareError::Persistence(format!("OIDC HTTPS request failed: {e}")))?
        } else {
            let io = TokioIo::new(stream);
            let (mut sender, conn) = hyper::client::conn::http1::handshake(io)
                .await
                .map_err(|e| WorkshareError::Persistence(format!("OIDC HTTP/1.1 handshake failed: {e}")))?;
            tokio::spawn(async move {
                let _ = conn.await;
            });
            sender.send_request(req).await.map_err(|e| WorkshareError::Persistence(format!("OIDC HTTP request failed: {e}")))?
        };

        let status = resp.status().as_u16();
        let etag = resp.headers().get("etag").and_then(|v| v.to_str().ok()).and_then(sanitize_etag);
        let cache_max_age_s = resp.headers().get("cache-control").and_then(|v| v.to_str().ok()).and_then(parse_cache_control_max_age);

        if status == 304 {
            return Ok(HttpJsonResponse::NotModified { etag, cache_max_age_s });
        }
        if (300..400).contains(&status) {
            return Err(WorkshareError::InvalidInput(format!("OIDC endpoint returned HTTP {status} redirect (redirects disabled)")));
        }
        if status != 200 {
            return Err(WorkshareError::Persistence(format!("OIDC endpoint returned HTTP {status}")));
        }

        let mut body = resp.into_body();
        let mut out = Vec::new();
        while let Some(frame) = body.frame().await {
            let frame = frame.map_err(|e| WorkshareError::Persistence(format!("OIDC response stream error: {e}")))?;
            if let Some(data) = frame.data_ref() {
                if out.len().saturating_add(data.len()) > MAX_OIDC_RESPONSE_BYTES {
                    return Err(WorkshareError::InvalidInput(format!("OIDC response exceeded {MAX_OIDC_RESPONSE_BYTES} byte limit")));
                }
                out.extend_from_slice(data);
            }
        }
        Ok(HttpJsonResponse::Ok { body: out, etag, cache_max_age_s })
    };

    tokio::time::timeout(Duration::from_secs(OIDC_FETCH_TIMEOUT_SECS), fut)
        .await
        .map_err(|_| WorkshareError::Persistence(format!("OIDC fetch timed out after {OIDC_FETCH_TIMEOUT_SECS}s")))?
}

/// Fetches and validates `/.well-known/openid-configuration` over DNS-pinned HTTPS,
/// enforcing RFC 8414 / OIDC Core §4.3 exact `issuer` equality and SSRF validation on `jwks_uri`.
pub async fn discover_oidc_document(
    discovery_url: &str,
    expected_issuer: &str,
    allow_loopback_http: bool,
    tls_config: Option<WebhookTlsConfig>,
) -> Result<OidcDiscoveryDocument, WorkshareError> {
    let expected = expected_issuer.trim();
    if expected.is_empty() {
        return Err(WorkshareError::InvalidInput("expected OIDC issuer must be non-empty".to_string()));
    }
    let resp = fetch_oidc_json_with_tls(discovery_url, None, allow_loopback_http, tls_config).await?;
    let body = match resp {
        HttpJsonResponse::Ok { body, .. } => body,
        HttpJsonResponse::NotModified { .. } => {
            return Err(WorkshareError::Persistence("unexpected 304 on OIDC discovery fetch".to_string()));
        }
    };
    let doc: OidcDiscoveryDocument =
        serde_json::from_slice(&body).map_err(|e| WorkshareError::InvalidInput(format!("invalid OIDC discovery JSON: {e}")))?;
    if doc.issuer != expected {
        return Err(WorkshareError::InvalidInput(format!("OIDC discovery issuer mismatch: expected `{expected}`, got `{}`", doc.issuer)));
    }
    let clean_jwks_uri = validate_webhook_url(&doc.jwks_uri, allow_loopback_http)?;
    Ok(OidcDiscoveryDocument { issuer: doc.issuer, jwks_uri: clean_jwks_uri })
}

/// Live OIDC JWKS refresher bound to a shared `Arc<AuthConfig>`.
pub struct OidcJwksRefresher {
    source: RemoteOidcSource,
    auth: Arc<AuthConfig>,
    last_jwks_url: Option<String>,
    last_etag: Option<String>,
}

impl OidcJwksRefresher {
    pub fn new(source: RemoteOidcSource, auth: Arc<AuthConfig>) -> Result<Self, WorkshareError> {
        let issuer = source.issuer.trim().to_string();
        let audience = source.audience.trim().to_string();
        if issuer.is_empty() || issuer == "revcraft-cloud-workshare" {
            return Err(WorkshareError::InvalidInput("OIDC issuer must be non-empty and distinct from internal issuer".to_string()));
        }
        if audience.is_empty() {
            return Err(WorkshareError::InvalidInput("OIDC audience must be non-empty".to_string()));
        }
        if let Some(ref claim) = source.user_claim
            && !matches!(claim.trim(), "sub" | "email" | "preferred_username")
        {
            return Err(WorkshareError::InvalidInput(format!(
                "unsupported OIDC user_claim `{}` (expected sub, email, or preferred_username)",
                claim.trim()
            )));
        }
        if source.refresh_interval_s < MIN_OIDC_REFRESH_SECS || source.refresh_interval_s > MAX_OIDC_REFRESH_SECS {
            return Err(WorkshareError::InvalidInput(format!(
                "OIDC refresh_interval_s must be within {MIN_OIDC_REFRESH_SECS}..={MAX_OIDC_REFRESH_SECS}"
            )));
        }
        let clean_discovery = match source.discovery_url.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(u) => Some(validate_webhook_url(u, source.allow_loopback_http)?),
            None => None,
        };
        let clean_jwks = match source.jwks_url.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(u) => Some(validate_webhook_url(u, source.allow_loopback_http)?),
            None => None,
        };
        match (&clean_discovery, &clean_jwks) {
            (Some(_), Some(_)) => {
                return Err(WorkshareError::InvalidInput("specify either discovery_url or jwks_url, not both".to_string()));
            }
            (None, None) => {
                return Err(WorkshareError::InvalidInput("either discovery_url or jwks_url must be set".to_string()));
            }
            _ => {}
        }
        Ok(Self {
            source: RemoteOidcSource {
                issuer,
                audience,
                user_claim: source.user_claim.map(|s| s.trim().to_string()),
                discovery_url: clean_discovery,
                jwks_url: clean_jwks,
                refresh_interval_s: source.refresh_interval_s,
                allow_loopback_http: source.allow_loopback_http,
                tls_config: source.tls_config,
            },
            auth,
            last_jwks_url: None,
            last_etag: None,
        })
    }

    /// Performs the initial fail-closed discovery + JWKS load and installs keys in `AuthConfig`.
    pub async fn bootstrap(&mut self) -> Result<JwksRefreshOutcome, WorkshareError> {
        self.last_jwks_url = None;
        self.last_etag = None;
        self.refresh_once().await
    }

    /// Executes one live JWKS refresh cycle. On any network, TLS, SSRF, HTTP, or JWKS parse error,
    /// returns `Err` without modifying previously cached valid keys in `AuthConfig`.
    pub async fn refresh_once(&mut self) -> Result<JwksRefreshOutcome, WorkshareError> {
        let jwks_url = if let Some(ref discovery_url) = self.source.discovery_url {
            let doc =
                discover_oidc_document(discovery_url, &self.source.issuer, self.source.allow_loopback_http, self.source.tls_config.clone())
                    .await?;
            doc.jwks_uri
        } else {
            self.source.jwks_url.clone().ok_or_else(|| WorkshareError::InvalidInput("missing OIDC jwks_url".to_string()))?
        };

        // Only send If-None-Match when targeting the same JWKS URL we cached the ETag for.
        let send_etag = if self.last_jwks_url.as_deref() == Some(jwks_url.as_str()) { self.last_etag.as_deref() } else { None };

        let resp = fetch_oidc_json_with_tls(&jwks_url, send_etag, self.source.allow_loopback_http, self.source.tls_config.clone()).await?;

        match resp {
            HttpJsonResponse::NotModified { etag, cache_max_age_s } => {
                if self.last_jwks_url.as_deref() != Some(jwks_url.as_str()) {
                    return Err(WorkshareError::Persistence("unexpected 304 Not Modified before initial JWKS load".to_string()));
                }
                if let Some(new_etag) = etag {
                    self.last_etag = Some(new_etag);
                }
                Ok(JwksRefreshOutcome::NotModified { jwks_url, etag: self.last_etag.clone(), cache_max_age_s })
            }
            HttpJsonResponse::Ok { body, etag, cache_max_age_s } => {
                let jwks_str = std::str::from_utf8(&body)
                    .map_err(|_| WorkshareError::InvalidInput("OIDC JWKS response is not valid UTF-8".to_string()))?;
                let key_count = self.auth.rotate_oidc_provider_jwks_json(
                    &self.source.issuer,
                    &self.source.audience,
                    self.source.user_claim.as_deref(),
                    jwks_str,
                )?;
                self.last_jwks_url = Some(jwks_url.clone());
                self.last_etag = etag.clone();
                Ok(JwksRefreshOutcome::Updated { jwks_url, key_count, etag, cache_max_age_s })
            }
        }
    }

    /// Computes the next sleep delay from an outcome's `Cache-Control: max-age` (when present)
    /// or the configured `refresh_interval_s`.
    pub fn next_refresh_delay(&self, outcome: Option<&JwksRefreshOutcome>) -> Duration {
        let secs = match outcome {
            Some(JwksRefreshOutcome::Updated { cache_max_age_s: Some(max_age), .. })
            | Some(JwksRefreshOutcome::NotModified { cache_max_age_s: Some(max_age), .. }) => *max_age,
            _ => self.source.refresh_interval_s,
        };
        Duration::from_secs(secs.clamp(MIN_OIDC_REFRESH_SECS, MAX_OIDC_REFRESH_SECS))
    }

    /// Spawns a background Tokio task that periodically refreshes JWKS keys until `shutdown_rx`
    /// signals `true` or the sender drops.
    pub fn spawn_background_refresh(mut self, mut shutdown_rx: watch::Receiver<bool>) -> tokio::task::JoinHandle<()> {
        tokio::spawn(async move {
            let mut next_delay = Duration::from_secs(self.source.refresh_interval_s);
            loop {
                tokio::select! {
                    _ = tokio::time::sleep(next_delay) => {
                        match self.refresh_once().await {
                            Ok(outcome) => {
                                next_delay = self.next_refresh_delay(Some(&outcome));
                            }
                            Err(err) => {
                                eprintln!("warning: OIDC JWKS background refresh failed for {}: {err} (retaining cached keys)", self.source.issuer);
                                next_delay = self.next_refresh_delay(None);
                            }
                        }
                    }
                    changed = shutdown_rx.changed() => {
                        if changed.is_err() || *shutdown_rx.borrow() {
                            break;
                        }
                    }
                }
            }
        })
    }
}
