//! Phase 70 — Revit Openings Suite (Shaft Openings, Wall Openings, Floor/Slab Openings):
//! 1. Shaft Openings (`SH`)
//!    (`GET/POST /api/studio/openings/shafts`, `DELETE /api/studio/openings/shafts/{id}`, MCP `#211 revcraft_manage_shaft_openings`)
//! 2. Wall Openings (`WO`)
//!    (`GET/POST /api/studio/openings/walls`, `DELETE /api/studio/openings/walls/{id}`, MCP `#212 revcraft_manage_wall_openings`)
//! 3. Floor/Slab Openings (`FO`)
//!    (`GET/POST /api/studio/openings/floors`, `DELETE /api/studio/openings/floors/{id}`, MCP `#213 revcraft_manage_floor_openings`)

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use revcraft_cloud_workshare::Role;
use serde::{Deserialize, Serialize};

use crate::phase5::StudioCatalog;
use crate::{MAX_COORD_M, StudioCommand, StudioState, is_3d_model_category, require_studio_role};

pub const MAX_SHAFT_OPENINGS: usize = 256;
pub const MAX_WALL_OPENINGS: usize = 512;
pub const MAX_FLOOR_OPENINGS: usize = 256;
pub const MAX_SHORT_TEXT_LEN: usize = 128;
pub const MIN_POLYGON_VERTICES: usize = 3;
pub const MAX_POLYGON_VERTICES: usize = 64;
pub const MIN_AREA_M2: f64 = 1e-4;
pub const MIN_SEGMENT_LEN_M: f64 = 0.01;
pub const MIN_OPENING_DIM_M: f64 = 0.1;
pub const MAX_WALL_OPENING_DIM_M: f64 = 50.0;
pub const MAX_SHAFT_HEIGHT_M: f64 = 2000.0;

fn validate_point_2d(label: &str, p: [f64; 2]) -> Result<(), (StatusCode, String)> {
    for v in p {
        if !v.is_finite() || v.abs() > MAX_COORD_M {
            return Err((StatusCode::BAD_REQUEST, format!("{label} coordinates must be finite within +/-{MAX_COORD_M} m limit")));
        }
    }
    Ok(())
}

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

fn seg_orient(a: [f64; 2], b: [f64; 2], c: [f64; 2]) -> f64 {
    (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
}

fn point_on_segment(a: [f64; 2], b: [f64; 2], p: [f64; 2]) -> bool {
    let eps = 1e-9;
    p[0] >= a[0].min(b[0]) - eps && p[0] <= a[0].max(b[0]) + eps && p[1] >= a[1].min(b[1]) - eps && p[1] <= a[1].max(b[1]) + eps
}

fn segments_intersect(a: [f64; 2], b: [f64; 2], c: [f64; 2], d: [f64; 2]) -> bool {
    let eps = 1e-9;
    let o1 = seg_orient(a, b, c);
    let o2 = seg_orient(a, b, d);
    let o3 = seg_orient(c, d, a);
    let o4 = seg_orient(c, d, b);
    if ((o1 > eps && o2 < -eps) || (o1 < -eps && o2 > eps)) && ((o3 > eps && o4 < -eps) || (o3 < -eps && o4 > eps)) {
        return true;
    }
    (o1.abs() <= eps && point_on_segment(a, b, c))
        || (o2.abs() <= eps && point_on_segment(a, b, d))
        || (o3.abs() <= eps && point_on_segment(c, d, a))
        || (o4.abs() <= eps && point_on_segment(c, d, b))
}

/// Compute polygon area (relative-origin-shifted shoelace formula) and closed perimeter.
/// Rejects degenerate/duplicate edges (< MIN_SEGMENT_LEN_M) and self-intersecting polygons.
fn polygon_area_and_perimeter(pts: &[[f64; 2]]) -> Result<(f64, f64), (StatusCode, String)> {
    if pts.len() < MIN_POLYGON_VERTICES || pts.len() > MAX_POLYGON_VERTICES {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("boundary_m must contain between {MIN_POLYGON_VERTICES} and {MAX_POLYGON_VERTICES} vertices"),
        ));
    }
    for (idx, p) in pts.iter().enumerate() {
        validate_point_2d(&format!("boundary_m[{idx}]"), *p)?;
    }
    let origin = pts[0];
    let n = pts.len();
    let mut sum = 0.0_f64;
    let mut perimeter = 0.0_f64;
    for i in 0..n {
        let a = pts[i];
        let b = pts[(i + 1) % n];
        let edge_len = (b[0] - a[0]).hypot(b[1] - a[1]);
        if !edge_len.is_finite() || edge_len < MIN_SEGMENT_LEN_M {
            return Err((
                StatusCode::BAD_REQUEST,
                format!("opening boundary edge {i} must have length >= {MIN_SEGMENT_LEN_M} m (no duplicate vertices)"),
            ));
        }
        let ax = a[0] - origin[0];
        let ay = a[1] - origin[1];
        let bx = b[0] - origin[0];
        let by = b[1] - origin[1];
        sum += ax * by - bx * ay;
        perimeter += edge_len;
    }
    for i in 0..n {
        let a = pts[i];
        let b = pts[(i + 1) % n];
        for j in (i + 2)..n {
            if i == 0 && j == n - 1 {
                continue;
            }
            let c = pts[j];
            let d = pts[(j + 1) % n];
            if segments_intersect(a, b, c, d) {
                return Err((StatusCode::BAD_REQUEST, "opening boundary polygon must not self-intersect".to_string()));
            }
        }
    }
    let area = 0.5 * sum.abs();
    if !area.is_finite() || area < MIN_AREA_M2 {
        return Err((StatusCode::BAD_REQUEST, format!("opening boundary must be non-degenerate with area >= {MIN_AREA_M2} m2")));
    }
    if !perimeter.is_finite() || perimeter < MIN_SEGMENT_LEN_M {
        return Err((StatusCode::BAD_REQUEST, "opening boundary perimeter must be finite and positive".to_string()));
    }
    Ok((area, perimeter))
}

