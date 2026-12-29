//! Phase 102: Biopharmaceutical cGMP Sterile Manufacturing & Process Facilities Suite (306 -> 309 MCP tools).
//! - BG #307: `revcraft_manage_bioreactor_vessel` (`/api/studio/biopharma-gmp/bioreactor-vessels`)
//!   ASME BPE-2022 / ISPE Baseline Guide Vol. 6 stirred-tank bioreactor sizing: liquid aspect ratio
//!   (H/D in 1.2..=4.0), impeller tip speed shear screening (<= 4.5 m/s mammalian/single-use,
//!   <= 8.0 m/s microbial/yeast), ungassed impeller power & volumetric power input (P/V, upper bound),
//!   Van't Riet screening k_L a & OTR_max (C* = 0.21 mmol/L at 37 C, C_L = 0 conservative heat basis),
//!   metabolic + agitation heat load vs. cooling jacket capacity, and cGMP compliance.
//! - WF #308: `revcraft_manage_wfi_still_loop` (`/api/studio/biopharma-gmp/wfi-still-loops`)
//!   USP <1231> / EU GMP Annex 1 / ASME BPE Water for Injection (WFI) multi-effect distillation
//!   still conceptual steam economy, insulated recirculation loop heat loss, turbulent velocity & Reynolds
//!   number (v >= 1.0 m/s, Re >= 4000), sanitization mode temperature check (>= 80 C hot
//!   self-sanitizing or <= 25 C ambient ozonated), dead-leg ratio (L/D <= 2.0), and USP <645> Stage 1
//!   temperature-compensated (25 C) conductivity (<= 1.3 uS/cm), TOC (<= 500 ppb), and endotoxin
//!   (<= 0.25 EU/mL) compliance.
//! - SI #309: `revcraft_manage_sterile_isolator` (`/api/studio/biopharma-gmp/sterile-isolators`)
//!   EU GMP Annex 1 (2022) / ISO 14644-7 / PDA TR 34 Grade A aseptic/containment isolator:
//!   unidirectional airflow velocity (0.36..=0.54 m/s), air changes per hour (ACH), pressure
//!   cascade (>= +15 Pa positive aseptic or <= -15 Pa negative containment), ISO 14644-7 Class 2
//!   hourly leak rate (<= 0.25 %/h), and VHP 6-log Geobacillus stearothermophilus spore kill
//!   with 85% dry-vapor condensation margin (35% w/w H2O2 equilibrium ~400 ppm at 20 C).

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use revcraft_cloud_workshare::Role;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::f64::consts::PI;

use crate::{StudioCommand, StudioState, require_studio_role, require_studio_role_with_member_role};

pub(crate) const MAX_PHASE102_RECORDS: usize = 512;
const BROTH_DENSITY_KG_M3: f64 = 1015.0;
const O2_SAT_MMOL_L: f64 = 0.21;
const METABOLIC_HEAT_KJ_PER_MOL_O2: f64 = 460.0;
const MED_EFFICIENCY_FACTOR: f64 = 0.85;
const PIPE_INSULATION_K_W_MK: f64 = 0.038;
const PIPE_INSULATION_THICK_M: f64 = 0.050;
const AMBIENT_TEMP_C: f64 = 22.0;
const VHP_D_CT_PPM_MIN: f64 = 1500.0;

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

fn water_density_kg_m3(temp_c: f64) -> f64 {
    let dt = temp_c - 4.0;
    (999.84 - 0.064 * dt - 0.0046 * dt * dt).clamp(955.0, 1000.0)
}

fn water_viscosity_pa_s(temp_c: f64) -> f64 {
    let t_k = temp_c + 273.15;
    2.414e-5 * 10_f64.powf(247.8 / (t_k - 140.0))
}

// ---------------------------------------------------------------------------
// Tool #307 (BG): cGMP Stirred-Tank Bioreactor Vessel
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BioreactorCultureType {
    MammalianCho,
    MicrobialEcoli,
    YeastPichia,
    SingleUsePerfusion,
}

impl BioreactorCultureType {
    fn max_tip_speed_m_s(self) -> f64 {
        match self {
            Self::MammalianCho | Self::SingleUsePerfusion => 4.5,
            Self::MicrobialEcoli | Self::YeastPichia => 8.0,
        }
    }

    fn min_kla_h_inv(self) -> f64 {
        match self {
            Self::MammalianCho | Self::SingleUsePerfusion => 15.0,
            Self::MicrobialEcoli | Self::YeastPichia => 100.0,
        }
    }

