//! Phase 67 — Revit Datum, Annotation & Sheet-Split Authoring Suite:
//! 1. Reference Planes (`RP`)
//!    (`GET/POST /api/studio/datum/reference-planes`, `DELETE /api/studio/datum/reference-planes/{id}`, MCP `#202 revcraft_manage_reference_planes`)
//! 2. Text Notes & Leaders (`TX`)
//!    (`GET/POST /api/studio/annotations/text-notes`, `DELETE /api/studio/annotations/text-notes/{id}`, MCP `#203 revcraft_manage_text_notes`)
//! 3. Matchlines & Dependent View Splits (`ML`)
//!    (`GET/POST /api/studio/views/matchlines`, `DELETE /api/studio/views/matchlines/{id}`, MCP `#204 revcraft_manage_matchlines`)

use std::collections::BTreeSet;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use revcraft_cloud_workshare::Role;
use serde::{Deserialize, Serialize};

use crate::{MAX_COORD_M, StudioCatalog, StudioCommand, StudioState, ft_to_m, is_3d_model_category, require_studio_role};

pub const MAX_REFERENCE_PLANES: usize = 256;
pub const MAX_TEXT_NOTES: usize = 512;
pub const MAX_MATCHLINES: usize = 128;
pub const MAX_SHORT_TEXT_LEN: usize = 128;
pub const MAX_NOTE_TEXT_LEN: usize = 512;
pub const MIN_SEGMENT_LEN_M: f64 = 0.01;
pub const MIN_TEXT_SIZE_MM: f64 = 1.0;
pub const MAX_TEXT_SIZE_MM: f64 = 50.0;

