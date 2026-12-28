//! Phase 73: Revit Ceilings, Roof Accessories & Skylights Suite (MCP #220-#222 -> 222 tools).
//!
//! 1. Ceilings (`CL`, `GET/POST/DELETE /api/studio/envelope/ceilings`, MCP `#220 revcraft_manage_ceilings`)
//! 2. Roof Soffits, Fascia & Gutters (`SO`, `GET/POST/DELETE /api/studio/envelope/soffits`, MCP `#221 revcraft_manage_soffits`)
//! 3. Skylights & Roof Hatches (`SK`, `GET/POST/DELETE /api/studio/envelope/skylights`, MCP `#222 revcraft_manage_skylights`)
//!
//! Enforces canonical lock order (`writer -> history -> catalog`), `#[serde(deny_unknown_fields)]`,
//! `checked_add(1)` IDs, locked-item & locked-bound-skylight `409 CONFLICT` guards, atomic
//! ceiling->skylight cascade Undo/Redo snapshots, and repo-standard 512 DoS caps (`400 BAD_REQUEST`).

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use revcraft_cloud_workshare::Role;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{StudioCommand, StudioState, require_studio_role};

pub(crate) const MAX_CEILINGS: usize = 512;
pub(crate) const MAX_SOFFITS: usize = 512;
pub(crate) const MAX_SKYLIGHTS: usize = 512;
const MAX_SHORT_TEXT_LEN: usize = 128;

const MIN_ELEV_M: f64 = -100.0;
const MAX_ELEV_M: f64 = 1_000.0;
const MIN_DIM_M: f64 = 0.1;
const MAX_DIM_M: f64 = 500.0;
const MIN_PROFILE_W_M: f64 = 0.02;
const MAX_PROFILE_W_M: f64 = 5.0;
const MAX_DRAINAGE_AREA_M2: f64 = 100_000.0;
const MAX_RAINFALL_MM_HR: f64 = 500.0;
const MIN_U_FACTOR: f64 = 0.2;
const MAX_U_FACTOR: f64 = 10.0;

fn validate_short_text(field: &str, raw: &str, min_len: usize, max_len: usize) -> Result<String, (StatusCode, String)> {
    let trimmed = raw.trim();
    if trimmed.chars().count() < min_len || trimmed.chars().count() > max_len {
        return Err((StatusCode::BAD_REQUEST, format!("{field} length must be between {min_len} and {max_len} chars")));
    }
    if trimmed.chars().any(char::is_control) {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must not contain control characters")));
    }
    Ok(trimmed.to_string())
}

fn validate_finite_range(field: &str, v: f64, min: f64, max: f64) -> Result<f64, (StatusCode, String)> {
    if !v.is_finite() || v < min || v > max {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must be finite and between {min} and {max}")));
    }
    Ok(v)
}

fn normalize_ceiling_kind(raw: &str) -> Result<String, (StatusCode, String)> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "acoustic_grid_600" | "acoustic_grid_1200" | "gypsum_board" | "linear_metal" | "open_plenum" => Ok(raw.trim().to_ascii_lowercase()),
        other => Err((
            StatusCode::BAD_REQUEST,
            format!(
                "invalid ceiling_kind '{other}' (expected acoustic_grid_600, acoustic_grid_1200, gypsum_board, linear_metal, or open_plenum)"
            ),
        )),
    }
}

fn normalize_accessory_kind(raw: &str) -> Result<String, (StatusCode, String)> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "soffit" | "vented_soffit" | "fascia" | "box_gutter" | "half_round_gutter" => Ok(raw.trim().to_ascii_lowercase()),
        other => Err((
            StatusCode::BAD_REQUEST,
            format!("invalid accessory_kind '{other}' (expected soffit, vented_soffit, fascia, box_gutter, or half_round_gutter)"),
        )),
    }
}

