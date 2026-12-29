//! Phase 106: Direct Air Capture, Point-Source Carbon Capture & Supercritical CO2 Sequestration Suite
//! (318 -> 321 MCP tools):
//! - CC #319: `revcraft_manage_carbon_capture_unit` (`/api/studio/carbon-capture/capture-units`)
//! - CO #320: `revcraft_manage_co2_pipeline_trunk` (`/api/studio/carbon-capture/co2-pipelines`)
//! - CS #321: `revcraft_manage_co2_injection_well` (`/api/studio/carbon-capture/injection-wells`)

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use revcraft_cloud_workshare::Role;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{StudioCommand, StudioState, require_studio_role_with_member_role};

const MAX_RECORDS: usize = 512;
const GRAVITY_M_S2: f64 = 9.80665;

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

fn check_finite(val: f64, field: &str) -> Result<(), (StatusCode, String)> {
    if !val.is_finite() {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must be finite")));
    }
    Ok(())
}

fn check_range(val: f64, min: f64, max: f64, field: &str) -> Result<(), (StatusCode, String)> {
    check_finite(val, field)?;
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

// ============================================================================
// CC #319 — Carbon Capture Unit (ISO 27919 / DAC & Point-Source Amine/Cryo)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CarbonCaptureUnitRecord {
    pub id: u32,
    pub name: String,
    pub capture_technology: String,
    pub co2_captured_t_day: f64,
    pub capture_rate_pct: f64,
    pub specific_thermal_gj_t: f64,
    pub specific_elec_kwh_t: f64,
    pub grid_carbon_intensity_kg_mwh: f64,
    pub amine_slip_ppmv: f64,
    pub thermal_reboiler_mw: f64,
    pub electrical_parasitic_mw: f64,
    pub net_removal_efficiency_pct: f64,
    pub annual_net_co2_kt_yr: f64,
    pub iso27919_compliant: bool,
    pub locked: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateCarbonCaptureUnitRequest {
    pub name: String,
    pub capture_technology: String,
    pub co2_captured_t_day: f64,
    pub capture_rate_pct: f64,
    pub specific_thermal_gj_t: f64,
    pub specific_elec_kwh_t: f64,
    pub grid_carbon_intensity_kg_mwh: f64,
    pub amine_slip_ppmv: f64,
    #[serde(default)]
    pub locked: bool,
}

/// Computes ISO 27919 thermal reboiler duty, electrical parasitic load, grid-adjusted net CO2
/// removal efficiency, and annual net CO2 abated (kt/yr).
fn compute_carbon_capture_unit(req: &CreateCarbonCaptureUnitRequest) -> Result<CarbonCaptureUnitRecord, (StatusCode, String)> {
    let name = validate_name(&req.name)?;
    let (min_capture_pct, max_thermal_gj_t, max_amine_slip_ppmv) = match req.capture_technology.as_str() {
        "amine_post_combustion" => (90.0, 3.2, 5.0),
        "dac_solid_sorbent" => (75.0, 5.5, 1.0),
        "dac_liquid_solvent" => (75.0, 6.0, 1.0),
        "cryogenic_capture" => (90.0, 2.0, 1.0),
        _ => {
            return Err((
                StatusCode::BAD_REQUEST,
                "capture_technology must be amine_post_combustion, dac_solid_sorbent, dac_liquid_solvent, or cryogenic_capture".to_string(),
            ));
        }
    };
    check_range(req.co2_captured_t_day, 1.0, 50_000.0, "co2_captured_t_day")?;
    check_range(req.capture_rate_pct, 10.0, 99.9, "capture_rate_pct")?;
    check_range(req.specific_thermal_gj_t, 0.5, 12.0, "specific_thermal_gj_t")?;
    check_range(req.specific_elec_kwh_t, 50.0, 1500.0, "specific_elec_kwh_t")?;
    check_range(req.grid_carbon_intensity_kg_mwh, 0.0, 1200.0, "grid_carbon_intensity_kg_mwh")?;
    check_range(req.amine_slip_ppmv, 0.0, 50.0, "amine_slip_ppmv")?;

    // 1 GJ/day = 1e9 J / 86400 s = 1/86.4 MW; 1 kWh/day = 1/24000 MW.
    let thermal_reboiler_mw = req.specific_thermal_gj_t * req.co2_captured_t_day / 86.4;
    let electrical_parasitic_mw = req.specific_elec_kwh_t * req.co2_captured_t_day / 24_000.0;
    // Grid indirect emissions per tonne CO2 captured: (kWh/t * kg/MWh) / 1e6 tCO2e/tCO2.
    let parasitic_fraction = (req.specific_elec_kwh_t * req.grid_carbon_intensity_kg_mwh) / 1_000_000.0;
    let net_removal_efficiency_pct = ((1.0 - parasitic_fraction) * 100.0).clamp(0.0, 100.0);
    let annual_net_co2_kt_yr = req.co2_captured_t_day * (net_removal_efficiency_pct / 100.0) * 365.0 / 1000.0;

    let iso27919_compliant = req.capture_rate_pct >= min_capture_pct
        && req.specific_thermal_gj_t <= max_thermal_gj_t
        && net_removal_efficiency_pct >= 80.0
        && req.amine_slip_ppmv <= max_amine_slip_ppmv;

    Ok(CarbonCaptureUnitRecord {
        id: 0,
        name,
        capture_technology: req.capture_technology.clone(),
        co2_captured_t_day: round2(req.co2_captured_t_day),
        capture_rate_pct: round2(req.capture_rate_pct),
        specific_thermal_gj_t: round2(req.specific_thermal_gj_t),
        specific_elec_kwh_t: round2(req.specific_elec_kwh_t),
        grid_carbon_intensity_kg_mwh: round2(req.grid_carbon_intensity_kg_mwh),
        amine_slip_ppmv: round2(req.amine_slip_ppmv),
        thermal_reboiler_mw: round2(thermal_reboiler_mw),
        electrical_parasitic_mw: round2(electrical_parasitic_mw),
        net_removal_efficiency_pct: round2(net_removal_efficiency_pct),
        annual_net_co2_kt_yr: round2(annual_net_co2_kt_yr),
        iso27919_compliant,
        locked: req.locked,
    })
}

pub(crate) fn list_capture_units_inner(state: &StudioState) -> Result<Value, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    Ok(json!({ "capture_units": cat.capture_units }))
}

