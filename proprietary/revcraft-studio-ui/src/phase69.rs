//! Phase 69 — Revit Spatial Boundaries, Area Plans & Color Fill Schemes Suite:
//! 1. Room Separation Lines (`RS`)
//!    (`GET/POST /api/studio/spatial/room-separations`, `DELETE /api/studio/spatial/room-separations/{id}`, MCP `#208 revcraft_manage_room_separations`)
//! 2. Area Boundaries & Area Plans (`AB`)
//!    (`GET/POST /api/studio/spatial/area-boundaries`, `DELETE /api/studio/spatial/area-boundaries/{id}`, MCP `#209 revcraft_manage_area_boundaries`)
//! 3. Color Fill Schemes & Legends (`CF`)
//!    (`GET/POST /api/studio/spatial/color-schemes`, `DELETE /api/studio/spatial/color-schemes/{id}`, MCP `#210 revcraft_manage_color_schemes`)

use std::collections::BTreeSet;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use revcraft_cloud_workshare::Role;
use serde::{Deserialize, Serialize};

use crate::{MAX_COORD_M, StudioCommand, StudioState, require_studio_role};

pub const MAX_ROOM_SEPARATIONS: usize = 512;
pub const MAX_AREA_BOUNDARIES: usize = 256;
pub const MAX_COLOR_SCHEMES: usize = 128;
pub const MAX_COLOR_SCHEME_ENTRIES: usize = 32;
pub const MAX_SHORT_TEXT_LEN: usize = 128;
pub const MAX_ENTRY_LABEL_LEN: usize = 64;
pub const MIN_POLYGON_VERTICES: usize = 3;
pub const MAX_POLYGON_VERTICES: usize = 64;
pub const MIN_AREA_M2: f64 = 1e-4;
pub const MIN_SEGMENT_LEN_M: f64 = 0.01;
pub const MAX_PLANAR_Z_TOLERANCE_M: f64 = 1e-3;
pub const SQM_TO_SQFT: f64 = 10.763_910_416_709_722;

fn validate_point_2d(label: &str, p: [f64; 2]) -> Result<(), (StatusCode, String)> {
    for v in p {
        if !v.is_finite() || v.abs() > MAX_COORD_M {
            return Err((StatusCode::BAD_REQUEST, format!("{label} coordinates must be finite within +/-{MAX_COORD_M} m limit")));
        }
    }
    Ok(())
}

fn validate_point_3d(label: &str, p: [f64; 3]) -> Result<(), (StatusCode, String)> {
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

fn validate_color_hex(raw: &str) -> Result<String, (StatusCode, String)> {
    let s = raw.trim();
    let bytes = s.as_bytes();
    if bytes.len() != 7 || bytes[0] != b'#' || !bytes[1..].iter().all(u8::is_ascii_hexdigit) {
        return Err((StatusCode::BAD_REQUEST, "color_hex must be a 7-character #RRGGBB hex color".to_string()));
    }
    Ok(s.to_ascii_uppercase())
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
                format!("area boundary edge {i} must have length >= {MIN_SEGMENT_LEN_M} m (no duplicate vertices)"),
            ));
        }
        let ax = a[0] - origin[0];
        let ay = a[1] - origin[1];
        let bx = b[0] - origin[0];
        let by = b[1] - origin[1];
        sum += ax * by - bx * ay;
        perimeter += edge_len;
    }
    // Reject non-adjacent edge self-intersections (e.g., bowtie / figure-8 polygons).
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
                return Err((StatusCode::BAD_REQUEST, "area boundary polygon must not self-intersect".to_string()));
            }
        }
    }
    let area = 0.5 * sum.abs();
    if !area.is_finite() || area < MIN_AREA_M2 {
        return Err((StatusCode::BAD_REQUEST, format!("area boundary must be non-degenerate with area >= {MIN_AREA_M2} m2")));
    }
    if !perimeter.is_finite() || perimeter < MIN_SEGMENT_LEN_M {
        return Err((StatusCode::BAD_REQUEST, "area boundary perimeter must be finite and positive".to_string()));
    }
    Ok((area, perimeter))
}