fn normalize_skylight_kind(raw: &str) -> Result<String, (StatusCode, String)> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "fixed_skylight" | "venting_skylight" | "tubular_daylight" | "roof_hatch" => Ok(raw.trim().to_ascii_lowercase()),
        other => Err((
            StatusCode::BAD_REQUEST,
            format!("invalid skylight_kind '{other}' (expected fixed_skylight, venting_skylight, tubular_daylight, or roof_hatch)"),
        )),
    }
}

fn default_ceiling_material() -> String {
    "Gypsum Board".to_string()
}

fn default_soffit_material() -> String {
    "Aluminum".to_string()
}

fn default_skylight_material() -> String {
    "Low-E Tempered Glass".to_string()
}

fn default_nrc() -> f64 {
    0.55
}

fn default_u_factor() -> f64 {
    2.4
}

fn default_shgc() -> f64 {
    0.35
}

// ---------------------------------------------------------------------------
// 1. Ceilings (CL)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CeilingRecord {
    pub id: u32,
    pub name: String,
    pub ceiling_kind: String,
    pub floor_elevation_m: f64,
    pub ceiling_elevation_m: f64,
    pub slab_elevation_m: f64,
    pub clear_height_m: f64,
    pub plenum_height_m: f64,
    pub width_m: f64,
    pub length_m: f64,
    pub area_m2: f64,
    pub grid_tile_count: u32,
    pub nrc_rating: f64,
    pub ibc_height_compliant: bool,
    pub material: String,
    pub locked: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CeilingCreateRequest {
    pub name: String,
    pub ceiling_kind: String,
    pub floor_elevation_m: f64,
    pub ceiling_elevation_m: f64,
    pub slab_elevation_m: f64,
    pub width_m: f64,
    pub length_m: f64,
    #[serde(default = "default_nrc")]
    pub nrc_rating: f64,
    #[serde(default = "default_ceiling_material")]
    pub material: String,
    #[serde(default)]
    pub locked: bool,
}

pub(crate) fn list_ceilings_inner(state: &StudioState) -> Result<Value, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    Ok(json!({
        "ceilings": cat.envelope_ceilings,
        "total_ceilings": cat.envelope_ceilings.len(),
    }))
}

