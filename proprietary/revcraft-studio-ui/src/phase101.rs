//! Phase 101: Semiconductor Fab & Ultra-Pure Facilities Suite (303 -> 306 MCP tools).
//! - UL #304: `revcraft_manage_upw_loop` (`/api/studio/semiconductor-fab/upw-loops`)
//!   SEMI F63 / ASTM D5127 E-1.2 / ASME BPE-2022 ultra-pure water loop hydraulics,
//!   temperature-dependent NIST/Vogel-Fulcher viscosity & density, Swamee-Jain Darcy-Weisbach
//!   pressure drop (with 15% orbital-fitting minor-loss factor), sanitary mag-drive pump power,
//!   biofilm-control velocity window (1.5-3.0 m/s), dead-leg ratio (L/D <= 2.0), and 25 C
//!   temperature-compensated E-1.2 resistivity (>= 18.2 MOhm*cm) / TOC (<= 1.0 ppb) compliance.
//! - VF #305: `revcraft_manage_lithography_pedestal` (`/api/studio/semiconductor-fab/lithography-pedestals`)
//!   IEST-RP-CC012.3 Generic Vibration Criteria (VC-D..VC-G) SDOF base-excitation harmonic
//!   transmissibility, static deflection, sub-fab waffle slab span-to-depth stiffness screening
//!   (L/h <= 10.0), and passive isolation regime verification (r > sqrt(2)).
//! - EX #306: `revcraft_manage_fab_exhaust_scrubber` (`/api/studio/semiconductor-fab/exhaust-scrubbers`)
//!   SEMI S2 / NFPA 318 packed-bed wet scrubber superficial gas velocity flooding check (<= 2.5 m/s),
//!   liquid-to-gas wetting ratio (>= 1.5 L/m3), Kremser-Colburn absorption-factor VOC efficiency
//!   and chemisorption HTU/NTU efficiency (>= 99.0%), empty-bed residence time, pyrophoric silane
//!   upstream thermal POU abatement requirement, and NFPA 318 <= 25% LFL dilution safety.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use revcraft_cloud_workshare::Role;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::f64::consts::PI;

use crate::{StudioCommand, StudioState, require_studio_role, require_studio_role_with_member_role};

pub(crate) const MAX_PHASE101_RECORDS: usize = 512;
const G_STD: f64 = 9.806_65;
const PUMP_EFFICIENCY: f64 = 0.72;
const MINOR_LOSS_FACTOR: f64 = 1.15;

fn validate_name(raw: &str) -> Result<String, (StatusCode, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 120 || trimmed.chars().any(|c| c.is_control()) {
        return Err((StatusCode::BAD_REQUEST, "name must be 1..=120 non-control characters".to_string()));
    }
    Ok(trimmed.to_string())
}

fn validate_finite_range(val: f64, min: f64, max: f64, label: &str) -> Result<f64, (StatusCode, String)> {
    if !val.is_finite() || val < min || val > max {
        return Err((StatusCode::BAD_REQUEST, format!("{label} must be finite and within [{min}, {max}]")));
    }
    Ok(val)
}

fn round_n(val: f64, decimals: i32) -> f64 {
    let factor = 10_f64.powi(decimals);
    (val * factor).round() / factor
}

// ---------------------------------------------------------------------------
// Tool #304 (UL): Ultra-Pure Water (UPW) Distribution Loop
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpwPipingMaterial {
    PvdfHp,
    PfaHp,
    #[serde(rename = "electropolished_316l")]
    Electropolished316l,
}

