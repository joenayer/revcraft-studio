//! Phase 5: Native Model Artifact Attachments, Cross-Project Linked-Model Coordination &
//! Federated 3D Clash Detection, Tamper-Evident SHA-256 Hash-Chained Audit Log, and
//! Signed SSRF-Safe Webhook Subscriptions.

use std::collections::BTreeSet;
use std::net::IpAddr;

use ring::hmac;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::blob_store::sha256_hex;

use crate::phase4::{
    ClashFinding, MAX_CLASH_ELEMENTS, MAX_CLASH_FINDINGS, MAX_CLASH_TOLERANCE_M, check_clean_single_line, extract_aabb, next_id,
};
use crate::{CentralHub, ElementRecord, HostedProject, Role, WorkshareError};

/// Maximum binary artifact size (32 MiB — matches `SnapshotBlobStore::MAX_BLOB_BYTES`).
pub const MAX_ARTIFACT_BYTES: usize = 32 * 1024 * 1024;
/// Maximum webhook subscriptions per project.
pub const MAX_WEBHOOKS_PER_PROJECT: usize = 20;
/// Maximum allowed absolute coordinate offset for linked models (10,000 km).
pub const MAX_LINK_OFFSET_M: f64 = 1e7;
/// Genesis `prev_hash` for the first `AuditChainEntry` in a project.
pub const GENESIS_AUDIT_HASH: &str = "0000000000000000000000000000000000000000000000000000000000000000";

const ALLOWED_WEBHOOK_EVENTS: &[&str] = &[
    "sync_delta",
    "publish_snapshot",
    "borrow_request",
    "issue_created",
    "clash_check",
    "package_shared",
    "artifact_attached",
    "model_linked",
    "revision_restored",
    "submittal_created",
    "submittal_reviewed",
    "submittal_published",
    "bcf_imported",
    "clash_triage_updated",
    "transmittal_created",
    "transmittal_acknowledged",
];

// ============================================================================
// 1. Model Artifact Attachments (.rvt / .rfa / .bimc / .ifc / .bcf / .pdf)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArtifactKind {
    Rvt,
    Rfa,
    Bimc,
    Ifc,
    Bcf,
    Pdf,
}

impl ArtifactKind {
    pub fn content_type(self) -> &'static str {
        match self {
            Self::Rvt | Self::Rfa => "application/octet-stream",
            Self::Bimc => "application/json",
            Self::Ifc => "application/x-step",
            Self::Bcf => "application/zip",
            Self::Pdf => "application/pdf",
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Rvt => "rvt",
            Self::Rfa => "rfa",
            Self::Bimc => "bimc",
            Self::Ifc => "ifc",
            Self::Bcf => "bcf",
            Self::Pdf => "pdf",
        }
    }
}

