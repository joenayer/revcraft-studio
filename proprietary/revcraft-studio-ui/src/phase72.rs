//! Phase 72 — Revit Vertical Circulation & Egress Suite:
//! 1. Stairs (`ST`, `GET/POST/DELETE /api/studio/circulation/stairs`, MCP `#217 revcraft_manage_stairs`)
//! 2. Accessibility Ramps (`RP`, `GET/POST/DELETE /api/studio/circulation/ramps`, MCP `#218 revcraft_manage_ramps`)
//! 3. Railings & Guardrails (`RL`, `GET/POST/DELETE /api/studio/circulation/railings`, MCP `#219 revcraft_manage_railings`)

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use revcraft_cloud_workshare::Role;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{StudioCommand, StudioState, require_studio_role};

pub const MAX_STAIRS: usize = 512;
pub const MAX_RAMPS: usize = 512;
pub const MAX_RAILINGS: usize = 512;

const MAX_SHORT_TEXT_LEN: usize = 128;
const MIN_LEVEL_M: f64 = -50.0;
const MAX_LEVEL_M: f64 = 500.0;
const MIN_STAIR_RISE_M: f64 = 0.30;
const MAX_STAIR_RISE_M: f64 = 50.0;
const MIN_STAIR_WIDTH_M: f64 = 0.80;
const MAX_STAIR_WIDTH_M: f64 = 10.0;
const MIN_RISERS: u32 = 2;
const MAX_RISERS: u32 = 200;
const MIN_TREAD_M: f64 = 0.20;
const MAX_TREAD_M: f64 = 1.0;

const MIN_RAMP_RISE_M: f64 = 0.05;
const MAX_RAMP_RISE_M: f64 = 20.0;
const MIN_RAMP_RUN_M: f64 = 0.50;
const MAX_RAMP_RUN_M: f64 = 300.0;
const MIN_RAMP_WIDTH_M: f64 = 0.90;
const MAX_RAMP_WIDTH_M: f64 = 10.0;

const MIN_RAILING_HEIGHT_M: f64 = 0.75;
const MAX_RAILING_HEIGHT_M: f64 = 2.50;
const MIN_RAILING_LENGTH_M: f64 = 0.10;
const MAX_RAILING_LENGTH_M: f64 = 500.0;
const MIN_POST_SPACING_M: f64 = 0.20;
const MAX_POST_SPACING_M: f64 = 5.0;

fn default_stair_kind() -> String {
    "straight".to_string()
}

fn default_ramp_kind() -> String {
    "straight".to_string()
}

fn default_railing_kind() -> String {
    "guardrail".to_string()
}

fn default_material() -> String {
    "Cast-in-Place Concrete".to_string()
}

fn default_railing_material() -> String {
    "Brushed Stainless Steel".to_string()
}

fn validate_short_text(field: &str, raw: &str, min_len: usize, max_len: usize) -> Result<String, (StatusCode, String)> {
    let trimmed = raw.trim();
    if trimmed.chars().any(char::is_control) {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must not contain control characters")));
    }
    let len = trimmed.chars().count();
    if len < min_len || len > max_len {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must be between {min_len} and {max_len} characters")));
    }
    Ok(trimmed.to_string())
}

fn validate_finite_range(field: &str, v: f64, min: f64, max: f64) -> Result<f64, (StatusCode, String)> {
    if !v.is_finite() || v < min || v > max {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must be a finite number in [{min}, {max}]")));
    }
    Ok(v)
}

fn normalize_stair_kind(raw: &str) -> Result<String, (StatusCode, String)> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "straight" => Ok("straight".to_string()),
        "l_shaped" => Ok("l_shaped".to_string()),
        "u_shaped" => Ok("u_shaped".to_string()),
        "spiral" => Ok("spiral".to_string()),
        _ => Err((StatusCode::BAD_REQUEST, "stair_kind must be one of straight, l_shaped, u_shaped, spiral".to_string())),
    }
}

