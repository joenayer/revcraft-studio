//! Phase 118: Bidirectional `.rvt` / `.ifc4` Round-Trip Fidelity Audit,
//! Chunked Streaming Large-File Import (up to 256 MiB), and Pre-Flight Interop Inspector.
//!
//! Grounded in `.agents/skills/openbim-interchange-qto`, `rvt-cleanroom-writer`,
//! `ifc-impl-reading-parsing`, and `ifc-core-validation`.

use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use revcraft_cloud_workshare::Role;
use revcraft_cloud_workshare::blob_store::sha256_hex;
use revcraft_rvt_writer::{CategoryId, METERS_PER_FOOT, RvtWriter};
use ring::digest::{Context, SHA256};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    ParsedImportBatch, StudioImportResponse, StudioState, is_3d_model_category, parse_ifc_for_studio, parse_rvt_for_studio,
    require_studio_role, unix_now_s,
};

/// Maximum assembled payload size for chunked streaming `.rvt`/`.ifc4` imports (256 MiB).
pub const MAX_STREAM_IMPORT_BYTES: usize = 256 * 1024 * 1024;
/// Maximum size of a single streaming chunk PUT request (16 MiB).
pub const MAX_STREAM_CHUNK_BYTES: usize = 16 * 1024 * 1024;
/// Maximum concurrent active streaming import sessions per Studio instance.
pub const MAX_ACTIVE_STREAM_SESSIONS: usize = 32;
/// Streaming session idle TTL in seconds (30 minutes).
pub const STREAM_SESSION_TTL_S: u64 = 1800;
/// Maximum inline IFC4 STEP text accepted by the pre-flight JSON inspector (4 MiB).
pub const MAX_PREFLIGHT_IFC_BYTES: usize = 4 * 1024 * 1024;

static STREAM_SEQ: AtomicU64 = AtomicU64::new(1);

fn hex_encode_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn validate_clean_filename(raw: &str, format: &str) -> Result<String, (StatusCode, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 128
        || trimmed.chars().any(char::is_control)
        || trimmed.contains("..")
        || trimmed.contains('/')
        || trimmed.contains('\\')
    {
        return Err((
            StatusCode::BAD_REQUEST,
            "invalid filename (must be 1..=128 printable chars without path separators or traversal)".to_string(),
        ));
    }
    let clean = trimmed;
    let lower = clean.to_ascii_lowercase();
    let expected_ext = if format == "ifc" { ".ifc" } else { ".rvt" };
    if !lower.ends_with(expected_ext) {
        return Err((StatusCode::BAD_REQUEST, format!("filename must end with '{expected_ext}' for format '{format}'")));
    }
    Ok(clean.to_string())
}

fn validate_sha256_hex_opt(raw: Option<&str>) -> Result<Option<String>, (StatusCode, String)> {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    if s.len() != 64 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err((StatusCode::BAD_REQUEST, "expected_sha256 must be a 64-character hex SHA-256 digest".to_string()));
    }
    Ok(Some(s.to_ascii_lowercase()))
}

static STREAM_COMMIT_SEMAPHORE: std::sync::OnceLock<tokio::sync::Semaphore> = std::sync::OnceLock::new();

fn stream_commit_semaphore() -> &'static tokio::sync::Semaphore {
    STREAM_COMMIT_SEMAPHORE.get_or_init(|| tokio::sync::Semaphore::new(2))
}

pub(crate) struct StreamImportSession {
    pub session_id: String,
    pub actor: String,
    pub format: String,
    pub mode: String,
    pub filename: String,
    pub expected_bytes: Option<u64>,
    pub expected_sha256: Option<String>,
    pub received_bytes: u64,
    pub chunk_count: u32,
    pub busy: bool,
    pub created_at_s: u64,
    pub updated_at_s: u64,
    pub temp_path: PathBuf,
    pub hasher: Context,
}

impl Drop for StreamImportSession {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.temp_path);
    }
}