    fn vant_riet_params(self) -> (f64, f64, f64) {
        match self {
            Self::MammalianCho | Self::SingleUsePerfusion => (0.002, 0.7, 0.2),
            Self::MicrobialEcoli | Self::YeastPichia => (0.026, 0.4, 0.5),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateBioreactorVesselRequest {
    pub name: String,
    pub culture_type: BioreactorCultureType,
    pub working_volume_m3: f64,
    pub vessel_diameter_m: f64,
    pub impeller_diameter_m: f64,
    pub agitation_rpm: f64,
    pub power_number_np: f64,
    pub sparge_rate_vvm: f64,
    pub cooling_capacity_kw: f64,
    #[serde(default)]
    pub locked: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BioreactorVesselRecord {
    pub id: u32,
    pub name: String,
    pub culture_type: BioreactorCultureType,
    pub working_volume_m3: f64,
    pub vessel_diameter_m: f64,
    pub impeller_diameter_m: f64,
    pub agitation_rpm: f64,
    pub power_number_np: f64,
    pub sparge_rate_vvm: f64,
    pub cooling_capacity_kw: f64,
    pub locked: bool,
    pub liquid_height_m: f64,
    pub aspect_ratio_hd: f64,
    pub impeller_tip_speed_m_s: f64,
    pub agitation_power_kw: f64,
    pub volumetric_power_w_m3: f64,
    pub superficial_gas_velocity_m_s: f64,
    pub kla_h_inv: f64,
    pub otr_mmol_l_h: f64,
    pub total_heat_load_kw: f64,
    pub gmp_compliant: bool,
}

struct BioreactorComputed {
    name: String,
    liquid_height_m: f64,
    aspect_ratio_hd: f64,
    impeller_tip_speed_m_s: f64,
    agitation_power_kw: f64,
    volumetric_power_w_m3: f64,
    superficial_gas_velocity_m_s: f64,
    kla_h_inv: f64,
    otr_mmol_l_h: f64,
    total_heat_load_kw: f64,
    gmp_compliant: bool,
}

fn compute_bioreactor_vessel(req: &CreateBioreactorVesselRequest) -> Result<BioreactorComputed, (StatusCode, String)> {
    let name = validate_name(&req.name)?;
    let vol_m3 = validate_finite_range(req.working_volume_m3, 0.05, 200.0, "working_volume_m3")?;
    let d_tank = validate_finite_range(req.vessel_diameter_m, 0.3, 6.0, "vessel_diameter_m")?;
    let d_imp = validate_finite_range(req.impeller_diameter_m, 0.06, 3.9, "impeller_diameter_m")?;
    if d_imp < 0.20 * d_tank || d_imp > 0.65 * d_tank {
        return Err((StatusCode::BAD_REQUEST, "impeller_diameter_m must be within [0.20, 0.65] * vessel_diameter_m".to_string()));
    }
    let rpm = validate_finite_range(req.agitation_rpm, 10.0, 1500.0, "agitation_rpm")?;
    let np = validate_finite_range(req.power_number_np, 0.5, 10.0, "power_number_np")?;
    let vvm = validate_finite_range(req.sparge_rate_vvm, 0.01, 3.0, "sparge_rate_vvm")?;
    let cool_kw = validate_finite_range(req.cooling_capacity_kw, 0.5, 20_000.0, "cooling_capacity_kw")?;

    let area_m2 = 0.25 * PI * d_tank * d_tank;
    let h_m = vol_m3 / area_m2;
    let hd = h_m / d_tank;

    let n_rps = rpm / 60.0;
    let tip_speed = PI * n_rps * d_imp;
    let power_w = np * BROTH_DENSITY_KG_M3 * n_rps.powi(3) * d_imp.powi(5);
    let p_v = power_w / vol_m3;
    let agit_kw = power_w / 1000.0;

    let q_gas_m3_s = (vvm * vol_m3) / 60.0;
    let v_s = q_gas_m3_s / area_m2;

    let (c_vr, alpha, beta) = req.culture_type.vant_riet_params();
    let kla_s_inv = c_vr * p_v.powf(alpha) * v_s.powf(beta);
    let kla_h_inv = kla_s_inv * 3600.0;
    let otr = kla_h_inv * O2_SAT_MMOL_L;
    let q_met_kw = (otr * vol_m3 * METABOLIC_HEAT_KJ_PER_MOL_O2) / 3600.0;
    let total_heat_kw = q_met_kw + agit_kw;

    let gmp_compliant = (1.2..=4.0).contains(&hd)
        && tip_speed <= req.culture_type.max_tip_speed_m_s()
        && kla_h_inv >= req.culture_type.min_kla_h_inv()
        && cool_kw >= total_heat_kw;

    Ok(BioreactorComputed {
        name,
        liquid_height_m: round_n(h_m, 3),
        aspect_ratio_hd: round_n(hd, 3),
        impeller_tip_speed_m_s: round_n(tip_speed, 4),
        agitation_power_kw: round_n(agit_kw, 3),
        volumetric_power_w_m3: round_n(p_v, 2),
        superficial_gas_velocity_m_s: round_n(v_s, 5),
        kla_h_inv: round_n(kla_h_inv, 2),
        otr_mmol_l_h: round_n(otr, 3),
        total_heat_load_kw: round_n(total_heat_kw, 3),
        gmp_compliant,
    })
}

pub(crate) fn list_bioreactor_vessels_inner(state: &StudioState) -> Result<Vec<BioreactorVesselRecord>, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    Ok(cat.bioreactor_vessels.clone())
}

pub(crate) fn create_bioreactor_vessel_inner(
    state: &StudioState,
    req: CreateBioreactorVesselRequest,
) -> Result<BioreactorVesselRecord, (StatusCode, String)> {
    let computed = compute_bioreactor_vessel(&req)?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    if cat.bioreactor_vessels.len() >= MAX_PHASE102_RECORDS {
        return Err((StatusCode::BAD_REQUEST, format!("maximum {MAX_PHASE102_RECORDS} bioreactor vessels reached")));
    }
    let next_id = cat
        .bioreactor_vessels
        .iter()
        .map(|x| x.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "bioreactor vessel id overflow".to_string()))?;
    let rec = BioreactorVesselRecord {
        id: next_id,
        name: computed.name,
        culture_type: req.culture_type,
        working_volume_m3: req.working_volume_m3,
        vessel_diameter_m: req.vessel_diameter_m,
        impeller_diameter_m: req.impeller_diameter_m,
        agitation_rpm: req.agitation_rpm,
        power_number_np: req.power_number_np,
        sparge_rate_vvm: req.sparge_rate_vvm,
        cooling_capacity_kw: req.cooling_capacity_kw,
        locked: req.locked,
        liquid_height_m: computed.liquid_height_m,
        aspect_ratio_hd: computed.aspect_ratio_hd,
        impeller_tip_speed_m_s: computed.impeller_tip_speed_m_s,
        agitation_power_kw: computed.agitation_power_kw,
        volumetric_power_w_m3: computed.volumetric_power_w_m3,
        superficial_gas_velocity_m_s: computed.superficial_gas_velocity_m_s,
        kla_h_inv: computed.kla_h_inv,
        otr_mmol_l_h: computed.otr_mmol_l_h,
        total_heat_load_kw: computed.total_heat_load_kw,
        gmp_compliant: computed.gmp_compliant,
    };
    let before = cat.bioreactor_vessels.clone();
    cat.bioreactor_vessels.push(rec.clone());
    let after = cat.bioreactor_vessels.clone();
    hist.push_undo(StudioCommand::BioreactorVesselsMutated { before, after });
    Ok(rec)
}

pub(crate) fn delete_bioreactor_vessel_inner(
    state: &StudioState,
    id: u32,
    role: Role,
) -> Result<BioreactorVesselRecord, (StatusCode, String)> {
    if id == 0 {
        return Err((StatusCode::BAD_REQUEST, "id must be >= 1".to_string()));
    }
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let idx = cat
        .bioreactor_vessels
        .iter()
        .position(|x| x.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("bioreactor vessel {id} not found")))?;
    if cat.bioreactor_vessels[idx].locked && role != Role::Admin {
        return Err((StatusCode::CONFLICT, format!("bioreactor vessel {id} is locked; Admin role required")));
    }
    let before = cat.bioreactor_vessels.clone();
    let removed = cat.bioreactor_vessels.remove(idx);
    let after = cat.bioreactor_vessels.clone();
    hist.push_undo(StudioCommand::BioreactorVesselsMutated { before, after });
    Ok(removed)
}

pub(crate) async fn api_list_bioreactor_vessels(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Vec<BioreactorVesselRecord>>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(list_bioreactor_vessels_inner(&state)?))
}