fn normalize_ramp_kind(raw: &str) -> Result<String, (StatusCode, String)> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "straight" => Ok("straight".to_string()),
        "switchback" => Ok("switchback".to_string()),
        "curved" => Ok("curved".to_string()),
        _ => Err((StatusCode::BAD_REQUEST, "ramp_kind must be one of straight, switchback, curved".to_string())),
    }
}

fn normalize_railing_kind(raw: &str) -> Result<String, (StatusCode, String)> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "guardrail" => Ok("guardrail".to_string()),
        "handrail" => Ok("handrail".to_string()),
        "glass_balustrade" => Ok("glass_balustrade".to_string()),
        "pipe_rail" => Ok("pipe_rail".to_string()),
        _ => Err((StatusCode::BAD_REQUEST, "railing_kind must be one of guardrail, handrail, glass_balustrade, pipe_rail".to_string())),
    }
}

// ---------------------------------------------------------------------------
// 1. Stairs (ST)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StairRecord {
    pub id: u32,
    pub name: String,
    pub stair_kind: String,
    pub base_level_m: f64,
    pub top_level_m: f64,
    pub total_rise_m: f64,
    pub run_width_m: f64,
    pub riser_count: u32,
    pub actual_riser_height_m: f64,
    pub tread_depth_m: f64,
    pub total_run_length_m: f64,
    pub blondel_2r_plus_t_m: f64,
    pub code_compliant: bool,
    pub material: String,
    pub locked: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StairCreateRequest {
    pub name: String,
    #[serde(default = "default_stair_kind")]
    pub stair_kind: String,
    pub base_level_m: f64,
    pub top_level_m: f64,
    pub run_width_m: f64,
    pub riser_count: u32,
    pub tread_depth_m: f64,
    #[serde(default = "default_material")]
    pub material: String,
    #[serde(default)]
    pub locked: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct StairListResponse {
    pub stairs: Vec<StairRecord>,
    pub total_stairs: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct StairCreateResponse {
    pub stair: StairRecord,
    pub total_stairs: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct StairDeleteResponse {
    pub deleted_stair_id: u32,
    pub pruned_railings: usize,
    pub total_stairs: usize,
}

pub(crate) fn list_stairs_inner(state: &StudioState) -> Result<StairListResponse, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    Ok(StairListResponse { stairs: cat.circulation_stairs.clone(), total_stairs: cat.circulation_stairs.len() })
}

pub(crate) fn create_stair_inner(
    state: &StudioState,
    actor: &str,
    req: StairCreateRequest,
) -> Result<StairCreateResponse, (StatusCode, String)> {
    let name = validate_short_text("name", &req.name, 1, MAX_SHORT_TEXT_LEN)?;
    let stair_kind = normalize_stair_kind(&req.stair_kind)?;
    let base_level_m = validate_finite_range("base_level_m", req.base_level_m, MIN_LEVEL_M, MAX_LEVEL_M)?;
    let top_level_m = validate_finite_range("top_level_m", req.top_level_m, MIN_LEVEL_M, MAX_LEVEL_M)?;
    let total_rise_m = top_level_m - base_level_m;
    if !total_rise_m.is_finite() || !(MIN_STAIR_RISE_M..=MAX_STAIR_RISE_M).contains(&total_rise_m) {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("top_level_m - base_level_m must be between {MIN_STAIR_RISE_M} and {MAX_STAIR_RISE_M} m"),
        ));
    }
    let run_width_m = validate_finite_range("run_width_m", req.run_width_m, MIN_STAIR_WIDTH_M, MAX_STAIR_WIDTH_M)?;
    if !(MIN_RISERS..=MAX_RISERS).contains(&req.riser_count) {
        return Err((StatusCode::BAD_REQUEST, format!("riser_count must be between {MIN_RISERS} and {MAX_RISERS}")));
    }
    let tread_depth_m = validate_finite_range("tread_depth_m", req.tread_depth_m, MIN_TREAD_M, MAX_TREAD_M)?;
    let material = validate_short_text("material", &req.material, 1, MAX_SHORT_TEXT_LEN)?;

    let actual_riser_height_m = total_rise_m / f64::from(req.riser_count);
    let total_run_length_m = f64::from(req.riser_count - 1) * tread_depth_m;
    let blondel_2r_plus_t_m = 2.0 * actual_riser_height_m + tread_depth_m;
    let code_compliant = actual_riser_height_m <= 0.178 + 1e-9 && tread_depth_m >= 0.279 - 1e-9 && run_width_m >= 1.118 - 1e-9;

    let _w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut h = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    // Repo-wide 400 BAD_REQUEST DoS cap convention (matches phase71.rs & map_http_err_to_mcp -> OUT_OF_RANGE).
    if cat.circulation_stairs.len() >= MAX_STAIRS {
        return Err((StatusCode::BAD_REQUEST, format!("stair limit ({MAX_STAIRS}) reached")));
    }
    let id = cat.next_circulation_stair_id;
    cat.next_circulation_stair_id = id.checked_add(1).ok_or((StatusCode::BAD_REQUEST, "stair id overflow".to_string()))?;

    let before = cat.circulation_stairs.clone();
    let rec = StairRecord {
        id,
        name,
        stair_kind,
        base_level_m,
        top_level_m,
        total_rise_m,
        run_width_m,
        riser_count: req.riser_count,
        actual_riser_height_m,
        tread_depth_m,
        total_run_length_m,
        blondel_2r_plus_t_m,
        code_compliant,
        material,
        locked: req.locked,
    };
    cat.circulation_stairs.push(rec.clone());
    let after = cat.circulation_stairs.clone();
    let total = after.len();
    h.push_undo(StudioCommand::StairsChanged { before, after, before_railings: None, after_railings: None });
    drop(cat);
    drop(h);
    drop(_w);

    state.emit_studio_event("stair_created", actor, Some(id), Some("circulation".to_string()));
    Ok(StairCreateResponse { stair: rec, total_stairs: total })
}

