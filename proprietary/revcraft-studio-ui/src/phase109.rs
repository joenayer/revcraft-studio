//! Phase 109: Commercial Natatorium, Competitive Swimming Pool & Aquatic Filtration Systems Suite
//! (327 -> 330 MCP tools):
//! - NH #328: `revcraft_manage_natatorium_dehumidification` (`/api/studio/aquatic-natatorium/dehumidification-units`)
//!   ASHRAE HVAC Applications Ch. 6 & ANSI/ASHRAE 62.1 Table 6-1 natatorium dehumidification:
//!   Tetens saturation vapor pressure, ASHRAE Ch. 6 pool evaporation with activity factor F_a,
//!   latent heat load, outdoor air ventilation rate (>= 2.4 L/s·m²), negative-pressure chloramine
//!   containment (>= 10%), air-to-water temperature margin (>= 1.1 C), RH window (50..=60%),
//!   surface air speed (<= 0.15 m/s), and dehumidifier MRC capacity verification.
//! - PF #329: `revcraft_manage_pool_filtration_circulation` (`/api/studio/aquatic-natatorium/filtration-loops`)
//!   CDC MAHC / NSF-ANSI 50 / VGB Act pool circulation & filtration sizing:
//!   category-specific turnover ceiling, filter media design flux ceiling (high-rate sand,
//!   regenerative DE, pleated cartridge), VGB suction velocity (<= 1.83 m/s) & return velocity
//!   (<= 3.05 m/s), 3-regime Darcy-Weisbach PVC piping hydraulics (`mep-network-hardy-cross`),
//!   and secondary UV-C Cryptosporidium disinfection dose (>= 40 mJ/cm²).
//! - PH #330: `revcraft_manage_pool_thermal_chemical_balance` (`/api/studio/aquatic-natatorium/thermal-chemical-systems`)
//!   ASHRAE Ch. 6 / APSP-11 / MAHC pool heating & Langelier Saturation Index (LSI) water chemistry:
//!   Tanaka water density, initial fill heat-up duty, steady-state surface loss with pool-cover
//!   credit, Standard Methods continuous LSI (`-0.30..=+0.30`), pH (`7.2..=7.8`), and profile
//!   free-chlorine compliance.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use revcraft_cloud_workshare::Role;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::f64::consts::PI;

use crate::{StudioCommand, StudioState, require_studio_role, require_studio_role_with_member_role};

const MAX_RECORDS: usize = 512;
const PVC_ROUGHNESS_M: f64 = 1.5e-6;
const WATER_CP_KJ_KG_K: f64 = 4.184;
const FILTER_ALLOWANCE_KPA: f64 = 60.0;
const PUMP_WIRE_EFFICIENCY: f64 = 0.72;

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

fn round4(v: f64) -> f64 {
    (v * 10_000.0).round() / 10_000.0
}

fn validate_name(raw: &str) -> Result<String, (StatusCode, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 128 {
        return Err((StatusCode::BAD_REQUEST, "name must be 1..=128 characters".to_string()));
    }
    if trimmed.chars().any(|c| c.is_control()) {
        return Err((StatusCode::BAD_REQUEST, "name must not contain control characters".to_string()));
    }
    Ok(trimmed.to_string())
}

fn check_range(val: f64, min: f64, max: f64, field: &str) -> Result<(), (StatusCode, String)> {
    if !val.is_finite() {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must be finite")));
    }
    if val < min || val > max {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must be in {min}..={max}")));
    }
    Ok(())
}

fn err_resp(status: StatusCode, msg: String) -> (StatusCode, Json<Value>) {
    (status, Json(json!({ "error": msg })))
}

fn next_id<T>(items: &[T], get_id: fn(&T) -> u32) -> Result<u32, (StatusCode, String)> {
    items
        .iter()
        .map(get_id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "id space exhausted".to_string()))
}

fn require_editor(role: Role) -> Result<(), (StatusCode, String)> {
    match role {
        Role::Editor | Role::Admin => Ok(()),
        _ => Err((StatusCode::FORBIDDEN, "Editor or Admin role required".to_string())),
    }
}

/// Tetens saturation vapor pressure of water (kPa) for T in C.
fn sat_vapor_pressure_kpa(temp_c: f64) -> f64 {
    0.61078 * ((17.27 * temp_c) / (temp_c + 237.3)).exp()
}

/// Tanaka et al. (2001) water density polynomial (kg/m3).
fn water_density_kg_m3(temp_c: f64) -> f64 {
    const A1: f64 = -3.983_035;
    const A2: f64 = 301.797;
    const A3: f64 = 522_528.9;
    const A4: f64 = 69.348_81;
    const A5: f64 = 999.974_950;
    let t = temp_c.clamp(0.0, 50.0);
    A5 * (1.0 - ((t + A1).powi(2) * (t + A2)) / (A3 * (t + A4)))
}

/// Vogel dynamic viscosity of water (Pa*s).
fn water_viscosity_pa_s(temp_c: f64) -> f64 {
    let t_k = temp_c.clamp(0.0, 50.0) + 273.15;
    2.414e-5 * 10.0_f64.powf(247.8 / (t_k - 140.0))
}