/// Prune hosted Wall Openings and Floor Openings when their host element is deleted or replaced.
pub(crate) fn prune_element_openings(cat: &mut StudioCatalog, element_id: u32) {
    cat.wall_openings.retain(|_, wo| wo.host_element_id != element_id);
    cat.floor_openings.retain(|_, fo| fo.host_element_id != Some(element_id));
}

// ---------------------------------------------------------------------------
// 1. Shaft Openings (SH)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioShaftOpening {
    pub id: u32,
    pub name: String,
    pub shaft_kind: String,
    pub base_level: String,
    pub top_level: String,
    pub base_elevation_m: f64,
    pub top_elevation_m: f64,
    pub height_m: f64,
    pub boundary_m: Vec<[f64; 2]>,
    pub area_m2: f64,
    pub perimeter_m: f64,
    pub volume_m3: f64,
    pub locked: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateShaftOpeningRequest {
    pub name: String,
    #[serde(default)]
    pub shaft_kind: Option<String>,
    #[serde(default)]
    pub base_level: Option<String>,
    #[serde(default)]
    pub top_level: Option<String>,
    pub base_elevation_m: f64,
    pub top_elevation_m: f64,
    pub boundary_m: Vec<[f64; 2]>,
    #[serde(default)]
    pub locked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ListShaftOpeningsResponse {
    pub shaft_openings: Vec<StudioShaftOpening>,
    pub total_shaft_openings: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateShaftOpeningResponse {
    pub shaft_opening: StudioShaftOpening,
    pub total_shaft_openings: usize,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeleteShaftOpeningResponse {
    pub deleted_shaft_opening_id: u32,
    pub total_shaft_openings: usize,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

fn normalize_shaft_kind(raw: Option<&str>) -> Result<String, (StatusCode, String)> {
    match raw.map(str::trim).unwrap_or("elevator").to_ascii_lowercase().as_str() {
        "elevator" => Ok("elevator".to_string()),
        "stair" => Ok("stair".to_string()),
        "mep_riser" => Ok("mep_riser".to_string()),
        "atrium" => Ok("atrium".to_string()),
        "utility" => Ok("utility".to_string()),
        _ => Err((StatusCode::BAD_REQUEST, "shaft_kind must be 'elevator', 'stair', 'mep_riser', 'atrium', or 'utility'".to_string())),
    }
}

pub(crate) async fn list_shaft_openings(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<ListShaftOpeningsResponse>, (StatusCode, String)> {
    let _actor = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(list_shaft_openings_inner(&state)?))
}

pub(crate) fn list_shaft_openings_inner(state: &StudioState) -> Result<ListShaftOpeningsResponse, (StatusCode, String)> {
    let _w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let shaft_openings: Vec<StudioShaftOpening> = cat.shaft_openings.values().cloned().collect();
    let total_shaft_openings = shaft_openings.len();
    Ok(ListShaftOpeningsResponse { shaft_openings, total_shaft_openings })
}

pub(crate) async fn create_shaft_opening(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateShaftOpeningRequest>,
) -> Result<(StatusCode, Json<CreateShaftOpeningResponse>), (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    let resp = create_shaft_opening_inner(&state, &actor.user, req)?;
    Ok((StatusCode::CREATED, Json(resp)))
}

pub(crate) fn create_shaft_opening_inner(
    state: &StudioState,
    actor: &str,
    req: CreateShaftOpeningRequest,
) -> Result<CreateShaftOpeningResponse, (StatusCode, String)> {
    let name = validate_short_text("name", &req.name, 1, MAX_SHORT_TEXT_LEN)?;
    let shaft_kind = normalize_shaft_kind(req.shaft_kind.as_deref())?;
    let base_level = match req.base_level.as_deref() {
        Some(v) => validate_short_text("base_level", v, 1, MAX_SHORT_TEXT_LEN)?,
        None => "Level 1".to_string(),
    };
    let top_level = match req.top_level.as_deref() {
        Some(v) => validate_short_text("top_level", v, 1, MAX_SHORT_TEXT_LEN)?,
        None => "Level 2".to_string(),
    };
    let base_elevation_m = validate_finite_range("base_elevation_m", req.base_elevation_m, -MAX_COORD_M, MAX_COORD_M)?;
    let top_elevation_m = validate_finite_range("top_elevation_m", req.top_elevation_m, -MAX_COORD_M, MAX_COORD_M)?;
    let height_m = top_elevation_m - base_elevation_m;
    if !height_m.is_finite() || height_m < MIN_OPENING_DIM_M || height_m > MAX_SHAFT_HEIGHT_M {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("top_elevation_m - base_elevation_m must be within {MIN_OPENING_DIM_M}..={MAX_SHAFT_HEIGHT_M} m"),
        ));
    }
    let (area_m2, perimeter_m) = polygon_area_and_perimeter(&req.boundary_m)?;
    let volume_m3 = area_m2 * height_m;
    if !volume_m3.is_finite() || volume_m3 <= 0.0 {
        return Err((StatusCode::BAD_REQUEST, "shaft opening volume must be finite and positive".to_string()));
    }

    // Canonical lock order: writer -> history -> catalog
    let _w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    if cat.shaft_openings.len() >= MAX_SHAFT_OPENINGS {
        return Err((StatusCode::BAD_REQUEST, format!("shaft opening count exceeds limit ({MAX_SHAFT_OPENINGS})")));
    }

    let id = cat.next_shaft_opening_id;
    cat.next_shaft_opening_id = cat
        .next_shaft_opening_id
        .checked_add(1)
        .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "shaft opening ID overflow".to_string()))?;

    let shaft_opening = StudioShaftOpening {
        id,
        name,
        shaft_kind,
        base_level,
        top_level,
        base_elevation_m,
        top_elevation_m,
        height_m,
        boundary_m: req.boundary_m,
        area_m2,
        perimeter_m,
        volume_m3,
        locked: req.locked,
    };
    cat.shaft_openings.insert(id, shaft_opening.clone());
    hist.push_undo(StudioCommand::ShaftOpeningsChanged { changes: vec![(id, None, Some(shaft_opening.clone()))] });
    let total_shaft_openings = cat.shaft_openings.len();
    let (undo_depth, redo_depth) = (hist.undo_stack.len(), hist.redo_stack.len());
    drop(cat);
    drop(hist);

    state.emit_studio_event(
        "shaft_opening_created",
        actor,
        None,
        Some(format!(
            "created shaft opening #{} '{}' ({}, {:.2} m2 x {:.2} m)",
            shaft_opening.id, shaft_opening.name, shaft_opening.shaft_kind, shaft_opening.area_m2, shaft_opening.height_m
        )),
    );
    Ok(CreateShaftOpeningResponse { shaft_opening, total_shaft_openings, undo_depth, redo_depth })
}