pub(crate) fn delete_stair_inner(state: &StudioState, actor: &str, id: u32) -> Result<StairDeleteResponse, (StatusCode, String)> {
    let _w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut h = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let Some(pos) = cat.circulation_stairs.iter().position(|s| s.id == id) else {
        return Err((StatusCode::NOT_FOUND, format!("stair {id} not found")));
    };
    if cat.circulation_stairs[pos].locked {
        return Err((StatusCode::CONFLICT, format!("stair {id} is locked and cannot be deleted")));
    }
    if cat.circulation_railings.iter().any(|r| r.host_stair_id == Some(id) && r.locked) {
        return Err((StatusCode::CONFLICT, format!("stair {id} has locked railings bound to it and cannot be deleted")));
    }

    let before = cat.circulation_stairs.clone();
    let before_railings = cat.circulation_railings.clone();
    cat.circulation_stairs.remove(pos);
    let r_before = cat.circulation_railings.len();
    cat.circulation_railings.retain(|r| r.host_stair_id != Some(id));
    let pruned_railings = r_before.saturating_sub(cat.circulation_railings.len());
    let after = cat.circulation_stairs.clone();
    let after_railings = cat.circulation_railings.clone();
    let total = after.len();
    h.push_undo(StudioCommand::StairsChanged {
        before,
        after,
        before_railings: Some(before_railings),
        after_railings: Some(after_railings),
    });
    drop(cat);
    drop(h);
    drop(_w);

    state.emit_studio_event("stair_deleted", actor, Some(id), Some("circulation".to_string()));
    Ok(StairDeleteResponse { deleted_stair_id: id, pruned_railings, total_stairs: total })
}

pub(crate) async fn get_studio_stairs(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<StairListResponse>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(list_stairs_inner(&state)?))
}

pub(crate) async fn post_studio_stair(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<StairCreateRequest>,
) -> Result<(StatusCode, Json<StairCreateResponse>), (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    let resp = create_stair_inner(&state, &actor.user, req)?;
    Ok((StatusCode::CREATED, Json(resp)))
}