pub(crate) fn create_capture_unit_inner(
    state: &StudioState,
    req: CreateCarbonCaptureUnitRequest,
) -> Result<CarbonCaptureUnitRecord, (StatusCode, String)> {
    let mut rec = compute_carbon_capture_unit(&req)?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    if cat.capture_units.len() >= MAX_RECORDS {
        return Err((StatusCode::BAD_REQUEST, format!("capture_units cap of {MAX_RECORDS} reached")));
    }
    let id = next_id(&cat.capture_units, |x| x.id)?;
    let before = cat.capture_units.clone();
    rec.id = id;
    cat.capture_units.push(rec.clone());
    let after = cat.capture_units.clone();
    hist.push_undo(StudioCommand::CaptureUnitsMutated { before, after });
    Ok(rec)
}

pub(crate) fn delete_capture_unit_inner(state: &StudioState, id: u32) -> Result<Value, (StatusCode, String)> {
    if id == 0 {
        return Err((StatusCode::BAD_REQUEST, "id must be >= 1".to_string()));
    }
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let pos =
        cat.capture_units.iter().position(|r| r.id == id).ok_or_else(|| (StatusCode::NOT_FOUND, format!("capture_unit {id} not found")))?;
    if cat.capture_units[pos].locked {
        return Err((StatusCode::CONFLICT, format!("capture_unit {id} is locked")));
    }
    let before = cat.capture_units.clone();
    let removed = cat.capture_units.remove(pos);
    let after = cat.capture_units.clone();
    hist.push_undo(StudioCommand::CaptureUnitsMutated { before, after });
    Ok(json!({ "deleted": removed }))
}

// ============================================================================
// CO #320 — Supercritical CO2 Trunk Pipeline (ASME B31.4 / DNV-RP-F104)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Co2PipelineTrunkRecord {
    pub id: u32,
    pub name: String,
    pub pipeline_class: String,
    pub mass_flow_t_h: f64,
    pub operating_pressure_bar: f64,
    pub operating_temp_c: f64,
    pub co2_density_kg_m3: f64,
    pub pipe_od_mm: f64,
    pub pipe_wall_mm: f64,
    pub smys_mpa: f64,
    pub water_content_ppmv: f64,
    pub charpy_cvn_j: f64,
    pub fluid_velocity_m_s: f64,
    pub hoop_stress_mpa: f64,
    pub allowable_stress_mpa: f64,
    pub stress_utilization_ratio: f64,
    pub min_arrest_cvn_j: f64,
    pub dnv_f104_compliant: bool,
    pub locked: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateCo2PipelineTrunkRequest {
    pub name: String,
    pub pipeline_class: String,
    pub mass_flow_t_h: f64,
    pub operating_pressure_bar: f64,
    pub operating_temp_c: f64,
    pub co2_density_kg_m3: f64,
    pub pipe_od_mm: f64,
    pub pipe_wall_mm: f64,
    pub smys_mpa: f64,
    pub water_content_ppmv: f64,
    pub charpy_cvn_j: f64,
    #[serde(default)]
    pub locked: bool,
}