/// 3-regime Darcy-Weisbach friction factor (`mep-network-hardy-cross`: laminar, C1 Hermite transition, Swamee-Jain).
fn darcy_friction_factor(re: f64, rel_rough: f64) -> f64 {
    if re <= 0.0 {
        return 0.0;
    }
    if re < 2300.0 {
        return 64.0 / re;
    }
    let swamee_jain = |r: f64| -> f64 {
        let term = (rel_rough / 3.7) + (5.74 / r.powf(0.9));
        let lg = term.log10();
        0.25 / (lg * lg)
    };
    if re > 4000.0 {
        return swamee_jain(re);
    }
    // C1 cubic Hermite interpolation bridging Re = 2300..4000
    let f0 = 64.0 / 2300.0;
    let df0 = -64.0 / (2300.0 * 2300.0);
    let f1 = swamee_jain(4000.0);
    let f1_p = swamee_jain(4001.0);
    let df1 = f1_p - f1;
    let span = 4000.0 - 2300.0;
    let s = (re - 2300.0) / span;
    let s2 = s * s;
    let s3 = s2 * s;
    let h00 = 2.0 * s3 - 3.0 * s2 + 1.0;
    let h10 = s3 - 2.0 * s2 + s;
    let h01 = -2.0 * s3 + 3.0 * s2;
    let h11 = s3 - s2;
    (h00 * f0 + h10 * span * df0 + h01 * f1 + h11 * span * df1).max(0.008)
}

// ============================================================================
// NH #328: Natatorium Dehumidification & Evaporation (ASHRAE Ch. 6 / 62.1)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NatatoriumDehumidificationRecord {
    pub id: u32,
    pub name: String,
    pub pool_activity: String,
    pub pool_surface_area_m2: f64,
    pub deck_area_m2: f64,
    pub water_temp_c: f64,
    pub air_temp_c: f64,
    pub air_rh_pct: f64,
    pub air_velocity_m_s: f64,
    pub outdoor_air_m3_s: f64,
    pub exhaust_air_m3_s: f64,
    pub dehumidifier_mrc_kg_h: f64,
    pub evaporation_rate_kg_h: f64,
    pub latent_load_kw: f64,
    pub oa_rate_l_s_m2: f64,
    pub negative_pressure_pct: f64,
    pub ashrae_natatorium_compliant: bool,
    pub locked: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateNatatoriumDehumidificationRequest {
    pub name: String,
    pub pool_activity: String,
    pub pool_surface_area_m2: f64,
    pub deck_area_m2: f64,
    pub water_temp_c: f64,
    pub air_temp_c: f64,
    pub air_rh_pct: f64,
    pub air_velocity_m_s: f64,
    pub outdoor_air_m3_s: f64,
    pub exhaust_air_m3_s: f64,
    pub dehumidifier_mrc_kg_h: f64,
    #[serde(default)]
    pub locked: bool,
}

fn compute_natatorium_dehumidification(
    req: &CreateNatatoriumDehumidificationRequest,
) -> Result<NatatoriumDehumidificationRecord, (StatusCode, String)> {
    let name = validate_name(&req.name)?;
    let (activity_factor, max_air_temp_c) = match req.pool_activity.as_str() {
        "lap_competition" => (0.65, 30.0),
        "recreation_leisure" => (1.00, 30.0),
        "therapy_hydrotherapy" => (0.80, 35.0),
        "waterpark_wave" => (1.50, 32.0),
        _ => {
            return Err((
                StatusCode::BAD_REQUEST,
                "pool_activity must be lap_competition, recreation_leisure, therapy_hydrotherapy, or waterpark_wave".to_string(),
            ));
        }
    };
    check_range(req.pool_surface_area_m2, 20.0, 10_000.0, "pool_surface_area_m2")?;
    check_range(req.deck_area_m2, 10.0, 10_000.0, "deck_area_m2")?;
    check_range(req.water_temp_c, 20.0, 40.0, "water_temp_c")?;
    check_range(req.air_temp_c, 18.0, 42.0, "air_temp_c")?;
    check_range(req.air_rh_pct, 25.0, 85.0, "air_rh_pct")?;
    check_range(req.air_velocity_m_s, 0.02, 1.0, "air_velocity_m_s")?;
    check_range(req.outdoor_air_m3_s, 0.1, 100.0, "outdoor_air_m3_s")?;
    check_range(req.exhaust_air_m3_s, 0.1, 120.0, "exhaust_air_m3_s")?;
    check_range(req.dehumidifier_mrc_kg_h, 5.0, 5000.0, "dehumidifier_mrc_kg_h")?;

    let pw_kpa = sat_vapor_pressure_kpa(req.water_temp_c);
    let pa_kpa = (req.air_rh_pct / 100.0) * sat_vapor_pressure_kpa(req.air_temp_c);
    let dp_kpa = (pw_kpa - pa_kpa).max(0.0);
    let h_fg_kj_kg = 2501.0 - 2.361 * req.water_temp_c;
    let evap_coeff = 0.0888 + 0.0783 * req.air_velocity_m_s;
    let latent_load_kw = req.pool_surface_area_m2 * evap_coeff * dp_kpa * activity_factor;
    let evaporation_rate_kg_h = (latent_load_kw * 3600.0) / h_fg_kj_kg;

    let total_wet_area_m2 = req.pool_surface_area_m2 + req.deck_area_m2;
    let oa_rate_l_s_m2 = (req.outdoor_air_m3_s * 1000.0) / total_wet_area_m2;
    let negative_pressure_pct = ((req.exhaust_air_m3_s - req.outdoor_air_m3_s) / req.outdoor_air_m3_s) * 100.0;

    let ashrae_natatorium_compliant = (50.0..=60.0).contains(&req.air_rh_pct)
        && req.air_temp_c >= req.water_temp_c + 1.1
        && req.air_temp_c <= max_air_temp_c
        && req.air_velocity_m_s <= 0.15
        && oa_rate_l_s_m2 >= 2.4
        && negative_pressure_pct >= 10.0
        && req.dehumidifier_mrc_kg_h >= evaporation_rate_kg_h;

    Ok(NatatoriumDehumidificationRecord {
        id: 0,
        name,
        pool_activity: req.pool_activity.clone(),
        pool_surface_area_m2: round2(req.pool_surface_area_m2),
        deck_area_m2: round2(req.deck_area_m2),
        water_temp_c: round2(req.water_temp_c),
        air_temp_c: round2(req.air_temp_c),
        air_rh_pct: round2(req.air_rh_pct),
        air_velocity_m_s: round3(req.air_velocity_m_s),
        outdoor_air_m3_s: round3(req.outdoor_air_m3_s),
        exhaust_air_m3_s: round3(req.exhaust_air_m3_s),
        dehumidifier_mrc_kg_h: round2(req.dehumidifier_mrc_kg_h),
        evaporation_rate_kg_h: round2(evaporation_rate_kg_h),
        latent_load_kw: round2(latent_load_kw),
        oa_rate_l_s_m2: round3(oa_rate_l_s_m2),
        negative_pressure_pct: round2(negative_pressure_pct),
        ashrae_natatorium_compliant,
        locked: req.locked,
    })
}

