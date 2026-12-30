//! Phase 120: Interactive 2D Construction Document Sheets, Viewport Placement/Resize/Crop,
//! Parametric Dimension Chains (with Revit EQ Toggle & Atomic Model Solve), and Sheet
//! Annotations (Detail Callout, Section Marker, Keynote Tag, Revision Cloud).

use axum::{
    Json,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
};
use revcraft_cloud_workshare::Role;
use revcraft_rvt_writer::{
    CategoryId, ElementPhaseSpec, ElementSpec, FeetBox, SymbolNameSpec, ViewDiscipline, ViewSpec, ViewportPlacementSpec,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;

use crate::{
    DEFAULT_PHASE_ID, MAX_COORD_M, MAX_STUDIO_ELEMENTS, StudioCommand, StudioElementMetadata, StudioState,
    ensure_workset_not_locked_by_other, ft_to_m, m_to_ft,
    phase5::{StudioDimensionChainRecord, StudioSheetAnnotationRecord, StudioViewportRecord, default_type_id_for_category},
    phase18::{
        MAX_LABEL_LEN, MAX_VIEW_SCALE, MAX_VIEWPORTS_PER_SHEET, MIN_VIEWPORT_SIZE_MM, SheetScheduleRowDto, SheetViewKind, SheetViewportDto,
        build_sheet_schedule_row, drawable_area_mm, project_element_2d, rects_overlap_mm, round2,
    },
    require_studio_role, validate_coord, workset_for_category,
};

pub(crate) const MAX_DIMS_PER_SHEET: usize = 32;
pub(crate) const MAX_ANNOTATIONS_PER_SHEET: usize = 64;
pub(crate) const MAX_DIM_ELEMENTS: usize = 16;
const MIN_CROP_SPAN_M: f64 = 0.20;
const EQ_TOLERANCE_M: f64 = 1e-3;
const EPS_MM: f64 = 1e-4;

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SheetViewportLayoutRequest {
    pub action: String,
    #[serde(default)]
    pub viewport_id: Option<u32>,
    #[serde(default)]
    pub box_mm: Option<[f64; 4]>,
    #[serde(default)]
    pub snap_grid_mm: Option<f64>,
    #[serde(default)]
    pub scale: Option<u32>,
    #[serde(default)]
    pub title_on_sheet: Option<String>,
    #[serde(default)]
    pub detail_number: Option<String>,
    #[serde(default)]
    pub crop_active: Option<bool>,
    #[serde(default)]
    pub crop_min_m: Option<[f64; 2]>,
    #[serde(default)]
    pub crop_max_m: Option<[f64; 2]>,
    #[serde(default)]
    pub view_name: Option<String>,
    #[serde(default)]
    pub kind: Option<SheetViewKind>,
    #[serde(default)]
    pub level_id: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SheetViewportLayoutResponse {
    pub action: String,
    pub did_change: bool,
    pub viewport: SheetViewportDto,
    pub sheet: SheetScheduleRowDto,
    pub visible_element_count: Option<usize>,
    pub clipped_element_count: Option<usize>,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SheetDimensionChainRequest {
    pub viewport_id: u32,
    pub element_ids: Vec<u32>,
    #[serde(default = "default_dim_axis")]
    pub axis: String,
    #[serde(default = "default_anchor_mode")]
    pub anchor_mode: String,
    #[serde(default = "default_offset_mm")]
    pub offset_mm: f64,
    #[serde(default = "default_dim_unit")]
    pub unit: String,
    #[serde(default)]
    pub eq_mode: bool,
    #[serde(default)]
    pub apply_eq_to_model: bool,
    #[serde(default)]
    pub label_prefix: Option<String>,
}

fn default_dim_axis() -> String {
    "horizontal".to_string()
}

fn default_anchor_mode() -> String {
    "center".to_string()
}

fn default_offset_mm() -> f64 {
    12.0
}

fn default_dim_unit() -> String {
    "mm".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DimensionChainDto {
    pub id: u32,
    pub viewport_id: u32,
    pub element_ids: Vec<u32>,
    pub axis: String,
    pub anchor_mode: String,
    pub offset_mm: f64,
    pub unit: String,
    pub eq_mode: bool,
    pub is_equal: bool,
    pub segments_m: Vec<f64>,
    pub segment_labels: Vec<String>,
    pub total_span_m: f64,
    pub label_prefix: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SheetDimensionChainResponse {
    pub dimension_chain: DimensionChainDto,
    pub eq_moved_element_ids: Vec<u32>,
    pub sheet: SheetScheduleRowDto,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SheetAnnotationRequest {
    #[serde(default)]
    pub viewport_id: Option<u32>,
    pub kind: String,
    pub label: String,
    #[serde(default)]
    pub reference_detail: Option<String>,
    #[serde(default)]
    pub reference_sheet: Option<String>,
    #[serde(default)]
    pub revision_seq: Option<String>,
    #[serde(default)]
    pub target_element_id: Option<u32>,
    pub anchor_mm: [f64; 2],
    #[serde(default)]
    pub end_mm: Option<[f64; 2]>,
    #[serde(default)]
    pub box_mm: Option<[f64; 4]>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SheetAnnotationDto {
    pub id: u32,
    pub viewport_id: Option<u32>,
    pub kind: String,
    pub label: String,
    pub reference_detail: Option<String>,
    pub reference_sheet: Option<String>,
    pub revision_seq: Option<String>,
    pub target_element_id: Option<u32>,
    pub anchor_mm: [f64; 2],
    pub end_mm: Option<[f64; 2]>,
    pub box_mm: Option<[f64; 4]>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SheetAnnotationResponse {
    pub annotation: SheetAnnotationDto,
    pub sheet: SheetScheduleRowDto,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

fn snap_mm(val: f64, step: f64) -> f64 {
    if step > 0.0 && step.is_finite() { round2((val / step).round() * step) } else { round2(val) }
}

fn snap_origin_mm(val: f64, origin: f64, step: f64) -> f64 {
    if step > 0.0 && step.is_finite() { round2(origin + ((val - origin) / step).round() * step) } else { round2(val) }
}

pub(crate) fn round3(v: f64) -> f64 {
    let r = (v * 1000.0).round() / 1000.0;
    if r == 0.0 { 0.0 } else { r }
}

pub(crate) fn viewport_crop_to_view_crop_3d(vp: &StudioViewportRecord) -> Option<([f64; 3], [f64; 3])> {
    if !vp.crop_active {
        return None;
    }
    let [cu0, cv0, cu1, cv1] = vp.crop_box_m?;
    match vp.kind.as_str() {
        "section" => Some(([cu0, -MAX_COORD_M, cv0], [cu1, MAX_COORD_M, cv1])),
        "elevation" => Some(([-MAX_COORD_M, cu0, cv0], [MAX_COORD_M, cu1, cv1])),
        _ => Some(([cu0, cv0, -MAX_COORD_M], [cu1, cv1, MAX_COORD_M])),
    }
}

fn validate_box_inside_drawable(b: [f64; 4], sheet_w: f64, sheet_h: f64) -> Result<[f64; 4], (StatusCode, String)> {
    if b.iter().any(|v| !v.is_finite()) {
        return Err((StatusCode::BAD_REQUEST, "box_mm values must be finite".to_string()));
    }
    if b[2] < MIN_VIEWPORT_SIZE_MM || b[3] < MIN_VIEWPORT_SIZE_MM {
        return Err((StatusCode::BAD_REQUEST, format!("viewport size must be at least {MIN_VIEWPORT_SIZE_MM} mm")));
    }
    let (x0, y0, x1, y1) = drawable_area_mm(sheet_w, sheet_h);
    if b[0] < x0 - EPS_MM || b[1] < y0 - EPS_MM || b[0] + b[2] > x1 + EPS_MM || b[1] + b[3] > y1 + EPS_MM {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("viewport box_mm must fit inside drawable sheet area [{x0:.1}..{x1:.1}] x [{y0:.1}..{y1:.1}] mm"),
        ));
    }
    Ok([round2(b[0]), round2(b[1]), round2(b[2]), round2(b[3])])
}

fn clean_bounded_text(s: &str, field: &str, max_len: usize) -> Result<String, (StatusCode, String)> {
    let trimmed = s.trim();
    let char_len = trimmed.chars().count();
    if char_len == 0 || char_len > max_len {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must be 1..={max_len} characters")));
    }
    if trimmed.chars().any(|c| c.is_control()) {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must not contain control characters")));
    }
    Ok(trimmed.to_string())
}

fn discipline_str_to_view(disc: &str) -> ViewDiscipline {
    match disc {
        "structural" => ViewDiscipline::Structural,
        "mechanical" => ViewDiscipline::Mechanical,
        "electrical" => ViewDiscipline::Electrical,
        "plumbing" => ViewDiscipline::Plumbing,
        "coordination" => ViewDiscipline::Coordination,
        _ => ViewDiscipline::Architectural,
    }
}

fn count_crop_visibility(elements: &[ElementSpec], vp_kind: &str, crop_box: Option<[f64; 4]>) -> (usize, usize) {
    let mut visible = 0usize;
    let mut clipped = 0usize;
    for el in elements {
        if matches!(el.category, CategoryId::Sheet | CategoryId::View | CategoryId::Viewport | CategoryId::Level | CategoryId::Grid) {
            continue;
        }
        let (u0, v0, u1, v1) = project_element_2d(el, vp_kind);
        if !u0.is_finite() || !v0.is_finite() || !u1.is_finite() || !v1.is_finite() {
            continue;
        }
        if let Some([cu0, cv0, cu1, cv1]) = crop_box {
            if u1 >= cu0 && u0 <= cu1 && v1 >= cv0 && v0 <= cv1 {
                visible += 1;
            } else {
                clipped += 1;
            }
        } else {
            visible += 1;
        }
    }
    (visible, clipped)
}

pub(crate) fn format_dim_label(seg_m: f64, unit: &str, eq_mode: bool, is_equal: bool, prefix: &str) -> String {
    if eq_mode && is_equal {
        return "EQ".to_string();
    }
    let core = match unit {
        "m" => format!("{:.2} m", seg_m),
        "ft_in" => {
            let total_in = (seg_m / 0.0254).round();
            let feet = (total_in / 12.0).floor() as i64;
            let inches = (total_in - (feet as f64) * 12.0).round() as i64;
            format!("{feet}'-{inches}\"")
        }
        _ => format!("{} mm", (seg_m * 1000.0).round() as i64),
    };
    if prefix.is_empty() { core } else { format!("{prefix} {core}") }
}

/// `POST /api/studio/sheets/{id}/viewports/layout` (`Editor+`)
pub(crate) async fn api_sheet_viewport_layout(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(sheet_id): Path<u32>,
    Json(req): Json<SheetViewportLayoutRequest>,
) -> Result<(StatusCode, Json<SheetViewportLayoutResponse>), (StatusCode, String)> {
    let principal = require_studio_role(&state, &headers, Role::Editor)?;
    let (status, resp) = sheet_viewport_layout_inner(&state, &principal.user, sheet_id, req)?;
    Ok((status, Json(resp)))
}

pub(crate) fn sheet_viewport_layout_inner(
    state: &StudioState,
    actor: &str,
    sheet_id: u32,
    req: SheetViewportLayoutRequest,
) -> Result<(StatusCode, SheetViewportLayoutResponse), (StatusCode, String)> {
    let action = req.action.trim().to_ascii_lowercase();
    if !matches!(action.as_str(), "move_resize" | "set_crop" | "place_viewport") {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("unsupported action '{}'; expected move_resize, set_crop, or place_viewport", req.action),
        ));
    }

    if let Some(step) = req.snap_grid_mm
        && (!step.is_finite() || !(0.0..=50.0).contains(&step))
    {
        return Err((StatusCode::BAD_REQUEST, "snap_grid_mm must be finite in 0..=50".to_string()));
    }
    if let Some(sc) = req.scale
        && (sc == 0 || sc > MAX_VIEW_SCALE)
    {
        return Err((StatusCode::BAD_REQUEST, format!("scale must be in 1..={MAX_VIEW_SCALE}")));
    }

    // Acquire canonical lock order: writer -> history -> catalog
    let mut w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let active_ids: BTreeSet<u32> = w.elements.iter().map(|e| e.id).collect();
    let sheet_rec = cat.sheets.get(&sheet_id).ok_or_else(|| (StatusCode::NOT_FOUND, format!("sheet {sheet_id} not found")))?.clone();
    if !active_ids.contains(&sheet_rec.sheet_element_id) {
        return Err((StatusCode::NOT_FOUND, format!("sheet {sheet_id} is no longer active")));
    }

    // Enforce workset lease strictly INSIDE write locks (zero TOCTOU)
    ensure_workset_not_locked_by_other(state, actor, &sheet_rec.workset)?;

    match action.as_str() {
        "move_resize" => {
            let vp_id = req.viewport_id.ok_or_else(|| (StatusCode::BAD_REQUEST, "viewport_id is required for move_resize".to_string()))?;
            let vp_idx = sheet_rec
                .viewports
                .iter()
                .position(|v| v.viewport_id == vp_id && active_ids.contains(&v.viewport_id))
                .ok_or_else(|| (StatusCode::NOT_FOUND, format!("active viewport {vp_id} not found on sheet {sheet_id}")))?;

            let before_vp = sheet_rec.viewports[vp_idx].clone();
            let mut after_vp = before_vp.clone();

            if let Some(raw_box) = req.box_mm {
                let step = req.snap_grid_mm.unwrap_or(0.0);
                let snapped = [
                    snap_origin_mm(raw_box[0], crate::phase18::SHEET_MARGIN_MM, step),
                    snap_origin_mm(raw_box[1], crate::phase18::SHEET_MARGIN_MM, step),
                    snap_mm(raw_box[2], step),
                    snap_mm(raw_box[3], step),
                ];
                let valid_box = validate_box_inside_drawable(snapped, sheet_rec.width_mm, sheet_rec.height_mm)?;
                for (i, other) in sheet_rec.viewports.iter().enumerate() {
                    if i != vp_idx && active_ids.contains(&other.viewport_id) && rects_overlap_mm(valid_box, other.box_mm) {
                        return Err((StatusCode::CONFLICT, format!("viewport {vp_id} box overlaps active viewport {}", other.viewport_id)));
                    }
                }
                after_vp.box_mm = valid_box;
            }
            if let Some(sc) = req.scale {
                after_vp.scale = sc;
            }
            if let Some(ref title) = req.title_on_sheet {
                after_vp.title_on_sheet = clean_bounded_text(title, "title_on_sheet", MAX_LABEL_LEN)?;
            }
            if let Some(ref dnum) = req.detail_number {
                after_vp.detail_number = clean_bounded_text(dnum, "detail_number", 16)?;
            }

            let did_change = (0..4).any(|i| (before_vp.box_mm[i] - after_vp.box_mm[i]).abs() > EPS_MM)
                || before_vp.scale != after_vp.scale
                || before_vp.title_on_sheet != after_vp.title_on_sheet
                || before_vp.detail_number != after_vp.detail_number;

            if did_change {
                // Sync SheetSpec viewport placement & ViewSpec scale in RvtWriter
                if let Some(s_spec) = w.sheets.iter_mut().find(|s| s.id == sheet_rec.sheet_element_id)
                    && let Some(p_spec) = s_spec.viewports.iter_mut().find(|p| p.id == vp_id)
                {
                    p_spec.center_mm = [after_vp.box_mm[0] + 0.5 * after_vp.box_mm[2], after_vp.box_mm[1] + 0.5 * after_vp.box_mm[3]];
                    p_spec.title_on_sheet = after_vp.title_on_sheet.clone();
                    p_spec.detail_number = after_vp.detail_number.clone();
                }
                if let Some(v_spec) = w.views.iter_mut().find(|v| v.id == after_vp.view_id) {
                    v_spec.scale = after_vp.scale;
                }
                if let Some(rec_mut) = cat.sheets.get_mut(&sheet_id) {
                    rec_mut.viewports[vp_idx] = after_vp.clone();
                }
                hist.push_undo(StudioCommand::SheetViewportUpdated {
                    sheet_id,
                    sheet_element_id: sheet_rec.sheet_element_id,
                    workset: sheet_rec.workset.clone(),
                    before: before_vp,
                    after: after_vp.clone(),
                });
            }

            let updated_rec = cat.sheets.get(&sheet_id).cloned().unwrap_or(sheet_rec);
            let row = build_sheet_schedule_row(&updated_rec, &active_ids);
            let vp_dto = row.viewports[vp_idx].clone();
            let (undo_depth, redo_depth) = (hist.undo_stack.len(), hist.redo_stack.len());
            drop(cat);
            drop(hist);
            drop(w);
            if did_change {
                state.emit_studio_event("sheet_updated", actor, Some(vp_id), Some(format!("sheet:{sheet_id}:viewport_layout")));
            }
            Ok((
                StatusCode::OK,
                SheetViewportLayoutResponse {
                    action,
                    did_change,
                    viewport: vp_dto,
                    sheet: row,
                    visible_element_count: None,
                    clipped_element_count: None,
                    undo_depth,
                    redo_depth,
                },
            ))
        }
        "set_crop" => {
            let vp_id = req.viewport_id.ok_or_else(|| (StatusCode::BAD_REQUEST, "viewport_id is required for set_crop".to_string()))?;
            let vp_idx = sheet_rec
                .viewports
                .iter()
                .position(|v| v.viewport_id == vp_id && active_ids.contains(&v.viewport_id))
                .ok_or_else(|| (StatusCode::NOT_FOUND, format!("active viewport {vp_id} not found on sheet {sheet_id}")))?;

            let before_vp = sheet_rec.viewports[vp_idx].clone();
            let mut after_vp = before_vp.clone();
            let crop_active = req.crop_active.unwrap_or(true);
            after_vp.crop_active = crop_active;

            if crop_active {
                let cmin = req
                    .crop_min_m
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "crop_min_m is required when crop_active is true".to_string()))?;
                let cmax = req
                    .crop_max_m
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "crop_max_m is required when crop_active is true".to_string()))?;
                for &c in cmin.iter().chain(cmax.iter()) {
                    validate_coord("crop coordinate", c)?;
                }
                if (cmax[0] - cmin[0]) < MIN_CROP_SPAN_M || (cmax[1] - cmin[1]) < MIN_CROP_SPAN_M {
                    return Err((
                        StatusCode::BAD_REQUEST,
                        format!("crop region span must be at least {MIN_CROP_SPAN_M:.2} m in both U and V"),
                    ));
                }
                after_vp.crop_box_m = Some([round2(cmin[0]), round2(cmin[1]), round2(cmax[0]), round2(cmax[1])]);
            } else {
                match (req.crop_min_m, req.crop_max_m) {
                    (None, None) => {
                        after_vp.crop_box_m = None;
                    }
                    (Some(cmin), Some(cmax)) => {
                        for &c in cmin.iter().chain(cmax.iter()) {
                            validate_coord("crop coordinate", c)?;
                        }
                        if (cmax[0] - cmin[0]) < MIN_CROP_SPAN_M || (cmax[1] - cmin[1]) < MIN_CROP_SPAN_M {
                            return Err((
                                StatusCode::BAD_REQUEST,
                                format!("crop region span must be at least {MIN_CROP_SPAN_M:.2} m in both U and V"),
                            ));
                        }
                        after_vp.crop_box_m = Some([round2(cmin[0]), round2(cmin[1]), round2(cmax[0]), round2(cmax[1])]);
                    }
                    _ => {
                        return Err((
                            StatusCode::BAD_REQUEST,
                            "crop_min_m and crop_max_m must both be provided or both omitted when crop_active is false".to_string(),
                        ));
                    }
                }
            }

            let did_change = before_vp.crop_active != after_vp.crop_active || before_vp.crop_box_m != after_vp.crop_box_m;
            if did_change {
                if let Some(v_spec) = w.views.iter_mut().find(|v| v.id == after_vp.view_id) {
                    v_spec.crop_box_m = viewport_crop_to_view_crop_3d(&after_vp);
                }
                if let Some(rec_mut) = cat.sheets.get_mut(&sheet_id) {
                    rec_mut.viewports[vp_idx] = after_vp.clone();
                }
                hist.push_undo(StudioCommand::SheetViewportUpdated {
                    sheet_id,
                    sheet_element_id: sheet_rec.sheet_element_id,
                    workset: sheet_rec.workset.clone(),
                    before: before_vp,
                    after: after_vp.clone(),
                });
            }

            let (vis, clp) =
                count_crop_visibility(&w.elements, &after_vp.kind, if after_vp.crop_active { after_vp.crop_box_m } else { None });
            let updated_rec = cat.sheets.get(&sheet_id).cloned().unwrap_or(sheet_rec);
            let row = build_sheet_schedule_row(&updated_rec, &active_ids);
            let vp_dto = row.viewports[vp_idx].clone();
            let (undo_depth, redo_depth) = (hist.undo_stack.len(), hist.redo_stack.len());
            drop(cat);
            drop(hist);
            drop(w);
            if did_change {
                state.emit_studio_event("sheet_updated", actor, Some(vp_id), Some(format!("sheet:{sheet_id}:viewport_crop")));
            }
            Ok((
                StatusCode::OK,
                SheetViewportLayoutResponse {
                    action,
                    did_change,
                    viewport: vp_dto,
                    sheet: row,
                    visible_element_count: Some(vis),
                    clipped_element_count: Some(clp),
                    undo_depth,
                    redo_depth,
                },
            ))
        }
        "place_viewport" => {
            let active_vp_count = sheet_rec.viewports.iter().filter(|v| active_ids.contains(&v.viewport_id)).count();
            if active_vp_count >= MAX_VIEWPORTS_PER_SHEET {
                return Err((
                    StatusCode::BAD_REQUEST,
                    format!("sheet already has the maximum of {MAX_VIEWPORTS_PER_SHEET} active viewports"),
                ));
            }
            if w.elements.len() + 2 > MAX_STUDIO_ELEMENTS {
                return Err((StatusCode::BAD_REQUEST, "element budget exceeded".to_string()));
            }
            let view_name = clean_bounded_text(req.view_name.as_deref().unwrap_or(""), "view_name", MAX_LABEL_LEN)?;
            let kind = req.kind.ok_or_else(|| (StatusCode::BAD_REQUEST, "kind is required for place_viewport".to_string()))?;
            let scale = req.scale.unwrap_or(100);
            if scale == 0 || scale > MAX_VIEW_SCALE {
                return Err((StatusCode::BAD_REQUEST, format!("scale must be in 1..={MAX_VIEW_SCALE}")));
            }
            let detail_number = match req.detail_number.as_deref() {
                Some(d) => clean_bounded_text(d, "detail_number", 16)?,
                None => (sheet_rec.viewports.len() + 1).to_string(),
            };
            let title_on_sheet = match req.title_on_sheet.as_deref() {
                Some(t) => clean_bounded_text(t, "title_on_sheet", MAX_LABEL_LEN)?,
                None => view_name.clone(),
            };
            let level_id = if kind.requires_level() {
                match req.level_id {
                    Some(lid) => {
                        if !w.levels.iter().any(|l| l.id == lid) {
                            return Err((StatusCode::NOT_FOUND, format!("level_id {lid} not found")));
                        }
                        Some(lid)
                    }
                    None => w.levels.first().map(|l| l.id),
                }
            } else if let Some(lid) = req.level_id {
                if !w.levels.iter().any(|l| l.id == lid) {
                    return Err((StatusCode::NOT_FOUND, format!("level_id {lid} not found")));
                }
                Some(lid)
            } else {
                None
            };

            let raw_box = req.box_mm.ok_or_else(|| (StatusCode::BAD_REQUEST, "box_mm is required for place_viewport".to_string()))?;
            let step = req.snap_grid_mm.unwrap_or(0.0);
            let snapped = [
                snap_origin_mm(raw_box[0], crate::phase18::SHEET_MARGIN_MM, step),
                snap_origin_mm(raw_box[1], crate::phase18::SHEET_MARGIN_MM, step),
                snap_mm(raw_box[2], step),
                snap_mm(raw_box[3], step),
            ];
            let valid_box = validate_box_inside_drawable(snapped, sheet_rec.width_mm, sheet_rec.height_mm)?;
            for other in &sheet_rec.viewports {
                if active_ids.contains(&other.viewport_id) && rects_overlap_mm(valid_box, other.box_mm) {
                    return Err((StatusCode::CONFLICT, format!("new viewport box overlaps active viewport {}", other.viewport_id)));
                }
            }

            let next_id_base = w.max_used_id().max(2000);
            let view_id = next_id_base.checked_add(1).ok_or_else(|| (StatusCode::BAD_REQUEST, "view ID overflow".to_string()))?;
            let vp_id = view_id.checked_add(1).ok_or_else(|| (StatusCode::BAD_REQUEST, "viewport ID overflow".to_string()))?;

            let pre_elem_len = w.elements.len();
            let pre_sym_len = w.symbol_names.len();
            let pre_view_len = w.views.len();

            let unique_view_name = crate::phase18::deduplicate_view_name(&w, &view_name, &sheet_rec.sheet_number, &detail_number);
            let vspec = ViewSpec {
                id: view_id,
                name: unique_view_name.clone(),
                kind: kind.to_view_kind(),
                discipline: discipline_str_to_view(&sheet_rec.discipline),
                scale,
                level_id,
                phase_id: Some(DEFAULT_PHASE_ID),
                crop_box_m: None,
            };
            if let Err(e) = w.add_view(vspec.clone()) {
                return Err((StatusCode::BAD_REQUEST, format!("failed to add view: {e}")));
            }

            let vp_elem = ElementSpec {
                id: vp_id,
                category: CategoryId::Viewport,
                bbox: FeetBox {
                    min: [m_to_ft(valid_box[0] / 1000.0), m_to_ft(valid_box[1] / 1000.0), 0.0],
                    max: [m_to_ft((valid_box[0] + valid_box[2]) / 1000.0), m_to_ft((valid_box[1] + valid_box[3]) / 1000.0), 0.05],
                },
                placed: true,
                refs: Vec::new(),
            };
            w.elements.push(vp_elem);
            let sym = SymbolNameSpec { symbol_id: vp_id, category: CategoryId::Viewport, name: title_on_sheet.clone() };
            w.symbol_names.push(sym);

            let placement = ViewportPlacementSpec {
                id: vp_id,
                view_id,
                detail_number: detail_number.clone(),
                title_on_sheet: title_on_sheet.clone(),
                center_mm: [valid_box[0] + 0.5 * valid_box[2], valid_box[1] + 0.5 * valid_box[3]],
            };
            if let Some(s_spec) = w.sheets.iter_mut().find(|s| s.id == sheet_rec.sheet_element_id) {
                s_spec.viewports.push(placement.clone());
            }

            let added_elements: Vec<ElementSpec> = w.elements[pre_elem_len..].to_vec();
            let added_symbols: Vec<SymbolNameSpec> = w.symbol_names[pre_sym_len..].to_vec();
            let added_views: Vec<ViewSpec> = w.views[pre_view_len..].to_vec();
            let mut added_phases = Vec::with_capacity(added_elements.len());
            let mut added_meta = Vec::with_capacity(added_elements.len());
            for el in &added_elements {
                let ep = ElementPhaseSpec { element_id: el.id, created_phase_id: DEFAULT_PHASE_ID, demolished_phase_id: None };
                let meta = StudioElementMetadata {
                    type_id: Some(default_type_id_for_category(el.category)),
                    mark: format!("{}-VP{}", sheet_rec.sheet_number, el.id),
                    level_name: "Sheet".to_string(),
                    comments: format!("{} — {}", sheet_rec.sheet_number, title_on_sheet),
                    unit_cost_override_usd: None,
                    yaw_rad: None,
                    host_wall_id: None,
                };
                w.element_phases.push(ep);
                cat.element_meta.insert(el.id, meta.clone());
                added_phases.push(ep);
                added_meta.push((el.id, meta));
            }

            let vp_rec = StudioViewportRecord {
                viewport_id: vp_id,
                view_id,
                detail_number,
                view_name: unique_view_name,
                title_on_sheet,
                kind: kind.as_str().to_string(),
                scale,
                level_id,
                box_mm: valid_box,
                crop_active: false,
                crop_box_m: None,
                cut_plane_m: None,
                view_depth_m: crate::phase121::DEFAULT_VIEW_DEPTH_M,
                show_hidden_lines: false,
                poche_cut_fill: true,
                display_style: "hidden_line".to_string(),
            };
            if let Some(rec_mut) = cat.sheets.get_mut(&sheet_id) {
                rec_mut.viewports.push(vp_rec.clone());
            }

            hist.push_undo(StudioCommand::SheetViewportPlaced {
                sheet_id,
                sheet_element_id: sheet_rec.sheet_element_id,
                workset: sheet_rec.workset.clone(),
                viewport: vp_rec,
                placement,
                added_elements,
                added_symbols,
                added_views,
                added_phases,
                added_meta,
            });

            let new_active_ids: BTreeSet<u32> = w.elements.iter().map(|e| e.id).collect();
            let updated_rec = cat.sheets.get(&sheet_id).cloned().unwrap_or(sheet_rec);
            let row = build_sheet_schedule_row(&updated_rec, &new_active_ids);
            let vp_dto = row
                .viewports
                .last()
                .cloned()
                .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "placed viewport missing from schedule row".to_string()))?;
            let (undo_depth, redo_depth) = (hist.undo_stack.len(), hist.redo_stack.len());
            drop(cat);
            drop(hist);
            drop(w);
            state.emit_studio_event("sheet_updated", actor, Some(vp_id), Some(format!("sheet:{sheet_id}:viewport_placed")));
            Ok((
                StatusCode::CREATED,
                SheetViewportLayoutResponse {
                    action,
                    did_change: true,
                    viewport: vp_dto,
                    sheet: row,
                    visible_element_count: None,
                    clipped_element_count: None,
                    undo_depth,
                    redo_depth,
                },
            ))
        }
        _ => unreachable!(),
    }
}