/// Computes dense-phase CO2 pipeline fluid velocity, ASME B31.4 Barlow hoop stress utilization,
/// and Battelle-calibrated running ductile fracture-arrest Charpy CVN requirement (DNV-RP-F104).
fn compute_co2_pipeline_trunk(req: &CreateCo2PipelineTrunkRequest) -> Result<Co2PipelineTrunkRecord, (StatusCode, String)> {
    let name = validate_name(&req.name)?;
    let (max_design_factor_f, max_velocity_m_s) = match req.pipeline_class.as_str() {
        "onshore_trunk" | "offshore_subsea" => (0.72, 3.5),
        "gathering_lateral" => (0.60, 3.0),
        _ => {
            return Err((
                StatusCode::BAD_REQUEST,
                "pipeline_class must be onshore_trunk, offshore_subsea, or gathering_lateral".to_string(),
            ));
        }
    };
    check_range(req.mass_flow_t_h, 1.0, 5000.0, "mass_flow_t_h")?;
    check_range(req.operating_pressure_bar, 50.0, 250.0, "operating_pressure_bar")?;
    check_range(req.operating_temp_c, 5.0, 60.0, "operating_temp_c")?;
    check_range(req.co2_density_kg_m3, 400.0, 1100.0, "co2_density_kg_m3")?;
    check_range(req.pipe_od_mm, 50.0, 1400.0, "pipe_od_mm")?;
    check_range(req.pipe_wall_mm, 3.0, 80.0, "pipe_wall_mm")?;
    if req.pipe_wall_mm >= req.pipe_od_mm / 2.0 {
        return Err((StatusCode::BAD_REQUEST, "pipe_wall_mm must be less than pipe_od_mm / 2".to_string()));
    }
    check_range(req.smys_mpa, 240.0, 690.0, "smys_mpa")?;
    check_range(req.water_content_ppmv, 0.0, 500.0, "water_content_ppmv")?;
    check_range(req.charpy_cvn_j, 20.0, 350.0, "charpy_cvn_j")?;

    let pipe_id_m = (req.pipe_od_mm - 2.0 * req.pipe_wall_mm) / 1000.0;
    let flow_area_m2 = std::f64::consts::FRAC_PI_4 * pipe_id_m * pipe_id_m;
    let m_dot_kg_s = req.mass_flow_t_h * 1000.0 / 3600.0;
    let fluid_velocity_m_s = m_dot_kg_s / (req.co2_density_kg_m3 * flow_area_m2);

    let p_mpa = req.operating_pressure_bar * 0.1;
    let hoop_stress_mpa = (p_mpa * req.pipe_od_mm) / (2.0 * req.pipe_wall_mm);
    let allowable_stress_mpa = max_design_factor_f * req.smys_mpa;
    let stress_utilization_ratio = hoop_stress_mpa / allowable_stress_mpa;

    // Battelle / DNV-RP-F104 dense-phase CO2 running ductile fracture arrest toughness proxy (J).
    let rt_cbrt = ((req.pipe_od_mm * req.pipe_wall_mm) / 2.0).cbrt();
    let min_arrest_cvn_j = (0.00035 * hoop_stress_mpa * hoop_stress_mpa * rt_cbrt).max(40.0);

    let dnv_f104_compliant = req.operating_pressure_bar >= 85.0
        && req.operating_temp_c <= 50.0
        && req.water_content_ppmv <= 50.0
        && stress_utilization_ratio <= 1.0
        && fluid_velocity_m_s <= max_velocity_m_s
        && req.charpy_cvn_j >= min_arrest_cvn_j;

    Ok(Co2PipelineTrunkRecord {
        id: 0,
        name,
        pipeline_class: req.pipeline_class.clone(),
        mass_flow_t_h: round2(req.mass_flow_t_h),
        operating_pressure_bar: round2(req.operating_pressure_bar),
        operating_temp_c: round2(req.operating_temp_c),
        co2_density_kg_m3: round2(req.co2_density_kg_m3),
        pipe_od_mm: round2(req.pipe_od_mm),
        pipe_wall_mm: round2(req.pipe_wall_mm),
        smys_mpa: round2(req.smys_mpa),
        water_content_ppmv: round2(req.water_content_ppmv),
        charpy_cvn_j: round2(req.charpy_cvn_j),
        fluid_velocity_m_s: round3(fluid_velocity_m_s),
        hoop_stress_mpa: round2(hoop_stress_mpa),
        allowable_stress_mpa: round2(allowable_stress_mpa),
        stress_utilization_ratio: round4(stress_utilization_ratio),
        min_arrest_cvn_j: round2(min_arrest_cvn_j),
        dnv_f104_compliant,
        locked: req.locked,
    })
}

