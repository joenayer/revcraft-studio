//! Phase 16 — Parametric Roof Authoring (Flat / Gable / Hip), IBC 2021 §1507 Positive Drainage
//! Check, Live Roof Area / Slope / Eaves / Ridge Schedule Takeoff, and Native IFC4
//! `IFCROOF(.FLAT_ROOF. | .GABLE_ROOF. | .HIP_ROOF.)` Export.

use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode},
};
use revcraft_cloud_workshare::Role;
use revcraft_rvt_writer::{CategoryId, ElementPhaseSpec, ElementSpec, ExtrudedRoofSpec, SketchedSlabSpec, SlabKind, TypeSpec};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

use crate::{
    DEFAULT_PHASE_ID, MAX_COORD_M, MAX_STUDIO_ELEMENTS, StudioCommand, StudioState, ensure_workset_not_locked_by_other, ft_to_m,
    phase5::{StudioElementMetadata, StudioRoofRecord, default_type_id_for_category},
    require_studio_role,
};

pub const MAX_STUDIO_ROOFS: usize = 64;
pub const DEFAULT_FLAT_SLOPE_DEG: f64 = 1.5;
pub const DEFAULT_PITCHED_SLOPE_DEG: f64 = 25.0;
pub const DEFAULT_EAVE_OVERHANG_M: f64 = 0.60;
pub const DEFAULT_ROOF_THICKNESS_M: f64 = 0.28;
/// IBC 2021 §1507 minimum positive drainage slope for low-slope roofs: exact 1/4 unit vertical in 12 horizontal (~1.1935 deg).
const IBC_MIN_FLAT_DRAINAGE_RATIO_IN_12: f64 = 0.25;
const MAX_LABEL_LEN: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RoofKind {
    Flat,
    Gable,
    Hip,
}