pub(crate) fn list_natatorium_dehumidifiers_inner(state: &StudioState) -> Result<Value, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    Ok(json!(cat.natatorium_dehumidifiers))
}

pub(crate) fn create_natatorium_dehumidifier_inner(
    state: &StudioState,
    req: CreateNatatoriumDehumidificationRequest,
) -> Result<NatatoriumDehumidificationRecord, (StatusCode, String)> {
    let mut rec = compute_natatorium_dehumidification(&req)?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    if cat.natatorium_dehumidifiers.len() >= MAX_RECORDS {
        return Err((StatusCode::BAD_REQUEST, format!("natatorium_dehumidifiers cap of {MAX_RECORDS} reached")));
    }
    let id = next_id(&cat.natatorium_dehumidifiers, |x| x.id)?;
    let before = cat.natatorium_dehumidifiers.clone();
    rec.id = id;
    cat.natatorium_dehumidifiers.push(rec.clone());
    let after = cat.natatorium_dehumidifiers.clone();
    hist.push_undo(StudioCommand::NatatoriumDehumidifiersMutated { before, after });
    Ok(rec)
}

pub(crate) fn delete_natatorium_dehumidifier_inner(state: &StudioState, id: u32) -> Result<Value, (StatusCode, String)> {
    if id == 0 {
        return Err((StatusCode::BAD_REQUEST, "id must be >= 1".to_string()));
    }
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let pos = cat
        .natatorium_dehumidifiers
        .iter()
        .position(|r| r.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("natatorium_dehumidifier {id} not found")))?;
    if cat.natatorium_dehumidifiers[pos].locked {
        return Err((StatusCode::CONFLICT, format!("natatorium_dehumidifier {id} is locked")));
    }
    let before = cat.natatorium_dehumidifiers.clone();
    let removed = cat.natatorium_dehumidifiers.remove(pos);
    let after = cat.natatorium_dehumidifiers.clone();
    hist.push_undo(StudioCommand::NatatoriumDehumidifiersMutated { before, after });
    Ok(json!({ "deleted": removed }))
}

// ============================================================================
// PF #329: Pool Filtration & Circulation Hydraulics (MAHC / NSF 50 / VGB)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PoolFiltrationLoopRecord {
    pub id: u32,
    pub name: String,
    pub pool_category: String,
    pub filter_media: String,
    pub pool_volume_m3: f64,
    pub recirc_flow_m3_h: f64,
    pub filter_area_m2: f64,
    pub suction_pipe_dn_mm: f64,
    pub return_pipe_dn_mm: f64,
    pub loop_length_m: f64,
    pub water_temp_c: f64,
    pub uv_dose_mj_cm2: f64,
    pub turnover_hours: f64,
    pub filter_flux_m_h: f64,
    pub suction_velocity_m_s: f64,
    pub return_velocity_m_s: f64,
    pub total_head_kpa: f64,
    pub pump_power_kw: f64,
    pub mahc_compliant: bool,
    pub locked: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreatePoolFiltrationLoopRequest {
    pub name: String,
    pub pool_category: String,
    pub filter_media: String,
    pub pool_volume_m3: f64,
    pub recirc_flow_m3_h: f64,
    pub filter_area_m2: f64,
    pub suction_pipe_dn_mm: f64,
    pub return_pipe_dn_mm: f64,
    pub loop_length_m: f64,
    pub water_temp_c: f64,
    pub uv_dose_mj_cm2: f64,
    #[serde(default)]
    pub locked: bool,
}

fn pipe_dp_kpa(q_m3_s: f64, dn_mm: f64, length_m: f64, rho: f64, mu: f64) -> (f64, f64) {
    let d_m = dn_mm / 1000.0;
    let area = PI * 0.25 * d_m * d_m;
    let vel = q_m3_s / area;
    let re = (rho * vel * d_m) / mu;
    let f = darcy_friction_factor(re, PVC_ROUGHNESS_M / d_m);
    let dp_pa = f * (length_m / d_m) * 0.5 * rho * vel * vel;
    (vel, dp_pa / 1000.0)
}