pub(crate) fn create_ceiling_inner(state: &StudioState, actor: &str, req: CeilingCreateRequest) -> Result<Value, (StatusCode, String)> {
    let name = validate_short_text("name", &req.name, 1, MAX_SHORT_TEXT_LEN)?;
    let ceiling_kind = normalize_ceiling_kind(&req.ceiling_kind)?;
    let floor_elevation_m = validate_finite_range("floor_elevation_m", req.floor_elevation_m, MIN_ELEV_M, MAX_ELEV_M)?;
    let ceiling_elevation_m = validate_finite_range("ceiling_elevation_m", req.ceiling_elevation_m, MIN_ELEV_M, MAX_ELEV_M)?;
    let slab_elevation_m = validate_finite_range("slab_elevation_m", req.slab_elevation_m, MIN_ELEV_M, MAX_ELEV_M)?;
    let clear_height_m = ceiling_elevation_m - floor_elevation_m;
    if !clear_height_m.is_finite() || clear_height_m <= 0.1 {
        return Err((StatusCode::BAD_REQUEST, "ceiling_elevation_m must exceed floor_elevation_m by > 0.1m".to_string()));
    }
    let plenum_height_m = slab_elevation_m - ceiling_elevation_m;
    if !plenum_height_m.is_finite() || plenum_height_m < 0.0 {
        return Err((StatusCode::BAD_REQUEST, "slab_elevation_m must be >= ceiling_elevation_m".to_string()));
    }
    let width_m = validate_finite_range("width_m", req.width_m, MIN_DIM_M, MAX_DIM_M)?;
    let length_m = validate_finite_range("length_m", req.length_m, MIN_DIM_M, MAX_DIM_M)?;
    let nrc_rating = validate_finite_range("nrc_rating", req.nrc_rating, 0.0, 1.0)?;
    let material = validate_short_text("material", &req.material, 1, MAX_SHORT_TEXT_LEN)?;

    let area_m2 = width_m * length_m;
    let grid_tile_count = match ceiling_kind.as_str() {
        "acoustic_grid_600" => ((area_m2 / 0.36) - 1e-9).max(0.0).ceil() as u32,
        "acoustic_grid_1200" => ((area_m2 / 0.72) - 1e-9).max(0.0).ceil() as u32,
        _ => 0,
    };
    // IBC §1208.2: 7'6" (2.286 m) min habitable ceiling height
    let ibc_height_compliant = clear_height_m >= 2.286 - 1e-9;

    let _w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut h = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    // Repo-wide 400 BAD_REQUEST DoS cap convention (matches phase71/phase72 & map_http_err_to_mcp -> OUT_OF_RANGE).
    if cat.envelope_ceilings.len() >= MAX_CEILINGS {
        return Err((StatusCode::BAD_REQUEST, format!("ceiling limit ({MAX_CEILINGS}) reached")));
    }
    let id = cat.next_envelope_ceiling_id;
    cat.next_envelope_ceiling_id = id.checked_add(1).ok_or((StatusCode::BAD_REQUEST, "ceiling id overflow".to_string()))?;

    let before = cat.envelope_ceilings.clone();
    let rec = CeilingRecord {
        id,
        name,
        ceiling_kind,
        floor_elevation_m,
        ceiling_elevation_m,
        slab_elevation_m,
        clear_height_m,
        plenum_height_m,
        width_m,
        length_m,
        area_m2,
        grid_tile_count,
        nrc_rating,
        ibc_height_compliant,
        material,
        locked: req.locked,
    };
    cat.envelope_ceilings.push(rec.clone());
    let after = cat.envelope_ceilings.clone();
    let total = cat.envelope_ceilings.len();
    h.push_undo(StudioCommand::CeilingsChanged { before, after, before_skylights: None, after_skylights: None });
    drop(cat);
    drop(h);
    drop(_w);
    state.emit_studio_event("ceiling_created", actor, Some(id), Some("envelope".to_string()));
    Ok(json!({ "ceiling": rec, "total_ceilings": total }))
}

pub(crate) fn delete_ceiling_inner(state: &StudioState, actor: &str, ceiling_id: u32) -> Result<Value, (StatusCode, String)> {
    let _w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut h = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let idx = cat
        .envelope_ceilings
        .iter()
        .position(|c| c.id == ceiling_id)
        .ok_or((StatusCode::NOT_FOUND, format!("ceiling {ceiling_id} not found")))?;
    if cat.envelope_ceilings[idx].locked {
        return Err((StatusCode::CONFLICT, format!("ceiling {ceiling_id} is locked and cannot be deleted")));
    }
    if cat.envelope_skylights.iter().any(|sk| sk.host_ceiling_id == Some(ceiling_id) && sk.locked) {
        return Err((StatusCode::CONFLICT, format!("ceiling {ceiling_id} hosts a locked skylight and cannot be deleted")));
    }

    let before = cat.envelope_ceilings.clone();
    let before_skylights = cat.envelope_skylights.clone();
    cat.envelope_ceilings.remove(idx);
    let before_sk_len = cat.envelope_skylights.len();
    cat.envelope_skylights.retain(|sk| sk.host_ceiling_id != Some(ceiling_id));
    let pruned_skylights = before_sk_len.saturating_sub(cat.envelope_skylights.len());
    let after = cat.envelope_ceilings.clone();
    let after_skylights = cat.envelope_skylights.clone();
    let total = cat.envelope_ceilings.len();
    h.push_undo(StudioCommand::CeilingsChanged {
        before,
        after,
        before_skylights: Some(before_skylights),
        after_skylights: Some(after_skylights),
    });
    drop(cat);
    drop(h);
    drop(_w);
    state.emit_studio_event("ceiling_deleted", actor, Some(ceiling_id), Some("envelope".to_string()));
    Ok(json!({
        "deleted_ceiling_id": ceiling_id,
        "pruned_skylights": pruned_skylights,
        "total_ceilings": total,
    }))
}