impl StreamImportSession {
    fn summary_dto(&self) -> StreamSessionSummary {
        StreamSessionSummary {
            session_id: self.session_id.clone(),
            actor: self.actor.clone(),
            format: self.format.clone(),
            mode: self.mode.clone(),
            filename: self.filename.clone(),
            expected_bytes: self.expected_bytes,
            received_bytes: self.received_bytes,
            chunk_count: self.chunk_count,
            max_bytes: MAX_STREAM_IMPORT_BYTES as u64,
            max_chunk_bytes: MAX_STREAM_CHUNK_BYTES as u64,
            created_at_s: self.created_at_s,
            updated_at_s: self.updated_at_s,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StreamSessionSummary {
    pub session_id: String,
    pub actor: String,
    pub format: String,
    pub mode: String,
    pub filename: String,
    pub expected_bytes: Option<u64>,
    pub received_bytes: u64,
    pub chunk_count: u32,
    pub max_bytes: u64,
    pub max_chunk_bytes: u64,
    pub created_at_s: u64,
    pub updated_at_s: u64,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InitStreamImportRequest {
    pub format: String,
    #[serde(default = "default_merge_mode")]
    pub mode: String,
    pub filename: String,
    #[serde(default)]
    pub expected_bytes: Option<u64>,
    #[serde(default)]
    pub expected_sha256: Option<String>,
}

fn default_merge_mode() -> String {
    "merge".to_string()
}

#[derive(Debug, Deserialize)]
pub struct StreamChunkQuery {
    pub index: u32,
}

#[derive(Debug, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct CommitStreamImportRequest {
    #[serde(default)]
    pub expected_sha256: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StreamChunkResponse {
    pub session_id: String,
    pub chunk_index: u32,
    pub chunk_bytes: usize,
    pub received_bytes: u64,
    pub chunk_count: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StreamCommitResponse {
    pub session_id: String,
    pub sha256: String,
    pub total_bytes: u64,
    pub chunk_count: u32,
    pub import: StudioImportResponse,
}

fn purge_expired_sessions(sessions: &mut BTreeMap<String, StreamImportSession>, now: u64) {
    sessions.retain(|_, s| now.saturating_sub(s.updated_at_s) <= STREAM_SESSION_TTL_S);
}

pub(crate) fn init_stream_session_inner(
    state: &StudioState,
    actor: &str,
    req: InitStreamImportRequest,
) -> Result<StreamSessionSummary, (StatusCode, String)> {
    let fmt = req.format.trim().to_ascii_lowercase();
    if fmt != "ifc" && fmt != "rvt" {
        return Err((StatusCode::BAD_REQUEST, "format must be 'ifc' or 'rvt'".to_string()));
    }
    let mode = req.mode.trim().to_ascii_lowercase();
    if mode != "merge" && mode != "replace" {
        return Err((StatusCode::BAD_REQUEST, "mode must be 'merge' or 'replace'".to_string()));
    }
    let filename = validate_clean_filename(&req.filename, &fmt)?;
    if let Some(exp) = req.expected_bytes
        && (exp == 0 || exp > MAX_STREAM_IMPORT_BYTES as u64)
    {
        return Err((StatusCode::PAYLOAD_TOO_LARGE, format!("expected_bytes must be in 1..={MAX_STREAM_IMPORT_BYTES}")));
    }
    let expected_sha256 = validate_sha256_hex_opt(req.expected_sha256.as_deref())?;

    let now = unix_now_s();
    let seq = STREAM_SEQ.fetch_add(1, Ordering::Relaxed);
    let session_id = format!("stream-{now}-{seq}");
    let temp_path = std::env::temp_dir().join(format!("revcraft-{session_id}.part"));
    OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&temp_path)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("failed to allocate stream buffer: {e}")))?;

    let mut sessions = match state.stream_imports.write() {
        Ok(g) => g,
        Err(_) => {
            let _ = std::fs::remove_file(&temp_path);
            return Err((StatusCode::INTERNAL_SERVER_ERROR, "stream import lock poisoned".to_string()));
        }
    };
    purge_expired_sessions(&mut sessions, now);
    if sessions.len() >= MAX_ACTIVE_STREAM_SESSIONS {
        let _ = std::fs::remove_file(&temp_path);
        return Err((
            StatusCode::TOO_MANY_REQUESTS,
            format!("active streaming import session limit ({MAX_ACTIVE_STREAM_SESSIONS}) reached"),
        ));
    }

    let session = StreamImportSession {
        session_id: session_id.clone(),
        actor: actor.to_string(),
        format: fmt,
        mode,
        filename,
        expected_bytes: req.expected_bytes,
        expected_sha256,
        received_bytes: 0,
        chunk_count: 0,
        busy: false,
        created_at_s: now,
        updated_at_s: now,
        temp_path,
        hasher: Context::new(&SHA256),
    };
    let summary = session.summary_dto();
    sessions.insert(session_id, session);
    Ok(summary)
}

pub(crate) async fn api_stream_import_init(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<InitStreamImportRequest>,
) -> Result<(StatusCode, Json<StreamSessionSummary>), (StatusCode, String)> {
    let principal = require_studio_role(&state, &headers, Role::Editor)?;
    let state_clone = state.clone();
    let actor = principal.user.clone();
    let summary = tokio::task::spawn_blocking(move || init_stream_session_inner(&state_clone, &actor, req))
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("stream init worker failed: {e}")))??;
    Ok((StatusCode::CREATED, Json(summary)))
}

