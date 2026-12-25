//! Phase 13 — Parametric Curtain Wall Mullion/Panel Grid Authoring, Live Glazing & Mullion
//! Schedule Takeoff, Native IFC4 `IFCMEMBER`/`IFCPLATE` Export & 1-Step Atomic Undo/Redo.

use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode},
};
use revcraft_cloud_workshare::Role;
use revcraft_rvt_writer::{CurtainWallSpec, ElementPhaseSpec, ElementSpec};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use crate::{
    DEFAULT_PHASE_ID, MAX_COORD_M, MAX_STUDIO_ELEMENTS, StudioCommand, StudioState, ensure_workset_not_locked_by_other, ft_to_m,
    phase5::{StudioCurtainWallRecord, StudioElementMetadata},
    require_studio_role,
};

pub const MAX_STUDIO_CURTAIN_WALLS: usize = 64;
pub const DEFAULT_MULLION_WIDTH_M: f64 = 0.06;
pub const DEFAULT_MULLION_DEPTH_M: f64 = 0.15;
pub const DEFAULT_PANEL_THICKNESS_M: f64 = 0.028;
pub const DEFAULT_MULLION_TYPE_NAME: &str = "Rectangular Mullion 60x150mm";
pub const DEFAULT_PANEL_TYPE_NAME: &str = "System Panel Glazed Double Low-E";
const MAX_LABEL_LEN: usize = 64;

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateCurtainWallRequest {
    #[serde(default)]
    pub level_id: Option<u32>,
    pub start_m: [f64; 2],
    pub end_m: [f64; 2],
    pub height_m: f64,
    #[serde(default)]
    pub base_offset_m: Option<f64>,
    pub bay_count: usize,
    #[serde(default)]
    pub transom_count: Option<usize>,
    #[serde(default)]
    pub mullion_width_m: Option<f64>,
    #[serde(default)]
    pub mullion_depth_m: Option<f64>,
    #[serde(default)]
    pub panel_thickness_m: Option<f64>,
    #[serde(default)]
    pub mullion_type_name: Option<String>,
    #[serde(default)]
    pub panel_type_name: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CurtainWallScheduleRowDto {
    pub id: u32,
    pub mark: String,
    pub name: String,
    pub level_id: u32,
    pub level_name: String,
    pub start_m: [f64; 2],
    pub end_m: [f64; 2],
    pub length_m: f64,
    pub height_m: f64,
    pub base_offset_m: f64,
    pub bay_count: usize,
    pub transom_count: usize,
    pub mullion_width_m: f64,
    pub mullion_depth_m: f64,
    pub panel_thickness_m: f64,
    pub mullion_type_name: String,
    pub panel_type_name: String,
    pub active_mullion_count: usize,
    pub active_panel_count: usize,
    pub total_mullion_length_m: f64,
    pub total_glazing_area_m2: f64,
    pub gross_wall_area_m2: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioCurtainWallResponse {
    pub curtain_wall: CurtainWallScheduleRowDto,
    pub vertical_mullion_count: usize,
    pub horizontal_transom_count: usize,
    pub panel_count: usize,
    pub mullion_ids: Vec<u32>,
    pub panel_ids: Vec<u32>,
    pub total_mullion_length_m: f64,
    pub total_glazing_area_m2: f64,
    pub gross_wall_area_m2: f64,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioCurtainWallScheduleResponse {
    pub curtain_walls: Vec<CurtainWallScheduleRowDto>,
    pub total_curtain_walls: usize,
    pub total_mullions: usize,
    pub total_panels: usize,
    pub total_mullion_length_m: f64,
    pub total_glazing_area_m2: f64,
    pub total_gross_area_m2: f64,
}

fn round4(v: f64) -> f64 {
    let r = (v * 10_000.0).round() / 10_000.0;
    if r == 0.0 { 0.0 } else { r }
}

fn validate_label(field: &str, raw: Option<&str>, default_val: &str) -> Result<String, (StatusCode, String)> {
    let s = raw.unwrap_or(default_val).trim();
    if s.is_empty() || s.chars().count() > MAX_LABEL_LEN || s.chars().any(|c| c.is_control()) {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must be 1..={MAX_LABEL_LEN} printable non-control characters")));
    }
    Ok(s.to_string())
}

fn compute_element_linear_m(el: &ElementSpec) -> f64 {
    let dx = ft_to_m((el.bbox.max[0] - el.bbox.min[0]).max(0.0));
    let dy = ft_to_m((el.bbox.max[1] - el.bbox.min[1]).max(0.0));
    let dz = ft_to_m((el.bbox.max[2] - el.bbox.min[2]).max(0.0));
    dx.max(dy).max(dz)
}

fn compute_panel_face_area_m2(el: &ElementSpec) -> f64 {
    let dx = ft_to_m((el.bbox.max[0] - el.bbox.min[0]).max(0.0));
    let dy = ft_to_m((el.bbox.max[1] - el.bbox.min[1]).max(0.0));
    let dz = ft_to_m((el.bbox.max[2] - el.bbox.min[2]).max(0.0));
    (dx.max(dy) * dz).max(0.0)
}

fn build_schedule_row(rec: &StudioCurtainWallRecord, elem_map: &BTreeMap<u32, &ElementSpec>) -> CurtainWallScheduleRowDto {
    let mut active_mullion_count = 0usize;
    let mut total_mullion_length_m = 0.0_f64;
    for mid in &rec.mullion_ids {
        if let Some(el) = elem_map.get(mid) {
            active_mullion_count += 1;
            total_mullion_length_m += compute_element_linear_m(el);
        }
    }
    let mut active_panel_count = 0usize;
    let mut total_glazing_area_m2 = 0.0_f64;
    for pid in &rec.panel_ids {
        if let Some(el) = elem_map.get(pid) {
            active_panel_count += 1;
            total_glazing_area_m2 += compute_panel_face_area_m2(el);
        }
    }
    let length_m = (rec.end_m[0] - rec.start_m[0]).hypot(rec.end_m[1] - rec.start_m[1]);
    let gross_wall_area_m2 = (length_m * rec.height_m).max(0.0);

    CurtainWallScheduleRowDto {
        id: rec.id,
        mark: rec.mark.clone(),
        name: rec.name.clone(),
        level_id: rec.level_id,
        level_name: rec.level_name.clone(),
        start_m: [round4(rec.start_m[0]), round4(rec.start_m[1])],
        end_m: [round4(rec.end_m[0]), round4(rec.end_m[1])],
        length_m: round4(length_m),
        height_m: round4(rec.height_m),
        base_offset_m: round4(rec.base_offset_m),
        bay_count: rec.bay_count,
        transom_count: rec.transom_count,
        mullion_width_m: round4(rec.mullion_width_m),
        mullion_depth_m: round4(rec.mullion_depth_m),
        panel_thickness_m: round4(rec.panel_thickness_m),
        mullion_type_name: rec.mullion_type_name.clone(),
        panel_type_name: rec.panel_type_name.clone(),
        active_mullion_count,
        active_panel_count,
        total_mullion_length_m: round4(total_mullion_length_m),
        total_glazing_area_m2: round4(total_glazing_area_m2),
        gross_wall_area_m2: round4(gross_wall_area_m2),
    }
}

/// `POST /api/studio/curtain-walls` (`Editor+`) — atomically creates a parametric curtain wall
/// grid (vertical mullions, horizontal transoms, and glazed curtain panels) with 1-step Undo/Redo.
pub(crate) async fn create_studio_curtain_wall(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateCurtainWallRequest>,
) -> Result<(StatusCode, Json<StudioCurtainWallResponse>), (StatusCode, String)> {
    let principal = require_studio_role(&state, &headers, Role::Editor)?;
    let resp = create_studio_curtain_wall_inner(&state, &principal.user, req).await?;
    Ok((StatusCode::CREATED, Json(resp)))
}

pub(crate) async fn create_studio_curtain_wall_inner(
    state: &StudioState,
    actor: &str,
    req: CreateCurtainWallRequest,
) -> Result<StudioCurtainWallResponse, (StatusCode, String)> {
    ensure_workset_not_locked_by_other(state, actor, "Architecture")?;

    let base_offset_m = req.base_offset_m.unwrap_or(0.0);
    let transom_count = req.transom_count.unwrap_or(1);
    let mullion_width_m = req.mullion_width_m.unwrap_or(DEFAULT_MULLION_WIDTH_M);
    let mullion_depth_m = req.mullion_depth_m.unwrap_or(DEFAULT_MULLION_DEPTH_M);
    let panel_thickness_m = req.panel_thickness_m.unwrap_or(DEFAULT_PANEL_THICKNESS_M);

    for (field, val) in [
        ("start_m[0]", req.start_m[0]),
        ("start_m[1]", req.start_m[1]),
        ("end_m[0]", req.end_m[0]),
        ("end_m[1]", req.end_m[1]),
        ("height_m", req.height_m),
        ("base_offset_m", base_offset_m),
        ("mullion_width_m", mullion_width_m),
        ("mullion_depth_m", mullion_depth_m),
        ("panel_thickness_m", panel_thickness_m),
    ] {
        if !val.is_finite() {
            return Err((StatusCode::BAD_REQUEST, format!("{field} must be finite")));
        }
    }
    for (field, coord) in
        [("start_m[0]", req.start_m[0]), ("start_m[1]", req.start_m[1]), ("end_m[0]", req.end_m[0]), ("end_m[1]", req.end_m[1])]
    {
        if coord.abs() > MAX_COORD_M {
            return Err((StatusCode::BAD_REQUEST, format!("{field} exceeds +/-{MAX_COORD_M} m studio coordinate bound")));
        }
    }

    let mullion_type_name = validate_label("mullion_type_name", req.mullion_type_name.as_deref(), DEFAULT_MULLION_TYPE_NAME)?;
    let panel_type_name = validate_label("panel_type_name", req.panel_type_name.as_deref(), DEFAULT_PANEL_TYPE_NAME)?;

    let mut w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    ensure_workset_not_locked_by_other(state, actor, "Architecture")?;

    if cat.curtain_walls.len() >= MAX_STUDIO_CURTAIN_WALLS {
        return Err((StatusCode::BAD_REQUEST, format!("curtain wall cap reached (max {MAX_STUDIO_CURTAIN_WALLS})")));
    }

    let level = if let Some(lid) = req.level_id {
        w.levels.iter().find(|l| l.id == lid).cloned().ok_or_else(|| (StatusCode::NOT_FOUND, format!("level_id {lid} not found")))?
    } else {
        w.levels
            .iter()
            .min_by(|a, b| a.elevation_feet.total_cmp(&b.elevation_feet).then_with(|| a.id.cmp(&b.id)))
            .cloned()
            .ok_or_else(|| (StatusCode::BAD_REQUEST, "no levels exist in project; create a level first".to_string()))?
    };

    let level_elevation_m = ft_to_m(level.elevation_feet);
    let z_base = level_elevation_m + base_offset_m;
    let z_top = z_base + req.height_m;
    if z_base.abs() > MAX_COORD_M || z_top.abs() > MAX_COORD_M {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("curtain wall vertical bounds [{z_base:.2}, {z_top:.2}] m exceed +/-{MAX_COORD_M} m"),
        ));
    }

    let next_cw_id = cat
        .curtain_walls
        .keys()
        .next_back()
        .copied()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::CONFLICT, "curtain wall ID space exhausted".to_string()))?;
    let mark = format!("CW-{next_cw_id:03}");
    let default_name = format!("Curtain Wall {mark}");
    let name = validate_label("name", req.name.as_deref(), &default_name)?;

    // Allocate collision-free IDs across all writer namespaces.
    let max_id = w
        .elements
        .iter()
        .map(|e| e.id)
        .chain(w.levels.iter().map(|l| l.id))
        .chain(w.grids.iter().map(|g| g.id))
        .chain(w.views.iter().map(|v| v.id))
        .chain(w.sheets.iter().map(|s| s.id))
        .chain(w.symbol_names.iter().map(|s| s.symbol_id))
        .chain(w.annotation_tags.iter().map(|t| t.id))
        .max()
        .unwrap_or(2000);
    let mullion_symbol_id = max_id.checked_add(1).ok_or_else(|| (StatusCode::CONFLICT, "element ID space exhausted".to_string()))?;
    let panel_symbol_id =
        mullion_symbol_id.checked_add(1).ok_or_else(|| (StatusCode::CONFLICT, "element ID space exhausted".to_string()))?;
    let id_start = panel_symbol_id.checked_add(1).ok_or_else(|| (StatusCode::CONFLICT, "element ID space exhausted".to_string()))?;

    let spec = CurtainWallSpec {
        id_start,
        level_id: level.id,
        level_elevation_m,
        start_m: req.start_m,
        end_m: req.end_m,
        height_m: req.height_m,
        base_offset_m,
        bay_count: req.bay_count,
        transom_count,
        mullion_width_m,
        mullion_depth_m,
        panel_thickness_m,
        mullion_symbol_id,
        panel_symbol_id,
        mullion_type_name: mullion_type_name.clone(),
        panel_type_name: panel_type_name.clone(),
    };

    // Validate before mutating writer state.
    spec.validate().map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid curtain wall spec: {e}")))?;

    let total_new_elements = spec.total_element_count().saturating_add(2);
    if w.elements.len().saturating_add(total_new_elements) > MAX_STUDIO_ELEMENTS {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("creating curtain wall ({total_new_elements} elements) would exceed studio cap (max {MAX_STUDIO_ELEMENTS})"),
        ));
    }

    let pre_elem_len = w.elements.len();
    let pre_sym_len = w.symbol_names.len();
    let ids = w.add_curtain_wall(spec).map_err(|e| (StatusCode::BAD_REQUEST, format!("failed to create curtain wall: {e}")))?;

    let added_elements: Vec<ElementSpec> = w.elements[pre_elem_len..].to_vec();
    let added_symbol_names = w.symbol_names[pre_sym_len..].to_vec();

    let mut added_phases = Vec::with_capacity(ids.mullion_ids.len() + ids.panel_ids.len());
    let mut added_meta = Vec::with_capacity(ids.mullion_ids.len() + ids.panel_ids.len());

    for (idx, &mid) in ids.mullion_ids.iter().enumerate() {
        let ep = ElementPhaseSpec { element_id: mid, created_phase_id: DEFAULT_PHASE_ID, demolished_phase_id: None };
        let meta = StudioElementMetadata {
            type_id: None,
            mark: format!("{mark}-M{:02}", idx + 1),
            level_name: level.name.clone(),
            comments: format!("{name} ({mullion_type_name})"),
            unit_cost_override_usd: None,
            yaw_rad: None,
            host_wall_id: None,
        };
        w.element_phases.push(ep);
        cat.element_meta.insert(mid, meta.clone());
        added_phases.push(ep);
        added_meta.push((mid, meta));
    }

    for (idx, &pid) in ids.panel_ids.iter().enumerate() {
        let ep = ElementPhaseSpec { element_id: pid, created_phase_id: DEFAULT_PHASE_ID, demolished_phase_id: None };
        let meta = StudioElementMetadata {
            type_id: None,
            mark: format!("{mark}-P{:02}", idx + 1),
            level_name: level.name.clone(),
            comments: format!("{name} ({panel_type_name})"),
            unit_cost_override_usd: None,
            yaw_rad: None,
            host_wall_id: None,
        };
        w.element_phases.push(ep);
        cat.element_meta.insert(pid, meta.clone());
        added_phases.push(ep);
        added_meta.push((pid, meta));
    }

    let record = StudioCurtainWallRecord {
        id: next_cw_id,
        mark: mark.clone(),
        name: name.clone(),
        level_id: level.id,
        level_name: level.name.clone(),
        start_m: req.start_m,
        end_m: req.end_m,
        base_offset_m,
        height_m: req.height_m,
        bay_count: req.bay_count,
        transom_count,
        mullion_width_m,
        mullion_depth_m,
        panel_thickness_m,
        mullion_type_name,
        panel_type_name,
        mullion_ids: ids.mullion_ids.clone(),
        panel_ids: ids.panel_ids.clone(),
    };
    cat.curtain_walls.insert(record.id, record.clone());

    let elem_map: BTreeMap<u32, &ElementSpec> = w.elements.iter().map(|e| (e.id, e)).collect();
    let row = build_schedule_row(&record, &elem_map);

    hist.push_undo(StudioCommand::CurtainWallCreated { record, added_elements, added_symbol_names, added_phases, added_meta });
    let (undo_depth, redo_depth) = (hist.undo_stack.len(), hist.redo_stack.len());
    drop(cat);
    drop(hist);
    drop(w);

    let vertical_mullion_count = req.bay_count + 1;
    let horizontal_transom_count = req.bay_count * (transom_count + 2);
    let panel_count = ids.panel_ids.len();

    state.emit_studio_event(
        "curtain_wall_created",
        actor,
        ids.mullion_ids.first().copied(),
        Some(format!("{mark} ({} mullions, {} glazed panels)", ids.mullion_ids.len(), panel_count)),
    );

    Ok(StudioCurtainWallResponse {
        total_mullion_length_m: row.total_mullion_length_m,
        total_glazing_area_m2: row.total_glazing_area_m2,
        gross_wall_area_m2: row.gross_wall_area_m2,
        curtain_wall: row,
        vertical_mullion_count,
        horizontal_transom_count,
        panel_count,
        mullion_ids: ids.mullion_ids,
        panel_ids: ids.panel_ids,
        undo_depth,
        redo_depth,
    })
}