pub(crate) async fn get_studio_ceilings(State(state): State<StudioState>, headers: HeaderMap) -> Result<Json<Value>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(list_ceilings_inner(&state)?))
}

pub(crate) async fn post_studio_ceiling(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CeilingCreateRequest>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    Ok((StatusCode::CREATED, Json(create_ceiling_inner(&state, &actor.user, req)?)))
}

pub(crate) async fn delete_studio_ceiling(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    Ok(Json(delete_ceiling_inner(&state, &actor.user, id)?))
}

// ---------------------------------------------------------------------------
// 2. Roof Soffits, Fascia & Gutters (SO)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SoffitRecord {
    pub id: u32,
    pub name: String,
    pub accessory_kind: String,
    pub length_m: f64,
    pub profile_width_m: f64,
    pub surface_area_m2: f64,
    pub drainage_area_m2: f64,
    pub rainfall_mm_hr: f64,
    pub flow_rate_l_min: f64,
    pub recommended_downspouts: u32,
    pub ipc_drainage_compliant: bool,
    pub material: String,
    pub locked: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SoffitCreateRequest {
    pub name: String,
    pub accessory_kind: String,
    pub length_m: f64,
    pub profile_width_m: f64,
    #[serde(default)]
    pub drainage_area_m2: f64,
    #[serde(default)]
    pub rainfall_mm_hr: f64,
    #[serde(default = "default_soffit_material")]
    pub material: String,
    #[serde(default)]
    pub locked: bool,
}

pub(crate) fn list_soffits_inner(state: &StudioState) -> Result<Value, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    Ok(json!({
        "soffits": cat.envelope_soffits,
        "total_soffits": cat.envelope_soffits.len(),
    }))
}

pub(crate) fn create_soffit_inner(state: &StudioState, actor: &str, req: SoffitCreateRequest) -> Result<Value, (StatusCode, String)> {
    let name = validate_short_text("name", &req.name, 1, MAX_SHORT_TEXT_LEN)?;
    let accessory_kind = normalize_accessory_kind(&req.accessory_kind)?;
    let length_m = validate_finite_range("length_m", req.length_m, MIN_DIM_M, MAX_DIM_M)?;
    let profile_width_m = validate_finite_range("profile_width_m", req.profile_width_m, MIN_PROFILE_W_M, MAX_PROFILE_W_M)?;
    let drainage_area_m2 = validate_finite_range("drainage_area_m2", req.drainage_area_m2, 0.0, MAX_DRAINAGE_AREA_M2)?;
    let rainfall_mm_hr = validate_finite_range("rainfall_mm_hr", req.rainfall_mm_hr, 0.0, MAX_RAINFALL_MM_HR)?;
    let material = validate_short_text("material", &req.material, 1, MAX_SHORT_TEXT_LEN)?;

    let surface_area_m2 = length_m * profile_width_m;
    let flow_rate_l_min = (drainage_area_m2 * rainfall_mm_hr) / 60.0;
    let recommended_downspouts = if drainage_area_m2 > 0.0 { (drainage_area_m2 / 90.0).ceil() as u32 } else { 0 };
    let is_gutter = accessory_kind == "box_gutter" || accessory_kind == "half_round_gutter";
    let ipc_drainage_compliant = if is_gutter { profile_width_m >= 0.10 - 1e-9 } else { true };

    let _w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut h = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    if cat.envelope_soffits.len() >= MAX_SOFFITS {
        return Err((StatusCode::BAD_REQUEST, format!("soffit limit ({MAX_SOFFITS}) reached")));
    }
    let id = cat.next_envelope_soffit_id;
    cat.next_envelope_soffit_id = id.checked_add(1).ok_or((StatusCode::BAD_REQUEST, "soffit id overflow".to_string()))?;

    let before = cat.envelope_soffits.clone();
    let rec = SoffitRecord {
        id,
        name,
        accessory_kind,
        length_m,
        profile_width_m,
        surface_area_m2,
        drainage_area_m2,
        rainfall_mm_hr,
        flow_rate_l_min,
        recommended_downspouts,
        ipc_drainage_compliant,
        material,
        locked: req.locked,
    };
    cat.envelope_soffits.push(rec.clone());
    let after = cat.envelope_soffits.clone();
    let total = cat.envelope_soffits.len();
    h.push_undo(StudioCommand::SoffitsChanged { before, after });
    drop(cat);
    drop(h);
    drop(_w);
    state.emit_studio_event("soffit_created", actor, Some(id), Some("envelope".to_string()));
    Ok(json!({ "soffit": rec, "total_soffits": total }))
}