// ---------------------------------------------------------------------------
// 1. Room Separation Lines (RS)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioRoomSeparation {
    pub id: u32,
    pub name: String,
    pub level_name: String,
    pub start_m: [f64; 3],
    pub end_m: [f64; 3],
    pub phase: String,
    pub locked: bool,
    pub length_m: f64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateRoomSeparationRequest {
    pub name: String,
    #[serde(default)]
    pub level_name: Option<String>,
    pub start_m: [f64; 3],
    pub end_m: [f64; 3],
    #[serde(default)]
    pub phase: Option<String>,
    #[serde(default)]
    pub locked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ListRoomSeparationsResponse {
    pub room_separations: Vec<StudioRoomSeparation>,
    pub total_room_separations: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateRoomSeparationResponse {
    pub room_separation: StudioRoomSeparation,
    pub total_room_separations: usize,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeleteRoomSeparationResponse {
    pub deleted_room_separation_id: u32,
    pub total_room_separations: usize,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

fn normalize_phase(raw: Option<&str>) -> Result<String, (StatusCode, String)> {
    match raw.map(str::trim).unwrap_or("new_construction").to_ascii_lowercase().as_str() {
        "existing" => Ok("existing".to_string()),
        "new_construction" => Ok("new_construction".to_string()),
        "demolished" => Ok("demolished".to_string()),
        _ => Err((StatusCode::BAD_REQUEST, "phase must be 'existing', 'new_construction', or 'demolished'".to_string())),
    }
}

pub(crate) async fn list_room_separations(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<ListRoomSeparationsResponse>, (StatusCode, String)> {
    let _actor = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(list_room_separations_inner(&state)?))
}

pub(crate) fn list_room_separations_inner(state: &StudioState) -> Result<ListRoomSeparationsResponse, (StatusCode, String)> {
    let _w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let room_separations: Vec<StudioRoomSeparation> = cat.room_separations.values().cloned().collect();
    let total_room_separations = room_separations.len();
    Ok(ListRoomSeparationsResponse { room_separations, total_room_separations })
}

pub(crate) async fn create_room_separation(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateRoomSeparationRequest>,
) -> Result<(StatusCode, Json<CreateRoomSeparationResponse>), (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    let resp = create_room_separation_inner(&state, &actor.user, req)?;
    Ok((StatusCode::CREATED, Json(resp)))
}

pub(crate) fn create_room_separation_inner(
    state: &StudioState,
    actor: &str,
    req: CreateRoomSeparationRequest,
) -> Result<CreateRoomSeparationResponse, (StatusCode, String)> {
    let name = validate_short_text("name", &req.name, 1, MAX_SHORT_TEXT_LEN)?;
    let level_name = match req.level_name.as_deref() {
        Some(v) => validate_short_text("level_name", v, 1, MAX_SHORT_TEXT_LEN)?,
        None => "Level 1".to_string(),
    };
    let phase = normalize_phase(req.phase.as_deref())?;
    validate_point_3d("start_m", req.start_m)?;
    validate_point_3d("end_m", req.end_m)?;
    let dz = (req.end_m[2] - req.start_m[2]).abs();
    if !dz.is_finite() || dz > MAX_PLANAR_Z_TOLERANCE_M {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("room separation line must be planar on a level (|dz| <= {MAX_PLANAR_Z_TOLERANCE_M} m)"),
        ));
    }
    let length_m = (req.end_m[0] - req.start_m[0]).hypot(req.end_m[1] - req.start_m[1]);
    if !length_m.is_finite() || length_m < MIN_SEGMENT_LEN_M {
        return Err((StatusCode::BAD_REQUEST, format!("room separation line length must be at least {MIN_SEGMENT_LEN_M} m")));
    }

    // Canonical lock order: writer -> history -> catalog
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    if cat.room_separations.len() >= MAX_ROOM_SEPARATIONS {
        return Err((StatusCode::BAD_REQUEST, format!("room separation count exceeds limit ({MAX_ROOM_SEPARATIONS})")));
    }

    let id = cat.next_room_separation_id;
    cat.next_room_separation_id = cat
        .next_room_separation_id
        .checked_add(1)
        .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "room separation ID overflow".to_string()))?;

    let room_separation =
        StudioRoomSeparation { id, name, level_name, start_m: req.start_m, end_m: req.end_m, phase, locked: req.locked, length_m };
    cat.room_separations.insert(id, room_separation.clone());
    hist.push_undo(StudioCommand::RoomSeparationsChanged { changes: vec![(id, None, Some(room_separation.clone()))] });
    let total_room_separations = cat.room_separations.len();
    let (undo_depth, redo_depth) = (hist.undo_stack.len(), hist.redo_stack.len());
    drop(cat);
    drop(hist);
    drop(w);

    state.emit_studio_event(
        "room_separation_created",
        actor,
        None,
        Some(format!(
            "created room separation '{}' on {} ({:.2} m)",
            room_separation.name, room_separation.level_name, room_separation.length_m
        )),
    );
    Ok(CreateRoomSeparationResponse { room_separation, total_room_separations, undo_depth, redo_depth })
}