pub(crate) async fn api_create_bioreactor_vessel(
    State(state): State<StudioState>,
    headers: HeaderMap,
    payload: Result<Json<CreateBioreactorVesselRequest>, axum::extract::rejection::JsonRejection>,
) -> Result<(StatusCode, Json<BioreactorVesselRecord>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let Json(req) = payload.map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid bioreactor vessel payload: {e}")))?;
    Ok((StatusCode::CREATED, Json(create_bioreactor_vessel_inner(&state, req)?)))
}

pub(crate) async fn api_delete_bioreactor_vessel(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let (_, role) = require_studio_role_with_member_role(&state, &headers, Role::Editor)?;
    let removed = delete_bioreactor_vessel_inner(&state, id, role)?;
    Ok(Json(json!({ "deleted": removed })))
}

// ---------------------------------------------------------------------------
// Tool #308 (WF): WFI Multi-Effect Still & Hot/Ozonated Distribution Loop
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WfiSanitizationMode {
    HotSelfSanitizing,
    AmbientOzonated,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateWfiStillLoopRequest {
    pub name: String,
    pub sanitization_mode: WfiSanitizationMode,
    pub still_capacity_l_h: f64,
    pub med_effects: u32,
    pub loop_flow_m3_h: f64,
    pub pipe_inner_diameter_mm: f64,
    pub loop_length_m: f64,
    pub loop_temp_c: f64,
    pub max_dead_leg_mm: f64,
    pub branch_diameter_mm: f64,
    pub conductivity_us_cm: f64,
    pub toc_ppb: f64,
    pub endotoxin_eu_ml: f64,
    #[serde(default)]
    pub locked: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WfiStillLoopRecord {
    pub id: u32,
    pub name: String,
    pub sanitization_mode: WfiSanitizationMode,
    pub still_capacity_l_h: f64,
    pub med_effects: u32,
    pub loop_flow_m3_h: f64,
    pub pipe_inner_diameter_mm: f64,
    pub loop_length_m: f64,
    pub loop_temp_c: f64,
    pub max_dead_leg_mm: f64,
    pub branch_diameter_mm: f64,
    pub conductivity_us_cm: f64,
    pub toc_ppb: f64,
    pub endotoxin_eu_ml: f64,
    pub locked: bool,
    pub plant_steam_kg_h: f64,
    pub velocity_m_s: f64,
    pub reynolds_number: f64,
    pub dead_leg_ratio: f64,
    pub heat_loss_kw: f64,
    pub temp_compliant: bool,
    pub wfi_compliant: bool,
}

struct WfiLoopComputed {
    name: String,
    plant_steam_kg_h: f64,
    velocity_m_s: f64,
    reynolds_number: f64,
    dead_leg_ratio: f64,
    heat_loss_kw: f64,
    temp_compliant: bool,
    wfi_compliant: bool,
}

fn compute_wfi_still_loop(req: &CreateWfiStillLoopRequest) -> Result<WfiLoopComputed, (StatusCode, String)> {
    let name = validate_name(&req.name)?;
    let cap_l_h = validate_finite_range(req.still_capacity_l_h, 50.0, 50_000.0, "still_capacity_l_h")?;
    if !(3..=10).contains(&req.med_effects) {
        return Err((StatusCode::BAD_REQUEST, "med_effects must be within [3, 10]".to_string()));
    }
    let q_m3_h = validate_finite_range(req.loop_flow_m3_h, 0.5, 500.0, "loop_flow_m3_h")?;
    let d_mm = validate_finite_range(req.pipe_inner_diameter_mm, 12.0, 200.0, "pipe_inner_diameter_mm")?;
    let length_m = validate_finite_range(req.loop_length_m, 10.0, 3000.0, "loop_length_m")?;
    let temp_c = validate_finite_range(req.loop_temp_c, 15.0, 95.0, "loop_temp_c")?;
    let dead_leg_mm = validate_finite_range(req.max_dead_leg_mm, 0.0, 1000.0, "max_dead_leg_mm")?;
    let branch_d_mm = validate_finite_range(req.branch_diameter_mm, 6.0, 150.0, "branch_diameter_mm")?;
    if branch_d_mm > d_mm {
        return Err((StatusCode::BAD_REQUEST, "branch_diameter_mm must be <= pipe_inner_diameter_mm".to_string()));
    }
    let cond = validate_finite_range(req.conductivity_us_cm, 0.05, 20.0, "conductivity_us_cm")?;
    let toc = validate_finite_range(req.toc_ppb, 0.0, 2000.0, "toc_ppb")?;
    let endo = validate_finite_range(req.endotoxin_eu_ml, 0.0, 5.0, "endotoxin_eu_ml")?;

    let steam_kg_h = cap_l_h / (MED_EFFICIENCY_FACTOR * f64::from(req.med_effects));
    let d_m = d_mm / 1000.0;
    let area = 0.25 * PI * d_m * d_m;
    let vel = (q_m3_h / 3600.0) / area;
    let rho = water_density_kg_m3(temp_c);
    let mu = water_viscosity_pa_s(temp_c);
    let re = (rho * vel * d_m) / mu;

    let dead_leg_ratio = dead_leg_mm / branch_d_mm;
    let r_i = 0.5 * d_m;
    let r_o = r_i + PIPE_INSULATION_THICK_M;
    let delta_t = (temp_c - AMBIENT_TEMP_C).max(0.0);
    let heat_loss_kw = (2.0 * PI * PIPE_INSULATION_K_W_MK * length_m * delta_t) / ((r_o / r_i).ln() * 1000.0);

    let temp_compliant = match req.sanitization_mode {
        WfiSanitizationMode::HotSelfSanitizing => temp_c >= 80.0,
        WfiSanitizationMode::AmbientOzonated => temp_c <= 25.0,
    };

    let wfi_compliant =
        vel >= 1.0 && re >= 4000.0 && temp_compliant && dead_leg_ratio <= 2.0 && cond <= 1.3 && toc <= 500.0 && endo <= 0.25;

    Ok(WfiLoopComputed {
        name,
        plant_steam_kg_h: round_n(steam_kg_h, 2),
        velocity_m_s: round_n(vel, 4),
        reynolds_number: round_n(re, 1),
        dead_leg_ratio: round_n(dead_leg_ratio, 3),
        heat_loss_kw: round_n(heat_loss_kw, 3),
        temp_compliant,
        wfi_compliant,
    })
}

pub(crate) fn list_wfi_still_loops_inner(state: &StudioState) -> Result<Vec<WfiStillLoopRecord>, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    Ok(cat.wfi_still_loops.clone())
}

pub(crate) fn create_wfi_still_loop_inner(
    state: &StudioState,
    req: CreateWfiStillLoopRequest,
) -> Result<WfiStillLoopRecord, (StatusCode, String)> {
    let computed = compute_wfi_still_loop(&req)?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    if cat.wfi_still_loops.len() >= MAX_PHASE102_RECORDS {
        return Err((StatusCode::BAD_REQUEST, format!("maximum {MAX_PHASE102_RECORDS} WFI still loops reached")));
    }
    let next_id = cat
        .wfi_still_loops
        .iter()
        .map(|x| x.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "WFI still loop id overflow".to_string()))?;
    let rec = WfiStillLoopRecord {
        id: next_id,
        name: computed.name,
        sanitization_mode: req.sanitization_mode,
        still_capacity_l_h: req.still_capacity_l_h,
        med_effects: req.med_effects,
        loop_flow_m3_h: req.loop_flow_m3_h,
        pipe_inner_diameter_mm: req.pipe_inner_diameter_mm,
        loop_length_m: req.loop_length_m,
        loop_temp_c: req.loop_temp_c,
        max_dead_leg_mm: req.max_dead_leg_mm,
        branch_diameter_mm: req.branch_diameter_mm,
        conductivity_us_cm: req.conductivity_us_cm,
        toc_ppb: req.toc_ppb,
        endotoxin_eu_ml: req.endotoxin_eu_ml,
        locked: req.locked,
        plant_steam_kg_h: computed.plant_steam_kg_h,
        velocity_m_s: computed.velocity_m_s,
        reynolds_number: computed.reynolds_number,
        dead_leg_ratio: computed.dead_leg_ratio,
        heat_loss_kw: computed.heat_loss_kw,
        temp_compliant: computed.temp_compliant,
        wfi_compliant: computed.wfi_compliant,
    };
    let before = cat.wfi_still_loops.clone();
    cat.wfi_still_loops.push(rec.clone());
    let after = cat.wfi_still_loops.clone();
    hist.push_undo(StudioCommand::WfiStillLoopsMutated { before, after });
    Ok(rec)
}