pub(crate) async fn api_stream_import_chunk(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(session_id): Path<String>,
    Query(q): Query<StreamChunkQuery>,
    body: Bytes,
) -> Result<Json<StreamChunkResponse>, (StatusCode, String)> {
    let principal = require_studio_role(&state, &headers, Role::Editor)?;
    if body.is_empty() {
        return Err((StatusCode::BAD_REQUEST, "stream chunk cannot be empty".to_string()));
    }
    if body.len() > MAX_STREAM_CHUNK_BYTES {
        return Err((StatusCode::PAYLOAD_TOO_LARGE, format!("chunk exceeds {MAX_STREAM_CHUNK_BYTES} bytes")));
    }

    let now = unix_now_s();
    let (temp_path, mut hasher, chunk_index, next_total) = {
        let mut sessions =
            state.stream_imports.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "stream import lock poisoned".to_string()))?;
        purge_expired_sessions(&mut sessions, now);
        let session = sessions
            .get_mut(&session_id)
            .ok_or_else(|| (StatusCode::NOT_FOUND, format!("streaming import session '{session_id}' not found")))?;
        if session.actor != principal.user {
            return Err((StatusCode::FORBIDDEN, "streaming import session belongs to another user".to_string()));
        }
        if session.busy {
            return Err((StatusCode::CONFLICT, "another chunk write is already in progress for this session".to_string()));
        }
        if q.index != session.chunk_count {
            return Err((StatusCode::CONFLICT, format!("expected chunk index {}, got {}", session.chunk_count, q.index)));
        }
        let next_total = session.received_bytes.saturating_add(body.len() as u64);
        if next_total > MAX_STREAM_IMPORT_BYTES as u64 {
            return Err((StatusCode::PAYLOAD_TOO_LARGE, format!("stream upload exceeds {MAX_STREAM_IMPORT_BYTES} bytes")));
        }
        if let Some(exp) = session.expected_bytes
            && next_total > exp
        {
            return Err((StatusCode::BAD_REQUEST, format!("stream upload ({next_total} B) exceeds declared expected_bytes ({exp} B)")));
        }
        session.busy = true;
        (session.temp_path.clone(), session.hasher.clone(), session.chunk_count, next_total)
    };

    let chunk_bytes = body.len();
    let write_res = tokio::task::spawn_blocking(move || -> Result<Context, (StatusCode, String)> {
        let mut file = OpenOptions::new()
            .append(true)
            .open(&temp_path)
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("failed to open stream buffer: {e}")))?;
        file.write_all(&body).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("failed to write stream chunk: {e}")))?;
        hasher.update(&body);
        Ok(hasher)
    })
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("stream chunk worker failed: {e}")));

    let mut sessions =
        state.stream_imports.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "stream import lock poisoned".to_string()))?;
    match write_res {
        Ok(Ok(updated_hasher)) => {
            let session = sessions
                .get_mut(&session_id)
                .ok_or_else(|| (StatusCode::NOT_FOUND, format!("streaming import session '{session_id}' not found")))?;
            session.hasher = updated_hasher;
            session.chunk_count = session.chunk_count.saturating_add(1);
            session.received_bytes = next_total;
            session.updated_at_s = unix_now_s();
            session.busy = false;
            Ok(Json(StreamChunkResponse {
                session_id: session.session_id.clone(),
                chunk_index,
                chunk_bytes,
                received_bytes: session.received_bytes,
                chunk_count: session.chunk_count,
            }))
        }
        Ok(Err(err)) | Err(err) => {
            if let Some(session) = sessions.get_mut(&session_id) {
                session.busy = false;
            }
            Err(err)
        }
    }
}

pub(crate) async fn api_stream_import_status(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(session_id): Path<String>,
) -> Result<Json<StreamSessionSummary>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let now = unix_now_s();
    let mut sessions =
        state.stream_imports.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "stream import lock poisoned".to_string()))?;
    purge_expired_sessions(&mut sessions, now);
    let session =
        sessions.get(&session_id).ok_or_else(|| (StatusCode::NOT_FOUND, format!("streaming import session '{session_id}' not found")))?;
    Ok(Json(session.summary_dto()))
}

pub(crate) async fn api_stream_import_abort(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(session_id): Path<String>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let principal = require_studio_role(&state, &headers, Role::Editor)?;
    let mut sessions =
        state.stream_imports.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "stream import lock poisoned".to_string()))?;
    let Some(existing) = sessions.get(&session_id) else {
        return Err((StatusCode::NOT_FOUND, format!("streaming import session '{session_id}' not found")));
    };
    if existing.actor != principal.user {
        return Err((StatusCode::FORBIDDEN, "streaming import session belongs to another user".to_string()));
    }
    if existing.busy {
        return Err((StatusCode::CONFLICT, "streaming import session has an active chunk write in progress".to_string()));
    }
    let removed = sessions.remove(&session_id);
    drop(removed);
    Ok(Json(json!({ "aborted": true, "session_id": session_id })))
}