pub(crate) fn delete_soffit_inner(state: &StudioState, actor: &str, soffit_id: u32) -> Result<Value, (StatusCode, String)> {
    let _w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut h = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let idx = cat
        .envelope_soffits
        .iter()
        .position(|s| s.id == soffit_id)
        .ok_or((StatusCode::NOT_FOUND, format!("soffit {soffit_id} not found")))?;
    if cat.envelope_soffits[idx].locked {
        return Err((StatusCode::CONFLICT, format!("soffit {soffit_id} is locked and cannot be deleted")));
    }

    let before = cat.envelope_soffits.clone();
    cat.envelope_soffits.remove(idx);
    let after = cat.envelope_soffits.clone();
    let total = cat.envelope_soffits.len();
    h.push_undo(StudioCommand::SoffitsChanged { before, after });
    drop(cat);
    drop(h);
    drop(_w);
    state.emit_studio_event("soffit_deleted", actor, Some(soffit_id), Some("envelope".to_string()));
    Ok(json!({ "deleted_soffit_id": soffit_id, "total_soffits": total }))
}

pub(crate) async fn get_studio_soffits(State(state): State<StudioState>, headers: HeaderMap) -> Result<Json<Value>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(list_soffits_inner(&state)?))
}

pub(crate) async fn post_studio_soffit(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<SoffitCreateRequest>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    Ok((StatusCode::CREATED, Json(create_soffit_inner(&state, &actor.user, req)?)))
}

pub(crate) async fn delete_studio_soffit(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    Ok(Json(delete_soffit_inner(&state, &actor.user, id)?))
}

// ---------------------------------------------------------------------------
// 3. Skylights & Roof Hatches (SK)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SkylightRecord {
    pub id: u32,
    pub name: String,
    pub host_ceiling_id: Option<u32>,
    pub skylight_kind: String,
    pub width_m: f64,
    pub length_m: f64,
    pub glazed_area_m2: f64,
    pub room_floor_area_m2: f64,
    pub sfr_pct: f64,
    pub u_factor_w_m2k: f64,
    pub shgc: f64,
    pub iecc_compliant: bool,
    pub material: String,
    pub locked: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkylightCreateRequest {
    pub name: String,
    #[serde(default)]
    pub host_ceiling_id: Option<u32>,
    pub skylight_kind: String,
    pub width_m: f64,
    pub length_m: f64,
    pub room_floor_area_m2: f64,
    #[serde(default = "default_u_factor")]
    pub u_factor_w_m2k: f64,
    #[serde(default = "default_shgc")]
    pub shgc: f64,
    #[serde(default = "default_skylight_material")]
    pub material: String,
    #[serde(default)]
    pub locked: bool,
}

pub(crate) fn list_skylights_inner(state: &StudioState) -> Result<Value, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    Ok(json!({
        "skylights": cat.envelope_skylights,
        "total_skylights": cat.envelope_skylights.len(),
    }))
}

