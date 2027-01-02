//! Phase 15 — Multi-Story Structural Framing Bay Generator (Columns + Beams + Floor Slabs +
//! Pad Foundations), Span-to-Depth Serviceability Check, Live Structural Framing Schedule Takeoff,
//! and Native IFC4 `IFCCOLUMN` / `IFCBEAM` / `IFCSLAB(.FLOOR.)` / `IFCFOOTING(.PAD_FOOTING.)`.

use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode},
};
use revcraft_cloud_workshare::Role;
use revcraft_rvt_writer::{BeamSpec, CategoryId, ColumnSpec, ElementPhaseSpec, ElementSpec, FeetBox, FoundationSpec};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use crate::{
    DEFAULT_PHASE_ID, MAX_COORD_M, MAX_STUDIO_ELEMENTS, StudioCommand, StudioState, ensure_workset_not_locked_by_other, ft_to_m, m_to_ft,
    phase5::{StudioElementMetadata, StudioFramingBayRecord},
    require_studio_role,
};

pub const MAX_STUDIO_FRAMING_BAYS: usize = 32;
pub const MAX_FRAMING_BAYS_PER_AXIS: usize = 12;
pub const MAX_FRAMING_STORIES: usize = 12;
pub const DEFAULT_STORY_HEIGHT_M: f64 = 3.6;
pub const DEFAULT_COLUMN_WIDTH_M: f64 = 0.45;
pub const DEFAULT_COLUMN_DEPTH_M: f64 = 0.45;
pub const DEFAULT_BEAM_WIDTH_M: f64 = 0.30;
pub const DEFAULT_BEAM_DEPTH_M: f64 = 0.55;
pub const DEFAULT_SLAB_THICKNESS_M: f64 = 0.22;
pub const DEFAULT_FOOTING_SIZE_M: f64 = 1.80;
pub const DEFAULT_FOOTING_THICKNESS_M: f64 = 0.55;
const MAX_LABEL_LEN: usize = 64;
const CONCRETE_DENSITY_T_PER_M3: f64 = 2.4;
const MAX_BEAM_SPAN_TO_DEPTH_RATIO: f64 = 20.0;

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateFramingBayRequest {
    #[serde(default)]
    pub base_level_id: Option<u32>,
    pub origin_m: [f64; 2],
    pub bays_x: usize,
    pub bays_y: usize,
    pub bay_spacing_x_m: f64,
    pub bay_spacing_y_m: f64,
    #[serde(default)]
    pub story_count: Option<usize>,
    #[serde(default)]
    pub story_height_m: Option<f64>,
    #[serde(default)]
    pub column_width_m: Option<f64>,
    #[serde(default)]
    pub column_depth_m: Option<f64>,
    #[serde(default)]
    pub beam_width_m: Option<f64>,
    #[serde(default)]
    pub beam_depth_m: Option<f64>,
    #[serde(default)]
    pub slab_thickness_m: Option<f64>,
    #[serde(default)]
    pub include_slabs: Option<bool>,
    #[serde(default)]
    pub include_foundations: Option<bool>,
    #[serde(default)]
    pub footing_size_m: Option<f64>,
    #[serde(default)]
    pub footing_thickness_m: Option<f64>,
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FramingBayScheduleRowDto {
    pub id: u32,
    pub mark: String,
    pub name: String,
    pub level_id: u32,
    pub level_name: String,
    pub origin_m: [f64; 2],
    pub bays_x: usize,
    pub bays_y: usize,
    pub bay_spacing_x_m: f64,
    pub bay_spacing_y_m: f64,
    pub story_count: usize,
    pub story_height_m: f64,
    pub max_span_m: f64,
    pub span_to_depth_ratio: f64,
    pub serviceability_ok: bool,
    pub warnings: Vec<String>,
    pub active_column_count: usize,
    pub active_beam_count: usize,
    pub active_slab_count: usize,
    pub active_foundation_count: usize,
    pub total_column_length_m: f64,
    pub total_beam_length_m: f64,
    pub total_slab_area_m2: f64,
    pub total_concrete_volume_m3: f64,
    pub estimated_concrete_mass_t: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioFramingBayResponse {
    pub framing_bay: FramingBayScheduleRowDto,
    pub column_ids: Vec<u32>,
    pub beam_ids: Vec<u32>,
    pub slab_ids: Vec<u32>,
    pub foundation_ids: Vec<u32>,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioFramingScheduleResponse {
    pub framing_bays: Vec<FramingBayScheduleRowDto>,
    pub total_framing_bays: usize,
    pub total_columns: usize,
    pub total_beams: usize,
    pub total_slabs: usize,
    pub total_foundations: usize,
    pub total_column_length_m: f64,
    pub total_beam_length_m: f64,
    pub total_slab_area_m2: f64,
    pub total_concrete_volume_m3: f64,
    pub estimated_concrete_mass_t: f64,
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

fn bbox_dims_m(el: &ElementSpec) -> (f64, f64, f64) {
    (
        ft_to_m((el.bbox.max[0] - el.bbox.min[0]).max(0.0)),
        ft_to_m((el.bbox.max[1] - el.bbox.min[1]).max(0.0)),
        ft_to_m((el.bbox.max[2] - el.bbox.min[2]).max(0.0)),
    )
}

fn check_box_bounds_m(min_m: [f64; 3], max_m: [f64; 3], label: &str) -> Result<(), (StatusCode, String)> {
    for &c in min_m.iter().chain(max_m.iter()) {
        if !c.is_finite() || c.abs() > MAX_COORD_M {
            return Err((StatusCode::BAD_REQUEST, format!("generated {label} exceeds +/-{MAX_COORD_M} m studio coordinate bound")));
        }
    }
    Ok(())
}

fn build_framing_schedule_row(rec: &StudioFramingBayRecord, elem_map: &BTreeMap<u32, &ElementSpec>) -> FramingBayScheduleRowDto {
    let mut active_column_count = 0usize;
    let mut total_column_length_m = 0.0_f64;
    let mut total_concrete_volume_m3 = 0.0_f64;
    for id in &rec.column_ids {
        if let Some(el) = elem_map.get(id) {
            let (dx, dy, dz) = bbox_dims_m(el);
            active_column_count += 1;
            total_column_length_m += dz;
            total_concrete_volume_m3 += dx * dy * dz;
        }
    }

    let mut active_beam_count = 0usize;
    let mut total_beam_length_m = 0.0_f64;
    for id in &rec.beam_ids {
        if let Some(el) = elem_map.get(id) {
            let (dx, dy, dz) = bbox_dims_m(el);
            active_beam_count += 1;
            total_beam_length_m += dx.max(dy);
            total_concrete_volume_m3 += dx * dy * dz;
        }
    }

    let mut active_slab_count = 0usize;
    let mut total_slab_area_m2 = 0.0_f64;
    for id in &rec.slab_ids {
        if let Some(el) = elem_map.get(id) {
            let (dx, dy, dz) = bbox_dims_m(el);
            active_slab_count += 1;
            total_slab_area_m2 += dx * dy;
            total_concrete_volume_m3 += dx * dy * dz;
        }
    }

    let mut active_foundation_count = 0usize;
    for id in &rec.foundation_ids {
        if let Some(el) = elem_map.get(id) {
            let (dx, dy, dz) = bbox_dims_m(el);
            active_foundation_count += 1;
            total_concrete_volume_m3 += dx * dy * dz;
        }
    }

    let estimated_concrete_mass_t = total_concrete_volume_m3 * CONCRETE_DENSITY_T_PER_M3;
    FramingBayScheduleRowDto {
        id: rec.id,
        mark: rec.mark.clone(),
        name: rec.name.clone(),
        level_id: rec.level_id,
        level_name: rec.level_name.clone(),
        origin_m: [round4(rec.origin_m[0]), round4(rec.origin_m[1])],
        bays_x: rec.bays_x,
        bays_y: rec.bays_y,
        bay_spacing_x_m: round4(rec.bay_spacing_x_m),
        bay_spacing_y_m: round4(rec.bay_spacing_y_m),
        story_count: rec.story_count,
        story_height_m: round4(rec.story_height_m),
        max_span_m: round4(rec.max_span_m),
        span_to_depth_ratio: round4(rec.span_to_depth_ratio),
        serviceability_ok: rec.serviceability_ok,
        warnings: rec.warnings.clone(),
        active_column_count,
        active_beam_count,
        active_slab_count,
        active_foundation_count,
        total_column_length_m: round4(total_column_length_m),
        total_beam_length_m: round4(total_beam_length_m),
        total_slab_area_m2: round4(total_slab_area_m2),
        total_concrete_volume_m3: round4(total_concrete_volume_m3),
        estimated_concrete_mass_t: round4(estimated_concrete_mass_t),
    }
}

/// `POST /api/studio/structural/framing-bays` (`Editor+`) — atomically authors a multi-story
/// structural framing bay grid (Structural Columns, Framing Beams, Floor Slabs, and Pad Footings)
/// with native IFC4 export, live workset lease enforcement, and 1-step Undo/Redo.
pub(crate) async fn create_studio_framing_bay(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateFramingBayRequest>,
) -> Result<(StatusCode, Json<StudioFramingBayResponse>), (StatusCode, String)> {
    let principal = require_studio_role(&state, &headers, Role::Editor)?;
    let resp = create_studio_framing_bay_inner(&state, &principal.user, req).await?;
    Ok((StatusCode::CREATED, Json(resp)))
}

pub(crate) async fn create_studio_framing_bay_inner(
    state: &StudioState,
    actor: &str,
    req: CreateFramingBayRequest,
) -> Result<StudioFramingBayResponse, (StatusCode, String)> {
    let story_count = req.story_count.unwrap_or(1);
    let story_height_m = req.story_height_m.unwrap_or(DEFAULT_STORY_HEIGHT_M);
    let column_width_m = req.column_width_m.unwrap_or(DEFAULT_COLUMN_WIDTH_M);
    let column_depth_m = req.column_depth_m.unwrap_or(DEFAULT_COLUMN_DEPTH_M);
    let beam_width_m = req.beam_width_m.unwrap_or(DEFAULT_BEAM_WIDTH_M);
    let beam_depth_m = req.beam_depth_m.unwrap_or(DEFAULT_BEAM_DEPTH_M);
    let slab_thickness_m = req.slab_thickness_m.unwrap_or(DEFAULT_SLAB_THICKNESS_M);
    let include_slabs = req.include_slabs.unwrap_or(true);
    let include_foundations = req.include_foundations.unwrap_or(true);
    let footing_size_m = req.footing_size_m.unwrap_or(DEFAULT_FOOTING_SIZE_M);
    let footing_thickness_m = req.footing_thickness_m.unwrap_or(DEFAULT_FOOTING_THICKNESS_M);

    if req.bays_x == 0 || req.bays_x > MAX_FRAMING_BAYS_PER_AXIS {
        return Err((StatusCode::BAD_REQUEST, format!("bays_x must be in 1..={MAX_FRAMING_BAYS_PER_AXIS}")));
    }
    if req.bays_y == 0 || req.bays_y > MAX_FRAMING_BAYS_PER_AXIS {
        return Err((StatusCode::BAD_REQUEST, format!("bays_y must be in 1..={MAX_FRAMING_BAYS_PER_AXIS}")));
    }
    if story_count == 0 || story_count > MAX_FRAMING_STORIES {
        return Err((StatusCode::BAD_REQUEST, format!("story_count must be in 1..={MAX_FRAMING_STORIES}")));
    }

    for (field, val) in [
        ("origin_m[0]", req.origin_m[0]),
        ("origin_m[1]", req.origin_m[1]),
        ("bay_spacing_x_m", req.bay_spacing_x_m),
        ("bay_spacing_y_m", req.bay_spacing_y_m),
        ("story_height_m", story_height_m),
        ("column_width_m", column_width_m),
        ("column_depth_m", column_depth_m),
        ("beam_width_m", beam_width_m),
        ("beam_depth_m", beam_depth_m),
        ("slab_thickness_m", slab_thickness_m),
        ("footing_size_m", footing_size_m),
        ("footing_thickness_m", footing_thickness_m),
    ] {
        if !val.is_finite() {
            return Err((StatusCode::BAD_REQUEST, format!("{field} must be finite")));
        }
    }
    if req.origin_m[0].abs() > MAX_COORD_M || req.origin_m[1].abs() > MAX_COORD_M {
        return Err((StatusCode::BAD_REQUEST, format!("origin_m exceeds +/-{MAX_COORD_M} m studio coordinate bound")));
    }
    if !(2.0..=24.0).contains(&req.bay_spacing_x_m) || !(2.0..=24.0).contains(&req.bay_spacing_y_m) {
        return Err((StatusCode::BAD_REQUEST, "bay_spacing_x_m and bay_spacing_y_m must be in [2.0, 24.0] m".to_string()));
    }
    if !(2.4..=12.0).contains(&story_height_m) {
        return Err((StatusCode::BAD_REQUEST, "story_height_m must be in [2.4, 12.0] m".to_string()));
    }
    if !(0.15..=2.0).contains(&column_width_m) || !(0.15..=2.0).contains(&column_depth_m) {
        return Err((StatusCode::BAD_REQUEST, "column_width_m and column_depth_m must be in [0.15, 2.0] m".to_string()));
    }
    if !(0.10..=1.5).contains(&beam_width_m) || !(0.15..=2.0).contains(&beam_depth_m) {
        return Err((StatusCode::BAD_REQUEST, "beam_width_m must be in [0.10, 1.5] m and beam_depth_m in [0.15, 2.0] m".to_string()));
    }
    if !(0.08..=1.0).contains(&slab_thickness_m) {
        return Err((StatusCode::BAD_REQUEST, "slab_thickness_m must be in [0.08, 1.0] m".to_string()));
    }
    if !(0.6..=6.0).contains(&footing_size_m) || !(0.2..=2.0).contains(&footing_thickness_m) {
        return Err((
            StatusCode::BAD_REQUEST,
            "footing_size_m must be in [0.6, 6.0] m and footing_thickness_m in [0.2, 2.0] m".to_string(),
        ));
    }
    if beam_depth_m + (if include_slabs { slab_thickness_m } else { 0.0 }) >= story_height_m - 0.5 {
        return Err((StatusCode::BAD_REQUEST, "story_height_m must leave at least 0.5 m clear headroom below beams and slabs".to_string()));
    }
    if req.bay_spacing_x_m <= column_width_m + 0.25 || req.bay_spacing_y_m <= column_depth_m + 0.25 {
        return Err((
            StatusCode::BAD_REQUEST,
            "bay_spacing_x_m and bay_spacing_y_m must exceed column dimensions by at least 0.25 m clear span".to_string(),
        ));
    }

    let mut w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    // Check workset leases inside canonical write lock: Structure always, Architecture if Floor slabs are authored.
    ensure_workset_not_locked_by_other(state, actor, "Structure")?;
    if include_slabs {
        ensure_workset_not_locked_by_other(state, actor, "Architecture")?;
    }

    if cat.framing_bays.len() >= MAX_STUDIO_FRAMING_BAYS {
        return Err((StatusCode::BAD_REQUEST, format!("framing bay cap reached (max {MAX_STUDIO_FRAMING_BAYS})")));
    }

    let base_level = if let Some(lid) = req.base_level_id {
        w.levels.iter().find(|l| l.id == lid).cloned().ok_or_else(|| (StatusCode::NOT_FOUND, format!("base_level_id {lid} not found")))?
    } else {
        w.levels
            .iter()
            .min_by(|a, b| a.elevation_feet.total_cmp(&b.elevation_feet).then_with(|| a.id.cmp(&b.id)))
            .cloned()
            .ok_or_else(|| (StatusCode::BAD_REQUEST, "no levels exist in project; create a level first".to_string()))?
    };

    let base_z_m = ft_to_m(base_level.elevation_feet);
    let next_rec_id = cat
        .framing_bays
        .keys()
        .next_back()
        .copied()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::CONFLICT, "framing bay ID space exhausted".to_string()))?;
    let mark = format!("SF-{next_rec_id:03}");
    let default_name = format!("Structural Frame {mark}");
    let name = validate_label("name", req.name.as_deref(), &default_name)?;

    // Allocate collision-free IDs across all writer namespaces.
    let mut next_id = w.max_used_id().max(2000);
    let mut alloc_id = || -> Result<u32, (StatusCode, String)> {
        next_id = next_id.checked_add(1).ok_or_else(|| (StatusCode::CONFLICT, "element ID space exhausted".to_string()))?;
        Ok(next_id)
    };

    let col_symbol_id = alloc_id()?;
    let col_type_name = format!("Concrete Column - {:.0}x{:.0}mm", column_width_m * 1000.0, column_depth_m * 1000.0);

    let nx = req.bays_x + 1;
    let ny = req.bays_y + 1;
    let mut column_specs = Vec::with_capacity(story_count * nx * ny);
    let mut beam_specs = Vec::with_capacity(story_count * (req.bays_x * ny + nx * req.bays_y));
    let mut slab_elements = Vec::with_capacity(if include_slabs { story_count } else { 0 });
    let mut foundation_specs = Vec::with_capacity(if include_foundations { nx * ny } else { 0 });

    // Optional base pad foundations at each grid column node
    if include_foundations {
        for ix in 0..nx {
            let cx = req.origin_m[0] + (ix as f64) * req.bay_spacing_x_m;
            for iy in 0..ny {
                let cy = req.origin_m[1] + (iy as f64) * req.bay_spacing_y_m;
                let half = 0.5 * footing_size_m;
                check_box_bounds_m([cx - half, cy - half, base_z_m - footing_thickness_m], [cx + half, cy + half, base_z_m], "footing")?;
                foundation_specs.push(FoundationSpec {
                    id: alloc_id()?,
                    level_id: base_level.id,
                    center_m: [cx, cy],
                    width_m: footing_size_m,
                    depth_m: footing_size_m,
                    thickness_m: footing_thickness_m,
                    top_z_m: base_z_m,
                });
            }
        }
    }

    let total_x_m = (req.bays_x as f64) * req.bay_spacing_x_m;
    let total_y_m = (req.bays_y as f64) * req.bay_spacing_y_m;
    let half_cw = 0.5 * column_width_m;
    let half_cd = 0.5 * column_depth_m;
    let half_bw = 0.5 * beam_width_m;

    let col_height_m = if include_slabs { story_height_m - slab_thickness_m } else { story_height_m };

    for s_idx in 0..story_count {
        let z0 = base_z_m + (s_idx as f64) * story_height_m;
        let z_top = z0 + story_height_m;
        let beam_top_z = if include_slabs { z_top - slab_thickness_m } else { z_top };

        // Columns at every (ix, iy) grid intersection (terminate cleanly at slab soffit to avoid double-counted concrete)
        for ix in 0..nx {
            let cx = req.origin_m[0] + (ix as f64) * req.bay_spacing_x_m;
            for iy in 0..ny {
                let cy = req.origin_m[1] + (iy as f64) * req.bay_spacing_y_m;
                check_box_bounds_m([cx - half_cw, cy - half_cd, z0], [cx + half_cw, cy + half_cd, z0 + col_height_m], "column")?;
                column_specs.push(ColumnSpec {
                    id: alloc_id()?,
                    structural: true,
                    base_level_id: base_level.id,
                    base_level_elevation_m: base_z_m,
                    top_level_id: None,
                    center_m: [cx, cy],
                    width_m: column_width_m,
                    depth_m: column_depth_m,
                    height_m: col_height_m,
                    base_offset_m: (s_idx as f64) * story_height_m,
                    symbol_id: Some(col_symbol_id),
                    type_name: Some(col_type_name.clone()),
                });
            }
        }

        // X-direction primary beams (clear face-to-face span between column faces -> zero column/beam overlap)
        for iy in 0..ny {
            let cy = req.origin_m[1] + (iy as f64) * req.bay_spacing_y_m;
            for ix in 0..req.bays_x {
                let x0 = req.origin_m[0] + (ix as f64) * req.bay_spacing_x_m + half_cw;
                let x1 = req.origin_m[0] + ((ix + 1) as f64) * req.bay_spacing_x_m - half_cw;
                check_box_bounds_m([x0, cy - half_bw, beam_top_z - beam_depth_m], [x1, cy + half_bw, beam_top_z], "beam")?;
                beam_specs.push(BeamSpec {
                    id: alloc_id()?,
                    level_id: base_level.id,
                    start_m: [x0, cy],
                    end_m: [x1, cy],
                    width_m: beam_width_m,
                    depth_m: beam_depth_m,
                    top_z_m: beam_top_z,
                });
            }
        }

        // Y-direction primary beams (clear face-to-face span between column faces -> zero column/beam overlap)
        for ix in 0..nx {
            let cx = req.origin_m[0] + (ix as f64) * req.bay_spacing_x_m;
            for iy in 0..req.bays_y {
                let y0 = req.origin_m[1] + (iy as f64) * req.bay_spacing_y_m + half_cd;
                let y1 = req.origin_m[1] + ((iy + 1) as f64) * req.bay_spacing_y_m - half_cd;
                check_box_bounds_m([cx - half_bw, y0, beam_top_z - beam_depth_m], [cx + half_bw, y1, beam_top_z], "beam")?;
                beam_specs.push(BeamSpec {
                    id: alloc_id()?,
                    level_id: base_level.id,
                    start_m: [cx, y0],
                    end_m: [cx, y1],
                    width_m: beam_width_m,
                    depth_m: beam_depth_m,
                    top_z_m: beam_top_z,
                });
            }
        }

        // Floor slab at top of story
        if include_slabs {
            let smin = [req.origin_m[0] - half_cw, req.origin_m[1] - half_cd, z_top - slab_thickness_m];
            let smax = [req.origin_m[0] + total_x_m + half_cw, req.origin_m[1] + total_y_m + half_cd, z_top];
            check_box_bounds_m(smin, smax, "floor slab")?;
            slab_elements.push(ElementSpec {
                id: alloc_id()?,
                category: CategoryId::Floor,
                placed: true,
                bbox: FeetBox {
                    min: [m_to_ft(smin[0]), m_to_ft(smin[1]), m_to_ft(smin[2])],
                    max: [m_to_ft(smax[0]), m_to_ft(smax[1]), m_to_ft(smax[2])],
                },
                refs: vec![u64::from(base_level.id)],
            });
        }
    }

    // Validate all specs BEFORE mutating RvtWriter.
    for cspec in &column_specs {
        cspec.validate_and_boxes().map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid column geometry: {e}")))?;
    }
    for bspec in &beam_specs {
        bspec.validate_and_box().map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid beam geometry: {e}")))?;
    }
    for fspec in &foundation_specs {
        fspec.validate_and_box().map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid foundation geometry: {e}")))?;
    }

    // Reserve 1 slot for the shared unplaced column FamilySymbol element plus all placed elements.
    let new_element_count = 1usize
        .saturating_add(column_specs.len())
        .saturating_add(beam_specs.len())
        .saturating_add(slab_elements.len())
        .saturating_add(foundation_specs.len());
    if w.elements.len().saturating_add(new_element_count) > MAX_STUDIO_ELEMENTS {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("creating framing bay ({new_element_count} elements) would exceed studio cap (max {MAX_STUDIO_ELEMENTS})"),
        ));
    }

    let column_ids: Vec<u32> = column_specs.iter().map(|c| c.id).collect();
    let beam_ids: Vec<u32> = beam_specs.iter().map(|b| b.id).collect();
    let slab_ids: Vec<u32> = slab_elements.iter().map(|s| s.id).collect();
    let foundation_ids: Vec<u32> = foundation_specs.iter().map(|f| f.id).collect();

    let pre_elem_len = w.elements.len();
    let pre_sym_len = w.symbol_names.len();
    let pre_lref_len = w.required_level_refs.len();

    let write_res: Result<(), (StatusCode, String)> = (|| {
        for cspec in column_specs {
            w.add_column(cspec).map_err(|e| (StatusCode::BAD_REQUEST, format!("failed to add column: {e}")))?;
        }
        for bspec in beam_specs {
            w.add_beam(bspec).map_err(|e| (StatusCode::BAD_REQUEST, format!("failed to add beam: {e}")))?;
        }
        for fspec in foundation_specs {
            w.add_foundation(fspec).map_err(|e| (StatusCode::BAD_REQUEST, format!("failed to add foundation: {e}")))?;
        }
        for slab in slab_elements {
            w.add_element(slab);
        }
        Ok(())
    })();
    if let Err(err) = write_res {
        w.elements.truncate(pre_elem_len);
        w.symbol_names.truncate(pre_sym_len);
        w.required_level_refs.truncate(pre_lref_len);
        return Err(err);
    }

    let added_elements: Vec<ElementSpec> = w.elements[pre_elem_len..].to_vec();
    let added_symbol_names = w.symbol_names[pre_sym_len..].to_vec();
    let added_level_refs = w.required_level_refs[pre_lref_len..].to_vec();

    let placed_ids: Vec<(u32, String, String)> = column_ids
        .iter()
        .enumerate()
        .map(|(i, &id)| (id, format!("{mark}-C{:02}", i + 1), format!("{name} Column {}", i + 1)))
        .chain(beam_ids.iter().enumerate().map(|(i, &id)| (id, format!("{mark}-B{:02}", i + 1), format!("{name} Beam {}", i + 1))))
        .chain(slab_ids.iter().enumerate().map(|(i, &id)| (id, format!("{mark}-S{:02}", i + 1), format!("{name} Slab {}", i + 1))))
        .chain(foundation_ids.iter().enumerate().map(|(i, &id)| (id, format!("{mark}-F{:02}", i + 1), format!("{name} Footing {}", i + 1))))
        .collect();

    let mut added_phases = Vec::with_capacity(placed_ids.len());
    let mut added_meta = Vec::with_capacity(placed_ids.len());
    for (eid, emark, ecomment) in placed_ids {
        let ep = ElementPhaseSpec { element_id: eid, created_phase_id: DEFAULT_PHASE_ID, demolished_phase_id: None };
        let meta = StudioElementMetadata {
            type_id: None,
            mark: emark,
            level_name: base_level.name.clone(),
            comments: ecomment,
            unit_cost_override_usd: None,
            yaw_rad: None,
            host_wall_id: None,
        };
        w.element_phases.push(ep);
        cat.element_meta.insert(eid, meta.clone());
        added_phases.push(ep);
        added_meta.push((eid, meta));
    }

    let max_span_m = req.bay_spacing_x_m.max(req.bay_spacing_y_m);
    let span_to_depth_ratio = max_span_m / beam_depth_m;
    let mut warnings = Vec::new();
    if span_to_depth_ratio > MAX_BEAM_SPAN_TO_DEPTH_RATIO + 1e-6 {
        warnings.push(format!(
            "beam span-to-depth ratio L/d = {span_to_depth_ratio:.1} exceeds {MAX_BEAM_SPAN_TO_DEPTH_RATIO:.0} serviceability guideline"
        ));
    }
    let serviceability_ok = warnings.is_empty();

    let record = StudioFramingBayRecord {
        id: next_rec_id,
        mark: mark.clone(),
        name: name.clone(),
        level_id: base_level.id,
        level_name: base_level.name.clone(),
        origin_m: req.origin_m,
        bays_x: req.bays_x,
        bays_y: req.bays_y,
        bay_spacing_x_m: req.bay_spacing_x_m,
        bay_spacing_y_m: req.bay_spacing_y_m,
        story_count,
        story_height_m,
        max_span_m,
        span_to_depth_ratio,
        serviceability_ok,
        warnings,
        column_ids: column_ids.clone(),
        beam_ids: beam_ids.clone(),
        slab_ids: slab_ids.clone(),
        foundation_ids: foundation_ids.clone(),
    };
    cat.framing_bays.insert(record.id, record.clone());

    let elem_map: BTreeMap<u32, &ElementSpec> = w.elements.iter().map(|e| (e.id, e)).collect();
    let row = build_framing_schedule_row(&record, &elem_map);

    hist.push_undo(StudioCommand::FramingBayCreated {
        record,
        added_elements,
        added_symbol_names,
        added_level_refs,
        added_phases,
        added_meta,
    });
    let (undo_depth, redo_depth) = (hist.undo_stack.len(), hist.redo_stack.len());
    drop(cat);
    drop(hist);
    drop(w);

    state.emit_studio_event(
        "framing_bay_created",
        actor,
        column_ids.first().copied(),
        Some(format!(
            "{mark} ({}x{} bays, {} stories: {} cols, {} beams, {} slabs, {} footings)",
            req.bays_x,
            req.bays_y,
            story_count,
            column_ids.len(),
            beam_ids.len(),
            slab_ids.len(),
            foundation_ids.len()
        )),
    );

    Ok(StudioFramingBayResponse { framing_bay: row, column_ids, beam_ids, slab_ids, foundation_ids, undo_depth, redo_depth })
}

