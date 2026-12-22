//! Self-hosted authentication for RevCraft Cloud Worksharing:
//! - HS256 JWT tokens signed and verified via `ring::hmac` (strictly rejects `alg: none` or mismatched alg)
//! - Scoped API keys stored exclusively as SHA-256 hex digests (never plaintext)

use std::collections::{BTreeMap, BTreeSet};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ring::{digest, hmac};
use serde::{Deserialize, Serialize};

use crate::WorkshareError;

const JWT_ISSUER: &str = "revcraft-cloud-workshare";
const MIN_JWT_SECRET_BYTES: usize = 32;
const MAX_CLOCK_SKEW_S: u64 = 60;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct JwtHeader {
    alg: String,
    typ: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JwtClaims {
    pub sub: String,
    pub iss: String,
    pub iat: u64,
    pub exp: u64,
    #[serde(default)]
    pub projects: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthenticatedPrincipal {
    pub user: String,
    pub allowed_projects: Option<BTreeSet<String>>,
    pub expires_at_s: Option<u64>,
    pub api_key_hash: Option<String>,
}

impl AuthenticatedPrincipal {
    pub fn check_project_scope(&self, project_id: &str) -> Result<(), WorkshareError> {
        if let Some(ref allowed) = self.allowed_projects
            && !allowed.contains(project_id)
        {
            return Err(WorkshareError::Unauthorized { user: self.user.clone(), action: "access_project_scope" });
        }
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub struct ApiKeyRecord {
    pub user: String,
    pub allowed_projects: Option<BTreeSet<String>>,
    pub expires_at_s: Option<u64>,
    pub revoked: bool,
}

#[derive(Debug, Clone)]
pub struct AuthConfig {
    jwt_secret: Vec<u8>,
    api_key_hashes: BTreeMap<String, ApiKeyRecord>,
}

impl AuthConfig {
    pub fn new(jwt_secret: impl Into<Vec<u8>>) -> Result<Self, WorkshareError> {
        let secret = jwt_secret.into();
        if secret.len() < MIN_JWT_SECRET_BYTES {
            return Err(WorkshareError::InvalidInput(format!("JWT secret must be at least {MIN_JWT_SECRET_BYTES} bytes")));
        }
        Ok(Self { jwt_secret: secret, api_key_hashes: BTreeMap::new() })
    }

    /// Registers a raw API key by storing only its SHA-256 digest.
    pub fn register_api_key(
        &mut self,
        raw_key: &str,
        user: impl Into<String>,
        allowed_projects: Option<BTreeSet<String>>,
        expires_at_s: Option<u64>,
    ) -> Result<(), WorkshareError> {
        if raw_key.len() < 16 {
            return Err(WorkshareError::InvalidInput("API key must be at least 16 characters".to_string()));
        }
        let user = user.into();
        if user.trim().is_empty() {
            return Err(WorkshareError::InvalidInput("API key user must be non-empty".to_string()));
        }
        let hash = sha256_hex(raw_key.as_bytes());
        self.api_key_hashes.insert(hash, ApiKeyRecord { user, allowed_projects, expires_at_s, revoked: false });
        Ok(())
    }

    pub fn revoke_api_key(&mut self, raw_key: &str) -> bool {
        let hash = sha256_hex(raw_key.as_bytes());
        if let Some(rec) = self.api_key_hashes.get_mut(&hash) {
            rec.revoked = true;
            true
        } else {
            false
        }
    }

    pub fn issue_jwt(
        &self,
        user: impl Into<String>,
        ttl_s: u64,
        now_s: u64,
        allowed_projects: Option<Vec<String>>,
    ) -> Result<String, WorkshareError> {
        let sub = user.into();
        if sub.trim().is_empty() {
            return Err(WorkshareError::InvalidInput("JWT subject must be non-empty".to_string()));
        }
        if ttl_s == 0 {
            return Err(WorkshareError::InvalidInput("JWT ttl_s must be > 0".to_string()));
        }
        let header = JwtHeader { alg: "HS256".to_string(), typ: "JWT".to_string() };
        let claims =
            JwtClaims { sub, iss: JWT_ISSUER.to_string(), iat: now_s, exp: now_s.saturating_add(ttl_s), projects: allowed_projects };
        let header_b64 = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&header).map_err(|e| WorkshareError::Persistence(e.to_string()))?);
        let claims_b64 = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&claims).map_err(|e| WorkshareError::Persistence(e.to_string()))?);
        let signing_input = format!("{header_b64}.{claims_b64}");
        let key = hmac::Key::new(hmac::HMAC_SHA256, &self.jwt_secret);
        let tag = hmac::sign(&key, signing_input.as_bytes());
        let sig_b64 = URL_SAFE_NO_PAD.encode(tag.as_ref());
        Ok(format!("{signing_input}.{sig_b64}"))
    }

    pub fn verify_jwt(&self, token: &str, now_s: u64) -> Result<AuthenticatedPrincipal, WorkshareError> {
        let parts: Vec<&str> = token.split('.').collect();
        if parts.len() != 3 {
            return Err(WorkshareError::Unauthenticated("malformed JWT".to_string()));
        }
        let header_bytes =
            URL_SAFE_NO_PAD.decode(parts[0]).map_err(|_| WorkshareError::Unauthenticated("invalid JWT header encoding".to_string()))?;
        let header: JwtHeader =
            serde_json::from_slice(&header_bytes).map_err(|_| WorkshareError::Unauthenticated("invalid JWT header JSON".to_string()))?;
        if header.alg != "HS256" || header.typ != "JWT" {
            return Err(WorkshareError::Unauthenticated("unsupported JWT alg/typ".to_string()));
        }

        let sig_bytes =
            URL_SAFE_NO_PAD.decode(parts[2]).map_err(|_| WorkshareError::Unauthenticated("invalid JWT signature encoding".to_string()))?;
        let signing_input = format!("{}.{}", parts[0], parts[1]);
        let key = hmac::Key::new(hmac::HMAC_SHA256, &self.jwt_secret);
        hmac::verify(&key, signing_input.as_bytes(), &sig_bytes)
            .map_err(|_| WorkshareError::Unauthenticated("invalid JWT signature".to_string()))?;

        let claims_bytes =
            URL_SAFE_NO_PAD.decode(parts[1]).map_err(|_| WorkshareError::Unauthenticated("invalid JWT claims encoding".to_string()))?;
        let claims: JwtClaims =
            serde_json::from_slice(&claims_bytes).map_err(|_| WorkshareError::Unauthenticated("invalid JWT claims JSON".to_string()))?;
        if claims.iss != JWT_ISSUER {
            return Err(WorkshareError::Unauthenticated("invalid JWT issuer".to_string()));
        }
        if claims.sub.trim().is_empty() {
            return Err(WorkshareError::Unauthenticated("empty JWT subject".to_string()));
        }
        if claims.exp <= now_s {
            return Err(WorkshareError::Unauthenticated("JWT expired".to_string()));
        }
        if claims.iat > now_s.saturating_add(MAX_CLOCK_SKEW_S) {
            return Err(WorkshareError::Unauthenticated("JWT issued in the future".to_string()));
        }

        let allowed_projects = claims.projects.map(|v| v.into_iter().collect());
        Ok(AuthenticatedPrincipal { user: claims.sub, allowed_projects, expires_at_s: Some(claims.exp), api_key_hash: None })
    }

    pub fn verify_api_key(&self, raw_key: &str, now_s: u64) -> Result<AuthenticatedPrincipal, WorkshareError> {
        let hash = sha256_hex(raw_key.as_bytes());
        let rec = self.api_key_hashes.get(&hash).ok_or_else(|| WorkshareError::Unauthenticated("invalid API key".to_string()))?;
        if rec.revoked {
            return Err(WorkshareError::Unauthenticated("API key revoked".to_string()));
        }
        if let Some(exp) = rec.expires_at_s
            && exp <= now_s
        {
            return Err(WorkshareError::Unauthenticated("API key expired".to_string()));
        }
        Ok(AuthenticatedPrincipal {
            user: rec.user.clone(),
            allowed_projects: rec.allowed_projects.clone(),
            expires_at_s: rec.expires_at_s,
            api_key_hash: Some(hash),
        })
    }

    /// Re-validates an already-authenticated principal (for long-lived WebSocket sessions).
    pub fn is_principal_still_valid(&self, principal: &AuthenticatedPrincipal, now_s: u64) -> bool {
        if let Some(exp) = principal.expires_at_s
            && exp <= now_s
        {
            return false;
        }
        if let Some(ref hash) = principal.api_key_hash {
            match self.api_key_hashes.get(hash) {
                Some(rec) if !rec.revoked && rec.expires_at_s.is_none_or(|exp| exp > now_s) => {}
                _ => return false,
            }
        }
        true
    }

    pub fn authenticate(
        &self,
        authorization_header: Option<&str>,
        api_key_header: Option<&str>,
        now_s: u64,
    ) -> Result<AuthenticatedPrincipal, WorkshareError> {
        if let Some(auth) = authorization_header {
            let token = auth.strip_prefix("Bearer ").ok_or_else(|| WorkshareError::Unauthenticated("expected Bearer token".to_string()))?;
            return self.verify_jwt(token.trim(), now_s);
        }
        if let Some(key) = api_key_header {
            return self.verify_api_key(key.trim(), now_s);
        }
        Err(WorkshareError::Unauthenticated("missing Authorization or X-API-Key header".to_string()))
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    let d = digest::digest(&digest::SHA256, bytes);
    let mut out = String::with_capacity(64);
    for b in d.as_ref() {
        out.push_str(&format!("{b:02x}"));
    }
    out
}