pub(crate) async fn delete_room_separation(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(room_separation_id): Path<u32>,
) -> Result<Json<DeleteRoomSeparationResponse>, (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    Ok(Json(delete_room_separation_inner(&state, &actor.user, room_separation_id)?))
}

pub(crate) fn delete_room_separation_inner(
    state: &StudioState,
    actor: &str,
    room_separation_id: u32,
) -> Result<DeleteRoomSeparationResponse, (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let existing = cat
        .room_separations
        .get(&room_separation_id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("room separation {room_separation_id} not found")))?;
    if existing.locked {
        return Err((StatusCode::CONFLICT, format!("room separation {room_separation_id} is locked and cannot be deleted")));
    }
    let prev = cat
        .room_separations
        .remove(&room_separation_id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("room separation {room_separation_id} not found")))?;
    hist.push_undo(StudioCommand::RoomSeparationsChanged { changes: vec![(room_separation_id, Some(prev), None)] });
    let total_room_separations = cat.room_separations.len();
    let (undo_depth, redo_depth) = (hist.undo_stack.len(), hist.redo_stack.len());
    drop(cat);
    drop(hist);
    drop(w);

    state.emit_studio_event("room_separation_deleted", actor, None, Some(format!("deleted room separation #{room_separation_id}")));
    Ok(DeleteRoomSeparationResponse { deleted_room_separation_id: room_separation_id, total_room_separations, undo_depth, redo_depth })
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoomSeparationMcpRequest {
    pub action: String,
    #[serde(default)]
    pub room_separation_id: Option<u32>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub level_name: Option<String>,
    #[serde(default)]
    pub start_m: Option<[f64; 3]>,
    #[serde(default)]
    pub end_m: Option<[f64; 3]>,
    #[serde(default)]
    pub phase: Option<String>,
    #[serde(default)]
    pub locked: bool,
}

pub(crate) fn manage_room_separations_mcp_inner(
    state: &StudioState,
    actor: &str,
    role: Role,
    req: RoomSeparationMcpRequest,
) -> Result<(serde_json::Value, String), (StatusCode, String)> {
    match req.action.trim().to_ascii_lowercase().as_str() {
        "list" => {
            let resp = list_room_separations_inner(state)?;
            let summary = format!("{} room separation line(s).", resp.total_room_separations);
            let val = serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            Ok((val, summary))
        }
        "create" => {
            if !crate::phase8::role_satisfies(role, Role::Editor) {
                return Err((StatusCode::FORBIDDEN, "room separation create requires Editor or Admin role".to_string()));
            }
            let name = req.name.ok_or_else(|| (StatusCode::BAD_REQUEST, "name is required for action 'create'".to_string()))?;
            let start_m = req.start_m.ok_or_else(|| (StatusCode::BAD_REQUEST, "start_m is required for action 'create'".to_string()))?;
            let end_m = req.end_m.ok_or_else(|| (StatusCode::BAD_REQUEST, "end_m is required for action 'create'".to_string()))?;
            let create_req =
                CreateRoomSeparationRequest { name, level_name: req.level_name, start_m, end_m, phase: req.phase, locked: req.locked };
            let resp = create_room_separation_inner(state, actor, create_req)?;
            let summary = format!(
                "Created room separation #{} '{}' ({:.2} m).",
                resp.room_separation.id, resp.room_separation.name, resp.room_separation.length_m
            );
            let val = serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            Ok((val, summary))
        }
        "delete" => {
            if !crate::phase8::role_satisfies(role, Role::Editor) {
                return Err((StatusCode::FORBIDDEN, "room separation delete requires Editor or Admin role".to_string()));
            }
            let rs_id = req
                .room_separation_id
                .ok_or_else(|| (StatusCode::BAD_REQUEST, "room_separation_id is required for action 'delete'".to_string()))?;
            let resp = delete_room_separation_inner(state, actor, rs_id)?;
            let summary = format!("Deleted room separation #{rs_id}.");
            let val = serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            Ok((val, summary))
        }
        _ => Err((StatusCode::BAD_REQUEST, "unknown action: expected 'create', 'delete', or 'list'".to_string())),
    }
}