/// `GET /api/studio/schedules/curtain-walls` (`Viewer+`) — returns live curtain-wall schedule
/// takeoff (mullion counts, linear mullion length, glazing area, gross wall area).
pub(crate) async fn get_studio_curtain_wall_schedule(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<StudioCurtainWallScheduleResponse>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(get_studio_curtain_wall_schedule_inner(&state)?))
}

pub(crate) fn get_studio_curtain_wall_schedule_inner(
    state: &StudioState,
) -> Result<StudioCurtainWallScheduleResponse, (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let elem_map: BTreeMap<u32, &ElementSpec> = w.elements.iter().map(|e| (e.id, e)).collect();
    let mut rows = Vec::with_capacity(cat.curtain_walls.len());
    let mut total_mullions = 0usize;
    let mut total_panels = 0usize;
    let mut total_mullion_length_m = 0.0_f64;
    let mut total_glazing_area_m2 = 0.0_f64;
    let mut total_gross_area_m2 = 0.0_f64;

    for rec in cat.curtain_walls.values() {
        let row = build_schedule_row(rec, &elem_map);
        total_mullions += row.active_mullion_count;
        total_panels += row.active_panel_count;
        total_mullion_length_m += row.total_mullion_length_m;
        total_glazing_area_m2 += row.total_glazing_area_m2;
        total_gross_area_m2 += row.gross_wall_area_m2;
        rows.push(row);
    }

    Ok(StudioCurtainWallScheduleResponse {
        total_curtain_walls: rows.len(),
        curtain_walls: rows,
        total_mullions,
        total_panels,
        total_mullion_length_m: round4(total_mullion_length_m),
        total_glazing_area_m2: round4(total_glazing_area_m2),
        total_gross_area_m2: round4(total_gross_area_m2),
    })
}
