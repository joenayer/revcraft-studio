//! Phase 71 — Revit Curtain Wall & Facade Detailing Suite (Curtain Grids, Curtain Mullions, Wall Sweeps & Reveals):
//! 1. Curtain Grids (`CG`)
//!    (`GET/POST /api/studio/facade/curtain-grids`, `DELETE /api/studio/facade/curtain-grids/{id}`, MCP `#214 revcraft_manage_curtain_grids`)
//! 2. Curtain Mullions (`CM`)
//!    (`GET/POST /api/studio/facade/mullions`, `DELETE /api/studio/facade/mullions/{id}`, MCP `#215 revcraft_manage_curtain_mullions`)
//! 3. Wall Sweeps & Reveals (`WS`)
//!    (`GET/POST /api/studio/facade/wall-sweeps`, `DELETE /api/studio/facade/wall-sweeps/{id}`, MCP `#216 revcraft_manage_wall_sweeps`)

use std::f64::consts::PI;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use revcraft_cloud_workshare::Role;
use serde::{Deserialize, Serialize};

use crate::phase5::StudioCatalog;
use crate::{StudioCommand, StudioState, is_3d_model_category, require_studio_role};

pub const MAX_CURTAIN_GRIDS: usize = 512;
pub const MAX_CURTAIN_MULLIONS: usize = 512;
pub const MAX_WALL_SWEEPS: usize = 512;
pub const MAX_SHORT_TEXT_LEN: usize = 128;
pub const MIN_GRID_SPAN_M: f64 = 0.05;
pub const MAX_GRID_SPAN_M: f64 = 200.0;
pub const MIN_MULLION_DIM_M: f64 = 0.01;
pub const MAX_MULLION_WIDTH_M: f64 = 1.0;
pub const MAX_MULLION_DEPTH_M: f64 = 2.0;
pub const MIN_SWEEP_DIM_M: f64 = 0.005;
pub const MAX_SWEEP_DIM_M: f64 = 2.0;

fn validate_short_text(field: &str, raw: &str, min_len: usize, max_len: usize) -> Result<String, (StatusCode, String)> {
    let trimmed = raw.trim();
    if trimmed.chars().any(char::is_control) {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must not contain control characters")));
    }
    let len = trimmed.chars().count();
    if len < min_len || len > max_len {
        return Err((StatusCode::BAD_REQUEST, format!("{field} length must be within {min_len}..={max_len} chars limit")));
    }
    Ok(trimmed.to_string())
}

fn validate_finite_range(field: &str, value: f64, min: f64, max: f64) -> Result<f64, (StatusCode, String)> {
    if !value.is_finite() || value < min || value > max {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must be finite within {min}..={max} m")));
    }
    Ok(value)
}

fn normalize_grid_axis(raw: &str) -> Result<String, (StatusCode, String)> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "vertical" | "u" => Ok("vertical".to_string()),
        "horizontal" | "v" => Ok("horizontal".to_string()),
        _ => Err((StatusCode::BAD_REQUEST, "axis must be 'vertical' or 'horizontal'".to_string())),
    }
}

fn normalize_mullion_profile(raw: &str) -> Result<String, (StatusCode, String)> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "rectangular" | "circular" | "l_corner" | "trapezoid" | "quad_corner" => Ok(raw.trim().to_ascii_lowercase()),
        _ => Err((
            StatusCode::BAD_REQUEST,
            "profile_kind must be one of: rectangular, circular, l_corner, trapezoid, quad_corner".to_string(),
        )),
    }
}

fn compute_mullion_section_area(profile_kind: &str, width_m: f64, depth_m: f64) -> f64 {
    match profile_kind {
        "circular" => {
            let r = 0.5 * width_m;
            PI * r * r
        }
        "trapezoid" => 0.75 * width_m * depth_m,
        "l_corner" => 0.65 * width_m * depth_m,
        "quad_corner" => 0.85 * width_m * depth_m,
        _ => width_m * depth_m,
    }
}

fn normalize_sweep_kind(raw: &str) -> Result<String, (StatusCode, String)> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "sweep" | "reveal" => Ok(raw.trim().to_ascii_lowercase()),
        _ => Err((StatusCode::BAD_REQUEST, "sweep_kind must be 'sweep' or 'reveal'".to_string())),
    }
}

