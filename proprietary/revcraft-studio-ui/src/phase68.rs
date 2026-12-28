//! Phase 68 — Revit Architectural Detailing & 2D Drafting Suite:
//! 1. Filled Regions & Masking Regions (`FR`/`MR`)
//!    (`GET/POST /api/studio/detailing/filled-regions`, `DELETE /api/studio/detailing/filled-regions/{id}`, MCP `#205 revcraft_manage_filled_regions`)
//! 2. Detail Lines & Model Lines (`DL`/`LI`)
//!    (`GET/POST /api/studio/detailing/lines`, `DELETE /api/studio/detailing/lines/{id}`, MCP `#206 revcraft_manage_detail_lines`)
//! 3. Keynote Annotations (`KN`)
//!    (`GET/POST /api/studio/annotations/keynotes`, `DELETE /api/studio/annotations/keynotes/{id}`, MCP `#207 revcraft_manage_keynotes`)

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use revcraft_cloud_workshare::Role;
use serde::{Deserialize, Serialize};

use crate::{MAX_COORD_M, StudioCatalog, StudioCommand, StudioState, is_3d_model_category, require_studio_role};

pub const MAX_FILLED_REGIONS: usize = 256;
pub const MAX_DETAIL_LINES: usize = 512;
pub const MAX_KEYNOTES: usize = 512;
pub const MAX_SHORT_TEXT_LEN: usize = 128;
pub const MAX_KEYNOTE_CODE_LEN: usize = 32;
pub const MAX_KEYNOTE_DESC_LEN: usize = 256;
pub const MIN_POLYGON_VERTICES: usize = 3;
pub const MAX_POLYGON_VERTICES: usize = 64;
pub const MIN_REGION_AREA_M2: f64 = 1e-4;
pub const MIN_SEGMENT_LEN_M: f64 = 0.01;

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

fn validate_color_hex(raw: Option<&str>, default_hex: &str) -> Result<String, (StatusCode, String)> {
    let s = raw.map(str::trim).unwrap_or(default_hex);
    let bytes = s.as_bytes();
    if bytes.len() != 7 || bytes[0] != b'#' || !bytes[1..].iter().all(u8::is_ascii_hexdigit) {
        return Err((StatusCode::BAD_REQUEST, "color_hex must be a 7-character #RRGGBB hex color".to_string()));
    }
    Ok(s.to_ascii_uppercase())
}

fn segment_len_3d(a: [f64; 3], b: [f64; 3]) -> f64 {
    let dx = b[0] - a[0];
    let dy = b[1] - a[1];
    let dz = b[2] - a[2];
    (dx * dx + dy * dy + dz * dz).sqrt()
}

fn segment_len_2d_xy(a: [f64; 3], b: [f64; 3]) -> f64 {
    (b[0] - a[0]).hypot(b[1] - a[1])
}

/// Compute polygon area (shoelace formula) and closed perimeter from 2D vertices.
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
    let n = pts.len();
    let mut sum = 0.0_f64;
    let mut perimeter = 0.0_f64;
    for i in 0..n {
        let a = pts[i];
        let b = pts[(i + 1) % n];
        sum += a[0] * b[1] - b[0] * a[1];
        perimeter += (b[0] - a[0]).hypot(b[1] - a[1]);
    }
    let area = 0.5 * sum.abs();
    if !area.is_finite() || area < MIN_REGION_AREA_M2 {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("filled region boundary must be non-degenerate with area >= {MIN_REGION_AREA_M2} m2"),
        ));
    }
    if !perimeter.is_finite() || perimeter < MIN_SEGMENT_LEN_M {
        return Err((StatusCode::BAD_REQUEST, "filled region perimeter must be finite and positive".to_string()));
    }
    Ok((area, perimeter))
}

/// Remove element-bound keynotes when an element is deleted or replaced.
pub(crate) fn prune_element_keynotes(cat: &mut StudioCatalog, element_id: u32) {
    cat.keynotes.retain(|_, kn| kn.element_id != Some(element_id));
}

