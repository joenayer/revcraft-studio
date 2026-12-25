//! Phase 10 — Parametric Datums (Levels & Grids CRUD + Level Elevation Z-Propagation)
//! & Wall-Hosted Openings (Door/Window Host Binding + Bounds/Overlap Validation + Wall-Move Propagation).

use axum::{
    Json,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
};
use revcraft_cloud_workshare::Role;
use revcraft_rvt_writer::{CategoryId, ElementPhaseSpec, ElementSpec, FeetBox, GridCurve, GridSpec, LevelSpec, RvtWriter};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

use crate::{
    DEFAULT_PHASE_ID, MAX_COORD_M, MAX_STUDIO_ELEMENTS, SceneElementDto, StudioCatalog, StudioCommand, StudioState,
    default_mark_for_element, ensure_workset_not_locked_by_other, ft_to_m, is_3d_model_category, m_to_ft, phase5::StudioElementMetadata,
    require_studio_role, resolve_element_yaw_rad, scene_element_dto_from_writer, validate_coord, workset_for_category,
};

pub const MAX_STUDIO_LEVELS: usize = 128;
pub const MAX_STUDIO_GRIDS: usize = 256;
pub const MIN_LEVEL_ELEV_M: f64 = -1_000.0;
pub const MAX_LEVEL_ELEV_M: f64 = 10_000.0;
pub const MIN_GRID_LEN_M: f64 = 0.1;
pub const MIN_OPENING_DIM_M: f64 = 0.2;
pub const MAX_OPENING_DIM_M: f64 = 20.0;
pub const OPENING_OVERLAP_EPS_M: f64 = 0.001;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioLevelDto {
    pub id: u32,
    pub name: String,
    pub elevation_m: f64,
    pub building_story: bool,
    pub hosted_element_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioGridDto {
    pub id: u32,
    pub label: String,
    pub start_m: [f64; 2],
    pub end_m: [f64; 2],
    pub bottom_m: f64,
    pub top_m: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioGridIntersectionDto {
    pub grid_a_id: u32,
    pub grid_a_label: String,
    pub grid_b_id: u32,
    pub grid_b_label: String,
    pub x_m: f64,
    pub y_m: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioDatumsResponse {
    pub levels: Vec<StudioLevelDto>,
    pub grids: Vec<StudioGridDto>,
    pub intersections: Vec<StudioGridIntersectionDto>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateLevelRequest {
    pub name: String,
    pub elevation_m: f64,
    #[serde(default = "default_true")]
    pub building_story: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateLevelRequest {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub elevation_m: Option<f64>,
    #[serde(default)]
    pub building_story: Option<bool>,
    #[serde(default = "default_true")]
    pub propagate_elements: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioLevelMutationResponse {
    pub level: StudioLevelDto,
    pub delta_z_m: f64,
    pub propagated_element_ids: Vec<u32>,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateGridRequest {
    pub label: String,
    pub start_m: [f64; 2],
    pub end_m: [f64; 2],
    #[serde(default)]
    pub bottom_m: Option<f64>,
    #[serde(default)]
    pub top_m: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioGridMutationResponse {
    pub grid: StudioGridDto,
    pub intersections: Vec<StudioGridIntersectionDto>,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateHostedOpeningRequest {
    pub host_wall_id: u32,
    pub category: String,
    pub offset_along_wall_m: f64,
    #[serde(default)]
    pub sill_height_m: Option<f64>,
    pub width_m: f64,
    pub height_m: f64,
    #[serde(default)]
    pub mark: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioHostedOpeningResponse {
    pub element: SceneElementDto,
    pub host_wall_id: u32,
    pub offset_along_wall_m: f64,
    pub sill_height_m: f64,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

fn default_true() -> bool {
    true
}

fn validate_label(field: &str, raw: &str, max_chars: usize) -> Result<String, (StatusCode, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().count() > max_chars || trimmed.chars().any(|c| c.is_control()) {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must be 1..={max_chars} printable non-control characters")));
    }
    Ok(trimmed.to_string())
}

fn validate_level_elev(elev_m: f64) -> Result<f64, (StatusCode, String)> {
    if !elev_m.is_finite() || !(MIN_LEVEL_ELEV_M..=MAX_LEVEL_ELEV_M).contains(&elev_m) {
        return Err((StatusCode::BAD_REQUEST, format!("elevation_m must be finite within [{MIN_LEVEL_ELEV_M}, {MAX_LEVEL_ELEV_M}]")));
    }
    Ok(elev_m)
}

pub(crate) fn element_belongs_to_level(w: &RvtWriter, e: &ElementSpec, cat: &StudioCatalog, level: &LevelSpec) -> bool {
    if !e.placed || !is_3d_model_category(e.category) {
        return false;
    }
    let host_wall_ref = cat.element_meta.get(&e.id).and_then(|m| m.host_wall_id).map(u64::from);
    if let Some(ref_level_id) = e.refs.iter().copied().find(|r| Some(*r) != host_wall_ref && w.levels.iter().any(|l| u64::from(l.id) == *r))
    {
        return ref_level_id == u64::from(level.id);
    }
    cat.element_meta.get(&e.id).is_some_and(|m| m.level_name.eq_ignore_ascii_case(&level.name))
}

fn level_dto(w: &RvtWriter, cat: &StudioCatalog, l: &LevelSpec) -> StudioLevelDto {
    let hosted_element_count = w.elements.iter().filter(|e| element_belongs_to_level(w, e, cat, l)).count();
    StudioLevelDto {
        id: l.id,
        name: l.name.clone(),
        elevation_m: (ft_to_m(l.elevation_feet) * 10_000.0).round() / 10_000.0,
        building_story: l.building_story,
        hosted_element_count,
    }
}

fn grid_dto(g: &GridSpec) -> Option<StudioGridDto> {
    match g.curve {
        GridCurve::Straight { start_m, end_m } => {
            Some(StudioGridDto { id: g.id, label: g.label.clone(), start_m, end_m, bottom_m: g.bottom_m, top_m: g.top_m })
        }
        GridCurve::Arc { .. } => None,
    }
}

/// Computes all exact 2D segment-segment intersections across straight structural grids.
pub(crate) fn compute_grid_intersections(grids: &[GridSpec]) -> Vec<StudioGridIntersectionDto> {
    let mut out = Vec::new();
    for i in 0..grids.len() {
        let GridCurve::Straight { start_m: p, end_m: p2 } = grids[i].curve else {
            continue;
        };
        let r = [p2[0] - p[0], p2[1] - p[1]];
        for j in (i + 1)..grids.len() {
            let GridCurve::Straight { start_m: q, end_m: q2 } = grids[j].curve else {
                continue;
            };
            let s = [q2[0] - q[0], q2[1] - q[1]];
            let r_len = r[0].hypot(r[1]);
            let s_len = s[0].hypot(s[1]);
            let denom = r[0] * s[1] - r[1] * s[0];
            if !denom.is_finite() || denom.abs() <= 1e-9 * r_len * s_len {
                continue;
            }
            let qp = [q[0] - p[0], q[1] - p[1]];
            let t = (qp[0] * s[1] - qp[1] * s[0]) / denom;
            let u = (qp[0] * r[1] - qp[1] * r[0]) / denom;
            if (-1e-6..=1.0 + 1e-6).contains(&t) && (-1e-6..=1.0 + 1e-6).contains(&u) {
                let tc = t.clamp(0.0, 1.0);
                let x = p[0] + tc * r[0];
                let y = p[1] + tc * r[1];
                if x.is_finite() && y.is_finite() {
                    let rx = (x * 10_000.0).round() / 10_000.0;
                    let ry = (y * 10_000.0).round() / 10_000.0;
                    out.push(StudioGridIntersectionDto {
                        grid_a_id: grids[i].id,
                        grid_a_label: grids[i].label.clone(),
                        grid_b_id: grids[j].id,
                        grid_b_label: grids[j].label.clone(),
                        x_m: if rx == 0.0 { 0.0 } else { rx },
                        y_m: if ry == 0.0 { 0.0 } else { ry },
                    });
                }
            }
        }
    }
    out.sort_by_key(|ix| (ix.grid_a_id, ix.grid_b_id));
    out
}

/// HTTP handler for `GET /api/studio/datums` (`Viewer+`).
pub(crate) async fn list_studio_datums(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<StudioDatumsResponse>, (StatusCode, String)> {
    let _principal = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(list_studio_datums_inner(&state)?))
}

pub(crate) fn list_studio_datums_inner(state: &StudioState) -> Result<StudioDatumsResponse, (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let levels = w.levels.iter().map(|l| level_dto(&w, &cat, l)).collect();
    let grids = w.grids.iter().filter_map(grid_dto).collect();
    let intersections = compute_grid_intersections(&w.grids);
    Ok(StudioDatumsResponse { levels, grids, intersections })
}

/// HTTP handler for `POST /api/studio/levels` (`Editor+`).
pub(crate) async fn create_studio_level(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateLevelRequest>,
) -> Result<(StatusCode, Json<StudioLevelMutationResponse>), (StatusCode, String)> {
    let principal = require_studio_role(&state, &headers, Role::Editor)?;
    let resp = create_studio_level_inner(&state, &principal.user, req)?;
    Ok((StatusCode::CREATED, Json(resp)))
}

pub(crate) fn create_studio_level_inner(
    state: &StudioState,
    actor: &str,
    req: CreateLevelRequest,
) -> Result<StudioLevelMutationResponse, (StatusCode, String)> {
    let name = validate_label("name", &req.name, 64)?;
    let elev_m = validate_level_elev(req.elevation_m)?;

    let mut w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    ensure_workset_not_locked_by_other(state, actor, "Architecture")?;

    if w.levels.len() >= MAX_STUDIO_LEVELS {
        return Err((StatusCode::BAD_REQUEST, format!("level cap reached (max {MAX_STUDIO_LEVELS})")));
    }
    if w.levels.iter().any(|l| l.name.eq_ignore_ascii_case(&name)) {
        return Err((StatusCode::CONFLICT, format!("level '{name}' already exists")));
    }

    let next_id = w
        .levels
        .iter()
        .map(|l| l.id)
        .max()
        .unwrap_or(1000)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::CONFLICT, "level ID space exhausted".to_string()))?;
    let level = LevelSpec { id: next_id, name, elevation_feet: m_to_ft(elev_m), building_story: req.building_story };
    w.add_level(level.clone());
    let dto = level_dto(&w, &cat, &level);
    hist.push_undo(StudioCommand::LevelCreated { level });
    let (undo_depth, redo_depth) = (hist.undo_stack.len(), hist.redo_stack.len());
    drop(cat);
    drop(hist);
    drop(w);
    state.emit_studio_event("level_created", actor, Some(dto.id), Some(dto.name.clone()));
    Ok(StudioLevelMutationResponse { level: dto, delta_z_m: 0.0, propagated_element_ids: Vec::new(), undo_depth, redo_depth })
}

/// HTTP handler for `PATCH /api/studio/levels/{id}` (`Editor+`).
pub(crate) async fn update_studio_level(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
    Json(req): Json<UpdateLevelRequest>,
) -> Result<Json<StudioLevelMutationResponse>, (StatusCode, String)> {
    let principal = require_studio_role(&state, &headers, Role::Editor)?;
    Ok(Json(update_studio_level_inner(&state, &principal.user, id, req)?))
}

pub(crate) fn update_studio_level_inner(
    state: &StudioState,
    actor: &str,
    id: u32,
    req: UpdateLevelRequest,
) -> Result<StudioLevelMutationResponse, (StatusCode, String)> {
    let new_name_opt = match req.name.as_deref() {
        Some(raw) => Some(validate_label("name", raw, 64)?),
        None => None,
    };
    let new_elev_opt = match req.elevation_m {
        Some(v) => Some(validate_level_elev(v)?),
        None => None,
    };
    if new_name_opt.is_none() && new_elev_opt.is_none() && req.building_story.is_none() {
        return Err((StatusCode::BAD_REQUEST, "specify at least one of name, elevation_m, or building_story".to_string()));
    }

    let mut w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let lvl_idx = w.levels.iter().position(|l| l.id == id).ok_or_else(|| (StatusCode::NOT_FOUND, format!("level id {id} not found")))?;
    let before_level = w.levels[lvl_idx].clone();

    if let Some(ref candidate) = new_name_opt
        && w.levels.iter().any(|l| l.id != id && l.name.eq_ignore_ascii_case(candidate))
    {
        return Err((StatusCode::CONFLICT, format!("level '{candidate}' already exists")));
    }

    let old_elev_m = ft_to_m(before_level.elevation_feet);
    let new_elev_m = new_elev_opt.unwrap_or(old_elev_m);
    let delta_z_m = new_elev_m - old_elev_m;
    let delta_z_ft = m_to_ft(delta_z_m);

    // Collect affected elements & validate worksets + bounds before mutating anything.
    let mut touched_ws: BTreeSet<&'static str> = BTreeSet::new();
    touched_ws.insert("Architecture");

    let mut affected_indices: Vec<usize> = Vec::new();
    if req.propagate_elements && delta_z_m.abs() > 1e-9 {
        for (idx, el) in w.elements.iter().enumerate() {
            if element_belongs_to_level(&w, el, &cat, &before_level) {
                touched_ws.insert(workset_for_category(el.category));
                let new_min_z = ft_to_m(el.bbox.min[2]) + delta_z_m;
                let new_max_z = ft_to_m(el.bbox.max[2]) + delta_z_m;
                if !new_min_z.is_finite() || !new_max_z.is_finite() || new_min_z.abs() > MAX_COORD_M || new_max_z.abs() > MAX_COORD_M {
                    return Err((
                        StatusCode::BAD_REQUEST,
                        format!("propagating level delta_z_m would push element {} out of ±{MAX_COORD_M} m bounds", el.id),
                    ));
                }
                affected_indices.push(idx);
            }
        }
    }

    let mut rename_targets: Vec<(u32, CategoryId)> = Vec::new();
    if let Some(ref new_name) = new_name_opt
        && new_name != &before_level.name
    {
        for (&el_id, meta) in &cat.element_meta {
            if meta.level_name.eq_ignore_ascii_case(&before_level.name) {
                let el_cat = w.elements.iter().find(|e| e.id == el_id).map(|e| e.category).unwrap_or(CategoryId::Wall);
                touched_ws.insert(workset_for_category(el_cat));
                rename_targets.push((el_id, el_cat));
            }
        }
    }

    for ws in &touched_ws {
        ensure_workset_not_locked_by_other(state, actor, ws)?;
    }

    let mut after_level = before_level.clone();
    if let Some(ref n) = new_name_opt {
        after_level.name = n.clone();
    }
    after_level.elevation_feet = m_to_ft(new_elev_m);
    if let Some(bs) = req.building_story {
        after_level.building_story = bs;
    }
    w.levels[lvl_idx] = after_level.clone();

    let mut element_changes = Vec::with_capacity(affected_indices.len());
    let mut propagated_element_ids = Vec::with_capacity(affected_indices.len());
    for idx in affected_indices {
        let before = w.elements[idx].clone();
        w.elements[idx].bbox.min[2] += delta_z_ft;
        w.elements[idx].bbox.max[2] += delta_z_ft;
        let after = w.elements[idx].clone();
        propagated_element_ids.push(after.id);
        element_changes.push((before, after));
    }

    let mut meta_level_name_changes = Vec::with_capacity(rename_targets.len());
    if let Some(ref new_name) = new_name_opt {
        for (el_id, el_cat) in rename_targets {
            if let Some(meta) = cat.element_meta.get_mut(&el_id) {
                let old = meta.level_name.clone();
                meta.level_name = new_name.clone();
                meta_level_name_changes.push((el_id, el_cat, old, new_name.clone()));
            }
        }
    }

    let dto = level_dto(&w, &cat, &after_level);
    hist.push_undo(StudioCommand::LevelUpdated { before_level, after_level, element_changes, meta_level_name_changes });
    let (undo_depth, redo_depth) = (hist.undo_stack.len(), hist.redo_stack.len());
    drop(cat);
    drop(hist);
    drop(w);

    state.emit_studio_event("level_updated", actor, Some(id), Some(format!("delta_z_m={delta_z_m:.3}")));
    Ok(StudioLevelMutationResponse {
        level: dto,
        delta_z_m: (delta_z_m * 10_000.0).round() / 10_000.0,
        propagated_element_ids,
        undo_depth,
        redo_depth,
    })
}

/// HTTP handler for `POST /api/studio/grids` (`Editor+`).
pub(crate) async fn create_studio_grid(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateGridRequest>,
) -> Result<(StatusCode, Json<StudioGridMutationResponse>), (StatusCode, String)> {
    let principal = require_studio_role(&state, &headers, Role::Editor)?;
    let resp = create_studio_grid_inner(&state, &principal.user, req)?;
    Ok((StatusCode::CREATED, Json(resp)))
}

pub(crate) fn create_studio_grid_inner(
    state: &StudioState,
    actor: &str,
    req: CreateGridRequest,
) -> Result<StudioGridMutationResponse, (StatusCode, String)> {
    let label = validate_label("label", &req.label, 32)?;
    validate_coord("start_m[0]", req.start_m[0])?;
    validate_coord("start_m[1]", req.start_m[1])?;
    validate_coord("end_m[0]", req.end_m[0])?;
    validate_coord("end_m[1]", req.end_m[1])?;
    let len = (req.end_m[0] - req.start_m[0]).hypot(req.end_m[1] - req.start_m[1]);
    if !len.is_finite() || len < MIN_GRID_LEN_M {
        return Err((StatusCode::BAD_REQUEST, format!("grid line length must be >= {MIN_GRID_LEN_M} m")));
    }
    let bottom_m = validate_level_elev(req.bottom_m.unwrap_or(-1.0))?;
    let top_m = validate_level_elev(req.top_m.unwrap_or(10.0))?;
    if top_m <= bottom_m + MIN_GRID_LEN_M {
        return Err((StatusCode::BAD_REQUEST, "top_m must exceed bottom_m by at least 0.1 m".to_string()));
    }

    let mut w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let _cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    ensure_workset_not_locked_by_other(state, actor, "Structure")?;

    if w.grids.len() >= MAX_STUDIO_GRIDS {
        return Err((StatusCode::BAD_REQUEST, format!("grid cap reached (max {MAX_STUDIO_GRIDS})")));
    }
    if w.grids.iter().any(|g| g.label.eq_ignore_ascii_case(&label)) {
        return Err((StatusCode::CONFLICT, format!("grid '{label}' already exists")));
    }

    let next_id = w
        .grids
        .iter()
        .map(|g| g.id)
        .max()
        .unwrap_or(1200)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::CONFLICT, "grid ID space exhausted".to_string()))?;
    let grid = GridSpec {
        id: next_id,
        label: label.clone(),
        curve: GridCurve::Straight { start_m: req.start_m, end_m: req.end_m },
        bottom_m,
        top_m,
        start_bubble: true,
        end_bubble: true,
        partition_id: None,
    };
    w.add_grid(grid.clone()).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid grid: {e}")))?;
    let dto = grid_dto(&grid).ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "straight grid expected".to_string()))?;
    let intersections = compute_grid_intersections(&w.grids);
    hist.push_undo(StudioCommand::GridCreated { grid });
    let (undo_depth, redo_depth) = (hist.undo_stack.len(), hist.redo_stack.len());
    drop(_cat);
    drop(hist);
    drop(w);

    state.emit_studio_event("grid_created", actor, Some(dto.id), Some(label));
    Ok(StudioGridMutationResponse { grid: dto, intersections, undo_depth, redo_depth })
}

/// HTTP handler for `POST /api/studio/openings` (`Editor+`).
pub(crate) async fn create_studio_hosted_opening(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateHostedOpeningRequest>,
) -> Result<(StatusCode, Json<StudioHostedOpeningResponse>), (StatusCode, String)> {
    let principal = require_studio_role(&state, &headers, Role::Editor)?;
    let resp = create_studio_hosted_opening_inner(&state, &principal.user, req)?;
    Ok((StatusCode::CREATED, Json(resp)))
}

pub(crate) fn create_studio_hosted_opening_inner(
    state: &StudioState,
    actor: &str,
    req: CreateHostedOpeningRequest,
) -> Result<StudioHostedOpeningResponse, (StatusCode, String)> {
    let cat_id = match req.category.trim().to_ascii_lowercase().as_str() {
        "door" | "doors" => CategoryId::Door,
        "window" | "windows" => CategoryId::Window,
        _ => return Err((StatusCode::BAD_REQUEST, "category must be 'Door' or 'Window'".to_string())),
    };
    if !req.offset_along_wall_m.is_finite() || req.offset_along_wall_m < 0.0 {
        return Err((StatusCode::BAD_REQUEST, "offset_along_wall_m must be finite and >= 0".to_string()));
    }
    let sill_height_m = req.sill_height_m.unwrap_or(if cat_id == CategoryId::Door { 0.0 } else { 0.9 });
    if !sill_height_m.is_finite() || sill_height_m < 0.0 {
        return Err((StatusCode::BAD_REQUEST, "sill_height_m must be finite and >= 0".to_string()));
    }
    if !req.width_m.is_finite() || !(MIN_OPENING_DIM_M..=MAX_OPENING_DIM_M).contains(&req.width_m) {
        return Err((StatusCode::BAD_REQUEST, format!("width_m must be finite within [{MIN_OPENING_DIM_M}, {MAX_OPENING_DIM_M}]")));
    }
    if !req.height_m.is_finite() || !(MIN_OPENING_DIM_M..=MAX_OPENING_DIM_M).contains(&req.height_m) {
        return Err((StatusCode::BAD_REQUEST, format!("height_m must be finite within [{MIN_OPENING_DIM_M}, {MAX_OPENING_DIM_M}]")));
    }
    let mark_override = match req.mark.as_deref() {
        Some(raw) => Some(validate_label("mark", raw, 32)?),
        None => None,
    };

    let mut w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    ensure_workset_not_locked_by_other(state, actor, "Architecture")?;

    if w.elements.len() >= MAX_STUDIO_ELEMENTS {
        return Err((StatusCode::BAD_REQUEST, format!("element cap reached (max {MAX_STUDIO_ELEMENTS})")));
    }

    let host_wall = w
        .elements
        .iter()
        .find(|e| e.id == req.host_wall_id && e.placed)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("host_wall_id {} not found", req.host_wall_id)))?
        .clone();
    if host_wall.category != CategoryId::Wall {
        return Err((StatusCode::BAD_REQUEST, format!("host element {} is {:?}, expected Wall", req.host_wall_id, host_wall.category)));
    }
    let host_yaw = resolve_element_yaw_rad(&w, &cat, req.host_wall_id);
    if !host_yaw.is_finite() {
        return Err((StatusCode::BAD_REQUEST, format!("host wall {} has non-finite yaw", req.host_wall_id)));
    }

    let wall_min = [ft_to_m(host_wall.bbox.min[0]), ft_to_m(host_wall.bbox.min[1]), ft_to_m(host_wall.bbox.min[2])];
    let wall_max = [ft_to_m(host_wall.bbox.max[0]), ft_to_m(host_wall.bbox.max[1]), ft_to_m(host_wall.bbox.max[2])];
    let wx = wall_max[0] - wall_min[0];
    let wy = wall_max[1] - wall_min[1];
    let wz = wall_max[2] - wall_min[2];
    let major_x = wx >= wy;
    let wall_len = if major_x { wx } else { wy };
    let wall_thick = if major_x { wy } else { wx };

    if req.offset_along_wall_m + req.width_m > wall_len + 1e-6 {
        return Err((
            StatusCode::BAD_REQUEST,
            format!(
                "opening horizontal span ({:.3} m + {:.3} m) exceeds host wall length ({:.3} m)",
                req.offset_along_wall_m, req.width_m, wall_len
            ),
        ));
    }
    if sill_height_m + req.height_m > wz + 1e-6 {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("opening vertical span ({:.3} m + {:.3} m) exceeds host wall height ({:.3} m)", sill_height_m, req.height_m, wz),
        ));
    }

    // Compute wall centerline origin & unit direction (exact for both axis-aligned and oriented walls).
    let wall_cx = 0.5 * (wall_min[0] + wall_max[0]);
    let wall_cy = 0.5 * (wall_min[1] + wall_max[1]);
    let wall_ang = if major_x { host_yaw } else { host_yaw + std::f64::consts::FRAC_PI_2 };
    let wall_dir = [wall_ang.cos(), wall_ang.sin()];
    let wall_start = [wall_cx - 0.5 * wall_len * wall_dir[0], wall_cy - 0.5 * wall_len * wall_dir[1]];

    let u_center = req.offset_along_wall_m + 0.5 * req.width_m;
    let oc = [wall_start[0] + u_center * wall_dir[0], wall_start[1] + u_center * wall_dir[1]];
    let (half_x, half_y) = if major_x { (0.5 * req.width_m, 0.5 * wall_thick) } else { (0.5 * wall_thick, 0.5 * req.width_m) };
    let open_min = [oc[0] - half_x, oc[1] - half_y, wall_min[2] + sill_height_m];
    let open_max = [oc[0] + half_x, oc[1] + half_y, wall_min[2] + sill_height_m + req.height_m];

    // Check 2D elevation overlap against existing openings hosted on this wall (projected along wall_dir).
    let new_u0 = req.offset_along_wall_m;
    let new_u1 = req.offset_along_wall_m + req.width_m;
    let new_v0 = sill_height_m;
    let new_v1 = sill_height_m + req.height_m;
    for existing in &w.elements {
        if !existing.placed || !matches!(existing.category, CategoryId::Door | CategoryId::Window) {
            continue;
        }
        let is_hosted_here = cat.element_meta.get(&existing.id).and_then(|m| m.host_wall_id) == Some(req.host_wall_id);
        if !is_hosted_here {
            continue;
        }
        let ex_min = [ft_to_m(existing.bbox.min[0]), ft_to_m(existing.bbox.min[1]), ft_to_m(existing.bbox.min[2])];
        let ex_max = [ft_to_m(existing.bbox.max[0]), ft_to_m(existing.bbox.max[1]), ft_to_m(existing.bbox.max[2])];
        let ex_cx = 0.5 * (ex_min[0] + ex_max[0]);
        let ex_cy = 0.5 * (ex_min[1] + ex_max[1]);
        let ex_u_center = (ex_cx - wall_start[0]) * wall_dir[0] + (ex_cy - wall_start[1]) * wall_dir[1];
        let ex_span = if major_x { ex_max[0] - ex_min[0] } else { ex_max[1] - ex_min[1] };
        let ex_u0 = ex_u_center - 0.5 * ex_span;
        let ex_u1 = ex_u_center + 0.5 * ex_span;
        let ex_v0 = ex_min[2] - wall_min[2];
        let ex_v1 = ex_max[2] - wall_min[2];
        let overlap_u = new_u1.min(ex_u1) - new_u0.max(ex_u0);
        let overlap_v = new_v1.min(ex_v1) - new_v0.max(ex_v0);
        if overlap_u > OPENING_OVERLAP_EPS_M && overlap_v > OPENING_OVERLAP_EPS_M {
            return Err((
                StatusCode::CONFLICT,
                format!("opening overlaps existing hosted opening {} on wall {}", existing.id, req.host_wall_id),
            ));
        }
    }

    let next_id = w
        .elements
        .iter()
        .map(|e| e.id)
        .max()
        .unwrap_or(2000)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::CONFLICT, "element ID space exhausted".to_string()))?;
    let level_id = host_wall
        .refs
        .iter()
        .copied()
        .find(|r| w.levels.iter().any(|l| u64::from(l.id) == *r))
        .and_then(|r| u32::try_from(r).ok())
        .or_else(|| w.levels.first().map(|l| l.id))
        .unwrap_or(1001);
    let level_name = w.levels.iter().find(|l| l.id == level_id).map(|l| l.name.clone()).unwrap_or_else(|| "Level 1".to_string());

    let spec = ElementSpec {
        id: next_id,
        category: cat_id,
        placed: true,
        bbox: FeetBox {
            min: [m_to_ft(open_min[0]), m_to_ft(open_min[1]), m_to_ft(open_min[2])],
            max: [m_to_ft(open_max[0]), m_to_ft(open_max[1]), m_to_ft(open_max[2])],
        },
        refs: vec![u64::from(level_id), u64::from(req.host_wall_id)],
    };
    w.elements.push(spec.clone());
    let assigned_phase = Some(ElementPhaseSpec { element_id: next_id, created_phase_id: DEFAULT_PHASE_ID, demolished_phase_id: None });
    if let Some(ep) = assigned_phase {
        w.element_phases.push(ep);
    }
    let meta = StudioElementMetadata {
        type_id: None,
        mark: mark_override.unwrap_or_else(|| default_mark_for_element(cat_id, next_id)),
        level_name,
        comments: format!("Hosted on Wall {}", req.host_wall_id),
        unit_cost_override_usd: None,
        yaw_rad: if host_yaw.abs() > 1e-6 { Some(host_yaw) } else { None },
        host_wall_id: Some(req.host_wall_id),
    };
    cat.element_meta.insert(next_id, meta.clone());

    let dto = scene_element_dto_from_writer(&w, &cat, &spec);
    hist.push_undo(StudioCommand::Created { element: spec, phase: assigned_phase, meta: Some(meta) });
    let (undo_depth, redo_depth) = (hist.undo_stack.len(), hist.redo_stack.len());
    drop(cat);
    drop(hist);
    drop(w);

    state.emit_studio_event("opening_created", actor, Some(next_id), Some(format!("host_wall_id={}", req.host_wall_id)));
    Ok(StudioHostedOpeningResponse {
        element: dto,
        host_wall_id: req.host_wall_id,
        offset_along_wall_m: req.offset_along_wall_m,
        sill_height_m,
        undo_depth,
        redo_depth,
    })
}