impl UpwPipingMaterial {
    fn roughness_m(self) -> f64 {
        match self {
            Self::PvdfHp => 1.5e-6,
            Self::PfaHp => 1.0e-6,
            Self::Electropolished316l => 0.8e-6,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateUpwLoopRequest {
    pub name: String,
    pub piping_material: UpwPipingMaterial,
    pub loop_flow_m3_h: f64,
    pub pipe_inner_diameter_mm: f64,
    pub loop_length_m: f64,
    pub water_temp_c: f64,
    pub max_dead_leg_mm: f64,
    pub branch_diameter_mm: f64,
    pub resistivity_mohm_cm: f64,
    pub toc_ppb: f64,
    #[serde(default)]
    pub locked: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UpwLoopRecord {
    pub id: u32,
    pub name: String,
    pub piping_material: UpwPipingMaterial,
    pub loop_flow_m3_h: f64,
    pub pipe_inner_diameter_mm: f64,
    pub loop_length_m: f64,
    pub water_temp_c: f64,
    pub max_dead_leg_mm: f64,
    pub branch_diameter_mm: f64,
    pub resistivity_mohm_cm: f64,
    pub toc_ppb: f64,
    pub locked: bool,
    pub velocity_m_s: f64,
    pub reynolds_number: f64,
    pub darcy_friction_factor: f64,
    pub pressure_drop_kpa: f64,
    pub pump_power_kw: f64,
    pub dead_leg_ratio: f64,
    pub turnover_time_min: f64,
    pub upw_compliant: bool,
}

struct UpwLoopComputed {
    name: String,
    velocity_m_s: f64,
    reynolds_number: f64,
    darcy_friction_factor: f64,
    pressure_drop_kpa: f64,
    pump_power_kw: f64,
    dead_leg_ratio: f64,
    turnover_time_min: f64,
    upw_compliant: bool,
}

fn water_density_kg_m3(temp_c: f64) -> f64 {
    let dt = temp_c - 4.0;
    (999.84 - 0.064 * dt - 0.0046 * dt * dt).clamp(960.0, 1000.0)
}

fn water_viscosity_pa_s(temp_c: f64) -> f64 {
    let t_k = temp_c + 273.15;
    2.414e-5 * 10_f64.powf(247.8 / (t_k - 140.0))
}

fn compute_upw_loop(req: &CreateUpwLoopRequest) -> Result<UpwLoopComputed, (StatusCode, String)> {
    let name = validate_name(&req.name)?;
    let q_m3_h = validate_finite_range(req.loop_flow_m3_h, 0.5, 2000.0, "loop_flow_m3_h")?;
    let d_mm = validate_finite_range(req.pipe_inner_diameter_mm, 10.0, 400.0, "pipe_inner_diameter_mm")?;
    let length_m = validate_finite_range(req.loop_length_m, 10.0, 5000.0, "loop_length_m")?;
    let temp_c = validate_finite_range(req.water_temp_c, 5.0, 85.0, "water_temp_c")?;
    let dead_leg_mm = validate_finite_range(req.max_dead_leg_mm, 0.0, 2000.0, "max_dead_leg_mm")?;
    let branch_d_mm = validate_finite_range(req.branch_diameter_mm, 6.0, 200.0, "branch_diameter_mm")?;
    if branch_d_mm > d_mm {
        return Err((StatusCode::BAD_REQUEST, "branch_diameter_mm must be <= pipe_inner_diameter_mm".to_string()));
    }
    let resistivity = validate_finite_range(req.resistivity_mohm_cm, 1.0, 18.3, "resistivity_mohm_cm")?;
    let toc = validate_finite_range(req.toc_ppb, 0.0, 500.0, "toc_ppb")?;

    let d_m = d_mm / 1000.0;
    let q_m3_s = q_m3_h / 3600.0;
    let area_m2 = 0.25 * PI * d_m * d_m;
    let velocity = q_m3_s / area_m2;

    let rho = water_density_kg_m3(temp_c);
    let mu = water_viscosity_pa_s(temp_c);
    let re = (rho * velocity * d_m) / mu;

    let eps = req.piping_material.roughness_m();
    let f_darcy = if re < 2300.0 {
        64.0 / re.max(1.0)
    } else {
        let term = (eps / (3.7 * d_m)) + (5.74 / re.powf(0.9));
        0.25 / term.log10().powi(2)
    };

    let dp_pa = f_darcy * (length_m / d_m) * (0.5 * rho * velocity * velocity) * MINOR_LOSS_FACTOR;
    let dp_kpa = dp_pa / 1000.0;
    let pump_kw = (dp_pa * q_m3_s) / (PUMP_EFFICIENCY * 1000.0);
    let dead_leg_ratio = dead_leg_mm / branch_d_mm;
    let turnover_min = length_m / (60.0 * velocity);

    let upw_compliant = (1.5..=3.0).contains(&velocity) && re >= 4000.0 && dead_leg_ratio <= 2.0 && resistivity >= 18.2 && toc <= 1.0;

    Ok(UpwLoopComputed {
        name,
        velocity_m_s: round_n(velocity, 4),
        reynolds_number: round_n(re, 1),
        darcy_friction_factor: round_n(f_darcy, 5),
        pressure_drop_kpa: round_n(dp_kpa, 2),
        pump_power_kw: round_n(pump_kw, 3),
        dead_leg_ratio: round_n(dead_leg_ratio, 3),
        turnover_time_min: round_n(turnover_min, 3),
        upw_compliant,
    })
}

pub(crate) fn list_upw_loops_inner(state: &StudioState) -> Result<Vec<UpwLoopRecord>, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    Ok(cat.upw_loops.clone())
}

pub(crate) fn create_upw_loop_inner(state: &StudioState, req: CreateUpwLoopRequest) -> Result<UpwLoopRecord, (StatusCode, String)> {
    let computed = compute_upw_loop(&req)?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    if cat.upw_loops.len() >= MAX_PHASE101_RECORDS {
        return Err((StatusCode::BAD_REQUEST, format!("maximum {MAX_PHASE101_RECORDS} UPW loops reached")));
    }
    let next_id = cat
        .upw_loops
        .iter()
        .map(|x| x.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "UPW loop id overflow".to_string()))?;
    let rec = UpwLoopRecord {
        id: next_id,
        name: computed.name,
        piping_material: req.piping_material,
        loop_flow_m3_h: req.loop_flow_m3_h,
        pipe_inner_diameter_mm: req.pipe_inner_diameter_mm,
        loop_length_m: req.loop_length_m,
        water_temp_c: req.water_temp_c,
        max_dead_leg_mm: req.max_dead_leg_mm,
        branch_diameter_mm: req.branch_diameter_mm,
        resistivity_mohm_cm: req.resistivity_mohm_cm,
        toc_ppb: req.toc_ppb,
        locked: req.locked,
        velocity_m_s: computed.velocity_m_s,
        reynolds_number: computed.reynolds_number,
        darcy_friction_factor: computed.darcy_friction_factor,
        pressure_drop_kpa: computed.pressure_drop_kpa,
        pump_power_kw: computed.pump_power_kw,
        dead_leg_ratio: computed.dead_leg_ratio,
        turnover_time_min: computed.turnover_time_min,
        upw_compliant: computed.upw_compliant,
    };
    let before = cat.upw_loops.clone();
    cat.upw_loops.push(rec.clone());
    let after = cat.upw_loops.clone();
    hist.push_undo(StudioCommand::UpwLoopsMutated { before, after });
    Ok(rec)
}

pub(crate) fn delete_upw_loop_inner(state: &StudioState, id: u32, role: Role) -> Result<UpwLoopRecord, (StatusCode, String)> {
    if id == 0 {
        return Err((StatusCode::BAD_REQUEST, "id must be >= 1".to_string()));
    }
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let idx = cat.upw_loops.iter().position(|x| x.id == id).ok_or_else(|| (StatusCode::NOT_FOUND, format!("UPW loop {id} not found")))?;
    if cat.upw_loops[idx].locked && role != Role::Admin {
        return Err((StatusCode::CONFLICT, format!("UPW loop {id} is locked; Admin role required")));
    }
    let before = cat.upw_loops.clone();
    let removed = cat.upw_loops.remove(idx);
    let after = cat.upw_loops.clone();
    hist.push_undo(StudioCommand::UpwLoopsMutated { before, after });
    Ok(removed)
}

pub(crate) async fn api_list_upw_loops(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Vec<UpwLoopRecord>>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(list_upw_loops_inner(&state)?))
}

pub(crate) async fn api_create_upw_loop(
    State(state): State<StudioState>,
    headers: HeaderMap,
    payload: Result<Json<CreateUpwLoopRequest>, axum::extract::rejection::JsonRejection>,
) -> Result<(StatusCode, Json<UpwLoopRecord>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let Json(req) = payload.map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid UPW loop payload: {e}")))?;
    Ok((StatusCode::CREATED, Json(create_upw_loop_inner(&state, req)?)))
}

pub(crate) async fn api_delete_upw_loop(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let (_, role) = require_studio_role_with_member_role(&state, &headers, Role::Editor)?;
    let removed = delete_upw_loop_inner(&state, id, role)?;
    Ok(Json(json!({ "deleted": removed })))
}

// ---------------------------------------------------------------------------
// Tool #305 (VF): Sub-Fab Waffle Slab & Vibration-Isolated Lithography Pedestal
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VibrationCriterionClass {
    VcD,
    VcE,
    VcF,
    VcG,
}

impl VibrationCriterionClass {
    fn limit_um_s(self) -> f64 {
        match self {
            Self::VcD => 6.25,
            Self::VcE => 3.125,
            Self::VcF => 1.56,
            Self::VcG => 0.78,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateLithographyPedestalRequest {
    pub name: String,
    pub vc_class: VibrationCriterionClass,
    pub tool_mass_kg: f64,
    pub isolator_stiffness_kn_m: f64,
    pub damping_ratio: f64,
    pub floor_vibration_um_s: f64,
    pub disturbance_freq_hz: f64,
    pub waffle_slab_depth_m: f64,
    pub column_span_m: f64,
    #[serde(default)]
    pub locked: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LithographyPedestalRecord {
    pub id: u32,
    pub name: String,
    pub vc_class: VibrationCriterionClass,
    pub tool_mass_kg: f64,
    pub isolator_stiffness_kn_m: f64,
    pub damping_ratio: f64,
    pub floor_vibration_um_s: f64,
    pub disturbance_freq_hz: f64,
    pub waffle_slab_depth_m: f64,
    pub column_span_m: f64,
    pub locked: bool,
    pub natural_freq_hz: f64,
    pub freq_ratio: f64,
    pub transmissibility: f64,
    pub transmitted_um_s: f64,
    pub vc_limit_um_s: f64,
    pub attenuation_db: f64,
    pub static_deflection_mm: f64,
    pub span_to_depth_ratio: f64,
    pub vc_compliant: bool,
}

struct LithoPedestalComputed {
    name: String,
    natural_freq_hz: f64,
    freq_ratio: f64,
    transmissibility: f64,
    transmitted_um_s: f64,
    vc_limit_um_s: f64,
    attenuation_db: f64,
    static_deflection_mm: f64,
    span_to_depth_ratio: f64,
    vc_compliant: bool,
}

fn compute_lithography_pedestal(req: &CreateLithographyPedestalRequest) -> Result<LithoPedestalComputed, (StatusCode, String)> {
    let name = validate_name(&req.name)?;
    let mass_kg = validate_finite_range(req.tool_mass_kg, 500.0, 500_000.0, "tool_mass_kg")?;
    let k_kn_m = validate_finite_range(req.isolator_stiffness_kn_m, 10.0, 5_000_000.0, "isolator_stiffness_kn_m")?;
    let zeta = validate_finite_range(req.damping_ratio, 0.01, 0.50, "damping_ratio")?;
    let v_in = validate_finite_range(req.floor_vibration_um_s, 0.1, 500.0, "floor_vibration_um_s")?;
    let f_d = validate_finite_range(req.disturbance_freq_hz, 1.0, 200.0, "disturbance_freq_hz")?;
    let slab_h = validate_finite_range(req.waffle_slab_depth_m, 0.4, 3.0, "waffle_slab_depth_m")?;
    let span_m = validate_finite_range(req.column_span_m, 3.0, 18.0, "column_span_m")?;

    let k_n_m = k_kn_m * 1000.0;
    let f_n = (1.0 / (2.0 * PI)) * (k_n_m / mass_kg).sqrt();
    let r = f_d / f_n;
    let two_z_r = 2.0 * zeta * r;
    let num = (1.0 + two_z_r * two_z_r).sqrt();
    let den = ((1.0 - r * r).powi(2) + two_z_r * two_z_r).sqrt();
    let tr = num / den;

    let v_out = tr * v_in;
    let vc_limit = req.vc_class.limit_um_s();
    let atten_db = -20.0 * tr.log10();
    let static_deflection_mm = (mass_kg * G_STD / k_n_m) * 1000.0;
    let span_to_depth = span_m / slab_h;

    let vc_compliant = v_out <= vc_limit && r > std::f64::consts::SQRT_2 && span_to_depth <= 10.0;

    Ok(LithoPedestalComputed {
        name,
        natural_freq_hz: round_n(f_n, 4),
        freq_ratio: round_n(r, 3),
        transmissibility: round_n(tr, 5),
        transmitted_um_s: round_n(v_out, 4),
        vc_limit_um_s: vc_limit,
        attenuation_db: round_n(atten_db, 2),
        static_deflection_mm: round_n(static_deflection_mm, 3),
        span_to_depth_ratio: round_n(span_to_depth, 3),
        vc_compliant,
    })
}

pub(crate) fn list_lithography_pedestals_inner(state: &StudioState) -> Result<Vec<LithographyPedestalRecord>, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    Ok(cat.lithography_pedestals.clone())
}

pub(crate) fn create_lithography_pedestal_inner(
    state: &StudioState,
    req: CreateLithographyPedestalRequest,
) -> Result<LithographyPedestalRecord, (StatusCode, String)> {
    let computed = compute_lithography_pedestal(&req)?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    if cat.lithography_pedestals.len() >= MAX_PHASE101_RECORDS {
        return Err((StatusCode::BAD_REQUEST, format!("maximum {MAX_PHASE101_RECORDS} lithography pedestals reached")));
    }
    let next_id = cat
        .lithography_pedestals
        .iter()
        .map(|x| x.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "lithography pedestal id overflow".to_string()))?;
    let rec = LithographyPedestalRecord {
        id: next_id,
        name: computed.name,
        vc_class: req.vc_class,
        tool_mass_kg: req.tool_mass_kg,
        isolator_stiffness_kn_m: req.isolator_stiffness_kn_m,
        damping_ratio: req.damping_ratio,
        floor_vibration_um_s: req.floor_vibration_um_s,
        disturbance_freq_hz: req.disturbance_freq_hz,
        waffle_slab_depth_m: req.waffle_slab_depth_m,
        column_span_m: req.column_span_m,
        locked: req.locked,
        natural_freq_hz: computed.natural_freq_hz,
        freq_ratio: computed.freq_ratio,
        transmissibility: computed.transmissibility,
        transmitted_um_s: computed.transmitted_um_s,
        vc_limit_um_s: computed.vc_limit_um_s,
        attenuation_db: computed.attenuation_db,
        static_deflection_mm: computed.static_deflection_mm,
        span_to_depth_ratio: computed.span_to_depth_ratio,
        vc_compliant: computed.vc_compliant,
    };
    let before = cat.lithography_pedestals.clone();
    cat.lithography_pedestals.push(rec.clone());
    let after = cat.lithography_pedestals.clone();
    hist.push_undo(StudioCommand::LithographyPedestalsMutated { before, after });
    Ok(rec)
}

pub(crate) fn delete_lithography_pedestal_inner(
    state: &StudioState,
    id: u32,
    role: Role,
) -> Result<LithographyPedestalRecord, (StatusCode, String)> {
    if id == 0 {
        return Err((StatusCode::BAD_REQUEST, "id must be >= 1".to_string()));
    }
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let idx = cat
        .lithography_pedestals
        .iter()
        .position(|x| x.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("lithography pedestal {id} not found")))?;
    if cat.lithography_pedestals[idx].locked && role != Role::Admin {
        return Err((StatusCode::CONFLICT, format!("lithography pedestal {id} is locked; Admin role required")));
    }
    let before = cat.lithography_pedestals.clone();
    let removed = cat.lithography_pedestals.remove(idx);
    let after = cat.lithography_pedestals.clone();
    hist.push_undo(StudioCommand::LithographyPedestalsMutated { before, after });
    Ok(removed)
}

pub(crate) async fn api_list_lithography_pedestals(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Vec<LithographyPedestalRecord>>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(list_lithography_pedestals_inner(&state)?))
}

pub(crate) async fn api_create_lithography_pedestal(
    State(state): State<StudioState>,
    headers: HeaderMap,
    payload: Result<Json<CreateLithographyPedestalRequest>, axum::extract::rejection::JsonRejection>,
) -> Result<(StatusCode, Json<LithographyPedestalRecord>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let Json(req) = payload.map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid lithography pedestal payload: {e}")))?;
    Ok((StatusCode::CREATED, Json(create_lithography_pedestal_inner(&state, req)?)))
}

pub(crate) async fn api_delete_lithography_pedestal(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let (_, role) = require_studio_role_with_member_role(&state, &headers, Role::Editor)?;
    let removed = delete_lithography_pedestal_inner(&state, id, role)?;
    Ok(Json(json!({ "deleted": removed })))
}

// ---------------------------------------------------------------------------
// Tool #306 (EX): Fab Acid/Solvent/Ammonia Exhaust Scrubber & Abatement
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FabExhaustStream {
    AcidCorrosive,
    AmmoniaAlkaline,
    SolventVoc,
    PyrophoricSilane,
}

impl FabExhaustStream {
    fn is_flammable(self) -> bool {
        matches!(self, Self::SolventVoc | Self::PyrophoricSilane)
    }
}

fn default_absorption_factor() -> f64 {
    4.0
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateFabExhaustScrubberRequest {
    pub name: String,
    pub exhaust_stream: FabExhaustStream,
    pub gas_flow_m3_h: f64,
    pub column_diameter_m: f64,
    pub packing_height_m: f64,
    pub htu_m: f64,
    pub liquid_recirc_l_min: f64,
    pub inlet_conc_ppm: f64,
    pub lfl_ppm: f64,
    #[serde(default = "default_absorption_factor")]
    pub absorption_factor: f64,
    #[serde(default)]
    pub thermal_pou_abatement: bool,
    #[serde(default)]
    pub locked: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FabExhaustScrubberRecord {
    pub id: u32,
    pub name: String,
    pub exhaust_stream: FabExhaustStream,
    pub gas_flow_m3_h: f64,
    pub column_diameter_m: f64,
    pub packing_height_m: f64,
    pub htu_m: f64,
    pub liquid_recirc_l_min: f64,
    pub inlet_conc_ppm: f64,
    pub lfl_ppm: f64,
    pub absorption_factor: f64,
    pub thermal_pou_abatement: bool,
    pub locked: bool,
    pub superficial_gas_velocity_m_s: f64,
    pub liquid_to_gas_l_m3: f64,
    pub transfer_units_ntu: f64,
    pub removal_efficiency_pct: f64,
    pub outlet_conc_ppm: f64,
    pub residence_time_s: f64,
    pub lfl_applicable: bool,
    pub lfl_pct: f64,
    pub lfl_safe: bool,
    pub scrubber_compliant: bool,
}

struct FabScrubberComputed {
    name: String,
    superficial_gas_velocity_m_s: f64,
    liquid_to_gas_l_m3: f64,
    transfer_units_ntu: f64,
    removal_efficiency_pct: f64,
    outlet_conc_ppm: f64,
    residence_time_s: f64,
    lfl_applicable: bool,
    lfl_pct: f64,
    lfl_safe: bool,
    scrubber_compliant: bool,
}

fn compute_fab_exhaust_scrubber(req: &CreateFabExhaustScrubberRequest) -> Result<FabScrubberComputed, (StatusCode, String)> {
    let name = validate_name(&req.name)?;
    let q_g_m3_h = validate_finite_range(req.gas_flow_m3_h, 500.0, 500_000.0, "gas_flow_m3_h")?;
    let d_c = validate_finite_range(req.column_diameter_m, 0.4, 8.0, "column_diameter_m")?;
    let z_m = validate_finite_range(req.packing_height_m, 0.5, 12.0, "packing_height_m")?;
    let htu_m = validate_finite_range(req.htu_m, 0.15, 2.5, "htu_m")?;
    let q_l_l_min = validate_finite_range(req.liquid_recirc_l_min, 10.0, 50_000.0, "liquid_recirc_l_min")?;
    let c_in = validate_finite_range(req.inlet_conc_ppm, 1.0, 50_000.0, "inlet_conc_ppm")?;
    let (lfl_min, lfl_max) = match req.exhaust_stream {
        FabExhaustStream::PyrophoricSilane => (10_000.0, 15_000.0),
        FabExhaustStream::SolventVoc => (5_000.0, 50_000.0),
        FabExhaustStream::AcidCorrosive | FabExhaustStream::AmmoniaAlkaline => (1_000.0, 200_000.0),
    };
    let lfl_ppm = validate_finite_range(req.lfl_ppm, lfl_min, lfl_max, "lfl_ppm")?;
    let abs_a = validate_finite_range(req.absorption_factor, 0.5, 50.0, "absorption_factor")?;

    let area_c = 0.25 * PI * d_c * d_c;
    let q_g_m3_s = q_g_m3_h / 3600.0;
    let v_g = q_g_m3_s / area_c;
    let lg_ratio = (q_l_l_min * 60.0) / q_g_m3_h;
    let ntu = z_m / htu_m;
    // Physical VOC absorption uses Kremser-Colburn absorption-factor A = L/(m*G);
    // reactive chemisorption (acid/ammonia/post-burn-box silane) approaches y* -> 0 (exp(-NTU)).
    let penetration = match req.exhaust_stream {
        FabExhaustStream::SolventVoc => {
            if (abs_a - 1.0).abs() < 1e-6 {
                1.0 / (1.0 + ntu)
            } else {
                let exp_term = (ntu * (1.0 - 1.0 / abs_a)).exp();
                ((abs_a - 1.0) / (abs_a * exp_term - 1.0)).clamp(0.0, 1.0)
            }
        }
        FabExhaustStream::AcidCorrosive | FabExhaustStream::AmmoniaAlkaline | FabExhaustStream::PyrophoricSilane => (-ntu).exp(),
    };
    let eta_pct = (1.0 - penetration) * 100.0;
    let c_out = c_in * penetration;
    let residence_s = z_m / v_g;

    // Trace-ppm ammonia alkaline streams are treated as non-flammable at scrubber inlet concentrations.
    let lfl_applicable = req.exhaust_stream.is_flammable();
    let lfl_pct = if lfl_applicable { (c_in / lfl_ppm) * 100.0 } else { 0.0 };
    let lfl_safe = !lfl_applicable || lfl_pct <= 25.0;
    let pyrophoric_safe = req.exhaust_stream != FabExhaustStream::PyrophoricSilane || req.thermal_pou_abatement;

    let scrubber_compliant = v_g <= 2.5 && lg_ratio >= 1.5 && eta_pct >= 99.0 && lfl_safe && pyrophoric_safe;

    Ok(FabScrubberComputed {
        name,
        superficial_gas_velocity_m_s: round_n(v_g, 4),
        liquid_to_gas_l_m3: round_n(lg_ratio, 3),
        transfer_units_ntu: round_n(ntu, 3),
        removal_efficiency_pct: round_n(eta_pct, 4),
        outlet_conc_ppm: round_n(c_out, 4),
        residence_time_s: round_n(residence_s, 3),
        lfl_applicable,
        lfl_pct: round_n(lfl_pct, 2),
        lfl_safe,
        scrubber_compliant,
    })
}

pub(crate) fn list_fab_exhaust_scrubbers_inner(state: &StudioState) -> Result<Vec<FabExhaustScrubberRecord>, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    Ok(cat.fab_exhaust_scrubbers.clone())
}

pub(crate) fn create_fab_exhaust_scrubber_inner(
    state: &StudioState,
    req: CreateFabExhaustScrubberRequest,
) -> Result<FabExhaustScrubberRecord, (StatusCode, String)> {
    let computed = compute_fab_exhaust_scrubber(&req)?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    if cat.fab_exhaust_scrubbers.len() >= MAX_PHASE101_RECORDS {
        return Err((StatusCode::BAD_REQUEST, format!("maximum {MAX_PHASE101_RECORDS} fab exhaust scrubbers reached")));
    }
    let next_id = cat
        .fab_exhaust_scrubbers
        .iter()
        .map(|x| x.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "fab exhaust scrubber id overflow".to_string()))?;
    let rec = FabExhaustScrubberRecord {
        id: next_id,
        name: computed.name,
        exhaust_stream: req.exhaust_stream,
        gas_flow_m3_h: req.gas_flow_m3_h,
        column_diameter_m: req.column_diameter_m,
        packing_height_m: req.packing_height_m,
        htu_m: req.htu_m,
        liquid_recirc_l_min: req.liquid_recirc_l_min,
        inlet_conc_ppm: req.inlet_conc_ppm,
        lfl_ppm: req.lfl_ppm,
        absorption_factor: req.absorption_factor,
        thermal_pou_abatement: req.thermal_pou_abatement,
        locked: req.locked,
        superficial_gas_velocity_m_s: computed.superficial_gas_velocity_m_s,
        liquid_to_gas_l_m3: computed.liquid_to_gas_l_m3,
        transfer_units_ntu: computed.transfer_units_ntu,
        removal_efficiency_pct: computed.removal_efficiency_pct,
        outlet_conc_ppm: computed.outlet_conc_ppm,
        residence_time_s: computed.residence_time_s,
        lfl_applicable: computed.lfl_applicable,
        lfl_pct: computed.lfl_pct,
        lfl_safe: computed.lfl_safe,
        scrubber_compliant: computed.scrubber_compliant,
    };
    let before = cat.fab_exhaust_scrubbers.clone();
    cat.fab_exhaust_scrubbers.push(rec.clone());
    let after = cat.fab_exhaust_scrubbers.clone();
    hist.push_undo(StudioCommand::FabExhaustScrubbersMutated { before, after });
    Ok(rec)
}

pub(crate) fn delete_fab_exhaust_scrubber_inner(
    state: &StudioState,
    id: u32,
    role: Role,
) -> Result<FabExhaustScrubberRecord, (StatusCode, String)> {
    if id == 0 {
        return Err((StatusCode::BAD_REQUEST, "id must be >= 1".to_string()));
    }
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let idx = cat
        .fab_exhaust_scrubbers
        .iter()
        .position(|x| x.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("fab exhaust scrubber {id} not found")))?;
    if cat.fab_exhaust_scrubbers[idx].locked && role != Role::Admin {
        return Err((StatusCode::CONFLICT, format!("fab exhaust scrubber {id} is locked; Admin role required")));
    }
    let before = cat.fab_exhaust_scrubbers.clone();
    let removed = cat.fab_exhaust_scrubbers.remove(idx);
    let after = cat.fab_exhaust_scrubbers.clone();
    hist.push_undo(StudioCommand::FabExhaustScrubbersMutated { before, after });
    Ok(removed)
}