pub(crate) async fn delete_shaft_opening(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(shaft_opening_id): Path<u32>,
) -> Result<Json<DeleteShaftOpeningResponse>, (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    Ok(Json(delete_shaft_opening_inner(&state, &actor.user, shaft_opening_id)?))
}

pub(crate) fn delete_shaft_opening_inner(
    state: &StudioState,
    actor: &str,
    shaft_opening_id: u32,
) -> Result<DeleteShaftOpeningResponse, (StatusCode, String)> {
    // Canonical lock order: writer -> history -> catalog
    let _w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let existing = cat
        .shaft_openings
        .get(&shaft_opening_id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("shaft opening {shaft_opening_id} not found")))?;
    if existing.locked {
        return Err((StatusCode::CONFLICT, format!("shaft opening {shaft_opening_id} is locked and cannot be deleted")));
    }
    let removed = cat
        .shaft_openings
        .remove(&shaft_opening_id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("shaft opening {shaft_opening_id} not found")))?;
    hist.push_undo(StudioCommand::ShaftOpeningsChanged { changes: vec![(shaft_opening_id, Some(removed), None)] });
    let total_shaft_openings = cat.shaft_openings.len();
    let (undo_depth, redo_depth) = (hist.undo_stack.len(), hist.redo_stack.len());
    drop(cat);
    drop(hist);

    state.emit_studio_event("shaft_opening_deleted", actor, None, Some(format!("deleted shaft opening #{shaft_opening_id}")));
    Ok(DeleteShaftOpeningResponse { deleted_shaft_opening_id: shaft_opening_id, total_shaft_openings, undo_depth, redo_depth })
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShaftOpeningMcpRequest {
    pub action: String,
    #[serde(default)]
    pub shaft_opening_id: Option<u32>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub shaft_kind: Option<String>,
    #[serde(default)]
    pub base_level: Option<String>,
    #[serde(default)]
    pub top_level: Option<String>,
    #[serde(default)]
    pub base_elevation_m: Option<f64>,
    #[serde(default)]
    pub top_elevation_m: Option<f64>,
    #[serde(default)]
    pub boundary_m: Option<Vec<[f64; 2]>>,
    #[serde(default)]
    pub locked: Option<bool>,
}