impl RoofKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Flat => "flat",
            Self::Gable => "gable",
            Self::Hip => "hip",
        }
    }

    pub fn ifc_predefined_type(self) -> &'static str {
        match self {
            Self::Flat => "FLAT_ROOF",
            Self::Gable => "GABLE_ROOF",
            Self::Hip => "HIP_ROOF",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RidgeAxis {
    X,
    Y,
}

impl RidgeAxis {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::X => "x",
            Self::Y => "y",
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateRoofRequest {
    #[serde(default)]
    pub level_id: Option<u32>,
    pub origin_m: [f64; 2],
    pub width_x_m: f64,
    pub depth_y_m: f64,
    pub kind: RoofKind,
    #[serde(default)]
    pub slope_deg: Option<f64>,
    #[serde(default)]
    pub ridge_axis: Option<RidgeAxis>,
    #[serde(default)]
    pub eave_overhang_m: Option<f64>,
    #[serde(default)]
    pub thickness_m: Option<f64>,
    #[serde(default)]
    pub base_offset_m: Option<f64>,
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoofScheduleRowDto {
    pub id: u32,
    pub mark: String,
    pub name: String,
    pub kind: String,
    pub ifc_predefined_type: String,
    pub geometry_representation: String,
    pub ridge_axis: String,
    pub level_id: u32,
    pub level_name: String,
    pub roof_element_id: u32,
    pub origin_m: [f64; 2],
    pub width_x_m: f64,
    pub depth_y_m: f64,
    pub eave_overhang_m: f64,
    pub thickness_m: f64,
    pub slope_deg: f64,
    pub slope_ratio_in_12: f64,
    pub ridge_height_m: f64,
    pub ridge_length_m: f64,
    pub eave_perimeter_m: f64,
    pub plan_area_m2: f64,
    pub sloped_surface_area_m2: f64,
    pub roof_volume_m3: f64,
    pub drainage_ok: bool,
    pub warnings: Vec<String>,
    pub active: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioRoofResponse {
    pub roof: RoofScheduleRowDto,
    pub roof_element_id: u32,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioRoofScheduleResponse {
    pub roofs: Vec<RoofScheduleRowDto>,
    pub total_roofs: usize,
    pub active_roofs: usize,
    pub total_plan_area_m2: f64,
    pub total_sloped_surface_area_m2: f64,
    pub total_roof_volume_m3: f64,
    pub total_eave_perimeter_m: f64,
    pub total_ridge_length_m: f64,
    pub drainage_compliant_count: usize,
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

fn check_box_bounds_m(min_m: [f64; 3], max_m: [f64; 3], label: &str) -> Result<(), (StatusCode, String)> {
    for &c in min_m.iter().chain(max_m.iter()) {
        if !c.is_finite() || c.abs() > MAX_COORD_M {
            return Err((StatusCode::BAD_REQUEST, format!("generated {label} exceeds +/-{MAX_COORD_M} m studio coordinate bound")));
        }
    }
    Ok(())
}

fn build_roof_schedule_row(rec: &StudioRoofRecord, active_ids: &BTreeSet<u32>) -> RoofScheduleRowDto {
    let active = active_ids.contains(&rec.roof_element_id);
    RoofScheduleRowDto {
        id: rec.id,
        mark: rec.mark.clone(),
        name: rec.name.clone(),
        kind: rec.kind.clone(),
        ifc_predefined_type: rec.ifc_predefined_type.clone(),
        geometry_representation: rec.geometry_representation.clone(),
        ridge_axis: rec.ridge_axis.clone(),
        level_id: rec.level_id,
        level_name: rec.level_name.clone(),
        roof_element_id: rec.roof_element_id,
        origin_m: [round4(rec.origin_m[0]), round4(rec.origin_m[1])],
        width_x_m: round4(rec.width_x_m),
        depth_y_m: round4(rec.depth_y_m),
        eave_overhang_m: round4(rec.eave_overhang_m),
        thickness_m: round4(rec.thickness_m),
        slope_deg: round4(rec.slope_deg),
        slope_ratio_in_12: round4(rec.slope_ratio_in_12),
        ridge_height_m: round4(rec.ridge_height_m),
        ridge_length_m: round4(rec.ridge_length_m),
        eave_perimeter_m: round4(rec.eave_perimeter_m),
        plan_area_m2: round4(rec.plan_area_m2),
        sloped_surface_area_m2: round4(rec.sloped_surface_area_m2),
        roof_volume_m3: round4(rec.roof_volume_m3),
        drainage_ok: rec.drainage_ok,
        warnings: rec.warnings.clone(),
        active,
    }
}

/// `POST /api/studio/roofs` (`Editor+`) — atomically authors a parametric Flat, Gable, or Hip roof
/// with exact area/slope/eave/ridge QTO, IBC 2021 §1507 drainage compliance check, native IFC4
/// `IFCROOF(.FLAT_ROOF.|.GABLE_ROOF.|.HIP_ROOF.)` export, `Architecture` workset lease enforcement,
/// and 1-step Undo/Redo.
pub(crate) async fn create_studio_roof(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateRoofRequest>,
) -> Result<(StatusCode, Json<StudioRoofResponse>), (StatusCode, String)> {
    let principal = require_studio_role(&state, &headers, Role::Editor)?;
    let resp = create_studio_roof_inner(&state, &principal.user, req).await?;
    Ok((StatusCode::CREATED, Json(resp)))
}

pub(crate) async fn create_studio_roof_inner(
    state: &StudioState,
    actor: &str,
    req: CreateRoofRequest,
) -> Result<StudioRoofResponse, (StatusCode, String)> {
    let slope_deg = req.slope_deg.unwrap_or(match req.kind {
        RoofKind::Flat => DEFAULT_FLAT_SLOPE_DEG,
        RoofKind::Gable | RoofKind::Hip => DEFAULT_PITCHED_SLOPE_DEG,
    });
    let ridge_axis = req.ridge_axis.unwrap_or(RidgeAxis::X);
    let eave_overhang_m = req.eave_overhang_m.unwrap_or(DEFAULT_EAVE_OVERHANG_M);
    let thickness_m = req.thickness_m.unwrap_or(DEFAULT_ROOF_THICKNESS_M);
    let base_offset_m = req.base_offset_m.unwrap_or(0.0);

    for (field, val) in [
        ("origin_m[0]", req.origin_m[0]),
        ("origin_m[1]", req.origin_m[1]),
        ("width_x_m", req.width_x_m),
        ("depth_y_m", req.depth_y_m),
        ("slope_deg", slope_deg),
        ("eave_overhang_m", eave_overhang_m),
        ("thickness_m", thickness_m),
        ("base_offset_m", base_offset_m),
    ] {
        if !val.is_finite() {
            return Err((StatusCode::BAD_REQUEST, format!("{field} must be finite")));
        }
    }
    if req.origin_m[0].abs() > MAX_COORD_M || req.origin_m[1].abs() > MAX_COORD_M {
        return Err((StatusCode::BAD_REQUEST, format!("origin_m exceeds +/-{MAX_COORD_M} m studio coordinate bound")));
    }
    if !(1.0..=200.0).contains(&req.width_x_m) || !(1.0..=200.0).contains(&req.depth_y_m) {
        return Err((StatusCode::BAD_REQUEST, "width_x_m and depth_y_m must be in [1.0, 200.0] m".to_string()));
    }
    match req.kind {
        RoofKind::Flat => {
            if !(0.0..=10.0).contains(&slope_deg) {
                return Err((StatusCode::BAD_REQUEST, "flat roof slope_deg must be in [0.0, 10.0] deg".to_string()));
            }
        }
        RoofKind::Gable | RoofKind::Hip => {
            if !(5.0..=60.0).contains(&slope_deg) {
                return Err((StatusCode::BAD_REQUEST, "gable and hip roof slope_deg must be in [5.0, 60.0] deg".to_string()));
            }
        }
    }
    if !(0.0..=3.0).contains(&eave_overhang_m) {
        return Err((StatusCode::BAD_REQUEST, "eave_overhang_m must be in [0.0, 3.0] m".to_string()));
    }
    if !(0.10..=1.50).contains(&thickness_m) {
        return Err((StatusCode::BAD_REQUEST, "thickness_m must be in [0.10, 1.50] m".to_string()));
    }
    if !(-10.0..=50.0).contains(&base_offset_m) {
        return Err((StatusCode::BAD_REQUEST, "base_offset_m must be in [-10.0, 50.0] m".to_string()));
    }
    if let Some(raw_name) = req.name.as_deref() {
        let _ = validate_label("name", Some(raw_name), "")?;
    }

    let eff_x = req.width_x_m + 2.0 * eave_overhang_m;
    let eff_y = req.depth_y_m + 2.0 * eave_overhang_m;
    let plan_area_m2 = eff_x * eff_y;
    let eave_perimeter_m = 2.0 * (eff_x + eff_y);
    let slope_rad = slope_deg.to_radians();
    let tan_s = slope_rad.tan();
    let cos_s = slope_rad.cos();
    let slope_ratio_in_12 = 12.0 * tan_s;

    let (ridge_height_m, ridge_length_m) = match req.kind {
        RoofKind::Flat => (eff_y * tan_s, 0.0),
        RoofKind::Gable => {
            let span = if ridge_axis == RidgeAxis::X { eff_y } else { eff_x };
            let rlen = if ridge_axis == RidgeAxis::X { eff_x } else { eff_y };
            (0.5 * span * tan_s, rlen)
        }
        RoofKind::Hip => {
            let short_side = eff_x.min(eff_y);
            let long_side = eff_x.max(eff_y);
            (0.5 * short_side * tan_s, (long_side - short_side).max(0.0))
        }
    };
    let sloped_surface_area_m2 = plan_area_m2 / cos_s;
    let roof_volume_m3 = sloped_surface_area_m2 * thickness_m;

    let mut warnings = Vec::new();
    if req.kind == RoofKind::Flat && slope_ratio_in_12 + 1e-9 < IBC_MIN_FLAT_DRAINAGE_RATIO_IN_12 {
        warnings.push(format!(
            "flat roof slope {slope_deg:.2} deg ({slope_ratio_in_12:.3}:12) is below IBC 2021 §1507 minimum positive drainage (1/4:12 = 0.250:12)"
        ));
    }
    let drainage_ok = warnings.is_empty();
    let geometry_representation = match req.kind {
        RoofKind::Flat | RoofKind::Gable => "extruded_profile".to_string(),
        RoofKind::Hip => "hip_envelope_proxy".to_string(),
    };

    let mut w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    ensure_workset_not_locked_by_other(state, actor, "Architecture")?;

    let existing_el_ids: BTreeSet<u32> = w.elements.iter().map(|e| e.id).collect();
    let active_roof_count = cat.roofs.values().filter(|r| existing_el_ids.contains(&r.roof_element_id)).count();
    if active_roof_count >= MAX_STUDIO_ROOFS {
        return Err((StatusCode::BAD_REQUEST, format!("roof cap reached (max {MAX_STUDIO_ROOFS})")));
    }
    if w.elements.len().saturating_add(1) > MAX_STUDIO_ELEMENTS {
        return Err((StatusCode::BAD_REQUEST, format!("creating roof would exceed studio cap (max {MAX_STUDIO_ELEMENTS})")));
    }

    let level = if let Some(lid) = req.level_id {
        w.levels.iter().find(|l| l.id == lid).cloned().ok_or_else(|| (StatusCode::NOT_FOUND, format!("level_id {lid} not found")))?
    } else {
        w.levels
            .iter()
            .max_by(|a, b| a.elevation_feet.total_cmp(&b.elevation_feet).then_with(|| a.id.cmp(&b.id)))
            .cloned()
            .ok_or_else(|| (StatusCode::BAD_REQUEST, "no levels exist in project; create a level first".to_string()))?
    };

    let z_eave = ft_to_m(level.elevation_feet) + base_offset_m;
    let x0 = req.origin_m[0] - eave_overhang_m;
    let y0 = req.origin_m[1] - eave_overhang_m;
    let x1 = req.origin_m[0] + req.width_x_m + eave_overhang_m;
    let y1 = req.origin_m[1] + req.depth_y_m + eave_overhang_m;
    check_box_bounds_m([x0, y0, z_eave], [x1, y1, z_eave + ridge_height_m + thickness_m], "roof")?;

    let next_rec_id = cat
        .roofs
        .keys()
        .next_back()
        .copied()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::CONFLICT, "roof ID space exhausted".to_string()))?;
    let mark = format!("RF-{next_rec_id:03}");
    let default_name = format!("Roof {mark}");
    let name = validate_label("name", req.name.as_deref(), &default_name)?;

    // Ensure default Roof type exists in RvtWriter
    let roof_type_id = default_type_id_for_category(CategoryId::Roof);
    let mut added_type = None;
    if !w.types.iter().any(|t| t.id == roof_type_id) {
        let ts = TypeSpec { id: roof_type_id, category: CategoryId::Roof };
        w.add_type(ts.clone());
        added_type = Some(ts);
    }

    // Allocate collision-free IDs across all writer namespaces (including sketch_lines).
    let mut next_id = w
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
        .max()
        .unwrap_or(2000);
    let mut alloc_id = || -> Result<u32, (StatusCode, String)> {
        next_id = next_id.checked_add(1).ok_or_else(|| (StatusCode::CONFLICT, "element ID space exhausted".to_string()))?;
        Ok(next_id)
    };

    let roof_element_id = alloc_id()?;
    let sketch_line_start_id = alloc_id()?;

    let pre_elem_len = w.elements.len();
    let pre_sketch_len = w.sketch_lines.len();
    let pre_cto_len = w.class_tag_overrides.len();
    let pre_lref_len = w.required_level_refs.len();
    let pre_tref_len = w.required_type_refs.len();

    let write_res: Result<(), (StatusCode, String)> = match req.kind {
        RoofKind::Flat | RoofKind::Gable => {
            let (line_start_m, line_end_m, extrude_to_m, profile_top_m) = match req.kind {
                RoofKind::Flat => {
                    ([x1, y0], [x1, y1], eff_x, vec![[0.0, z_eave + thickness_m], [eff_y, z_eave + ridge_height_m + thickness_m]])
                }
                RoofKind::Gable => {
                    if ridge_axis == RidgeAxis::X {
                        (
                            [x1, y0],
                            [x1, y1],
                            eff_x,
                            vec![
                                [0.0, z_eave + thickness_m],
                                [0.5 * eff_y, z_eave + ridge_height_m + thickness_m],
                                [eff_y, z_eave + thickness_m],
                            ],
                        )
                    } else {
                        (
                            [x0, y0],
                            [x1, y0],
                            eff_y,
                            vec![
                                [0.0, z_eave + thickness_m],
                                [0.5 * eff_x, z_eave + ridge_height_m + thickness_m],
                                [eff_x, z_eave + thickness_m],
                            ],
                        )
                    }
                }
                RoofKind::Hip => unreachable!(),
            };
            let spec = ExtrudedRoofSpec {
                id: roof_element_id,
                level_id: level.id,
                type_id: roof_type_id,
                thickness_m,
                line_start_m,
                line_end_m,
                profile_top_m,
                extrude_from_m: 0.0,
                extrude_to_m,
                sketch_line_start_id,
            };
            spec.validate_and_build().map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid roof geometry: {e}")))?;
            w.add_extruded_roof(spec).map_err(|e| (StatusCode::BAD_REQUEST, format!("failed to add roof: {e}")))?;
            Ok(())
        }
        RoofKind::Hip => {
            let env_thickness = ridge_height_m + thickness_m;
            let spec = SketchedSlabSpec {
                id: roof_element_id,
                kind: SlabKind::ProfileRoof,
                level_id: level.id,
                level_elevation_m: ft_to_m(level.elevation_feet),
                type_id: roof_type_id,
                thickness_m: env_thickness,
                offset_m: base_offset_m,
                outer_m: vec![[x0, y0], [x1, y0], [x1, y1], [x0, y1]],
                voids_m: Vec::new(),
                sketch_line_start_id,
            };
            spec.validate_and_build().map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid hip roof geometry: {e}")))?;
            w.add_sketched_slab(spec).map_err(|e| (StatusCode::BAD_REQUEST, format!("failed to add hip roof: {e}")))?;
            Ok(())
        }
    };

    if let Err(err) = write_res {
        w.elements.truncate(pre_elem_len);
        w.sketch_lines.truncate(pre_sketch_len);
        w.class_tag_overrides.truncate(pre_cto_len);
        w.required_level_refs.truncate(pre_lref_len);
        w.required_type_refs.truncate(pre_tref_len);
        if added_type.is_some() {
            w.types.retain(|t| t.id != roof_type_id);
        }
        return Err(err);
    }

    let ifc_ptype = req.kind.ifc_predefined_type().to_string();
    w.roof_predefined_types.insert(roof_element_id, ifc_ptype.clone());

    let added_elements: Vec<ElementSpec> = w.elements[pre_elem_len..].to_vec();
    let added_sketch_lines = w.sketch_lines[pre_sketch_len..].to_vec();
    let added_class_tag_overrides = w.class_tag_overrides[pre_cto_len..].to_vec();
    let added_level_refs = w.required_level_refs[pre_lref_len..].to_vec();
    let added_type_refs = w.required_type_refs[pre_tref_len..].to_vec();

    let ep = ElementPhaseSpec { element_id: roof_element_id, created_phase_id: DEFAULT_PHASE_ID, demolished_phase_id: None };
    let meta = StudioElementMetadata {
        type_id: Some(roof_type_id),
        mark: mark.clone(),
        level_name: level.name.clone(),
        comments: format!("{name} ({}, {:.1} deg)", req.kind.as_str(), slope_deg),
        unit_cost_override_usd: None,
        yaw_rad: None,
        host_wall_id: None,
    };
    w.element_phases.push(ep);
    cat.element_meta.insert(roof_element_id, meta.clone());

    let record = StudioRoofRecord {
        id: next_rec_id,
        mark: mark.clone(),
        name: name.clone(),
        kind: req.kind.as_str().to_string(),
        ifc_predefined_type: ifc_ptype.clone(),
        geometry_representation,
        ridge_axis: ridge_axis.as_str().to_string(),
        level_id: level.id,
        level_name: level.name.clone(),
        roof_element_id,
        origin_m: req.origin_m,
        width_x_m: req.width_x_m,
        depth_y_m: req.depth_y_m,
        eave_overhang_m,
        thickness_m,
        slope_deg,
        slope_ratio_in_12,
        ridge_height_m,
        ridge_length_m,
        eave_perimeter_m,
        plan_area_m2,
        sloped_surface_area_m2,
        roof_volume_m3,
        drainage_ok,
        warnings,
    };
    cat.roofs.insert(record.id, record.clone());

    let active_ids: BTreeSet<u32> = w.elements.iter().map(|e| e.id).collect();
    let row = build_roof_schedule_row(&record, &active_ids);

    hist.push_undo(StudioCommand::RoofCreated {
        record,
        added_elements,
        added_sketch_lines,
        added_class_tag_overrides,
        added_level_refs,
        added_type_refs,
        added_roof_predefined_type: (roof_element_id, ifc_ptype),
        added_phases: vec![ep],
        added_meta: vec![(roof_element_id, meta)],
    });
    let (undo_depth, redo_depth) = (hist.undo_stack.len(), hist.redo_stack.len());
    drop(cat);
    drop(hist);
    drop(w);

    state.emit_studio_event(
        "roof_created",
        actor,
        Some(roof_element_id),
        Some(format!("{mark} ({}, {:.1} deg, {:.2} m2 sloped)", req.kind.as_str(), slope_deg, sloped_surface_area_m2)),
    );

    Ok(StudioRoofResponse { roof: row, roof_element_id, undo_depth, redo_depth })
}

/// `GET /api/studio/schedules/roofs` (`Viewer+`) — returns live roof schedule takeoff reconciled
/// against active scene elements (plan area, sloped surface area, volume, eaves, ridge, drainage).
pub(crate) async fn get_studio_roof_schedule(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<StudioRoofScheduleResponse>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(get_studio_roof_schedule_inner(&state)?))
}

pub(crate) fn get_studio_roof_schedule_inner(state: &StudioState) -> Result<StudioRoofScheduleResponse, (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let active_ids: BTreeSet<u32> = w.elements.iter().map(|e| e.id).collect();
    let mut rows = Vec::with_capacity(cat.roofs.len());
    let mut active_roofs = 0usize;
    let mut total_plan_area_m2 = 0.0_f64;
    let mut total_sloped_surface_area_m2 = 0.0_f64;
    let mut total_roof_volume_m3 = 0.0_f64;
    let mut total_eave_perimeter_m = 0.0_f64;
    let mut total_ridge_length_m = 0.0_f64;
    let mut drainage_compliant_count = 0usize;

    for rec in cat.roofs.values() {
        let row = build_roof_schedule_row(rec, &active_ids);
        if row.active {
            active_roofs += 1;
            total_plan_area_m2 += row.plan_area_m2;
            total_sloped_surface_area_m2 += row.sloped_surface_area_m2;
            total_roof_volume_m3 += row.roof_volume_m3;
            total_eave_perimeter_m += row.eave_perimeter_m;
            total_ridge_length_m += row.ridge_length_m;
            if row.drainage_ok {
                drainage_compliant_count += 1;
            }
        }
        rows.push(row);
    }

    Ok(StudioRoofScheduleResponse {
        total_roofs: rows.len(),
        roofs: rows,
        active_roofs,
        total_plan_area_m2: round4(total_plan_area_m2),
        total_sloped_surface_area_m2: round4(total_sloped_surface_area_m2),
        total_roof_volume_m3: round4(total_roof_volume_m3),
        total_eave_perimeter_m: round4(total_eave_perimeter_m),
        total_ridge_length_m: round4(total_ridge_length_m),
        drainage_compliant_count,
    })
}