pub(crate) fn delete_wfi_still_loop_inner(state: &StudioState, id: u32, role: Role) -> Result<WfiStillLoopRecord, (StatusCode, String)> {
    if id == 0 {
        return Err((StatusCode::BAD_REQUEST, "id must be >= 1".to_string()));
    }
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let idx = cat
        .wfi_still_loops
        .iter()
        .position(|x| x.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("WFI still loop {id} not found")))?;
    if cat.wfi_still_loops[idx].locked && role != Role::Admin {
        return Err((StatusCode::CONFLICT, format!("WFI still loop {id} is locked; Admin role required")));
    }
    let before = cat.wfi_still_loops.clone();
    let removed = cat.wfi_still_loops.remove(idx);
    let after = cat.wfi_still_loops.clone();
    hist.push_undo(StudioCommand::WfiStillLoopsMutated { before, after });
    Ok(removed)
}

pub(crate) async fn api_list_wfi_still_loops(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Vec<WfiStillLoopRecord>>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(list_wfi_still_loops_inner(&state)?))
}

pub(crate) async fn api_create_wfi_still_loop(
    State(state): State<StudioState>,
    headers: HeaderMap,
    payload: Result<Json<CreateWfiStillLoopRequest>, axum::extract::rejection::JsonRejection>,
) -> Result<(StatusCode, Json<WfiStillLoopRecord>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let Json(req) = payload.map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid WFI still loop payload: {e}")))?;
    Ok((StatusCode::CREATED, Json(create_wfi_still_loop_inner(&state, req)?)))
}