/// `POST /api/studio/sheets/{id}/dimensions` (`Editor+`)
pub(crate) async fn api_sheet_dimension_chain(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(sheet_id): Path<u32>,
    Json(req): Json<SheetDimensionChainRequest>,
) -> Result<(StatusCode, Json<SheetDimensionChainResponse>), (StatusCode, String)> {
    let principal = require_studio_role(&state, &headers, Role::Editor)?;
    let resp = sheet_dimension_chain_inner(&state, &principal.user, sheet_id, req)?;
    Ok((StatusCode::CREATED, Json(resp)))
}

pub(crate) fn sheet_dimension_chain_inner(
    state: &StudioState,
    actor: &str,
    sheet_id: u32,
    req: SheetDimensionChainRequest,
) -> Result<SheetDimensionChainResponse, (StatusCode, String)> {
    let axis = req.axis.trim().to_ascii_lowercase();
    if !matches!(axis.as_str(), "horizontal" | "vertical") {
        return Err((StatusCode::BAD_REQUEST, "axis must be 'horizontal' or 'vertical'".to_string()));
    }
    let anchor_mode = req.anchor_mode.trim().to_ascii_lowercase();
    if !matches!(anchor_mode.as_str(), "center" | "min" | "max") {
        return Err((StatusCode::BAD_REQUEST, "anchor_mode must be 'center', 'min', or 'max'".to_string()));
    }
    let unit = req.unit.trim().to_ascii_lowercase();
    if !matches!(unit.as_str(), "mm" | "m" | "ft_in") {
        return Err((StatusCode::BAD_REQUEST, "unit must be 'mm', 'm', or 'ft_in'".to_string()));
    }
    if !req.offset_mm.is_finite() || !(2.0..=80.0).contains(&req.offset_mm) {
        return Err((StatusCode::BAD_REQUEST, "offset_mm must be finite in 2.0..=80.0".to_string()));
    }
    if req.element_ids.len() < 2 || req.element_ids.len() > MAX_DIM_ELEMENTS {
        return Err((StatusCode::BAD_REQUEST, format!("element_ids must contain 2..={MAX_DIM_ELEMENTS} unique model elements")));
    }
    if req.apply_eq_to_model && req.element_ids.len() < 3 {
        return Err((StatusCode::BAD_REQUEST, "apply_eq_to_model requires at least 3 elements in the dimension chain".to_string()));
    }
    let mut uniq = BTreeSet::new();
    for &eid in &req.element_ids {
        if !uniq.insert(eid) {
            return Err((StatusCode::BAD_REQUEST, format!("duplicate element_id {eid} in dimension chain")));
        }
    }
    let label_prefix = match req.label_prefix.as_deref() {
        Some(p) if !p.trim().is_empty() => clean_bounded_text(p, "label_prefix", 24)?,
        _ => String::new(),
    };

    // Acquire canonical lock order: writer -> history -> catalog
    let mut w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let active_ids: BTreeSet<u32> = w.elements.iter().map(|e| e.id).collect();
    let sheet_rec = cat.sheets.get(&sheet_id).ok_or_else(|| (StatusCode::NOT_FOUND, format!("sheet {sheet_id} not found")))?.clone();
    if !active_ids.contains(&sheet_rec.sheet_element_id) {
        return Err((StatusCode::NOT_FOUND, format!("sheet {sheet_id} is no longer active")));
    }
    if sheet_rec.dimension_chains.len() >= MAX_DIMS_PER_SHEET {
        return Err((StatusCode::BAD_REQUEST, format!("sheet already has the maximum of {MAX_DIMS_PER_SHEET} dimension chains")));
    }
    let vp_rec = sheet_rec
        .viewports
        .iter()
        .find(|v| v.viewport_id == req.viewport_id && active_ids.contains(&v.viewport_id))
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("active viewport {} not found on sheet {sheet_id}", req.viewport_id)))?
        .clone();

    // Enforce workset lease on sheet discipline inside write locks
    ensure_workset_not_locked_by_other(state, actor, &sheet_rec.workset)?;

    // Resolve each element and its projected coordinate along the requested axis
    let mut elem_entries: Vec<(usize, u32, CategoryId, f64, f64)> = Vec::with_capacity(req.element_ids.len());
    for &eid in &req.element_ids {
        let idx = w.elements.iter().position(|e| e.id == eid).ok_or_else(|| (StatusCode::NOT_FOUND, format!("element {eid} not found")))?;
        let el = &w.elements[idx];
        if matches!(el.category, CategoryId::Sheet | CategoryId::View | CategoryId::Viewport) {
            return Err((StatusCode::BAD_REQUEST, format!("element {eid} is a non-model sheet/view/viewport and cannot be dimensioned")));
        }
        let (u0, v0, u1, v1) = project_element_2d(el, &vp_rec.kind);
        let (primary, cross) = if axis == "horizontal" {
            let p = match anchor_mode.as_str() {
                "min" => u0,
                "max" => u1,
                _ => 0.5 * (u0 + u1),
            };
            (p, 0.5 * (v0 + v1))
        } else {
            let p = match anchor_mode.as_str() {
                "min" => v0,
                "max" => v1,
                _ => 0.5 * (v0 + v1),
            };
            (p, 0.5 * (u0 + u1))
        };
        elem_entries.push((idx, eid, el.category, primary, cross));
    }

    // Sort along primary axis so chain segments are strictly ordered
    elem_entries.sort_by(|a, b| a.3.partial_cmp(&b.3).unwrap_or(std::cmp::Ordering::Equal));

    // Determine which 3D world axis corresponds to the viewport's primary 2D axis for EQ apply
    let world_axis_idx: Option<usize> = match (vp_rec.kind.as_str(), axis.as_str()) {
        ("floor_plan" | "reflected_ceiling_plan", "horizontal") => Some(0),
        ("floor_plan" | "reflected_ceiling_plan", "vertical") => Some(1),
        ("section", "horizontal") => Some(0),
        ("section", "vertical") => Some(2),
        ("elevation", "horizontal") => Some(1),
        ("elevation", "vertical") => Some(2),
        _ => None,
    };

    let mut before_elements: Vec<ElementSpec> = Vec::new();
    let mut after_elements: Vec<ElementSpec> = Vec::new();
    let mut eq_moved_ids: Vec<u32> = Vec::new();
    let mut moved_worksets: BTreeSet<&'static str> = BTreeSet::new();

    if req.apply_eq_to_model {
        let w_axis = world_axis_idx.ok_or_else(|| {
            (
                StatusCode::BAD_REQUEST,
                format!("apply_eq_to_model is only supported on orthographic plan/section/elevation viewports, not '{}'", vp_rec.kind),
            )
        })?;
        let first_pos = elem_entries[0].3;
        let last_pos = elem_entries[elem_entries.len() - 1].3;
        let n_segs = (elem_entries.len() - 1) as f64;
        let step_m = (last_pos - first_pos) / n_segs;
        if !step_m.is_finite() || step_m <= EQ_TOLERANCE_M {
            return Err((StatusCode::BAD_REQUEST, "outer elements must have positive non-zero span for EQ solve".to_string()));
        }

        // Pre-validate pinned guards, datum restrictions, workset leases, hosted openings & bounds for all interior elements before mutating
        let interior_end = elem_entries.len() - 1;
        let chain_ids: BTreeSet<u32> = elem_entries.iter().map(|e| e.1).collect();
        let mut hosted_moves: Vec<(usize, u32, f64)> = Vec::new();
        let mut seen_move_ids: BTreeSet<u32> = BTreeSet::new();
        for (i, &(el_idx, eid, cat_id, cur_pos, _)) in elem_entries[..interior_end].iter().enumerate().skip(1) {
            let target_pos = first_pos + (i as f64) * step_m;
            let delta_m = target_pos - cur_pos;
            if delta_m.abs() > 1e-6 {
                if matches!(cat_id, CategoryId::Level | CategoryId::Grid) {
                    return Err((StatusCode::BAD_REQUEST, format!("cannot apply EQ solve to datum element {eid}")));
                }
                if cat.pinned_elements.contains(&eid) {
                    return Err((StatusCode::CONFLICT, format!("cannot apply EQ solve: element {eid} is pinned")));
                }
                let ws = workset_for_category(cat_id);
                ensure_workset_not_locked_by_other(state, actor, ws)?;
                moved_worksets.insert(ws);
                let el = &w.elements[el_idx];
                let new_min_m = ft_to_m(el.bbox.min[w_axis]) + delta_m;
                let new_max_m = ft_to_m(el.bbox.max[w_axis]) + delta_m;
                if !new_min_m.is_finite() || !new_max_m.is_finite() || new_min_m.abs() > MAX_COORD_M || new_max_m.abs() > MAX_COORD_M {
                    return Err((StatusCode::BAD_REQUEST, format!("EQ solve would move element {eid} outside ±{MAX_COORD_M} m")));
                }
                seen_move_ids.insert(eid);

                // Validate and queue any active hosted openings attached to this element
                for (&h_id, h_meta) in &cat.element_meta {
                    if h_meta.host_wall_id == Some(eid) {
                        if chain_ids.contains(&h_id) {
                            return Err((
                                StatusCode::BAD_REQUEST,
                                format!(
                                    "cannot apply EQ solve: dimension chain contains both host element {eid} and its hosted opening {h_id}"
                                ),
                            ));
                        }
                        if !seen_move_ids.contains(&h_id)
                            && let Some(h_idx) = w.elements.iter().position(|e| e.id == h_id)
                        {
                            if cat.pinned_elements.contains(&h_id) {
                                return Err((
                                    StatusCode::CONFLICT,
                                    format!("cannot apply EQ solve: hosted opening {h_id} on element {eid} is pinned"),
                                ));
                            }
                            let h_el = &w.elements[h_idx];
                            let h_ws = workset_for_category(h_el.category);
                            ensure_workset_not_locked_by_other(state, actor, h_ws)?;
                            moved_worksets.insert(h_ws);
                            let h_min_m = ft_to_m(h_el.bbox.min[w_axis]) + delta_m;
                            let h_max_m = ft_to_m(h_el.bbox.max[w_axis]) + delta_m;
                            if !h_min_m.is_finite() || !h_max_m.is_finite() || h_min_m.abs() > MAX_COORD_M || h_max_m.abs() > MAX_COORD_M {
                                return Err((
                                    StatusCode::BAD_REQUEST,
                                    format!("EQ solve would move hosted opening {h_id} outside ±{MAX_COORD_M} m"),
                                ));
                            }
                            seen_move_ids.insert(h_id);
                            hosted_moves.push((h_idx, h_id, delta_m));
                        }
                    }
                }
            }
        }

        // Apply atomic shifts to interior elements
        for i in 1..(elem_entries.len() - 1) {
            let (el_idx, eid, _, cur_pos, _) = elem_entries[i];
            let target_pos = first_pos + (i as f64) * step_m;
            let delta_m = target_pos - cur_pos;
            if delta_m.abs() > 1e-6 {
                let delta_ft = m_to_ft(delta_m);
                let before = w.elements[el_idx].clone();
                w.elements[el_idx].bbox.min[w_axis] += delta_ft;
                w.elements[el_idx].bbox.max[w_axis] += delta_ft;
                let after = w.elements[el_idx].clone();
                before_elements.push(before);
                after_elements.push(after);
                eq_moved_ids.push(eid);
                elem_entries[i].3 = target_pos;
            }
        }
        // Apply atomic shifts to hosted openings alongside their host walls
        for (h_idx, h_id, delta_m) in hosted_moves {
            let delta_ft = m_to_ft(delta_m);
            let before = w.elements[h_idx].clone();
            w.elements[h_idx].bbox.min[w_axis] += delta_ft;
            w.elements[h_idx].bbox.max[w_axis] += delta_ft;
            let after = w.elements[h_idx].clone();
            before_elements.push(before);
            after_elements.push(after);
            eq_moved_ids.push(h_id);
        }
    }

    let ordered_ids: Vec<u32> = elem_entries.iter().map(|e| e.1).collect();
    let stations_m: Vec<f64> = elem_entries.iter().map(|e| round3(e.3)).collect();
    let ref_cross_m = round3(elem_entries.iter().map(|e| e.4).sum::<f64>() / (elem_entries.len() as f64));
    let raw_segments: Vec<f64> = elem_entries.windows(2).map(|pair| (pair[1].3 - pair[0].3).abs()).collect();
    let segments_m: Vec<f64> = raw_segments.iter().map(|&s| round3(s)).collect();
    let total_span_m = round3((elem_entries.last().map(|e| e.3).unwrap_or(0.0) - elem_entries[0].3).abs());
    let is_equal = raw_segments.len() >= 2 && raw_segments.iter().all(|&s| (s - raw_segments[0]).abs() <= EQ_TOLERANCE_M);
    let segment_labels: Vec<String> =
        raw_segments.iter().map(|&s| format_dim_label(s, &unit, req.eq_mode, is_equal, &label_prefix)).collect();

    let next_dim_id = sheet_rec.dimension_chains.iter().map(|d| d.id).max().unwrap_or(0) + 1;
    let dim_rec = StudioDimensionChainRecord {
        id: next_dim_id,
        viewport_id: req.viewport_id,
        element_ids: ordered_ids.clone(),
        axis: axis.clone(),
        anchor_mode: anchor_mode.clone(),
        offset_mm: round2(req.offset_mm),
        unit: unit.clone(),
        eq_mode: req.eq_mode,
        is_equal,
        stations_m,
        ref_cross_m,
        segments_m: segments_m.clone(),
        segment_labels: segment_labels.clone(),
        total_span_m,
        label_prefix: label_prefix.clone(),
    };

    if let Some(rec_mut) = cat.sheets.get_mut(&sheet_id) {
        rec_mut.dimension_chains.push(dim_rec.clone());
    }

    let mut all_worksets: Vec<String> = vec![sheet_rec.workset.clone()];
    for ws in moved_worksets {
        if !all_worksets.iter().any(|x| x == ws) {
            all_worksets.push(ws.to_string());
        }
    }

    hist.push_undo(StudioCommand::SheetDimensionChainCreated {
        sheet_id,
        worksets: all_worksets,
        record: dim_rec,
        before_elements,
        after_elements,
    });

    let updated_rec = cat.sheets.get(&sheet_id).cloned().unwrap_or(sheet_rec);
    let row = build_sheet_schedule_row(&updated_rec, &active_ids);
    let (undo_depth, redo_depth) = (hist.undo_stack.len(), hist.redo_stack.len());
    drop(cat);
    drop(hist);
    drop(w);
    state.emit_studio_event("sheet_updated", actor, Some(req.viewport_id), Some(format!("sheet:{sheet_id}:dimension_chain")));
    Ok(SheetDimensionChainResponse {
        dimension_chain: DimensionChainDto {
            id: next_dim_id,
            viewport_id: req.viewport_id,
            element_ids: ordered_ids,
            axis,
            anchor_mode,
            offset_mm: round2(req.offset_mm),
            unit,
            eq_mode: req.eq_mode,
            is_equal,
            segments_m,
            segment_labels,
            total_span_m,
            label_prefix,
        },
        eq_moved_element_ids: eq_moved_ids,
        sheet: row,
        undo_depth,
        redo_depth,
    })
}

