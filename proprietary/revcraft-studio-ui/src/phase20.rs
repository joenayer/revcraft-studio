//! Phase 20 — Parametric Site Toposurface (2D Bowyer-Watson Delaunay TIN), Building Pads,
//! Earthworks Cut/Fill Volume Schedule, Native IFC4 `IFCGEOGRAPHICELEMENT`/`IFCSLAB(.BASESLAB.)`
//! Export, and 1-Step Undo/Redo.

use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode},
};
use revcraft_cloud_workshare::Role;
use revcraft_rvt_writer::{BuildingPadSpec, ElementPhaseSpec, METERS_PER_FOOT, ToposurfaceSpec, compute_pad_cut_fill_m3};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

use crate::{
    DEFAULT_PHASE_ID, StudioCommand, StudioState, ensure_workset_not_locked_by_other,
    phase5::{StudioBuildingPadRecord, StudioToposurfaceRecord},
    require_studio_role,
};

pub const MAX_STUDIO_TOPOSURFACES: usize = 32;
const MAX_TOTAL_TOPOSURFACE_RECORDS: usize = MAX_STUDIO_TOPOSURFACES * 4;
const MAX_WRITER_TOPOSURFACES: usize = 1024;
pub const MAX_STUDIO_BUILDING_PADS: usize = 64;
const MAX_TOTAL_BUILDING_PAD_RECORDS: usize = MAX_STUDIO_BUILDING_PADS * 4;
const MAX_WRITER_BUILDING_PADS: usize = 2048;

const MIN_TOPO_POINTS: usize = 3;
const MAX_TOPO_POINTS_API: usize = 256;
const MAX_TOPO_COORD_M: f64 = 10_000.0;
const MIN_PAD_VERTICES: usize = 3;
const MAX_PAD_VERTICES_API: usize = 64;
const MIN_PAD_THICKNESS_M: f64 = 0.05;
const MAX_PAD_THICKNESS_M: f64 = 10.0;
const MAX_PAD_OFFSET_M: f64 = 500.0;
const MAX_NAME_LEN: usize = 64;

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

fn validate_name(field: &str, raw: &str) -> Result<String, (StatusCode, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_NAME_LEN {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must be 1..={MAX_NAME_LEN} characters")));
    }
    if trimmed.chars().any(|c| c.is_control()) {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must not contain control characters")));
    }
    Ok(trimmed.to_string())
}

fn balance_status(cut_m3: f64, fill_m3: f64) -> &'static str {
    let net = cut_m3 - fill_m3;
    let scale = (cut_m3 + fill_m3).max(1.0);
    if net.abs() <= 0.05 * scale || net.abs() <= 0.5 {
        "balanced"
    } else if net > 0.0 {
        "net_cut_export"
    } else {
        "net_fill_import"
    }
}