pub(crate) fn list_co2_pipelines_inner(state: &StudioState) -> Result<Value, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    Ok(json!({ "co2_pipelines": cat.co2_pipelines }))
}

pub(crate) fn create_co2_pipeline_inner(
    state: &StudioState,
    req: CreateCo2PipelineTrunkRequest,
) -> Result<Co2PipelineTrunkRecord, (StatusCode, String)> {
    let mut rec = compute_co2_pipeline_trunk(&req)?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    if cat.co2_pipelines.len() >= MAX_RECORDS {
        return Err((StatusCode::BAD_REQUEST, format!("co2_pipelines cap of {MAX_RECORDS} reached")));
    }
    let id = next_id(&cat.co2_pipelines, |x| x.id)?;
    let before = cat.co2_pipelines.clone();
    rec.id = id;
    cat.co2_pipelines.push(rec.clone());
    let after = cat.co2_pipelines.clone();
    hist.push_undo(StudioCommand::Co2PipelinesMutated { before, after });
    Ok(rec)
}

pub(crate) fn delete_co2_pipeline_inner(state: &StudioState, id: u32) -> Result<Value, (StatusCode, String)> {
    if id == 0 {
        return Err((StatusCode::BAD_REQUEST, "id must be >= 1".to_string()));
    }
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let pos =
        cat.co2_pipelines.iter().position(|r| r.id == id).ok_or_else(|| (StatusCode::NOT_FOUND, format!("co2_pipeline {id} not found")))?;
    if cat.co2_pipelines[pos].locked {
        return Err((StatusCode::CONFLICT, format!("co2_pipeline {id} is locked")));
    }
    let before = cat.co2_pipelines.clone();
    let removed = cat.co2_pipelines.remove(pos);
    let after = cat.co2_pipelines.clone();
    hist.push_undo(StudioCommand::Co2PipelinesMutated { before, after });
    Ok(json!({ "deleted": removed }))
}

// ============================================================================
// CS #321 — EPA Class VI Geologic CO2 Injection Well (40 CFR 146.88)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Co2InjectionWellRecord {
    pub id: u32,
    pub name: String,
    pub formation_type: String,
    pub injection_rate_t_day: f64,
    pub tvd_m: f64,
    pub wellhead_pressure_bar: f64,
    pub co2_column_density_kg_m3: f64,
    pub tubing_friction_loss_bar: f64,
    pub fracture_gradient_bar_km: f64,
    pub caprock_thickness_m: f64,
    pub annulus_pressure_margin_bar: f64,
    pub hydrostatic_pressure_bar: f64,
    pub bottomhole_pressure_bar: f64,
    pub fracture_pressure_bar: f64,
    pub max_allowable_bhp_bar: f64,
    pub bhp_fracture_utilization: f64,
    pub annual_storage_kt_yr: f64,
    pub epa_class_vi_compliant: bool,
    pub locked: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateCo2InjectionWellRequest {
    pub name: String,
    pub formation_type: String,
    pub injection_rate_t_day: f64,
    pub tvd_m: f64,
    pub wellhead_pressure_bar: f64,
    pub co2_column_density_kg_m3: f64,
    pub tubing_friction_loss_bar: f64,
    pub fracture_gradient_bar_km: f64,
    pub caprock_thickness_m: f64,
    pub annulus_pressure_margin_bar: f64,
    #[serde(default)]
    pub locked: bool,
}