pub(crate) async fn api_stream_import_commit(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(session_id): Path<String>,
    body: Option<Json<CommitStreamImportRequest>>,
) -> Result<Json<StreamCommitResponse>, (StatusCode, String)> {
    let principal = require_studio_role(&state, &headers, Role::Editor)?;
    let commit_req = body.map(|Json(v)| v).unwrap_or_default();
    let commit_sha_override = validate_sha256_hex_opt(commit_req.expected_sha256.as_deref())?;

    let session = {
        let mut sessions =
            state.stream_imports.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "stream import lock poisoned".to_string()))?;
        let Some(existing) = sessions.get(&session_id) else {
            return Err((StatusCode::NOT_FOUND, format!("streaming import session '{session_id}' not found")));
        };
        if existing.actor != principal.user {
            return Err((StatusCode::FORBIDDEN, "streaming import session belongs to another user".to_string()));
        }
        if existing.busy {
            return Err((StatusCode::CONFLICT, "streaming import session has an active chunk write in progress".to_string()));
        }
        sessions.remove(&session_id).ok_or_else(|| (StatusCode::NOT_FOUND, "session disappeared".to_string()))?
    };

    if session.received_bytes == 0 {
        return Err((StatusCode::BAD_REQUEST, "cannot commit an empty streaming import session".to_string()));
    }
    if let Some(exp) = session.expected_bytes
        && session.received_bytes != exp
    {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("stream byte count mismatch: received {} B, expected {exp} B", session.received_bytes),
        ));
    }
    let actual_sha = hex_encode_lower(session.hasher.clone().finish().as_ref());
    let expected_sha = commit_sha_override.or_else(|| session.expected_sha256.clone());
    if let Some(exp_sha) = expected_sha
        && exp_sha != actual_sha
    {
        return Err((StatusCode::BAD_REQUEST, format!("stream SHA-256 mismatch: expected {exp_sha}, got {actual_sha}")));
    }

    let state_clone = state.clone();
    let actor = principal.user.clone();
    let total_bytes = session.received_bytes;
    let chunk_count = session.chunk_count;
    let sid = session.session_id.clone();

    let _permit = stream_commit_semaphore()
        .acquire()
        .await
        .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "stream commit semaphore closed".to_string()))?;

    let import = tokio::task::spawn_blocking(move || {
        let bytes = std::fs::read(&session.temp_path)
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("failed to read stream buffer: {e}")))?;
        let res = state_clone.import_file_bytes_with_limit(
            &session.format,
            &session.mode,
            &session.filename,
            &actor,
            &bytes,
            MAX_STREAM_IMPORT_BYTES,
        );
        drop(session);
        res
    })
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("streaming import worker failed: {e}")))??;

    Ok(Json(StreamCommitResponse { session_id: sid, sha256: actual_sha, total_bytes, chunk_count, import }))
}

pub(crate) async fn api_list_stream_sessions(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let now = unix_now_s();
    let mut sessions =
        state.stream_imports.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "stream import lock poisoned".to_string()))?;
    purge_expired_sessions(&mut sessions, now);
    let list: Vec<StreamSessionSummary> = sessions.values().map(StreamImportSession::summary_dto).collect();
    Ok(Json(json!({
        "max_stream_bytes": MAX_STREAM_IMPORT_BYTES,
        "max_chunk_bytes": MAX_STREAM_CHUNK_BYTES,
        "max_active_sessions": MAX_ACTIVE_STREAM_SESSIONS,
        "active_count": list.len(),
        "sessions": list,
    })))
}

// ---------------------------------------------------------------------------
// Bidirectional Round-Trip Fidelity Audit (`POST /api/studio/interop/roundtrip-audit`)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoundtripAuditRequest {
    #[serde(default = "default_both_format")]
    pub format: String,
    #[serde(default = "default_revit_release")]
    pub revit_release: u16,
}

fn default_both_format() -> String {
    "both".to_string()
}