pub(crate) fn mcp_manage_shaft_openings(
    state: &StudioState,
    actor: &str,
    actor_role: Role,
    req: ShaftOpeningMcpRequest,
) -> Result<(serde_json::Value, String), (StatusCode, String)> {
    match req.action.trim().to_ascii_lowercase().as_str() {
        "list" => {
            let resp = list_shaft_openings_inner(state)?;
            let summary = format!("Listed {} shaft opening(s).", resp.total_shaft_openings);
            let val = serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            Ok((val, summary))
        }
        "create" => {
            if !matches!(actor_role, Role::Editor | Role::Admin) {
                return Err((StatusCode::FORBIDDEN, "shaft opening create requires Editor or Admin role".to_string()));
            }
            let name = req.name.ok_or_else(|| (StatusCode::BAD_REQUEST, "name is required for action 'create'".to_string()))?;
            let base_elevation_m = req
                .base_elevation_m
                .ok_or_else(|| (StatusCode::BAD_REQUEST, "base_elevation_m is required for action 'create'".to_string()))?;
            let top_elevation_m = req
                .top_elevation_m
                .ok_or_else(|| (StatusCode::BAD_REQUEST, "top_elevation_m is required for action 'create'".to_string()))?;
            let boundary_m =
                req.boundary_m.ok_or_else(|| (StatusCode::BAD_REQUEST, "boundary_m is required for action 'create'".to_string()))?;
            let resp = create_shaft_opening_inner(
                state,
                actor,
                CreateShaftOpeningRequest {
                    name,
                    shaft_kind: req.shaft_kind,
                    base_level: req.base_level,
                    top_level: req.top_level,
                    base_elevation_m,
                    top_elevation_m,
                    boundary_m,
                    locked: req.locked.unwrap_or(false),
                },
            )?;
            let summary = format!(
                "Created shaft opening #{} '{}' ({:.2} m2 x {:.2} m = {:.2} m3).",
                resp.shaft_opening.id,
                resp.shaft_opening.name,
                resp.shaft_opening.area_m2,
                resp.shaft_opening.height_m,
                resp.shaft_opening.volume_m3
            );
            let val = serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            Ok((val, summary))
        }
        "delete" => {
            if !matches!(actor_role, Role::Editor | Role::Admin) {
                return Err((StatusCode::FORBIDDEN, "shaft opening delete requires Editor or Admin role".to_string()));
            }
            let sh_id = req
                .shaft_opening_id
                .ok_or_else(|| (StatusCode::BAD_REQUEST, "shaft_opening_id is required for action 'delete'".to_string()))?;
            let resp = delete_shaft_opening_inner(state, actor, sh_id)?;
            let summary = format!("Deleted shaft opening #{sh_id}.");
            let val = serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            Ok((val, summary))
        }
        _ => Err((StatusCode::BAD_REQUEST, "unknown action: expected 'create', 'delete', or 'list'".to_string())),
    }
}