pub(crate) async fn api_delete_wfi_still_loop(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let (_, role) = require_studio_role_with_member_role(&state, &headers, Role::Editor)?;
    let removed = delete_wfi_still_loop_inner(&state, id, role)?;
    Ok(Json(json!({ "deleted": removed })))
}

// ---------------------------------------------------------------------------
// Tool #309 (SI): EU GMP Annex 1 Grade A Sterile Isolator & VHP Suite
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IsolatorMode {
    PositiveAseptic,
    NegativeContainment,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateSterileIsolatorRequest {
    pub name: String,
    pub isolator_mode: IsolatorMode,
    pub chamber_volume_m3: f64,
    pub hepa_face_area_m2: f64,
    pub supply_airflow_m3_h: f64,
    pub diff_pressure_pa: f64,
    pub hourly_leak_rate_pct: f64,
    pub vhp_conc_ppm: f64,
    pub vhp_dwell_min: f64,
    pub chamber_temp_c: f64,
    #[serde(default)]
    pub locked: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SterileIsolatorRecord {
    pub id: u32,
    pub name: String,
    pub isolator_mode: IsolatorMode,
    pub chamber_volume_m3: f64,
    pub hepa_face_area_m2: f64,
    pub supply_airflow_m3_h: f64,
    pub diff_pressure_pa: f64,
    pub hourly_leak_rate_pct: f64,
    pub vhp_conc_ppm: f64,
    pub vhp_dwell_min: f64,
    pub chamber_temp_c: f64,
    pub locked: bool,
    pub udaf_velocity_m_s: f64,
    pub air_changes_per_hour: f64,
    pub vhp_ct_ppm_min: f64,
    pub vhp_log_reduction: f64,
    pub vhp_saturation_ppm: f64,
    pub condensation_risk: bool,
    pub pressure_compliant: bool,
    pub isolator_compliant: bool,
}

struct SterileIsolatorComputed {
    name: String,
    udaf_velocity_m_s: f64,
    air_changes_per_hour: f64,
    vhp_ct_ppm_min: f64,
    vhp_log_reduction: f64,
    vhp_saturation_ppm: f64,
    condensation_risk: bool,
    pressure_compliant: bool,
    isolator_compliant: bool,
}

fn compute_sterile_isolator(req: &CreateSterileIsolatorRequest) -> Result<SterileIsolatorComputed, (StatusCode, String)> {
    let name = validate_name(&req.name)?;
    let vol_m3 = validate_finite_range(req.chamber_volume_m3, 0.5, 100.0, "chamber_volume_m3")?;
    let hepa_m2 = validate_finite_range(req.hepa_face_area_m2, 0.2, 40.0, "hepa_face_area_m2")?;
    let flow_m3_h = validate_finite_range(req.supply_airflow_m3_h, 100.0, 100_000.0, "supply_airflow_m3_h")?;
    let dp_pa = validate_finite_range(req.diff_pressure_pa, -100.0, 100.0, "diff_pressure_pa")?;
    let leak_pct = validate_finite_range(req.hourly_leak_rate_pct, 0.0, 5.0, "hourly_leak_rate_pct")?;
    let vhp_ppm = validate_finite_range(req.vhp_conc_ppm, 50.0, 2000.0, "vhp_conc_ppm")?;
    let dwell_min = validate_finite_range(req.vhp_dwell_min, 5.0, 240.0, "vhp_dwell_min")?;
    let temp_c = validate_finite_range(req.chamber_temp_c, 18.0, 45.0, "chamber_temp_c")?;

    let v_udaf = (flow_m3_h / 3600.0) / hepa_m2;
    let ach = flow_m3_h / vol_m3;
    let ct = vhp_ppm * dwell_min;
    let log_red = ct / VHP_D_CT_PPM_MIN;
    // 35% w/w H2O2 humidified dry-vapor saturation onset (~400 ppm at 20 C, ~6.8%/C slope; PDA TR 34 / Vaisala)
    let vhp_sat = 400.0 * ((temp_c - 20.0) * 0.068).exp();
    let condensation_risk = vhp_ppm >= 0.85 * vhp_sat;

    let pressure_compliant = match req.isolator_mode {
        IsolatorMode::PositiveAseptic => dp_pa >= 15.0,
        IsolatorMode::NegativeContainment => dp_pa <= -15.0,
    };

    // ISO 14644-7 Class 2 hourly volume-loss leak rate <= 0.25 %/h
    let isolator_compliant =
        (0.36..=0.54).contains(&v_udaf) && pressure_compliant && leak_pct <= 0.25 && log_red >= 6.0 && !condensation_risk;

    Ok(SterileIsolatorComputed {
        name,
        udaf_velocity_m_s: round_n(v_udaf, 4),
        air_changes_per_hour: round_n(ach, 1),
        vhp_ct_ppm_min: round_n(ct, 1),
        vhp_log_reduction: round_n(log_red, 2),
        vhp_saturation_ppm: round_n(vhp_sat, 1),
        condensation_risk,
        pressure_compliant,
        isolator_compliant,
    })
}

pub(crate) fn list_sterile_isolators_inner(state: &StudioState) -> Result<Vec<SterileIsolatorRecord>, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    Ok(cat.sterile_isolators.clone())
}

pub(crate) fn create_sterile_isolator_inner(
    state: &StudioState,
    req: CreateSterileIsolatorRequest,
) -> Result<SterileIsolatorRecord, (StatusCode, String)> {
    let computed = compute_sterile_isolator(&req)?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    if cat.sterile_isolators.len() >= MAX_PHASE102_RECORDS {
        return Err((StatusCode::BAD_REQUEST, format!("maximum {MAX_PHASE102_RECORDS} sterile isolators reached")));
    }
    let next_id = cat
        .sterile_isolators
        .iter()
        .map(|x| x.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "sterile isolator id overflow".to_string()))?;
    let rec = SterileIsolatorRecord {
        id: next_id,
        name: computed.name,
        isolator_mode: req.isolator_mode,
        chamber_volume_m3: req.chamber_volume_m3,
        hepa_face_area_m2: req.hepa_face_area_m2,
        supply_airflow_m3_h: req.supply_airflow_m3_h,
        diff_pressure_pa: req.diff_pressure_pa,
        hourly_leak_rate_pct: req.hourly_leak_rate_pct,
        vhp_conc_ppm: req.vhp_conc_ppm,
        vhp_dwell_min: req.vhp_dwell_min,
        chamber_temp_c: req.chamber_temp_c,
        locked: req.locked,
        udaf_velocity_m_s: computed.udaf_velocity_m_s,
        air_changes_per_hour: computed.air_changes_per_hour,
        vhp_ct_ppm_min: computed.vhp_ct_ppm_min,
        vhp_log_reduction: computed.vhp_log_reduction,
        vhp_saturation_ppm: computed.vhp_saturation_ppm,
        condensation_risk: computed.condensation_risk,
        pressure_compliant: computed.pressure_compliant,
        isolator_compliant: computed.isolator_compliant,
    };
    let before = cat.sterile_isolators.clone();
    cat.sterile_isolators.push(rec.clone());
    let after = cat.sterile_isolators.clone();
    hist.push_undo(StudioCommand::SterileIsolatorsMutated { before, after });
    Ok(rec)
}