fn alloc_next_writer_id(w: &revcraft_rvt_writer::RvtWriter) -> Result<u32, (StatusCode, String)> {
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
        .chain(w.sketch_lines.iter().map(|sl| sl.id))
        .chain(w.types.iter().map(|t| t.id))
        .chain(w.materials.iter().map(|m| m.id))
        .chain(w.ducts.iter().map(|d| d.id))
        .chain(w.pipes.iter().map(|p| p.id))
        .chain(w.rebar_bar_types.iter().map(|bt| bt.id))
        .chain(w.rebars.iter().map(|r| r.id))
        .chain(w.toposurfaces.iter().map(|t| t.id))
        .chain(w.building_pads.iter().map(|p| p.id))
        .chain(w.direct_geometry_elements.iter().map(|d| d.id))
        .max()
        .unwrap_or(2000);
    max_id.checked_add(1).ok_or_else(|| (StatusCode::CONFLICT, "element ID space exhausted".to_string()))
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateToposurfaceRequest {
    pub name: String,
    pub points_m: Vec<[f64; 3]>,
    #[serde(default)]
    pub triangles: Option<Vec<[u32; 3]>>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ToposurfaceSummary {
    pub id: u32,
    pub toposurface_id: u32,
    pub name: String,
    pub point_count: usize,
    pub triangle_count: usize,
    pub min_elevation_m: f64,
    pub max_elevation_m: f64,
    pub relief_m: f64,
    pub projected_area_m2: f64,
    pub surface_area_m2: f64,
    pub slope_factor: f64,
    pub active: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct CreateToposurfaceResponse {
    pub toposurface: ToposurfaceSummary,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateBuildingPadRequest {
    pub name: String,
    pub toposurface_id: u32,
    #[serde(default)]
    pub level_id: Option<u32>,
    #[serde(default)]
    pub elevation_offset_m: Option<f64>,
    #[serde(default)]
    pub thickness_m: Option<f64>,
    pub boundary_xy_m: Vec<[f64; 2]>,
}

#[derive(Debug, Clone, Serialize)]
pub struct BuildingPadSummary {
    pub id: u32,
    pub pad_id: u32,
    pub name: String,
    pub toposurface_id: u32,
    pub level_id: u32,
    pub elevation_offset_m: f64,
    pub thickness_m: f64,
    pub pad_top_z_m: f64,
    pub pad_underside_z_m: f64,
    pub area_m2: f64,
    pub cut_m3: f64,
    pub fill_m3: f64,
    pub net_earthwork_m3: f64,
    pub balance_status: String,
    pub active: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct CreateBuildingPadResponse {
    pub pad: BuildingPadSummary,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct SiteScheduleResponse {
    pub total_toposurfaces: usize,
    pub active_toposurfaces: usize,
    pub total_building_pads: usize,
    pub active_building_pads: usize,
    pub total_site_projected_area_m2: f64,
    pub total_site_surface_area_m2: f64,
    pub total_pad_area_m2: f64,
    pub total_cut_m3: f64,
    pub total_fill_m3: f64,
    pub net_earthwork_m3: f64,
    pub overall_balance_status: String,
    pub toposurfaces: Vec<ToposurfaceSummary>,
    pub building_pads: Vec<BuildingPadSummary>,
}

fn summarize_topo(rec: &StudioToposurfaceRecord, active: bool) -> ToposurfaceSummary {
    let relief_m = (rec.max_elevation_m - rec.min_elevation_m).max(0.0);
    let slope_factor = if rec.projected_area_m2 > 1e-6 { rec.surface_area_m2 / rec.projected_area_m2 } else { 1.0 };
    ToposurfaceSummary {
        id: rec.id,
        toposurface_id: rec.toposurface_id,
        name: rec.name.clone(),
        point_count: rec.point_count,
        triangle_count: rec.triangle_count,
        min_elevation_m: round3(rec.min_elevation_m),
        max_elevation_m: round3(rec.max_elevation_m),
        relief_m: round3(relief_m),
        projected_area_m2: round2(rec.projected_area_m2),
        surface_area_m2: round2(rec.surface_area_m2),
        slope_factor: round3(slope_factor),
        active,
    }
}

fn summarize_pad(rec: &StudioBuildingPadRecord, active: bool) -> BuildingPadSummary {
    let net = rec.cut_m3 - rec.fill_m3;
    BuildingPadSummary {
        id: rec.id,
        pad_id: rec.pad_id,
        name: rec.name.clone(),
        toposurface_id: rec.toposurface_id,
        level_id: rec.level_id,
        elevation_offset_m: round3(rec.elevation_offset_m),
        thickness_m: round3(rec.thickness_m),
        pad_top_z_m: round3(rec.pad_top_z_m),
        pad_underside_z_m: round3(rec.pad_underside_z_m),
        area_m2: round2(rec.area_m2),
        cut_m3: round2(rec.cut_m3),
        fill_m3: round2(rec.fill_m3),
        net_earthwork_m3: round2(net),
        balance_status: balance_status(rec.cut_m3, rec.fill_m3).to_string(),
        active,
    }
}

pub async fn create_studio_toposurface(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateToposurfaceRequest>,
) -> Result<(StatusCode, Json<CreateToposurfaceResponse>), (StatusCode, String)> {
    let principal = require_studio_role(&state, &headers, Role::Editor)?;
    let resp = create_studio_toposurface_inner(&state, &principal.user, req).await?;
    Ok((StatusCode::CREATED, Json(resp)))
}

pub(crate) async fn create_studio_toposurface_inner(
    state: &StudioState,
    actor: &str,
    req: CreateToposurfaceRequest,
) -> Result<CreateToposurfaceResponse, (StatusCode, String)> {
    let name = validate_name("name", &req.name)?;
    if req.points_m.len() < MIN_TOPO_POINTS || req.points_m.len() > MAX_TOPO_POINTS_API {
        return Err((StatusCode::BAD_REQUEST, format!("points_m must contain {MIN_TOPO_POINTS}..={MAX_TOPO_POINTS_API} 3D points")));
    }
    for p in &req.points_m {
        if !p[0].is_finite()
            || !p[1].is_finite()
            || !p[2].is_finite()
            || p[0].abs() > MAX_TOPO_COORD_M
            || p[1].abs() > MAX_TOPO_COORD_M
            || p[2].abs() > MAX_TOPO_COORD_M
        {
            return Err((StatusCode::BAD_REQUEST, format!("all toposurface coordinates must be finite within ±{MAX_TOPO_COORD_M:.0} m")));
        }
    }

    // Check Architecture workset lease BEFORE acquiring writer/history/catalog write locks (synchronous SQLite).
    ensure_workset_not_locked_by_other(state, actor, "Architecture")?;

    let mut w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let active_topo_ids: BTreeSet<u32> = w.toposurfaces.iter().map(|t| t.id).collect();
    if cat.toposurfaces.len() >= MAX_TOTAL_TOPOSURFACE_RECORDS {
        let inactive: Vec<u32> =
            cat.toposurfaces.iter().filter(|(_, r)| !active_topo_ids.contains(&r.toposurface_id)).map(|(k, _)| *k).collect();
        for k in inactive {
            cat.toposurfaces.remove(&k);
            if cat.toposurfaces.len() < MAX_TOTAL_TOPOSURFACE_RECORDS {
                break;
            }
        }
    }
    let active_count = cat.toposurfaces.values().filter(|r| active_topo_ids.contains(&r.toposurface_id)).count();
    if active_count >= MAX_STUDIO_TOPOSURFACES {
        return Err((StatusCode::BAD_REQUEST, format!("toposurface cap reached (max {MAX_STUDIO_TOPOSURFACES})")));
    }
    let name_key = name.to_ascii_uppercase();
    if cat.toposurfaces.values().any(|r| active_topo_ids.contains(&r.toposurface_id) && r.name.to_ascii_uppercase() == name_key) {
        return Err((StatusCode::CONFLICT, format!("active toposurface '{name}' already exists")));
    }
    if w.toposurfaces.len().saturating_add(1) > MAX_WRITER_TOPOSURFACES {
        return Err((StatusCode::BAD_REQUEST, "writer toposurface capacity reached".to_string()));
    }

    let next_rec_id = cat
        .toposurfaces
        .keys()
        .next_back()
        .copied()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::CONFLICT, "toposurface record ID space exhausted".to_string()))?;
    let topo_id = alloc_next_writer_id(&w)?;

    let spec = ToposurfaceSpec {
        id: topo_id,
        name: name.clone(),
        points_m: req.points_m,
        triangles: req.triangles.unwrap_or_default(),
        material_id: None,
        partition_id: None,
    };

    // Validate, triangulate & compute geometry BEFORE mutating RvtWriter
    spec.validate().map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid toposurface: {e}")))?;
    let tris = spec.compute_triangles().map_err(|e| (StatusCode::BAD_REQUEST, format!("toposurface triangulation failed: {e}")))?;
    let projected_area_m2 =
        spec.projected_area_m2().map_err(|e| (StatusCode::BAD_REQUEST, format!("toposurface projected area failed: {e}")))?;
    let surface_area_m2 = spec.surface_area_m2().map_err(|e| (StatusCode::BAD_REQUEST, format!("toposurface surface area failed: {e}")))?;
    spec.bounds_ft().map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid toposurface bounds: {e}")))?;

    let mut min_z = f64::INFINITY;
    let mut max_z = f64::NEG_INFINITY;
    for p in &spec.points_m {
        min_z = min_z.min(p[2]);
        max_z = max_z.max(p[2]);
    }

    let added_phase = ElementPhaseSpec { element_id: topo_id, created_phase_id: DEFAULT_PHASE_ID, demolished_phase_id: None };
    let record = StudioToposurfaceRecord {
        id: next_rec_id,
        toposurface_id: topo_id,
        name: name.clone(),
        point_count: spec.points_m.len(),
        triangle_count: tris.len(),
        min_elevation_m: min_z,
        max_elevation_m: max_z,
        projected_area_m2,
        surface_area_m2,
    };

    w.add_toposurface(spec.clone());
    w.element_phases.push(added_phase);
    cat.toposurfaces.insert(record.id, record.clone());
    let summary = summarize_topo(&record, true);

    hist.push_undo(StudioCommand::ToposurfaceCreated { record, spec, added_phase });
    let (undo_depth, redo_depth) = (hist.undo_stack.len(), hist.redo_stack.len());
    drop(cat);
    drop(hist);
    drop(w);

    state.emit_studio_event(
        "toposurface_created",
        actor,
        Some(topo_id),
        Some(format!(
            "toposurface '{name}' ({} pts, {} tris, {:.1} m2)",
            summary.point_count, summary.triangle_count, summary.projected_area_m2
        )),
    );

    Ok(CreateToposurfaceResponse { toposurface: summary, undo_depth, redo_depth })
}

pub async fn create_studio_building_pad(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateBuildingPadRequest>,
) -> Result<(StatusCode, Json<CreateBuildingPadResponse>), (StatusCode, String)> {
    let principal = require_studio_role(&state, &headers, Role::Editor)?;
    let resp = create_studio_building_pad_inner(&state, &principal.user, req).await?;
    Ok((StatusCode::CREATED, Json(resp)))
}

pub(crate) async fn create_studio_building_pad_inner(
    state: &StudioState,
    actor: &str,
    req: CreateBuildingPadRequest,
) -> Result<CreateBuildingPadResponse, (StatusCode, String)> {
    let name = validate_name("name", &req.name)?;
    let elevation_offset_m = req.elevation_offset_m.unwrap_or(0.0);
    let thickness_m = req.thickness_m.unwrap_or(0.30);

    if !elevation_offset_m.is_finite() || elevation_offset_m.abs() > MAX_PAD_OFFSET_M {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("elevation_offset_m must be finite in [-{MAX_PAD_OFFSET_M:.0}, {MAX_PAD_OFFSET_M:.0}] m"),
        ));
    }
    if !thickness_m.is_finite() || !(MIN_PAD_THICKNESS_M..=MAX_PAD_THICKNESS_M).contains(&thickness_m) {
        return Err((StatusCode::BAD_REQUEST, format!("thickness_m must be finite in [{MIN_PAD_THICKNESS_M}, {MAX_PAD_THICKNESS_M}] m")));
    }
    if req.boundary_xy_m.len() < MIN_PAD_VERTICES || req.boundary_xy_m.len() > MAX_PAD_VERTICES_API {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("boundary_xy_m must contain {MIN_PAD_VERTICES}..={MAX_PAD_VERTICES_API} XY vertices"),
        ));
    }
    for p in &req.boundary_xy_m {
        if !p[0].is_finite() || !p[1].is_finite() || p[0].abs() > MAX_TOPO_COORD_M || p[1].abs() > MAX_TOPO_COORD_M {
            return Err((StatusCode::BAD_REQUEST, format!("all pad boundary coordinates must be finite within ±{MAX_TOPO_COORD_M:.0} m")));
        }
    }

    // Check Architecture workset lease BEFORE acquiring writer/history/catalog write locks (synchronous SQLite).
    ensure_workset_not_locked_by_other(state, actor, "Architecture")?;

    let mut w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let topo = w
        .toposurfaces
        .iter()
        .find(|t| t.id == req.toposurface_id)
        .cloned()
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("toposurface_id {} not found", req.toposurface_id)))?;

    let level = if let Some(lid) = req.level_id {
        w.levels.iter().find(|l| l.id == lid).cloned().ok_or_else(|| (StatusCode::NOT_FOUND, format!("level_id {lid} not found")))?
    } else {
        w.levels
            .iter()
            .min_by(|a, b| a.elevation_feet.total_cmp(&b.elevation_feet).then_with(|| a.id.cmp(&b.id)))
            .cloned()
            .ok_or_else(|| (StatusCode::BAD_REQUEST, "no levels exist in project for building pad".to_string()))?
    };
    let level_elev_m = level.elevation_feet * METERS_PER_FOOT;

    let active_pad_ids: BTreeSet<u32> = w.building_pads.iter().map(|p| p.id).collect();
    let active_topo_ids: BTreeSet<u32> = w.toposurfaces.iter().map(|t| t.id).collect();
    let is_pad_active = |r: &StudioBuildingPadRecord| active_pad_ids.contains(&r.pad_id) && active_topo_ids.contains(&r.toposurface_id);

    if cat.building_pads.len() >= MAX_TOTAL_BUILDING_PAD_RECORDS {
        let inactive: Vec<u32> = cat.building_pads.iter().filter(|(_, r)| !is_pad_active(r)).map(|(k, _)| *k).collect();
        for k in inactive {
            cat.building_pads.remove(&k);
            if cat.building_pads.len() < MAX_TOTAL_BUILDING_PAD_RECORDS {
                break;
            }
        }
    }
    let active_count = cat.building_pads.values().filter(|r| is_pad_active(r)).count();
    if active_count >= MAX_STUDIO_BUILDING_PADS {
        return Err((StatusCode::BAD_REQUEST, format!("building pad cap reached (max {MAX_STUDIO_BUILDING_PADS})")));
    }
    let name_key = name.to_ascii_uppercase();
    if cat.building_pads.values().any(|r| is_pad_active(r) && r.name.to_ascii_uppercase() == name_key) {
        return Err((StatusCode::CONFLICT, format!("active building pad '{name}' already exists")));
    }
    if w.building_pads.len().saturating_add(1) > MAX_WRITER_BUILDING_PADS {
        return Err((StatusCode::BAD_REQUEST, "writer building pad capacity reached".to_string()));
    }

    let next_rec_id = cat
        .building_pads
        .keys()
        .next_back()
        .copied()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::CONFLICT, "building pad record ID space exhausted".to_string()))?;
    let pad_id = alloc_next_writer_id(&w)?;

    let spec = BuildingPadSpec {
        id: pad_id,
        name: name.clone(),
        toposurface_id: topo.id,
        level_id: level.id,
        elevation_offset_m,
        thickness_m,
        boundary_xy_m: req.boundary_xy_m,
        material_id: None,
        partition_id: None,
    };

    // Validate pad polygon, bounds, hull overlap, and earthworks cut/fill BEFORE mutating RvtWriter
    spec.validate().map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid building pad: {e}")))?;
    spec.bounds_ft(level_elev_m).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid building pad bounds: {e}")))?;

    let tris = topo.compute_triangles().map_err(|e| (StatusCode::BAD_REQUEST, format!("toposurface triangulation failed: {e}")))?;
    let n_pts = spec.boundary_xy_m.len() as f64;
    let cx = spec.boundary_xy_m.iter().map(|p| p[0]).sum::<f64>() / n_pts;
    let cy = spec.boundary_xy_m.iter().map(|p| p[1]).sum::<f64>() / n_pts;
    let overlaps_hull = topo.sample_elevation_with_tris(&tris, cx, cy).is_some()
        || spec.boundary_xy_m.iter().any(|p| topo.sample_elevation_with_tris(&tris, p[0], p[1]).is_some());
    if !overlaps_hull {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("building pad '{name}' boundary does not overlap toposurface #{} TIN hull", topo.id),
        ));
    }

    let (cut_m3, fill_m3) = compute_pad_cut_fill_m3(&topo, &spec, level_elev_m)
        .map_err(|e| (StatusCode::BAD_REQUEST, format!("cut/fill computation failed: {e}")))?;
    let area_m2 = spec.area_m2();
    let pad_top_z_m = level_elev_m + elevation_offset_m;
    let pad_underside_z_m = pad_top_z_m - thickness_m;

    let added_phase = ElementPhaseSpec { element_id: pad_id, created_phase_id: DEFAULT_PHASE_ID, demolished_phase_id: None };
    let record = StudioBuildingPadRecord {
        id: next_rec_id,
        pad_id,
        name: name.clone(),
        toposurface_id: topo.id,
        level_id: level.id,
        elevation_offset_m,
        thickness_m,
        pad_top_z_m,
        pad_underside_z_m,
        area_m2,
        cut_m3,
        fill_m3,
    };

    w.add_building_pad(spec.clone());
    w.element_phases.push(added_phase);
    cat.building_pads.insert(record.id, record.clone());
    let summary = summarize_pad(&record, true);

    hist.push_undo(StudioCommand::BuildingPadCreated { record, spec, added_phase });
    let (undo_depth, redo_depth) = (hist.undo_stack.len(), hist.redo_stack.len());
    drop(cat);
    drop(hist);
    drop(w);

    state.emit_studio_event(
        "building_pad_created",
        actor,
        Some(pad_id),
        Some(format!("building pad '{name}' (cut {:.1} m3, fill {:.1} m3)", summary.cut_m3, summary.fill_m3)),
    );

    Ok(CreateBuildingPadResponse { pad: summary, undo_depth, redo_depth })
}