/// Computes EPA Class VI (40 CFR 146.88) CO2 column hydrostatic head, bottomhole injection pressure
/// (capped at 90% of formation fracture pressure), caprock thickness, and positive annulus pressure margin.
fn compute_co2_injection_well(req: &CreateCo2InjectionWellRequest) -> Result<Co2InjectionWellRecord, (StatusCode, String)> {
    let name = validate_name(&req.name)?;
    let (min_tvd_m, min_caprock_m) = match req.formation_type.as_str() {
        "deep_saline_aquifer" => (800.0, 20.0),
        "depleted_hydrocarbon" => (800.0, 15.0),
        "basalt_mineralization" => (500.0, 10.0),
        _ => {
            return Err((
                StatusCode::BAD_REQUEST,
                "formation_type must be deep_saline_aquifer, depleted_hydrocarbon, or basalt_mineralization".to_string(),
            ));
        }
    };
    check_range(req.injection_rate_t_day, 10.0, 20_000.0, "injection_rate_t_day")?;
    check_range(req.tvd_m, 300.0, 5000.0, "tvd_m")?;
    check_range(req.wellhead_pressure_bar, 20.0, 250.0, "wellhead_pressure_bar")?;
    check_range(req.co2_column_density_kg_m3, 500.0, 1050.0, "co2_column_density_kg_m3")?;
    check_range(req.tubing_friction_loss_bar, 0.0, 80.0, "tubing_friction_loss_bar")?;
    check_range(req.fracture_gradient_bar_km, 100.0, 260.0, "fracture_gradient_bar_km")?;
    check_range(req.caprock_thickness_m, 1.0, 500.0, "caprock_thickness_m")?;
    check_range(req.annulus_pressure_margin_bar, 0.0, 100.0, "annulus_pressure_margin_bar")?;

    let hydrostatic_pressure_bar = req.co2_column_density_kg_m3 * GRAVITY_M_S2 * req.tvd_m / 100_000.0;
    let bottomhole_pressure_bar = (req.wellhead_pressure_bar + hydrostatic_pressure_bar - req.tubing_friction_loss_bar).max(0.0);
    let fracture_pressure_bar = req.fracture_gradient_bar_km * (req.tvd_m / 1000.0);
    // 40 CFR 146.88(a): maximum injection pressure shall not exceed 90% of fracture pressure.
    let max_allowable_bhp_bar = 0.90 * fracture_pressure_bar;
    let bhp_fracture_utilization = bottomhole_pressure_bar / max_allowable_bhp_bar;
    let annual_storage_kt_yr = req.injection_rate_t_day * 365.0 / 1000.0;

    let epa_class_vi_compliant = req.tvd_m >= min_tvd_m
        && req.caprock_thickness_m >= min_caprock_m
        && bhp_fracture_utilization <= 1.0
        && req.annulus_pressure_margin_bar >= 7.0;

    Ok(Co2InjectionWellRecord {
        id: 0,
        name,
        formation_type: req.formation_type.clone(),
        injection_rate_t_day: round2(req.injection_rate_t_day),
        tvd_m: round2(req.tvd_m),
        wellhead_pressure_bar: round2(req.wellhead_pressure_bar),
        co2_column_density_kg_m3: round2(req.co2_column_density_kg_m3),
        tubing_friction_loss_bar: round2(req.tubing_friction_loss_bar),
        fracture_gradient_bar_km: round2(req.fracture_gradient_bar_km),
        caprock_thickness_m: round2(req.caprock_thickness_m),
        annulus_pressure_margin_bar: round2(req.annulus_pressure_margin_bar),
        hydrostatic_pressure_bar: round2(hydrostatic_pressure_bar),
        bottomhole_pressure_bar: round2(bottomhole_pressure_bar),
        fracture_pressure_bar: round2(fracture_pressure_bar),
        max_allowable_bhp_bar: round2(max_allowable_bhp_bar),
        bhp_fracture_utilization: round4(bhp_fracture_utilization),
        annual_storage_kt_yr: round2(annual_storage_kt_yr),
        epa_class_vi_compliant,
        locked: req.locked,
    })
}

pub(crate) fn list_injection_wells_inner(state: &StudioState) -> Result<Value, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    Ok(json!({ "injection_wells": cat.injection_wells }))
}

pub(crate) fn create_injection_well_inner(
    state: &StudioState,
    req: CreateCo2InjectionWellRequest,
) -> Result<Co2InjectionWellRecord, (StatusCode, String)> {
    let mut rec = compute_co2_injection_well(&req)?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    if cat.injection_wells.len() >= MAX_RECORDS {
        return Err((StatusCode::BAD_REQUEST, format!("injection_wells cap of {MAX_RECORDS} reached")));
    }
    let id = next_id(&cat.injection_wells, |x| x.id)?;
    let before = cat.injection_wells.clone();
    rec.id = id;
    cat.injection_wells.push(rec.clone());
    let after = cat.injection_wells.clone();
    hist.push_undo(StudioCommand::InjectionWellsMutated { before, after });
    Ok(rec)
}