/// `GET /api/studio/schedules/structural-framing` (`Viewer+`) — returns live structural framing
/// schedule takeoff reconciled against active scene elements (concrete volume, mass, member lengths).
pub(crate) async fn get_studio_framing_schedule(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<StudioFramingScheduleResponse>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(get_studio_framing_schedule_inner(&state)?))
}

pub(crate) fn get_studio_framing_schedule_inner(state: &StudioState) -> Result<StudioFramingScheduleResponse, (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let elem_map: BTreeMap<u32, &ElementSpec> = w.elements.iter().map(|e| (e.id, e)).collect();
    let mut rows = Vec::with_capacity(cat.framing_bays.len() + 1);
    let mut covered_ids = std::collections::BTreeSet::new();
    let mut total_columns = 0usize;
    let mut total_beams = 0usize;
    let mut total_slabs = 0usize;
    let mut total_foundations = 0usize;
    let mut total_column_length_m = 0.0_f64;
    let mut total_beam_length_m = 0.0_f64;
    let mut total_slab_area_m2 = 0.0_f64;
    let mut total_concrete_volume_m3 = 0.0_f64;

    for rec in cat.framing_bays.values() {
        covered_ids.extend(rec.column_ids.iter().copied());
        covered_ids.extend(rec.beam_ids.iter().copied());
        covered_ids.extend(rec.slab_ids.iter().copied());
        covered_ids.extend(rec.foundation_ids.iter().copied());
        let row = build_framing_schedule_row(rec, &elem_map);
        total_columns += row.active_column_count;
        total_beams += row.active_beam_count;
        total_slabs += row.active_slab_count;
        total_foundations += row.active_foundation_count;
        total_column_length_m += row.total_column_length_m;
        total_beam_length_m += row.total_beam_length_m;
        total_slab_area_m2 += row.total_slab_area_m2;
        total_concrete_volume_m3 += row.total_concrete_volume_m3;
        rows.push(row);
    }

    // Reconcile standalone active structural elements when no explicit framing bays are authored yet.
    if cat.framing_bays.is_empty() {
        let mut mod_cols = 0usize;
        let mut mod_beams = 0usize;
        let mut mod_slabs = 0usize;
        let mut mod_fnds = 0usize;
        let mut mod_col_len = 0.0_f64;
        let mut mod_beam_len = 0.0_f64;
        let mut mod_slab_area = 0.0_f64;
        let mut mod_vol = 0.0_f64;
        let mut max_span_m = 0.0_f64;
        let mut min_x = f64::INFINITY;
        let mut min_y = f64::INFINITY;

        for el in &w.elements {
            if !el.placed {
                continue;
            }
            let dx = ft_to_m((el.bbox.max[0] - el.bbox.min[0]).abs());
            let dy = ft_to_m((el.bbox.max[1] - el.bbox.min[1]).abs());
            let dz = ft_to_m((el.bbox.max[2] - el.bbox.min[2]).abs());
            let vol = dx * dy * dz;
            let area = dx * dy;
            if !dx.is_finite() || !dy.is_finite() || !dz.is_finite() || !vol.is_finite() || !area.is_finite() {
                continue;
            }
            match el.category {
                CategoryId::Column | CategoryId::StructuralColumn => {
                    mod_cols += 1;
                    mod_col_len += dz;
                    mod_vol += vol;
                    min_x = min_x.min(ft_to_m(el.bbox.min[0]));
                    min_y = min_y.min(ft_to_m(el.bbox.min[1]));
                }
                CategoryId::Beam => {
                    mod_beams += 1;
                    let span = dx.max(dy);
                    mod_beam_len += span;
                    max_span_m = max_span_m.max(span);
                    mod_vol += vol;
                    min_x = min_x.min(ft_to_m(el.bbox.min[0]));
                    min_y = min_y.min(ft_to_m(el.bbox.min[1]));
                }
                CategoryId::Floor => {
                    mod_slabs += 1;
                    mod_slab_area += area;
                    mod_vol += vol;
                    min_x = min_x.min(ft_to_m(el.bbox.min[0]));
                    min_y = min_y.min(ft_to_m(el.bbox.min[1]));
                }
                CategoryId::StructuralFoundation => {
                    mod_fnds += 1;
                    mod_vol += vol;
                    min_x = min_x.min(ft_to_m(el.bbox.min[0]));
                    min_y = min_y.min(ft_to_m(el.bbox.min[1]));
                }
                _ => {}
            }
        }

        if mod_cols + mod_beams + mod_fnds > 0 {
            let base_lvl = w.levels.first();
            let level_id = base_lvl.map_or(0, |l| l.id);
            let level_name = base_lvl.map_or_else(|| "Model".to_string(), |l| l.name.clone());
            let origin = [if min_x.is_finite() { round4(min_x) } else { 0.0 }, if min_y.is_finite() { round4(min_y) } else { 0.0 }];
            total_columns += mod_cols;
            total_beams += mod_beams;
            total_slabs += mod_slabs;
            total_foundations += mod_fnds;
            total_column_length_m += mod_col_len;
            total_beam_length_m += mod_beam_len;
            total_slab_area_m2 += mod_slab_area;
            total_concrete_volume_m3 += mod_vol;
            rows.push(FramingBayScheduleRowDto {
                id: 0,
                mark: "STR-MODEL".to_string(),
                name: "Active Model Structural Elements".to_string(),
                level_id,
                level_name,
                origin_m: origin,
                bays_x: 0,
                bays_y: 0,
                bay_spacing_x_m: 0.0,
                bay_spacing_y_m: 0.0,
                story_count: w.levels.len().max(1),
                story_height_m: DEFAULT_STORY_HEIGHT_M,
                max_span_m: round4(max_span_m),
                span_to_depth_ratio: 0.0,
                serviceability_ok: true,
                warnings: Vec::new(),
                active_column_count: mod_cols,
                active_beam_count: mod_beams,
                active_slab_count: mod_slabs,
                active_foundation_count: mod_fnds,
                total_column_length_m: round4(mod_col_len),
                total_beam_length_m: round4(mod_beam_len),
                total_slab_area_m2: round4(mod_slab_area),
                total_concrete_volume_m3: round4(mod_vol),
                estimated_concrete_mass_t: round4(mod_vol * CONCRETE_DENSITY_T_PER_M3),
            });
        }
    }

    Ok(StudioFramingScheduleResponse {
        total_framing_bays: rows.len(),
        framing_bays: rows,
        total_columns,
        total_beams,
        total_slabs,
        total_foundations,
        total_column_length_m: round4(total_column_length_m),
        total_beam_length_m: round4(total_beam_length_m),
        total_slab_area_m2: round4(total_slab_area_m2),
        total_concrete_volume_m3: round4(total_concrete_volume_m3),
        estimated_concrete_mass_t: round4(total_concrete_volume_m3 * CONCRETE_DENSITY_T_PER_M3),
    })
}