/// Validates binary/text magic bytes and size bounds for a model artifact before storing in
/// `SnapshotBlobStore`.
pub fn validate_artifact_bytes(kind: ArtifactKind, bytes: &[u8]) -> Result<(), WorkshareError> {
    if bytes.is_empty() {
        return Err(WorkshareError::InvalidInput("artifact payload cannot be empty".to_string()));
    }
    if bytes.len() > MAX_ARTIFACT_BYTES {
        return Err(WorkshareError::InvalidInput(format!("artifact size {} exceeds maximum {} bytes", bytes.len(), MAX_ARTIFACT_BYTES)));
    }
    match kind {
        ArtifactKind::Rvt | ArtifactKind::Rfa => {
            const OLE2_MAGIC: [u8; 8] = [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];
            if bytes.len() < 8 || bytes[..8] != OLE2_MAGIC {
                return Err(WorkshareError::InvalidInput(format!(".{} artifact must begin with OLE2 CFB magic header", kind.extension())));
            }
        }
        ArtifactKind::Ifc => {
            let trimmed = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
            let s = std::str::from_utf8(trimmed)
                .map_err(|_| WorkshareError::InvalidInput(".ifc artifact must be valid UTF-8 STEP text".to_string()))?;
            if !s.trim_start().starts_with("ISO-10303-21;") {
                return Err(WorkshareError::InvalidInput(".ifc artifact must start with `ISO-10303-21;`".to_string()));
            }
        }
        ArtifactKind::Bcf => {
            if bytes.len() < 4 || &bytes[..4] != b"PK\x03\x04" {
                return Err(WorkshareError::InvalidInput(".bcf artifact must be a valid ZIP archive (PK\\x03\\x04)".to_string()));
            }
        }
        ArtifactKind::Pdf => {
            if !bytes.starts_with(b"%PDF-") {
                return Err(WorkshareError::InvalidInput(".pdf artifact must start with `%PDF-`".to_string()));
            }
        }
        ArtifactKind::Bimc => {
            let v: Value = serde_json::from_slice(bytes)
                .map_err(|e| WorkshareError::InvalidInput(format!(".bimc artifact must be valid JSON: {e}")))?;
            if !v.is_object() {
                return Err(WorkshareError::InvalidInput(".bimc artifact JSON root must be an object".to_string()));
            }
        }
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelArtifact {
    pub id: String,
    pub name: String,
    pub kind: ArtifactKind,
    pub snapshot_tag: Option<String>,
    pub package_id: Option<String>,
    pub blob_sha256: String,
    pub size_bytes: usize,
    pub uploaded_by: String,
    pub uploaded_at_s: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AttachArtifactInput {
    pub name: String,
    pub kind: ArtifactKind,
    pub snapshot_tag: Option<String>,
    pub package_id: Option<String>,
}

fn validate_artifact_name(raw: &str) -> Result<String, WorkshareError> {
    let clean = check_clean_single_line("name", raw, 200)?;
    if clean.contains('/') || clean.contains('\\') || clean.contains("..") {
        return Err(WorkshareError::InvalidInput("artifact name must not contain path separators or `..`".to_string()));
    }
    Ok(clean)
}

fn validate_sha256_hex(raw: &str) -> Result<(), WorkshareError> {
    if raw.len() != 64 || !raw.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return Err(WorkshareError::InvalidInput("blob_sha256 must be a 64-character lowercase hex digest".to_string()));
    }
    Ok(())
}

// ============================================================================
// 2. Cross-Project Linked-Model Coordination & Federated Clash Detection
// ============================================================================

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LinkedModelRef {
    pub id: String,
    pub source_project_id: String,
    pub source_snapshot_tag: String,
    pub source_revision: u64,
    pub source_sha256: String,
    pub discipline: String,
    pub offset_m: [f64; 3],
    pub rotation_deg: f64,
    pub linked_by: String,
    pub linked_at_s: u64,
    pub last_synced_at_s: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LinkModelInput {
    pub source_project_id: String,
    pub source_snapshot_tag: String,
    pub discipline: String,
    #[serde(default)]
    pub offset_m: [f64; 3],
    #[serde(default)]
    pub rotation_deg: f64,
}

fn transform_aabb_xy_z(bmin: [f64; 3], bmax: [f64; 3], offset_m: [f64; 3], rotation_deg: f64) -> Option<([f64; 3], [f64; 3])> {
    let rad = rotation_deg.to_radians();
    let (sin_r, cos_r) = rad.sin_cos();
    let mut out_min = [f64::INFINITY; 3];
    let mut out_max = [f64::NEG_INFINITY; 3];
    for &x in &[bmin[0], bmax[0]] {
        for &y in &[bmin[1], bmax[1]] {
            for &z in &[bmin[2], bmax[2]] {
                let tx = x * cos_r - y * sin_r + offset_m[0];
                let ty = x * sin_r + y * cos_r + offset_m[1];
                let tz = z + offset_m[2];
                if !tx.is_finite() || !ty.is_finite() || !tz.is_finite() {
                    return None;
                }
                out_min[0] = out_min[0].min(tx);
                out_min[1] = out_min[1].min(ty);
                out_min[2] = out_min[2].min(tz);
                out_max[0] = out_max[0].max(tx);
                out_max[1] = out_max[1].max(ty);
                out_max[2] = out_max[2].max(tz);
            }
        }
    }
    Some((out_min, out_max))
}

// ============================================================================
// 3. Tamper-Evident SHA-256 Hash-Chained Audit Log
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditChainEntry {
    pub seq: u64,
    pub timestamp_s: u64,
    pub actor: String,
    pub action: String,
    pub detail: String,
    pub prev_hash: String,
    pub entry_hash: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditChainReport {
    pub valid: bool,
    pub entry_count: usize,
    pub head_hash: String,
    pub first_broken_seq: Option<u64>,
    pub failure_reason: Option<String>,
}

fn compute_audit_entry_hash(seq: u64, timestamp_s: u64, actor: &str, action: &str, detail: &str, prev_hash: &str) -> String {
    let payload = serde_json::json!({
        "seq": seq,
        "timestamp_s": timestamp_s,
        "actor": actor,
        "action": action,
        "detail": detail,
        "prev_hash": prev_hash,
    });
    let bytes = serde_json::to_vec(&payload).unwrap_or_default();
    sha256_hex(&bytes)
}

pub(crate) fn append_audit_chain(proj: &mut HostedProject, actor: &str, action: &str, detail: String, now_s: u64) {
    let seq = (proj.audit_chain.len() as u64).saturating_add(1);
    let prev_hash = proj.audit_chain.last().map(|e| e.entry_hash.clone()).unwrap_or_else(|| GENESIS_AUDIT_HASH.to_string());
    let entry_hash = compute_audit_entry_hash(seq, now_s, actor, action, &detail, &prev_hash);
    proj.audit_chain.push(AuditChainEntry {
        seq,
        timestamp_s: now_s,
        actor: actor.to_string(),
        action: action.to_string(),
        detail,
        prev_hash,
        entry_hash,
    });
}

// ============================================================================
// 4. Signed SSRF-Safe Webhook Subscriptions
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebhookSubscription {
    pub id: String,
    pub url: String,
    pub events: Vec<String>,
    pub secret_sha256: String,
    pub enabled: bool,
    pub created_by: String,
    pub created_at_s: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateWebhookInput {
    pub url: String,
    pub events: Vec<String>,
    pub secret: String,
    #[serde(default)]
    pub allow_loopback_http: bool,
}

fn is_non_canonical_ip_label(label: &str) -> bool {
    if label.is_empty() {
        return false;
    }
    if label.bytes().all(|b| b.is_ascii_digit()) {
        return true;
    }
    if let Some(hex) = label.strip_prefix("0x") {
        return !hex.is_empty() && hex.bytes().all(|b| b.is_ascii_hexdigit());
    }
    false
}

/// Validates that a webhook target URL is safe against SSRF:
/// - Requires `https://` (or `http://127.0.0.1` / `http://localhost` only when `allow_loopback_http` is set).
/// - Rejects embedded credentials (`user:pass@`), backslashes, control characters, whitespace, trailing
///   dots on hosts, invalid ports, non-canonical IPv4 forms (octal/hex/short-form), private RFC1918,
///   `0.0.0.0/8`, `192.0.0.0/24`, `198.18.0.0/15`, CGNAT `100.64.0.0/10`, link-local (`169.254.0.0/16`,
///   `fe80::/10`), ULA (`fc00::/7`), IPv6 transition prefixes (`::/96`, `::ffff:0:0/96`, `64:ff9b::/96`,
///   `64:ff9b:1::/48`, `2002::/16`), and cloud metadata endpoints.
pub fn validate_webhook_url(raw: &str, allow_loopback_http: bool) -> Result<String, WorkshareError> {
    let url = check_clean_single_line("url", raw, 512)?;
    if url.bytes().any(|b| b.is_ascii_whitespace()) || url.contains('\\') {
        return Err(WorkshareError::InvalidInput("webhook url must not contain whitespace or backslashes".to_string()));
    }
    let (is_https, rest) = if let Some(r) = url.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = url.strip_prefix("http://") {
        (false, r)
    } else {
        return Err(WorkshareError::InvalidInput("webhook url must use https://".to_string()));
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return Err(WorkshareError::InvalidInput("webhook url must have a valid host without embedded credentials".to_string()));
    }
    let (host_raw, port_raw) = if let Some(stripped) = authority.strip_prefix('[') {
        let Some(end) = stripped.find(']') else {
            return Err(WorkshareError::InvalidInput("invalid IPv6 host in webhook url".to_string()));
        };
        let after = &stripped[end + 1..];
        let port = if after.is_empty() {
            None
        } else if let Some(p) = after.strip_prefix(':') {
            Some(p)
        } else {
            return Err(WorkshareError::InvalidInput("invalid port syntax after IPv6 host".to_string()));
        };
        (&stripped[..end], port)
    } else if let Some((h, p)) = authority.split_once(':') {
        (h, Some(p))
    } else {
        (authority, None)
    };
    if let Some(p_str) = port_raw {
        let port: u16 = p_str.parse().map_err(|_| WorkshareError::InvalidInput(format!("invalid webhook port `{p_str}`")))?;
        if port == 0 {
            return Err(WorkshareError::InvalidInput("webhook port cannot be 0".to_string()));
        }
    }
    let host = host_raw.to_ascii_lowercase();
    if host.is_empty() || host.ends_with('.') || host.starts_with('.') || host.contains("..") {
        return Err(WorkshareError::InvalidInput("webhook url has invalid host".to_string()));
    }
    let is_loopback_name = host == "localhost" || host.ends_with(".localhost");
    if let Ok(ip) = host.parse::<IpAddr>() {
        if is_blocked_ip(ip, allow_loopback_http) {
            return Err(WorkshareError::InvalidInput(format!("webhook host `{host}` is blocked by SSRF policy")));
        }
        if !is_https && !(allow_loopback_http && ip.is_loopback()) {
            return Err(WorkshareError::InvalidInput("webhook url must use https://".to_string()));
        }
    } else {
        let labels: Vec<&str> = host.split('.').collect();
        // Reject non-canonical IPv4 forms (octal `0177.0.0.1`, hex `0x7f.0.0.1`, short-form `127.1`, integer `2130706433`).
        if labels.iter().all(|l| is_non_canonical_ip_label(l)) || labels.last().is_some_and(|l| is_non_canonical_ip_label(l)) {
            return Err(WorkshareError::InvalidInput(format!("webhook host `{host}` is blocked by SSRF policy")));
        }
        if is_loopback_name {
            if !allow_loopback_http {
                return Err(WorkshareError::InvalidInput("localhost webhook url blocked unless allow_loopback_http is set".to_string()));
            }
        } else {
            if !is_https {
                return Err(WorkshareError::InvalidInput("webhook url must use https://".to_string()));
            }
            if !host.contains('.') || host.ends_with(".internal") || host.ends_with(".local") {
                return Err(WorkshareError::InvalidInput(format!("webhook host `{host}` is blocked by SSRF policy")));
            }
        }
    }
    Ok(url)
}

/// Returns `true` if `ip` is blocked by SSRF policy (private, link-local, CGNAT, ULA,
/// IPv4-mapped/transition, unspecified, multicast, or loopback when `allow_loopback_http` is false).
pub(crate) fn is_blocked_ip(ip: IpAddr, allow_loopback_http: bool) -> bool {
    if ip.is_loopback() {
        return !allow_loopback_http;
    }
    match ip {
        IpAddr::V4(v4) => {
            let oct = v4.octets();
            v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_multicast()
                || oct[0] == 0 // 0.0.0.0/8 ("this network")
                || (oct[0] == 100 && (64..=127).contains(&oct[1])) // CGNAT 100.64.0.0/10
                || (oct[0] == 192 && oct[1] == 0 && oct[2] == 0) // 192.0.0.0/24 IETF protocol assignments
                || (oct[0] == 198 && (oct[1] == 18 || oct[1] == 19)) // 198.18.0.0/15 benchmarking
        }
        IpAddr::V6(v6) => {
            let segs = v6.segments();
            v6.is_unspecified()
                || v6.is_multicast()
                || ((segs[0] & 0xfe00) == 0xfc00) // ULA fc00::/7
                || ((segs[0] & 0xffc0) == 0xfe80) // link-local fe80::/10
                || v6.to_ipv4_mapped().is_some() // ::ffff:0:0/96
                || (segs[0..6] == [0; 6] && !v6.is_loopback()) // IPv4-compatible ::/96
                || (segs[0] == 0x0064 && segs[1] == 0xff9b && segs[2..6] == [0; 4]) // NAT64 64:ff9b::/96
                || (segs[0] == 0x0064 && segs[1] == 0xff9b && segs[2] == 0x0001) // NAT64 64:ff9b:1::/48
                || segs[0] == 0x2002 // 6to4 2002::/16
        }
    }
}

/// Computes an HMAC-SHA256 webhook signature header (`t=<ts>,v1=<hex>`) over `"{ts}." || payload`.
pub fn sign_webhook_payload(secret: &str, timestamp_s: u64, payload: &[u8]) -> String {
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes());
    let mut ctx = hmac::Context::with_key(&key);
    ctx.update(timestamp_s.to_string().as_bytes());
    ctx.update(b".");
    ctx.update(payload);
    let tag = ctx.sign();
    let mut hex = String::with_capacity(64);
    for b in tag.as_ref() {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{b:02x}");
    }
    format!("t={timestamp_s},v1={hex}")
}

/// Constant-time verification of a `sign_webhook_payload` signature header with replay window.
pub fn verify_webhook_signature(secret: &str, header: &str, payload: &[u8], now_s: u64, max_skew_s: u64) -> bool {
    let mut ts: Option<u64> = None;
    let mut sig_hex: Option<&str> = None;
    for part in header.split(',') {
        if let Some(v) = part.trim().strip_prefix("t=") {
            ts = v.parse::<u64>().ok();
        } else if let Some(v) = part.trim().strip_prefix("v1=") {
            sig_hex = Some(v);
        }
    }
    let (Some(timestamp_s), Some(hex_str)) = (ts, sig_hex) else {
        return false;
    };
    if now_s.abs_diff(timestamp_s) > max_skew_s {
        return false;
    }
    if hex_str.len() != 64 {
        return false;
    }
    let mut sig_bytes = [0u8; 32];
    for (i, chunk) in hex_str.as_bytes().as_chunks::<2>().0.iter().enumerate() {
        let Ok(s) = std::str::from_utf8(chunk) else {
            return false;
        };
        let Ok(byte) = u8::from_str_radix(s, 16) else {
            return false;
        };
        sig_bytes[i] = byte;
    }
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes());
    let mut msg = Vec::with_capacity(payload.len() + 24);
    msg.extend_from_slice(timestamp_s.to_string().as_bytes());
    msg.push(b'.');
    msg.extend_from_slice(payload);
    hmac::verify(&key, &msg, &sig_bytes).is_ok()
}

// ============================================================================
// CentralHub Phase 5 Implementations
// ============================================================================

impl CentralHub {
    /// Registers a content-addressed model artifact (`.rvt`, `.rfa`, `.bimc`, `.ifc`, `.bcf`, `.pdf`)
    /// Single-source-of-truth precondition check before decoding base64 or writing artifact bytes
    /// to `SnapshotBlobStore` (prevents unauthorized decode/alloc and orphan blobs on disk).
    pub fn validate_attach_artifact_preconditions(
        &self,
        project_id: &str,
        actor: &str,
        input: &AttachArtifactInput,
    ) -> Result<(), WorkshareError> {
        let proj = self.projects.get(project_id).ok_or_else(|| WorkshareError::ProjectNotFound(project_id.to_string()))?;
        proj.require_role(actor, Role::can_edit, "attach model artifact")?;
        let clean_name = validate_artifact_name(&input.name)?;
        if let Some(ref tag) = input.snapshot_tag
            && !proj.snapshots.contains_key(tag)
        {
            return Err(WorkshareError::SnapshotNotFound(tag.clone()));
        }
        if let Some(ref pkg_id) = input.package_id
            && !proj.design_packages.contains_key(pkg_id)
        {
            return Err(WorkshareError::NotFound(format!("design package `{pkg_id}` not found")));
        }
        if proj
            .artifacts
            .values()
            .any(|a| a.name.eq_ignore_ascii_case(&clean_name) && a.snapshot_tag == input.snapshot_tag && a.package_id == input.package_id)
        {
            return Err(WorkshareError::Conflict(format!("artifact `{clean_name}` already exists for this scope")));
        }
        Ok(())
    }

    /// Attaches a native binary/model artifact to a project, optional snapshot, or design package,
    /// previously validated and stored in `SnapshotBlobStore`.
    pub fn attach_artifact(
        &mut self,
        project_id: &str,
        actor: &str,
        input: AttachArtifactInput,
        blob_sha256: String,
        size_bytes: usize,
        now_s: u64,
    ) -> Result<ModelArtifact, WorkshareError> {
        self.validate_attach_artifact_preconditions(project_id, actor, &input)?;
        let clean_name = validate_artifact_name(&input.name)?;
        validate_sha256_hex(&blob_sha256)?;
        if size_bytes == 0 || size_bytes > MAX_ARTIFACT_BYTES {
            return Err(WorkshareError::InvalidInput(format!("size_bytes must be in 1..={MAX_ARTIFACT_BYTES}")));
        }
        let prev = self.projects.get(project_id).cloned();
        let artifact = {
            let proj = self.projects.get_mut(project_id).ok_or_else(|| WorkshareError::ProjectNotFound(project_id.to_string()))?;
            let id = next_id(proj, "ART");
            let artifact = ModelArtifact {
                id: id.clone(),
                name: clean_name,
                kind: input.kind,
                snapshot_tag: input.snapshot_tag,
                package_id: input.package_id,
                blob_sha256,
                size_bytes,
                uploaded_by: actor.to_string(),
                uploaded_at_s: now_s,
            };
            let detail = format!("id={} kind={} sha256={}", artifact.id, artifact.kind.extension(), artifact.blob_sha256);
            proj.artifacts.insert(id, artifact.clone());
            append_audit_chain(proj, actor, "artifact_attached", detail, now_s);
            artifact
        };
        self.persist_or_rollback_project(project_id, prev)?;
        Ok(artifact)
    }

    /// Lists model artifacts. `Viewer` sees only artifacts attached to published snapshots or
    /// design packages; `Reviewer`/`Editor`/`Admin` see all project artifacts.
    pub fn list_artifacts(&self, project_id: &str, actor: &str, snapshot_tag: Option<&str>) -> Result<Vec<ModelArtifact>, WorkshareError> {
        let proj = self.projects.get(project_id).ok_or_else(|| WorkshareError::ProjectNotFound(project_id.to_string()))?;
        let role = proj.require_role(actor, |_| true, "list model artifacts")?;
        Ok(proj
            .artifacts
            .values()
            .filter(|a| role.can_read_live() || a.snapshot_tag.is_some() || a.package_id.is_some())
            .filter(|a| snapshot_tag.is_none_or(|t| a.snapshot_tag.as_deref() == Some(t)))
            .cloned()
            .collect())
    }

    /// Fetches metadata for a single model artifact with RBAC enforcement.
    pub fn get_artifact(&self, project_id: &str, actor: &str, artifact_id: &str) -> Result<ModelArtifact, WorkshareError> {
        let proj = self.projects.get(project_id).ok_or_else(|| WorkshareError::ProjectNotFound(project_id.to_string()))?;
        let role = proj.require_role(actor, |_| true, "get model artifact")?;
        let art = proj.artifacts.get(artifact_id).ok_or_else(|| WorkshareError::NotFound(format!("artifact `{artifact_id}` not found")))?;
        if !role.can_read_live() && art.snapshot_tag.is_none() && art.package_id.is_none() {
            return Err(WorkshareError::Unauthorized { user: actor.to_string(), action: "read unpublished model artifact" });
        }
        Ok(art.clone())
    }

    /// Links another hosted project's published snapshot into `project_id` with a 3D shared-coordinate
    /// transform (`offset_m`, `rotation_deg`). Enforces `Editor`/`Admin` on host AND membership on source.
    pub fn link_model(
        &mut self,
        project_id: &str,
        actor: &str,
        input: LinkModelInput,
        now_s: u64,
    ) -> Result<LinkedModelRef, WorkshareError> {
        let discipline = check_clean_single_line("discipline", &input.discipline, 80)?;
        if input.source_project_id == project_id {
            return Err(WorkshareError::InvalidInput("cannot link a project to itself".to_string()));
        }
        if !input.offset_m.iter().all(|v| v.is_finite() && v.abs() <= MAX_LINK_OFFSET_M) {
            return Err(WorkshareError::InvalidInput(format!("offset_m components must be finite and within +/-{MAX_LINK_OFFSET_M}")));
        }
        if !input.rotation_deg.is_finite() || !(-360.0..=360.0).contains(&input.rotation_deg) {
            return Err(WorkshareError::InvalidInput("rotation_deg must be finite and in -360.0..=360.0".to_string()));
        }

        // Verify source project membership and snapshot before mutating host project.
        let (source_rev, source_sha) = {
            let src = self
                .projects
                .get(&input.source_project_id)
                .ok_or_else(|| WorkshareError::ProjectNotFound(input.source_project_id.clone()))?;
            src.require_role(actor, |_| true, "read source project published snapshot for linking")?;
            let snap = src
                .snapshots
                .get(&input.source_snapshot_tag)
                .ok_or_else(|| WorkshareError::SnapshotNotFound(input.source_snapshot_tag.clone()))?;
            (snap.revision, snap.sha256.clone())
        };

        let prev = self.projects.get(project_id).cloned();
        let link = {
            let proj = self.projects.get_mut(project_id).ok_or_else(|| WorkshareError::ProjectNotFound(project_id.to_string()))?;
            proj.require_role(actor, Role::can_edit, "link external project model")?;
            if proj
                .linked_models
                .values()
                .any(|l| l.source_project_id == input.source_project_id && l.discipline.eq_ignore_ascii_case(&discipline))
            {
                return Err(WorkshareError::Conflict(format!(
                    "project `{}` is already linked for discipline `{discipline}`",
                    input.source_project_id
                )));
            }
            let id = next_id(proj, "LNK");
            let link = LinkedModelRef {
                id: id.clone(),
                source_project_id: input.source_project_id,
                source_snapshot_tag: input.source_snapshot_tag,
                source_revision: source_rev,
                source_sha256: source_sha,
                discipline,
                offset_m: input.offset_m,
                rotation_deg: input.rotation_deg,
                linked_by: actor.to_string(),
                linked_at_s: now_s,
                last_synced_at_s: now_s,
            };
            let detail = format!("id={} source={} tag={}", link.id, link.source_project_id, link.source_snapshot_tag);
            proj.linked_models.insert(id, link.clone());
            append_audit_chain(proj, actor, "model_linked", detail, now_s);
            link
        };
        self.persist_or_rollback_project(project_id, prev)?;
        Ok(link)
    }

    /// Updates a linked model reference to a newer published snapshot on its source project.
    pub fn sync_linked_model(
        &mut self,
        project_id: &str,
        actor: &str,
        link_id: &str,
        new_snapshot_tag: &str,
        now_s: u64,
    ) -> Result<LinkedModelRef, WorkshareError> {
        let source_project_id = {
            let proj = self.projects.get(project_id).ok_or_else(|| WorkshareError::ProjectNotFound(project_id.to_string()))?;
            proj.require_role(actor, Role::can_edit, "sync linked project model")?;
            proj.linked_models
                .get(link_id)
                .ok_or_else(|| WorkshareError::NotFound(format!("linked model `{link_id}` not found")))?
                .source_project_id
                .clone()
        };
        let (source_rev, source_sha) = {
            let src = self.projects.get(&source_project_id).ok_or_else(|| WorkshareError::ProjectNotFound(source_project_id.clone()))?;
            src.require_role(actor, |_| true, "read source project published snapshot for sync")?;
            let snap = src.snapshots.get(new_snapshot_tag).ok_or_else(|| WorkshareError::SnapshotNotFound(new_snapshot_tag.to_string()))?;
            (snap.revision, snap.sha256.clone())
        };
        let prev = self.projects.get(project_id).cloned();
        let updated = {
            let proj = self.projects.get_mut(project_id).ok_or_else(|| WorkshareError::ProjectNotFound(project_id.to_string()))?;
            let link = proj
                .linked_models
                .get_mut(link_id)
                .ok_or_else(|| WorkshareError::NotFound(format!("linked model `{link_id}` not found")))?;
            link.source_snapshot_tag = new_snapshot_tag.to_string();
            link.source_revision = source_rev;
            link.source_sha256 = source_sha;
            link.last_synced_at_s = now_s;
            let cloned = link.clone();
            let detail = format!("id={} tag={} rev={}", cloned.id, cloned.source_snapshot_tag, cloned.source_revision);
            append_audit_chain(proj, actor, "model_link_synced", detail, now_s);
            cloned
        };
        self.persist_or_rollback_project(project_id, prev)?;
        Ok(updated)
    }

    /// Removes a linked model reference from `project_id`.
    pub fn unlink_model(&mut self, project_id: &str, actor: &str, link_id: &str, now_s: u64) -> Result<(), WorkshareError> {
        let prev = self.projects.get(project_id).cloned();
        {
            let proj = self.projects.get_mut(project_id).ok_or_else(|| WorkshareError::ProjectNotFound(project_id.to_string()))?;
            proj.require_role(actor, Role::can_edit, "unlink project model")?;
            if proj.linked_models.remove(link_id).is_none() {
                return Err(WorkshareError::NotFound(format!("linked model `{link_id}` not found")));
            }
            append_audit_chain(proj, actor, "model_unlinked", format!("id={link_id}"), now_s);
        }
        self.persist_or_rollback_project(project_id, prev)?;
        Ok(())
    }

    /// Lists all linked models for `project_id` (`Reviewer`/`Editor`/`Admin`).
    pub fn list_linked_models(&self, project_id: &str, actor: &str) -> Result<Vec<LinkedModelRef>, WorkshareError> {
        let proj = self.projects.get(project_id).ok_or_else(|| WorkshareError::ProjectNotFound(project_id.to_string()))?;
        proj.require_role(actor, Role::can_read_live, "list linked models")?;
        Ok(proj.linked_models.values().cloned().collect())
    }

    /// Runs a federated 3D AABB clash check between `project_id`'s live elements and the pinned
    /// published snapshot of `link_id`, transforming linked elements by `(rotation_deg, offset_m)`.
    pub fn run_federated_clash_check(
        &self,
        project_id: &str,
        actor: &str,
        link_id: &str,
        host_workset: Option<&str>,
        tolerance_m: f64,
    ) -> Result<Vec<ClashFinding>, WorkshareError> {
        if !tolerance_m.is_finite() || !(0.0..=MAX_CLASH_TOLERANCE_M).contains(&tolerance_m) {
            return Err(WorkshareError::InvalidInput(format!("tolerance_m must be finite and in 0.0..={MAX_CLASH_TOLERANCE_M}")));
        }
        let host = self.projects.get(project_id).ok_or_else(|| WorkshareError::ProjectNotFound(project_id.to_string()))?;
        host.require_role(actor, Role::can_read_live, "run federated clash check")?;
        if let Some(hw) = host_workset
            && !host.worksets.contains_key(hw)
        {
            return Err(WorkshareError::WorksetNotFound(hw.to_string()));
        }
        let link =
            host.linked_models.get(link_id).ok_or_else(|| WorkshareError::NotFound(format!("linked model `{link_id}` not found")))?;
        let src =
            self.projects.get(&link.source_project_id).ok_or_else(|| WorkshareError::ProjectNotFound(link.source_project_id.clone()))?;
        src.require_role(actor, |_| true, "read linked source project snapshot")?;
        let snap = src
            .snapshots
            .get(&link.source_snapshot_tag)
            .ok_or_else(|| WorkshareError::SnapshotNotFound(link.source_snapshot_tag.clone()))?;
        if snap.sha256 != link.source_sha256 {
            return Err(WorkshareError::Persistence(format!(
                "linked snapshot `{}` digest mismatch: expected {}, found {}",
                link.source_snapshot_tag, link.source_sha256, snap.sha256
            )));
        }

        let host_boxed: Vec<(&ElementRecord, [f64; 3], [f64; 3])> = host
            .elements
            .values()
            .filter(|e| host_workset.is_none_or(|hw| e.workset == hw))
            .filter_map(|e| extract_aabb(&e.properties).map(|(bmin, bmax)| (e, bmin, bmax)))
            .collect();
        let linked_boxed: Vec<(&ElementRecord, [f64; 3], [f64; 3])> = snap
            .elements
            .values()
            .filter_map(|e| {
                let (bmin, bmax) = extract_aabb(&e.properties)?;
                let (tmin, tmax) = transform_aabb_xy_z(bmin, bmax, link.offset_m, link.rotation_deg)?;
                Some((e, tmin, tmax))
            })
            .collect();
        if host_boxed.len().saturating_add(linked_boxed.len()) > MAX_CLASH_ELEMENTS {
            return Err(WorkshareError::InvalidInput(format!(
                "federated clash element count {} exceeds max limit {MAX_CLASH_ELEMENTS}",
                host_boxed.len().saturating_add(linked_boxed.len())
            )));
        }

        let half_tol = tolerance_m * 0.5;
        let mut findings = Vec::new();
        'outer: for &(he, hmin, hmax) in &host_boxed {
            for &(le, lmin, lmax) in &linked_boxed {
                let omin = [
                    (hmin[0] - half_tol).max(lmin[0] - half_tol),
                    (hmin[1] - half_tol).max(lmin[1] - half_tol),
                    (hmin[2] - half_tol).max(lmin[2] - half_tol),
                ];
                let omax = [
                    (hmax[0] + half_tol).min(lmax[0] + half_tol),
                    (hmax[1] + half_tol).min(lmax[1] + half_tol),
                    (hmax[2] + half_tol).min(lmax[2] + half_tol),
                ];
                let dx = omax[0] - omin[0];
                let dy = omax[1] - omin[1];
                let dz = omax[2] - omin[2];
                if dx > 1e-6 && dy > 1e-6 && dz > 1e-6 {
                    let vol = dx * dy * dz;
                    let centroid = [(omin[0] + omax[0]) * 0.5, (omin[1] + omax[1]) * 0.5, (omin[2] + omax[2]) * 0.5];
                    if !vol.is_finite() || !centroid.iter().all(|v| v.is_finite()) {
                        continue;
                    }
                    let linked_label = format!("link:{}:{}", link.source_project_id, le.id);
                    let fp = format!("{}::{}", he.id, linked_label);
                    findings.push(ClashFinding {
                        element_a: he.id.clone(),
                        workset_a: he.workset.clone(),
                        element_b: linked_label,
                        workset_b: format!("{} ({})", le.workset, link.discipline),
                        overlap_min_m: omin,
                        overlap_max_m: omax,
                        overlap_volume_m3: vol,
                        centroid_m: centroid,
                        fingerprint: fp,
                        issue_id: None,
                    });
                    if findings.len() >= MAX_CLASH_FINDINGS {
                        break 'outer;
                    }
                }
            }
        }
        Ok(findings)
    }

    /// Verifies the cryptographic SHA-256 hash chain over `proj.audit_chain` (fail-closed).
    pub fn verify_audit_chain(&self, project_id: &str, actor: &str) -> Result<AuditChainReport, WorkshareError> {
        let proj = self.projects.get(project_id).ok_or_else(|| WorkshareError::ProjectNotFound(project_id.to_string()))?;
        proj.require_role(actor, Role::can_read_live, "verify audit chain")?;
        let mut expected_prev = GENESIS_AUDIT_HASH.to_string();
        for (idx, entry) in proj.audit_chain.iter().enumerate() {
            let expected_seq = (idx as u64) + 1;
            if entry.seq != expected_seq {
                return Ok(AuditChainReport {
                    valid: false,
                    entry_count: proj.audit_chain.len(),
                    head_hash: expected_prev,
                    first_broken_seq: Some(expected_seq),
                    failure_reason: Some(format!("sequence mismatch: expected {expected_seq}, found {}", entry.seq)),
                });
            }
            if entry.prev_hash != expected_prev {
                return Ok(AuditChainReport {
                    valid: false,
                    entry_count: proj.audit_chain.len(),
                    head_hash: expected_prev,
                    first_broken_seq: Some(entry.seq),
                    failure_reason: Some("prev_hash link broken".to_string()),
                });
            }
            let recomputed =
                compute_audit_entry_hash(entry.seq, entry.timestamp_s, &entry.actor, &entry.action, &entry.detail, &entry.prev_hash);
            if recomputed != entry.entry_hash {
                return Ok(AuditChainReport {
                    valid: false,
                    entry_count: proj.audit_chain.len(),
                    head_hash: expected_prev,
                    first_broken_seq: Some(entry.seq),
                    failure_reason: Some("entry_hash tamper detected".to_string()),
                });
            }
            expected_prev = entry.entry_hash.clone();
        }
        Ok(AuditChainReport {
            valid: true,
            entry_count: proj.audit_chain.len(),
            head_hash: expected_prev,
            first_broken_seq: None,
            failure_reason: None,
        })
    }

    /// Lists the most recent `limit` (clamped 1..=500) hash-chained Phase 5 governance audit entries
    /// in chronological order (oldest-to-newest within the returned tail window).
    pub fn list_audit_chain(&self, project_id: &str, actor: &str, limit: usize) -> Result<Vec<AuditChainEntry>, WorkshareError> {
        let proj = self.projects.get(project_id).ok_or_else(|| WorkshareError::ProjectNotFound(project_id.to_string()))?;
        proj.require_role(actor, Role::can_read_live, "list audit chain")?;
        let cap = limit.clamp(1, 500);
        let skip = proj.audit_chain.len().saturating_sub(cap);
        Ok(proj.audit_chain.iter().skip(skip).cloned().collect())
    }

    /// Registers an SSRF-safe signed webhook subscription (`Admin` only; secret stored hashed only).
    pub fn create_webhook(
        &mut self,
        project_id: &str,
        actor: &str,
        input: CreateWebhookInput,
        now_s: u64,
    ) -> Result<WebhookSubscription, WorkshareError> {
        let clean_url = validate_webhook_url(&input.url, input.allow_loopback_http)?;
        if input.secret.len() < 16 {
            return Err(WorkshareError::InvalidInput("webhook secret must be at least 16 bytes".to_string()));
        }
        if input.events.is_empty() {
            return Err(WorkshareError::InvalidInput("webhook must subscribe to at least one event".to_string()));
        }
        let mut ev_set = BTreeSet::new();
        for ev in &input.events {
            let trimmed = ev.trim();
            if !ALLOWED_WEBHOOK_EVENTS.contains(&trimmed) {
                return Err(WorkshareError::InvalidInput(format!("unsupported webhook event `{trimmed}`")));
            }
            ev_set.insert(trimmed.to_string());
        }
        let secret_sha256 = sha256_hex(input.secret.as_bytes());
        let prev = self.projects.get(project_id).cloned();
        let sub = {
            let proj = self.projects.get_mut(project_id).ok_or_else(|| WorkshareError::ProjectNotFound(project_id.to_string()))?;
            proj.require_role(actor, Role::can_publish, "create webhook subscription")?;
            if proj.webhooks.len() >= MAX_WEBHOOKS_PER_PROJECT {
                return Err(WorkshareError::Conflict(format!("project reached max webhook limit ({MAX_WEBHOOKS_PER_PROJECT})")));
            }
            let id = next_id(proj, "WHK");
            let sub = WebhookSubscription {
                id: id.clone(),
                url: clean_url,
                events: ev_set.into_iter().collect(),
                secret_sha256,
                enabled: true,
                created_by: actor.to_string(),
                created_at_s: now_s,
            };
            let detail = format!("id={} url={}", sub.id, sub.url);
            proj.webhooks.insert(id, sub.clone());
            append_audit_chain(proj, actor, "webhook_created", detail, now_s);
            sub
        };
        self.persist_or_rollback_project(project_id, prev)?;
        Ok(sub)
    }

    /// Lists webhook subscriptions for a project (`Admin` only).
    pub fn list_webhooks(&self, project_id: &str, actor: &str) -> Result<Vec<WebhookSubscription>, WorkshareError> {
        let proj = self.projects.get(project_id).ok_or_else(|| WorkshareError::ProjectNotFound(project_id.to_string()))?;
        proj.require_role(actor, Role::can_publish, "list webhook subscriptions")?;
        Ok(proj.webhooks.values().cloned().collect())
    }

    /// Deletes a webhook subscription (`Admin` only).
    pub fn delete_webhook(&mut self, project_id: &str, actor: &str, webhook_id: &str, now_s: u64) -> Result<(), WorkshareError> {
        let prev = self.projects.get(project_id).cloned();
        {
            let proj = self.projects.get_mut(project_id).ok_or_else(|| WorkshareError::ProjectNotFound(project_id.to_string()))?;
            proj.require_role(actor, Role::can_publish, "delete webhook subscription")?;
            if proj.webhooks.remove(webhook_id).is_none() {
                return Err(WorkshareError::NotFound(format!("webhook `{webhook_id}` not found")));
            }
            append_audit_chain(proj, actor, "webhook_deleted", format!("id={webhook_id}"), now_s);
        }
        self.persist_or_rollback_project(project_id, prev)?;
        Ok(())
    }
}