fn compute_pool_filtration_loop(req: &CreatePoolFiltrationLoopRequest) -> Result<PoolFiltrationLoopRecord, (StatusCode, String)> {
    let name = validate_name(&req.name)?;
    let max_turnover_h = match req.pool_category.as_str() {
        "competition_50m" | "recreation_pool" => 6.0,
        "therapy_spa" => 0.5,
        "wading_splash" => 1.0,
        _ => {
            return Err((
                StatusCode::BAD_REQUEST,
                "pool_category must be competition_50m, recreation_pool, therapy_spa, or wading_splash".to_string(),
            ));
        }
    };
    let max_flux_m_h = match req.filter_media.as_str() {
        "high_rate_sand" => 36.7,
        "regenerative_de" => 4.9,
        "cartridge_pleated" => 0.92,
        _ => {
            return Err((
                StatusCode::BAD_REQUEST,
                "filter_media must be high_rate_sand, regenerative_de, or cartridge_pleated".to_string(),
            ));
        }
    };
    check_range(req.pool_volume_m3, 5.0, 20_000.0, "pool_volume_m3")?;
    check_range(req.recirc_flow_m3_h, 2.0, 5000.0, "recirc_flow_m3_h")?;
    check_range(req.filter_area_m2, 0.5, 1000.0, "filter_area_m2")?;
    check_range(req.suction_pipe_dn_mm, 32.0, 1000.0, "suction_pipe_dn_mm")?;
    check_range(req.return_pipe_dn_mm, 25.0, 1000.0, "return_pipe_dn_mm")?;
    check_range(req.loop_length_m, 10.0, 2000.0, "loop_length_m")?;
    check_range(req.water_temp_c, 15.0, 42.0, "water_temp_c")?;
    check_range(req.uv_dose_mj_cm2, 0.0, 400.0, "uv_dose_mj_cm2")?;

    let turnover_hours = req.pool_volume_m3 / req.recirc_flow_m3_h;
    let filter_flux_m_h = req.recirc_flow_m3_h / req.filter_area_m2;

    let q_m3_s = req.recirc_flow_m3_h / 3600.0;
    let rho = water_density_kg_m3(req.water_temp_c);
    let mu = water_viscosity_pa_s(req.water_temp_c);
    let half_len = req.loop_length_m * 0.5;
    let (suction_velocity_m_s, dp_suc_kpa) = pipe_dp_kpa(q_m3_s, req.suction_pipe_dn_mm, half_len, rho, mu);
    let (return_velocity_m_s, dp_ret_kpa) = pipe_dp_kpa(q_m3_s, req.return_pipe_dn_mm, half_len, rho, mu);
    let total_head_kpa = dp_suc_kpa + dp_ret_kpa + FILTER_ALLOWANCE_KPA;
    let pump_power_kw = (q_m3_s * total_head_kpa) / PUMP_WIRE_EFFICIENCY;

    let mahc_compliant = turnover_hours <= max_turnover_h
        && filter_flux_m_h <= max_flux_m_h
        && suction_velocity_m_s <= 1.83
        && return_velocity_m_s <= 3.05
        && req.uv_dose_mj_cm2 >= 40.0;

    Ok(PoolFiltrationLoopRecord {
        id: 0,
        name,
        pool_category: req.pool_category.clone(),
        filter_media: req.filter_media.clone(),
        pool_volume_m3: round2(req.pool_volume_m3),
        recirc_flow_m3_h: round2(req.recirc_flow_m3_h),
        filter_area_m2: round2(req.filter_area_m2),
        suction_pipe_dn_mm: round2(req.suction_pipe_dn_mm),
        return_pipe_dn_mm: round2(req.return_pipe_dn_mm),
        loop_length_m: round2(req.loop_length_m),
        water_temp_c: round2(req.water_temp_c),
        uv_dose_mj_cm2: round2(req.uv_dose_mj_cm2),
        turnover_hours: round3(turnover_hours),
        filter_flux_m_h: round3(filter_flux_m_h),
        suction_velocity_m_s: round3(suction_velocity_m_s),
        return_velocity_m_s: round3(return_velocity_m_s),
        total_head_kpa: round2(total_head_kpa),
        pump_power_kw: round2(pump_power_kw),
        mahc_compliant,
        locked: req.locked,
    })
}

pub(crate) fn list_pool_filtration_loops_inner(state: &StudioState) -> Result<Value, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    Ok(json!(cat.pool_filtration_loops))
}

pub(crate) fn create_pool_filtration_loop_inner(
    state: &StudioState,
    req: CreatePoolFiltrationLoopRequest,
) -> Result<PoolFiltrationLoopRecord, (StatusCode, String)> {
    let mut rec = compute_pool_filtration_loop(&req)?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    if cat.pool_filtration_loops.len() >= MAX_RECORDS {
        return Err((StatusCode::BAD_REQUEST, format!("pool_filtration_loops cap of {MAX_RECORDS} reached")));
    }
    let id = next_id(&cat.pool_filtration_loops, |x| x.id)?;
    let before = cat.pool_filtration_loops.clone();
    rec.id = id;
    cat.pool_filtration_loops.push(rec.clone());
    let after = cat.pool_filtration_loops.clone();
    hist.push_undo(StudioCommand::PoolFiltrationLoopsMutated { before, after });
    Ok(rec)
}