/// `POST /api/studio/sheets/{id}/annotations` (`Editor+`)
pub(crate) async fn api_sheet_callout_annotation(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(sheet_id): Path<u32>,
    Json(req): Json<SheetAnnotationRequest>,
) -> Result<(StatusCode, Json<SheetAnnotationResponse>), (StatusCode, String)> {
    let principal = require_studio_role(&state, &headers, Role::Editor)?;
    let resp = sheet_callout_annotation_inner(&state, &principal.user, sheet_id, req)?;
    Ok((StatusCode::CREATED, Json(resp)))
}

pub(crate) fn sheet_callout_annotation_inner(
    state: &StudioState,
    actor: &str,
    sheet_id: u32,
    req: SheetAnnotationRequest,
) -> Result<SheetAnnotationResponse, (StatusCode, String)> {
    let kind = req.kind.trim().to_ascii_lowercase();
    if !matches!(kind.as_str(), "detail_callout" | "section_marker" | "keynote_tag" | "revision_cloud") {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("unsupported annotation kind '{}'; expected detail_callout, section_marker, keynote_tag, or revision_cloud", req.kind),
        ));
    }
    let label = clean_bounded_text(&req.label, "label", MAX_LABEL_LEN)?;
    let reference_detail = match req.reference_detail.as_deref() {
        Some(s) if !s.trim().is_empty() => Some(clean_bounded_text(s, "reference_detail", 16)?),
        _ => None,
    };
    let reference_sheet = match req.reference_sheet.as_deref() {
        Some(s) if !s.trim().is_empty() => Some(clean_bounded_text(s, "reference_sheet", 32)?),
        _ => None,
    };
    let revision_seq = match req.revision_seq.as_deref() {
        Some(s) if !s.trim().is_empty() => Some(clean_bounded_text(s, "revision_seq", 16)?),
        _ => None,
    };

    // Acquire canonical lock order: writer -> history -> catalog
    let w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let active_ids: BTreeSet<u32> = w.elements.iter().map(|e| e.id).collect();
    let sheet_rec = cat.sheets.get(&sheet_id).ok_or_else(|| (StatusCode::NOT_FOUND, format!("sheet {sheet_id} not found")))?.clone();
    if !active_ids.contains(&sheet_rec.sheet_element_id) {
        return Err((StatusCode::NOT_FOUND, format!("sheet {sheet_id} is no longer active")));
    }
    if sheet_rec.annotations.len() >= MAX_ANNOTATIONS_PER_SHEET {
        return Err((StatusCode::BAD_REQUEST, format!("sheet already has the maximum of {MAX_ANNOTATIONS_PER_SHEET} annotations")));
    }

    ensure_workset_not_locked_by_other(state, actor, &sheet_rec.workset)?;

    if let Some(vp_id) = req.viewport_id
        && !sheet_rec.viewports.iter().any(|v| v.viewport_id == vp_id && active_ids.contains(&v.viewport_id))
    {
        return Err((StatusCode::NOT_FOUND, format!("active viewport {vp_id} not found on sheet {sheet_id}")));
    }
    if let Some(tid) = req.target_element_id
        && !active_ids.contains(&tid)
    {
        return Err((StatusCode::NOT_FOUND, format!("target_element_id {tid} not found")));
    }

    // Validate coordinates inside sheet bounds with symbol-extent margins so rendered symbols cannot overflow sheet edges
    let in_sheet = |x: f64, y: f64| -> bool {
        x.is_finite() && y.is_finite() && x >= 0.0 && x <= sheet_rec.width_mm && y >= 0.0 && y <= sheet_rec.height_mm
    };
    let anchor_margin = match kind.as_str() {
        "detail_callout" => 6.5,
        "section_marker" => 6.0,
        _ => 0.0,
    };
    if !req.anchor_mm[0].is_finite()
        || !req.anchor_mm[1].is_finite()
        || req.anchor_mm[0] < anchor_margin
        || req.anchor_mm[0] > sheet_rec.width_mm - anchor_margin
        || req.anchor_mm[1] < anchor_margin
        || req.anchor_mm[1] > sheet_rec.height_mm - anchor_margin
    {
        return Err((
            StatusCode::BAD_REQUEST,
            format!(
                "anchor_mm must lie inside sheet symbol bounds [{anchor_margin:.1}..={:.1}] x [{anchor_margin:.1}..={:.1}] mm",
                sheet_rec.width_mm - anchor_margin,
                sheet_rec.height_mm - anchor_margin
            ),
        ));
    }
    let anchor_mm = [round2(req.anchor_mm[0]), round2(req.anchor_mm[1])];

    let end_mm = match req.end_mm {
        Some(e) => {
            let end_margin = match kind.as_str() {
                "section_marker" => 5.0,
                "keynote_tag" => 6.0,
                _ => 0.0,
            };
            if !e[0].is_finite()
                || !e[1].is_finite()
                || e[0] < end_margin
                || e[0] > sheet_rec.width_mm - end_margin
                || e[1] < end_margin
                || e[1] > sheet_rec.height_mm - end_margin
            {
                return Err((StatusCode::BAD_REQUEST, "end_mm must lie inside sheet symbol bounds".to_string()));
            }
            if ((e[0] - anchor_mm[0]).hypot(e[1] - anchor_mm[1])) < 2.0 {
                return Err((StatusCode::BAD_REQUEST, "end_mm must be at least 2 mm from anchor_mm".to_string()));
            }
            Some([round2(e[0]), round2(e[1])])
        }
        None => None,
    };

    let box_mm = match req.box_mm {
        Some(b) => {
            if b.iter().any(|v| !v.is_finite()) || b[2] < 5.0 || b[3] < 5.0 {
                return Err((StatusCode::BAD_REQUEST, "annotation box_mm must be finite with width/height >= 5 mm".to_string()));
            }
            if !in_sheet(b[0], b[1]) || !in_sheet(b[0] + b[2], b[1] + b[3]) {
                return Err((StatusCode::BAD_REQUEST, "annotation box_mm must lie inside sheet bounds".to_string()));
            }
            Some([round2(b[0]), round2(b[1]), round2(b[2]), round2(b[3])])
        }
        None => None,
    };

    let next_ann_id = sheet_rec.annotations.iter().map(|a| a.id).max().unwrap_or(0) + 1;
    let ann_rec = StudioSheetAnnotationRecord {
        id: next_ann_id,
        viewport_id: req.viewport_id,
        kind: kind.clone(),
        label: label.clone(),
        reference_detail: reference_detail.clone(),
        reference_sheet: reference_sheet.clone(),
        revision_seq: revision_seq.clone(),
        target_element_id: req.target_element_id,
        target_sheet_id: None,
        target_viewport_id: None,
        anchor_mm,
        end_mm,
        box_mm,
    };

    if let Some(rec_mut) = cat.sheets.get_mut(&sheet_id) {
        rec_mut.annotations.push(ann_rec.clone());
    }

    hist.push_undo(StudioCommand::SheetAnnotationCreated {
        sheet_id,
        sheet_element_id: sheet_rec.sheet_element_id,
        workset: sheet_rec.workset.clone(),
        record: ann_rec,
    });

    let updated_rec = cat.sheets.get(&sheet_id).cloned().unwrap_or(sheet_rec);
    let row = build_sheet_schedule_row(&updated_rec, &active_ids);
    let (undo_depth, redo_depth) = (hist.undo_stack.len(), hist.redo_stack.len());
    drop(cat);
    drop(hist);
    drop(w);
    state.emit_studio_event(
        "sheet_updated",
        actor,
        req.viewport_id.or(Some(updated_rec.sheet_element_id)),
        Some(format!("sheet:{sheet_id}:annotation_created")),
    );
    Ok(SheetAnnotationResponse {
        annotation: SheetAnnotationDto {
            id: next_ann_id,
            viewport_id: req.viewport_id,
            kind,
            label,
            reference_detail,
            reference_sheet,
            revision_seq,
            target_element_id: req.target_element_id,
            anchor_mm,
            end_mm,
            box_mm,
        },
        sheet: row,
        undo_depth,
        redo_depth,
    })
}