fn normalize_sweep_orientation(raw: &str) -> Result<String, (StatusCode, String)> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "horizontal" | "vertical" => Ok(raw.trim().to_ascii_lowercase()),
        _ => Err((StatusCode::BAD_REQUEST, "orientation must be 'horizontal' or 'vertical'".to_string())),
    }
}

/// Prune all Phase 71 facade items hosted on `element_id` when that host element is deleted or replaced.
pub(crate) fn prune_element_facade_items(cat: &mut StudioCatalog, element_id: u32) {
    cat.curtain_grids.retain(|g| g.host_element_id != element_id);
    cat.curtain_mullions.retain(|m| m.host_element_id != element_id);
    cat.wall_sweeps.retain(|s| s.host_element_id != element_id);
}

// ---------------------------------------------------------------------------
// 1. Curtain Grids (CG)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CurtainGridRecord {
    pub id: u32,
    pub name: String,
    pub host_element_id: u32,
    pub axis: String,
    pub offset_m: f64,
    pub span_start_m: f64,
    pub span_end_m: f64,
    pub segment_length_m: f64,
    pub locked: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CurtainGridCreateRequest {
    pub name: String,
    pub host_element_id: u32,
    #[serde(default = "default_grid_axis")]
    pub axis: String,
    pub offset_m: f64,
    #[serde(default)]
    pub span_start_m: f64,
    pub span_end_m: f64,
    #[serde(default)]
    pub locked: bool,
}

fn default_grid_axis() -> String {
    "vertical".to_string()
}

#[derive(Debug, Clone, Serialize)]
pub struct CurtainGridListResponse {
    pub total_curtain_grids: usize,
    pub curtain_grids: Vec<CurtainGridRecord>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CurtainGridCreateResponse {
    pub curtain_grid: CurtainGridRecord,
    pub total_curtain_grids: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct CurtainGridDeleteResponse {
    pub deleted_curtain_grid_id: u32,
    pub pruned_mullions: usize,
    pub total_curtain_grids: usize,
}

pub(crate) fn list_curtain_grids_inner(state: &StudioState) -> Result<CurtainGridListResponse, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    Ok(CurtainGridListResponse { total_curtain_grids: cat.curtain_grids.len(), curtain_grids: cat.curtain_grids.clone() })
}

pub(crate) fn create_curtain_grid_inner(
    state: &StudioState,
    actor: &str,
    req: CurtainGridCreateRequest,
) -> Result<CurtainGridCreateResponse, (StatusCode, String)> {
    let name = validate_short_text("name", &req.name, 1, MAX_SHORT_TEXT_LEN)?;
    let axis = normalize_grid_axis(&req.axis)?;
    let offset_m = validate_finite_range("offset_m", req.offset_m, MIN_GRID_SPAN_M, MAX_GRID_SPAN_M)?;
    let span_start_m = validate_finite_range("span_start_m", req.span_start_m, 0.0, MAX_GRID_SPAN_M)?;
    let span_end_m = validate_finite_range("span_end_m", req.span_end_m, MIN_GRID_SPAN_M, MAX_GRID_SPAN_M)?;
    let segment_length_m = span_end_m - span_start_m;
    if !segment_length_m.is_finite() || segment_length_m < MIN_GRID_SPAN_M {
        return Err((StatusCode::BAD_REQUEST, format!("span_end_m must exceed span_start_m by at least {MIN_GRID_SPAN_M} m")));
    }

    // Canonical lock order: writer -> history -> catalog
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let host_exists = w.elements.iter().any(|e| e.id == req.host_element_id && e.placed && is_3d_model_category(e.category));
    if !host_exists {
        return Err((StatusCode::NOT_FOUND, format!("host element {} not found", req.host_element_id)));
    }
    let mut h = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    if cat.curtain_grids.len() >= MAX_CURTAIN_GRIDS {
        return Err((StatusCode::BAD_REQUEST, format!("curtain grid limit ({MAX_CURTAIN_GRIDS}) reached")));
    }
    let id = cat.next_curtain_grid_id;
    cat.next_curtain_grid_id = id.checked_add(1).ok_or((StatusCode::BAD_REQUEST, "curtain grid id overflow".to_string()))?;

    let before = cat.curtain_grids.clone();
    let rec = CurtainGridRecord {
        id,
        name,
        host_element_id: req.host_element_id,
        axis,
        offset_m,
        span_start_m,
        span_end_m,
        segment_length_m,
        locked: req.locked,
    };
    cat.curtain_grids.push(rec.clone());
    let after = cat.curtain_grids.clone();
    let total = after.len();
    h.push_undo(StudioCommand::CurtainGridsChanged { before, after, before_mullions: None, after_mullions: None });
    drop(cat);
    drop(h);
    drop(w);

    state.emit_studio_event("curtain_grid_created", actor, Some(id), Some("facade".to_string()));
    Ok(CurtainGridCreateResponse { curtain_grid: rec, total_curtain_grids: total })
}

pub(crate) fn delete_curtain_grid_inner(
    state: &StudioState,
    actor: &str,
    id: u32,
) -> Result<CurtainGridDeleteResponse, (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut h = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let Some(pos) = cat.curtain_grids.iter().position(|g| g.id == id) else {
        return Err((StatusCode::NOT_FOUND, format!("curtain grid {id} not found")));
    };
    if cat.curtain_grids[pos].locked {
        return Err((StatusCode::CONFLICT, format!("curtain grid {id} is locked and cannot be deleted")));
    }
    if cat.curtain_mullions.iter().any(|m| m.grid_id == Some(id) && m.locked) {
        return Err((StatusCode::CONFLICT, format!("curtain grid {id} has locked mullions bound to it and cannot be deleted")));
    }

    let before = cat.curtain_grids.clone();
    let before_mullions = cat.curtain_mullions.clone();
    cat.curtain_grids.remove(pos);
    let mullion_count_before = cat.curtain_mullions.len();
    cat.curtain_mullions.retain(|m| m.grid_id != Some(id));
    let pruned_mullions = mullion_count_before.saturating_sub(cat.curtain_mullions.len());
    let after = cat.curtain_grids.clone();
    let after_mullions = cat.curtain_mullions.clone();
    let total = after.len();
    h.push_undo(StudioCommand::CurtainGridsChanged {
        before,
        after,
        before_mullions: Some(before_mullions),
        after_mullions: Some(after_mullions),
    });
    drop(cat);
    drop(h);
    drop(w);

    state.emit_studio_event("curtain_grid_deleted", actor, Some(id), Some("facade".to_string()));
    Ok(CurtainGridDeleteResponse { deleted_curtain_grid_id: id, pruned_mullions, total_curtain_grids: total })
}

pub(crate) async fn get_studio_curtain_grids(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<CurtainGridListResponse>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(list_curtain_grids_inner(&state)?))
}