// ---------------------------------------------------------------------------
// 2. Wall Openings (WO)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioWallOpening {
    pub id: u32,
    pub name: String,
    pub host_element_id: u32,
    pub opening_kind: String,
    pub width_m: f64,
    pub height_m: f64,
    pub sill_height_m: f64,
    pub offset_along_wall_m: f64,
    pub area_m2: f64,
    pub locked: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateWallOpeningRequest {
    pub name: String,
    pub host_element_id: u32,
    #[serde(default)]
    pub opening_kind: Option<String>,
    pub width_m: f64,
    pub height_m: f64,
    #[serde(default)]
    pub sill_height_m: Option<f64>,
    #[serde(default)]
    pub offset_along_wall_m: Option<f64>,
    #[serde(default)]
    pub locked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ListWallOpeningsResponse {
    pub wall_openings: Vec<StudioWallOpening>,
    pub total_wall_openings: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateWallOpeningResponse {
    pub wall_opening: StudioWallOpening,
    pub total_wall_openings: usize,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeleteWallOpeningResponse {
    pub deleted_wall_opening_id: u32,
    pub total_wall_openings: usize,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

fn normalize_wall_opening_kind(raw: Option<&str>) -> Result<String, (StatusCode, String)> {
    match raw.map(str::trim).unwrap_or("rectangular").to_ascii_lowercase().as_str() {
        "rectangular" => Ok("rectangular".to_string()),
        "pass_through" => Ok("pass_through".to_string()),
        "structural_chase" => Ok("structural_chase".to_string()),
        "louver" => Ok("louver".to_string()),
        _ => Err((
            StatusCode::BAD_REQUEST,
            "opening_kind must be 'rectangular', 'pass_through', 'structural_chase', or 'louver'".to_string(),
        )),
    }
}

pub(crate) async fn list_wall_openings(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<ListWallOpeningsResponse>, (StatusCode, String)> {
    let _actor = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(list_wall_openings_inner(&state)?))
}

pub(crate) fn list_wall_openings_inner(state: &StudioState) -> Result<ListWallOpeningsResponse, (StatusCode, String)> {
    let _w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let wall_openings: Vec<StudioWallOpening> = cat.wall_openings.values().cloned().collect();
    let total_wall_openings = wall_openings.len();
    Ok(ListWallOpeningsResponse { wall_openings, total_wall_openings })
}

pub(crate) async fn create_wall_opening(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateWallOpeningRequest>,
) -> Result<(StatusCode, Json<CreateWallOpeningResponse>), (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    let resp = create_wall_opening_inner(&state, &actor.user, req)?;
    Ok((StatusCode::CREATED, Json(resp)))
}

pub(crate) fn create_wall_opening_inner(
    state: &StudioState,
    actor: &str,
    req: CreateWallOpeningRequest,
) -> Result<CreateWallOpeningResponse, (StatusCode, String)> {
    let name = validate_short_text("name", &req.name, 1, MAX_SHORT_TEXT_LEN)?;
    let opening_kind = normalize_wall_opening_kind(req.opening_kind.as_deref())?;
    let width_m = validate_finite_range("width_m", req.width_m, MIN_OPENING_DIM_M, MAX_WALL_OPENING_DIM_M)?;
    let height_m = validate_finite_range("height_m", req.height_m, MIN_OPENING_DIM_M, MAX_WALL_OPENING_DIM_M)?;
    let sill_height_m = validate_finite_range("sill_height_m", req.sill_height_m.unwrap_or(0.0), 0.0, MAX_WALL_OPENING_DIM_M)?;
    let offset_along_wall_m =
        validate_finite_range("offset_along_wall_m", req.offset_along_wall_m.unwrap_or(0.0), -MAX_COORD_M, MAX_COORD_M)?;
    let area_m2 = width_m * height_m;
    if !area_m2.is_finite() || area_m2 < MIN_AREA_M2 {
        return Err((StatusCode::BAD_REQUEST, "wall opening area must be finite and positive".to_string()));
    }

    // Canonical lock order: writer -> history -> catalog
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    if !w.elements.iter().any(|e| e.id == req.host_element_id && e.placed && is_3d_model_category(e.category)) {
        return Err((StatusCode::NOT_FOUND, format!("host element {} not found", req.host_element_id)));
    }
    if cat.wall_openings.len() >= MAX_WALL_OPENINGS {
        return Err((StatusCode::BAD_REQUEST, format!("wall opening count exceeds limit ({MAX_WALL_OPENINGS})")));
    }

    let id = cat.next_wall_opening_id;
    cat.next_wall_opening_id = cat
        .next_wall_opening_id
        .checked_add(1)
        .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "wall opening ID overflow".to_string()))?;

    let wall_opening = StudioWallOpening {
        id,
        name,
        host_element_id: req.host_element_id,
        opening_kind,
        width_m,
        height_m,
        sill_height_m,
        offset_along_wall_m,
        area_m2,
        locked: req.locked,
    };
    cat.wall_openings.insert(id, wall_opening.clone());
    hist.push_undo(StudioCommand::WallOpeningsChanged { changes: vec![(id, None, Some(wall_opening.clone()))] });
    let total_wall_openings = cat.wall_openings.len();
    let (undo_depth, redo_depth) = (hist.undo_stack.len(), hist.redo_stack.len());
    drop(cat);
    drop(hist);
    drop(w);

    state.emit_studio_event(
        "wall_opening_created",
        actor,
        Some(wall_opening.host_element_id),
        Some(format!(
            "created wall opening #{} '{}' on host #{} ({:.2} x {:.2} m)",
            wall_opening.id, wall_opening.name, wall_opening.host_element_id, wall_opening.width_m, wall_opening.height_m
        )),
    );
    Ok(CreateWallOpeningResponse { wall_opening, total_wall_openings, undo_depth, redo_depth })
}

pub(crate) async fn delete_wall_opening(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(wall_opening_id): Path<u32>,
) -> Result<Json<DeleteWallOpeningResponse>, (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    Ok(Json(delete_wall_opening_inner(&state, &actor.user, wall_opening_id)?))
}

pub(crate) fn delete_wall_opening_inner(
    state: &StudioState,
    actor: &str,
    wall_opening_id: u32,
) -> Result<DeleteWallOpeningResponse, (StatusCode, String)> {
    // Canonical lock order: writer -> history -> catalog
    let _w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let existing = cat
        .wall_openings
        .get(&wall_opening_id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("wall opening {wall_opening_id} not found")))?;
    if existing.locked {
        return Err((StatusCode::CONFLICT, format!("wall opening {wall_opening_id} is locked and cannot be deleted")));
    }
    let removed = cat
        .wall_openings
        .remove(&wall_opening_id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("wall opening {wall_opening_id} not found")))?;
    let host_id = removed.host_element_id;
    hist.push_undo(StudioCommand::WallOpeningsChanged { changes: vec![(wall_opening_id, Some(removed), None)] });
    let total_wall_openings = cat.wall_openings.len();
    let (undo_depth, redo_depth) = (hist.undo_stack.len(), hist.redo_stack.len());
    drop(cat);
    drop(hist);

    state.emit_studio_event("wall_opening_deleted", actor, Some(host_id), Some(format!("deleted wall opening #{wall_opening_id}")));
    Ok(DeleteWallOpeningResponse { deleted_wall_opening_id: wall_opening_id, total_wall_openings, undo_depth, redo_depth })
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WallOpeningMcpRequest {
    pub action: String,
    #[serde(default)]
    pub wall_opening_id: Option<u32>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub host_element_id: Option<u32>,
    #[serde(default)]
    pub opening_kind: Option<String>,
    #[serde(default)]
    pub width_m: Option<f64>,
    #[serde(default)]
    pub height_m: Option<f64>,
    #[serde(default)]
    pub sill_height_m: Option<f64>,
    #[serde(default)]
    pub offset_along_wall_m: Option<f64>,
    #[serde(default)]
    pub locked: Option<bool>,
}

pub(crate) fn mcp_manage_wall_openings(
    state: &StudioState,
    actor: &str,
    actor_role: Role,
    req: WallOpeningMcpRequest,
) -> Result<(serde_json::Value, String), (StatusCode, String)> {
    match req.action.trim().to_ascii_lowercase().as_str() {
        "list" => {
            let resp = list_wall_openings_inner(state)?;
            let summary = format!("Listed {} wall opening(s).", resp.total_wall_openings);
            let val = serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            Ok((val, summary))
        }
        "create" => {
            if !matches!(actor_role, Role::Editor | Role::Admin) {
                return Err((StatusCode::FORBIDDEN, "wall opening create requires Editor or Admin role".to_string()));
            }
            let name = req.name.ok_or_else(|| (StatusCode::BAD_REQUEST, "name is required for action 'create'".to_string()))?;
            let host_element_id = req
                .host_element_id
                .ok_or_else(|| (StatusCode::BAD_REQUEST, "host_element_id is required for action 'create'".to_string()))?;
            let width_m = req.width_m.ok_or_else(|| (StatusCode::BAD_REQUEST, "width_m is required for action 'create'".to_string()))?;
            let height_m = req.height_m.ok_or_else(|| (StatusCode::BAD_REQUEST, "height_m is required for action 'create'".to_string()))?;
            let resp = create_wall_opening_inner(
                state,
                actor,
                CreateWallOpeningRequest {
                    name,
                    host_element_id,
                    opening_kind: req.opening_kind,
                    width_m,
                    height_m,
                    sill_height_m: req.sill_height_m,
                    offset_along_wall_m: req.offset_along_wall_m,
                    locked: req.locked.unwrap_or(false),
                },
            )?;
            let summary = format!(
                "Created wall opening #{} '{}' on host #{} ({:.2} x {:.2} m = {:.2} m2).",
                resp.wall_opening.id,
                resp.wall_opening.name,
                resp.wall_opening.host_element_id,
                resp.wall_opening.width_m,
                resp.wall_opening.height_m,
                resp.wall_opening.area_m2
            );
            let val = serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            Ok((val, summary))
        }
        "delete" => {
            if !matches!(actor_role, Role::Editor | Role::Admin) {
                return Err((StatusCode::FORBIDDEN, "wall opening delete requires Editor or Admin role".to_string()));
            }
            let wo_id = req
                .wall_opening_id
                .ok_or_else(|| (StatusCode::BAD_REQUEST, "wall_opening_id is required for action 'delete'".to_string()))?;
            let resp = delete_wall_opening_inner(state, actor, wo_id)?;
            let summary = format!("Deleted wall opening #{wo_id}.");
            let val = serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            Ok((val, summary))
        }
        _ => Err((StatusCode::BAD_REQUEST, "unknown action: expected 'create', 'delete', or 'list'".to_string())),
    }
}

// ---------------------------------------------------------------------------
// 3. Floor/Slab Openings (FO)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioFloorOpening {
    pub id: u32,
    pub name: String,
    pub level_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host_element_id: Option<u32>,
    pub opening_kind: String,
    pub boundary_m: Vec<[f64; 2]>,
    pub area_m2: f64,
    pub perimeter_m: f64,
    pub locked: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateFloorOpeningRequest {
    pub name: String,
    #[serde(default)]
    pub level_name: Option<String>,
    #[serde(default)]
    pub host_element_id: Option<u32>,
    #[serde(default)]
    pub opening_kind: Option<String>,
    pub boundary_m: Vec<[f64; 2]>,
    #[serde(default)]
    pub locked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ListFloorOpeningsResponse {
    pub floor_openings: Vec<StudioFloorOpening>,
    pub total_floor_openings: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateFloorOpeningResponse {
    pub floor_opening: StudioFloorOpening,
    pub total_floor_openings: usize,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeleteFloorOpeningResponse {
    pub deleted_floor_opening_id: u32,
    pub total_floor_openings: usize,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

fn normalize_floor_opening_kind(raw: Option<&str>) -> Result<String, (StatusCode, String)> {
    match raw.map(str::trim).unwrap_or("vertical_penetration").to_ascii_lowercase().as_str() {
        "vertical_penetration" => Ok("vertical_penetration".to_string()),
        "skylight_well" => Ok("skylight_well".to_string()),
        "mechanical_curb" => Ok("mechanical_curb".to_string()),
        "stair_well" => Ok("stair_well".to_string()),
        _ => Err((
            StatusCode::BAD_REQUEST,
            "opening_kind must be 'vertical_penetration', 'skylight_well', 'mechanical_curb', or 'stair_well'".to_string(),
        )),
    }
}

pub(crate) async fn list_floor_openings(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<ListFloorOpeningsResponse>, (StatusCode, String)> {
    let _actor = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(list_floor_openings_inner(&state)?))
}

pub(crate) fn list_floor_openings_inner(state: &StudioState) -> Result<ListFloorOpeningsResponse, (StatusCode, String)> {
    let _w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let floor_openings: Vec<StudioFloorOpening> = cat.floor_openings.values().cloned().collect();
    let total_floor_openings = floor_openings.len();
    Ok(ListFloorOpeningsResponse { floor_openings, total_floor_openings })
}

pub(crate) async fn create_floor_opening(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateFloorOpeningRequest>,
) -> Result<(StatusCode, Json<CreateFloorOpeningResponse>), (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    let resp = create_floor_opening_inner(&state, &actor.user, req)?;
    Ok((StatusCode::CREATED, Json(resp)))
}

pub(crate) fn create_floor_opening_inner(
    state: &StudioState,
    actor: &str,
    req: CreateFloorOpeningRequest,
) -> Result<CreateFloorOpeningResponse, (StatusCode, String)> {
    let name = validate_short_text("name", &req.name, 1, MAX_SHORT_TEXT_LEN)?;
    let level_name = match req.level_name.as_deref() {
        Some(v) => validate_short_text("level_name", v, 1, MAX_SHORT_TEXT_LEN)?,
        None => "Level 1".to_string(),
    };
    let opening_kind = normalize_floor_opening_kind(req.opening_kind.as_deref())?;
    let (area_m2, perimeter_m) = polygon_area_and_perimeter(&req.boundary_m)?;

    // Canonical lock order: writer -> history -> catalog
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    if let Some(eid) = req.host_element_id
        && !w.elements.iter().any(|e| e.id == eid && e.placed && is_3d_model_category(e.category))
    {
        return Err((StatusCode::NOT_FOUND, format!("host element {eid} not found")));
    }
    if cat.floor_openings.len() >= MAX_FLOOR_OPENINGS {
        return Err((StatusCode::BAD_REQUEST, format!("floor opening count exceeds limit ({MAX_FLOOR_OPENINGS})")));
    }

    let id = cat.next_floor_opening_id;
    cat.next_floor_opening_id = cat
        .next_floor_opening_id
        .checked_add(1)
        .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "floor opening ID overflow".to_string()))?;

    let floor_opening = StudioFloorOpening {
        id,
        name,
        level_name,
        host_element_id: req.host_element_id,
        opening_kind,
        boundary_m: req.boundary_m,
        area_m2,
        perimeter_m,
        locked: req.locked,
    };
    cat.floor_openings.insert(id, floor_opening.clone());
    hist.push_undo(StudioCommand::FloorOpeningsChanged { changes: vec![(id, None, Some(floor_opening.clone()))] });
    let total_floor_openings = cat.floor_openings.len();
    let (undo_depth, redo_depth) = (hist.undo_stack.len(), hist.redo_stack.len());
    drop(cat);
    drop(hist);
    drop(w);

    state.emit_studio_event(
        "floor_opening_created",
        actor,
        floor_opening.host_element_id,
        Some(format!(
            "created floor opening #{} '{}' ({}, {:.2} m2)",
            floor_opening.id, floor_opening.name, floor_opening.opening_kind, floor_opening.area_m2
        )),
    );
    Ok(CreateFloorOpeningResponse { floor_opening, total_floor_openings, undo_depth, redo_depth })
}

pub(crate) async fn delete_floor_opening(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(floor_opening_id): Path<u32>,
) -> Result<Json<DeleteFloorOpeningResponse>, (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    Ok(Json(delete_floor_opening_inner(&state, &actor.user, floor_opening_id)?))
}

pub(crate) fn delete_floor_opening_inner(
    state: &StudioState,
    actor: &str,
    floor_opening_id: u32,
) -> Result<DeleteFloorOpeningResponse, (StatusCode, String)> {
    // Canonical lock order: writer -> history -> catalog
    let _w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let existing = cat
        .floor_openings
        .get(&floor_opening_id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("floor opening {floor_opening_id} not found")))?;
    if existing.locked {
        return Err((StatusCode::CONFLICT, format!("floor opening {floor_opening_id} is locked and cannot be deleted")));
    }
    let removed = cat
        .floor_openings
        .remove(&floor_opening_id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("floor opening {floor_opening_id} not found")))?;
    let host_id = removed.host_element_id;
    hist.push_undo(StudioCommand::FloorOpeningsChanged { changes: vec![(floor_opening_id, Some(removed), None)] });
    let total_floor_openings = cat.floor_openings.len();
    let (undo_depth, redo_depth) = (hist.undo_stack.len(), hist.redo_stack.len());
    drop(cat);
    drop(hist);

    state.emit_studio_event("floor_opening_deleted", actor, host_id, Some(format!("deleted floor opening #{floor_opening_id}")));
    Ok(DeleteFloorOpeningResponse { deleted_floor_opening_id: floor_opening_id, total_floor_openings, undo_depth, redo_depth })
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FloorOpeningMcpRequest {
    pub action: String,
    #[serde(default)]
    pub floor_opening_id: Option<u32>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub level_name: Option<String>,
    #[serde(default)]
    pub host_element_id: Option<u32>,
    #[serde(default)]
    pub opening_kind: Option<String>,
    #[serde(default)]
    pub boundary_m: Option<Vec<[f64; 2]>>,
    #[serde(default)]
    pub locked: Option<bool>,
}

pub(crate) fn mcp_manage_floor_openings(
    state: &StudioState,
    actor: &str,
    actor_role: Role,
    req: FloorOpeningMcpRequest,
) -> Result<(serde_json::Value, String), (StatusCode, String)> {
    match req.action.trim().to_ascii_lowercase().as_str() {
        "list" => {
            let resp = list_floor_openings_inner(state)?;
            let summary = format!("Listed {} floor opening(s).", resp.total_floor_openings);
            let val = serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            Ok((val, summary))
        }
        "create" => {
            if !matches!(actor_role, Role::Editor | Role::Admin) {
                return Err((StatusCode::FORBIDDEN, "floor opening create requires Editor or Admin role".to_string()));
            }
            let name = req.name.ok_or_else(|| (StatusCode::BAD_REQUEST, "name is required for action 'create'".to_string()))?;
            let boundary_m =
                req.boundary_m.ok_or_else(|| (StatusCode::BAD_REQUEST, "boundary_m is required for action 'create'".to_string()))?;
            let resp = create_floor_opening_inner(
                state,
                actor,
                CreateFloorOpeningRequest {
                    name,
                    level_name: req.level_name,
                    host_element_id: req.host_element_id,
                    opening_kind: req.opening_kind,
                    boundary_m,
                    locked: req.locked.unwrap_or(false),
                },
            )?;
            let summary = format!(
                "Created floor opening #{} '{}' ({}, {:.2} m2).",
                resp.floor_opening.id, resp.floor_opening.name, resp.floor_opening.opening_kind, resp.floor_opening.area_m2
            );
            let val = serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            Ok((val, summary))
        }
        "delete" => {
            if !matches!(actor_role, Role::Editor | Role::Admin) {
                return Err((StatusCode::FORBIDDEN, "floor opening delete requires Editor or Admin role".to_string()));
            }
            let fo_id = req
                .floor_opening_id
                .ok_or_else(|| (StatusCode::BAD_REQUEST, "floor_opening_id is required for action 'delete'".to_string()))?;
            let resp = delete_floor_opening_inner(state, actor, fo_id)?;
            let summary = format!("Deleted floor opening #{fo_id}.");
            let val = serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            Ok((val, summary))
        }
        _ => Err((StatusCode::BAD_REQUEST, "unknown action: expected 'create', 'delete', or 'list'".to_string())),
    }
}