pub(crate) fn delete_sterile_isolator_inner(
    state: &StudioState,
    id: u32,
    role: Role,
) -> Result<SterileIsolatorRecord, (StatusCode, String)> {
    if id == 0 {
        return Err((StatusCode::BAD_REQUEST, "id must be >= 1".to_string()));
    }
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let idx = cat
        .sterile_isolators
        .iter()
        .position(|x| x.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("sterile isolator {id} not found")))?;
    if cat.sterile_isolators[idx].locked && role != Role::Admin {
        return Err((StatusCode::CONFLICT, format!("sterile isolator {id} is locked; Admin role required")));
    }
    let before = cat.sterile_isolators.clone();
    let removed = cat.sterile_isolators.remove(idx);
    let after = cat.sterile_isolators.clone();
    hist.push_undo(StudioCommand::SterileIsolatorsMutated { before, after });
    Ok(removed)
}

pub(crate) async fn api_list_sterile_isolators(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Vec<SterileIsolatorRecord>>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(list_sterile_isolators_inner(&state)?))
}

pub(crate) async fn api_create_sterile_isolator(
    State(state): State<StudioState>,
    headers: HeaderMap,
    payload: Result<Json<CreateSterileIsolatorRequest>, axum::extract::rejection::JsonRejection>,
) -> Result<(StatusCode, Json<SterileIsolatorRecord>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let Json(req) = payload.map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid sterile isolator payload: {e}")))?;
    Ok((StatusCode::CREATED, Json(create_sterile_isolator_inner(&state, req)?)))
}