pub(crate) fn delete_pool_filtration_loop_inner(state: &StudioState, id: u32) -> Result<Value, (StatusCode, String)> {
    if id == 0 {
        return Err((StatusCode::BAD_REQUEST, "id must be >= 1".to_string()));
    }
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let pos = cat
        .pool_filtration_loops
        .iter()
        .position(|r| r.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("pool_filtration_loop {id} not found")))?;
    if cat.pool_filtration_loops[pos].locked {
        return Err((StatusCode::CONFLICT, format!("pool_filtration_loop {id} is locked")));
    }
    let before = cat.pool_filtration_loops.clone();
    let removed = cat.pool_filtration_loops.remove(pos);
    let after = cat.pool_filtration_loops.clone();
    hist.push_undo(StudioCommand::PoolFiltrationLoopsMutated { before, after });
    Ok(json!({ "deleted": removed }))
}

// ============================================================================
// PH #330: Pool Thermal Heating & Langelier Saturation Index (LSI) Balance
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PoolThermalChemicalRecord {
    pub id: u32,
    pub name: String,
    pub water_profile: String,
    pub pool_volume_m3: f64,
    pub pool_surface_area_m2: f64,
    pub target_water_temp_c: f64,
    pub makeup_water_temp_c: f64,
    pub air_temp_c: f64,
    pub heatup_hours: f64,
    pub cover_credit_fraction: f64,
    pub installed_heater_kw: f64,
    pub water_ph: f64,
    pub calcium_hardness_ppm: f64,
    pub total_alkalinity_ppm: f64,
    pub tds_ppm: f64,
    pub free_chlorine_ppm: f64,
    pub initial_heatup_kw: f64,
    pub steady_state_loss_kw: f64,
    pub required_heater_kw: f64,
    pub langelier_saturation_index: f64,
    pub apsp_mahc_compliant: bool,
    pub locked: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreatePoolThermalChemicalRequest {
    pub name: String,
    pub water_profile: String,
    pub pool_volume_m3: f64,
    pub pool_surface_area_m2: f64,
    pub target_water_temp_c: f64,
    pub makeup_water_temp_c: f64,
    pub air_temp_c: f64,
    pub heatup_hours: f64,
    pub cover_credit_fraction: f64,
    pub installed_heater_kw: f64,
    pub water_ph: f64,
    pub calcium_hardness_ppm: f64,
    pub total_alkalinity_ppm: f64,
    pub tds_ppm: f64,
    pub free_chlorine_ppm: f64,
    #[serde(default)]
    pub locked: bool,
}

fn compute_pool_thermal_chemical(req: &CreatePoolThermalChemicalRequest) -> Result<PoolThermalChemicalRecord, (StatusCode, String)> {
    let name = validate_name(&req.name)?;
    let (cl_min, cl_max) = match req.water_profile.as_str() {
        "competition_chlorine" | "recreation_chlorine" | "saltwater_chlorinator" => (1.0, 5.0),
        "therapy_spa_chlorine" => (3.0, 5.0),
        _ => {
            return Err((
                StatusCode::BAD_REQUEST,
                "water_profile must be competition_chlorine, recreation_chlorine, therapy_spa_chlorine, or saltwater_chlorinator"
                    .to_string(),
            ));
        }
    };
    check_range(req.pool_volume_m3, 5.0, 20_000.0, "pool_volume_m3")?;
    check_range(req.pool_surface_area_m2, 5.0, 10_000.0, "pool_surface_area_m2")?;
    check_range(req.target_water_temp_c, 20.0, 40.5, "target_water_temp_c")?;
    check_range(req.makeup_water_temp_c, 2.0, 35.0, "makeup_water_temp_c")?;
    if req.target_water_temp_c <= req.makeup_water_temp_c {
        return Err((StatusCode::BAD_REQUEST, "target_water_temp_c must exceed makeup_water_temp_c".to_string()));
    }
    check_range(req.air_temp_c, 15.0, 42.0, "air_temp_c")?;
    check_range(req.heatup_hours, 4.0, 168.0, "heatup_hours")?;
    check_range(req.cover_credit_fraction, 0.0, 0.75, "cover_credit_fraction")?;
    check_range(req.installed_heater_kw, 5.0, 10_000.0, "installed_heater_kw")?;
    check_range(req.water_ph, 6.0, 8.8, "water_ph")?;
    check_range(req.calcium_hardness_ppm, 20.0, 1200.0, "calcium_hardness_ppm")?;
    check_range(req.total_alkalinity_ppm, 20.0, 400.0, "total_alkalinity_ppm")?;
    check_range(req.tds_ppm, 100.0, 6000.0, "tds_ppm")?;
    check_range(req.free_chlorine_ppm, 0.0, 15.0, "free_chlorine_ppm")?;

    let rho = water_density_kg_m3(req.target_water_temp_c);
    let initial_heatup_kw =
        (req.pool_volume_m3 * rho * WATER_CP_KJ_KG_K * (req.target_water_temp_c - req.makeup_water_temp_c)) / (req.heatup_hours * 3600.0);

    let pw_kpa = sat_vapor_pressure_kpa(req.target_water_temp_c);
    let pa_kpa = 0.55 * sat_vapor_pressure_kpa(req.air_temp_c);
    let q_evap_w_m2 = 95.0 * (pw_kpa - pa_kpa).max(0.0);
    let q_conv_rad_w_m2 = 11.0 * (req.target_water_temp_c - req.air_temp_c).max(0.0);
    let steady_state_loss_kw = (req.pool_surface_area_m2 * (q_evap_w_m2 + q_conv_rad_w_m2) * (1.0 - req.cover_credit_fraction)) / 1000.0;
    let required_heater_kw = initial_heatup_kw.max(steady_state_loss_kw);

    // Standard Methods / APSP continuous Langelier Saturation Index (LSI)
    let a_tds = (req.tds_ppm.log10() - 1.0) / 10.0;
    let b_temp = -13.12 * (req.target_water_temp_c + 273.15).log10() + 34.55;
    let c_ca = req.calcium_hardness_ppm.log10() - 0.4;
    let d_alk = req.total_alkalinity_ppm.log10();
    let ph_s = (9.3 + a_tds + b_temp) - (c_ca + d_alk);
    let lsi = req.water_ph - ph_s;

    let apsp_mahc_compliant = req.installed_heater_kw >= required_heater_kw
        && (-0.30..=0.30).contains(&lsi)
        && (7.2..=7.8).contains(&req.water_ph)
        && (cl_min..=cl_max).contains(&req.free_chlorine_ppm);

    Ok(PoolThermalChemicalRecord {
        id: 0,
        name,
        water_profile: req.water_profile.clone(),
        pool_volume_m3: round2(req.pool_volume_m3),
        pool_surface_area_m2: round2(req.pool_surface_area_m2),
        target_water_temp_c: round2(req.target_water_temp_c),
        makeup_water_temp_c: round2(req.makeup_water_temp_c),
        air_temp_c: round2(req.air_temp_c),
        heatup_hours: round2(req.heatup_hours),
        cover_credit_fraction: round3(req.cover_credit_fraction),
        installed_heater_kw: round2(req.installed_heater_kw),
        water_ph: round2(req.water_ph),
        calcium_hardness_ppm: round2(req.calcium_hardness_ppm),
        total_alkalinity_ppm: round2(req.total_alkalinity_ppm),
        tds_ppm: round2(req.tds_ppm),
        free_chlorine_ppm: round2(req.free_chlorine_ppm),
        initial_heatup_kw: round2(initial_heatup_kw),
        steady_state_loss_kw: round2(steady_state_loss_kw),
        required_heater_kw: round2(required_heater_kw),
        langelier_saturation_index: round4(lsi),
        apsp_mahc_compliant,
        locked: req.locked,
    })
}

pub(crate) fn list_pool_thermal_chemical_inner(state: &StudioState) -> Result<Value, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    Ok(json!(cat.pool_thermal_chemical))
}