fn validate_point_m(label: &str, p: [f64; 3]) -> Result<(), (StatusCode, String)> {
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

fn validate_multiline_text(field: &str, raw: &str, min_len: usize, max_len: usize) -> Result<String, (StatusCode, String)> {
    let trimmed = raw.trim();
    if trimmed.chars().any(|c| c.is_control() && c != '\n' && c != '\r' && c != '\t') {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must not contain control characters")));
    }
    let len = trimmed.chars().count();
    if len < min_len || len > max_len {
        return Err((StatusCode::BAD_REQUEST, format!("{field} length must be within {min_len}..={max_len} chars limit")));
    }
    Ok(trimmed.to_string())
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

fn compute_plane_normal(start_m: [f64; 3], end_m: [f64; 3]) -> [f64; 3] {
    let dx = end_m[0] - start_m[0];
    let dy = end_m[1] - start_m[1];
    let horiz = dx.hypot(dy);
    if horiz >= MIN_SEGMENT_LEN_M { [-dy / horiz, dx / horiz, 0.0] } else { [1.0, 0.0, 0.0] }
}

fn count_elements_split_by_matchline(w: &revcraft_rvt_writer::RvtWriter, start_m: [f64; 3], end_m: [f64; 3]) -> (usize, usize) {
    let vx = end_m[0] - start_m[0];
    let vy = end_m[1] - start_m[1];
    let mut left = 0usize;
    let mut right = 0usize;
    for e in w.elements.iter().filter(|e| e.placed && is_3d_model_category(e.category)) {
        let min_x = ft_to_m(e.bbox.min[0]);
        let max_x = ft_to_m(e.bbox.max[0]);
        let min_y = ft_to_m(e.bbox.min[1]);
        let max_y = ft_to_m(e.bbox.max[1]);
        if !min_x.is_finite() || !max_x.is_finite() || !min_y.is_finite() || !max_y.is_finite() {
            continue;
        }
        let cx = 0.5 * (min_x + max_x);
        let cy = 0.5 * (min_y + max_y);
        let cross = vx * (cy - start_m[1]) - vy * (cx - start_m[0]);
        if !cross.is_finite() {
            continue;
        }
        if cross >= 0.0 {
            left += 1;
        } else {
            right += 1;
        }
    }
    (left, right)
}

/// Remove element-bound text notes when an element is deleted or replaced.
pub(crate) fn prune_element_text_notes(cat: &mut StudioCatalog, element_id: u32) {
    cat.text_notes.retain(|_, tn| tn.element_id != Some(element_id));
}

// ---------------------------------------------------------------------------
// 1. Reference Planes (RP)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioReferencePlane {
    pub id: u32,
    pub name: String,
    pub start_m: [f64; 3],
    pub end_m: [f64; 3],
    pub normal_m: [f64; 3],
    pub length_m: f64,
    pub strength: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scope_box_id: Option<u32>,
    pub pinned: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateReferencePlaneRequest {
    pub name: String,
    pub start_m: [f64; 3],
    pub end_m: [f64; 3],
    #[serde(default)]
    pub strength: Option<String>,
    #[serde(default)]
    pub scope_box_id: Option<u32>,
    #[serde(default)]
    pub pinned: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ListReferencePlanesResponse {
    pub reference_planes: Vec<StudioReferencePlane>,
    pub total_reference_planes: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateReferencePlaneResponse {
    pub reference_plane: StudioReferencePlane,
    pub total_reference_planes: usize,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeleteReferencePlaneResponse {
    pub deleted_reference_plane_id: u32,
    pub total_reference_planes: usize,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

fn normalize_ref_plane_strength(raw: Option<&str>) -> Result<String, (StatusCode, String)> {
    match raw.map(str::trim).unwrap_or("weak_reference").to_ascii_lowercase().as_str() {
        "strong_reference" => Ok("strong_reference".to_string()),
        "weak_reference" => Ok("weak_reference".to_string()),
        "not_a_reference" => Ok("not_a_reference".to_string()),
        "center_left_right" => Ok("center_left_right".to_string()),
        "center_front_back" => Ok("center_front_back".to_string()),
        _ => Err((
            StatusCode::BAD_REQUEST,
            "strength must be one of 'strong_reference', 'weak_reference', 'not_a_reference', 'center_left_right', or 'center_front_back'"
                .to_string(),
        )),
    }
}

pub(crate) async fn list_reference_planes(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<ListReferencePlanesResponse>, (StatusCode, String)> {
    let _actor = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(list_reference_planes_inner(&state)?))
}

pub(crate) fn list_reference_planes_inner(state: &StudioState) -> Result<ListReferencePlanesResponse, (StatusCode, String)> {
    let _w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let reference_planes: Vec<StudioReferencePlane> = cat.reference_planes.values().cloned().collect();
    let total_reference_planes = reference_planes.len();
    Ok(ListReferencePlanesResponse { reference_planes, total_reference_planes })
}

pub(crate) async fn create_reference_plane(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateReferencePlaneRequest>,
) -> Result<(StatusCode, Json<CreateReferencePlaneResponse>), (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    let resp = create_reference_plane_inner(&state, &actor.user, req)?;
    Ok((StatusCode::CREATED, Json(resp)))
}

pub(crate) fn create_reference_plane_inner(
    state: &StudioState,
    actor: &str,
    req: CreateReferencePlaneRequest,
) -> Result<CreateReferencePlaneResponse, (StatusCode, String)> {
    let name = validate_short_text("name", &req.name, 1, MAX_SHORT_TEXT_LEN)?;
    let strength = normalize_ref_plane_strength(req.strength.as_deref())?;
    validate_point_m("start_m", req.start_m)?;
    validate_point_m("end_m", req.end_m)?;
    let horiz_len_m = segment_len_2d_xy(req.start_m, req.end_m);
    if !horiz_len_m.is_finite() || horiz_len_m < MIN_SEGMENT_LEN_M {
        return Err((StatusCode::BAD_REQUEST, format!("reference plane horizontal length must be at least {MIN_SEGMENT_LEN_M} m")));
    }
    let length_m = segment_len_3d(req.start_m, req.end_m);
    if !length_m.is_finite() || length_m < MIN_SEGMENT_LEN_M {
        return Err((StatusCode::BAD_REQUEST, format!("reference plane length must be at least {MIN_SEGMENT_LEN_M} m")));
    }
    let normal_m = compute_plane_normal(req.start_m, req.end_m);

    // Canonical lock order: writer -> history -> catalog
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    if let Some(sb_id) = req.scope_box_id
        && !cat.scope_boxes.contains_key(&sb_id)
    {
        return Err((StatusCode::NOT_FOUND, format!("scope box {sb_id} not found")));
    }
    if cat.reference_planes.len() >= MAX_REFERENCE_PLANES {
        return Err((StatusCode::BAD_REQUEST, format!("reference plane count exceeds limit ({MAX_REFERENCE_PLANES})")));
    }

    let id = cat.next_reference_plane_id;
    cat.next_reference_plane_id = cat
        .next_reference_plane_id
        .checked_add(1)
        .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "reference plane ID overflow".to_string()))?;

    let reference_plane = StudioReferencePlane {
        id,
        name,
        start_m: req.start_m,
        end_m: req.end_m,
        normal_m,
        length_m,
        strength,
        scope_box_id: req.scope_box_id,
        pinned: req.pinned,
    };
    cat.reference_planes.insert(id, reference_plane.clone());
    hist.push_undo(StudioCommand::ReferencePlanesChanged { changes: vec![(id, None, Some(reference_plane.clone()))] });
    let total_reference_planes = cat.reference_planes.len();
    let (undo_depth, redo_depth) = (hist.undo_stack.len(), hist.redo_stack.len());
    drop(cat);
    drop(hist);
    drop(w);

    state.emit_studio_event(
        "reference_plane_created",
        actor,
        None,
        Some(format!("created reference plane '{}' ({:.2} m)", reference_plane.name, reference_plane.length_m)),
    );
    Ok(CreateReferencePlaneResponse { reference_plane, total_reference_planes, undo_depth, redo_depth })
}

pub(crate) async fn delete_reference_plane(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(reference_plane_id): Path<u32>,
) -> Result<Json<DeleteReferencePlaneResponse>, (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    Ok(Json(delete_reference_plane_inner(&state, &actor.user, reference_plane_id)?))
}

pub(crate) fn delete_reference_plane_inner(
    state: &StudioState,
    actor: &str,
    reference_plane_id: u32,
) -> Result<DeleteReferencePlaneResponse, (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    if let Some(existing) = cat.reference_planes.get(&reference_plane_id)
        && existing.pinned
    {
        return Err((StatusCode::CONFLICT, format!("reference plane {reference_plane_id} is pinned and cannot be deleted")));
    }
    let prev = cat
        .reference_planes
        .remove(&reference_plane_id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("reference plane {reference_plane_id} not found")))?;
    hist.push_undo(StudioCommand::ReferencePlanesChanged { changes: vec![(reference_plane_id, Some(prev), None)] });
    let total_reference_planes = cat.reference_planes.len();
    let (undo_depth, redo_depth) = (hist.undo_stack.len(), hist.redo_stack.len());
    drop(cat);
    drop(hist);
    drop(w);

    state.emit_studio_event("reference_plane_deleted", actor, None, Some(format!("deleted reference plane #{reference_plane_id}")));
    Ok(DeleteReferencePlaneResponse { deleted_reference_plane_id: reference_plane_id, total_reference_planes, undo_depth, redo_depth })
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReferencePlaneMcpRequest {
    pub action: String,
    #[serde(default)]
    pub reference_plane_id: Option<u32>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub start_m: Option<[f64; 3]>,
    #[serde(default)]
    pub end_m: Option<[f64; 3]>,
    #[serde(default)]
    pub strength: Option<String>,
    #[serde(default)]
    pub scope_box_id: Option<u32>,
    #[serde(default)]
    pub pinned: bool,
}

pub(crate) fn manage_reference_planes_mcp_inner(
    state: &StudioState,
    actor: &str,
    role: Role,
    req: ReferencePlaneMcpRequest,
) -> Result<(serde_json::Value, String), (StatusCode, String)> {
    match req.action.trim().to_ascii_lowercase().as_str() {
        "list" => {
            let resp = list_reference_planes_inner(state)?;
            let summary = format!("{} reference plane(s).", resp.total_reference_planes);
            let val = serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            Ok((val, summary))
        }
        "create" => {
            if !crate::phase8::role_satisfies(role, Role::Editor) {
                return Err((StatusCode::FORBIDDEN, "reference plane create requires Editor or Admin role".to_string()));
            }
            let name = req.name.ok_or_else(|| (StatusCode::BAD_REQUEST, "name is required for action 'create'".to_string()))?;
            let start_m = req.start_m.ok_or_else(|| (StatusCode::BAD_REQUEST, "start_m is required for action 'create'".to_string()))?;
            let end_m = req.end_m.ok_or_else(|| (StatusCode::BAD_REQUEST, "end_m is required for action 'create'".to_string()))?;
            let create_req = CreateReferencePlaneRequest {
                name,
                start_m,
                end_m,
                strength: req.strength,
                scope_box_id: req.scope_box_id,
                pinned: req.pinned,
            };
            let resp = create_reference_plane_inner(state, actor, create_req)?;
            let summary = format!(
                "Created reference plane #{} '{}' ({:.2} m).",
                resp.reference_plane.id, resp.reference_plane.name, resp.reference_plane.length_m
            );
            let val = serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            Ok((val, summary))
        }
        "delete" => {
            if !crate::phase8::role_satisfies(role, Role::Editor) {
                return Err((StatusCode::FORBIDDEN, "reference plane delete requires Editor or Admin role".to_string()));
            }
            let rp_id = req
                .reference_plane_id
                .ok_or_else(|| (StatusCode::BAD_REQUEST, "reference_plane_id is required for action 'delete'".to_string()))?;
            let resp = delete_reference_plane_inner(state, actor, rp_id)?;
            let summary = format!("Deleted reference plane #{rp_id}.");
            let val = serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            Ok((val, summary))
        }
        _ => Err((StatusCode::BAD_REQUEST, "unknown action: expected 'create', 'delete', or 'list'".to_string())),
    }
}

// ---------------------------------------------------------------------------
// 2. Text Notes & Leaders (TX)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioTextNote {
    pub id: u32,
    pub text: String,
    pub view_name: String,
    pub anchor_m: [f64; 3],
    #[serde(skip_serializing_if = "Option::is_none")]
    pub leader_end_m: Option<[f64; 3]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub leader_length_m: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub element_id: Option<u32>,
    pub text_size_mm: f64,
    pub alignment: String,
    pub bold: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateTextNoteRequest {
    pub text: String,
    #[serde(default)]
    pub view_name: Option<String>,
    pub anchor_m: [f64; 3],
    #[serde(default)]
    pub leader_end_m: Option<[f64; 3]>,
    #[serde(default)]
    pub element_id: Option<u32>,
    #[serde(default)]
    pub text_size_mm: Option<f64>,
    #[serde(default)]
    pub alignment: Option<String>,
    #[serde(default)]
    pub bold: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ListTextNotesResponse {
    pub text_notes: Vec<StudioTextNote>,
    pub total_text_notes: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateTextNoteResponse {
    pub text_note: StudioTextNote,
    pub total_text_notes: usize,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeleteTextNoteResponse {
    pub deleted_text_note_id: u32,
    pub total_text_notes: usize,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

fn normalize_alignment(raw: Option<&str>) -> Result<String, (StatusCode, String)> {
    match raw.map(str::trim).unwrap_or("left").to_ascii_lowercase().as_str() {
        "left" => Ok("left".to_string()),
        "center" => Ok("center".to_string()),
        "right" => Ok("right".to_string()),
        _ => Err((StatusCode::BAD_REQUEST, "alignment must be 'left', 'center', or 'right'".to_string())),
    }
}

pub(crate) async fn list_text_notes(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<ListTextNotesResponse>, (StatusCode, String)> {
    let _actor = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(list_text_notes_inner(&state)?))
}

pub(crate) fn list_text_notes_inner(state: &StudioState) -> Result<ListTextNotesResponse, (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let live_ids: BTreeSet<u32> = w.elements.iter().filter(|e| e.placed && is_3d_model_category(e.category)).map(|e| e.id).collect();
    let text_notes: Vec<StudioTextNote> =
        cat.text_notes.values().filter(|tn| tn.element_id.is_none_or(|eid| live_ids.contains(&eid))).cloned().collect();
    let total_text_notes = text_notes.len();
    Ok(ListTextNotesResponse { text_notes, total_text_notes })
}

pub(crate) async fn create_text_note(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateTextNoteRequest>,
) -> Result<(StatusCode, Json<CreateTextNoteResponse>), (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    let resp = create_text_note_inner(&state, &actor.user, req)?;
    Ok((StatusCode::CREATED, Json(resp)))
}

pub(crate) fn create_text_note_inner(
    state: &StudioState,
    actor: &str,
    req: CreateTextNoteRequest,
) -> Result<CreateTextNoteResponse, (StatusCode, String)> {
    let text = validate_multiline_text("text", &req.text, 1, MAX_NOTE_TEXT_LEN)?;
    let view_name = match req.view_name.as_deref() {
        Some(v) => validate_short_text("view_name", v, 1, MAX_SHORT_TEXT_LEN)?,
        None => "Level 1".to_string(),
    };
    validate_point_m("anchor_m", req.anchor_m)?;
    let leader_length_m = if let Some(le) = req.leader_end_m {
        validate_point_m("leader_end_m", le)?;
        let len = segment_len_3d(req.anchor_m, le);
        if !len.is_finite() || len < MIN_SEGMENT_LEN_M {
            return Err((StatusCode::BAD_REQUEST, format!("text note leader length must be at least {MIN_SEGMENT_LEN_M} m")));
        }
        Some(len)
    } else {
        None
    };
    let text_size_mm = req.text_size_mm.unwrap_or(2.5);
    if !text_size_mm.is_finite() || !(MIN_TEXT_SIZE_MM..=MAX_TEXT_SIZE_MM).contains(&text_size_mm) {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("text_size_mm must be finite within {MIN_TEXT_SIZE_MM}..={MAX_TEXT_SIZE_MM} mm limit"),
        ));
    }
    let alignment = normalize_alignment(req.alignment.as_deref())?;

    // Canonical lock order: writer -> history -> catalog
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    if let Some(eid) = req.element_id
        && !w.elements.iter().any(|e| e.id == eid && e.placed && is_3d_model_category(e.category))
    {
        return Err((StatusCode::NOT_FOUND, format!("element {eid} not found")));
    }
    if cat.text_notes.len() >= MAX_TEXT_NOTES {
        return Err((StatusCode::BAD_REQUEST, format!("text note count exceeds limit ({MAX_TEXT_NOTES})")));
    }

    let id = cat.next_text_note_id;
    cat.next_text_note_id =
        cat.next_text_note_id.checked_add(1).ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "text note ID overflow".to_string()))?;

    let text_note = StudioTextNote {
        id,
        text,
        view_name,
        anchor_m: req.anchor_m,
        leader_end_m: req.leader_end_m,
        leader_length_m,
        element_id: req.element_id,
        text_size_mm,
        alignment,
        bold: req.bold,
    };
    cat.text_notes.insert(id, text_note.clone());
    hist.push_undo(StudioCommand::TextNotesChanged { changes: vec![(id, None, Some(text_note.clone()))] });
    let live_ids: BTreeSet<u32> = w.elements.iter().filter(|e| e.placed && is_3d_model_category(e.category)).map(|e| e.id).collect();
    let total_text_notes = cat.text_notes.values().filter(|tn| tn.element_id.is_none_or(|eid| live_ids.contains(&eid))).count();
    let (undo_depth, redo_depth) = (hist.undo_stack.len(), hist.redo_stack.len());
    drop(cat);
    drop(hist);
    drop(w);

    state.emit_studio_event(
        "text_note_created",
        actor,
        text_note.element_id,
        Some(format!("created text note #{id} on {}", text_note.view_name)),
    );
    Ok(CreateTextNoteResponse { text_note, total_text_notes, undo_depth, redo_depth })
}

pub(crate) async fn delete_text_note(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(text_note_id): Path<u32>,
) -> Result<Json<DeleteTextNoteResponse>, (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    Ok(Json(delete_text_note_inner(&state, &actor.user, text_note_id)?))
}

pub(crate) fn delete_text_note_inner(
    state: &StudioState,
    actor: &str,
    text_note_id: u32,
) -> Result<DeleteTextNoteResponse, (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let prev =
        cat.text_notes.remove(&text_note_id).ok_or_else(|| (StatusCode::NOT_FOUND, format!("text note {text_note_id} not found")))?;
    let elem_id = prev.element_id;
    hist.push_undo(StudioCommand::TextNotesChanged { changes: vec![(text_note_id, Some(prev), None)] });
    let live_ids: BTreeSet<u32> = w.elements.iter().filter(|e| e.placed && is_3d_model_category(e.category)).map(|e| e.id).collect();
    let total_text_notes = cat.text_notes.values().filter(|tn| tn.element_id.is_none_or(|eid| live_ids.contains(&eid))).count();
    let (undo_depth, redo_depth) = (hist.undo_stack.len(), hist.redo_stack.len());
    drop(cat);
    drop(hist);
    drop(w);

    state.emit_studio_event("text_note_deleted", actor, elem_id, Some(format!("deleted text note #{text_note_id}")));
    Ok(DeleteTextNoteResponse { deleted_text_note_id: text_note_id, total_text_notes, undo_depth, redo_depth })
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TextNoteMcpRequest {
    pub action: String,
    #[serde(default)]
    pub text_note_id: Option<u32>,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub view_name: Option<String>,
    #[serde(default)]
    pub anchor_m: Option<[f64; 3]>,
    #[serde(default)]
    pub leader_end_m: Option<[f64; 3]>,
    #[serde(default)]
    pub element_id: Option<u32>,
    #[serde(default)]
    pub text_size_mm: Option<f64>,
    #[serde(default)]
    pub alignment: Option<String>,
    #[serde(default)]
    pub bold: bool,
}

pub(crate) fn manage_text_notes_mcp_inner(
    state: &StudioState,
    actor: &str,
    role: Role,
    req: TextNoteMcpRequest,
) -> Result<(serde_json::Value, String), (StatusCode, String)> {
    match req.action.trim().to_ascii_lowercase().as_str() {
        "list" => {
            let resp = list_text_notes_inner(state)?;
            let summary = format!("{} text note(s).", resp.total_text_notes);
            let val = serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            Ok((val, summary))
        }
        "create" => {
            if !crate::phase8::role_satisfies(role, Role::Editor) {
                return Err((StatusCode::FORBIDDEN, "text note create requires Editor or Admin role".to_string()));
            }
            let text = req.text.ok_or_else(|| (StatusCode::BAD_REQUEST, "text is required for action 'create'".to_string()))?;
            let anchor_m = req.anchor_m.ok_or_else(|| (StatusCode::BAD_REQUEST, "anchor_m is required for action 'create'".to_string()))?;
            let create_req = CreateTextNoteRequest {
                text,
                view_name: req.view_name,
                anchor_m,
                leader_end_m: req.leader_end_m,
                element_id: req.element_id,
                text_size_mm: req.text_size_mm,
                alignment: req.alignment,
                bold: req.bold,
            };
            let resp = create_text_note_inner(state, actor, create_req)?;
            let summary = format!("Created text note #{} on {}.", resp.text_note.id, resp.text_note.view_name);
            let val = serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            Ok((val, summary))
        }
        "delete" => {
            if !crate::phase8::role_satisfies(role, Role::Editor) {
                return Err((StatusCode::FORBIDDEN, "text note delete requires Editor or Admin role".to_string()));
            }
            let tn_id =
                req.text_note_id.ok_or_else(|| (StatusCode::BAD_REQUEST, "text_note_id is required for action 'delete'".to_string()))?;
            let resp = delete_text_note_inner(state, actor, tn_id)?;
            let summary = format!("Deleted text note #{tn_id}.");
            let val = serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            Ok((val, summary))
        }
        _ => Err((StatusCode::BAD_REQUEST, "unknown action: expected 'create', 'delete', or 'list'".to_string())),
    }
}

// ---------------------------------------------------------------------------
// 3. Matchlines & Dependent View Splits (ML)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioMatchline {
    pub id: u32,
    pub name: String,
    pub parent_view: String,
    pub left_sheet: String,
    pub right_sheet: String,
    pub start_m: [f64; 3],
    pub end_m: [f64; 3],
    pub length_m: f64,
    pub left_elements_count: usize,
    pub right_elements_count: usize,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateMatchlineRequest {
    pub name: String,
    #[serde(default)]
    pub parent_view: Option<String>,
    #[serde(default)]
    pub left_sheet: Option<String>,
    #[serde(default)]
    pub right_sheet: Option<String>,
    pub start_m: [f64; 3],
    pub end_m: [f64; 3],
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ListMatchlinesResponse {
    pub matchlines: Vec<StudioMatchline>,
    pub total_matchlines: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateMatchlineResponse {
    pub matchline: StudioMatchline,
    pub total_matchlines: usize,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeleteMatchlineResponse {
    pub deleted_matchline_id: u32,
    pub total_matchlines: usize,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

pub(crate) async fn list_matchlines(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<ListMatchlinesResponse>, (StatusCode, String)> {
    let _actor = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(list_matchlines_inner(&state)?))
}

pub(crate) fn list_matchlines_inner(state: &StudioState) -> Result<ListMatchlinesResponse, (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let matchlines: Vec<StudioMatchline> = cat
        .matchlines
        .values()
        .cloned()
        .map(|mut ml| {
            let (l, r) = count_elements_split_by_matchline(&w, ml.start_m, ml.end_m);
            ml.left_elements_count = l;
            ml.right_elements_count = r;
            ml
        })
        .collect();
    let total_matchlines = matchlines.len();
    Ok(ListMatchlinesResponse { matchlines, total_matchlines })
}

pub(crate) async fn create_matchline(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateMatchlineRequest>,
) -> Result<(StatusCode, Json<CreateMatchlineResponse>), (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    let resp = create_matchline_inner(&state, &actor.user, req)?;
    Ok((StatusCode::CREATED, Json(resp)))
}

pub(crate) fn create_matchline_inner(
    state: &StudioState,
    actor: &str,
    req: CreateMatchlineRequest,
) -> Result<CreateMatchlineResponse, (StatusCode, String)> {
    let name = validate_short_text("name", &req.name, 1, MAX_SHORT_TEXT_LEN)?;
    let parent_view = match req.parent_view.as_deref() {
        Some(v) => validate_short_text("parent_view", v, 1, MAX_SHORT_TEXT_LEN)?,
        None => "Level 1".to_string(),
    };
    let left_sheet = match req.left_sheet.as_deref() {
        Some(v) => validate_short_text("left_sheet", v, 1, MAX_SHORT_TEXT_LEN)?,
        None => "A101-A".to_string(),
    };
    let right_sheet = match req.right_sheet.as_deref() {
        Some(v) => validate_short_text("right_sheet", v, 1, MAX_SHORT_TEXT_LEN)?,
        None => "A101-B".to_string(),
    };
    if left_sheet.eq_ignore_ascii_case(&right_sheet) {
        return Err((StatusCode::BAD_REQUEST, "left_sheet and right_sheet must be distinct".to_string()));
    }
    validate_point_m("start_m", req.start_m)?;
    validate_point_m("end_m", req.end_m)?;
    let horiz_len_m = segment_len_2d_xy(req.start_m, req.end_m);
    if !horiz_len_m.is_finite() || horiz_len_m < MIN_SEGMENT_LEN_M {
        return Err((StatusCode::BAD_REQUEST, format!("matchline horizontal length must be at least {MIN_SEGMENT_LEN_M} m")));
    }
    let length_m = segment_len_3d(req.start_m, req.end_m);
    if !length_m.is_finite() || length_m < MIN_SEGMENT_LEN_M {
        return Err((StatusCode::BAD_REQUEST, format!("matchline length must be at least {MIN_SEGMENT_LEN_M} m")));
    }

    // Canonical lock order: writer -> history -> catalog
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    if cat.matchlines.len() >= MAX_MATCHLINES {
        return Err((StatusCode::BAD_REQUEST, format!("matchline count exceeds limit ({MAX_MATCHLINES})")));
    }

    let id = cat.next_matchline_id;
    cat.next_matchline_id =
        cat.next_matchline_id.checked_add(1).ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "matchline ID overflow".to_string()))?;
    let (left_elements_count, right_elements_count) = count_elements_split_by_matchline(&w, req.start_m, req.end_m);

    let matchline = StudioMatchline {
        id,
        name,
        parent_view,
        left_sheet,
        right_sheet,
        start_m: req.start_m,
        end_m: req.end_m,
        length_m,
        left_elements_count,
        right_elements_count,
    };
    cat.matchlines.insert(id, matchline.clone());
    hist.push_undo(StudioCommand::MatchlinesChanged { changes: vec![(id, None, Some(matchline.clone()))] });
    let total_matchlines = cat.matchlines.len();
    let (undo_depth, redo_depth) = (hist.undo_stack.len(), hist.redo_stack.len());
    drop(cat);
    drop(hist);
    drop(w);

    state.emit_studio_event(
        "matchline_created",
        actor,
        None,
        Some(format!("created matchline '{}' ({} / {})", matchline.name, matchline.left_sheet, matchline.right_sheet)),
    );
    Ok(CreateMatchlineResponse { matchline, total_matchlines, undo_depth, redo_depth })
}

pub(crate) async fn delete_matchline(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(matchline_id): Path<u32>,
) -> Result<Json<DeleteMatchlineResponse>, (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    Ok(Json(delete_matchline_inner(&state, &actor.user, matchline_id)?))
}

pub(crate) fn delete_matchline_inner(
    state: &StudioState,
    actor: &str,
    matchline_id: u32,
) -> Result<DeleteMatchlineResponse, (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let prev =
        cat.matchlines.remove(&matchline_id).ok_or_else(|| (StatusCode::NOT_FOUND, format!("matchline {matchline_id} not found")))?;
    hist.push_undo(StudioCommand::MatchlinesChanged { changes: vec![(matchline_id, Some(prev), None)] });
    let total_matchlines = cat.matchlines.len();
    let (undo_depth, redo_depth) = (hist.undo_stack.len(), hist.redo_stack.len());
    drop(cat);
    drop(hist);
    drop(w);

    state.emit_studio_event("matchline_deleted", actor, None, Some(format!("deleted matchline #{matchline_id}")));
    Ok(DeleteMatchlineResponse { deleted_matchline_id: matchline_id, total_matchlines, undo_depth, redo_depth })
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MatchlineMcpRequest {
    pub action: String,
    #[serde(default)]
    pub matchline_id: Option<u32>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub parent_view: Option<String>,
    #[serde(default)]
    pub left_sheet: Option<String>,
    #[serde(default)]
    pub right_sheet: Option<String>,
    #[serde(default)]
    pub start_m: Option<[f64; 3]>,
    #[serde(default)]
    pub end_m: Option<[f64; 3]>,
}

pub(crate) fn manage_matchlines_mcp_inner(
    state: &StudioState,
    actor: &str,
    role: Role,
    req: MatchlineMcpRequest,
) -> Result<(serde_json::Value, String), (StatusCode, String)> {
    match req.action.trim().to_ascii_lowercase().as_str() {
        "list" => {
            let resp = list_matchlines_inner(state)?;
            let summary = format!("{} matchline(s).", resp.total_matchlines);
            let val = serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            Ok((val, summary))
        }
        "create" => {
            if !crate::phase8::role_satisfies(role, Role::Editor) {
                return Err((StatusCode::FORBIDDEN, "matchline create requires Editor or Admin role".to_string()));
            }
            let name = req.name.ok_or_else(|| (StatusCode::BAD_REQUEST, "name is required for action 'create'".to_string()))?;
            let start_m = req.start_m.ok_or_else(|| (StatusCode::BAD_REQUEST, "start_m is required for action 'create'".to_string()))?;
            let end_m = req.end_m.ok_or_else(|| (StatusCode::BAD_REQUEST, "end_m is required for action 'create'".to_string()))?;
            let create_req = CreateMatchlineRequest {
                name,
                parent_view: req.parent_view,
                left_sheet: req.left_sheet,
                right_sheet: req.right_sheet,
                start_m,
                end_m,
            };
            let resp = create_matchline_inner(state, actor, create_req)?;
            let summary = format!(
                "Created matchline #{} '{}' ({} left / {} right).",
                resp.matchline.id, resp.matchline.name, resp.matchline.left_elements_count, resp.matchline.right_elements_count
            );
            let val = serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            Ok((val, summary))
        }
        "delete" => {
            if !crate::phase8::role_satisfies(role, Role::Editor) {
                return Err((StatusCode::FORBIDDEN, "matchline delete requires Editor or Admin role".to_string()));
            }
            let ml_id =
                req.matchline_id.ok_or_else(|| (StatusCode::BAD_REQUEST, "matchline_id is required for action 'delete'".to_string()))?;
            let resp = delete_matchline_inner(state, actor, ml_id)?;
            let summary = format!("Deleted matchline #{ml_id}.");
            let val = serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            Ok((val, summary))
        }
        _ => Err((StatusCode::BAD_REQUEST, "unknown action: expected 'create', 'delete', or 'list'".to_string())),
    }
}