pub(crate) async fn api_list_fab_exhaust_scrubbers(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Vec<FabExhaustScrubberRecord>>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(list_fab_exhaust_scrubbers_inner(&state)?))
}

pub(crate) async fn api_create_fab_exhaust_scrubber(
    State(state): State<StudioState>,
    headers: HeaderMap,
    payload: Result<Json<CreateFabExhaustScrubberRequest>, axum::extract::rejection::JsonRejection>,
) -> Result<(StatusCode, Json<FabExhaustScrubberRecord>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let Json(req) = payload.map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid fab exhaust scrubber payload: {e}")))?;
    Ok((StatusCode::CREATED, Json(create_fab_exhaust_scrubber_inner(&state, req)?)))
}

pub(crate) async fn api_delete_fab_exhaust_scrubber(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let (_, role) = require_studio_role_with_member_role(&state, &headers, Role::Editor)?;
    let removed = delete_fab_exhaust_scrubber_inner(&state, id, role)?;
    Ok(Json(json!({ "deleted": removed })))
}

// ---------------------------------------------------------------------------
// MCP Dispatchers
// ---------------------------------------------------------------------------

fn extract_action_and_rest(args: Value) -> Result<(String, Value), (StatusCode, String)> {
    let mut obj = match args {
        Value::Object(m) => m,
        _ => return Err((StatusCode::BAD_REQUEST, "arguments must be a JSON object".to_string())),
    };
    let action = obj
        .remove("action")
        .and_then(|v| v.as_str().map(ToString::to_string))
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "missing string field 'action'".to_string()))?;
    Ok((action, Value::Object(obj)))
}

