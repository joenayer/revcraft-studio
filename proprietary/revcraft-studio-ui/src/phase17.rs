//! Phase 17 — Parametric MEP Duct, Pipe & Cable Tray Run Authoring, ASHRAE Ch. 21 HVAC Duct
//! Velocity/Friction & Darcy–Weisbach Pressurized Pipe Hydraulic Checks, Live MEP Schedule
//! Takeoff (with partial-segment deletion reconciliation), and Native IFC4
//! `IFCDUCTSEGMENT` / `IFCPIPESEGMENT` / `IFCCABLECARRIERSEGMENT` Export.

use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode},
};
use revcraft_cloud_workshare::Role;
use revcraft_rvt_writer::{CategoryId, DuctSpec, ElementPhaseSpec, ElementSpec, PipeSpec};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::f64::consts::PI;

use crate::{
    DEFAULT_PHASE_ID, MAX_COORD_M, MAX_STUDIO_ELEMENTS, StudioCommand, StudioState, ensure_workset_not_locked_by_other,
    phase5::{StudioElementMetadata, StudioMepRunRecord, default_type_id_for_category},
    require_studio_role,
};

pub const MAX_STUDIO_MEP_RUNS: usize = 64;
const MAX_TOTAL_MEP_RUN_RECORDS: usize = MAX_STUDIO_MEP_RUNS * 4;
pub const MAX_MEP_WAYPOINTS: usize = 32;
pub const MIN_SEGMENT_LEN_M: f64 = 0.05;
pub const MAX_SEGMENT_LEN_M: f64 = 500.0;
const MAX_LABEL_LEN: usize = 64;

// ASHRAE Handbook — Fundamentals, Ch. 21 (standard air @ 20 C, galvanized steel)
const AIR_DENSITY_KG_M3: f64 = 1.204;
const AIR_KINEMATIC_VISC_M2_S: f64 = 1.516e-5;
const DUCT_ROUGHNESS_M: f64 = 0.00009;
const ASHRAE_MAX_TRUNK_VEL_M_S: f64 = 7.5;
const ASHRAE_MAX_ASPECT_RATIO: f64 = 4.0;
const ASHRAE_MAX_FRICTION_PA_M: f64 = 1.2;
const DUCT_ELBOW_LOSS_COEFF: f64 = 0.25;

// Pressurized water @ 20 C (commercial steel/copper)
const WATER_DENSITY_KG_M3: f64 = 998.2;
const WATER_KINEMATIC_VISC_M2_S: f64 = 1.004e-6;
const PIPE_ROUGHNESS_M: f64 = 0.000045;
const PIPE_MAX_VEL_M_S: f64 = 2.5;
const PIPE_ELBOW_LOSS_COEFF: f64 = 0.50;
const GRAVITY_M_S2: f64 = 9.80665;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MepRunKind {
    DuctRect,
    DuctRound,
    Pipe,
    CableTray,
}