pub(crate) fn delete_injection_well_inner(state: &StudioState, id: u32) -> Result<Value, (StatusCode, String)> {
    if id == 0 {
        return Err((StatusCode::BAD_REQUEST, "id must be >= 1".to_string()));
    }
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let pos = cat
        .injection_wells
        .iter()
        .position(|r| r.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("injection_well {id} not found")))?;
    if cat.injection_wells[pos].locked {
        return Err((StatusCode::CONFLICT, format!("injection_well {id} is locked")));
    }
    let before = cat.injection_wells.clone();
    let removed = cat.injection_wells.remove(pos);
    let after = cat.injection_wells.clone();
    hist.push_undo(StudioCommand::InjectionWellsMutated { before, after });
    Ok(json!({ "deleted": removed }))
}

// ============================================================================
// REST Handlers
// ============================================================================

pub(crate) async fn api_list_capture_units(State(state): State<StudioState>, headers: HeaderMap) -> (StatusCode, Json<Value>) {
    if let Err((st, m)) = require_studio_role_with_member_role(&state, &headers, Role::Viewer) {
        return err_resp(st, m);
    }
    match list_capture_units_inner(&state) {
        Ok(v) => (StatusCode::OK, Json(v)),
        Err((st, m)) => err_resp(st, m),
    }
}

pub(crate) async fn api_create_capture_unit(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateCarbonCaptureUnitRequest>,
) -> (StatusCode, Json<Value>) {
    if let Err((st, m)) = require_studio_role_with_member_role(&state, &headers, Role::Editor) {
        return err_resp(st, m);
    }
    match create_capture_unit_inner(&state, req) {
        Ok(rec) => (StatusCode::CREATED, Json(json!(rec))),
        Err((st, m)) => err_resp(st, m),
    }
}