pub(crate) fn create_skylight_inner(state: &StudioState, actor: &str, req: SkylightCreateRequest) -> Result<Value, (StatusCode, String)> {
    let name = validate_short_text("name", &req.name, 1, MAX_SHORT_TEXT_LEN)?;
    let skylight_kind = normalize_skylight_kind(&req.skylight_kind)?;
    let width_m = validate_finite_range("width_m", req.width_m, MIN_DIM_M, 50.0)?;
    let length_m = validate_finite_range("length_m", req.length_m, MIN_DIM_M, 50.0)?;
    let room_floor_area_m2 = validate_finite_range("room_floor_area_m2", req.room_floor_area_m2, 1.0, MAX_DRAINAGE_AREA_M2)?;
    let u_factor_w_m2k = validate_finite_range("u_factor_w_m2k", req.u_factor_w_m2k, MIN_U_FACTOR, MAX_U_FACTOR)?;
    let shgc = validate_finite_range("shgc", req.shgc, 0.05, 1.0)?;
    let material = validate_short_text("material", &req.material, 1, MAX_SHORT_TEXT_LEN)?;

    let glazed_area_m2 = width_m * length_m;
    let sfr_pct = (glazed_area_m2 / room_floor_area_m2) * 100.0;
    // IECC Commercial C402.4.1.2: <= 5% SFR (with daylight controls), U <= 2.84 W/m2K, SHGC <= 0.40
    let iecc_compliant = sfr_pct <= 5.0 + 1e-9 && u_factor_w_m2k <= 2.84 + 1e-9 && shgc <= 0.40 + 1e-9;

    let _w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut h = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    if let Some(cid) = req.host_ceiling_id
        && !cat.envelope_ceilings.iter().any(|c| c.id == cid)
    {
        return Err((StatusCode::NOT_FOUND, format!("host ceiling {cid} not found")));
    }

    if cat.envelope_skylights.len() >= MAX_SKYLIGHTS {
        return Err((StatusCode::BAD_REQUEST, format!("skylight limit ({MAX_SKYLIGHTS}) reached")));
    }
    let id = cat.next_envelope_skylight_id;
    cat.next_envelope_skylight_id = id.checked_add(1).ok_or((StatusCode::BAD_REQUEST, "skylight id overflow".to_string()))?;

    let before = cat.envelope_skylights.clone();
    let rec = SkylightRecord {
        id,
        name,
        host_ceiling_id: req.host_ceiling_id,
        skylight_kind,
        width_m,
        length_m,
        glazed_area_m2,
        room_floor_area_m2,
        sfr_pct,
        u_factor_w_m2k,
        shgc,
        iecc_compliant,
        material,
        locked: req.locked,
    };
    cat.envelope_skylights.push(rec.clone());
    let after = cat.envelope_skylights.clone();
    let total = cat.envelope_skylights.len();
    h.push_undo(StudioCommand::SkylightsChanged { before, after });
    drop(cat);
    drop(h);
    drop(_w);
    state.emit_studio_event("skylight_created", actor, Some(id), Some("envelope".to_string()));
    Ok(json!({ "skylight": rec, "total_skylights": total }))
}

pub(crate) fn delete_skylight_inner(state: &StudioState, actor: &str, skylight_id: u32) -> Result<Value, (StatusCode, String)> {
    let _w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut h = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let idx = cat
        .envelope_skylights
        .iter()
        .position(|sk| sk.id == skylight_id)
        .ok_or((StatusCode::NOT_FOUND, format!("skylight {skylight_id} not found")))?;
    if cat.envelope_skylights[idx].locked {
        return Err((StatusCode::CONFLICT, format!("skylight {skylight_id} is locked and cannot be deleted")));
    }

    let before = cat.envelope_skylights.clone();
    cat.envelope_skylights.remove(idx);
    let after = cat.envelope_skylights.clone();
    let total = cat.envelope_skylights.len();
    h.push_undo(StudioCommand::SkylightsChanged { before, after });
    drop(cat);
    drop(h);
    drop(_w);
    state.emit_studio_event("skylight_deleted", actor, Some(skylight_id), Some("envelope".to_string()));
    Ok(json!({ "deleted_skylight_id": skylight_id, "total_skylights": total }))
}