pub(crate) async fn delete_studio_stair(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<StairDeleteResponse>, (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    Ok(Json(delete_stair_inner(&state, &actor.user, id)?))
}

// ---------------------------------------------------------------------------
// 2. Ramps (RP)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RampRecord {
    pub id: u32,
    pub name: String,
    pub ramp_kind: String,
    pub base_level_m: f64,
    pub top_level_m: f64,
    pub total_rise_m: f64,
    pub run_length_m: f64,
    pub width_m: f64,
    pub slope_ratio: f64,
    pub slope_percent: f64,
    pub ada_compliant: bool,
    pub material: String,
    pub locked: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RampCreateRequest {
    pub name: String,
    #[serde(default = "default_ramp_kind")]
    pub ramp_kind: String,
    pub base_level_m: f64,
    pub top_level_m: f64,
    pub run_length_m: f64,
    pub width_m: f64,
    #[serde(default = "default_material")]
    pub material: String,
    #[serde(default)]
    pub locked: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct RampListResponse {
    pub ramps: Vec<RampRecord>,
    pub total_ramps: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct RampCreateResponse {
    pub ramp: RampRecord,
    pub total_ramps: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct RampDeleteResponse {
    pub deleted_ramp_id: u32,
    pub pruned_railings: usize,
    pub total_ramps: usize,
}

pub(crate) fn list_ramps_inner(state: &StudioState) -> Result<RampListResponse, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    Ok(RampListResponse { ramps: cat.circulation_ramps.clone(), total_ramps: cat.circulation_ramps.len() })
}

pub(crate) fn create_ramp_inner(
    state: &StudioState,
    actor: &str,
    req: RampCreateRequest,
) -> Result<RampCreateResponse, (StatusCode, String)> {
    let name = validate_short_text("name", &req.name, 1, MAX_SHORT_TEXT_LEN)?;
    let ramp_kind = normalize_ramp_kind(&req.ramp_kind)?;
    let base_level_m = validate_finite_range("base_level_m", req.base_level_m, MIN_LEVEL_M, MAX_LEVEL_M)?;
    let top_level_m = validate_finite_range("top_level_m", req.top_level_m, MIN_LEVEL_M, MAX_LEVEL_M)?;
    let total_rise_m = top_level_m - base_level_m;
    if !total_rise_m.is_finite() || !(MIN_RAMP_RISE_M..=MAX_RAMP_RISE_M).contains(&total_rise_m) {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("top_level_m - base_level_m must be between {MIN_RAMP_RISE_M} and {MAX_RAMP_RISE_M} m"),
        ));
    }
    let run_length_m = validate_finite_range("run_length_m", req.run_length_m, MIN_RAMP_RUN_M, MAX_RAMP_RUN_M)?;
    let width_m = validate_finite_range("width_m", req.width_m, MIN_RAMP_WIDTH_M, MAX_RAMP_WIDTH_M)?;
    let material = validate_short_text("material", &req.material, 1, MAX_SHORT_TEXT_LEN)?;

    let slope_ratio = run_length_m / total_rise_m;
    let slope_percent = (total_rise_m / run_length_m) * 100.0;
    let ada_compliant = slope_ratio >= 12.0 - 1e-9 && total_rise_m <= 0.762 + 1e-9 && width_m >= 0.914 - 1e-9;

    let _w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut h = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    if cat.circulation_ramps.len() >= MAX_RAMPS {
        return Err((StatusCode::BAD_REQUEST, format!("ramp limit ({MAX_RAMPS}) reached")));
    }
    let id = cat.next_circulation_ramp_id;
    cat.next_circulation_ramp_id = id.checked_add(1).ok_or((StatusCode::BAD_REQUEST, "ramp id overflow".to_string()))?;

    let before = cat.circulation_ramps.clone();
    let rec = RampRecord {
        id,
        name,
        ramp_kind,
        base_level_m,
        top_level_m,
        total_rise_m,
        run_length_m,
        width_m,
        slope_ratio,
        slope_percent,
        ada_compliant,
        material,
        locked: req.locked,
    };
    cat.circulation_ramps.push(rec.clone());
    let after = cat.circulation_ramps.clone();
    let total = after.len();
    h.push_undo(StudioCommand::RampsChanged { before, after, before_railings: None, after_railings: None });
    drop(cat);
    drop(h);
    drop(_w);

    state.emit_studio_event("ramp_created", actor, Some(id), Some("circulation".to_string()));
    Ok(RampCreateResponse { ramp: rec, total_ramps: total })
}

pub(crate) fn delete_ramp_inner(state: &StudioState, actor: &str, id: u32) -> Result<RampDeleteResponse, (StatusCode, String)> {
    let _w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut h = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let Some(pos) = cat.circulation_ramps.iter().position(|r| r.id == id) else {
        return Err((StatusCode::NOT_FOUND, format!("ramp {id} not found")));
    };
    if cat.circulation_ramps[pos].locked {
        return Err((StatusCode::CONFLICT, format!("ramp {id} is locked and cannot be deleted")));
    }
    if cat.circulation_railings.iter().any(|r| r.host_ramp_id == Some(id) && r.locked) {
        return Err((StatusCode::CONFLICT, format!("ramp {id} has locked railings bound to it and cannot be deleted")));
    }

    let before = cat.circulation_ramps.clone();
    let before_railings = cat.circulation_railings.clone();
    cat.circulation_ramps.remove(pos);
    let r_before = cat.circulation_railings.len();
    cat.circulation_railings.retain(|r| r.host_ramp_id != Some(id));
    let pruned_railings = r_before.saturating_sub(cat.circulation_railings.len());
    let after = cat.circulation_ramps.clone();
    let after_railings = cat.circulation_railings.clone();
    let total = after.len();
    h.push_undo(StudioCommand::RampsChanged {
        before,
        after,
        before_railings: Some(before_railings),
        after_railings: Some(after_railings),
    });
    drop(cat);
    drop(h);
    drop(_w);

    state.emit_studio_event("ramp_deleted", actor, Some(id), Some("circulation".to_string()));
    Ok(RampDeleteResponse { deleted_ramp_id: id, pruned_railings, total_ramps: total })
}

pub(crate) async fn get_studio_ramps(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<RampListResponse>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(list_ramps_inner(&state)?))
}