pub(crate) async fn post_studio_curtain_grid(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CurtainGridCreateRequest>,
) -> Result<(StatusCode, Json<CurtainGridCreateResponse>), (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    let resp = create_curtain_grid_inner(&state, &actor.user, req)?;
    Ok((StatusCode::CREATED, Json(resp)))
}

pub(crate) async fn delete_studio_curtain_grid(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<CurtainGridDeleteResponse>, (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    Ok(Json(delete_curtain_grid_inner(&state, &actor.user, id)?))
}

// ---------------------------------------------------------------------------
// 2. Curtain Mullions (CM)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CurtainMullionRecord {
    pub id: u32,
    pub name: String,
    pub host_element_id: u32,
    pub grid_id: Option<u32>,
    pub profile_kind: String,
    pub width_m: f64,
    pub depth_m: f64,
    pub length_m: f64,
    pub material: String,
    pub section_area_m2: f64,
    pub volume_m3: f64,
    pub locked: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CurtainMullionCreateRequest {
    pub name: String,
    pub host_element_id: u32,
    #[serde(default)]
    pub grid_id: Option<u32>,
    #[serde(default = "default_mullion_profile")]
    pub profile_kind: String,
    pub width_m: f64,
    pub depth_m: f64,
    pub length_m: f64,
    #[serde(default = "default_mullion_material")]
    pub material: String,
    #[serde(default)]
    pub locked: bool,
}

fn default_mullion_profile() -> String {
    "rectangular".to_string()
}

fn default_mullion_material() -> String {
    "Aluminum Anodized".to_string()
}

#[derive(Debug, Clone, Serialize)]
pub struct CurtainMullionListResponse {
    pub total_curtain_mullions: usize,
    pub curtain_mullions: Vec<CurtainMullionRecord>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CurtainMullionCreateResponse {
    pub curtain_mullion: CurtainMullionRecord,
    pub total_curtain_mullions: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct CurtainMullionDeleteResponse {
    pub deleted_mullion_id: u32,
    pub total_curtain_mullions: usize,
}

pub(crate) fn list_curtain_mullions_inner(state: &StudioState) -> Result<CurtainMullionListResponse, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    Ok(CurtainMullionListResponse { total_curtain_mullions: cat.curtain_mullions.len(), curtain_mullions: cat.curtain_mullions.clone() })
}

pub(crate) fn create_curtain_mullion_inner(
    state: &StudioState,
    actor: &str,
    req: CurtainMullionCreateRequest,
) -> Result<CurtainMullionCreateResponse, (StatusCode, String)> {
    let name = validate_short_text("name", &req.name, 1, MAX_SHORT_TEXT_LEN)?;
    let profile_kind = normalize_mullion_profile(&req.profile_kind)?;
    let material = validate_short_text("material", &req.material, 1, MAX_SHORT_TEXT_LEN)?;
    let width_m = validate_finite_range("width_m", req.width_m, MIN_MULLION_DIM_M, MAX_MULLION_WIDTH_M)?;
    let depth_m = validate_finite_range("depth_m", req.depth_m, MIN_MULLION_DIM_M, MAX_MULLION_DEPTH_M)?;
    let length_m = validate_finite_range("length_m", req.length_m, MIN_GRID_SPAN_M, MAX_GRID_SPAN_M)?;
    let section_area_m2 = compute_mullion_section_area(&profile_kind, width_m, depth_m);
    let volume_m3 = section_area_m2 * length_m;

    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let host_exists = w.elements.iter().any(|e| e.id == req.host_element_id && e.placed && is_3d_model_category(e.category));
    if !host_exists {
        return Err((StatusCode::NOT_FOUND, format!("host element {} not found", req.host_element_id)));
    }
    let mut h = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    if let Some(gid) = req.grid_id {
        let grid_matches = cat.curtain_grids.iter().any(|g| g.id == gid && g.host_element_id == req.host_element_id);
        if !grid_matches {
            return Err((StatusCode::NOT_FOUND, format!("curtain grid {gid} not found on host element {}", req.host_element_id)));
        }
    }
    if cat.curtain_mullions.len() >= MAX_CURTAIN_MULLIONS {
        return Err((StatusCode::BAD_REQUEST, format!("curtain mullion limit ({MAX_CURTAIN_MULLIONS}) reached")));
    }
    let id = cat.next_curtain_mullion_id;
    cat.next_curtain_mullion_id = id.checked_add(1).ok_or((StatusCode::BAD_REQUEST, "curtain mullion id overflow".to_string()))?;

    let before = cat.curtain_mullions.clone();
    let rec = CurtainMullionRecord {
        id,
        name,
        host_element_id: req.host_element_id,
        grid_id: req.grid_id,
        profile_kind,
        width_m,
        depth_m,
        length_m,
        material,
        section_area_m2,
        volume_m3,
        locked: req.locked,
    };
    cat.curtain_mullions.push(rec.clone());
    let after = cat.curtain_mullions.clone();
    let total = after.len();
    h.push_undo(StudioCommand::CurtainMullionsChanged { before, after });
    drop(cat);
    drop(h);
    drop(w);

    state.emit_studio_event("curtain_mullion_created", actor, Some(id), Some("facade".to_string()));
    Ok(CurtainMullionCreateResponse { curtain_mullion: rec, total_curtain_mullions: total })
}

pub(crate) fn delete_curtain_mullion_inner(
    state: &StudioState,
    actor: &str,
    id: u32,
) -> Result<CurtainMullionDeleteResponse, (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut h = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let Some(pos) = cat.curtain_mullions.iter().position(|m| m.id == id) else {
        return Err((StatusCode::NOT_FOUND, format!("curtain mullion {id} not found")));
    };
    if cat.curtain_mullions[pos].locked {
        return Err((StatusCode::CONFLICT, format!("curtain mullion {id} is locked and cannot be deleted")));
    }

    let before = cat.curtain_mullions.clone();
    cat.curtain_mullions.remove(pos);
    let after = cat.curtain_mullions.clone();
    let total = after.len();
    h.push_undo(StudioCommand::CurtainMullionsChanged { before, after });
    drop(cat);
    drop(h);
    drop(w);

    state.emit_studio_event("curtain_mullion_deleted", actor, Some(id), Some("facade".to_string()));
    Ok(CurtainMullionDeleteResponse { deleted_mullion_id: id, total_curtain_mullions: total })
}

pub(crate) async fn get_studio_curtain_mullions(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<CurtainMullionListResponse>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(list_curtain_mullions_inner(&state)?))
}

pub(crate) async fn post_studio_curtain_mullion(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CurtainMullionCreateRequest>,
) -> Result<(StatusCode, Json<CurtainMullionCreateResponse>), (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    let resp = create_curtain_mullion_inner(&state, &actor.user, req)?;
    Ok((StatusCode::CREATED, Json(resp)))
}

pub(crate) async fn delete_studio_curtain_mullion(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<CurtainMullionDeleteResponse>, (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    Ok(Json(delete_curtain_mullion_inner(&state, &actor.user, id)?))
}

// ---------------------------------------------------------------------------
// 3. Wall Sweeps & Reveals (WS)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WallSweepRecord {
    pub id: u32,
    pub name: String,
    pub host_element_id: u32,
    pub sweep_kind: String,
    pub is_subtractive: bool,
    pub orientation: String,
    pub profile_name: String,
    pub elevation_offset_m: f64,
    pub width_m: f64,
    pub depth_m: f64,
    pub length_m: f64,
    pub material: String,
    pub volume_m3: f64,
    pub locked: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WallSweepCreateRequest {
    pub name: String,
    pub host_element_id: u32,
    #[serde(default = "default_sweep_kind")]
    pub sweep_kind: String,
    #[serde(default = "default_sweep_orientation")]
    pub orientation: String,
    #[serde(default = "default_profile_name")]
    pub profile_name: String,
    #[serde(default)]
    pub elevation_offset_m: f64,
    pub width_m: f64,
    pub depth_m: f64,
    pub length_m: f64,
    #[serde(default = "default_sweep_material")]
    pub material: String,
    #[serde(default)]
    pub locked: bool,
}

fn default_sweep_kind() -> String {
    "sweep".to_string()
}

fn default_sweep_orientation() -> String {
    "horizontal".to_string()
}

fn default_profile_name() -> String {
    "Cornice Standard".to_string()
}

fn default_sweep_material() -> String {
    "Precast Concrete".to_string()
}

#[derive(Debug, Clone, Serialize)]
pub struct WallSweepListResponse {
    pub total_wall_sweeps: usize,
    pub wall_sweeps: Vec<WallSweepRecord>,
}

#[derive(Debug, Clone, Serialize)]
pub struct WallSweepCreateResponse {
    pub wall_sweep: WallSweepRecord,
    pub total_wall_sweeps: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct WallSweepDeleteResponse {
    pub deleted_wall_sweep_id: u32,
    pub total_wall_sweeps: usize,
}

pub(crate) fn list_wall_sweeps_inner(state: &StudioState) -> Result<WallSweepListResponse, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    Ok(WallSweepListResponse { total_wall_sweeps: cat.wall_sweeps.len(), wall_sweeps: cat.wall_sweeps.clone() })
}

pub(crate) fn create_wall_sweep_inner(
    state: &StudioState,
    actor: &str,
    req: WallSweepCreateRequest,
) -> Result<WallSweepCreateResponse, (StatusCode, String)> {
    let name = validate_short_text("name", &req.name, 1, MAX_SHORT_TEXT_LEN)?;
    let sweep_kind = normalize_sweep_kind(&req.sweep_kind)?;
    let orientation = normalize_sweep_orientation(&req.orientation)?;
    let profile_name = validate_short_text("profile_name", &req.profile_name, 1, MAX_SHORT_TEXT_LEN)?;
    let material = validate_short_text("material", &req.material, 1, MAX_SHORT_TEXT_LEN)?;
    let elevation_offset_m = validate_finite_range("elevation_offset_m", req.elevation_offset_m, -50.0, 500.0)?;
    let width_m = validate_finite_range("width_m", req.width_m, MIN_SWEEP_DIM_M, MAX_SWEEP_DIM_M)?;
    let depth_m = validate_finite_range("depth_m", req.depth_m, MIN_SWEEP_DIM_M, MAX_SWEEP_DIM_M)?;
    let length_m = validate_finite_range("length_m", req.length_m, MIN_GRID_SPAN_M, MAX_GRID_SPAN_M)?;
    let is_subtractive = sweep_kind == "reveal";
    let volume_m3 = width_m * depth_m * length_m;

    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let host_exists = w.elements.iter().any(|e| e.id == req.host_element_id && e.placed && is_3d_model_category(e.category));
    if !host_exists {
        return Err((StatusCode::NOT_FOUND, format!("host element {} not found", req.host_element_id)));
    }
    let mut h = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    if cat.wall_sweeps.len() >= MAX_WALL_SWEEPS {
        return Err((StatusCode::BAD_REQUEST, format!("wall sweep limit ({MAX_WALL_SWEEPS}) reached")));
    }
    let id = cat.next_wall_sweep_id;
    cat.next_wall_sweep_id = id.checked_add(1).ok_or((StatusCode::BAD_REQUEST, "wall sweep id overflow".to_string()))?;

    let before = cat.wall_sweeps.clone();
    let rec = WallSweepRecord {
        id,
        name,
        host_element_id: req.host_element_id,
        sweep_kind,
        is_subtractive,
        orientation,
        profile_name,
        elevation_offset_m,
        width_m,
        depth_m,
        length_m,
        material,
        volume_m3,
        locked: req.locked,
    };
    cat.wall_sweeps.push(rec.clone());
    let after = cat.wall_sweeps.clone();
    let total = after.len();
    h.push_undo(StudioCommand::WallSweepsChanged { before, after });
    drop(cat);
    drop(h);
    drop(w);

    state.emit_studio_event("wall_sweep_created", actor, Some(id), Some("facade".to_string()));
    Ok(WallSweepCreateResponse { wall_sweep: rec, total_wall_sweeps: total })
}

pub(crate) fn delete_wall_sweep_inner(state: &StudioState, actor: &str, id: u32) -> Result<WallSweepDeleteResponse, (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut h = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let Some(pos) = cat.wall_sweeps.iter().position(|s| s.id == id) else {
        return Err((StatusCode::NOT_FOUND, format!("wall sweep {id} not found")));
    };
    if cat.wall_sweeps[pos].locked {
        return Err((StatusCode::CONFLICT, format!("wall sweep {id} is locked and cannot be deleted")));
    }

    let before = cat.wall_sweeps.clone();
    cat.wall_sweeps.remove(pos);
    let after = cat.wall_sweeps.clone();
    let total = after.len();
    h.push_undo(StudioCommand::WallSweepsChanged { before, after });
    drop(cat);
    drop(h);
    drop(w);

    state.emit_studio_event("wall_sweep_deleted", actor, Some(id), Some("facade".to_string()));
    Ok(WallSweepDeleteResponse { deleted_wall_sweep_id: id, total_wall_sweeps: total })
}

pub(crate) async fn get_studio_wall_sweeps(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<WallSweepListResponse>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(list_wall_sweeps_inner(&state)?))
}

pub(crate) async fn post_studio_wall_sweep(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<WallSweepCreateRequest>,
) -> Result<(StatusCode, Json<WallSweepCreateResponse>), (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    let resp = create_wall_sweep_inner(&state, &actor.user, req)?;
    Ok((StatusCode::CREATED, Json(resp)))
}

pub(crate) async fn delete_studio_wall_sweep(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<WallSweepDeleteResponse>, (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    Ok(Json(delete_wall_sweep_inner(&state, &actor.user, id)?))
}

// ---------------------------------------------------------------------------
// 4. MCP Adapters (#214-#216)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CurtainGridMcpRequest {
    pub action: String,
    #[serde(default)]
    pub curtain_grid_id: Option<u32>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub host_element_id: Option<u32>,
    #[serde(default)]
    pub axis: Option<String>,
    #[serde(default)]
    pub offset_m: Option<f64>,
    #[serde(default)]
    pub span_start_m: Option<f64>,
    #[serde(default)]
    pub span_end_m: Option<f64>,
    #[serde(default)]
    pub locked: Option<bool>,
}

pub(crate) fn mcp_manage_curtain_grids(
    state: &StudioState,
    actor: &str,
    role: Role,
    req: CurtainGridMcpRequest,
) -> Result<(serde_json::Value, String), (StatusCode, String)> {
    match req.action.trim().to_ascii_lowercase().as_str() {
        "list" => {
            let resp = list_curtain_grids_inner(state)?;
            let summary = format!("Listed {} curtain grid(s).", resp.total_curtain_grids);
            let val = serde_json::to_value(&resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            Ok((val, summary))
        }
        "create" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "editor role required to create curtain grids".to_string()));
            }
            let create_req = CurtainGridCreateRequest {
                name: req.name.ok_or((StatusCode::BAD_REQUEST, "name is required for action 'create'".to_string()))?,
                host_element_id: req
                    .host_element_id
                    .ok_or((StatusCode::BAD_REQUEST, "host_element_id is required for action 'create'".to_string()))?,
                axis: req.axis.unwrap_or_else(default_grid_axis),
                offset_m: req.offset_m.ok_or((StatusCode::BAD_REQUEST, "offset_m is required for action 'create'".to_string()))?,
                span_start_m: req.span_start_m.unwrap_or(0.0),
                span_end_m: req.span_end_m.ok_or((StatusCode::BAD_REQUEST, "span_end_m is required for action 'create'".to_string()))?,
                locked: req.locked.unwrap_or(false),
            };
            let resp = create_curtain_grid_inner(state, actor, create_req)?;
            let summary = format!(
                "Created curtain grid #{} '{}' ({}, {:.2} m).",
                resp.curtain_grid.id, resp.curtain_grid.name, resp.curtain_grid.axis, resp.curtain_grid.segment_length_m
            );
            let val = serde_json::to_value(&resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            Ok((val, summary))
        }
        "delete" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "editor role required to delete curtain grids".to_string()));
            }
            let id = req.curtain_grid_id.ok_or((StatusCode::BAD_REQUEST, "curtain_grid_id is required for action 'delete'".to_string()))?;
            let resp = delete_curtain_grid_inner(state, actor, id)?;
            let summary = format!(
                "Deleted curtain grid #{id} (pruned {} bound mullions; {} remaining).",
                resp.pruned_mullions, resp.total_curtain_grids
            );
            let val = serde_json::to_value(&resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            Ok((val, summary))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{other}'; expected 'list', 'create', or 'delete'"))),
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CurtainMullionMcpRequest {
    pub action: String,
    #[serde(default)]
    pub mullion_id: Option<u32>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub host_element_id: Option<u32>,
    #[serde(default)]
    pub grid_id: Option<u32>,
    #[serde(default)]
    pub profile_kind: Option<String>,
    #[serde(default)]
    pub width_m: Option<f64>,
    #[serde(default)]
    pub depth_m: Option<f64>,
    #[serde(default)]
    pub length_m: Option<f64>,
    #[serde(default)]
    pub material: Option<String>,
    #[serde(default)]
    pub locked: Option<bool>,
}

pub(crate) fn mcp_manage_curtain_mullions(
    state: &StudioState,
    actor: &str,
    role: Role,
    req: CurtainMullionMcpRequest,
) -> Result<(serde_json::Value, String), (StatusCode, String)> {
    match req.action.trim().to_ascii_lowercase().as_str() {
        "list" => {
            let resp = list_curtain_mullions_inner(state)?;
            let summary = format!("Listed {} curtain mullion(s).", resp.total_curtain_mullions);
            let val = serde_json::to_value(&resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            Ok((val, summary))
        }
        "create" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "editor role required to create curtain mullions".to_string()));
            }
            let create_req = CurtainMullionCreateRequest {
                name: req.name.ok_or((StatusCode::BAD_REQUEST, "name is required for action 'create'".to_string()))?,
                host_element_id: req
                    .host_element_id
                    .ok_or((StatusCode::BAD_REQUEST, "host_element_id is required for action 'create'".to_string()))?,
                grid_id: req.grid_id,
                profile_kind: req.profile_kind.unwrap_or_else(default_mullion_profile),
                width_m: req.width_m.ok_or((StatusCode::BAD_REQUEST, "width_m is required for action 'create'".to_string()))?,
                depth_m: req.depth_m.ok_or((StatusCode::BAD_REQUEST, "depth_m is required for action 'create'".to_string()))?,
                length_m: req.length_m.ok_or((StatusCode::BAD_REQUEST, "length_m is required for action 'create'".to_string()))?,
                material: req.material.unwrap_or_else(default_mullion_material),
                locked: req.locked.unwrap_or(false),
            };
            let resp = create_curtain_mullion_inner(state, actor, create_req)?;
            let summary = format!(
                "Created curtain mullion #{} '{}' ({}, {:.4} m3).",
                resp.curtain_mullion.id, resp.curtain_mullion.name, resp.curtain_mullion.profile_kind, resp.curtain_mullion.volume_m3
            );
            let val = serde_json::to_value(&resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            Ok((val, summary))
        }
        "delete" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "editor role required to delete curtain mullions".to_string()));
            }
            let id = req.mullion_id.ok_or((StatusCode::BAD_REQUEST, "mullion_id is required for action 'delete'".to_string()))?;
            let resp = delete_curtain_mullion_inner(state, actor, id)?;
            let summary = format!("Deleted curtain mullion #{id} ({} remaining).", resp.total_curtain_mullions);
            let val = serde_json::to_value(&resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            Ok((val, summary))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{other}'; expected 'list', 'create', or 'delete'"))),
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WallSweepMcpRequest {
    pub action: String,
    #[serde(default)]
    pub wall_sweep_id: Option<u32>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub host_element_id: Option<u32>,
    #[serde(default)]
    pub sweep_kind: Option<String>,
    #[serde(default)]
    pub orientation: Option<String>,
    #[serde(default)]
    pub profile_name: Option<String>,
    #[serde(default)]
    pub elevation_offset_m: Option<f64>,
    #[serde(default)]
    pub width_m: Option<f64>,
    #[serde(default)]
    pub depth_m: Option<f64>,
    #[serde(default)]
    pub length_m: Option<f64>,
    #[serde(default)]
    pub material: Option<String>,
    #[serde(default)]
    pub locked: Option<bool>,
}

pub(crate) fn mcp_manage_wall_sweeps(
    state: &StudioState,
    actor: &str,
    role: Role,
    req: WallSweepMcpRequest,
) -> Result<(serde_json::Value, String), (StatusCode, String)> {
    match req.action.trim().to_ascii_lowercase().as_str() {
        "list" => {
            let resp = list_wall_sweeps_inner(state)?;
            let summary = format!("Listed {} wall sweep(s)/reveal(s).", resp.total_wall_sweeps);
            let val = serde_json::to_value(&resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            Ok((val, summary))
        }
        "create" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "editor role required to create wall sweeps".to_string()));
            }
            let create_req = WallSweepCreateRequest {
                name: req.name.ok_or((StatusCode::BAD_REQUEST, "name is required for action 'create'".to_string()))?,
                host_element_id: req
                    .host_element_id
                    .ok_or((StatusCode::BAD_REQUEST, "host_element_id is required for action 'create'".to_string()))?,
                sweep_kind: req.sweep_kind.unwrap_or_else(default_sweep_kind),
                orientation: req.orientation.unwrap_or_else(default_sweep_orientation),
                profile_name: req.profile_name.unwrap_or_else(default_profile_name),
                elevation_offset_m: req.elevation_offset_m.unwrap_or(0.0),
                width_m: req.width_m.ok_or((StatusCode::BAD_REQUEST, "width_m is required for action 'create'".to_string()))?,
                depth_m: req.depth_m.ok_or((StatusCode::BAD_REQUEST, "depth_m is required for action 'create'".to_string()))?,
                length_m: req.length_m.ok_or((StatusCode::BAD_REQUEST, "length_m is required for action 'create'".to_string()))?,
                material: req.material.unwrap_or_else(default_sweep_material),
                locked: req.locked.unwrap_or(false),
            };
            let resp = create_wall_sweep_inner(state, actor, create_req)?;
            let summary = format!(
                "Created wall {} #{} '{}' ({:.4} m3).",
                resp.wall_sweep.sweep_kind, resp.wall_sweep.id, resp.wall_sweep.name, resp.wall_sweep.volume_m3
            );
            let val = serde_json::to_value(&resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            Ok((val, summary))
        }
        "delete" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "editor role required to delete wall sweeps".to_string()));
            }
            let id = req.wall_sweep_id.ok_or((StatusCode::BAD_REQUEST, "wall_sweep_id is required for action 'delete'".to_string()))?;
            let resp = delete_wall_sweep_inner(state, actor, id)?;
            let summary = format!("Deleted wall sweep #{id} ({} remaining).", resp.total_wall_sweeps);
            let val = serde_json::to_value(&resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            Ok((val, summary))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{other}'; expected 'list', 'create', or 'delete'"))),
    }
}