pub(crate) async fn get_studio_skylights(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(list_skylights_inner(&state)?))
}

pub(crate) async fn post_studio_skylight(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<SkylightCreateRequest>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    Ok((StatusCode::CREATED, Json(create_skylight_inner(&state, &actor.user, req)?)))
}

pub(crate) async fn delete_studio_skylight(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    Ok(Json(delete_skylight_inner(&state, &actor.user, id)?))
}

// ---------------------------------------------------------------------------
// MCP #220-#222 Adapters
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CeilingMcpRequest {
    pub action: String,
    pub ceiling_id: Option<u32>,
    pub name: Option<String>,
    pub ceiling_kind: Option<String>,
    pub floor_elevation_m: Option<f64>,
    pub ceiling_elevation_m: Option<f64>,
    pub slab_elevation_m: Option<f64>,
    pub width_m: Option<f64>,
    pub length_m: Option<f64>,
    pub nrc_rating: Option<f64>,
    pub material: Option<String>,
    pub locked: Option<bool>,
}

pub(crate) fn mcp_manage_ceilings(
    state: &StudioState,
    actor: &str,
    role: Role,
    req: CeilingMcpRequest,
) -> Result<(Value, String), (StatusCode, String)> {
    match req.action.trim().to_ascii_lowercase().as_str() {
        "list" => {
            let v = list_ceilings_inner(state)?;
            let n = v["total_ceilings"].as_u64().unwrap_or(0);
            Ok((v, format!("Listed {n} ceiling(s).")))
        }
        "create" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "editor role required to create ceilings".to_string()));
            }
            let v = create_ceiling_inner(
                state,
                actor,
                CeilingCreateRequest {
                    name: req.name.ok_or((StatusCode::BAD_REQUEST, "name is required for create".to_string()))?,
                    ceiling_kind: req.ceiling_kind.unwrap_or_else(|| "acoustic_grid_600".to_string()),
                    floor_elevation_m: req.floor_elevation_m.unwrap_or(0.0),
                    ceiling_elevation_m: req.ceiling_elevation_m.unwrap_or(2.7),
                    slab_elevation_m: req.slab_elevation_m.unwrap_or(3.6),
                    width_m: req.width_m.unwrap_or(6.0),
                    length_m: req.length_m.unwrap_or(8.0),
                    nrc_rating: req.nrc_rating.unwrap_or_else(default_nrc),
                    material: req.material.unwrap_or_else(default_ceiling_material),
                    locked: req.locked.unwrap_or(false),
                },
            )?;
            let id = v["ceiling"]["id"].as_u64().unwrap_or(0);
            Ok((v, format!("Created ceiling #{id}.")))
        }
        "delete" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "editor role required to delete ceilings".to_string()));
            }
            let id = req.ceiling_id.ok_or((StatusCode::BAD_REQUEST, "ceiling_id is required for delete".to_string()))?;
            let v = delete_ceiling_inner(state, actor, id)?;
            Ok((v, format!("Deleted ceiling #{id}.")))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{other}' (expected list, create, or delete)"))),
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SoffitMcpRequest {
    pub action: String,
    pub soffit_id: Option<u32>,
    pub name: Option<String>,
    pub accessory_kind: Option<String>,
    pub length_m: Option<f64>,
    pub profile_width_m: Option<f64>,
    pub drainage_area_m2: Option<f64>,
    pub rainfall_mm_hr: Option<f64>,
    pub material: Option<String>,
    pub locked: Option<bool>,
}