pub(crate) async fn api_delete_sterile_isolator(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let (_, role) = require_studio_role_with_member_role(&state, &headers, Role::Editor)?;
    let removed = delete_sterile_isolator_inner(&state, id, role)?;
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

pub(crate) fn mcp_manage_bioreactor_vessel(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let (action, rest) = extract_action_and_rest(args)?;
    match action.as_str() {
        "list" => {
            require_empty_object(rest)?;
            let items = list_bioreactor_vessels_inner(state)?;
            Ok(json!({ "bioreactor_vessels": items }))
        }
        "create" => {
            if !matches!(role, Role::Editor | Role::Admin) {
                return Err((StatusCode::FORBIDDEN, "Editor role required to create bioreactor vessel".to_string()));
            }
            let req: CreateBioreactorVesselRequest =
                serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid bioreactor vessel args: {e}")))?;
            let rec = create_bioreactor_vessel_inner(state, req)?;
            serde_json::to_value(rec).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        }
        "delete" => {
            if !matches!(role, Role::Editor | Role::Admin) {
                return Err((StatusCode::FORBIDDEN, "Editor role required to delete bioreactor vessel".to_string()));
            }
            let id = require_id_only(rest)?;
            let removed = delete_bioreactor_vessel_inner(state, id, role)?;
            Ok(json!({ "deleted": removed }))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{other}'; expected list|create|delete"))),
    }
}

pub(crate) fn mcp_manage_wfi_still_loop(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let (action, rest) = extract_action_and_rest(args)?;
    match action.as_str() {
        "list" => {
            require_empty_object(rest)?;
            let items = list_wfi_still_loops_inner(state)?;
            Ok(json!({ "wfi_still_loops": items }))
        }
        "create" => {
            if !matches!(role, Role::Editor | Role::Admin) {
                return Err((StatusCode::FORBIDDEN, "Editor role required to create WFI still loop".to_string()));
            }
            let req: CreateWfiStillLoopRequest =
                serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid WFI still loop args: {e}")))?;
            let rec = create_wfi_still_loop_inner(state, req)?;
            serde_json::to_value(rec).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        }
        "delete" => {
            if !matches!(role, Role::Editor | Role::Admin) {
                return Err((StatusCode::FORBIDDEN, "Editor role required to delete WFI still loop".to_string()));
            }
            let id = require_id_only(rest)?;
            let removed = delete_wfi_still_loop_inner(state, id, role)?;
            Ok(json!({ "deleted": removed }))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{other}'; expected list|create|delete"))),
    }
}

pub(crate) fn mcp_manage_sterile_isolator(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let (action, rest) = extract_action_and_rest(args)?;
    match action.as_str() {
        "list" => {
            require_empty_object(rest)?;
            let items = list_sterile_isolators_inner(state)?;
            Ok(json!({ "sterile_isolators": items }))
        }
        "create" => {
            if !matches!(role, Role::Editor | Role::Admin) {
                return Err((StatusCode::FORBIDDEN, "Editor role required to create sterile isolator".to_string()));
            }
            let req: CreateSterileIsolatorRequest =
                serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid sterile isolator args: {e}")))?;
            let rec = create_sterile_isolator_inner(state, req)?;
            serde_json::to_value(rec).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        }
        "delete" => {
            if !matches!(role, Role::Editor | Role::Admin) {
                return Err((StatusCode::FORBIDDEN, "Editor role required to delete sterile isolator".to_string()));
            }
            let id = require_id_only(rest)?;
            let removed = delete_sterile_isolator_inner(state, id, role)?;
            Ok(json!({ "deleted": removed }))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{other}'; expected list|create|delete"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phase102_unit_nan_inf_full_field_sweep_and_gmp_boundaries() {
        let base_bg = CreateBioreactorVesselRequest {
            name: "BG".to_string(),
            culture_type: BioreactorCultureType::MammalianCho,
            working_volume_m3: 2.0,
            vessel_diameter_m: 1.15,
            impeller_diameter_m: 0.46,
            agitation_rpm: 120.0,
            power_number_np: 1.7,
            sparge_rate_vvm: 0.15,
            cooling_capacity_kw: 25.0,
            locked: false,
        };
        assert!(compute_bioreactor_vessel(&base_bg).expect("valid bg").gmp_compliant);
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            for field in 0..7 {
                let mut r = base_bg.clone();
                match field {
                    0 => r.working_volume_m3 = bad,
                    1 => r.vessel_diameter_m = bad,
                    2 => r.impeller_diameter_m = bad,
                    3 => r.agitation_rpm = bad,
                    4 => r.power_number_np = bad,
                    5 => r.sparge_rate_vvm = bad,
                    _ => r.cooling_capacity_kw = bad,
                }
                let err = compute_bioreactor_vessel(&r).err().expect("BG must reject non-finite");
                assert!(err.1.contains("finite"));
            }
        }

        let base_wf = CreateWfiStillLoopRequest {
            name: "WF".to_string(),
            sanitization_mode: WfiSanitizationMode::HotSelfSanitizing,
            still_capacity_l_h: 4000.0,
            med_effects: 6,
            loop_flow_m3_h: 12.0,
            pipe_inner_diameter_mm: 50.0,
            loop_length_m: 250.0,
            loop_temp_c: 82.0,
            max_dead_leg_mm: 15.0,
            branch_diameter_mm: 20.0,
            conductivity_us_cm: 0.85,
            toc_ppb: 120.0,
            endotoxin_eu_ml: 0.05,
            locked: false,
        };
        assert!(compute_wfi_still_loop(&base_wf).expect("valid wf").wfi_compliant);
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            for field in 0..10 {
                let mut r = base_wf.clone();
                match field {
                    0 => r.still_capacity_l_h = bad,
                    1 => r.loop_flow_m3_h = bad,
                    2 => r.pipe_inner_diameter_mm = bad,
                    3 => r.loop_length_m = bad,
                    4 => r.loop_temp_c = bad,
                    5 => r.max_dead_leg_mm = bad,
                    6 => r.branch_diameter_mm = bad,
                    7 => r.conductivity_us_cm = bad,
                    8 => r.toc_ppb = bad,
                    _ => r.endotoxin_eu_ml = bad,
                }
                let err = compute_wfi_still_loop(&r).err().expect("WF must reject non-finite");
                assert!(err.1.contains("finite"));
            }
        }

        let base_si = CreateSterileIsolatorRequest {
            name: "SI".to_string(),
            isolator_mode: IsolatorMode::PositiveAseptic,
            chamber_volume_m3: 12.0,
            hepa_face_area_m2: 6.0,
            supply_airflow_m3_h: 9720.0,
            diff_pressure_pa: 25.0,
            hourly_leak_rate_pct: 0.18,
            vhp_conc_ppm: 380.0,
            vhp_dwell_min: 30.0,
            chamber_temp_c: 24.0,
            locked: false,
        };
        assert!(compute_sterile_isolator(&base_si).expect("valid si").isolator_compliant);
        let mut si_edge = base_si.clone();
        si_edge.hourly_leak_rate_pct = 0.25;
        assert!(compute_sterile_isolator(&si_edge).expect("Class 2 inclusive 0.25").isolator_compliant);
        si_edge.hourly_leak_rate_pct = 0.26;
        assert!(!compute_sterile_isolator(&si_edge).expect("Class 2 breach 0.26").isolator_compliant);
        let mut si_cond = base_si.clone();
        si_cond.vhp_conc_ppm = 460.0; // >= 85% of ~524.8 ppm at 24 C
        let si_cond_res = compute_sterile_isolator(&si_cond).expect("VHP condensation margin");
        assert!(si_cond_res.condensation_risk);
        assert!(!si_cond_res.isolator_compliant);
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            for field in 0..8 {
                let mut r = base_si.clone();
                match field {
                    0 => r.chamber_volume_m3 = bad,
                    1 => r.hepa_face_area_m2 = bad,
                    2 => r.supply_airflow_m3_h = bad,
                    3 => r.diff_pressure_pa = bad,
                    4 => r.hourly_leak_rate_pct = bad,
                    5 => r.vhp_conc_ppm = bad,
                    6 => r.vhp_dwell_min = bad,
                    _ => r.chamber_temp_c = bad,
                }
                let err = compute_sterile_isolator(&r).err().expect("SI must reject non-finite");
                assert!(err.1.contains("finite"));
            }
        }

        // Unicode char-count boundary (120 chars accepted, 121 rejected)
        let mut uni = base_bg;
        uni.name = "é".repeat(120);
        assert!(compute_bioreactor_vessel(&uni).is_ok());
        uni.name = "é".repeat(121);
        assert!(compute_bioreactor_vessel(&uni).is_err());

        // Inclusive USP <1231> WFI boundaries
        let mut wf_edge = base_wf;
        wf_edge.loop_temp_c = 80.0;
        wf_edge.conductivity_us_cm = 1.3;
        wf_edge.toc_ppb = 500.0;
        wf_edge.endotoxin_eu_ml = 0.25;
        wf_edge.max_dead_leg_mm = 40.0; // L/D == 2.0
        assert!(compute_wfi_still_loop(&wf_edge).expect("wf inclusive boundary").wfi_compliant);
    }
}