// ---------------------------------------------------------------------------
// MCP 2025-03-26 Tool Wrappers (Tools #361, #362, #363)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct McpSheetViewportLayoutArgs {
    sheet_id: u32,
    action: String,
    #[serde(default)]
    viewport_id: Option<u32>,
    #[serde(default)]
    box_mm: Option<[f64; 4]>,
    #[serde(default)]
    snap_grid_mm: Option<f64>,
    #[serde(default)]
    scale: Option<u32>,
    #[serde(default)]
    title_on_sheet: Option<String>,
    #[serde(default)]
    detail_number: Option<String>,
    #[serde(default)]
    crop_active: Option<bool>,
    #[serde(default)]
    crop_min_m: Option<[f64; 2]>,
    #[serde(default)]
    crop_max_m: Option<[f64; 2]>,
    #[serde(default)]
    view_name: Option<String>,
    #[serde(default)]
    kind: Option<SheetViewKind>,
    #[serde(default)]
    level_id: Option<u32>,
}

pub(crate) fn mcp_sheet_viewport_layout(state: &StudioState, actor: &str, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    if !matches!(role, Role::Editor | Role::Admin) {
        return Err((StatusCode::FORBIDDEN, "Editor or Admin role required".to_string()));
    }
    let parsed: McpSheetViewportLayoutArgs =
        serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid arguments: {e}")))?;
    let req = SheetViewportLayoutRequest {
        action: parsed.action,
        viewport_id: parsed.viewport_id,
        box_mm: parsed.box_mm,
        snap_grid_mm: parsed.snap_grid_mm,
        scale: parsed.scale,
        title_on_sheet: parsed.title_on_sheet,
        detail_number: parsed.detail_number,
        crop_active: parsed.crop_active,
        crop_min_m: parsed.crop_min_m,
        crop_max_m: parsed.crop_max_m,
        view_name: parsed.view_name,
        kind: parsed.kind,
        level_id: parsed.level_id,
    };
    let (_, resp) = sheet_viewport_layout_inner(state, actor, parsed.sheet_id, req)?;
    serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct McpSheetDimensionChainArgs {
    sheet_id: u32,
    viewport_id: u32,
    element_ids: Vec<u32>,
    #[serde(default = "default_dim_axis")]
    axis: String,
    #[serde(default = "default_anchor_mode")]
    anchor_mode: String,
    #[serde(default = "default_offset_mm")]
    offset_mm: f64,
    #[serde(default = "default_dim_unit")]
    unit: String,
    #[serde(default)]
    eq_mode: bool,
    #[serde(default)]
    apply_eq_to_model: bool,
    #[serde(default)]
    label_prefix: Option<String>,
}

pub(crate) fn mcp_sheet_dimension_chain(state: &StudioState, actor: &str, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    if !matches!(role, Role::Editor | Role::Admin) {
        return Err((StatusCode::FORBIDDEN, "Editor or Admin role required".to_string()));
    }
    let parsed: McpSheetDimensionChainArgs =
        serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid arguments: {e}")))?;
    let req = SheetDimensionChainRequest {
        viewport_id: parsed.viewport_id,
        element_ids: parsed.element_ids,
        axis: parsed.axis,
        anchor_mode: parsed.anchor_mode,
        offset_mm: parsed.offset_mm,
        unit: parsed.unit,
        eq_mode: parsed.eq_mode,
        apply_eq_to_model: parsed.apply_eq_to_model,
        label_prefix: parsed.label_prefix,
    };
    let resp = sheet_dimension_chain_inner(state, actor, parsed.sheet_id, req)?;
    serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct McpSheetAnnotationArgs {
    sheet_id: u32,
    #[serde(default)]
    viewport_id: Option<u32>,
    kind: String,
    label: String,
    #[serde(default)]
    reference_detail: Option<String>,
    #[serde(default)]
    reference_sheet: Option<String>,
    #[serde(default)]
    revision_seq: Option<String>,
    #[serde(default)]
    target_element_id: Option<u32>,
    anchor_mm: [f64; 2],
    #[serde(default)]
    end_mm: Option<[f64; 2]>,
    #[serde(default)]
    box_mm: Option<[f64; 4]>,
}

pub(crate) fn mcp_sheet_callout_annotation(
    state: &StudioState,
    actor: &str,
    role: Role,
    args: Value,
) -> Result<Value, (StatusCode, String)> {
    if !matches!(role, Role::Editor | Role::Admin) {
        return Err((StatusCode::FORBIDDEN, "Editor or Admin role required".to_string()));
    }
    let parsed: McpSheetAnnotationArgs =
        serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid arguments: {e}")))?;
    let req = SheetAnnotationRequest {
        viewport_id: parsed.viewport_id,
        kind: parsed.kind,
        label: parsed.label,
        reference_detail: parsed.reference_detail,
        reference_sheet: parsed.reference_sheet,
        revision_seq: parsed.revision_seq,
        target_element_id: parsed.target_element_id,
        anchor_mm: parsed.anchor_mm,
        end_mm: parsed.end_mm,
        box_mm: parsed.box_mm,
    };
    let resp = sheet_callout_annotation_inner(state, actor, parsed.sheet_id, req)?;
    serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
}