fn default_revit_release() -> u16 {
    2026
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FormatRoundtripReport {
    pub format: String,
    pub schema: String,
    pub artifact_bytes: usize,
    pub artifact_sha256: String,
    pub source_element_count: usize,
    pub roundtripped_element_count: usize,
    pub element_count_delta: i64,
    pub max_bbox_drift_mm: f64,
    pub max_yaw_drift_deg: f64,
    pub max_slope_drift_deg: f64,
    pub materials_preserved: usize,
    pub materials_total: usize,
    pub lossless: bool,
    pub fidelity_score_pct: f64,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoundtripAuditResponse {
    pub format: String,
    pub revit_release: u16,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rvt: Option<FormatRoundtripReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ifc4: Option<FormatRoundtripReport>,
}

struct SourceElemSnap {
    cat: CategoryId,
    min_m: [f64; 3],
    max_m: [f64; 3],
    yaw_rad: f64,
    slope_deg: f64,
    material_name: String,
}

fn snapshot_source_elements(w: &RvtWriter, cat_yaw: &BTreeMap<u32, f64>) -> Vec<SourceElemSnap> {
    let tf_map: BTreeMap<u32, &revcraft_rvt_writer::ElementTransformRecord> =
        w.element_transforms.iter().map(|t| (t.element_id, t)).collect();
    let mut out = Vec::new();
    for e in w.elements.iter().filter(|e| e.placed && is_3d_model_category(e.category)) {
        let tf = tf_map.get(&e.id).copied();
        let (min_m, max_m) = if let Some(t) = tf {
            (t.bbox_min_m, t.bbox_max_m)
        } else {
            (
                [e.bbox.min[0] * METERS_PER_FOOT, e.bbox.min[1] * METERS_PER_FOOT, e.bbox.min[2] * METERS_PER_FOOT],
                [e.bbox.max[0] * METERS_PER_FOOT, e.bbox.max[1] * METERS_PER_FOOT, e.bbox.max[2] * METERS_PER_FOOT],
            )
        };
        let yaw_rad = tf.map(|t| t.yaw_rad).or_else(|| cat_yaw.get(&e.id).copied()).unwrap_or(0.0);
        let slope_deg = tf.map(|t| t.slope_deg).unwrap_or(0.0);
        let material_name = tf.map(|t| t.material_name.clone()).unwrap_or_default();
        out.push(SourceElemSnap { cat: e.category, min_m, max_m, yaw_rad, slope_deg, material_name });
    }
    out
}

fn angular_diff_deg(a_rad: f64, b_rad: f64) -> f64 {
    let mut d = (a_rad - b_rad).to_degrees() % 360.0;
    if d > 180.0 {
        d -= 360.0;
    } else if d < -180.0 {
        d += 360.0;
    }
    d.abs()
}

fn evaluate_roundtrip_batch(
    format: &str,
    artifact_bytes: &[u8],
    source: &[SourceElemSnap],
    batch: ParsedImportBatch,
) -> FormatRoundtripReport {
    let sha = sha256_hex(artifact_bytes);
    let mut used_src = vec![false; source.len()];
    let mut used_rt = vec![false; batch.elements.len()];
    let mut max_bbox_drift_mm = 0.0_f64;
    let mut max_yaw_drift_deg = 0.0_f64;
    let mut max_slope_drift_deg = 0.0_f64;
    let mut has_non_finite = false;
    let mut materials_total = 0usize;
    let mut materials_preserved = 0usize;
    let mut matched = 0usize;
    let mut drift_details = Vec::new();

    for s in source {
        if !s.material_name.is_empty() {
            materials_total += 1;
        }
    }

    // Global closest-pair matching within each category so an earlier element cannot
    // steal a closer round-tripped copy of a later sibling element.
    struct CandidatePair {
        drift_mm: f64,
        yaw_d: f64,
        slope_d: f64,
        mat_ok: bool,
        s_idx: usize,
        rt_idx: usize,
    }
    let mut pairs: Vec<CandidatePair> = Vec::new();
    for (s_idx, s) in source.iter().enumerate() {
        for (rt_idx, item) in batch.elements.iter().enumerate() {
            if item.cat != s.cat {
                continue;
            }
            let r_min = item.tf.as_ref().map(|t| t.bbox_min_m).unwrap_or([
                item.bbox.min[0] * METERS_PER_FOOT,
                item.bbox.min[1] * METERS_PER_FOOT,
                item.bbox.min[2] * METERS_PER_FOOT,
            ]);
            let r_max = item.tf.as_ref().map(|t| t.bbox_max_m).unwrap_or([
                item.bbox.max[0] * METERS_PER_FOOT,
                item.bbox.max[1] * METERS_PER_FOOT,
                item.bbox.max[2] * METERS_PER_FOOT,
            ]);
            let mut drift_m = 0.0_f64;
            let mut pair_non_finite = false;
            for k in 0..3 {
                let d_min = (r_min[k] - s.min_m[k]).abs();
                let d_max = (r_max[k] - s.max_m[k]).abs();
                if !d_min.is_finite() || !d_max.is_finite() {
                    pair_non_finite = true;
                } else {
                    drift_m = drift_m.max(d_min).max(d_max);
                }
            }
            let drift_mm = if pair_non_finite { f64::INFINITY } else { drift_m * 1000.0 };
            let r_yaw = item.tf.as_ref().map(|t| t.yaw_rad).unwrap_or(0.0);
            let r_slope = item.tf.as_ref().map(|t| t.slope_deg).unwrap_or(0.0);
            let yaw_d = angular_diff_deg(s.yaw_rad, r_yaw);
            let slope_d = (s.slope_deg - r_slope).abs();
            let mat_ok =
                !s.material_name.is_empty() && item.tf.as_ref().is_some_and(|t| t.material_name.eq_ignore_ascii_case(&s.material_name));
            pairs.push(CandidatePair { drift_mm, yaw_d, slope_d, mat_ok, s_idx, rt_idx });
        }
    }
    pairs.sort_by(|a, b| a.drift_mm.total_cmp(&b.drift_mm));

    for pair in pairs {
        if used_src[pair.s_idx] || used_rt[pair.rt_idx] {
            continue;
        }
        used_src[pair.s_idx] = true;
        used_rt[pair.rt_idx] = true;
        matched += 1;
        let s = &source[pair.s_idx];
        let item = &batch.elements[pair.rt_idx];
        if !pair.drift_mm.is_finite() || !pair.yaw_d.is_finite() || !pair.slope_d.is_finite() {
            has_non_finite = true;
            if drift_details.len() < 5 {
                drift_details.push(format!("{:?} non-finite round-trip drift detected", s.cat));
            }
        } else {
            if pair.drift_mm > 1.0 && drift_details.len() < 5 {
                let r_min = item.tf.as_ref().map(|t| t.bbox_min_m).unwrap_or([
                    item.bbox.min[0] * METERS_PER_FOOT,
                    item.bbox.min[1] * METERS_PER_FOOT,
                    item.bbox.min[2] * METERS_PER_FOOT,
                ]);
                let r_max = item.tf.as_ref().map(|t| t.bbox_max_m).unwrap_or([
                    item.bbox.max[0] * METERS_PER_FOOT,
                    item.bbox.max[1] * METERS_PER_FOOT,
                    item.bbox.max[2] * METERS_PER_FOOT,
                ]);
                drift_details.push(format!(
                    "{:?} src=({:.3},{:.3},{:.3})..({:.3},{:.3},{:.3}) rt=({:.3},{:.3},{:.3})..({:.3},{:.3},{:.3}) drift={:.1}mm",
                    s.cat,
                    s.min_m[0],
                    s.min_m[1],
                    s.min_m[2],
                    s.max_m[0],
                    s.max_m[1],
                    s.max_m[2],
                    r_min[0],
                    r_min[1],
                    r_min[2],
                    r_max[0],
                    r_max[1],
                    r_max[2],
                    pair.drift_mm
                ));
            }
            max_bbox_drift_mm = max_bbox_drift_mm.max(pair.drift_mm);
            max_yaw_drift_deg = max_yaw_drift_deg.max(pair.yaw_d);
            max_slope_drift_deg = max_slope_drift_deg.max(pair.slope_d);
        }
        if pair.mat_ok {
            materials_preserved += 1;
        }
    }

    let source_n = source.len();
    let rt_n = batch.elements.len();
    let delta = rt_n as i64 - source_n as i64;
    let count_score = if source_n == 0 {
        100.0
    } else {
        (matched as f64 / source_n as f64) * 100.0 - ((delta.unsigned_abs() as f64 / source_n as f64) * 20.0).min(20.0)
    };
    let geom_penalty = if has_non_finite {
        45.0
    } else {
        (max_bbox_drift_mm * 0.25).min(20.0) + (max_yaw_drift_deg * 0.5).min(15.0) + (max_slope_drift_deg * 0.5).min(10.0)
    };
    let mat_penalty = if materials_total == 0 { 0.0 } else { (1.0 - (materials_preserved as f64 / materials_total as f64)) * 10.0 };
    let fidelity_score_pct = (count_score - geom_penalty - mat_penalty).clamp(0.0, 100.0);
    let lossless = !has_non_finite
        && delta == 0
        && matched == source_n
        && max_bbox_drift_mm <= 1.0
        && max_yaw_drift_deg <= 0.05
        && max_slope_drift_deg <= 0.05
        && materials_preserved == materials_total;

    let mut warnings = batch.notes.into_iter().take(20).collect::<Vec<_>>();
    if delta != 0 {
        warnings.push(format!("element count delta: {delta}"));
    }
    if has_non_finite {
        warnings.push("non-finite geometry drift detected during round-trip comparison".to_string());
    }
    if max_bbox_drift_mm > 1.0 || has_non_finite {
        if max_bbox_drift_mm > 1.0 {
            warnings.push(format!("max bounding-box drift {max_bbox_drift_mm:.2} mm exceeds 1.0 mm tolerance"));
        }
        warnings.extend(drift_details);
    }

    FormatRoundtripReport {
        format: format.to_string(),
        schema: batch.schema,
        artifact_bytes: artifact_bytes.len(),
        artifact_sha256: sha,
        source_element_count: source_n,
        roundtripped_element_count: rt_n,
        element_count_delta: delta,
        max_bbox_drift_mm: (max_bbox_drift_mm * 1000.0).round() / 1000.0,
        max_yaw_drift_deg: (max_yaw_drift_deg * 1000.0).round() / 1000.0,
        max_slope_drift_deg: (max_slope_drift_deg * 1000.0).round() / 1000.0,
        materials_preserved,
        materials_total,
        lossless,
        fidelity_score_pct: (fidelity_score_pct * 100.0).round() / 100.0,
        warnings,
    }
}

pub(crate) fn run_roundtrip_audit_inner(
    state: &StudioState,
    req: RoundtripAuditRequest,
) -> Result<RoundtripAuditResponse, (StatusCode, String)> {
    let fmt = req.format.trim().to_ascii_lowercase();
    if fmt != "rvt" && fmt != "ifc4" && fmt != "both" {
        return Err((StatusCode::BAD_REQUEST, "format must be 'rvt', 'ifc4', or 'both'".to_string()));
    }
    if !(2023..=2026).contains(&req.revit_release) {
        return Err((StatusCode::BAD_REQUEST, "revit_release must be in 2023..=2026".to_string()));
    }

    let (source, rvt_bytes_opt, ifc_bytes_opt) = {
        let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
        let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
        let cat_yaw: BTreeMap<u32, f64> = cat.element_meta.iter().filter_map(|(&id, m)| m.yaw_rad.map(|y| (id, y))).collect();
        let source = snapshot_source_elements(&w, &cat_yaw);

        let rvt_bytes_opt = if fmt == "rvt" || fmt == "both" {
            let mut w_clone = w.clone();
            w_clone.info.release = u32::from(req.revit_release);
            Some(w_clone.to_bytes().map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("RVT export failed: {e}")))?)
        } else {
            None
        };
        let ifc_bytes_opt = if fmt == "ifc4" || fmt == "both" {
            Some(
                w.export_ifc4()
                    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("IFC4 export failed: {e}")))?
                    .step_text
                    .into_bytes(),
            )
        } else {
            None
        };
        (source, rvt_bytes_opt, ifc_bytes_opt)
    };

    let rvt = if let Some(bytes) = rvt_bytes_opt {
        let parsed = parse_rvt_for_studio(&bytes, "roundtrip_audit.rvt")?;
        Some(evaluate_roundtrip_batch("rvt", &bytes, &source, parsed))
    } else {
        None
    };

    let ifc4 = if let Some(bytes) = ifc_bytes_opt {
        let parsed = parse_ifc_for_studio(&bytes, "roundtrip_audit.ifc")?;
        Some(evaluate_roundtrip_batch("ifc4", &bytes, &source, parsed))
    } else {
        None
    };

    Ok(RoundtripAuditResponse { format: fmt, revit_release: req.revit_release, rvt, ifc4 })
}

