//! Phase 66: Revit Construction Documentation & Detailing Parity:
//! 1. Spot Elevation & Spot Slope Annotations (`EL` / `SL`)
//!    (`GET/POST /api/studio/annotations/spots`, `DELETE /api/studio/annotations/spots/{id}`, MCP `#199 revcraft_manage_spot_annotations`)
//! 2. Revision Clouds & Issue Register
//!    (`GET/POST /api/studio/annotations/revisions`, `DELETE /api/studio/annotations/revisions/{id}`, MCP `#200 revcraft_manage_revision_clouds`)
//! 3. Callout / Section / Detail Views
//!    (`GET/POST /api/studio/views/callouts`, `DELETE /api/studio/views/callouts/{id}`, MCP `#201 revcraft_manage_callout_views`)

use std::collections::BTreeSet;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use revcraft_cloud_workshare::Role;
use serde::{Deserialize, Serialize};

use crate::{MAX_COORD_M, StudioCatalog, StudioCommand, StudioState, ft_to_m, is_3d_model_category, require_studio_role};

pub const MAX_SPOT_ANNOTATIONS: usize = 256;
pub const MAX_REVISION_CLOUDS: usize = 128;
pub const MAX_REVISION_ELEMENTS: usize = 64;
pub const MAX_CALLOUT_VIEWS: usize = 128;
pub const MAX_ANNOTATION_TEXT_LEN: usize = 128;
pub const MAX_PADDING_M: f64 = 50.0;
pub const MIN_SLOPE_RUN_M: f64 = 0.01;
pub const MIN_SCALE_DENOM: u32 = 1;
pub const MAX_SCALE_DENOM: u32 = 5000;

fn validate_point_m(label: &str, p: [f64; 3]) -> Result<(), (StatusCode, String)> {
    for v in p {
        if !v.is_finite() || v.abs() > MAX_COORD_M {
            return Err((StatusCode::BAD_REQUEST, format!("{label} coordinates must be finite within +/-{MAX_COORD_M} m limit")));
        }
    }
    Ok(())
}

fn validate_bbox_m(label: &str, min_m: [f64; 3], max_m: [f64; 3]) -> Result<(), (StatusCode, String)> {
    validate_point_m(&format!("{label}.min_m"), min_m)?;
    validate_point_m(&format!("{label}.max_m"), max_m)?;
    for ax in 0..3 {
        if max_m[ax] < min_m[ax] {
            return Err((StatusCode::BAD_REQUEST, format!("{label} has inverted bounds on axis {ax}")));
        }
    }
    Ok(())
}

fn validate_element_bbox_m(id: u32, bbox: &revcraft_rvt_writer::FeetBox) -> Result<([f64; 3], [f64; 3]), (StatusCode, String)> {
    let min_m = [ft_to_m(bbox.min[0]), ft_to_m(bbox.min[1]), ft_to_m(bbox.min[2])];
    let max_m = [ft_to_m(bbox.max[0]), ft_to_m(bbox.max[1]), ft_to_m(bbox.max[2])];
    for ax in 0..3 {
        if !min_m[ax].is_finite() || !max_m[ax].is_finite() || max_m[ax] < min_m[ax] {
            return Err((StatusCode::BAD_REQUEST, format!("element {id} has invalid bounding box on axis {ax}")));
        }
    }
    Ok((min_m, max_m))
}

fn validate_text(field: &str, raw: &str, min_chars: usize, max_chars: usize) -> Result<String, (StatusCode, String)> {
    let trimmed = raw.trim();
    let count = trimmed.chars().count();
    if count < min_chars || count > max_chars || trimmed.chars().any(char::is_control) {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must be within {min_chars}..={max_chars} non-control characters")));
    }
    Ok(trimmed.to_string())
}

/// Prunes spot annotations attached to `removed_id` and removes `removed_id` from revision clouds' `element_ids`.
pub(crate) fn prune_element_annotations(cat: &mut StudioCatalog, removed_id: u32) {
    cat.spot_annotations.retain(|_, s| s.element_id != Some(removed_id));
    for rev in cat.revision_clouds.values_mut() {
        rev.element_ids.retain(|&id| id != removed_id);
    }
}