pub(crate) fn create_pool_thermal_chemical_inner(
    state: &StudioState,
    req: CreatePoolThermalChemicalRequest,
) -> Result<PoolThermalChemicalRecord, (StatusCode, String)> {
    let mut rec = compute_pool_thermal_chemical(&req)?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    if cat.pool_thermal_chemical.len() >= MAX_RECORDS {
        return Err((StatusCode::BAD_REQUEST, format!("pool_thermal_chemical cap of {MAX_RECORDS} reached")));
    }
    let id = next_id(&cat.pool_thermal_chemical, |x| x.id)?;
    let before = cat.pool_thermal_chemical.clone();
    rec.id = id;
    cat.pool_thermal_chemical.push(rec.clone());
    let after = cat.pool_thermal_chemical.clone();
    hist.push_undo(StudioCommand::PoolThermalChemicalMutated { before, after });
    Ok(rec)
}

pub(crate) fn delete_pool_thermal_chemical_inner(state: &StudioState, id: u32) -> Result<Value, (StatusCode, String)> {
    if id == 0 {
        return Err((StatusCode::BAD_REQUEST, "id must be >= 1".to_string()));
    }
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let pos = cat
        .pool_thermal_chemical
        .iter()
        .position(|r| r.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("pool_thermal_chemical {id} not found")))?;
    if cat.pool_thermal_chemical[pos].locked {
        return Err((StatusCode::CONFLICT, format!("pool_thermal_chemical {id} is locked")));
    }
    let before = cat.pool_thermal_chemical.clone();
    let removed = cat.pool_thermal_chemical.remove(pos);
    let after = cat.pool_thermal_chemical.clone();
    hist.push_undo(StudioCommand::PoolThermalChemicalMutated { before, after });
    Ok(json!({ "deleted": removed }))
}

// ============================================================================
// REST Handlers
// ============================================================================

pub(crate) async fn api_list_natatorium_dehumidifiers(State(state): State<StudioState>, headers: HeaderMap) -> (StatusCode, Json<Value>) {
    if let Err((st, m)) = require_studio_role(&state, &headers, Role::Viewer) {
        return err_resp(st, m);
    }
    match list_natatorium_dehumidifiers_inner(&state) {
        Ok(v) => (StatusCode::OK, Json(v)),
        Err((st, m)) => err_resp(st, m),
    }
}

pub(crate) async fn api_create_natatorium_dehumidifier(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateNatatoriumDehumidificationRequest>,
) -> (StatusCode, Json<Value>) {
    if let Err((st, m)) = require_studio_role(&state, &headers, Role::Editor) {
        return err_resp(st, m);
    }
    match create_natatorium_dehumidifier_inner(&state, req) {
        Ok(rec) => (StatusCode::CREATED, Json(json!(rec))),
        Err((st, m)) => err_resp(st, m),
    }
}