// ---------------------------------------------------------------------------
// 2. Area Boundaries & Area Plans (AB)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioAreaBoundary {
    pub id: u32,
    pub name: String,
    pub level_name: String,
    pub area_scheme: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub department: Option<String>,
    pub boundary_m: Vec<[f64; 2]>,
    pub area_m2: f64,
    pub area_sf: f64,
    pub perimeter_m: f64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateAreaBoundaryRequest {
    pub name: String,
    #[serde(default)]
    pub level_name: Option<String>,
    #[serde(default)]
    pub area_scheme: Option<String>,
    #[serde(default)]
    pub department: Option<String>,
    pub boundary_m: Vec<[f64; 2]>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ListAreaBoundariesResponse {
    pub area_boundaries: Vec<StudioAreaBoundary>,
    pub total_area_boundaries: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateAreaBoundaryResponse {
    pub area_boundary: StudioAreaBoundary,
    pub total_area_boundaries: usize,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeleteAreaBoundaryResponse {
    pub deleted_area_boundary_id: u32,
    pub total_area_boundaries: usize,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

fn normalize_area_scheme(raw: Option<&str>) -> Result<String, (StatusCode, String)> {
    match raw.map(str::trim).unwrap_or("rentable").to_ascii_lowercase().as_str() {
        "gross_building" => Ok("gross_building".to_string()),
        "rentable" => Ok("rentable".to_string()),
        "usable" => Ok("usable".to_string()),
        "circulation" => Ok("circulation".to_string()),
        "mechanical" => Ok("mechanical".to_string()),
        _ => Err((
            StatusCode::BAD_REQUEST,
            "area_scheme must be 'gross_building', 'rentable', 'usable', 'circulation', or 'mechanical'".to_string(),
        )),
    }
}

pub(crate) async fn list_area_boundaries(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<ListAreaBoundariesResponse>, (StatusCode, String)> {
    let _actor = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(list_area_boundaries_inner(&state)?))
}

pub(crate) fn list_area_boundaries_inner(state: &StudioState) -> Result<ListAreaBoundariesResponse, (StatusCode, String)> {
    let _w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let area_boundaries: Vec<StudioAreaBoundary> = cat.area_boundaries.values().cloned().collect();
    let total_area_boundaries = area_boundaries.len();
    Ok(ListAreaBoundariesResponse { area_boundaries, total_area_boundaries })
}

pub(crate) async fn create_area_boundary(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateAreaBoundaryRequest>,
) -> Result<(StatusCode, Json<CreateAreaBoundaryResponse>), (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    let resp = create_area_boundary_inner(&state, &actor.user, req)?;
    Ok((StatusCode::CREATED, Json(resp)))
}

pub(crate) fn create_area_boundary_inner(
    state: &StudioState,
    actor: &str,
    req: CreateAreaBoundaryRequest,
) -> Result<CreateAreaBoundaryResponse, (StatusCode, String)> {
    let name = validate_short_text("name", &req.name, 1, MAX_SHORT_TEXT_LEN)?;
    let level_name = match req.level_name.as_deref() {
        Some(v) => validate_short_text("level_name", v, 1, MAX_SHORT_TEXT_LEN)?,
        None => "Level 1".to_string(),
    };
    let area_scheme = normalize_area_scheme(req.area_scheme.as_deref())?;
    let department = match req.department.as_deref() {
        Some(v) if !v.trim().is_empty() => Some(validate_short_text("department", v, 1, MAX_SHORT_TEXT_LEN)?),
        _ => None,
    };
    let (area_m2, perimeter_m) = polygon_area_and_perimeter(&req.boundary_m)?;
    let area_sf = area_m2 * SQM_TO_SQFT;
    if !area_sf.is_finite() {
        return Err((StatusCode::BAD_REQUEST, "computed area_sf must be finite".to_string()));
    }

    // Canonical lock order: writer -> history -> catalog
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    if cat.area_boundaries.len() >= MAX_AREA_BOUNDARIES {
        return Err((StatusCode::BAD_REQUEST, format!("area boundary count exceeds limit ({MAX_AREA_BOUNDARIES})")));
    }

    let id = cat.next_area_boundary_id;
    cat.next_area_boundary_id = cat
        .next_area_boundary_id
        .checked_add(1)
        .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "area boundary ID overflow".to_string()))?;

    let area_boundary =
        StudioAreaBoundary { id, name, level_name, area_scheme, department, boundary_m: req.boundary_m, area_m2, area_sf, perimeter_m };
    cat.area_boundaries.insert(id, area_boundary.clone());
    hist.push_undo(StudioCommand::AreaBoundariesChanged { changes: vec![(id, None, Some(area_boundary.clone()))] });
    let total_area_boundaries = cat.area_boundaries.len();
    let (undo_depth, redo_depth) = (hist.undo_stack.len(), hist.redo_stack.len());
    drop(cat);
    drop(hist);
    drop(w);

    state.emit_studio_event(
        "area_boundary_created",
        actor,
        None,
        Some(format!("created {} area '{}' ({:.2} m2)", area_boundary.area_scheme, area_boundary.name, area_boundary.area_m2)),
    );
    Ok(CreateAreaBoundaryResponse { area_boundary, total_area_boundaries, undo_depth, redo_depth })
}

pub(crate) async fn delete_area_boundary(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(area_boundary_id): Path<u32>,
) -> Result<Json<DeleteAreaBoundaryResponse>, (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    Ok(Json(delete_area_boundary_inner(&state, &actor.user, area_boundary_id)?))
}

pub(crate) fn delete_area_boundary_inner(
    state: &StudioState,
    actor: &str,
    area_boundary_id: u32,
) -> Result<DeleteAreaBoundaryResponse, (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let prev = cat
        .area_boundaries
        .remove(&area_boundary_id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("area boundary {area_boundary_id} not found")))?;
    hist.push_undo(StudioCommand::AreaBoundariesChanged { changes: vec![(area_boundary_id, Some(prev), None)] });
    let total_area_boundaries = cat.area_boundaries.len();
    let (undo_depth, redo_depth) = (hist.undo_stack.len(), hist.redo_stack.len());
    drop(cat);
    drop(hist);
    drop(w);

    state.emit_studio_event("area_boundary_deleted", actor, None, Some(format!("deleted area boundary #{area_boundary_id}")));
    Ok(DeleteAreaBoundaryResponse { deleted_area_boundary_id: area_boundary_id, total_area_boundaries, undo_depth, redo_depth })
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AreaBoundaryMcpRequest {
    pub action: String,
    #[serde(default)]
    pub area_boundary_id: Option<u32>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub level_name: Option<String>,
    #[serde(default)]
    pub area_scheme: Option<String>,
    #[serde(default)]
    pub department: Option<String>,
    #[serde(default)]
    pub boundary_m: Option<Vec<[f64; 2]>>,
}

pub(crate) fn manage_area_boundaries_mcp_inner(
    state: &StudioState,
    actor: &str,
    role: Role,
    req: AreaBoundaryMcpRequest,
) -> Result<(serde_json::Value, String), (StatusCode, String)> {
    match req.action.trim().to_ascii_lowercase().as_str() {
        "list" => {
            let resp = list_area_boundaries_inner(state)?;
            let summary = format!("{} area boundary(ies).", resp.total_area_boundaries);
            let val = serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            Ok((val, summary))
        }
        "create" => {
            if !crate::phase8::role_satisfies(role, Role::Editor) {
                return Err((StatusCode::FORBIDDEN, "area boundary create requires Editor or Admin role".to_string()));
            }
            let name = req.name.ok_or_else(|| (StatusCode::BAD_REQUEST, "name is required for action 'create'".to_string()))?;
            let boundary_m =
                req.boundary_m.ok_or_else(|| (StatusCode::BAD_REQUEST, "boundary_m is required for action 'create'".to_string()))?;
            let create_req = CreateAreaBoundaryRequest {
                name,
                level_name: req.level_name,
                area_scheme: req.area_scheme,
                department: req.department,
                boundary_m,
            };
            let resp = create_area_boundary_inner(state, actor, create_req)?;
            let summary = format!(
                "Created {} area #{} '{}' ({:.2} m2 / {:.1} sf).",
                resp.area_boundary.area_scheme,
                resp.area_boundary.id,
                resp.area_boundary.name,
                resp.area_boundary.area_m2,
                resp.area_boundary.area_sf
            );
            let val = serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            Ok((val, summary))
        }
        "delete" => {
            if !crate::phase8::role_satisfies(role, Role::Editor) {
                return Err((StatusCode::FORBIDDEN, "area boundary delete requires Editor or Admin role".to_string()));
            }
            let ab_id = req
                .area_boundary_id
                .ok_or_else(|| (StatusCode::BAD_REQUEST, "area_boundary_id is required for action 'delete'".to_string()))?;
            let resp = delete_area_boundary_inner(state, actor, ab_id)?;
            let summary = format!("Deleted area boundary #{ab_id}.");
            let val = serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            Ok((val, summary))
        }
        _ => Err((StatusCode::BAD_REQUEST, "unknown action: expected 'create', 'delete', or 'list'".to_string())),
    }
}

// ---------------------------------------------------------------------------
// 3. Color Fill Schemes & Legends (CF)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ColorSchemeEntry {
    pub label: String,
    pub color_hex: String,
    pub fill_pattern: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ColorSchemeEntryInput {
    pub label: String,
    pub color_hex: String,
    #[serde(default)]
    pub fill_pattern: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioColorScheme {
    pub id: u32,
    pub name: String,
    pub category: String,
    pub color_by: String,
    pub view_name: String,
    pub include_in_legend: bool,
    pub entries: Vec<ColorSchemeEntry>,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateColorSchemeRequest {
    pub name: String,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub color_by: Option<String>,
    #[serde(default)]
    pub view_name: Option<String>,
    #[serde(default = "default_true")]
    pub include_in_legend: bool,
    pub entries: Vec<ColorSchemeEntryInput>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ListColorSchemesResponse {
    pub color_schemes: Vec<StudioColorScheme>,
    pub total_color_schemes: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateColorSchemeResponse {
    pub color_scheme: StudioColorScheme,
    pub total_color_schemes: usize,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeleteColorSchemeResponse {
    pub deleted_color_scheme_id: u32,
    pub total_color_schemes: usize,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

fn normalize_scheme_category(raw: Option<&str>) -> Result<String, (StatusCode, String)> {
    match raw.map(str::trim).unwrap_or("rooms").to_ascii_lowercase().as_str() {
        "rooms" => Ok("rooms".to_string()),
        "areas" => Ok("areas".to_string()),
        "spaces" => Ok("spaces".to_string()),
        "zones" => Ok("zones".to_string()),
        _ => Err((StatusCode::BAD_REQUEST, "category must be 'rooms', 'areas', 'spaces', or 'zones'".to_string())),
    }
}

fn normalize_color_by(raw: Option<&str>) -> Result<String, (StatusCode, String)> {
    match raw.map(str::trim).unwrap_or("department").to_ascii_lowercase().as_str() {
        "name" => Ok("name".to_string()),
        "department" => Ok("department".to_string()),
        "area_scheme" => Ok("area_scheme".to_string()),
        "occupancy" => Ok("occupancy".to_string()),
        "fire_rating" => Ok("fire_rating".to_string()),
        _ => Err((
            StatusCode::BAD_REQUEST,
            "color_by must be 'name', 'department', 'area_scheme', 'occupancy', or 'fire_rating'".to_string(),
        )),
    }
}

fn normalize_scheme_pattern(raw: Option<&str>) -> Result<String, (StatusCode, String)> {
    match raw.map(str::trim).unwrap_or("solid_fill").to_ascii_lowercase().as_str() {
        "solid_fill" => Ok("solid_fill".to_string()),
        "diagonal_crosshatch" => Ok("diagonal_crosshatch".to_string()),
        "horizontal" => Ok("horizontal".to_string()),
        "vertical" => Ok("vertical".to_string()),
        "dots" => Ok("dots".to_string()),
        "none" => Ok("none".to_string()),
        _ => Err((
            StatusCode::BAD_REQUEST,
            "fill_pattern must be 'solid_fill', 'diagonal_crosshatch', 'horizontal', 'vertical', 'dots', or 'none'".to_string(),
        )),
    }
}

pub(crate) async fn list_color_schemes(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<ListColorSchemesResponse>, (StatusCode, String)> {
    let _actor = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(list_color_schemes_inner(&state)?))
}

pub(crate) fn list_color_schemes_inner(state: &StudioState) -> Result<ListColorSchemesResponse, (StatusCode, String)> {
    let _w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let color_schemes: Vec<StudioColorScheme> = cat.color_schemes.values().cloned().collect();
    let total_color_schemes = color_schemes.len();
    Ok(ListColorSchemesResponse { color_schemes, total_color_schemes })
}

pub(crate) async fn create_color_scheme(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateColorSchemeRequest>,
) -> Result<(StatusCode, Json<CreateColorSchemeResponse>), (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    let resp = create_color_scheme_inner(&state, &actor.user, req)?;
    Ok((StatusCode::CREATED, Json(resp)))
}

pub(crate) fn create_color_scheme_inner(
    state: &StudioState,
    actor: &str,
    req: CreateColorSchemeRequest,
) -> Result<CreateColorSchemeResponse, (StatusCode, String)> {
    let name = validate_short_text("name", &req.name, 1, MAX_SHORT_TEXT_LEN)?;
    let category = normalize_scheme_category(req.category.as_deref())?;
    let color_by = normalize_color_by(req.color_by.as_deref())?;
    let view_name = match req.view_name.as_deref() {
        Some(v) => validate_short_text("view_name", v, 1, MAX_SHORT_TEXT_LEN)?,
        None => "Level 1".to_string(),
    };
    if req.entries.is_empty() || req.entries.len() > MAX_COLOR_SCHEME_ENTRIES {
        return Err((StatusCode::BAD_REQUEST, format!("entries must contain between 1 and {MAX_COLOR_SCHEME_ENTRIES} swatch entries")));
    }
    let mut seen_labels = BTreeSet::new();
    let mut entries = Vec::with_capacity(req.entries.len());
    for entry in req.entries {
        let label = validate_short_text("entry.label", &entry.label, 1, MAX_ENTRY_LABEL_LEN)?;
        let key = label.to_lowercase();
        if !seen_labels.insert(key) {
            return Err((StatusCode::BAD_REQUEST, format!("duplicate color scheme entry label '{label}'")));
        }
        let color_hex = validate_color_hex(&entry.color_hex)?;
        let fill_pattern = normalize_scheme_pattern(entry.fill_pattern.as_deref())?;
        entries.push(ColorSchemeEntry { label, color_hex, fill_pattern });
    }

    // Canonical lock order: writer -> history -> catalog
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    if cat.color_schemes.len() >= MAX_COLOR_SCHEMES {
        return Err((StatusCode::BAD_REQUEST, format!("color scheme count exceeds limit ({MAX_COLOR_SCHEMES})")));
    }

    let id = cat.next_color_scheme_id;
    cat.next_color_scheme_id = cat
        .next_color_scheme_id
        .checked_add(1)
        .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "color scheme ID overflow".to_string()))?;

    let color_scheme = StudioColorScheme { id, name, category, color_by, view_name, include_in_legend: req.include_in_legend, entries };
    cat.color_schemes.insert(id, color_scheme.clone());
    hist.push_undo(StudioCommand::ColorSchemesChanged { changes: vec![(id, None, Some(color_scheme.clone()))] });
    let total_color_schemes = cat.color_schemes.len();
    let (undo_depth, redo_depth) = (hist.undo_stack.len(), hist.redo_stack.len());
    drop(cat);
    drop(hist);
    drop(w);

    state.emit_studio_event(
        "color_scheme_created",
        actor,
        None,
        Some(format!("created color scheme '{}' ({} / {})", color_scheme.name, color_scheme.category, color_scheme.color_by)),
    );
    Ok(CreateColorSchemeResponse { color_scheme, total_color_schemes, undo_depth, redo_depth })
}

pub(crate) async fn delete_color_scheme(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(color_scheme_id): Path<u32>,
) -> Result<Json<DeleteColorSchemeResponse>, (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    Ok(Json(delete_color_scheme_inner(&state, &actor.user, color_scheme_id)?))
}

pub(crate) fn delete_color_scheme_inner(
    state: &StudioState,
    actor: &str,
    color_scheme_id: u32,
) -> Result<DeleteColorSchemeResponse, (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let prev = cat
        .color_schemes
        .remove(&color_scheme_id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("color scheme {color_scheme_id} not found")))?;
    hist.push_undo(StudioCommand::ColorSchemesChanged { changes: vec![(color_scheme_id, Some(prev), None)] });
    let total_color_schemes = cat.color_schemes.len();
    let (undo_depth, redo_depth) = (hist.undo_stack.len(), hist.redo_stack.len());
    drop(cat);
    drop(hist);
    drop(w);

    state.emit_studio_event("color_scheme_deleted", actor, None, Some(format!("deleted color scheme #{color_scheme_id}")));
    Ok(DeleteColorSchemeResponse { deleted_color_scheme_id: color_scheme_id, total_color_schemes, undo_depth, redo_depth })
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ColorSchemeMcpRequest {
    pub action: String,
    #[serde(default)]
    pub color_scheme_id: Option<u32>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub color_by: Option<String>,
    #[serde(default)]
    pub view_name: Option<String>,
    #[serde(default)]
    pub include_in_legend: Option<bool>,
    #[serde(default)]
    pub entries: Option<Vec<ColorSchemeEntryInput>>,
}

pub(crate) fn manage_color_schemes_mcp_inner(
    state: &StudioState,
    actor: &str,
    role: Role,
    req: ColorSchemeMcpRequest,
) -> Result<(serde_json::Value, String), (StatusCode, String)> {
    match req.action.trim().to_ascii_lowercase().as_str() {
        "list" => {
            let resp = list_color_schemes_inner(state)?;
            let summary = format!("{} color fill scheme(s).", resp.total_color_schemes);
            let val = serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            Ok((val, summary))
        }
        "create" => {
            if !crate::phase8::role_satisfies(role, Role::Editor) {
                return Err((StatusCode::FORBIDDEN, "color scheme create requires Editor or Admin role".to_string()));
            }
            let name = req.name.ok_or_else(|| (StatusCode::BAD_REQUEST, "name is required for action 'create'".to_string()))?;
            let entries = req.entries.ok_or_else(|| (StatusCode::BAD_REQUEST, "entries is required for action 'create'".to_string()))?;
            let create_req = CreateColorSchemeRequest {
                name,
                category: req.category,
                color_by: req.color_by,
                view_name: req.view_name,
                include_in_legend: req.include_in_legend.unwrap_or(true),
                entries,
            };
            let resp = create_color_scheme_inner(state, actor, create_req)?;
            let summary = format!(
                "Created color scheme #{} '{}' ({} entries).",
                resp.color_scheme.id,
                resp.color_scheme.name,
                resp.color_scheme.entries.len()
            );
            let val = serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            Ok((val, summary))
        }
        "delete" => {
            if !crate::phase8::role_satisfies(role, Role::Editor) {
                return Err((StatusCode::FORBIDDEN, "color scheme delete requires Editor or Admin role".to_string()));
            }
            let cs_id = req
                .color_scheme_id
                .ok_or_else(|| (StatusCode::BAD_REQUEST, "color_scheme_id is required for action 'delete'".to_string()))?;
            let resp = delete_color_scheme_inner(state, actor, cs_id)?;
            let summary = format!("Deleted color scheme #{cs_id}.");
            let val = serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            Ok((val, summary))
        }
        _ => Err((StatusCode::BAD_REQUEST, "unknown action: expected 'create', 'delete', or 'list'".to_string())),
    }
}
