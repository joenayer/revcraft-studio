//! Self-hosted authentication for RevCraft Cloud Worksharing:
//! - HS256 internal JWT tokens signed and verified via `ring::hmac`
//! - Enterprise OIDC / JWKS asymmetric JWT federation (RS256 & ES256 via `ring::signature`)
//!   with strict anti-algorithm-confusion, `kid` key rotation, and `iss`/`aud`/`nbf`/`exp` enforcement
//! - Scoped API keys stored exclusively as SHA-256 hex digests (never plaintext)

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, RwLock};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ring::{digest, hmac, signature};
use serde::{Deserialize, Serialize};

use crate::WorkshareError;

const JWT_ISSUER: &str = "revcraft-cloud-workshare";
const MIN_JWT_SECRET_BYTES: usize = 32;
const MIN_RSA_MODULUS_BYTES: usize = 256; // 2048-bit minimum RSA key
const MAX_CLOCK_SKEW_S: u64 = 60;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct JwtHeader {
    alg: String,
    #[serde(default)]
    typ: Option<String>,
    #[serde(default)]
    kid: Option<String>,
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

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
enum OidcAudience {
    One(String),
    Many(Vec<String>),
}

impl OidcAudience {
    fn contains(&self, expected: &str) -> bool {
        match self {
            Self::One(s) => s == expected,
            Self::Many(list) => list.iter().any(|s| s == expected),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
struct OidcClaims {
    iss: String,
    aud: OidcAudience,
    sub: String,
    exp: u64,
    #[serde(default)]
    iat: Option<u64>,
    #[serde(default)]
    nbf: Option<u64>,
    #[serde(default)]
    email: Option<String>,
    #[serde(default)]
    preferred_username: Option<String>,
    #[serde(default)]
    projects: Option<Vec<String>>,
}

/// Supported JWK public key types for enterprise OIDC/JWKS SSO federation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JwkPublicKey {
    /// RSA public key components (`n` >= 2048 bits, `e` big-endian unsigned) for `RS256`.
    Rsa { n: Vec<u8>, e: Vec<u8> },
    /// NIST P-256 uncompressed coordinates (`x`, `y` each 32 bytes) for `ES256`.
    EcP256 { x: [u8; 32], y: [u8; 32] },
}

/// Configured OIDC Identity Provider (e.g., Okta, Entra ID, Auth0, Keycloak) with JWKS keys.
#[derive(Debug, Clone)]
pub struct OidcProviderConfig {
    pub issuer: String,
    pub audience: String,
    pub user_claim: String,
    pub keys: BTreeMap<String, JwkPublicKey>,
}

#[derive(Debug, Deserialize)]
struct JwksDocument {
    keys: Vec<JwkEntry>,
}

#[derive(Debug, Deserialize)]
struct JwkEntry {
    kty: String,
    #[serde(default)]
    kid: Option<String>,
    #[serde(rename = "use", default)]
    key_use: Option<String>,
    #[serde(default)]
    alg: Option<String>,
    #[serde(default)]
    n: Option<String>,
    #[serde(default)]
    e: Option<String>,
    #[serde(default)]
    crv: Option<String>,
    #[serde(default)]
    x: Option<String>,
    #[serde(default)]
    y: Option<String>,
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

/// Authentication configuration for HS256 JWTs, API keys, and federated OIDC/JWKS providers.
///
/// Cloning `AuthConfig` clones `jwt_secret` and `api_key_hashes` by value while sharing
/// `oidc_providers` via `Arc<RwLock<...>>`, so live background JWKS rotations are immediately
/// visible across all clones without restarting the server.
#[derive(Debug, Clone)]
pub struct AuthConfig {
    jwt_secret: Vec<u8>,
    api_key_hashes: BTreeMap<String, ApiKeyRecord>,
    oidc_providers: Arc<RwLock<BTreeMap<String, OidcProviderConfig>>>,
}

impl AuthConfig {
    pub fn new(jwt_secret: impl Into<Vec<u8>>) -> Result<Self, WorkshareError> {
        let secret = jwt_secret.into();
        if secret.len() < MIN_JWT_SECRET_BYTES {
            return Err(WorkshareError::InvalidInput(format!("JWT secret must be at least {MIN_JWT_SECRET_BYTES} bytes")));
        }
        Ok(Self { jwt_secret: secret, api_key_hashes: BTreeMap::new(), oidc_providers: Arc::new(RwLock::new(BTreeMap::new())) })
    }

    /// Registers or rotates an enterprise OIDC Identity Provider from an RFC 7517 JWKS JSON document
    /// (`{"keys": [...]}`). Supports `RS256` (RSA >= 2048-bit) and `ES256` (P-256) keys keyed by `kid`.
    pub fn add_oidc_provider_jwks_json(
        &mut self,
        issuer: impl Into<String>,
        audience: impl Into<String>,
        user_claim: Option<&str>,
        jwks_json: &str,
    ) -> Result<usize, WorkshareError> {
        self.rotate_oidc_provider_jwks_json(issuer, audience, user_claim, jwks_json)
    }

    /// Atomically validates and installs/rotates an enterprise OIDC Identity Provider's JWKS keys
    /// behind an interior `RwLock` so live servers and WebSocket sessions pick up rotated keys
    /// with zero downtime. Fails closed without modifying existing keys if validation fails.
    pub fn rotate_oidc_provider_jwks_json(
        &self,
        issuer: impl Into<String>,
        audience: impl Into<String>,
        user_claim: Option<&str>,
        jwks_json: &str,
    ) -> Result<usize, WorkshareError> {
        let provider = parse_oidc_provider_jwks_json(issuer, audience, user_claim, jwks_json)?;
        let count = provider.keys.len();
        let mut guard = self.oidc_providers.write().map_err(|_| WorkshareError::Persistence("OIDC provider lock poisoned".to_string()))?;
        guard.insert(provider.issuer.clone(), provider);
        Ok(count)
    }

    /// Returns the currently loaded `kid` list for an OIDC issuer (empty if unknown).
    pub fn oidc_provider_kids(&self, issuer: &str) -> Vec<String> {
        let Ok(guard) = self.oidc_providers.read() else {
            return Vec::new();
        };
        guard.get(issuer).map(|p| p.keys.keys().cloned().collect()).unwrap_or_default()
    }

    /// Returns the number of configured OIDC providers.
    pub fn oidc_provider_count(&self) -> usize {
        self.oidc_providers.read().map(|g| g.len()).unwrap_or(0)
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
        let header = JwtHeader { alg: "HS256".to_string(), typ: Some("JWT".to_string()), kid: None };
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
        match header.alg.as_str() {
            "HS256" => {
                if header.typ.as_deref() != Some("JWT") {
                    return Err(WorkshareError::Unauthenticated("unsupported JWT typ".to_string()));
                }
                let sig_bytes = URL_SAFE_NO_PAD
                    .decode(parts[2])
                    .map_err(|_| WorkshareError::Unauthenticated("invalid JWT signature encoding".to_string()))?;
                let signing_input = format!("{}.{}", parts[0], parts[1]);
                let key = hmac::Key::new(hmac::HMAC_SHA256, &self.jwt_secret);
                hmac::verify(&key, signing_input.as_bytes(), &sig_bytes)
                    .map_err(|_| WorkshareError::Unauthenticated("invalid JWT signature".to_string()))?;

                let claims_bytes = URL_SAFE_NO_PAD
                    .decode(parts[1])
                    .map_err(|_| WorkshareError::Unauthenticated("invalid JWT claims encoding".to_string()))?;
                let claims: JwtClaims = serde_json::from_slice(&claims_bytes)
                    .map_err(|_| WorkshareError::Unauthenticated("invalid JWT claims JSON".to_string()))?;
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
            "RS256" | "ES256" => {
                if let Some(typ) = header.typ.as_deref()
                    && !typ.eq_ignore_ascii_case("jwt")
                    && !typ.eq_ignore_ascii_case("at+jwt")
                {
                    return Err(WorkshareError::Unauthenticated("unsupported OIDC JWT typ".to_string()));
                }
                let kid = header
                    .kid
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| WorkshareError::Unauthenticated("OIDC JWT missing kid header".to_string()))?;
                let claims_bytes = URL_SAFE_NO_PAD
                    .decode(parts[1])
                    .map_err(|_| WorkshareError::Unauthenticated("invalid OIDC JWT claims encoding".to_string()))?;
                let claims: OidcClaims = serde_json::from_slice(&claims_bytes)
                    .map_err(|_| WorkshareError::Unauthenticated("invalid OIDC JWT claims JSON".to_string()))?;
                let (provider_audience, provider_user_claim, jwk) = {
                    let guard =
                        self.oidc_providers.read().map_err(|_| WorkshareError::Persistence("OIDC provider lock poisoned".to_string()))?;
                    let provider =
                        guard.get(&claims.iss).ok_or_else(|| WorkshareError::Unauthenticated("untrusted OIDC issuer".to_string()))?;
                    let jwk = provider
                        .keys
                        .get(kid)
                        .cloned()
                        .ok_or_else(|| WorkshareError::Unauthenticated("unknown OIDC JWKS kid".to_string()))?;
                    (provider.audience.clone(), provider.user_claim.clone(), jwk)
                };

                let sig_bytes = URL_SAFE_NO_PAD
                    .decode(parts[2])
                    .map_err(|_| WorkshareError::Unauthenticated("invalid OIDC JWT signature encoding".to_string()))?;
                let signing_input = format!("{}.{}", parts[0], parts[1]);

                match (header.alg.as_str(), &jwk) {
                    ("RS256", JwkPublicKey::Rsa { n, e }) => {
                        let rsa = signature::RsaPublicKeyComponents { n: n.as_slice(), e: e.as_slice() };
                        rsa.verify(&signature::RSA_PKCS1_2048_8192_SHA256, signing_input.as_bytes(), &sig_bytes)
                            .map_err(|_| WorkshareError::Unauthenticated("invalid RS256 OIDC signature".to_string()))?;
                    }
                    ("ES256", JwkPublicKey::EcP256 { x, y }) => {
                        let mut sec1 = [0u8; 65];
                        sec1[0] = 0x04;
                        sec1[1..33].copy_from_slice(x);
                        sec1[33..65].copy_from_slice(y);
                        let pub_key = signature::UnparsedPublicKey::new(&signature::ECDSA_P256_SHA256_FIXED, &sec1);
                        pub_key
                            .verify(signing_input.as_bytes(), &sig_bytes)
                            .map_err(|_| WorkshareError::Unauthenticated("invalid ES256 OIDC signature".to_string()))?;
                    }
                    _ => {
                        return Err(WorkshareError::Unauthenticated("OIDC JWT alg does not match JWK key type".to_string()));
                    }
                }

                if !claims.aud.contains(&provider_audience) {
                    return Err(WorkshareError::Unauthenticated("invalid OIDC JWT audience".to_string()));
                }
                if claims.exp <= now_s {
                    return Err(WorkshareError::Unauthenticated("OIDC JWT expired".to_string()));
                }
                if let Some(nbf) = claims.nbf
                    && nbf > now_s.saturating_add(MAX_CLOCK_SKEW_S)
                {
                    return Err(WorkshareError::Unauthenticated("OIDC JWT not yet valid (nbf)".to_string()));
                }
                if let Some(iat) = claims.iat
                    && iat > now_s.saturating_add(MAX_CLOCK_SKEW_S)
                {
                    return Err(WorkshareError::Unauthenticated("OIDC JWT issued in the future".to_string()));
                }
                let user = match provider_user_claim.as_str() {
                    "email" => claims.email.unwrap_or_default(),
                    "preferred_username" => claims.preferred_username.unwrap_or_default(),
                    _ => claims.sub,
                };
                if user.trim().is_empty() {
                    return Err(WorkshareError::Unauthenticated("empty OIDC user claim".to_string()));
                }
                let allowed_projects = claims.projects.map(|v| v.into_iter().collect());
                Ok(AuthenticatedPrincipal { user, allowed_projects, expires_at_s: Some(claims.exp), api_key_hash: None })
            }
            _ => Err(WorkshareError::Unauthenticated("unsupported JWT alg".to_string())),
        }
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

fn parse_oidc_provider_jwks_json(
    issuer: impl Into<String>,
    audience: impl Into<String>,
    user_claim: Option<&str>,
    jwks_json: &str,
) -> Result<OidcProviderConfig, WorkshareError> {
    let issuer = issuer.into().trim().to_string();
    let audience = audience.into().trim().to_string();
    if issuer.is_empty() || issuer == JWT_ISSUER {
        return Err(WorkshareError::InvalidInput("OIDC issuer must be non-empty and distinct from internal issuer".to_string()));
    }
    if audience.is_empty() {
        return Err(WorkshareError::InvalidInput("OIDC audience must be non-empty".to_string()));
    }
    let claim = user_claim.unwrap_or("sub").trim().to_string();
    if !matches!(claim.as_str(), "sub" | "email" | "preferred_username") {
        return Err(WorkshareError::InvalidInput(format!(
            "unsupported OIDC user_claim `{claim}` (expected sub, email, or preferred_username)"
        )));
    }
    let doc: JwksDocument = serde_json::from_str(jwks_json).map_err(|e| WorkshareError::InvalidInput(format!("invalid JWKS JSON: {e}")))?;
    let mut keys = BTreeMap::new();
    for entry in doc.keys {
        if let Some(u) = entry.key_use.as_deref()
            && u != "sig"
        {
            continue;
        }
        let Some(kid) = entry.kid.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        if keys.contains_key(kid) {
            return Err(WorkshareError::InvalidInput(format!("duplicate JWKS kid `{kid}`")));
        }
        match entry.kty.as_str() {
            "RSA" => {
                if let Some(alg) = entry.alg.as_deref()
                    && alg != "RS256"
                {
                    continue;
                }
                let (Some(n_b64), Some(e_b64)) = (entry.n.as_deref(), entry.e.as_deref()) else {
                    return Err(WorkshareError::InvalidInput(format!("RSA JWK `{kid}` missing n/e")));
                };
                let n_raw = URL_SAFE_NO_PAD
                    .decode(n_b64)
                    .map_err(|_| WorkshareError::InvalidInput(format!("RSA JWK `{kid}` invalid base64url n")))?;
                let e_raw = URL_SAFE_NO_PAD
                    .decode(e_b64)
                    .map_err(|_| WorkshareError::InvalidInput(format!("RSA JWK `{kid}` invalid base64url e")))?;
                let n_trimmed = n_raw.iter().skip_while(|&&b| b == 0).copied().collect::<Vec<u8>>();
                let e_trimmed = e_raw.iter().skip_while(|&&b| b == 0).copied().collect::<Vec<u8>>();
                if n_trimmed.len() < MIN_RSA_MODULUS_BYTES {
                    return Err(WorkshareError::InvalidInput(format!("RSA JWK `{kid}` modulus must be >= 2048 bits")));
                }
                let valid_exp =
                    !e_trimmed.is_empty() && (e_trimmed.len() > 1 || e_trimmed[0] >= 3) && e_trimmed.last().is_some_and(|&b| b & 1 == 1);
                if !valid_exp {
                    return Err(WorkshareError::InvalidInput(format!("RSA JWK `{kid}` exponent must be odd and >= 3")));
                }
                keys.insert(kid.to_string(), JwkPublicKey::Rsa { n: n_trimmed, e: e_trimmed });
            }
            "EC" => {
                if let Some(alg) = entry.alg.as_deref()
                    && alg != "ES256"
                {
                    continue;
                }
                if entry.crv.as_deref() != Some("P-256") {
                    continue;
                }
                let (Some(x_b64), Some(y_b64)) = (entry.x.as_deref(), entry.y.as_deref()) else {
                    return Err(WorkshareError::InvalidInput(format!("EC JWK `{kid}` missing x/y")));
                };
                let x_raw = URL_SAFE_NO_PAD
                    .decode(x_b64)
                    .map_err(|_| WorkshareError::InvalidInput(format!("EC JWK `{kid}` invalid base64url x")))?;
                let y_raw = URL_SAFE_NO_PAD
                    .decode(y_b64)
                    .map_err(|_| WorkshareError::InvalidInput(format!("EC JWK `{kid}` invalid base64url y")))?;
                let x: [u8; 32] =
                    x_raw.try_into().map_err(|_| WorkshareError::InvalidInput(format!("EC JWK `{kid}` x must be 32 bytes")))?;
                let y: [u8; 32] =
                    y_raw.try_into().map_err(|_| WorkshareError::InvalidInput(format!("EC JWK `{kid}` y must be 32 bytes")))?;
                keys.insert(kid.to_string(), JwkPublicKey::EcP256 { x, y });
            }
            _ => {}
        }
    }
    if keys.is_empty() {
        return Err(WorkshareError::InvalidInput("JWKS contains no supported RS256/ES256 signing keys with kid".to_string()));
    }
    Ok(OidcProviderConfig { issuer, audience, user_claim: claim, keys })
}

fn sha256_hex(bytes: &[u8]) -> String {
    let d = digest::digest(&digest::SHA256, bytes);
    let mut out = String::with_capacity(64);
    for b in d.as_ref() {
        out.push_str(&format!("{b:02x}"));
    }
    out
}