pub(crate) fn mcp_manage_soffits(
    state: &StudioState,
    actor: &str,
    role: Role,
    req: SoffitMcpRequest,
) -> Result<(Value, String), (StatusCode, String)> {
    match req.action.trim().to_ascii_lowercase().as_str() {
        "list" => {
            let v = list_soffits_inner(state)?;
            let n = v["total_soffits"].as_u64().unwrap_or(0);
            Ok((v, format!("Listed {n} roof soffit/gutter accessory record(s).")))
        }
        "create" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "editor role required to create soffits".to_string()));
            }
            let v = create_soffit_inner(
                state,
                actor,
                SoffitCreateRequest {
                    name: req.name.ok_or((StatusCode::BAD_REQUEST, "name is required for create".to_string()))?,
                    accessory_kind: req.accessory_kind.unwrap_or_else(|| "box_gutter".to_string()),
                    length_m: req.length_m.unwrap_or(10.0),
                    profile_width_m: req.profile_width_m.unwrap_or(0.15),
                    drainage_area_m2: req.drainage_area_m2.unwrap_or(0.0),
                    rainfall_mm_hr: req.rainfall_mm_hr.unwrap_or(0.0),
                    material: req.material.unwrap_or_else(default_soffit_material),
                    locked: req.locked.unwrap_or(false),
                },
            )?;
            let id = v["soffit"]["id"].as_u64().unwrap_or(0);
            Ok((v, format!("Created soffit/gutter #{id}.")))
        }
        "delete" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "editor role required to delete soffits".to_string()));
            }
            let id = req.soffit_id.ok_or((StatusCode::BAD_REQUEST, "soffit_id is required for delete".to_string()))?;
            let v = delete_soffit_inner(state, actor, id)?;
            Ok((v, format!("Deleted soffit/gutter #{id}.")))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{other}' (expected list, create, or delete)"))),
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SkylightMcpRequest {
    pub action: String,
    pub skylight_id: Option<u32>,
    pub name: Option<String>,
    pub host_ceiling_id: Option<u32>,
    pub skylight_kind: Option<String>,
    pub width_m: Option<f64>,
    pub length_m: Option<f64>,
    pub room_floor_area_m2: Option<f64>,
    pub u_factor_w_m2k: Option<f64>,
    pub shgc: Option<f64>,
    pub material: Option<String>,
    pub locked: Option<bool>,
}

pub(crate) fn mcp_manage_skylights(
    state: &StudioState,
    actor: &str,
    role: Role,
    req: SkylightMcpRequest,
) -> Result<(Value, String), (StatusCode, String)> {
    match req.action.trim().to_ascii_lowercase().as_str() {
        "list" => {
            let v = list_skylights_inner(state)?;
            let n = v["total_skylights"].as_u64().unwrap_or(0);
            Ok((v, format!("Listed {n} skylight/roof hatch record(s).")))
        }
        "create" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "editor role required to create skylights".to_string()));
            }
            let v = create_skylight_inner(
                state,
                actor,
                SkylightCreateRequest {
                    name: req.name.ok_or((StatusCode::BAD_REQUEST, "name is required for create".to_string()))?,
                    host_ceiling_id: req.host_ceiling_id,
                    skylight_kind: req.skylight_kind.unwrap_or_else(|| "fixed_skylight".to_string()),
                    width_m: req.width_m.unwrap_or(1.2),
                    length_m: req.length_m.unwrap_or(1.5),
                    room_floor_area_m2: req.room_floor_area_m2.unwrap_or(48.0),
                    u_factor_w_m2k: req.u_factor_w_m2k.unwrap_or_else(default_u_factor),
                    shgc: req.shgc.unwrap_or_else(default_shgc),
                    material: req.material.unwrap_or_else(default_skylight_material),
                    locked: req.locked.unwrap_or(false),
                },
            )?;
            let id = v["skylight"]["id"].as_u64().unwrap_or(0);
            Ok((v, format!("Created skylight/hatch #{id}.")))
        }
        "delete" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "editor role required to delete skylights".to_string()));
            }
            let id = req.skylight_id.ok_or((StatusCode::BAD_REQUEST, "skylight_id is required for delete".to_string()))?;
            let v = delete_skylight_inner(state, actor, id)?;
            Ok((v, format!("Deleted skylight/hatch #{id}.")))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{other}' (expected list, create, or delete)"))),
    }
}