// ---------------------------------------------------------------------------
// 1. Spot Elevation & Spot Slope Annotations (EL / SL)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StudioSpotAnnotation {
    pub id: u32,
    pub kind: String,
    pub element_id: Option<u32>,
    pub point_m: [f64; 3],
    pub to_point_m: Option<[f64; 3]>,
    pub reference: String,
    pub datum_offset_m: f64,
    pub elevation_m: f64,
    pub relative_elevation_m: f64,
    pub slope_percent: Option<f64>,
    pub slope_deg: Option<f64>,
    pub slope_ratio: Option<String>,
    pub label: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateSpotAnnotationRequest {
    pub kind: String,
    #[serde(default)]
    pub element_id: Option<u32>,
    #[serde(default)]
    pub point_m: Option<[f64; 3]>,
    #[serde(default)]
    pub to_point_m: Option<[f64; 3]>,
    #[serde(default)]
    pub reference: Option<String>,
    #[serde(default)]
    pub datum_offset_m: f64,
    #[serde(default)]
    pub label: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ListSpotAnnotationsResponse {
    pub spots: Vec<StudioSpotAnnotation>,
    pub total_spots: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateSpotAnnotationResponse {
    pub spot: StudioSpotAnnotation,
    pub total_spots: usize,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeleteSpotAnnotationResponse {
    pub deleted_spot_id: u32,
    pub total_spots: usize,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

pub(crate) async fn list_spot_annotations(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<ListSpotAnnotationsResponse>, (StatusCode, String)> {
    let _actor = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(list_spot_annotations_inner(&state)?))
}

pub(crate) fn list_spot_annotations_inner(state: &StudioState) -> Result<ListSpotAnnotationsResponse, (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let live_ids: BTreeSet<u32> = w.elements.iter().filter(|e| e.placed && is_3d_model_category(e.category)).map(|e| e.id).collect();
    let spots: Vec<StudioSpotAnnotation> =
        cat.spot_annotations.values().filter(|s| s.element_id.is_none_or(|eid| live_ids.contains(&eid))).cloned().collect();
    let total_spots = spots.len();
    Ok(ListSpotAnnotationsResponse { spots, total_spots })
}

pub(crate) async fn create_spot_annotation(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateSpotAnnotationRequest>,
) -> Result<(StatusCode, Json<CreateSpotAnnotationResponse>), (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    let resp = create_spot_annotation_inner(&state, &actor.user, req)?;
    Ok((StatusCode::CREATED, Json(resp)))
}

pub(crate) fn create_spot_annotation_inner(
    state: &StudioState,
    actor: &str,
    req: CreateSpotAnnotationRequest,
) -> Result<CreateSpotAnnotationResponse, (StatusCode, String)> {
    let kind = req.kind.trim().to_ascii_lowercase();
    if kind != "elevation" && kind != "slope" {
        return Err((StatusCode::BAD_REQUEST, "kind must be 'elevation' or 'slope'".to_string()));
    }
    if !req.datum_offset_m.is_finite() || req.datum_offset_m.abs() > MAX_COORD_M {
        return Err((StatusCode::BAD_REQUEST, format!("datum_offset_m must be finite within +/-{MAX_COORD_M} m limit")));
    }
    let ref_norm = match req.reference {
        Some(r) => {
            let n = r.trim().to_ascii_lowercase();
            if n != "top" && n != "bottom" && n != "center" {
                return Err((StatusCode::BAD_REQUEST, "reference must be 'top', 'bottom', or 'center'".to_string()));
            }
            n
        }
        None => "top".to_string(),
    };
    let custom_label = match req.label {
        Some(l) => Some(validate_text("label", &l, 1, MAX_ANNOTATION_TEXT_LEN)?),
        None => None,
    };
    if let Some(p) = req.point_m {
        validate_point_m("point_m", p)?;
    }
    if let Some(tp) = req.to_point_m {
        validate_point_m("to_point_m", tp)?;
    }

    // Canonical lock order: writer -> history -> catalog
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    if cat.spot_annotations.len() >= MAX_SPOT_ANNOTATIONS {
        return Err((StatusCode::BAD_REQUEST, format!("spot annotation count exceeds limit ({MAX_SPOT_ANNOTATIONS})")));
    }

    let (pt, to_pt) = if let Some(eid) = req.element_id {
        let el = w
            .elements
            .iter()
            .find(|e| e.id == eid && e.placed && is_3d_model_category(e.category))
            .ok_or_else(|| (StatusCode::BAD_REQUEST, format!("placed 3D element {eid} not found")))?;
        let (min_m, max_m) = validate_element_bbox_m(el.id, &el.bbox)?;
        let cx = 0.5 * (min_m[0] + max_m[0]);
        let cy = 0.5 * (min_m[1] + max_m[1]);
        let cz = match ref_norm.as_str() {
            "bottom" => min_m[2],
            "center" => 0.5 * (min_m[2] + max_m[2]),
            _ => max_m[2],
        };
        if kind == "slope" {
            let p0 = req.point_m.unwrap_or([min_m[0], min_m[1], min_m[2]]);
            let p1 = req.to_point_m.unwrap_or([max_m[0], max_m[1], max_m[2]]);
            (p0, Some(p1))
        } else {
            (req.point_m.unwrap_or([cx, cy, cz]), None)
        }
    } else if let Some(p0) = req.point_m {
        if kind == "slope" {
            let p1 =
                req.to_point_m.ok_or_else(|| (StatusCode::BAD_REQUEST, "to_point_m is required for point-based spot slope".to_string()))?;
            (p0, Some(p1))
        } else {
            (p0, None)
        }
    } else {
        return Err((StatusCode::BAD_REQUEST, "provide element_id or point_m for spot annotation".to_string()));
    };

    let elevation_m = pt[2];
    let relative_elevation_m = elevation_m - req.datum_offset_m;
    let (slope_percent, slope_deg, slope_ratio, auto_label) = if kind == "slope" {
        let p1 = to_pt.ok_or_else(|| (StatusCode::BAD_REQUEST, "spot slope requires two points".to_string()))?;
        let dx = p1[0] - pt[0];
        let dy = p1[1] - pt[1];
        let dz = p1[2] - pt[2];
        let run = (dx * dx + dy * dy).sqrt();
        if !run.is_finite() || run < MIN_SLOPE_RUN_M {
            return Err((
                StatusCode::BAD_REQUEST,
                format!("spot slope horizontal run must be >= {MIN_SLOPE_RUN_M} m (within valid slope limit)"),
            ));
        }
        let pct = (dz / run) * 100.0;
        let deg = dz.atan2(run).to_degrees();
        let ratio = if dz.abs() < 1e-6 { "flat".to_string() } else { format!("1:{:.1}", (run / dz.abs())) };
        let lbl = format!("{pct:+.1}% ({ratio})");
        (Some(pct), Some(deg), Some(ratio), lbl)
    } else {
        let lbl = format!("EL {relative_elevation_m:+.3} m");
        (None, None, None, lbl)
    };

    let id = cat.next_spot_id;
    cat.next_spot_id =
        cat.next_spot_id.checked_add(1).ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "spot annotation ID overflow".to_string()))?;

    let spot = StudioSpotAnnotation {
        id,
        kind: kind.clone(),
        element_id: req.element_id,
        point_m: pt,
        to_point_m: to_pt,
        reference: ref_norm,
        datum_offset_m: req.datum_offset_m,
        elevation_m,
        relative_elevation_m,
        slope_percent,
        slope_deg,
        slope_ratio,
        label: custom_label.unwrap_or(auto_label),
    };
    cat.spot_annotations.insert(id, spot.clone());
    hist.push_undo(StudioCommand::SpotAnnotationsChanged { changes: vec![(id, None, Some(spot.clone()))] });
    let live_ids: BTreeSet<u32> = w.elements.iter().filter(|e| e.placed && is_3d_model_category(e.category)).map(|e| e.id).collect();
    let total_spots = cat.spot_annotations.values().filter(|s| s.element_id.is_none_or(|eid| live_ids.contains(&eid))).count();
    let (undo_depth, redo_depth) = (hist.undo_stack.len(), hist.redo_stack.len());
    drop(cat);
    drop(hist);
    drop(w);

    state.emit_studio_event("spot_annotation_created", actor, req.element_id, Some(format!("created spot {kind} #{id} ({})", spot.label)));
    Ok(CreateSpotAnnotationResponse { spot, total_spots, undo_depth, redo_depth })
}

pub(crate) async fn delete_spot_annotation(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(spot_id): Path<u32>,
) -> Result<Json<DeleteSpotAnnotationResponse>, (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    Ok(Json(delete_spot_annotation_inner(&state, &actor.user, spot_id)?))
}

pub(crate) fn delete_spot_annotation_inner(
    state: &StudioState,
    actor: &str,
    spot_id: u32,
) -> Result<DeleteSpotAnnotationResponse, (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let prev =
        cat.spot_annotations.remove(&spot_id).ok_or_else(|| (StatusCode::NOT_FOUND, format!("spot annotation {spot_id} not found")))?;
    let host_el = prev.element_id;
    hist.push_undo(StudioCommand::SpotAnnotationsChanged { changes: vec![(spot_id, Some(prev), None)] });
    let live_ids: BTreeSet<u32> = w.elements.iter().filter(|e| e.placed && is_3d_model_category(e.category)).map(|e| e.id).collect();
    let total_spots = cat.spot_annotations.values().filter(|s| s.element_id.is_none_or(|eid| live_ids.contains(&eid))).count();
    let (undo_depth, redo_depth) = (hist.undo_stack.len(), hist.redo_stack.len());
    drop(cat);
    drop(hist);
    drop(w);

    state.emit_studio_event("spot_annotation_deleted", actor, host_el, Some(format!("deleted spot annotation #{spot_id}")));
    Ok(DeleteSpotAnnotationResponse { deleted_spot_id: spot_id, total_spots, undo_depth, redo_depth })
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpotAnnotationMcpRequest {
    pub action: String,
    #[serde(default)]
    pub spot_id: Option<u32>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub element_id: Option<u32>,
    #[serde(default)]
    pub point_m: Option<[f64; 3]>,
    #[serde(default)]
    pub to_point_m: Option<[f64; 3]>,
    #[serde(default)]
    pub reference: Option<String>,
    #[serde(default)]
    pub datum_offset_m: f64,
    #[serde(default)]
    pub label: Option<String>,
}

pub(crate) fn manage_spot_annotations_mcp_inner(
    state: &StudioState,
    actor: &str,
    role: Role,
    req: SpotAnnotationMcpRequest,
) -> Result<serde_json::Value, (StatusCode, String)> {
    match req.action.trim().to_ascii_lowercase().as_str() {
        "list" => serde_json::to_value(list_spot_annotations_inner(state)?).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string())),
        "create" => {
            if !crate::phase8::role_satisfies(role, Role::Editor) {
                return Err((StatusCode::FORBIDDEN, "Editor role required to create spot annotations".to_string()));
            }
            let kind = req.kind.ok_or_else(|| (StatusCode::BAD_REQUEST, "kind is required for action 'create'".to_string()))?;
            let resp = create_spot_annotation_inner(
                state,
                actor,
                CreateSpotAnnotationRequest {
                    kind,
                    element_id: req.element_id,
                    point_m: req.point_m,
                    to_point_m: req.to_point_m,
                    reference: req.reference,
                    datum_offset_m: req.datum_offset_m,
                    label: req.label,
                },
            )?;
            serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        }
        "delete" => {
            if !crate::phase8::role_satisfies(role, Role::Editor) {
                return Err((StatusCode::FORBIDDEN, "Editor role required to delete spot annotations".to_string()));
            }
            let sid = req.spot_id.ok_or_else(|| (StatusCode::BAD_REQUEST, "spot_id is required for action 'delete'".to_string()))?;
            let resp = delete_spot_annotation_inner(state, actor, sid)?;
            serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        }
        _ => Err((StatusCode::BAD_REQUEST, "unknown action: expected 'create', 'delete', or 'list'".to_string())),
    }
}

// ---------------------------------------------------------------------------
// 2. Revision Clouds & Issue Register
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StudioRevisionCloud {
    pub id: u32,
    pub sequence_number: u32,
    pub description: String,
    pub issued_by: String,
    pub issued_to: String,
    pub issue_date: String,
    pub status: String,
    pub min_m: [f64; 3],
    pub max_m: [f64; 3],
    pub element_ids: Vec<u32>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateRevisionCloudRequest {
    pub description: String,
    #[serde(default)]
    pub issued_by: Option<String>,
    #[serde(default)]
    pub issued_to: Option<String>,
    #[serde(default)]
    pub issue_date: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub element_ids: Option<Vec<u32>>,
    #[serde(default)]
    pub min_m: Option<[f64; 3]>,
    #[serde(default)]
    pub max_m: Option<[f64; 3]>,
    #[serde(default)]
    pub padding_m: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ListRevisionCloudsResponse {
    pub revisions: Vec<StudioRevisionCloud>,
    pub total_revisions: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateRevisionCloudResponse {
    pub revision: StudioRevisionCloud,
    pub total_revisions: usize,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeleteRevisionCloudResponse {
    pub deleted_revision_id: u32,
    pub total_revisions: usize,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

pub(crate) async fn list_revision_clouds(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<ListRevisionCloudsResponse>, (StatusCode, String)> {
    let _actor = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(list_revision_clouds_inner(&state)?))
}

pub(crate) fn list_revision_clouds_inner(state: &StudioState) -> Result<ListRevisionCloudsResponse, (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let live_ids: BTreeSet<u32> = w.elements.iter().filter(|e| e.placed && is_3d_model_category(e.category)).map(|e| e.id).collect();
    let revisions: Vec<StudioRevisionCloud> = cat
        .revision_clouds
        .values()
        .map(|r| {
            let mut copy = r.clone();
            copy.element_ids.retain(|id| live_ids.contains(id));
            copy
        })
        .collect();
    let total_revisions = revisions.len();
    Ok(ListRevisionCloudsResponse { revisions, total_revisions })
}

pub(crate) async fn create_revision_cloud(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateRevisionCloudRequest>,
) -> Result<(StatusCode, Json<CreateRevisionCloudResponse>), (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    let resp = create_revision_cloud_inner(&state, &actor.user, req)?;
    Ok((StatusCode::CREATED, Json(resp)))
}

pub(crate) fn create_revision_cloud_inner(
    state: &StudioState,
    actor: &str,
    req: CreateRevisionCloudRequest,
) -> Result<CreateRevisionCloudResponse, (StatusCode, String)> {
    let description = validate_text("description", &req.description, 1, MAX_ANNOTATION_TEXT_LEN)?;
    let issued_by = match req.issued_by {
        Some(v) => validate_text("issued_by", &v, 0, MAX_ANNOTATION_TEXT_LEN)?,
        None => actor.to_string(),
    };
    let issued_to = match req.issued_to {
        Some(v) => validate_text("issued_to", &v, 0, MAX_ANNOTATION_TEXT_LEN)?,
        None => String::new(),
    };
    let issue_date = match req.issue_date {
        Some(v) => validate_text("issue_date", &v, 0, 32)?,
        None => String::new(),
    };
    let status = match req.status {
        Some(s) => match s.trim().to_ascii_lowercase().as_str() {
            "open" => "Open".to_string(),
            "issued" => "Issued".to_string(),
            "closed" => "Closed".to_string(),
            _ => return Err((StatusCode::BAD_REQUEST, "status must be 'Open', 'Issued', or 'Closed'".to_string())),
        },
        None => "Open".to_string(),
    };
    if !req.padding_m.is_finite() || req.padding_m < 0.0 || req.padding_m > MAX_PADDING_M {
        return Err((StatusCode::BAD_REQUEST, format!("padding_m must be finite within 0..={MAX_PADDING_M} m limit")));
    }

    let mut clean_el_ids = Vec::new();
    if let Some(ids) = req.element_ids {
        if ids.is_empty() || ids.len() > MAX_REVISION_ELEMENTS {
            return Err((StatusCode::BAD_REQUEST, format!("element_ids count must be within 1..={MAX_REVISION_ELEMENTS} limit")));
        }
        let mut seen = BTreeSet::new();
        for id in ids {
            if !seen.insert(id) {
                return Err((StatusCode::BAD_REQUEST, format!("duplicate element_id {id}")));
            }
            clean_el_ids.push(id);
        }
    }

    if let (Some(mn), Some(mx)) = (req.min_m, req.max_m) {
        validate_bbox_m("revision_cloud", mn, mx)?;
    } else if req.min_m.is_some() || req.max_m.is_some() {
        return Err((StatusCode::BAD_REQUEST, "provide both min_m and max_m when specifying explicit bounds".to_string()));
    } else if clean_el_ids.is_empty() {
        return Err((StatusCode::BAD_REQUEST, "provide element_ids or both min_m and max_m".to_string()));
    }

    // Canonical lock order: writer -> history -> catalog
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    if cat.revision_clouds.len() >= MAX_REVISION_CLOUDS {
        return Err((StatusCode::BAD_REQUEST, format!("revision cloud count exceeds limit ({MAX_REVISION_CLOUDS})")));
    }

    let (min_m, max_m) = if let (Some(mn), Some(mx)) = (req.min_m, req.max_m) {
        for &id in &clean_el_ids {
            if !w.elements.iter().any(|e| e.id == id && e.placed && is_3d_model_category(e.category)) {
                return Err((StatusCode::BAD_REQUEST, format!("placed 3D element {id} not found")));
            }
        }
        (mn, mx)
    } else {
        let mut bmin = [f64::INFINITY; 3];
        let mut bmax = [f64::NEG_INFINITY; 3];
        for &id in &clean_el_ids {
            let el = w
                .elements
                .iter()
                .find(|e| e.id == id && e.placed && is_3d_model_category(e.category))
                .ok_or_else(|| (StatusCode::BAD_REQUEST, format!("placed 3D element {id} not found")))?;
            let (emin, emax) = validate_element_bbox_m(el.id, &el.bbox)?;
            for ax in 0..3 {
                if emin[ax] < bmin[ax] {
                    bmin[ax] = emin[ax];
                }
                if emax[ax] > bmax[ax] {
                    bmax[ax] = emax[ax];
                }
            }
        }
        for ax in 0..3 {
            bmin[ax] -= req.padding_m;
            bmax[ax] += req.padding_m;
        }
        validate_bbox_m("revision_cloud", bmin, bmax)?;
        (bmin, bmax)
    };

    let id = cat.next_revision_id;
    cat.next_revision_id =
        cat.next_revision_id.checked_add(1).ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "revision cloud ID overflow".to_string()))?;
    let sequence_number = id;

    let revision = StudioRevisionCloud {
        id,
        sequence_number,
        description,
        issued_by,
        issued_to,
        issue_date,
        status,
        min_m,
        max_m,
        element_ids: clean_el_ids,
    };
    cat.revision_clouds.insert(id, revision.clone());
    hist.push_undo(StudioCommand::RevisionCloudsChanged { changes: vec![(id, None, Some(revision.clone()))] });
    let total_revisions = cat.revision_clouds.len();
    let (undo_depth, redo_depth) = (hist.undo_stack.len(), hist.redo_stack.len());
    drop(cat);
    drop(hist);
    drop(w);

    state.emit_studio_event(
        "revision_cloud_created",
        actor,
        revision.element_ids.first().copied(),
        Some(format!("created revision cloud #{sequence_number}: {}", revision.description)),
    );
    Ok(CreateRevisionCloudResponse { revision, total_revisions, undo_depth, redo_depth })
}

pub(crate) async fn delete_revision_cloud(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(revision_id): Path<u32>,
) -> Result<Json<DeleteRevisionCloudResponse>, (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    Ok(Json(delete_revision_cloud_inner(&state, &actor.user, revision_id)?))
}

pub(crate) fn delete_revision_cloud_inner(
    state: &StudioState,
    actor: &str,
    revision_id: u32,
) -> Result<DeleteRevisionCloudResponse, (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let prev = cat
        .revision_clouds
        .remove(&revision_id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("revision cloud {revision_id} not found")))?;
    hist.push_undo(StudioCommand::RevisionCloudsChanged { changes: vec![(revision_id, Some(prev), None)] });
    let total_revisions = cat.revision_clouds.len();
    let (undo_depth, redo_depth) = (hist.undo_stack.len(), hist.redo_stack.len());
    drop(cat);
    drop(hist);
    drop(w);

    state.emit_studio_event("revision_cloud_deleted", actor, None, Some(format!("deleted revision cloud #{revision_id}")));
    Ok(DeleteRevisionCloudResponse { deleted_revision_id: revision_id, total_revisions, undo_depth, redo_depth })
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RevisionCloudMcpRequest {
    pub action: String,
    #[serde(default)]
    pub revision_id: Option<u32>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub issued_by: Option<String>,
    #[serde(default)]
    pub issued_to: Option<String>,
    #[serde(default)]
    pub issue_date: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub element_ids: Option<Vec<u32>>,
    #[serde(default)]
    pub min_m: Option<[f64; 3]>,
    #[serde(default)]
    pub max_m: Option<[f64; 3]>,
    #[serde(default)]
    pub padding_m: f64,
}

pub(crate) fn manage_revision_clouds_mcp_inner(
    state: &StudioState,
    actor: &str,
    role: Role,
    req: RevisionCloudMcpRequest,
) -> Result<serde_json::Value, (StatusCode, String)> {
    match req.action.trim().to_ascii_lowercase().as_str() {
        "list" => serde_json::to_value(list_revision_clouds_inner(state)?).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string())),
        "create" => {
            if !crate::phase8::role_satisfies(role, Role::Editor) {
                return Err((StatusCode::FORBIDDEN, "Editor role required to create revision clouds".to_string()));
            }
            let description =
                req.description.ok_or_else(|| (StatusCode::BAD_REQUEST, "description is required for action 'create'".to_string()))?;
            let resp = create_revision_cloud_inner(
                state,
                actor,
                CreateRevisionCloudRequest {
                    description,
                    issued_by: req.issued_by,
                    issued_to: req.issued_to,
                    issue_date: req.issue_date,
                    status: req.status,
                    element_ids: req.element_ids,
                    min_m: req.min_m,
                    max_m: req.max_m,
                    padding_m: req.padding_m,
                },
            )?;
            serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        }
        "delete" => {
            if !crate::phase8::role_satisfies(role, Role::Editor) {
                return Err((StatusCode::FORBIDDEN, "Editor role required to delete revision clouds".to_string()));
            }
            let rid =
                req.revision_id.ok_or_else(|| (StatusCode::BAD_REQUEST, "revision_id is required for action 'delete'".to_string()))?;
            let resp = delete_revision_cloud_inner(state, actor, rid)?;
            serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        }
        _ => Err((StatusCode::BAD_REQUEST, "unknown action: expected 'create', 'delete', or 'list'".to_string())),
    }
}

// ---------------------------------------------------------------------------
// 3. Callout / Section / Detail Views
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StudioCalloutView {
    pub id: u32,
    pub name: String,
    pub view_kind: String,
    pub scale_denom: u32,
    pub scale_label: String,
    pub parent_view: String,
    pub min_m: [f64; 3],
    pub max_m: [f64; 3],
    pub elements_in_crop: usize,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateCalloutViewRequest {
    pub name: String,
    pub view_kind: String,
    pub scale_denom: u32,
    #[serde(default)]
    pub parent_view: Option<String>,
    pub min_m: [f64; 3],
    pub max_m: [f64; 3],
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ListCalloutViewsResponse {
    pub callouts: Vec<StudioCalloutView>,
    pub total_callouts: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateCalloutViewResponse {
    pub callout: StudioCalloutView,
    pub total_callouts: usize,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeleteCalloutViewResponse {
    pub deleted_callout_id: u32,
    pub total_callouts: usize,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

fn count_elements_in_crop(w: &revcraft_rvt_writer::RvtWriter, min_m: [f64; 3], max_m: [f64; 3]) -> usize {
    w.elements
        .iter()
        .filter(|e| e.placed && is_3d_model_category(e.category))
        .filter(|e| {
            let emin = [ft_to_m(e.bbox.min[0]), ft_to_m(e.bbox.min[1]), ft_to_m(e.bbox.min[2])];
            let emax = [ft_to_m(e.bbox.max[0]), ft_to_m(e.bbox.max[1]), ft_to_m(e.bbox.max[2])];
            (0..3).all(|ax| emin[ax].is_finite() && emax[ax].is_finite() && emax[ax] >= min_m[ax] && emin[ax] <= max_m[ax])
        })
        .count()
}

pub(crate) async fn list_callout_views(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<ListCalloutViewsResponse>, (StatusCode, String)> {
    let _actor = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(list_callout_views_inner(&state)?))
}

pub(crate) fn list_callout_views_inner(state: &StudioState) -> Result<ListCalloutViewsResponse, (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let callouts: Vec<StudioCalloutView> = cat
        .callout_views
        .values()
        .map(|c| {
            let mut copy = c.clone();
            copy.elements_in_crop = count_elements_in_crop(&w, copy.min_m, copy.max_m);
            copy
        })
        .collect();
    let total_callouts = callouts.len();
    Ok(ListCalloutViewsResponse { callouts, total_callouts })
}

pub(crate) async fn create_callout_view(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateCalloutViewRequest>,
) -> Result<(StatusCode, Json<CreateCalloutViewResponse>), (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    let resp = create_callout_view_inner(&state, &actor.user, req)?;
    Ok((StatusCode::CREATED, Json(resp)))
}

pub(crate) fn create_callout_view_inner(
    state: &StudioState,
    actor: &str,
    req: CreateCalloutViewRequest,
) -> Result<CreateCalloutViewResponse, (StatusCode, String)> {
    let name = validate_text("name", &req.name, 1, MAX_ANNOTATION_TEXT_LEN)?;
    let view_kind = match req.view_kind.trim().to_ascii_lowercase().as_str() {
        "plan_callout" => "plan_callout".to_string(),
        "wall_section" => "wall_section".to_string(),
        "building_section" => "building_section".to_string(),
        "detail" => "detail".to_string(),
        _ => {
            return Err((
                StatusCode::BAD_REQUEST,
                "view_kind must be 'plan_callout', 'wall_section', 'building_section', or 'detail'".to_string(),
            ));
        }
    };
    if !(MIN_SCALE_DENOM..=MAX_SCALE_DENOM).contains(&req.scale_denom) {
        return Err((StatusCode::BAD_REQUEST, format!("scale_denom must be within {MIN_SCALE_DENOM}..={MAX_SCALE_DENOM} limit")));
    }
    let parent_view = match req.parent_view {
        Some(p) => validate_text("parent_view", &p, 1, 64)?,
        None => "Level 1".to_string(),
    };
    validate_bbox_m("callout_view", req.min_m, req.max_m)?;

    // Canonical lock order: writer -> history -> catalog
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    if cat.callout_views.len() >= MAX_CALLOUT_VIEWS {
        return Err((StatusCode::BAD_REQUEST, format!("callout view count exceeds limit ({MAX_CALLOUT_VIEWS})")));
    }

    let id = cat.next_callout_id;
    cat.next_callout_id =
        cat.next_callout_id.checked_add(1).ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "callout view ID overflow".to_string()))?;

    let elements_in_crop = count_elements_in_crop(&w, req.min_m, req.max_m);
    let callout = StudioCalloutView {
        id,
        name: name.clone(),
        view_kind: view_kind.clone(),
        scale_denom: req.scale_denom,
        scale_label: format!("1:{}", req.scale_denom),
        parent_view,
        min_m: req.min_m,
        max_m: req.max_m,
        elements_in_crop,
    };
    cat.callout_views.insert(id, callout.clone());
    hist.push_undo(StudioCommand::CalloutViewsChanged { changes: vec![(id, None, Some(callout.clone()))] });
    let total_callouts = cat.callout_views.len();
    let (undo_depth, redo_depth) = (hist.undo_stack.len(), hist.redo_stack.len());
    drop(cat);
    drop(hist);
    drop(w);

    state.emit_studio_event(
        "callout_view_created",
        actor,
        None,
        Some(format!("created {view_kind} callout '{name}' (1:{})", req.scale_denom)),
    );
    Ok(CreateCalloutViewResponse { callout, total_callouts, undo_depth, redo_depth })
}

pub(crate) async fn delete_callout_view(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(callout_id): Path<u32>,
) -> Result<Json<DeleteCalloutViewResponse>, (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    Ok(Json(delete_callout_view_inner(&state, &actor.user, callout_id)?))
}

pub(crate) fn delete_callout_view_inner(
    state: &StudioState,
    actor: &str,
    callout_id: u32,
) -> Result<DeleteCalloutViewResponse, (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let prev =
        cat.callout_views.remove(&callout_id).ok_or_else(|| (StatusCode::NOT_FOUND, format!("callout view {callout_id} not found")))?;
    hist.push_undo(StudioCommand::CalloutViewsChanged { changes: vec![(callout_id, Some(prev), None)] });
    let total_callouts = cat.callout_views.len();
    let (undo_depth, redo_depth) = (hist.undo_stack.len(), hist.redo_stack.len());
    drop(cat);
    drop(hist);
    drop(w);

    state.emit_studio_event("callout_view_deleted", actor, None, Some(format!("deleted callout view #{callout_id}")));
    Ok(DeleteCalloutViewResponse { deleted_callout_id: callout_id, total_callouts, undo_depth, redo_depth })
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CalloutViewMcpRequest {
    pub action: String,
    #[serde(default)]
    pub callout_id: Option<u32>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub view_kind: Option<String>,
    #[serde(default)]
    pub scale_denom: Option<u32>,
    #[serde(default)]
    pub parent_view: Option<String>,
    #[serde(default)]
    pub min_m: Option<[f64; 3]>,
    #[serde(default)]
    pub max_m: Option<[f64; 3]>,
}

pub(crate) fn manage_callout_views_mcp_inner(
    state: &StudioState,
    actor: &str,
    role: Role,
    req: CalloutViewMcpRequest,
) -> Result<serde_json::Value, (StatusCode, String)> {
    match req.action.trim().to_ascii_lowercase().as_str() {
        "list" => serde_json::to_value(list_callout_views_inner(state)?).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string())),
        "create" => {
            if !crate::phase8::role_satisfies(role, Role::Editor) {
                return Err((StatusCode::FORBIDDEN, "Editor role required to create callout views".to_string()));
            }
            let name = req.name.ok_or_else(|| (StatusCode::BAD_REQUEST, "name is required for action 'create'".to_string()))?;
            let view_kind =
                req.view_kind.ok_or_else(|| (StatusCode::BAD_REQUEST, "view_kind is required for action 'create'".to_string()))?;
            let scale_denom =
                req.scale_denom.ok_or_else(|| (StatusCode::BAD_REQUEST, "scale_denom is required for action 'create'".to_string()))?;
            let min_m = req.min_m.ok_or_else(|| (StatusCode::BAD_REQUEST, "min_m is required for action 'create'".to_string()))?;
            let max_m = req.max_m.ok_or_else(|| (StatusCode::BAD_REQUEST, "max_m is required for action 'create'".to_string()))?;
            let resp = create_callout_view_inner(
                state,
                actor,
                CreateCalloutViewRequest { name, view_kind, scale_denom, parent_view: req.parent_view, min_m, max_m },
            )?;
            serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        }
        "delete" => {
            if !crate::phase8::role_satisfies(role, Role::Editor) {
                return Err((StatusCode::FORBIDDEN, "Editor role required to delete callout views".to_string()));
            }
            let cid = req.callout_id.ok_or_else(|| (StatusCode::BAD_REQUEST, "callout_id is required for action 'delete'".to_string()))?;
            let resp = delete_callout_view_inner(state, actor, cid)?;
            serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        }
        _ => Err((StatusCode::BAD_REQUEST, "unknown action: expected 'create', 'delete', or 'list'".to_string())),
    }
}