pub(crate) async fn post_studio_ramp(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<RampCreateRequest>,
) -> Result<(StatusCode, Json<RampCreateResponse>), (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    let resp = create_ramp_inner(&state, &actor.user, req)?;
    Ok((StatusCode::CREATED, Json(resp)))
}

pub(crate) async fn delete_studio_ramp(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<RampDeleteResponse>, (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    Ok(Json(delete_ramp_inner(&state, &actor.user, id)?))
}

// ---------------------------------------------------------------------------
// 3. Railings & Guardrails (RL)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RailingRecord {
    pub id: u32,
    pub name: String,
    pub host_stair_id: Option<u32>,
    pub host_ramp_id: Option<u32>,
    pub railing_kind: String,
    pub height_m: f64,
    pub length_m: f64,
    pub post_spacing_m: f64,
    pub post_count: u32,
    pub ibc_guard_compliant: bool,
    pub material: String,
    pub locked: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RailingCreateRequest {
    pub name: String,
    #[serde(default)]
    pub host_stair_id: Option<u32>,
    #[serde(default)]
    pub host_ramp_id: Option<u32>,
    #[serde(default = "default_railing_kind")]
    pub railing_kind: String,
    pub height_m: f64,
    pub length_m: f64,
    pub post_spacing_m: f64,
    #[serde(default = "default_railing_material")]
    pub material: String,
    #[serde(default)]
    pub locked: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct RailingListResponse {
    pub railings: Vec<RailingRecord>,
    pub total_railings: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct RailingCreateResponse {
    pub railing: RailingRecord,
    pub total_railings: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct RailingDeleteResponse {
    pub deleted_railing_id: u32,
    pub total_railings: usize,
}

pub(crate) fn list_railings_inner(state: &StudioState) -> Result<RailingListResponse, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    Ok(RailingListResponse { railings: cat.circulation_railings.clone(), total_railings: cat.circulation_railings.len() })
}

pub(crate) fn create_railing_inner(
    state: &StudioState,
    actor: &str,
    req: RailingCreateRequest,
) -> Result<RailingCreateResponse, (StatusCode, String)> {
    let name = validate_short_text("name", &req.name, 1, MAX_SHORT_TEXT_LEN)?;
    if req.host_stair_id.is_some() && req.host_ramp_id.is_some() {
        return Err((StatusCode::BAD_REQUEST, "railing cannot specify both host_stair_id and host_ramp_id".to_string()));
    }
    let railing_kind = normalize_railing_kind(&req.railing_kind)?;
    let height_m = validate_finite_range("height_m", req.height_m, MIN_RAILING_HEIGHT_M, MAX_RAILING_HEIGHT_M)?;
    let length_m = validate_finite_range("length_m", req.length_m, MIN_RAILING_LENGTH_M, MAX_RAILING_LENGTH_M)?;
    let post_spacing_m = validate_finite_range("post_spacing_m", req.post_spacing_m, MIN_POST_SPACING_M, MAX_POST_SPACING_M)?;
    let material = validate_short_text("material", &req.material, 1, MAX_SHORT_TEXT_LEN)?;

    let post_count = ((length_m / post_spacing_m).ceil() as u32).saturating_add(1);
    let ibc_guard_compliant = if railing_kind == "handrail" { (0.864..=0.965).contains(&height_m) } else { height_m >= 1.067 };

    let _w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut h = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    if let Some(sid) = req.host_stair_id
        && !cat.circulation_stairs.iter().any(|s| s.id == sid)
    {
        return Err((StatusCode::NOT_FOUND, format!("host stair {sid} not found")));
    }
    if let Some(rid) = req.host_ramp_id
        && !cat.circulation_ramps.iter().any(|r| r.id == rid)
    {
        return Err((StatusCode::NOT_FOUND, format!("host ramp {rid} not found")));
    }

    if cat.circulation_railings.len() >= MAX_RAILINGS {
        return Err((StatusCode::BAD_REQUEST, format!("railing limit ({MAX_RAILINGS}) reached")));
    }
    let id = cat.next_circulation_railing_id;
    cat.next_circulation_railing_id = id.checked_add(1).ok_or((StatusCode::BAD_REQUEST, "railing id overflow".to_string()))?;

    let before = cat.circulation_railings.clone();
    let rec = RailingRecord {
        id,
        name,
        host_stair_id: req.host_stair_id,
        host_ramp_id: req.host_ramp_id,
        railing_kind,
        height_m,
        length_m,
        post_spacing_m,
        post_count,
        ibc_guard_compliant,
        material,
        locked: req.locked,
    };
    cat.circulation_railings.push(rec.clone());
    let after = cat.circulation_railings.clone();
    let total = after.len();
    h.push_undo(StudioCommand::RailingsChanged { before, after });
    drop(cat);
    drop(h);
    drop(_w);

    state.emit_studio_event("railing_created", actor, Some(id), Some("circulation".to_string()));
    Ok(RailingCreateResponse { railing: rec, total_railings: total })
}

pub(crate) fn delete_railing_inner(state: &StudioState, actor: &str, id: u32) -> Result<RailingDeleteResponse, (StatusCode, String)> {
    let _w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut h = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let Some(pos) = cat.circulation_railings.iter().position(|r| r.id == id) else {
        return Err((StatusCode::NOT_FOUND, format!("railing {id} not found")));
    };
    if cat.circulation_railings[pos].locked {
        return Err((StatusCode::CONFLICT, format!("railing {id} is locked and cannot be deleted")));
    }

    let before = cat.circulation_railings.clone();
    cat.circulation_railings.remove(pos);
    let after = cat.circulation_railings.clone();
    let total = after.len();
    h.push_undo(StudioCommand::RailingsChanged { before, after });
    drop(cat);
    drop(h);
    drop(_w);

    state.emit_studio_event("railing_deleted", actor, Some(id), Some("circulation".to_string()));
    Ok(RailingDeleteResponse { deleted_railing_id: id, total_railings: total })
}

pub(crate) async fn get_studio_railings(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<RailingListResponse>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(list_railings_inner(&state)?))
}

pub(crate) async fn post_studio_railing(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<RailingCreateRequest>,
) -> Result<(StatusCode, Json<RailingCreateResponse>), (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    let resp = create_railing_inner(&state, &actor.user, req)?;
    Ok((StatusCode::CREATED, Json(resp)))
}

pub(crate) async fn delete_studio_railing(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<RailingDeleteResponse>, (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    Ok(Json(delete_railing_inner(&state, &actor.user, id)?))
}

// ---------------------------------------------------------------------------
// 4. MCP Adapters (#217 - #219)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct StairMcpRequest {
    pub action: String,
    pub stair_id: Option<u32>,
    pub name: Option<String>,
    pub stair_kind: Option<String>,
    pub base_level_m: Option<f64>,
    pub top_level_m: Option<f64>,
    pub run_width_m: Option<f64>,
    pub riser_count: Option<u32>,
    pub tread_depth_m: Option<f64>,
    pub material: Option<String>,
    pub locked: Option<bool>,
}

pub(crate) fn mcp_manage_stairs(
    state: &StudioState,
    actor: &str,
    role: Role,
    req: StairMcpRequest,
) -> Result<(Value, String), (StatusCode, String)> {
    match req.action.trim().to_ascii_lowercase().as_str() {
        "list" => {
            let resp = list_stairs_inner(state)?;
            let summary = format!("Listed {} stairs.", resp.total_stairs);
            let val = serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            Ok((val, summary))
        }
        "create" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "Editor role required to create stairs".to_string()));
            }
            let create_req = StairCreateRequest {
                name: req.name.ok_or_else(|| (StatusCode::BAD_REQUEST, "name is required for create".to_string()))?,
                stair_kind: req.stair_kind.unwrap_or_else(default_stair_kind),
                base_level_m: req
                    .base_level_m
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "base_level_m is required for create".to_string()))?,
                top_level_m: req.top_level_m.ok_or_else(|| (StatusCode::BAD_REQUEST, "top_level_m is required for create".to_string()))?,
                run_width_m: req.run_width_m.ok_or_else(|| (StatusCode::BAD_REQUEST, "run_width_m is required for create".to_string()))?,
                riser_count: req.riser_count.ok_or_else(|| (StatusCode::BAD_REQUEST, "riser_count is required for create".to_string()))?,
                tread_depth_m: req
                    .tread_depth_m
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "tread_depth_m is required for create".to_string()))?,
                material: req.material.unwrap_or_else(default_material),
                locked: req.locked.unwrap_or(false),
            };
            let resp = create_stair_inner(state, actor, create_req)?;
            let summary = format!("Created stair #{} ({}).", resp.stair.id, resp.stair.name);
            let val = serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            Ok((val, summary))
        }
        "delete" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "Editor role required to delete stairs".to_string()));
            }
            let id = req.stair_id.ok_or_else(|| (StatusCode::BAD_REQUEST, "stair_id is required for delete".to_string()))?;
            let resp = delete_stair_inner(state, actor, id)?;
            let summary = format!("Deleted stair #{id} (pruned {} railings).", resp.pruned_railings);
            let val = serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            Ok((val, summary))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{other}'; expected list, create, or delete"))),
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RampMcpRequest {
    pub action: String,
    pub ramp_id: Option<u32>,
    pub name: Option<String>,
    pub ramp_kind: Option<String>,
    pub base_level_m: Option<f64>,
    pub top_level_m: Option<f64>,
    pub run_length_m: Option<f64>,
    pub width_m: Option<f64>,
    pub material: Option<String>,
    pub locked: Option<bool>,
}