pub(crate) async fn api_delete_natatorium_dehumidifier(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> (StatusCode, Json<Value>) {
    if let Err((st, m)) = require_studio_role_with_member_role(&state, &headers, Role::Editor) {
        return err_resp(st, m);
    }
    match delete_natatorium_dehumidifier_inner(&state, id) {
        Ok(v) => (StatusCode::OK, Json(v)),
        Err((st, m)) => err_resp(st, m),
    }
}

pub(crate) async fn api_list_pool_filtration_loops(State(state): State<StudioState>, headers: HeaderMap) -> (StatusCode, Json<Value>) {
    if let Err((st, m)) = require_studio_role(&state, &headers, Role::Viewer) {
        return err_resp(st, m);
    }
    match list_pool_filtration_loops_inner(&state) {
        Ok(v) => (StatusCode::OK, Json(v)),
        Err((st, m)) => err_resp(st, m),
    }
}

pub(crate) async fn api_create_pool_filtration_loop(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreatePoolFiltrationLoopRequest>,
) -> (StatusCode, Json<Value>) {
    if let Err((st, m)) = require_studio_role(&state, &headers, Role::Editor) {
        return err_resp(st, m);
    }
    match create_pool_filtration_loop_inner(&state, req) {
        Ok(rec) => (StatusCode::CREATED, Json(json!(rec))),
        Err((st, m)) => err_resp(st, m),
    }
}

pub(crate) async fn api_delete_pool_filtration_loop(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> (StatusCode, Json<Value>) {
    if let Err((st, m)) = require_studio_role_with_member_role(&state, &headers, Role::Editor) {
        return err_resp(st, m);
    }
    match delete_pool_filtration_loop_inner(&state, id) {
        Ok(v) => (StatusCode::OK, Json(v)),
        Err((st, m)) => err_resp(st, m),
    }
}

pub(crate) async fn api_list_pool_thermal_chemical(State(state): State<StudioState>, headers: HeaderMap) -> (StatusCode, Json<Value>) {
    if let Err((st, m)) = require_studio_role(&state, &headers, Role::Viewer) {
        return err_resp(st, m);
    }
    match list_pool_thermal_chemical_inner(&state) {
        Ok(v) => (StatusCode::OK, Json(v)),
        Err((st, m)) => err_resp(st, m),
    }
}

pub(crate) async fn api_create_pool_thermal_chemical(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreatePoolThermalChemicalRequest>,
) -> (StatusCode, Json<Value>) {
    if let Err((st, m)) = require_studio_role(&state, &headers, Role::Editor) {
        return err_resp(st, m);
    }
    match create_pool_thermal_chemical_inner(&state, req) {
        Ok(rec) => (StatusCode::CREATED, Json(json!(rec))),
        Err((st, m)) => err_resp(st, m),
    }
}

pub(crate) async fn api_delete_pool_thermal_chemical(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> (StatusCode, Json<Value>) {
    if let Err((st, m)) = require_studio_role_with_member_role(&state, &headers, Role::Editor) {
        return err_resp(st, m);
    }
    match delete_pool_thermal_chemical_inner(&state, id) {
        Ok(v) => (StatusCode::OK, Json(v)),
        Err((st, m)) => err_resp(st, m),
    }
}

// ============================================================================
// MCP Dispatchers
// ============================================================================

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct EmptyListArgs {}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct DeleteByIdArgs {
    id: u32,
}

fn split_mcp_action(args: Value) -> Result<(String, Value), (StatusCode, String)> {
    let mut map = match args {
        Value::Object(m) => m,
        _ => return Err((StatusCode::BAD_REQUEST, "arguments must be a JSON object".to_string())),
    };
    let action = map
        .remove("action")
        .and_then(|v| v.as_str().map(str::to_string))
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "missing string field 'action'".to_string()))?;
    Ok((action, Value::Object(map)))
}

pub(crate) fn mcp_manage_natatorium_dehumidification(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let (action, rest) = split_mcp_action(args)?;
    match action.as_str() {
        "list" => {
            let _: EmptyListArgs = serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            let items = list_natatorium_dehumidifiers_inner(state)?;
            Ok(json!({ "natatorium_dehumidifiers": items }))
        }
        "create" => {
            require_editor(role)?;
            let req: CreateNatatoriumDehumidificationRequest =
                serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            let rec = create_natatorium_dehumidifier_inner(state, req)?;
            Ok(json!(rec))
        }
        "delete" => {
            require_editor(role)?;
            let del: DeleteByIdArgs = serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            delete_natatorium_dehumidifier_inner(state, del.id)
        }
        _ => Err((StatusCode::BAD_REQUEST, "action must be list, create, or delete".to_string())),
    }
}

pub(crate) fn mcp_manage_pool_filtration_circulation(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let (action, rest) = split_mcp_action(args)?;
    match action.as_str() {
        "list" => {
            let _: EmptyListArgs = serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            let items = list_pool_filtration_loops_inner(state)?;
            Ok(json!({ "pool_filtration_loops": items }))
        }
        "create" => {
            require_editor(role)?;
            let req: CreatePoolFiltrationLoopRequest =
                serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            let rec = create_pool_filtration_loop_inner(state, req)?;
            Ok(json!(rec))
        }
        "delete" => {
            require_editor(role)?;
            let del: DeleteByIdArgs = serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            delete_pool_filtration_loop_inner(state, del.id)
        }
        _ => Err((StatusCode::BAD_REQUEST, "action must be list, create, or delete".to_string())),
    }
}

pub(crate) fn mcp_manage_pool_thermal_chemical_balance(
    state: &StudioState,
    role: Role,
    args: Value,
) -> Result<Value, (StatusCode, String)> {
    let (action, rest) = split_mcp_action(args)?;
    match action.as_str() {
        "list" => {
            let _: EmptyListArgs = serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            let items = list_pool_thermal_chemical_inner(state)?;
            Ok(json!({ "pool_thermal_chemical": items }))
        }
        "create" => {
            require_editor(role)?;
            let req: CreatePoolThermalChemicalRequest =
                serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            let rec = create_pool_thermal_chemical_inner(state, req)?;
            Ok(json!(rec))
        }
        "delete" => {
            require_editor(role)?;
            let del: DeleteByIdArgs = serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            delete_pool_thermal_chemical_inner(state, del.id)
        }
        _ => Err((StatusCode::BAD_REQUEST, "action must be list, create, or delete".to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phase109_unit_nan_inf_sweep_and_physics_checks() {
        let base_nh = CreateNatatoriumDehumidificationRequest {
            name: "NH-Unit".to_string(),
            pool_activity: "lap_competition".to_string(),
            pool_surface_area_m2: 1250.0,
            deck_area_m2: 650.0,
            water_temp_c: 27.0,
            air_temp_c: 28.5,
            air_rh_pct: 55.0,
            air_velocity_m_s: 0.12,
            outdoor_air_m3_s: 5.0,
            exhaust_air_m3_s: 5.6,
            dehumidifier_mrc_kg_h: 240.0,
            locked: false,
        };
        let nh_ok = compute_natatorium_dehumidification(&base_nh).expect("nh_ok");
        assert!(nh_ok.ashrae_natatorium_compliant);
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            for idx in 0..9 {
                let mut r = base_nh.clone();
                match idx {
                    0 => r.pool_surface_area_m2 = bad,
                    1 => r.deck_area_m2 = bad,
                    2 => r.water_temp_c = bad,
                    3 => r.air_temp_c = bad,
                    4 => r.air_rh_pct = bad,
                    5 => r.air_velocity_m_s = bad,
                    6 => r.outdoor_air_m3_s = bad,
                    7 => r.exhaust_air_m3_s = bad,
                    _ => r.dehumidifier_mrc_kg_h = bad,
                }
                assert!(compute_natatorium_dehumidification(&r).is_err());
            }
        }

        let base_pf = CreatePoolFiltrationLoopRequest {
            name: "PF-Unit".to_string(),
            pool_category: "competition_50m".to_string(),
            filter_media: "high_rate_sand".to_string(),
            pool_volume_m3: 2500.0,
            recirc_flow_m3_h: 500.0,
            filter_area_m2: 16.0,
            suction_pipe_dn_mm: 350.0,
            return_pipe_dn_mm: 250.0,
            loop_length_m: 160.0,
            water_temp_c: 27.0,
            uv_dose_mj_cm2: 60.0,
            locked: false,
        };
        let pf_ok = compute_pool_filtration_loop(&base_pf).expect("pf_ok");
        assert!(pf_ok.mahc_compliant);
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            for idx in 0..8 {
                let mut r = base_pf.clone();
                match idx {
                    0 => r.pool_volume_m3 = bad,
                    1 => r.recirc_flow_m3_h = bad,
                    2 => r.filter_area_m2 = bad,
                    3 => r.suction_pipe_dn_mm = bad,
                    4 => r.return_pipe_dn_mm = bad,
                    5 => r.loop_length_m = bad,
                    6 => r.water_temp_c = bad,
                    _ => r.uv_dose_mj_cm2 = bad,
                }
                assert!(compute_pool_filtration_loop(&r).is_err());
            }
        }

        let base_ph = CreatePoolThermalChemicalRequest {
            name: "PH-Unit".to_string(),
            water_profile: "competition_chlorine".to_string(),
            pool_volume_m3: 2500.0,
            pool_surface_area_m2: 1250.0,
            target_water_temp_c: 27.0,
            makeup_water_temp_c: 14.0,
            air_temp_c: 28.5,
            heatup_hours: 48.0,
            cover_credit_fraction: 0.0,
            installed_heater_kw: 900.0,
            water_ph: 7.45,
            calcium_hardness_ppm: 300.0,
            total_alkalinity_ppm: 100.0,
            tds_ppm: 800.0,
            free_chlorine_ppm: 2.0,
            locked: false,
        };
        let ph_ok = compute_pool_thermal_chemical(&base_ph).expect("ph_ok");
        assert!(ph_ok.apsp_mahc_compliant);
        assert!((ph_ok.langelier_saturation_index - (-0.0105)).abs() < 0.01);
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            for idx in 0..13 {
                let mut r = base_ph.clone();
                match idx {
                    0 => r.pool_volume_m3 = bad,
                    1 => r.pool_surface_area_m2 = bad,
                    2 => r.target_water_temp_c = bad,
                    3 => r.makeup_water_temp_c = bad,
                    4 => r.air_temp_c = bad,
                    5 => r.heatup_hours = bad,
                    6 => r.cover_credit_fraction = bad,
                    7 => r.installed_heater_kw = bad,
                    8 => r.water_ph = bad,
                    9 => r.calcium_hardness_ppm = bad,
                    10 => r.total_alkalinity_ppm = bad,
                    11 => r.tds_ppm = bad,
                    _ => r.free_chlorine_ppm = bad,
                }
                assert!(compute_pool_thermal_chemical(&r).is_err());
            }
        }
    }
}