impl MepRunKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::DuctRect => "duct_rect",
            Self::DuctRound => "duct_round",
            Self::Pipe => "pipe",
            Self::CableTray => "cable_tray",
        }
    }

    pub fn ifc_entity(self) -> &'static str {
        match self {
            Self::DuctRect | Self::DuctRound => "IFCDUCTSEGMENT",
            Self::Pipe => "IFCPIPESEGMENT",
            Self::CableTray => "IFCCABLECARRIERSEGMENT",
        }
    }

    pub fn category(self) -> CategoryId {
        match self {
            Self::DuctRect | Self::DuctRound => CategoryId::Duct,
            Self::Pipe => CategoryId::Pipe,
            Self::CableTray => CategoryId::CableTray,
        }
    }

    pub fn default_system_name(self) -> &'static str {
        match self {
            Self::DuctRect | Self::DuctRound => "Supply Air",
            Self::Pipe => "Domestic Cold Water",
            Self::CableTray => "Power Distribution",
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateMepRunRequest {
    #[serde(default)]
    pub level_id: Option<u32>,
    pub kind: MepRunKind,
    #[serde(default)]
    pub system_name: Option<String>,
    pub waypoints_m: Vec<[f64; 3]>,
    #[serde(default)]
    pub width_m: Option<f64>,
    #[serde(default)]
    pub height_m: Option<f64>,
    #[serde(default)]
    pub diameter_m: Option<f64>,
    #[serde(default)]
    pub flow_rate_l_s: Option<f64>,
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MepRunScheduleRowDto {
    pub id: u32,
    pub mark: String,
    pub name: String,
    pub kind: String,
    pub system_name: String,
    pub ifc_entity: String,
    pub level_id: u32,
    pub level_name: String,
    pub segment_count: usize,
    pub active_segments: usize,
    pub elbow_count: usize,
    pub width_m: f64,
    pub height_m: f64,
    pub equivalent_diameter_m: f64,
    pub total_length_m: f64,
    pub surface_area_m2: f64,
    pub flow_rate_l_s: f64,
    pub velocity_m_s: f64,
    pub pressure_drop_pa: f64,
    pub head_loss_m: f64,
    pub sizing_ok: bool,
    pub warnings: Vec<String>,
    pub active: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioMepRunResponse {
    pub run: MepRunScheduleRowDto,
    pub segment_ids: Vec<u32>,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioMepScheduleResponse {
    pub runs: Vec<MepRunScheduleRowDto>,
    pub total_runs: usize,
    pub active_runs: usize,
    pub active_segments: usize,
    pub total_duct_length_m: f64,
    pub total_pipe_length_m: f64,
    pub total_cable_tray_length_m: f64,
    pub total_surface_area_m2: f64,
    pub sizing_compliant_count: usize,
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

fn altshul_tsal_friction(re: f64, roughness_m: f64, dh_m: f64) -> f64 {
    if re <= 0.0 {
        return 0.0;
    }
    if re < 2300.0 {
        return 64.0 / re;
    }
    let f_prime = 0.11 * ((roughness_m / dh_m) + (68.0 / re)).powf(0.25);
    if f_prime >= 0.018 { f_prime } else { 0.85 * f_prime + 0.0028 }
}

fn swamee_jain_3regime_friction(re: f64, roughness_m: f64, d_m: f64) -> f64 {
    if re <= 0.0 {
        return 0.0;
    }
    if re < 2300.0 {
        return 64.0 / re;
    }
    let turb = |r: f64| -> f64 {
        let denom = ((roughness_m / (3.7 * d_m)) + (5.74 / r.powf(0.9))).log10();
        0.25 / (denom * denom)
    };
    if re > 4000.0 {
        return turb(re);
    }
    // Smooth linear blend across [2300, 4000] transition regime
    let t = (re - 2300.0) / 1700.0;
    let f_lam = 64.0 / 2300.0;
    let f_turb = turb(4000.0);
    f_lam + t * (f_turb - f_lam)
}

fn section_perimeter_m(kind: &str, width_m: f64, height_m: f64) -> f64 {
    match kind {
        "duct_rect" => 2.0 * (width_m + height_m),
        "duct_round" | "pipe" => PI * width_m,
        "cable_tray" => width_m + 2.0 * height_m,
        _ => 0.0,
    }
}

fn make_default_run_name(system_name: &str, mark: &str) -> String {
    let suffix = format!(" {mark}");
    let budget = MAX_LABEL_LEN.saturating_sub(suffix.chars().count());
    let prefix: String = system_name.chars().take(budget).collect();
    let trimmed = prefix.trim();
    if trimmed.is_empty() { mark.to_string() } else { format!("{trimmed}{suffix}") }
}

fn compute_mep_hydraulics(
    kind: &str,
    width_m: f64,
    height_m: f64,
    total_length_m: f64,
    elbow_count: usize,
    flow_rate_l_s: f64,
) -> (f64, f64, f64, f64, Vec<String>) {
    let q_m3_s = flow_rate_l_s / 1000.0;
    let mut warnings = Vec::new();
    let (de, vel, dp_total, hl_m) = match kind {
        "duct_rect" => {
            let area = width_m * height_m;
            let dh = (2.0 * width_m * height_m) / (width_m + height_m);
            let de = 1.30 * (width_m * height_m).powf(0.625) / (width_m + height_m).powf(0.25);
            let ar = width_m.max(height_m) / width_m.min(height_m);
            if ar > ASHRAE_MAX_ASPECT_RATIO {
                warnings
                    .push(format!("rectangular duct aspect ratio {ar:.2}:1 exceeds ASHRAE Ch. 21 limit {ASHRAE_MAX_ASPECT_RATIO:.1}:1"));
            }
            let vel = if q_m3_s > 0.0 { q_m3_s / area } else { 0.0 };
            let re = (vel * dh) / AIR_KINEMATIC_VISC_M2_S;
            let f = altshul_tsal_friction(re, DUCT_ROUGHNESS_M, dh);
            let dyn_p = 0.5 * AIR_DENSITY_KG_M3 * vel * vel;
            let dp_straight = f * (total_length_m / dh) * dyn_p;
            let dp_elbows = (elbow_count as f64) * DUCT_ELBOW_LOSS_COEFF * dyn_p;
            let dp_total = dp_straight + dp_elbows;
            if vel > ASHRAE_MAX_TRUNK_VEL_M_S {
                warnings.push(format!("duct velocity {vel:.2} m/s exceeds ASHRAE Ch. 21 main trunk cap {ASHRAE_MAX_TRUNK_VEL_M_S:.1} m/s"));
            }
            let friction_rate = if total_length_m > 0.0 { dp_straight / total_length_m } else { 0.0 };
            if friction_rate > ASHRAE_MAX_FRICTION_PA_M {
                warnings.push(format!(
                    "duct friction rate {friction_rate:.2} Pa/m exceeds ASHRAE Ch. 21 equal-friction target {ASHRAE_MAX_FRICTION_PA_M:.1} Pa/m"
                ));
            }
            (de, vel, dp_total, 0.0)
        }
        "duct_round" => {
            let d = width_m;
            let area = 0.25 * PI * d * d;
            let vel = if q_m3_s > 0.0 { q_m3_s / area } else { 0.0 };
            let re = (vel * d) / AIR_KINEMATIC_VISC_M2_S;
            let f = altshul_tsal_friction(re, DUCT_ROUGHNESS_M, d);
            let dyn_p = 0.5 * AIR_DENSITY_KG_M3 * vel * vel;
            let dp_straight = f * (total_length_m / d) * dyn_p;
            let dp_elbows = (elbow_count as f64) * DUCT_ELBOW_LOSS_COEFF * dyn_p;
            let dp_total = dp_straight + dp_elbows;
            if vel > ASHRAE_MAX_TRUNK_VEL_M_S {
                warnings.push(format!("duct velocity {vel:.2} m/s exceeds ASHRAE Ch. 21 main trunk cap {ASHRAE_MAX_TRUNK_VEL_M_S:.1} m/s"));
            }
            let friction_rate = if total_length_m > 0.0 { dp_straight / total_length_m } else { 0.0 };
            if friction_rate > ASHRAE_MAX_FRICTION_PA_M {
                warnings.push(format!(
                    "duct friction rate {friction_rate:.2} Pa/m exceeds ASHRAE Ch. 21 equal-friction target {ASHRAE_MAX_FRICTION_PA_M:.1} Pa/m"
                ));
            }
            (d, vel, dp_total, 0.0)
        }
        "pipe" => {
            let d = width_m;
            let area = 0.25 * PI * d * d;
            let vel = if q_m3_s > 0.0 { q_m3_s / area } else { 0.0 };
            let re = (vel * d) / WATER_KINEMATIC_VISC_M2_S;
            let f = swamee_jain_3regime_friction(re, PIPE_ROUGHNESS_M, d);
            let dyn_p = 0.5 * WATER_DENSITY_KG_M3 * vel * vel;
            let dp_total = (f * (total_length_m / d) + (elbow_count as f64) * PIPE_ELBOW_LOSS_COEFF) * dyn_p;
            let hl_m = dp_total / (WATER_DENSITY_KG_M3 * GRAVITY_M_S2);
            if vel > PIPE_MAX_VEL_M_S {
                warnings.push(format!("pipe velocity {vel:.2} m/s exceeds recommended {PIPE_MAX_VEL_M_S:.1} m/s erosion/noise limit"));
            }
            (d, vel, dp_total, hl_m)
        }
        _ => (0.0, 0.0, 0.0, 0.0),
    };
    (de, vel, dp_total, hl_m, warnings)
}

fn build_mep_schedule_row(rec: &StudioMepRunRecord, active_ids: &BTreeSet<u32>) -> MepRunScheduleRowDto {
    let mut active_segments = 0usize;
    let mut active_len_m = 0.0_f64;
    for &(seg_id, seg_len_m) in &rec.segments {
        if active_ids.contains(&seg_id) {
            active_segments += 1;
            active_len_m += seg_len_m;
        }
    }
    let active = active_segments > 0;
    let active_elbows = rec.segments.windows(2).filter(|pair| active_ids.contains(&pair[0].0) && active_ids.contains(&pair[1].0)).count();
    let active_surface_area_m2 = active_len_m * section_perimeter_m(&rec.kind, rec.width_m, rec.height_m);
    let (velocity_m_s, pressure_drop_pa, head_loss_m) = if active {
        let (_, vel, dp, hl, _) =
            compute_mep_hydraulics(&rec.kind, rec.width_m, rec.height_m, active_len_m, active_elbows, rec.flow_rate_l_s);
        (vel, dp, hl)
    } else {
        (0.0, 0.0, 0.0)
    };
    MepRunScheduleRowDto {
        id: rec.id,
        mark: rec.mark.clone(),
        name: rec.name.clone(),
        kind: rec.kind.clone(),
        system_name: rec.system_name.clone(),
        ifc_entity: rec.ifc_entity.clone(),
        level_id: rec.level_id,
        level_name: rec.level_name.clone(),
        segment_count: rec.segments.len(),
        active_segments,
        elbow_count: active_elbows,
        width_m: round4(rec.width_m),
        height_m: round4(rec.height_m),
        equivalent_diameter_m: round4(rec.equivalent_diameter_m),
        total_length_m: round4(active_len_m),
        surface_area_m2: round4(active_surface_area_m2),
        flow_rate_l_s: round4(rec.flow_rate_l_s),
        velocity_m_s: round4(velocity_m_s),
        pressure_drop_pa: round4(pressure_drop_pa),
        head_loss_m: round4(head_loss_m),
        sizing_ok: rec.sizing_ok,
        warnings: rec.warnings.clone(),
        active,
    }
}

/// `POST /api/studio/mep/runs` (`Editor+`) — atomically authors a multi-segment 3D MEP duct,
/// pipe, or cable-tray run with ASHRAE Ch. 21 / Darcy–Weisbach sizing checks, native IFC4
/// `IFCDUCTSEGMENT` / `IFCPIPESEGMENT` / `IFCCABLECARRIERSEGMENT` export, `MEP` workset lease
/// enforcement, and 1-step Undo/Redo.
pub(crate) async fn create_studio_mep_run(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateMepRunRequest>,
) -> Result<(StatusCode, Json<StudioMepRunResponse>), (StatusCode, String)> {
    let principal = require_studio_role(&state, &headers, Role::Editor)?;
    let resp = create_studio_mep_run_inner(&state, &principal.user, req).await?;
    Ok((StatusCode::CREATED, Json(resp)))
}

pub(crate) async fn create_studio_mep_run_inner(
    state: &StudioState,
    actor: &str,
    req: CreateMepRunRequest,
) -> Result<StudioMepRunResponse, (StatusCode, String)> {
    if req.waypoints_m.len() < 2 || req.waypoints_m.len() > MAX_MEP_WAYPOINTS {
        return Err((StatusCode::BAD_REQUEST, format!("waypoints_m must contain 2..={MAX_MEP_WAYPOINTS} 3D points")));
    }
    let system_name = validate_label("system_name", req.system_name.as_deref(), req.kind.default_system_name())?;
    let explicit_name = match req.name.as_deref() {
        Some(raw_name) => Some(validate_label("name", Some(raw_name), "")?),
        None => None,
    };

    let (width_m, height_m) = match req.kind {
        MepRunKind::DuctRect => {
            if req.diameter_m.is_some() {
                return Err((StatusCode::BAD_REQUEST, "duct_rect does not accept diameter_m; use width_m and height_m".to_string()));
            }
            let w = req.width_m.unwrap_or(0.40);
            let h = req.height_m.unwrap_or(0.30);
            if !w.is_finite() || !h.is_finite() || !(0.05..=5.0).contains(&w) || !(0.05..=5.0).contains(&h) {
                return Err((StatusCode::BAD_REQUEST, "duct_rect width_m and height_m must be finite in [0.05, 5.0] m".to_string()));
            }
            (w, h)
        }
        MepRunKind::CableTray => {
            if req.diameter_m.is_some() {
                return Err((StatusCode::BAD_REQUEST, "cable_tray does not accept diameter_m; use width_m and height_m".to_string()));
            }
            let w = req.width_m.unwrap_or(0.30);
            let h = req.height_m.unwrap_or(0.10);
            if !w.is_finite() || !h.is_finite() || !(0.05..=5.0).contains(&w) || !(0.05..=5.0).contains(&h) {
                return Err((StatusCode::BAD_REQUEST, "cable_tray width_m and height_m must be finite in [0.05, 5.0] m".to_string()));
            }
            (w, h)
        }
        MepRunKind::DuctRound => {
            if req.width_m.is_some() || req.height_m.is_some() {
                return Err((StatusCode::BAD_REQUEST, "duct_round does not accept width_m or height_m; use diameter_m".to_string()));
            }
            let d = req.diameter_m.unwrap_or(0.30);
            if !d.is_finite() || !(0.05..=3.0).contains(&d) {
                return Err((StatusCode::BAD_REQUEST, "duct_round diameter_m must be finite in [0.05, 3.0] m".to_string()));
            }
            (d, d)
        }
        MepRunKind::Pipe => {
            if req.width_m.is_some() || req.height_m.is_some() {
                return Err((StatusCode::BAD_REQUEST, "pipe does not accept width_m or height_m; use diameter_m".to_string()));
            }
            let d = req.diameter_m.unwrap_or(0.10);
            if !d.is_finite() || !(0.015..=2.0).contains(&d) {
                return Err((StatusCode::BAD_REQUEST, "pipe diameter_m must be finite in [0.015, 2.0] m".to_string()));
            }
            (d, d)
        }
    };

    let flow_rate_l_s = req.flow_rate_l_s.unwrap_or(0.0);
    if !flow_rate_l_s.is_finite() || !(0.0..=50_000.0).contains(&flow_rate_l_s) {
        return Err((StatusCode::BAD_REQUEST, "flow_rate_l_s must be finite in [0.0, 50000.0] L/s".to_string()));
    }

    let half_w = 0.5 * width_m;
    let half_h = 0.5 * height_m;
    for (idx, pt) in req.waypoints_m.iter().enumerate() {
        for (axis, &c) in pt.iter().enumerate() {
            let pad = if axis == 2 { half_h } else { half_w };
            if !c.is_finite() || (c.abs() + pad) > MAX_COORD_M {
                return Err((
                    StatusCode::BAD_REQUEST,
                    format!("waypoints_m[{idx}][{axis}] exceeds +/-{MAX_COORD_M} m studio coordinate bound"),
                ));
            }
        }
    }

    let mut seg_lengths_m = Vec::with_capacity(req.waypoints_m.len() - 1);
    let mut total_length_m = 0.0_f64;
    for (idx, pair) in req.waypoints_m.windows(2).enumerate() {
        let dx = pair[1][0] - pair[0][0];
        let dy = pair[1][1] - pair[0][1];
        let dz = pair[1][2] - pair[0][2];
        let len = (dx * dx + dy * dy + dz * dz).sqrt();
        if !len.is_finite() || !(MIN_SEGMENT_LEN_M..=MAX_SEGMENT_LEN_M).contains(&len) {
            return Err((
                StatusCode::BAD_REQUEST,
                format!("segment {idx} length {len:.4} m must be in [{MIN_SEGMENT_LEN_M}, {MAX_SEGMENT_LEN_M}] m"),
            ));
        }
        seg_lengths_m.push(len);
        total_length_m += len;
    }

    let seg_count = seg_lengths_m.len();
    let elbow_count = seg_count.saturating_sub(1);
    let (equivalent_diameter_m, _, _, _, warnings) =
        compute_mep_hydraulics(req.kind.as_str(), width_m, height_m, total_length_m, elbow_count, flow_rate_l_s);
    let sizing_ok = warnings.is_empty();

    let mut w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    ensure_workset_not_locked_by_other(state, actor, "MEP")?;

    let existing_el_ids: BTreeSet<u32> = w.elements.iter().map(|e| e.id).collect();
    if cat.mep_runs.len() >= MAX_TOTAL_MEP_RUN_RECORDS {
        let inactive_keys: Vec<u32> = cat
            .mep_runs
            .iter()
            .filter(|(_, r)| !r.segments.iter().any(|(sid, _)| existing_el_ids.contains(sid)))
            .map(|(k, _)| *k)
            .collect();
        for k in inactive_keys {
            cat.mep_runs.remove(&k);
            if cat.mep_runs.len() < MAX_TOTAL_MEP_RUN_RECORDS {
                break;
            }
        }
    }
    let active_run_count = cat.mep_runs.values().filter(|r| r.segments.iter().any(|(sid, _)| existing_el_ids.contains(sid))).count();
    if active_run_count >= MAX_STUDIO_MEP_RUNS {
        return Err((StatusCode::BAD_REQUEST, format!("MEP run cap reached (max {MAX_STUDIO_MEP_RUNS})")));
    }
    if w.elements.len().saturating_add(seg_count) > MAX_STUDIO_ELEMENTS {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("creating {seg_count} MEP segments would exceed studio cap (max {MAX_STUDIO_ELEMENTS})"),
        ));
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

    let next_rec_id = cat
        .mep_runs
        .keys()
        .next_back()
        .copied()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::CONFLICT, "MEP run ID space exhausted".to_string()))?;
    let mark = format!("MEP-{next_rec_id:03}");
    let name = explicit_name.unwrap_or_else(|| make_default_run_name(&system_name, &mark));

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

    let pre_elem_len = w.elements.len();
    let pre_lref_len = w.required_level_refs.len();
    let pre_duct_len = w.ducts.len();
    let pre_pipe_len = w.pipes.len();

    let mut segment_pairs: Vec<(u32, f64)> = Vec::with_capacity(seg_count);
    let mut write_res: Result<(), (StatusCode, String)> = Ok(());
    for (idx, pair) in req.waypoints_m.windows(2).enumerate() {
        let seg_id = match alloc_id() {
            Ok(id) => id,
            Err(e) => {
                write_res = Err(e);
                break;
            }
        };
        let res = match req.kind {
            MepRunKind::DuctRect | MepRunKind::DuctRound | MepRunKind::CableTray => w
                .add_duct(DuctSpec {
                    id: seg_id,
                    level_id: level.id,
                    cable_tray: req.kind == MepRunKind::CableTray,
                    round: req.kind == MepRunKind::DuctRound,
                    start_m: pair[0],
                    end_m: pair[1],
                    width_m,
                    height_m,
                })
                .map(|_| ()),
            MepRunKind::Pipe => {
                w.add_pipe(PipeSpec { id: seg_id, level_id: level.id, start_m: pair[0], end_m: pair[1], diameter_m: width_m }).map(|_| ())
            }
        };
        if let Err(e) = res {
            write_res = Err((StatusCode::BAD_REQUEST, format!("failed to add MEP segment {idx}: {e}")));
            break;
        }
        segment_pairs.push((seg_id, seg_lengths_m[idx]));
    }

    if let Err(err) = write_res {
        w.elements.truncate(pre_elem_len);
        w.required_level_refs.truncate(pre_lref_len);
        w.ducts.truncate(pre_duct_len);
        w.pipes.truncate(pre_pipe_len);
        return Err(err);
    }

    let added_elements: Vec<ElementSpec> = w.elements[pre_elem_len..].to_vec();
    let added_level_refs: Vec<(u32, u32)> = w.required_level_refs[pre_lref_len..].to_vec();
    let added_ducts: Vec<DuctSpec> = w.ducts[pre_duct_len..].to_vec();
    let added_pipes: Vec<PipeSpec> = w.pipes[pre_pipe_len..].to_vec();

    let type_id = default_type_id_for_category(req.kind.category());
    let mut added_phases = Vec::with_capacity(seg_count);
    let mut added_meta = Vec::with_capacity(seg_count);
    for (idx, &(seg_id, _)) in segment_pairs.iter().enumerate() {
        let ep = ElementPhaseSpec { element_id: seg_id, created_phase_id: DEFAULT_PHASE_ID, demolished_phase_id: None };
        let meta = StudioElementMetadata {
            type_id: Some(type_id),
            mark: format!("{mark}-S{:02}", idx + 1),
            level_name: level.name.clone(),
            comments: format!("{name} [{system_name}]"),
            unit_cost_override_usd: None,
            yaw_rad: None,
            host_wall_id: None,
        };
        w.element_phases.push(ep);
        cat.element_meta.insert(seg_id, meta.clone());
        added_phases.push(ep);
        added_meta.push((seg_id, meta));
    }

    let segment_ids: Vec<u32> = segment_pairs.iter().map(|(id, _)| *id).collect();
    let record = StudioMepRunRecord {
        id: next_rec_id,
        mark: mark.clone(),
        name: name.clone(),
        kind: req.kind.as_str().to_string(),
        system_name: system_name.clone(),
        ifc_entity: req.kind.ifc_entity().to_string(),
        level_id: level.id,
        level_name: level.name.clone(),
        segments: segment_pairs,
        width_m,
        height_m,
        equivalent_diameter_m,
        flow_rate_l_s,
        sizing_ok,
        warnings,
    };
    cat.mep_runs.insert(record.id, record.clone());

    let active_ids: BTreeSet<u32> = w.elements.iter().map(|e| e.id).collect();
    let row = build_mep_schedule_row(&record, &active_ids);
    let first_id = segment_ids.first().copied();

    hist.push_undo(StudioCommand::MepRunCreated {
        record,
        added_elements,
        added_level_refs,
        added_ducts,
        added_pipes,
        added_phases,
        added_meta,
    });
    let (undo_depth, redo_depth) = (hist.undo_stack.len(), hist.redo_stack.len());
    drop(cat);
    drop(hist);
    drop(w);

    state.emit_studio_event(
        "mep_run_created",
        actor,
        first_id,
        Some(format!("{mark} ({}, {seg_count} segs, {:.2} m)", req.kind.as_str(), total_length_m)),
    );

    Ok(StudioMepRunResponse { run: row, segment_ids, undo_depth, redo_depth })
}

/// `GET /api/studio/schedules/mep` (`Viewer+`) — returns live MEP duct, pipe, and cable-tray
/// schedule takeoff reconciled against active scene elements (lengths, sheet-metal/insulation
/// surface area, velocities, pressure drops, head losses, and sizing compliance).
pub(crate) async fn get_studio_mep_schedule(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<StudioMepScheduleResponse>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(get_studio_mep_schedule_inner(&state)?))
}

pub(crate) fn get_studio_mep_schedule_inner(state: &StudioState) -> Result<StudioMepScheduleResponse, (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let active_ids: BTreeSet<u32> = w.elements.iter().map(|e| e.id).collect();
    let mut rows = Vec::with_capacity(cat.mep_runs.len());
    let mut active_runs = 0usize;
    let mut active_segments = 0usize;
    let mut total_duct_length_m = 0.0_f64;
    let mut total_pipe_length_m = 0.0_f64;
    let mut total_cable_tray_length_m = 0.0_f64;
    let mut total_surface_area_m2 = 0.0_f64;
    let mut sizing_compliant_count = 0usize;

    for rec in cat.mep_runs.values() {
        let row = build_mep_schedule_row(rec, &active_ids);
        if row.active {
            active_runs += 1;
            active_segments += row.active_segments;
            total_surface_area_m2 += row.surface_area_m2;
            match row.kind.as_str() {
                "duct_rect" | "duct_round" => total_duct_length_m += row.total_length_m,
                "pipe" => total_pipe_length_m += row.total_length_m,
                "cable_tray" => total_cable_tray_length_m += row.total_length_m,
                _ => {}
            }
            if row.sizing_ok {
                sizing_compliant_count += 1;
            }
        }
        rows.push(row);
    }

    Ok(StudioMepScheduleResponse {
        total_runs: rows.len(),
        runs: rows,
        active_runs,
        active_segments,
        total_duct_length_m: round4(total_duct_length_m),
        total_pipe_length_m: round4(total_pipe_length_m),
        total_cable_tray_length_m: round4(total_cable_tray_length_m),
        total_surface_area_m2: round4(total_surface_area_m2),
        sizing_compliant_count,
    })
}