pub(crate) fn mcp_manage_ramps(
    state: &StudioState,
    actor: &str,
    role: Role,
    req: RampMcpRequest,
) -> Result<(Value, String), (StatusCode, String)> {
    match req.action.trim().to_ascii_lowercase().as_str() {
        "list" => {
            let resp = list_ramps_inner(state)?;
            let summary = format!("Listed {} ramps.", resp.total_ramps);
            let val = serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            Ok((val, summary))
        }
        "create" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "Editor role required to create ramps".to_string()));
            }
            let create_req = RampCreateRequest {
                name: req.name.ok_or_else(|| (StatusCode::BAD_REQUEST, "name is required for create".to_string()))?,
                ramp_kind: req.ramp_kind.unwrap_or_else(default_ramp_kind),
                base_level_m: req
                    .base_level_m
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "base_level_m is required for create".to_string()))?,
                top_level_m: req.top_level_m.ok_or_else(|| (StatusCode::BAD_REQUEST, "top_level_m is required for create".to_string()))?,
                run_length_m: req
                    .run_length_m
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "run_length_m is required for create".to_string()))?,
                width_m: req.width_m.ok_or_else(|| (StatusCode::BAD_REQUEST, "width_m is required for create".to_string()))?,
                material: req.material.unwrap_or_else(default_material),
                locked: req.locked.unwrap_or(false),
            };
            let resp = create_ramp_inner(state, actor, create_req)?;
            let summary = format!("Created ramp #{} ({}).", resp.ramp.id, resp.ramp.name);
            let val = serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            Ok((val, summary))
        }
        "delete" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "Editor role required to delete ramps".to_string()));
            }
            let id = req.ramp_id.ok_or_else(|| (StatusCode::BAD_REQUEST, "ramp_id is required for delete".to_string()))?;
            let resp = delete_ramp_inner(state, actor, id)?;
            let summary = format!("Deleted ramp #{id} (pruned {} railings).", resp.pruned_railings);
            let val = serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            Ok((val, summary))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{other}'; expected list, create, or delete"))),
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RailingMcpRequest {
    pub action: String,
    pub railing_id: Option<u32>,
    pub name: Option<String>,
    pub host_stair_id: Option<u32>,
    pub host_ramp_id: Option<u32>,
    pub railing_kind: Option<String>,
    pub height_m: Option<f64>,
    pub length_m: Option<f64>,
    pub post_spacing_m: Option<f64>,
    pub material: Option<String>,
    pub locked: Option<bool>,
}