pub(crate) async fn api_roundtrip_fidelity_audit(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<RoundtripAuditRequest>,
) -> Result<Json<RoundtripAuditResponse>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let state_clone = state.clone();
    let report = tokio::task::spawn_blocking(move || run_roundtrip_audit_inner(&state_clone, req))
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("roundtrip audit worker failed: {e}")))??;
    Ok(Json(report))
}

// ---------------------------------------------------------------------------
// Pre-Flight IFC4 Interop Inspector (`POST /api/studio/interop/inspect-ifc4`)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InspectIfc4Request {
    #[serde(default = "default_inspect_filename")]
    pub filename: String,
    #[serde(default)]
    pub ifc_step: Option<String>,
    #[serde(default)]
    pub source: Option<String>,
}

fn default_inspect_filename() -> String {
    "inspect.ifc".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InteropPreflightReport {
    pub filename: String,
    pub schema: String,
    pub payload_bytes: usize,
    pub payload_sha256: String,
    pub has_revcraft_pset: bool,
    pub total_elements: usize,
    pub rotated_elements: usize,
    pub sloped_elements: usize,
    pub levels_detected: usize,
    pub level_names: Vec<String>,
    pub hosted_openings_detected: usize,
    pub categories: BTreeMap<String, usize>,
    pub notes_count: usize,
    pub notes: Vec<String>,
}

pub(crate) fn inspect_ifc4_preflight_inner(
    state: &StudioState,
    req: InspectIfc4Request,
) -> Result<InteropPreflightReport, (StatusCode, String)> {
    let (filename, bytes) = if req.source.as_deref() == Some("active_scene") || req.ifc_step.is_none() {
        let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
        let step = w.export_ifc4().map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("IFC4 export failed: {e}")))?;
        ("active_scene.ifc".to_string(), step.step_text.into_bytes())
    } else {
        let step = req.ifc_step.unwrap_or_default();
        if step.is_empty() || step.len() > MAX_PREFLIGHT_IFC_BYTES {
            return Err((StatusCode::BAD_REQUEST, format!("ifc_step must be 1..={MAX_PREFLIGHT_IFC_BYTES} bytes")));
        }
        let clean = validate_clean_filename(&req.filename, "ifc")?;
        (clean, step.into_bytes())
    };

    let text = std::str::from_utf8(&bytes).map_err(|_| (StatusCode::BAD_REQUEST, "IFC payload must be UTF-8".to_string()))?;
    let has_revcraft_pset = text.contains("Pset_RevCraftGeometry");
    let sha = sha256_hex(&bytes);
    let parsed = parse_ifc_for_studio(&bytes, &filename)?;

    let mut categories: BTreeMap<String, usize> = BTreeMap::new();
    let mut rotated_elements = 0usize;
    let mut sloped_elements = 0usize;
    let mut hosted_openings_detected = 0usize;
    let mut level_set: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for lvl in &parsed.levels {
        level_set.insert(lvl.name.clone());
    }
    for el in &parsed.elements {
        *categories.entry(format!("{:?}", el.cat)).or_insert(0) += 1;
        if el.tf.as_ref().is_some_and(|t| t.yaw_rad.abs() > 1e-3) {
            rotated_elements += 1;
        }
        if el.tf.as_ref().is_some_and(|t| t.slope_deg.abs() > 1e-2) {
            sloped_elements += 1;
        }
        if el.host_wall_guid.is_some() {
            hosted_openings_detected += 1;
        }
        if let Some(ln) = &el.level_name {
            level_set.insert(ln.clone());
        }
    }

    let level_names: Vec<String> = level_set.into_iter().collect();
    let notes_count = parsed.notes.len();
    Ok(InteropPreflightReport {
        filename,
        schema: parsed.schema,
        payload_bytes: bytes.len(),
        payload_sha256: sha,
        has_revcraft_pset,
        total_elements: parsed.elements.len(),
        rotated_elements,
        sloped_elements,
        levels_detected: level_names.len(),
        level_names,
        hosted_openings_detected,
        categories,
        notes_count,
        notes: parsed.notes.into_iter().take(20).collect(),
    })
}