// ---------------------------------------------------------------------------
// 1. Filled Regions & Masking Regions (FR / MR)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioFilledRegion {
    pub id: u32,
    pub name: String,
    pub view_name: String,
    pub kind: String,
    pub pattern: String,
    pub color_hex: String,
    pub masking: bool,
    pub boundary_m: Vec<[f64; 2]>,
    pub area_m2: f64,
    pub perimeter_m: f64,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateFilledRegionRequest {
    pub name: String,
    #[serde(default)]
    pub view_name: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub pattern: Option<String>,
    #[serde(default)]
    pub color_hex: Option<String>,
    #[serde(default = "default_true")]
    pub masking: bool,
    pub boundary_m: Vec<[f64; 2]>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ListFilledRegionsResponse {
    pub filled_regions: Vec<StudioFilledRegion>,
    pub total_filled_regions: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateFilledRegionResponse {
    pub filled_region: StudioFilledRegion,
    pub total_filled_regions: usize,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeleteFilledRegionResponse {
    pub deleted_filled_region_id: u32,
    pub total_filled_regions: usize,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

fn normalize_region_kind(raw: Option<&str>) -> Result<String, (StatusCode, String)> {
    match raw.map(str::trim).unwrap_or("filled_region").to_ascii_lowercase().as_str() {
        "filled_region" => Ok("filled_region".to_string()),
        "masking_region" => Ok("masking_region".to_string()),
        _ => Err((StatusCode::BAD_REQUEST, "kind must be 'filled_region' or 'masking_region'".to_string())),
    }
}

fn normalize_region_pattern(raw: Option<&str>, kind: &str) -> Result<String, (StatusCode, String)> {
    let default_pat = if kind == "masking_region" { "none" } else { "solid_fill" };
    match raw.map(str::trim).unwrap_or(default_pat).to_ascii_lowercase().as_str() {
        "solid_fill" => Ok("solid_fill".to_string()),
        "diagonal_crosshatch" => Ok("diagonal_crosshatch".to_string()),
        "concrete" => Ok("concrete".to_string()),
        "earth" => Ok("earth".to_string()),
        "gypsum_plaster" => Ok("gypsum_plaster".to_string()),
        "insulation" => Ok("insulation".to_string()),
        "masonry" => Ok("masonry".to_string()),
        "steel" => Ok("steel".to_string()),
        "wood" => Ok("wood".to_string()),
        "none" => Ok("none".to_string()),
        _ => Err((
            StatusCode::BAD_REQUEST,
            "pattern must be one of 'solid_fill', 'diagonal_crosshatch', 'concrete', 'earth', 'gypsum_plaster', 'insulation', 'masonry', 'steel', 'wood', or 'none'"
                .to_string(),
        )),
    }
}

pub(crate) async fn list_filled_regions(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<ListFilledRegionsResponse>, (StatusCode, String)> {
    let _actor = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(list_filled_regions_inner(&state)?))
}

pub(crate) fn list_filled_regions_inner(state: &StudioState) -> Result<ListFilledRegionsResponse, (StatusCode, String)> {
    let _w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let filled_regions: Vec<StudioFilledRegion> = cat.filled_regions.values().cloned().collect();
    let total_filled_regions = filled_regions.len();
    Ok(ListFilledRegionsResponse { filled_regions, total_filled_regions })
}

pub(crate) async fn create_filled_region(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateFilledRegionRequest>,
) -> Result<(StatusCode, Json<CreateFilledRegionResponse>), (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    let resp = create_filled_region_inner(&state, &actor.user, req)?;
    Ok((StatusCode::CREATED, Json(resp)))
}

pub(crate) fn create_filled_region_inner(
    state: &StudioState,
    actor: &str,
    req: CreateFilledRegionRequest,
) -> Result<CreateFilledRegionResponse, (StatusCode, String)> {
    let name = validate_short_text("name", &req.name, 1, MAX_SHORT_TEXT_LEN)?;
    let view_name = match req.view_name.as_deref() {
        Some(v) => validate_short_text("view_name", v, 1, MAX_SHORT_TEXT_LEN)?,
        None => "Level 1".to_string(),
    };
    let kind = normalize_region_kind(req.kind.as_deref())?;
    let pattern = normalize_region_pattern(req.pattern.as_deref(), &kind)?;
    let default_hex = if kind == "masking_region" { "#FFFFFF" } else { "#D9E2EC" };
    let color_hex = validate_color_hex(req.color_hex.as_deref(), default_hex)?;
    let masking = if kind == "masking_region" { true } else { req.masking };
    let (area_m2, perimeter_m) = polygon_area_and_perimeter(&req.boundary_m)?;

    // Canonical lock order: writer -> history -> catalog
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    if cat.filled_regions.len() >= MAX_FILLED_REGIONS {
        return Err((StatusCode::BAD_REQUEST, format!("filled region count exceeds limit ({MAX_FILLED_REGIONS})")));
    }

    let id = cat.next_filled_region_id;
    cat.next_filled_region_id = cat
        .next_filled_region_id
        .checked_add(1)
        .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "filled region ID overflow".to_string()))?;

    let filled_region =
        StudioFilledRegion { id, name, view_name, kind, pattern, color_hex, masking, boundary_m: req.boundary_m, area_m2, perimeter_m };
    cat.filled_regions.insert(id, filled_region.clone());
    hist.push_undo(StudioCommand::FilledRegionsChanged { changes: vec![(id, None, Some(filled_region.clone()))] });
    let total_filled_regions = cat.filled_regions.len();
    let (undo_depth, redo_depth) = (hist.undo_stack.len(), hist.redo_stack.len());
    drop(cat);
    drop(hist);
    drop(w);

    state.emit_studio_event(
        "filled_region_created",
        actor,
        None,
        Some(format!("created {} '{}' ({:.2} m2)", filled_region.kind, filled_region.name, filled_region.area_m2)),
    );
    Ok(CreateFilledRegionResponse { filled_region, total_filled_regions, undo_depth, redo_depth })
}

pub(crate) async fn delete_filled_region(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(filled_region_id): Path<u32>,
) -> Result<Json<DeleteFilledRegionResponse>, (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    Ok(Json(delete_filled_region_inner(&state, &actor.user, filled_region_id)?))
}

pub(crate) fn delete_filled_region_inner(
    state: &StudioState,
    actor: &str,
    filled_region_id: u32,
) -> Result<DeleteFilledRegionResponse, (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let prev = cat
        .filled_regions
        .remove(&filled_region_id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("filled region {filled_region_id} not found")))?;
    hist.push_undo(StudioCommand::FilledRegionsChanged { changes: vec![(filled_region_id, Some(prev), None)] });
    let total_filled_regions = cat.filled_regions.len();
    let (undo_depth, redo_depth) = (hist.undo_stack.len(), hist.redo_stack.len());
    drop(cat);
    drop(hist);
    drop(w);

    state.emit_studio_event("filled_region_deleted", actor, None, Some(format!("deleted filled region #{filled_region_id}")));
    Ok(DeleteFilledRegionResponse { deleted_filled_region_id: filled_region_id, total_filled_regions, undo_depth, redo_depth })
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FilledRegionMcpRequest {
    pub action: String,
    #[serde(default)]
    pub filled_region_id: Option<u32>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub view_name: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub pattern: Option<String>,
    #[serde(default)]
    pub color_hex: Option<String>,
    #[serde(default)]
    pub masking: Option<bool>,
    #[serde(default)]
    pub boundary_m: Option<Vec<[f64; 2]>>,
}

pub(crate) fn manage_filled_regions_mcp_inner(
    state: &StudioState,
    actor: &str,
    role: Role,
    req: FilledRegionMcpRequest,
) -> Result<(serde_json::Value, String), (StatusCode, String)> {
    match req.action.trim().to_ascii_lowercase().as_str() {
        "list" => {
            let resp = list_filled_regions_inner(state)?;
            let summary = format!("{} filled/masking region(s).", resp.total_filled_regions);
            let val = serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            Ok((val, summary))
        }
        "create" => {
            if !crate::phase8::role_satisfies(role, Role::Editor) {
                return Err((StatusCode::FORBIDDEN, "filled region create requires Editor or Admin role".to_string()));
            }
            let name = req.name.ok_or_else(|| (StatusCode::BAD_REQUEST, "name is required for action 'create'".to_string()))?;
            let boundary_m =
                req.boundary_m.ok_or_else(|| (StatusCode::BAD_REQUEST, "boundary_m is required for action 'create'".to_string()))?;
            let create_req = CreateFilledRegionRequest {
                name,
                view_name: req.view_name,
                kind: req.kind,
                pattern: req.pattern,
                color_hex: req.color_hex,
                masking: req.masking.unwrap_or(true),
                boundary_m,
            };
            let resp = create_filled_region_inner(state, actor, create_req)?;
            let summary = format!(
                "Created {} #{} '{}' ({:.2} m2).",
                resp.filled_region.kind, resp.filled_region.id, resp.filled_region.name, resp.filled_region.area_m2
            );
            let val = serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            Ok((val, summary))
        }
        "delete" => {
            if !crate::phase8::role_satisfies(role, Role::Editor) {
                return Err((StatusCode::FORBIDDEN, "filled region delete requires Editor or Admin role".to_string()));
            }
            let fr_id = req
                .filled_region_id
                .ok_or_else(|| (StatusCode::BAD_REQUEST, "filled_region_id is required for action 'delete'".to_string()))?;
            let resp = delete_filled_region_inner(state, actor, fr_id)?;
            let summary = format!("Deleted filled region #{fr_id}.");
            let val = serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            Ok((val, summary))
        }
        _ => Err((StatusCode::BAD_REQUEST, "unknown action: expected 'create', 'delete', or 'list'".to_string())),
    }
}

// ---------------------------------------------------------------------------
// 2. Detail Lines & Model Lines (DL / LI)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioDetailLine {
    pub id: u32,
    pub kind: String,
    pub line_style: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub view_name: Option<String>,
    pub start_m: [f64; 3],
    pub end_m: [f64; 3],
    pub locked: bool,
    pub length_m: f64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateDetailLineRequest {
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub line_style: Option<String>,
    #[serde(default)]
    pub view_name: Option<String>,
    pub start_m: [f64; 3],
    pub end_m: [f64; 3],
    #[serde(default)]
    pub locked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ListDetailLinesResponse {
    pub detail_lines: Vec<StudioDetailLine>,
    pub total_detail_lines: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateDetailLineResponse {
    pub detail_line: StudioDetailLine,
    pub total_detail_lines: usize,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeleteDetailLineResponse {
    pub deleted_detail_line_id: u32,
    pub total_detail_lines: usize,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

fn normalize_line_kind(raw: Option<&str>) -> Result<String, (StatusCode, String)> {
    match raw.map(str::trim).unwrap_or("detail_line").to_ascii_lowercase().as_str() {
        "detail_line" => Ok("detail_line".to_string()),
        "model_line" => Ok("model_line".to_string()),
        _ => Err((StatusCode::BAD_REQUEST, "kind must be 'detail_line' or 'model_line'".to_string())),
    }
}

fn normalize_line_style(raw: Option<&str>) -> Result<String, (StatusCode, String)> {
    match raw.map(str::trim).unwrap_or("thin_lines").to_ascii_lowercase().as_str() {
        "thin_lines" => Ok("thin_lines".to_string()),
        "medium_lines" => Ok("medium_lines".to_string()),
        "wide_lines" => Ok("wide_lines".to_string()),
        "hidden" => Ok("hidden".to_string()),
        "centerline" => Ok("centerline".to_string()),
        "overhead" => Ok("overhead".to_string()),
        "demolished" => Ok("demolished".to_string()),
        _ => Err((
            StatusCode::BAD_REQUEST,
            "line_style must be one of 'thin_lines', 'medium_lines', 'wide_lines', 'hidden', 'centerline', 'overhead', or 'demolished'"
                .to_string(),
        )),
    }
}

pub(crate) async fn list_detail_lines(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<ListDetailLinesResponse>, (StatusCode, String)> {
    let _actor = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(list_detail_lines_inner(&state)?))
}

pub(crate) fn list_detail_lines_inner(state: &StudioState) -> Result<ListDetailLinesResponse, (StatusCode, String)> {
    let _w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let detail_lines: Vec<StudioDetailLine> = cat.detail_lines.values().cloned().collect();
    let total_detail_lines = detail_lines.len();
    Ok(ListDetailLinesResponse { detail_lines, total_detail_lines })
}

pub(crate) async fn create_detail_line(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateDetailLineRequest>,
) -> Result<(StatusCode, Json<CreateDetailLineResponse>), (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    let resp = create_detail_line_inner(&state, &actor.user, req)?;
    Ok((StatusCode::CREATED, Json(resp)))
}

pub(crate) fn create_detail_line_inner(
    state: &StudioState,
    actor: &str,
    req: CreateDetailLineRequest,
) -> Result<CreateDetailLineResponse, (StatusCode, String)> {
    let kind = normalize_line_kind(req.kind.as_deref())?;
    let line_style = normalize_line_style(req.line_style.as_deref())?;
    let view_name = if kind == "detail_line" {
        match req.view_name.as_deref() {
            Some(v) => Some(validate_short_text("view_name", v, 1, MAX_SHORT_TEXT_LEN)?),
            None => Some("Level 1".to_string()),
        }
    } else {
        None
    };
    validate_point_3d("start_m", req.start_m)?;
    validate_point_3d("end_m", req.end_m)?;
    if kind == "detail_line" {
        let horiz_len_m = segment_len_2d_xy(req.start_m, req.end_m);
        if !horiz_len_m.is_finite() || horiz_len_m < MIN_SEGMENT_LEN_M {
            return Err((StatusCode::BAD_REQUEST, format!("detail line horizontal length must be at least {MIN_SEGMENT_LEN_M} m")));
        }
    }
    let length_m = segment_len_3d(req.start_m, req.end_m);
    if !length_m.is_finite() || length_m < MIN_SEGMENT_LEN_M {
        return Err((StatusCode::BAD_REQUEST, format!("line length must be at least {MIN_SEGMENT_LEN_M} m")));
    }

    // Canonical lock order: writer -> history -> catalog
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    if cat.detail_lines.len() >= MAX_DETAIL_LINES {
        return Err((StatusCode::BAD_REQUEST, format!("detail/model line count exceeds limit ({MAX_DETAIL_LINES})")));
    }

    let id = cat.next_detail_line_id;
    cat.next_detail_line_id =
        cat.next_detail_line_id.checked_add(1).ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "detail line ID overflow".to_string()))?;

    let detail_line =
        StudioDetailLine { id, kind, line_style, view_name, start_m: req.start_m, end_m: req.end_m, locked: req.locked, length_m };
    cat.detail_lines.insert(id, detail_line.clone());
    hist.push_undo(StudioCommand::DetailLinesChanged { changes: vec![(id, None, Some(detail_line.clone()))] });
    let total_detail_lines = cat.detail_lines.len();
    let (undo_depth, redo_depth) = (hist.undo_stack.len(), hist.redo_stack.len());
    drop(cat);
    drop(hist);
    drop(w);

    state.emit_studio_event(
        "detail_line_created",
        actor,
        None,
        Some(format!("created {} #{} ({}, {:.2} m)", detail_line.kind, detail_line.id, detail_line.line_style, detail_line.length_m)),
    );
    Ok(CreateDetailLineResponse { detail_line, total_detail_lines, undo_depth, redo_depth })
}

pub(crate) async fn delete_detail_line(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(detail_line_id): Path<u32>,
) -> Result<Json<DeleteDetailLineResponse>, (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    Ok(Json(delete_detail_line_inner(&state, &actor.user, detail_line_id)?))
}

pub(crate) fn delete_detail_line_inner(
    state: &StudioState,
    actor: &str,
    detail_line_id: u32,
) -> Result<DeleteDetailLineResponse, (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let existing =
        cat.detail_lines.get(&detail_line_id).ok_or_else(|| (StatusCode::NOT_FOUND, format!("detail line {detail_line_id} not found")))?;
    if existing.locked {
        return Err((StatusCode::CONFLICT, format!("detail line {detail_line_id} is locked and cannot be deleted")));
    }
    let prev = cat
        .detail_lines
        .remove(&detail_line_id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("detail line {detail_line_id} not found")))?;
    hist.push_undo(StudioCommand::DetailLinesChanged { changes: vec![(detail_line_id, Some(prev), None)] });
    let total_detail_lines = cat.detail_lines.len();
    let (undo_depth, redo_depth) = (hist.undo_stack.len(), hist.redo_stack.len());
    drop(cat);
    drop(hist);
    drop(w);

    state.emit_studio_event("detail_line_deleted", actor, None, Some(format!("deleted detail line #{detail_line_id}")));
    Ok(DeleteDetailLineResponse { deleted_detail_line_id: detail_line_id, total_detail_lines, undo_depth, redo_depth })
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DetailLineMcpRequest {
    pub action: String,
    #[serde(default)]
    pub detail_line_id: Option<u32>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub line_style: Option<String>,
    #[serde(default)]
    pub view_name: Option<String>,
    #[serde(default)]
    pub start_m: Option<[f64; 3]>,
    #[serde(default)]
    pub end_m: Option<[f64; 3]>,
    #[serde(default)]
    pub locked: bool,
}

pub(crate) fn manage_detail_lines_mcp_inner(
    state: &StudioState,
    actor: &str,
    role: Role,
    req: DetailLineMcpRequest,
) -> Result<(serde_json::Value, String), (StatusCode, String)> {
    match req.action.trim().to_ascii_lowercase().as_str() {
        "list" => {
            let resp = list_detail_lines_inner(state)?;
            let summary = format!("{} detail/model line(s).", resp.total_detail_lines);
            let val = serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            Ok((val, summary))
        }
        "create" => {
            if !crate::phase8::role_satisfies(role, Role::Editor) {
                return Err((StatusCode::FORBIDDEN, "detail line create requires Editor or Admin role".to_string()));
            }
            let start_m = req.start_m.ok_or_else(|| (StatusCode::BAD_REQUEST, "start_m is required for action 'create'".to_string()))?;
            let end_m = req.end_m.ok_or_else(|| (StatusCode::BAD_REQUEST, "end_m is required for action 'create'".to_string()))?;
            let create_req = CreateDetailLineRequest {
                kind: req.kind,
                line_style: req.line_style,
                view_name: req.view_name,
                start_m,
                end_m,
                locked: req.locked,
            };
            let resp = create_detail_line_inner(state, actor, create_req)?;
            let summary = format!(
                "Created {} #{} ({}, {:.2} m).",
                resp.detail_line.kind, resp.detail_line.id, resp.detail_line.line_style, resp.detail_line.length_m
            );
            let val = serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            Ok((val, summary))
        }
        "delete" => {
            if !crate::phase8::role_satisfies(role, Role::Editor) {
                return Err((StatusCode::FORBIDDEN, "detail line delete requires Editor or Admin role".to_string()));
            }
            let dl_id = req
                .detail_line_id
                .ok_or_else(|| (StatusCode::BAD_REQUEST, "detail_line_id is required for action 'delete'".to_string()))?;
            let resp = delete_detail_line_inner(state, actor, dl_id)?;
            let summary = format!("Deleted detail line #{dl_id}.");
            let val = serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            Ok((val, summary))
        }
        _ => Err((StatusCode::BAD_REQUEST, "unknown action: expected 'create', 'delete', or 'list'".to_string())),
    }
}

// ---------------------------------------------------------------------------
// 3. Keynote Annotations (KN)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioKeynote {
    pub id: u32,
    pub keynote_code: String,
    pub description: String,
    pub kind: String,
    pub view_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub element_id: Option<u32>,
    pub anchor_m: [f64; 3],
    #[serde(skip_serializing_if = "Option::is_none")]
    pub leader_end_m: Option<[f64; 3]>,
    pub leader_length_m: f64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateKeynoteRequest {
    pub keynote_code: String,
    pub description: String,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub view_name: Option<String>,
    #[serde(default)]
    pub element_id: Option<u32>,
    pub anchor_m: [f64; 3],
    #[serde(default)]
    pub leader_end_m: Option<[f64; 3]>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ListKeynotesResponse {
    pub keynotes: Vec<StudioKeynote>,
    pub total_keynotes: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateKeynoteResponse {
    pub keynote: StudioKeynote,
    pub total_keynotes: usize,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeleteKeynoteResponse {
    pub deleted_keynote_id: u32,
    pub total_keynotes: usize,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

fn normalize_keynote_kind(raw: Option<&str>) -> Result<String, (StatusCode, String)> {
    match raw.map(str::trim).unwrap_or("element").to_ascii_lowercase().as_str() {
        "element" => Ok("element".to_string()),
        "material" => Ok("material".to_string()),
        "user" => Ok("user".to_string()),
        _ => Err((StatusCode::BAD_REQUEST, "kind must be 'element', 'material', or 'user'".to_string())),
    }
}

pub(crate) async fn list_keynotes(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<ListKeynotesResponse>, (StatusCode, String)> {
    let _actor = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(list_keynotes_inner(&state)?))
}

pub(crate) fn list_keynotes_inner(state: &StudioState) -> Result<ListKeynotesResponse, (StatusCode, String)> {
    let _w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let keynotes: Vec<StudioKeynote> = cat.keynotes.values().cloned().collect();
    let total_keynotes = keynotes.len();
    Ok(ListKeynotesResponse { keynotes, total_keynotes })
}

pub(crate) async fn create_keynote(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateKeynoteRequest>,
) -> Result<(StatusCode, Json<CreateKeynoteResponse>), (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    let resp = create_keynote_inner(&state, &actor.user, req)?;
    Ok((StatusCode::CREATED, Json(resp)))
}

pub(crate) fn create_keynote_inner(
    state: &StudioState,
    actor: &str,
    req: CreateKeynoteRequest,
) -> Result<CreateKeynoteResponse, (StatusCode, String)> {
    let keynote_code = validate_short_text("keynote_code", &req.keynote_code, 1, MAX_KEYNOTE_CODE_LEN)?;
    let description = validate_short_text("description", &req.description, 1, MAX_KEYNOTE_DESC_LEN)?;
    let kind = normalize_keynote_kind(req.kind.as_deref())?;
    let view_name = match req.view_name.as_deref() {
        Some(v) => validate_short_text("view_name", v, 1, MAX_SHORT_TEXT_LEN)?,
        None => "Level 1".to_string(),
    };
    validate_point_3d("anchor_m", req.anchor_m)?;
    let leader_length_m = if let Some(end) = req.leader_end_m {
        validate_point_3d("leader_end_m", end)?;
        let len = segment_len_3d(req.anchor_m, end);
        if !len.is_finite() || len < MIN_SEGMENT_LEN_M {
            return Err((StatusCode::BAD_REQUEST, format!("leader length must be at least {MIN_SEGMENT_LEN_M} m")));
        }
        len
    } else {
        0.0
    };

    // Canonical lock order: writer -> history -> catalog
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    if let Some(eid) = req.element_id
        && !w.elements.iter().any(|e| e.id == eid && e.placed && is_3d_model_category(e.category))
    {
        return Err((StatusCode::NOT_FOUND, format!("element {eid} not found")));
    }
    if cat.keynotes.len() >= MAX_KEYNOTES {
        return Err((StatusCode::BAD_REQUEST, format!("keynote count exceeds limit ({MAX_KEYNOTES})")));
    }

    let id = cat.next_keynote_id;
    cat.next_keynote_id =
        cat.next_keynote_id.checked_add(1).ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "keynote ID overflow".to_string()))?;

    let keynote = StudioKeynote {
        id,
        keynote_code,
        description,
        kind,
        view_name,
        element_id: req.element_id,
        anchor_m: req.anchor_m,
        leader_end_m: req.leader_end_m,
        leader_length_m,
    };
    cat.keynotes.insert(id, keynote.clone());
    hist.push_undo(StudioCommand::KeynotesChanged { changes: vec![(id, None, Some(keynote.clone()))] });
    let total_keynotes = cat.keynotes.len();
    let (undo_depth, redo_depth) = (hist.undo_stack.len(), hist.redo_stack.len());
    drop(cat);
    drop(hist);
    drop(w);

    state.emit_studio_event(
        "keynote_created",
        actor,
        keynote.element_id,
        Some(format!("created keynote #{} [{}] ({})", keynote.id, keynote.keynote_code, keynote.kind)),
    );
    Ok(CreateKeynoteResponse { keynote, total_keynotes, undo_depth, redo_depth })
}

pub(crate) async fn delete_keynote(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(keynote_id): Path<u32>,
) -> Result<Json<DeleteKeynoteResponse>, (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    Ok(Json(delete_keynote_inner(&state, &actor.user, keynote_id)?))
}

pub(crate) fn delete_keynote_inner(
    state: &StudioState,
    actor: &str,
    keynote_id: u32,
) -> Result<DeleteKeynoteResponse, (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let prev = cat.keynotes.remove(&keynote_id).ok_or_else(|| (StatusCode::NOT_FOUND, format!("keynote {keynote_id} not found")))?;
    let elem_id = prev.element_id;
    hist.push_undo(StudioCommand::KeynotesChanged { changes: vec![(keynote_id, Some(prev), None)] });
    let total_keynotes = cat.keynotes.len();
    let (undo_depth, redo_depth) = (hist.undo_stack.len(), hist.redo_stack.len());
    drop(cat);
    drop(hist);
    drop(w);

    state.emit_studio_event("keynote_deleted", actor, elem_id, Some(format!("deleted keynote #{keynote_id}")));
    Ok(DeleteKeynoteResponse { deleted_keynote_id: keynote_id, total_keynotes, undo_depth, redo_depth })
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeynoteMcpRequest {
    pub action: String,
    #[serde(default)]
    pub keynote_id: Option<u32>,
    #[serde(default)]
    pub keynote_code: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub view_name: Option<String>,
    #[serde(default)]
    pub element_id: Option<u32>,
    #[serde(default)]
    pub anchor_m: Option<[f64; 3]>,
    #[serde(default)]
    pub leader_end_m: Option<[f64; 3]>,
}

pub(crate) fn manage_keynotes_mcp_inner(
    state: &StudioState,
    actor: &str,
    role: Role,
    req: KeynoteMcpRequest,
) -> Result<(serde_json::Value, String), (StatusCode, String)> {
    match req.action.trim().to_ascii_lowercase().as_str() {
        "list" => {
            let resp = list_keynotes_inner(state)?;
            let summary = format!("{} keynote(s).", resp.total_keynotes);
            let val = serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            Ok((val, summary))
        }
        "create" => {
            if !crate::phase8::role_satisfies(role, Role::Editor) {
                return Err((StatusCode::FORBIDDEN, "keynote create requires Editor or Admin role".to_string()));
            }
            let keynote_code =
                req.keynote_code.ok_or_else(|| (StatusCode::BAD_REQUEST, "keynote_code is required for action 'create'".to_string()))?;
            let description =
                req.description.ok_or_else(|| (StatusCode::BAD_REQUEST, "description is required for action 'create'".to_string()))?;
            let anchor_m = req.anchor_m.ok_or_else(|| (StatusCode::BAD_REQUEST, "anchor_m is required for action 'create'".to_string()))?;
            let create_req = CreateKeynoteRequest {
                keynote_code,
                description,
                kind: req.kind,
                view_name: req.view_name,
                element_id: req.element_id,
                anchor_m,
                leader_end_m: req.leader_end_m,
            };
            let resp = create_keynote_inner(state, actor, create_req)?;
            let summary = format!("Created keynote #{} [{}].", resp.keynote.id, resp.keynote.keynote_code);
            let val = serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            Ok((val, summary))
        }
        "delete" => {
            if !crate::phase8::role_satisfies(role, Role::Editor) {
                return Err((StatusCode::FORBIDDEN, "keynote delete requires Editor or Admin role".to_string()));
            }
            let kn_id =
                req.keynote_id.ok_or_else(|| (StatusCode::BAD_REQUEST, "keynote_id is required for action 'delete'".to_string()))?;
            let resp = delete_keynote_inner(state, actor, kn_id)?;
            let summary = format!("Deleted keynote #{kn_id}.");
            let val = serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            Ok((val, summary))
        }
        _ => Err((StatusCode::BAD_REQUEST, "unknown action: expected 'create', 'delete', or 'list'".to_string())),
    }
}