pub(crate) fn mcp_manage_railings(
    state: &StudioState,
    actor: &str,
    role: Role,
    req: RailingMcpRequest,
) -> Result<(Value, String), (StatusCode, String)> {
    match req.action.trim().to_ascii_lowercase().as_str() {
        "list" => {
            let resp = list_railings_inner(state)?;
            let summary = format!("Listed {} railings.", resp.total_railings);
            let val = serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            Ok((val, summary))
        }
        "create" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "Editor role required to create railings".to_string()));
            }
            let create_req = RailingCreateRequest {
                name: req.name.ok_or_else(|| (StatusCode::BAD_REQUEST, "name is required for create".to_string()))?,
                host_stair_id: req.host_stair_id,
                host_ramp_id: req.host_ramp_id,
                railing_kind: req.railing_kind.unwrap_or_else(default_railing_kind),
                height_m: req.height_m.ok_or_else(|| (StatusCode::BAD_REQUEST, "height_m is required for create".to_string()))?,
                length_m: req.length_m.ok_or_else(|| (StatusCode::BAD_REQUEST, "length_m is required for create".to_string()))?,
                post_spacing_m: req
                    .post_spacing_m
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "post_spacing_m is required for create".to_string()))?,
                material: req.material.unwrap_or_else(default_railing_material),
                locked: req.locked.unwrap_or(false),
            };
            let resp = create_railing_inner(state, actor, create_req)?;
            let summary = format!("Created railing #{} ({}).", resp.railing.id, resp.railing.name);
            let val = serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            Ok((val, summary))
        }
        "delete" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "Editor role required to delete railings".to_string()));
            }
            let id = req.railing_id.ok_or_else(|| (StatusCode::BAD_REQUEST, "railing_id is required for delete".to_string()))?;
            let resp = delete_railing_inner(state, actor, id)?;
            let summary = format!("Deleted railing #{id}.");
            let val = serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            Ok((val, summary))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{other}'; expected list, create, or delete"))),
    }
}