pub(crate) async fn api_inspect_ifc4_preflight(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<InspectIfc4Request>,
) -> Result<Json<InteropPreflightReport>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let state_clone = state.clone();
    let report = tokio::task::spawn_blocking(move || inspect_ifc4_preflight_inner(&state_clone, req))
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("preflight inspector worker failed: {e}")))??;
    Ok(Json(report))
}

// ---------------------------------------------------------------------------
// MCP Tool Dispatchers (#355, #356, #357)
// ---------------------------------------------------------------------------

pub(crate) fn mcp_audit_roundtrip_fidelity(state: &StudioState, _role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let req: RoundtripAuditRequest =
        serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid roundtrip audit arguments: {e}")))?;
    let report = run_roundtrip_audit_inner(state, req)?;
    serde_json::to_value(report).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct McpManageStreamArgs {
    action: String,
    #[serde(default)]
    session_id: Option<String>,
    #[serde(default)]
    format: Option<String>,
    #[serde(default)]
    mode: Option<String>,
    #[serde(default)]
    filename: Option<String>,
    #[serde(default)]
    expected_bytes: Option<u64>,
    #[serde(default)]
    expected_sha256: Option<String>,
}

pub(crate) fn mcp_manage_streaming_import(
    state: &StudioState,
    role: Role,
    actor: &str,
    args: Value,
) -> Result<Value, (StatusCode, String)> {
    let parsed: McpManageStreamArgs =
        serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid streaming import arguments: {e}")))?;
    match parsed.action.as_str() {
        "list" | "summary" => {
            let now = unix_now_s();
            let mut sessions =
                state.stream_imports.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "stream import lock poisoned".to_string()))?;
            purge_expired_sessions(&mut sessions, now);
            let list: Vec<StreamSessionSummary> = sessions.values().map(StreamImportSession::summary_dto).collect();
            Ok(json!({
                "max_stream_bytes": MAX_STREAM_IMPORT_BYTES,
                "max_chunk_bytes": MAX_STREAM_CHUNK_BYTES,
                "max_active_sessions": MAX_ACTIVE_STREAM_SESSIONS,
                "active_count": list.len(),
                "sessions": list,
            }))
        }
        "status" => {
            let sid = parsed.session_id.ok_or_else(|| (StatusCode::BAD_REQUEST, "session_id is required".to_string()))?;
            let now = unix_now_s();
            let mut sessions =
                state.stream_imports.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "stream import lock poisoned".to_string()))?;
            purge_expired_sessions(&mut sessions, now);
            let s = sessions.get(&sid).ok_or_else(|| (StatusCode::NOT_FOUND, format!("session '{sid}' not found")))?;
            serde_json::to_value(s.summary_dto()).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        }
        "init" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "Editor or Admin role required to initialize streaming import".to_string()));
            }
            let req = InitStreamImportRequest {
                format: parsed.format.ok_or_else(|| (StatusCode::BAD_REQUEST, "format is required".to_string()))?,
                mode: parsed.mode.unwrap_or_else(default_merge_mode),
                filename: parsed.filename.ok_or_else(|| (StatusCode::BAD_REQUEST, "filename is required".to_string()))?,
                expected_bytes: parsed.expected_bytes,
                expected_sha256: parsed.expected_sha256,
            };
            let summary = init_stream_session_inner(state, actor, req)?;
            serde_json::to_value(summary).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        }
        "abort" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "Editor or Admin role required to abort streaming import".to_string()));
            }
            let sid = parsed.session_id.ok_or_else(|| (StatusCode::BAD_REQUEST, "session_id is required".to_string()))?;
            let mut sessions =
                state.stream_imports.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "stream import lock poisoned".to_string()))?;
            let Some(existing) = sessions.get(&sid) else {
                return Err((StatusCode::NOT_FOUND, format!("session '{sid}' not found")));
            };
            if existing.actor != actor && role != Role::Admin {
                return Err((StatusCode::FORBIDDEN, "streaming import session belongs to another user".to_string()));
            }
            if existing.busy {
                return Err((StatusCode::CONFLICT, "streaming import session has an active chunk write in progress".to_string()));
            }
            let _ = sessions.remove(&sid);
            Ok(json!({ "aborted": true, "session_id": sid }))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{other}' (expected list|summary|status|init|abort)"))),
    }
}

pub(crate) fn mcp_inspect_interop_package(state: &StudioState, _role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let req: InspectIfc4Request =
        serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid inspect interop arguments: {e}")))?;
    let report = inspect_ifc4_preflight_inner(state, req)?;
    serde_json::to_value(report).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phase118_unit_filename_sha_and_angular_diff_bounds() {
        assert!(validate_clean_filename("tower.ifc", "ifc").is_ok());
        assert!(validate_clean_filename("../evil.ifc", "ifc").is_err());
        assert!(validate_clean_filename("model.rvt", "ifc").is_err());
        assert!(validate_sha256_hex_opt(Some(&"a".repeat(64))).is_ok());
        assert!(validate_sha256_hex_opt(Some("not-a-sha")).is_err());
        assert!((angular_diff_deg(0.0, std::f64::consts::TAU) - 0.0).abs() < 1e-9);
        assert!((angular_diff_deg(0.0, std::f64::consts::FRAC_PI_4) - 45.0).abs() < 1e-6);
    }
}