pub async fn get_studio_site_schedule(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<SiteScheduleResponse>, (StatusCode, String)> {
    let _principal = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(get_studio_site_schedule_inner(&state)?))
}

pub(crate) fn get_studio_site_schedule_inner(state: &StudioState) -> Result<SiteScheduleResponse, (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let active_topo_ids: BTreeSet<u32> = w.toposurfaces.iter().map(|t| t.id).collect();
    let active_pad_ids: BTreeSet<u32> = w.building_pads.iter().map(|p| p.id).collect();
    let _topo_map: BTreeMap<u32, &ToposurfaceSpec> = w.toposurfaces.iter().map(|t| (t.id, t)).collect();

    let mut toposurfaces = Vec::with_capacity(cat.toposurfaces.len());
    let mut active_toposurfaces = 0usize;
    let mut total_site_projected_area_m2 = 0.0_f64;
    let mut total_site_surface_area_m2 = 0.0_f64;

    for rec in cat.toposurfaces.values() {
        let active = active_topo_ids.contains(&rec.toposurface_id);
        let sum = summarize_topo(rec, active);
        if active {
            active_toposurfaces += 1;
            total_site_projected_area_m2 += rec.projected_area_m2;
            total_site_surface_area_m2 += rec.surface_area_m2;
        }
        toposurfaces.push(sum);
    }

    let mut building_pads = Vec::with_capacity(cat.building_pads.len());
    let mut active_building_pads = 0usize;
    let mut total_pad_area_m2 = 0.0_f64;
    let mut total_cut_m3 = 0.0_f64;
    let mut total_fill_m3 = 0.0_f64;

    for rec in cat.building_pads.values() {
        let active = active_pad_ids.contains(&rec.pad_id) && active_topo_ids.contains(&rec.toposurface_id);
        let sum = summarize_pad(rec, active);
        if active {
            active_building_pads += 1;
            total_pad_area_m2 += rec.area_m2;
            total_cut_m3 += rec.cut_m3;
            total_fill_m3 += rec.fill_m3;
        }
        building_pads.push(sum);
    }

    let net_earthwork_m3 = total_cut_m3 - total_fill_m3;
    Ok(SiteScheduleResponse {
        total_toposurfaces: toposurfaces.len(),
        active_toposurfaces,
        total_building_pads: building_pads.len(),
        active_building_pads,
        total_site_projected_area_m2: round2(total_site_projected_area_m2),
        total_site_surface_area_m2: round2(total_site_surface_area_m2),
        total_pad_area_m2: round2(total_pad_area_m2),
        total_cut_m3: round2(total_cut_m3),
        total_fill_m3: round2(total_fill_m3),
        net_earthwork_m3: round2(net_earthwork_m3),
        overall_balance_status: balance_status(total_cut_m3, total_fill_m3).to_string(),
        toposurfaces,
        building_pads,
    })
}