pub(crate) async fn api_delete_capture_unit(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> (StatusCode, Json<Value>) {
    if let Err((st, m)) = require_studio_role_with_member_role(&state, &headers, Role::Editor) {
        return err_resp(st, m);
    }
    match delete_capture_unit_inner(&state, id) {
        Ok(v) => (StatusCode::OK, Json(v)),
        Err((st, m)) => err_resp(st, m),
    }
}

pub(crate) async fn api_list_co2_pipelines(State(state): State<StudioState>, headers: HeaderMap) -> (StatusCode, Json<Value>) {
    if let Err((st, m)) = require_studio_role_with_member_role(&state, &headers, Role::Viewer) {
        return err_resp(st, m);
    }
    match list_co2_pipelines_inner(&state) {
        Ok(v) => (StatusCode::OK, Json(v)),
        Err((st, m)) => err_resp(st, m),
    }
}

pub(crate) async fn api_create_co2_pipeline(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateCo2PipelineTrunkRequest>,
) -> (StatusCode, Json<Value>) {
    if let Err((st, m)) = require_studio_role_with_member_role(&state, &headers, Role::Editor) {
        return err_resp(st, m);
    }
    match create_co2_pipeline_inner(&state, req) {
        Ok(rec) => (StatusCode::CREATED, Json(json!(rec))),
        Err((st, m)) => err_resp(st, m),
    }
}

pub(crate) async fn api_delete_co2_pipeline(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> (StatusCode, Json<Value>) {
    if let Err((st, m)) = require_studio_role_with_member_role(&state, &headers, Role::Editor) {
        return err_resp(st, m);
    }
    match delete_co2_pipeline_inner(&state, id) {
        Ok(v) => (StatusCode::OK, Json(v)),
        Err((st, m)) => err_resp(st, m),
    }
}

pub(crate) async fn api_list_injection_wells(State(state): State<StudioState>, headers: HeaderMap) -> (StatusCode, Json<Value>) {
    if let Err((st, m)) = require_studio_role_with_member_role(&state, &headers, Role::Viewer) {
        return err_resp(st, m);
    }
    match list_injection_wells_inner(&state) {
        Ok(v) => (StatusCode::OK, Json(v)),
        Err((st, m)) => err_resp(st, m),
    }
}

pub(crate) async fn api_create_injection_well(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateCo2InjectionWellRequest>,
) -> (StatusCode, Json<Value>) {
    if let Err((st, m)) = require_studio_role_with_member_role(&state, &headers, Role::Editor) {
        return err_resp(st, m);
    }
    match create_injection_well_inner(&state, req) {
        Ok(rec) => (StatusCode::CREATED, Json(json!(rec))),
        Err((st, m)) => err_resp(st, m),
    }
}

pub(crate) async fn api_delete_injection_well(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> (StatusCode, Json<Value>) {
    if let Err((st, m)) = require_studio_role_with_member_role(&state, &headers, Role::Editor) {
        return err_resp(st, m);
    }
    match delete_injection_well_inner(&state, id) {
        Ok(v) => (StatusCode::OK, Json(v)),
        Err((st, m)) => err_resp(st, m),
    }
}

// ============================================================================
// MCP Dispatchers (318 -> 321)
// ============================================================================

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct DeleteByIdArgs {
    id: u32,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct EmptyListArgs {}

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

pub(crate) fn mcp_manage_carbon_capture_unit(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let (action, rest) = split_mcp_action(args)?;
    match action.as_str() {
        "list" => {
            let _: EmptyListArgs = serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            list_capture_units_inner(state)
        }
        "create" => {
            require_editor(role)?;
            let req: CreateCarbonCaptureUnitRequest = serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            let rec = create_capture_unit_inner(state, req)?;
            Ok(json!(rec))
        }
        "delete" => {
            require_editor(role)?;
            let del: DeleteByIdArgs = serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            delete_capture_unit_inner(state, del.id)
        }
        _ => Err((StatusCode::BAD_REQUEST, "action must be list, create, or delete".to_string())),
    }
}

pub(crate) fn mcp_manage_co2_pipeline_trunk(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let (action, rest) = split_mcp_action(args)?;
    match action.as_str() {
        "list" => {
            let _: EmptyListArgs = serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            list_co2_pipelines_inner(state)
        }
        "create" => {
            require_editor(role)?;
            let req: CreateCo2PipelineTrunkRequest = serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            let rec = create_co2_pipeline_inner(state, req)?;
            Ok(json!(rec))
        }
        "delete" => {
            require_editor(role)?;
            let del: DeleteByIdArgs = serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            delete_co2_pipeline_inner(state, del.id)
        }
        _ => Err((StatusCode::BAD_REQUEST, "action must be list, create, or delete".to_string())),
    }
}

pub(crate) fn mcp_manage_co2_injection_well(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let (action, rest) = split_mcp_action(args)?;
    match action.as_str() {
        "list" => {
            let _: EmptyListArgs = serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            list_injection_wells_inner(state)
        }
        "create" => {
            require_editor(role)?;
            let req: CreateCo2InjectionWellRequest = serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            let rec = create_injection_well_inner(state, req)?;
            Ok(json!(rec))
        }
        "delete" => {
            require_editor(role)?;
            let del: DeleteByIdArgs = serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            delete_injection_well_inner(state, del.id)
        }
        _ => Err((StatusCode::BAD_REQUEST, "action must be list, create, or delete".to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_cc() -> CreateCarbonCaptureUnitRequest {
        CreateCarbonCaptureUnitRequest {
            name: "Amine-Unit-1".to_string(),
            capture_technology: "amine_post_combustion".to_string(),
            co2_captured_t_day: 1200.0,
            capture_rate_pct: 92.0,
            specific_thermal_gj_t: 2.8,
            specific_elec_kwh_t: 220.0,
            grid_carbon_intensity_kg_mwh: 150.0,
            amine_slip_ppmv: 2.0,
            locked: false,
        }
    }

    fn sample_co() -> CreateCo2PipelineTrunkRequest {
        CreateCo2PipelineTrunkRequest {
            name: "CO2-Trunk-1".to_string(),
            pipeline_class: "onshore_trunk".to_string(),
            mass_flow_t_h: 600.0,
            operating_pressure_bar: 120.0,
            operating_temp_c: 28.0,
            co2_density_kg_m3: 820.0,
            pipe_od_mm: 508.0,
            pipe_wall_mm: 19.05,
            smys_mpa: 450.0,
            water_content_ppmv: 25.0,
            charpy_cvn_j: 220.0,
            locked: false,
        }
    }

    fn sample_cs() -> CreateCo2InjectionWellRequest {
        CreateCo2InjectionWellRequest {
            name: "Well-VI-1".to_string(),
            formation_type: "deep_saline_aquifer".to_string(),
            injection_rate_t_day: 2500.0,
            tvd_m: 1800.0,
            wellhead_pressure_bar: 95.0,
            co2_column_density_kg_m3: 780.0,
            tubing_friction_loss_bar: 12.0,
            fracture_gradient_bar_km: 170.0,
            caprock_thickness_m: 65.0,
            annulus_pressure_margin_bar: 15.0,
            locked: false,
        }
    }

    #[test]
    fn phase106_unit_physics_and_nan_inf_boundaries() {
        let cc = compute_carbon_capture_unit(&sample_cc()).expect("valid CC");
        assert!(cc.iso27919_compliant);
        assert!((cc.thermal_reboiler_mw - 38.89).abs() < 0.02);
        assert!((cc.electrical_parasitic_mw - 11.0).abs() < 0.02);
        assert!((cc.net_removal_efficiency_pct - 96.70).abs() < 0.02);

        for bad_val in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let mut r = sample_cc();
            r.co2_captured_t_day = bad_val;
            assert!(compute_carbon_capture_unit(&r).is_err());
            let mut r = sample_cc();
            r.capture_rate_pct = bad_val;
            assert!(compute_carbon_capture_unit(&r).is_err());
            let mut r = sample_cc();
            r.specific_thermal_gj_t = bad_val;
            assert!(compute_carbon_capture_unit(&r).is_err());
            let mut r = sample_cc();
            r.specific_elec_kwh_t = bad_val;
            assert!(compute_carbon_capture_unit(&r).is_err());
            let mut r = sample_cc();
            r.grid_carbon_intensity_kg_mwh = bad_val;
            assert!(compute_carbon_capture_unit(&r).is_err());
            let mut r = sample_cc();
            r.amine_slip_ppmv = bad_val;
            assert!(compute_carbon_capture_unit(&r).is_err());
        }

        let co = compute_co2_pipeline_trunk(&sample_co()).expect("valid CO");
        assert!(co.dnv_f104_compliant);
        assert!((co.hoop_stress_mpa - 160.0).abs() < 0.02);
        assert!((co.allowable_stress_mpa - 324.0).abs() < 0.02);

        let mut bad_wall = sample_co();
        bad_wall.pipe_od_mm = 100.0;
        bad_wall.pipe_wall_mm = 50.0;
        assert!(compute_co2_pipeline_trunk(&bad_wall).is_err());

        for bad_val in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let mut r = sample_co();
            r.mass_flow_t_h = bad_val;
            assert!(compute_co2_pipeline_trunk(&r).is_err());
            let mut r = sample_co();
            r.operating_pressure_bar = bad_val;
            assert!(compute_co2_pipeline_trunk(&r).is_err());
            let mut r = sample_co();
            r.operating_temp_c = bad_val;
            assert!(compute_co2_pipeline_trunk(&r).is_err());
            let mut r = sample_co();
            r.co2_density_kg_m3 = bad_val;
            assert!(compute_co2_pipeline_trunk(&r).is_err());
            let mut r = sample_co();
            r.pipe_od_mm = bad_val;
            assert!(compute_co2_pipeline_trunk(&r).is_err());
            let mut r = sample_co();
            r.pipe_wall_mm = bad_val;
            assert!(compute_co2_pipeline_trunk(&r).is_err());
            let mut r = sample_co();
            r.smys_mpa = bad_val;
            assert!(compute_co2_pipeline_trunk(&r).is_err());
            let mut r = sample_co();
            r.water_content_ppmv = bad_val;
            assert!(compute_co2_pipeline_trunk(&r).is_err());
            let mut r = sample_co();
            r.charpy_cvn_j = bad_val;
            assert!(compute_co2_pipeline_trunk(&r).is_err());
        }

        let cs = compute_co2_injection_well(&sample_cs()).expect("valid CS");
        assert!(cs.epa_class_vi_compliant);
        assert!((cs.max_allowable_bhp_bar - 275.40).abs() < 0.02);

        for bad_val in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let mut r = sample_cs();
            r.injection_rate_t_day = bad_val;
            assert!(compute_co2_injection_well(&r).is_err());
            let mut r = sample_cs();
            r.tvd_m = bad_val;
            assert!(compute_co2_injection_well(&r).is_err());
            let mut r = sample_cs();
            r.wellhead_pressure_bar = bad_val;
            assert!(compute_co2_injection_well(&r).is_err());
            let mut r = sample_cs();
            r.co2_column_density_kg_m3 = bad_val;
            assert!(compute_co2_injection_well(&r).is_err());
            let mut r = sample_cs();
            r.tubing_friction_loss_bar = bad_val;
            assert!(compute_co2_injection_well(&r).is_err());
            let mut r = sample_cs();
            r.fracture_gradient_bar_km = bad_val;
            assert!(compute_co2_injection_well(&r).is_err());
            let mut r = sample_cs();
            r.caprock_thickness_m = bad_val;
            assert!(compute_co2_injection_well(&r).is_err());
            let mut r = sample_cs();
            r.annulus_pressure_margin_bar = bad_val;
            assert!(compute_co2_injection_well(&r).is_err());
        }
    }
}