fn require_id_only(rest: Value) -> Result<u32, (StatusCode, String)> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct IdOnly {
        id: u32,
    }
    let parsed: IdOnly = serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid delete args: {e}")))?;
    Ok(parsed.id)
}

fn require_empty_object(rest: Value) -> Result<(), (StatusCode, String)> {
    match rest {
        Value::Object(m) if m.is_empty() => Ok(()),
        _ => Err((StatusCode::BAD_REQUEST, "unexpected extra arguments for list action".to_string())),
    }
}

pub(crate) fn mcp_manage_upw_loop(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let (action, rest) = extract_action_and_rest(args)?;
    match action.as_str() {
        "list" => {
            require_empty_object(rest)?;
            let items = list_upw_loops_inner(state)?;
            Ok(json!({ "upw_loops": items }))
        }
        "create" => {
            if !matches!(role, Role::Editor | Role::Admin) {
                return Err((StatusCode::FORBIDDEN, "Editor role required to create UPW loop".to_string()));
            }
            let req: CreateUpwLoopRequest =
                serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid UPW loop args: {e}")))?;
            let rec = create_upw_loop_inner(state, req)?;
            serde_json::to_value(rec).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        }
        "delete" => {
            if !matches!(role, Role::Editor | Role::Admin) {
                return Err((StatusCode::FORBIDDEN, "Editor role required to delete UPW loop".to_string()));
            }
            let id = require_id_only(rest)?;
            let removed = delete_upw_loop_inner(state, id, role)?;
            Ok(json!({ "deleted": removed }))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{other}'; expected list|create|delete"))),
    }
}

pub(crate) fn mcp_manage_lithography_pedestal(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let (action, rest) = extract_action_and_rest(args)?;
    match action.as_str() {
        "list" => {
            require_empty_object(rest)?;
            let items = list_lithography_pedestals_inner(state)?;
            Ok(json!({ "lithography_pedestals": items }))
        }
        "create" => {
            if !matches!(role, Role::Editor | Role::Admin) {
                return Err((StatusCode::FORBIDDEN, "Editor role required to create lithography pedestal".to_string()));
            }
            let req: CreateLithographyPedestalRequest =
                serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid lithography pedestal args: {e}")))?;
            let rec = create_lithography_pedestal_inner(state, req)?;
            serde_json::to_value(rec).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        }
        "delete" => {
            if !matches!(role, Role::Editor | Role::Admin) {
                return Err((StatusCode::FORBIDDEN, "Editor role required to delete lithography pedestal".to_string()));
            }
            let id = require_id_only(rest)?;
            let removed = delete_lithography_pedestal_inner(state, id, role)?;
            Ok(json!({ "deleted": removed }))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{other}'; expected list|create|delete"))),
    }
}

pub(crate) fn mcp_manage_fab_exhaust_scrubber(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let (action, rest) = extract_action_and_rest(args)?;
    match action.as_str() {
        "list" => {
            require_empty_object(rest)?;
            let items = list_fab_exhaust_scrubbers_inner(state)?;
            Ok(json!({ "fab_exhaust_scrubbers": items }))
        }
        "create" => {
            if !matches!(role, Role::Editor | Role::Admin) {
                return Err((StatusCode::FORBIDDEN, "Editor role required to create fab exhaust scrubber".to_string()));
            }
            let req: CreateFabExhaustScrubberRequest =
                serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid fab exhaust scrubber args: {e}")))?;
            let rec = create_fab_exhaust_scrubber_inner(state, req)?;
            serde_json::to_value(rec).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        }
        "delete" => {
            if !matches!(role, Role::Editor | Role::Admin) {
                return Err((StatusCode::FORBIDDEN, "Editor role required to delete fab exhaust scrubber".to_string()));
            }
            let id = require_id_only(rest)?;
            let removed = delete_fab_exhaust_scrubber_inner(state, id, role)?;
            Ok(json!({ "deleted": removed }))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{other}'; expected list|create|delete"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phase101_unit_nan_inf_full_field_sweep_and_fab_physics() {
        let base_ul = CreateUpwLoopRequest {
            name: "UL".to_string(),
            piping_material: UpwPipingMaterial::PvdfHp,
            loop_flow_m3_h: 40.0,
            pipe_inner_diameter_mm: 80.0,
            loop_length_m: 300.0,
            water_temp_c: 22.0,
            max_dead_leg_mm: 12.0,
            branch_diameter_mm: 20.0,
            resistivity_mohm_cm: 18.24,
            toc_ppb: 0.45,
            locked: false,
        };
        assert!(compute_upw_loop(&base_ul).expect("valid ul").upw_compliant);
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            for field in 0..8 {
                let mut r = base_ul.clone();
                match field {
                    0 => r.loop_flow_m3_h = bad,
                    1 => r.pipe_inner_diameter_mm = bad,
                    2 => r.loop_length_m = bad,
                    3 => r.water_temp_c = bad,
                    4 => r.max_dead_leg_mm = bad,
                    5 => r.branch_diameter_mm = bad,
                    6 => r.resistivity_mohm_cm = bad,
                    _ => r.toc_ppb = bad,
                }
                assert!(compute_upw_loop(&r).is_err(), "UL field {field} must reject {bad}");
            }
        }

        let base_vf = CreateLithographyPedestalRequest {
            name: "VF".to_string(),
            vc_class: VibrationCriterionClass::VcG,
            tool_mass_kg: 18000.0,
            isolator_stiffness_kn_m: 1200.0,
            damping_ratio: 0.08,
            floor_vibration_um_s: 12.0,
            disturbance_freq_hz: 12.0,
            waffle_slab_depth_m: 1.2,
            column_span_m: 7.2,
            locked: false,
        };
        assert!(compute_lithography_pedestal(&base_vf).expect("valid vf").vc_compliant);
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            for field in 0..7 {
                let mut r = base_vf.clone();
                match field {
                    0 => r.tool_mass_kg = bad,
                    1 => r.isolator_stiffness_kn_m = bad,
                    2 => r.damping_ratio = bad,
                    3 => r.floor_vibration_um_s = bad,
                    4 => r.disturbance_freq_hz = bad,
                    5 => r.waffle_slab_depth_m = bad,
                    _ => r.column_span_m = bad,
                }
                assert!(compute_lithography_pedestal(&r).is_err(), "VF field {field} must reject {bad}");
            }
        }

        let base_ex = CreateFabExhaustScrubberRequest {
            name: "EX".to_string(),
            exhaust_stream: FabExhaustStream::SolventVoc,
            gas_flow_m3_h: 36000.0,
            column_diameter_m: 2.6,
            packing_height_m: 4.0,
            htu_m: 0.65,
            liquid_recirc_l_min: 1200.0,
            inlet_conc_ppm: 1500.0,
            lfl_ppm: 20000.0,
            absorption_factor: 4.0,
            thermal_pou_abatement: false,
            locked: false,
        };
        assert!(compute_fab_exhaust_scrubber(&base_ex).expect("valid ex").scrubber_compliant);
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            for field in 0..8 {
                let mut r = base_ex.clone();
                match field {
                    0 => r.gas_flow_m3_h = bad,
                    1 => r.column_diameter_m = bad,
                    2 => r.packing_height_m = bad,
                    3 => r.htu_m = bad,
                    4 => r.liquid_recirc_l_min = bad,
                    5 => r.inlet_conc_ppm = bad,
                    6 => r.lfl_ppm = bad,
                    _ => r.absorption_factor = bad,
                }
                let err = compute_fab_exhaust_scrubber(&r).err().expect("EX field must reject non-finite");
                assert!(err.1.contains("finite"), "expected finite message, got {}", err.1);
            }
        }

        // Exact boundary & finite-invalid checks
        let mut ul_edge = base_ul.clone();
        ul_edge.resistivity_mohm_cm = 18.2;
        ul_edge.toc_ppb = 1.0;
        ul_edge.max_dead_leg_mm = 40.0; // L/D == 2.0 exact inclusive
        assert!(compute_upw_loop(&ul_edge).expect("ul inclusive boundary").upw_compliant);
        ul_edge.name = "é".repeat(120); // 120 Unicode chars (240 UTF-8 bytes) must be accepted
        assert!(compute_upw_loop(&ul_edge).is_ok());
        ul_edge.name = "é".repeat(121);
        assert!(compute_upw_loop(&ul_edge).is_err());

        // Kremser-Colburn A=1.0 singularity limit: penetration = 1/(1+NTU)
        let mut ex_a1 = base_ex;
        ex_a1.absorption_factor = 1.0;
        let out_a1 = compute_fab_exhaust_scrubber(&ex_a1).expect("A=1.0 smooth limit");
        let expected_eta = (1.0 - 1.0 / (1.0 + 4.0 / 0.65)) * 100.0;
        assert!((out_a1.removal_efficiency_pct - expected_eta).abs() < 0.01);
        assert!(!out_a1.scrubber_compliant);
    }
}
