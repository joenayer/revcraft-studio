//! Phase 107: District Energy Heating/Cooling Plant, Stratified Thermal Energy Storage (TES)
//! & EN 13941 Pre-Insulated Distribution Piping Suite (321 -> 324 MCP tools):
//! - DE #322: `revcraft_manage_district_energy_plant` (`/api/studio/district-energy/central-plants`)
//!   ASHRAE District Heating/Cooling Guide / IDEA / EU EED CHP & central plant sizing.
//! - TS #323: `revcraft_manage_thermal_energy_storage` (`/api/studio/district-energy/tes-tanks`)
//!   ANSI/ASHRAE Standard 150 stratified chilled/hot water & ice-slurry TES tank sizing,
//!   usable thermal MWh, aspect ratio, and diffuser densimetric Froude number.
//! - DP #324: `revcraft_manage_district_piping_run` (`/api/studio/district-energy/piping-runs`)
//!   EN 13941 pre-insulated bonded district piping hydraulics (3-regime Darcy-Weisbach /
//!   Swamee-Jain from repo-local `mep-network-hardy-cross` skill), cylindrical PUR heat loss,
//!   and restrained axial thermal stress utilization.

use std::f64::consts::{FRAC_PI_4, PI};

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use revcraft_cloud_workshare::Role;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{StudioCommand, StudioState, require_studio_role_with_member_role};

const MAX_RECORDS: usize = 512;
const WATER_CP_KJ_KG_K: f64 = 4.186;
const ICE_LATENT_HEAT_KJ_KG: f64 = 333.5;
const ICE_SLURRY_MASS_FRACTION: f64 = 0.20;
const GRAVITY_M_S2: f64 = 9.80665;
const STEEL_YOUNGS_MODULUS_MPA: f64 = 205_000.0;
const STEEL_ALPHA_PER_K: f64 = 1.2e-5;

/// Tanaka et al. (2001) liquid water density [kg/m^3], C-infinity smooth across 0..=140 C
/// and capturing the 3.983 C density maximum accurately for stratified chilled-water TES.
fn water_density_kg_m3(temp_c: f64) -> f64 {
    let dt = temp_c - 3.983035;
    999.974950 * (1.0 - (dt * dt * (temp_c + 301.797)) / (522_528.9 * (temp_c + 69.34881)))
}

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
// DE #322: District Energy Central Plant (ASHRAE / IDEA / EU EED)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DistrictEnergyPlantRecord {
    pub id: u32,
    pub name: String,
    pub plant_type: String,
    pub thermal_capacity_mw: f64,
    pub electrical_output_mw: f64,
    pub fuel_or_elec_input_mw: f64,
    pub supply_temp_c: f64,
    pub return_temp_c: f64,
    pub annual_load_factor_pct: f64,
    pub distribution_loss_pct: f64,
    pub delta_t_k: f64,
    pub mass_flow_kg_s: f64,
    pub overall_efficiency_or_cop: f64,
    pub net_delivered_thermal_mw: f64,
    pub annual_delivered_gwh: f64,
    pub ashrae_idea_compliant: bool,
    pub locked: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateDistrictEnergyPlantRequest {
    pub name: String,
    pub plant_type: String,
    pub thermal_capacity_mw: f64,
    pub electrical_output_mw: f64,
    pub fuel_or_elec_input_mw: f64,
    pub supply_temp_c: f64,
    pub return_temp_c: f64,
    pub annual_load_factor_pct: f64,
    pub distribution_loss_pct: f64,
    #[serde(default)]
    pub locked: bool,
}

fn compute_district_energy_plant(req: &CreateDistrictEnergyPlantRequest) -> Result<DistrictEnergyPlantRecord, (StatusCode, String)> {
    let name = validate_name(&req.name)?;
    let (is_chiller, min_delta_t_k) = match req.plant_type.as_str() {
        "chp_gas_turbine" => (false, 25.0),
        "central_heat_pump" => (false, 15.0),
        "district_chiller_plant" => (true, 6.0),
        "waste_heat_recovery" => (false, 20.0),
        _ => {
            return Err((
                StatusCode::BAD_REQUEST,
                "plant_type must be chp_gas_turbine, central_heat_pump, district_chiller_plant, or waste_heat_recovery".to_string(),
            ));
        }
    };
    check_range(req.thermal_capacity_mw, 0.5, 500.0, "thermal_capacity_mw")?;
    check_range(req.electrical_output_mw, 0.0, 500.0, "electrical_output_mw")?;
    check_range(req.fuel_or_elec_input_mw, 0.1, 1000.0, "fuel_or_elec_input_mw")?;
    check_range(req.supply_temp_c, 2.0, 140.0, "supply_temp_c")?;
    check_range(req.return_temp_c, 2.0, 120.0, "return_temp_c")?;
    check_range(req.annual_load_factor_pct, 10.0, 98.0, "annual_load_factor_pct")?;
    check_range(req.distribution_loss_pct, 0.5, 30.0, "distribution_loss_pct")?;

    if req.plant_type != "chp_gas_turbine" && req.electrical_output_mw > 0.0 {
        return Err((StatusCode::BAD_REQUEST, "electrical_output_mw must be 0.0 for non-CHP plant types".to_string()));
    }

    if is_chiller {
        if req.return_temp_c <= req.supply_temp_c {
            return Err((
                StatusCode::BAD_REQUEST,
                "for district_chiller_plant, return_temp_c must be greater than supply_temp_c".to_string(),
            ));
        }
    } else if req.supply_temp_c <= req.return_temp_c {
        return Err((StatusCode::BAD_REQUEST, "for heating plants, supply_temp_c must be greater than return_temp_c".to_string()));
    }

    let delta_t_k = (req.supply_temp_c - req.return_temp_c).abs();
    if delta_t_k < 2.0 {
        return Err((StatusCode::BAD_REQUEST, "temperature differential must be >= 2.0 K".to_string()));
    }

    let mass_flow_kg_s = (req.thermal_capacity_mw * 1000.0) / (WATER_CP_KJ_KG_K * delta_t_k);
    let (overall_efficiency_or_cop, perf_ok) = match req.plant_type.as_str() {
        "chp_gas_turbine" => {
            let eff_pct = ((req.thermal_capacity_mw + req.electrical_output_mw) / req.fuel_or_elec_input_mw) * 100.0;
            (eff_pct, (75.0..=100.0).contains(&eff_pct))
        }
        "waste_heat_recovery" => {
            let eff_pct = (req.thermal_capacity_mw / req.fuel_or_elec_input_mw) * 100.0;
            (eff_pct, (70.0..=100.0).contains(&eff_pct))
        }
        "central_heat_pump" => {
            let cop = req.thermal_capacity_mw / req.fuel_or_elec_input_mw;
            (cop, (3.0..=10.0).contains(&cop))
        }
        "district_chiller_plant" => {
            let cop = req.thermal_capacity_mw / req.fuel_or_elec_input_mw;
            (cop, (5.5..=12.0).contains(&cop))
        }
        _ => (0.0, false),
    };

    let net_delivered_thermal_mw = req.thermal_capacity_mw * (1.0 - req.distribution_loss_pct / 100.0);
    let annual_delivered_gwh = net_delivered_thermal_mw * 8760.0 * (req.annual_load_factor_pct / 100.0) / 1000.0;
    let ashrae_idea_compliant = perf_ok && delta_t_k >= min_delta_t_k && req.distribution_loss_pct <= 12.0;

    Ok(DistrictEnergyPlantRecord {
        id: 0,
        name,
        plant_type: req.plant_type.clone(),
        thermal_capacity_mw: round2(req.thermal_capacity_mw),
        electrical_output_mw: round2(req.electrical_output_mw),
        fuel_or_elec_input_mw: round2(req.fuel_or_elec_input_mw),
        supply_temp_c: round2(req.supply_temp_c),
        return_temp_c: round2(req.return_temp_c),
        annual_load_factor_pct: round2(req.annual_load_factor_pct),
        distribution_loss_pct: round2(req.distribution_loss_pct),
        delta_t_k: round2(delta_t_k),
        mass_flow_kg_s: round2(mass_flow_kg_s),
        overall_efficiency_or_cop: round2(overall_efficiency_or_cop),
        net_delivered_thermal_mw: round2(net_delivered_thermal_mw),
        annual_delivered_gwh: round2(annual_delivered_gwh),
        ashrae_idea_compliant,
        locked: req.locked,
    })
}

pub(crate) fn list_district_plants_inner(state: &StudioState) -> Result<Value, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    Ok(json!({ "central_plants": cat.district_plants }))
}

pub(crate) fn create_district_plant_inner(
    state: &StudioState,
    req: CreateDistrictEnergyPlantRequest,
) -> Result<DistrictEnergyPlantRecord, (StatusCode, String)> {
    let mut rec = compute_district_energy_plant(&req)?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    if cat.district_plants.len() >= MAX_RECORDS {
        return Err((StatusCode::BAD_REQUEST, format!("central_plants cap of {MAX_RECORDS} reached")));
    }
    let id = next_id(&cat.district_plants, |x| x.id)?;
    let before = cat.district_plants.clone();
    rec.id = id;
    cat.district_plants.push(rec.clone());
    let after = cat.district_plants.clone();
    hist.push_undo(StudioCommand::DistrictPlantsMutated { before, after });
    Ok(rec)
}

pub(crate) fn delete_district_plant_inner(state: &StudioState, id: u32) -> Result<Value, (StatusCode, String)> {
    if id == 0 {
        return Err((StatusCode::BAD_REQUEST, "id must be >= 1".to_string()));
    }
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let pos = cat
        .district_plants
        .iter()
        .position(|r| r.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("central_plant {id} not found")))?;
    if cat.district_plants[pos].locked {
        return Err((StatusCode::CONFLICT, format!("central_plant {id} is locked")));
    }
    let before = cat.district_plants.clone();
    let removed = cat.district_plants.remove(pos);
    let after = cat.district_plants.clone();
    hist.push_undo(StudioCommand::DistrictPlantsMutated { before, after });
    Ok(json!({ "deleted": removed }))
}

// ============================================================================
// TS #323: Stratified Thermal Energy Storage Tank (ANSI/ASHRAE 150)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ThermalEnergyStorageRecord {
    pub id: u32,
    pub name: String,
    pub tes_mode: String,
    pub tank_diameter_m: f64,
    pub water_height_m: f64,
    pub hot_temp_c: f64,
    pub cold_temp_c: f64,
    pub figure_of_merit: f64,
    pub charge_discharge_hours: f64,
    pub diffuser_inlet_velocity_m_s: f64,
    pub diffuser_slot_height_m: f64,
    pub standby_loss_pct_day: f64,
    pub tank_volume_m3: f64,
    pub usable_thermal_mwh: f64,
    pub peak_discharge_mw: f64,
    pub aspect_ratio_h_d: f64,
    pub diffuser_froude_number: f64,
    pub ashrae150_compliant: bool,
    pub locked: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateThermalEnergyStorageRequest {
    pub name: String,
    pub tes_mode: String,
    pub tank_diameter_m: f64,
    pub water_height_m: f64,
    pub hot_temp_c: f64,
    pub cold_temp_c: f64,
    pub figure_of_merit: f64,
    pub charge_discharge_hours: f64,
    pub diffuser_inlet_velocity_m_s: f64,
    pub diffuser_slot_height_m: f64,
    pub standby_loss_pct_day: f64,
    #[serde(default)]
    pub locked: bool,
}

fn compute_thermal_energy_storage(req: &CreateThermalEnergyStorageRequest) -> Result<ThermalEnergyStorageRecord, (StatusCode, String)> {
    let name = validate_name(&req.name)?;
    let (min_dt_k, min_fom, max_froude, latent_kj_kg) = match req.tes_mode.as_str() {
        "chilled_water_stratified" => (6.0, 0.85, 2.0, 0.0),
        "hot_water_stratified" => (25.0, 0.85, 2.0, 0.0),
        "ice_slurry_latent" => (4.0, 0.80, 2.5, ICE_SLURRY_MASS_FRACTION * ICE_LATENT_HEAT_KJ_KG),
        _ => {
            return Err((
                StatusCode::BAD_REQUEST,
                "tes_mode must be chilled_water_stratified, hot_water_stratified, or ice_slurry_latent".to_string(),
            ));
        }
    };
    check_range(req.tank_diameter_m, 2.0, 60.0, "tank_diameter_m")?;
    check_range(req.water_height_m, 4.0, 45.0, "water_height_m")?;
    check_range(req.hot_temp_c, 8.0, 98.0, "hot_temp_c")?;
    check_range(req.cold_temp_c, 0.0, 75.0, "cold_temp_c")?;
    if req.hot_temp_c <= req.cold_temp_c {
        return Err((StatusCode::BAD_REQUEST, "hot_temp_c must be greater than cold_temp_c".to_string()));
    }
    check_range(req.figure_of_merit, 0.50, 0.99, "figure_of_merit")?;
    check_range(req.charge_discharge_hours, 1.0, 24.0, "charge_discharge_hours")?;
    check_range(req.diffuser_inlet_velocity_m_s, 0.01, 1.5, "diffuser_inlet_velocity_m_s")?;
    check_range(req.diffuser_slot_height_m, 0.02, 0.50, "diffuser_slot_height_m")?;
    check_range(req.standby_loss_pct_day, 0.05, 5.0, "standby_loss_pct_day")?;

    let tank_volume_m3 = FRAC_PI_4 * req.tank_diameter_m * req.tank_diameter_m * req.water_height_m;
    let delta_t_k = req.hot_temp_c - req.cold_temp_c;
    let rho_cold = water_density_kg_m3(req.cold_temp_c);
    let rho_hot = water_density_kg_m3(req.hot_temp_c);
    let rho_avg = 0.5 * (rho_cold + rho_hot);
    let effective_enthalpy_kj_kg = WATER_CP_KJ_KG_K * delta_t_k + latent_kj_kg;
    let usable_thermal_mwh = (tank_volume_m3 * rho_avg * effective_enthalpy_kj_kg * req.figure_of_merit) / 3_600_000.0;
    let peak_discharge_mw = usable_thermal_mwh / req.charge_discharge_hours;
    let aspect_ratio_h_d = req.water_height_m / req.tank_diameter_m;

    let delta_rho_over_rho = ((rho_cold - rho_hot).abs() / rho_avg).max(1.0e-5);
    let diffuser_froude_number = req.diffuser_inlet_velocity_m_s / (GRAVITY_M_S2 * req.diffuser_slot_height_m * delta_rho_over_rho).sqrt();

    let ashrae150_compliant = delta_t_k >= min_dt_k
        && req.figure_of_merit >= min_fom
        && diffuser_froude_number <= max_froude
        && req.standby_loss_pct_day <= 1.5
        && (0.4..=3.0).contains(&aspect_ratio_h_d);

    Ok(ThermalEnergyStorageRecord {
        id: 0,
        name,
        tes_mode: req.tes_mode.clone(),
        tank_diameter_m: round2(req.tank_diameter_m),
        water_height_m: round2(req.water_height_m),
        hot_temp_c: round2(req.hot_temp_c),
        cold_temp_c: round2(req.cold_temp_c),
        figure_of_merit: round3(req.figure_of_merit),
        charge_discharge_hours: round2(req.charge_discharge_hours),
        diffuser_inlet_velocity_m_s: round3(req.diffuser_inlet_velocity_m_s),
        diffuser_slot_height_m: round3(req.diffuser_slot_height_m),
        standby_loss_pct_day: round2(req.standby_loss_pct_day),
        tank_volume_m3: round2(tank_volume_m3),
        usable_thermal_mwh: round2(usable_thermal_mwh),
        peak_discharge_mw: round2(peak_discharge_mw),
        aspect_ratio_h_d: round3(aspect_ratio_h_d),
        diffuser_froude_number: round3(diffuser_froude_number),
        ashrae150_compliant,
        locked: req.locked,
    })
}

pub(crate) fn list_tes_tanks_inner(state: &StudioState) -> Result<Value, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    Ok(json!({ "tes_tanks": cat.tes_tanks }))
}

pub(crate) fn create_tes_tank_inner(
    state: &StudioState,
    req: CreateThermalEnergyStorageRequest,
) -> Result<ThermalEnergyStorageRecord, (StatusCode, String)> {
    let mut rec = compute_thermal_energy_storage(&req)?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    if cat.tes_tanks.len() >= MAX_RECORDS {
        return Err((StatusCode::BAD_REQUEST, format!("tes_tanks cap of {MAX_RECORDS} reached")));
    }
    let id = next_id(&cat.tes_tanks, |x| x.id)?;
    let before = cat.tes_tanks.clone();
    rec.id = id;
    cat.tes_tanks.push(rec.clone());
    let after = cat.tes_tanks.clone();
    hist.push_undo(StudioCommand::TesTanksMutated { before, after });
    Ok(rec)
}

pub(crate) fn delete_tes_tank_inner(state: &StudioState, id: u32) -> Result<Value, (StatusCode, String)> {
    if id == 0 {
        return Err((StatusCode::BAD_REQUEST, "id must be >= 1".to_string()));
    }
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let pos = cat.tes_tanks.iter().position(|r| r.id == id).ok_or_else(|| (StatusCode::NOT_FOUND, format!("tes_tank {id} not found")))?;
    if cat.tes_tanks[pos].locked {
        return Err((StatusCode::CONFLICT, format!("tes_tank {id} is locked")));
    }
    let before = cat.tes_tanks.clone();
    let removed = cat.tes_tanks.remove(pos);
    let after = cat.tes_tanks.clone();
    hist.push_undo(StudioCommand::TesTanksMutated { before, after });
    Ok(json!({ "deleted": removed }))
}

// ============================================================================
// DP #324: EN 13941 Pre-Insulated District Piping Run (mep-network-hardy-cross)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DistrictPipingRunRecord {
    pub id: u32,
    pub name: String,
    pub insulation_series: String,
    pub mass_flow_kg_s: f64,
    pub pipe_id_mm: f64,
    pub pipe_length_m: f64,
    pub roughness_mm: f64,
    pub fluid_temp_c: f64,
    pub ground_temp_c: f64,
    pub insulation_thickness_mm: f64,
    pub pu_foam_k_w_mk: f64,
    pub steel_smys_mpa: f64,
    pub operating_pressure_bar: f64,
    pub velocity_m_s: f64,
    pub reynolds_number: f64,
    pub friction_factor: f64,
    pub pressure_drop_pa_m: f64,
    pub total_pressure_drop_bar: f64,
    pub heat_loss_w_m: f64,
    pub thermal_axial_stress_mpa: f64,
    pub thermal_stress_utilization: f64,
    pub en13941_compliant: bool,
    pub locked: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateDistrictPipingRunRequest {
    pub name: String,
    pub insulation_series: String,
    pub mass_flow_kg_s: f64,
    pub pipe_id_mm: f64,
    pub pipe_length_m: f64,
    pub roughness_mm: f64,
    pub fluid_temp_c: f64,
    pub ground_temp_c: f64,
    pub insulation_thickness_mm: f64,
    pub pu_foam_k_w_mk: f64,
    pub steel_smys_mpa: f64,
    pub operating_pressure_bar: f64,
    #[serde(default)]
    pub locked: bool,
}

fn swamee_jain_friction(re: f64, rel_roughness: f64) -> f64 {
    let denom = (rel_roughness / 3.7 + 5.74 / re.powf(0.9)).log10();
    0.25 / (denom * denom)
}

fn darcy_friction_3_regime(re: f64, rel_roughness: f64) -> f64 {
    if re < 2300.0 {
        64.0 / re.max(1.0)
    } else if re > 4000.0 {
        swamee_jain_friction(re, rel_roughness)
    } else {
        let f_lam = 64.0 / 2300.0;
        let f_turb = swamee_jain_friction(4000.0, rel_roughness);
        let t = (re - 2300.0) / 1700.0;
        let smooth = t * t * (3.0 - 2.0 * t);
        f_lam + (f_turb - f_lam) * smooth
    }
}

fn compute_district_piping_run(req: &CreateDistrictPipingRunRequest) -> Result<DistrictPipingRunRecord, (StatusCode, String)> {
    let name = validate_name(&req.name)?;
    let max_heat_loss_w_m = match req.insulation_series.as_str() {
        "series_1_standard" => 45.0,
        "series_2_reinforced" => 35.0,
        "series_3_super" => 25.0,
        _ => {
            return Err((
                StatusCode::BAD_REQUEST,
                "insulation_series must be series_1_standard, series_2_reinforced, or series_3_super".to_string(),
            ));
        }
    };
    check_range(req.mass_flow_kg_s, 1.0, 5000.0, "mass_flow_kg_s")?;
    check_range(req.pipe_id_mm, 50.0, 1200.0, "pipe_id_mm")?;
    check_range(req.pipe_length_m, 10.0, 50_000.0, "pipe_length_m")?;
    check_range(req.roughness_mm, 0.001, 2.0, "roughness_mm")?;
    check_range(req.fluid_temp_c, 4.0, 140.0, "fluid_temp_c")?;
    check_range(req.ground_temp_c, -5.0, 35.0, "ground_temp_c")?;
    check_range(req.insulation_thickness_mm, 20.0, 200.0, "insulation_thickness_mm")?;
    check_range(req.pu_foam_k_w_mk, 0.020, 0.050, "pu_foam_k_w_mk")?;
    check_range(req.steel_smys_mpa, 215.0, 485.0, "steel_smys_mpa")?;
    check_range(req.operating_pressure_bar, 2.0, 40.0, "operating_pressure_bar")?;

    let d_m = req.pipe_id_mm / 1000.0;
    let flow_area_m2 = FRAC_PI_4 * d_m * d_m;
    let rho = water_density_kg_m3(req.fluid_temp_c);
    let nu_m2_s = (1.79e-6 / (1.0 + 0.03368 * req.fluid_temp_c + 0.000221 * req.fluid_temp_c * req.fluid_temp_c)).max(2.0e-7);

    let velocity_m_s = req.mass_flow_kg_s / (rho * flow_area_m2);
    let reynolds_number = velocity_m_s * d_m / nu_m2_s;
    let rel_roughness = req.roughness_mm / req.pipe_id_mm;
    let friction_factor = darcy_friction_3_regime(reynolds_number, rel_roughness);
    let pressure_drop_pa_m = friction_factor * (rho * velocity_m_s * velocity_m_s) / (2.0 * d_m);
    let total_pressure_drop_bar = pressure_drop_pa_m * req.pipe_length_m / 100_000.0;

    let r_i = req.pipe_id_mm / 2.0;
    let r_o = r_i + req.insulation_thickness_mm;
    let r_ins_m_k_w = (r_o / r_i).ln() / (2.0 * PI * req.pu_foam_k_w_mk);
    let heat_loss_w_m = (req.fluid_temp_c - req.ground_temp_c).abs() / r_ins_m_k_w;

    let thermal_axial_stress_mpa = STEEL_YOUNGS_MODULUS_MPA * STEEL_ALPHA_PER_K * (req.fluid_temp_c - 10.0).abs();
    let allowable_thermal_mpa = 0.85 * req.steel_smys_mpa;
    let thermal_stress_utilization = thermal_axial_stress_mpa / allowable_thermal_mpa;

    let en13941_compliant =
        velocity_m_s <= 3.0 && pressure_drop_pa_m <= 250.0 && heat_loss_w_m <= max_heat_loss_w_m && thermal_stress_utilization <= 1.0;

    Ok(DistrictPipingRunRecord {
        id: 0,
        name,
        insulation_series: req.insulation_series.clone(),
        mass_flow_kg_s: round2(req.mass_flow_kg_s),
        pipe_id_mm: round2(req.pipe_id_mm),
        pipe_length_m: round2(req.pipe_length_m),
        roughness_mm: round4(req.roughness_mm),
        fluid_temp_c: round2(req.fluid_temp_c),
        ground_temp_c: round2(req.ground_temp_c),
        insulation_thickness_mm: round2(req.insulation_thickness_mm),
        pu_foam_k_w_mk: round4(req.pu_foam_k_w_mk),
        steel_smys_mpa: round2(req.steel_smys_mpa),
        operating_pressure_bar: round2(req.operating_pressure_bar),
        velocity_m_s: round3(velocity_m_s),
        reynolds_number: round2(reynolds_number),
        friction_factor: round4(friction_factor),
        pressure_drop_pa_m: round2(pressure_drop_pa_m),
        total_pressure_drop_bar: round3(total_pressure_drop_bar),
        heat_loss_w_m: round2(heat_loss_w_m),
        thermal_axial_stress_mpa: round2(thermal_axial_stress_mpa),
        thermal_stress_utilization: round4(thermal_stress_utilization),
        en13941_compliant,
        locked: req.locked,
    })
}

pub(crate) fn list_district_piping_runs_inner(state: &StudioState) -> Result<Value, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    Ok(json!({ "piping_runs": cat.district_piping_runs }))
}

pub(crate) fn create_district_piping_run_inner(
    state: &StudioState,
    req: CreateDistrictPipingRunRequest,
) -> Result<DistrictPipingRunRecord, (StatusCode, String)> {
    let mut rec = compute_district_piping_run(&req)?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    if cat.district_piping_runs.len() >= MAX_RECORDS {
        return Err((StatusCode::BAD_REQUEST, format!("piping_runs cap of {MAX_RECORDS} reached")));
    }
    let id = next_id(&cat.district_piping_runs, |x| x.id)?;
    let before = cat.district_piping_runs.clone();
    rec.id = id;
    cat.district_piping_runs.push(rec.clone());
    let after = cat.district_piping_runs.clone();
    hist.push_undo(StudioCommand::DistrictPipingRunsMutated { before, after });
    Ok(rec)
}

pub(crate) fn delete_district_piping_run_inner(state: &StudioState, id: u32) -> Result<Value, (StatusCode, String)> {
    if id == 0 {
        return Err((StatusCode::BAD_REQUEST, "id must be >= 1".to_string()));
    }
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let pos = cat
        .district_piping_runs
        .iter()
        .position(|r| r.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("piping_run {id} not found")))?;
    if cat.district_piping_runs[pos].locked {
        return Err((StatusCode::CONFLICT, format!("piping_run {id} is locked")));
    }
    let before = cat.district_piping_runs.clone();
    let removed = cat.district_piping_runs.remove(pos);
    let after = cat.district_piping_runs.clone();
    hist.push_undo(StudioCommand::DistrictPipingRunsMutated { before, after });
    Ok(json!({ "deleted": removed }))
}

// ============================================================================
// REST Handlers
// ============================================================================

pub(crate) async fn api_list_district_plants(State(state): State<StudioState>, headers: HeaderMap) -> (StatusCode, Json<Value>) {
    if let Err((st, m)) = require_studio_role_with_member_role(&state, &headers, Role::Viewer) {
        return err_resp(st, m);
    }
    match list_district_plants_inner(&state) {
        Ok(v) => (StatusCode::OK, Json(v)),
        Err((st, m)) => err_resp(st, m),
    }
}

pub(crate) async fn api_create_district_plant(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateDistrictEnergyPlantRequest>,
) -> (StatusCode, Json<Value>) {
    if let Err((st, m)) = require_studio_role_with_member_role(&state, &headers, Role::Editor) {
        return err_resp(st, m);
    }
    match create_district_plant_inner(&state, req) {
        Ok(rec) => (StatusCode::CREATED, Json(json!(rec))),
        Err((st, m)) => err_resp(st, m),
    }
}

pub(crate) async fn api_delete_district_plant(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> (StatusCode, Json<Value>) {
    if let Err((st, m)) = require_studio_role_with_member_role(&state, &headers, Role::Editor) {
        return err_resp(st, m);
    }
    match delete_district_plant_inner(&state, id) {
        Ok(v) => (StatusCode::OK, Json(v)),
        Err((st, m)) => err_resp(st, m),
    }
}

pub(crate) async fn api_list_tes_tanks(State(state): State<StudioState>, headers: HeaderMap) -> (StatusCode, Json<Value>) {
    if let Err((st, m)) = require_studio_role_with_member_role(&state, &headers, Role::Viewer) {
        return err_resp(st, m);
    }
    match list_tes_tanks_inner(&state) {
        Ok(v) => (StatusCode::OK, Json(v)),
        Err((st, m)) => err_resp(st, m),
    }
}

pub(crate) async fn api_create_tes_tank(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateThermalEnergyStorageRequest>,
) -> (StatusCode, Json<Value>) {
    if let Err((st, m)) = require_studio_role_with_member_role(&state, &headers, Role::Editor) {
        return err_resp(st, m);
    }
    match create_tes_tank_inner(&state, req) {
        Ok(rec) => (StatusCode::CREATED, Json(json!(rec))),
        Err((st, m)) => err_resp(st, m),
    }
}

pub(crate) async fn api_delete_tes_tank(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> (StatusCode, Json<Value>) {
    if let Err((st, m)) = require_studio_role_with_member_role(&state, &headers, Role::Editor) {
        return err_resp(st, m);
    }
    match delete_tes_tank_inner(&state, id) {
        Ok(v) => (StatusCode::OK, Json(v)),
        Err((st, m)) => err_resp(st, m),
    }
}

pub(crate) async fn api_list_district_piping_runs(State(state): State<StudioState>, headers: HeaderMap) -> (StatusCode, Json<Value>) {
    if let Err((st, m)) = require_studio_role_with_member_role(&state, &headers, Role::Viewer) {
        return err_resp(st, m);
    }
    match list_district_piping_runs_inner(&state) {
        Ok(v) => (StatusCode::OK, Json(v)),
        Err((st, m)) => err_resp(st, m),
    }
}

pub(crate) async fn api_create_district_piping_run(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateDistrictPipingRunRequest>,
) -> (StatusCode, Json<Value>) {
    if let Err((st, m)) = require_studio_role_with_member_role(&state, &headers, Role::Editor) {
        return err_resp(st, m);
    }
    match create_district_piping_run_inner(&state, req) {
        Ok(rec) => (StatusCode::CREATED, Json(json!(rec))),
        Err((st, m)) => err_resp(st, m),
    }
}

pub(crate) async fn api_delete_district_piping_run(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> (StatusCode, Json<Value>) {
    if let Err((st, m)) = require_studio_role_with_member_role(&state, &headers, Role::Editor) {
        return err_resp(st, m);
    }
    match delete_district_piping_run_inner(&state, id) {
        Ok(v) => (StatusCode::OK, Json(v)),
        Err((st, m)) => err_resp(st, m),
    }
}

// ============================================================================
// MCP Dispatchers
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

pub(crate) fn mcp_manage_district_energy_plant(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let (action, rest) = split_mcp_action(args)?;
    match action.as_str() {
        "list" => {
            let _: EmptyListArgs = serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            list_district_plants_inner(state)
        }
        "create" => {
            require_editor(role)?;
            let req: CreateDistrictEnergyPlantRequest =
                serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            let rec = create_district_plant_inner(state, req)?;
            Ok(json!(rec))
        }
        "delete" => {
            require_editor(role)?;
            let del: DeleteByIdArgs = serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            delete_district_plant_inner(state, del.id)
        }
        _ => Err((StatusCode::BAD_REQUEST, "action must be list, create, or delete".to_string())),
    }
}

pub(crate) fn mcp_manage_thermal_energy_storage(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let (action, rest) = split_mcp_action(args)?;
    match action.as_str() {
        "list" => {
            let _: EmptyListArgs = serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            list_tes_tanks_inner(state)
        }
        "create" => {
            require_editor(role)?;
            let req: CreateThermalEnergyStorageRequest =
                serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            let rec = create_tes_tank_inner(state, req)?;
            Ok(json!(rec))
        }
        "delete" => {
            require_editor(role)?;
            let del: DeleteByIdArgs = serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            delete_tes_tank_inner(state, del.id)
        }
        _ => Err((StatusCode::BAD_REQUEST, "action must be list, create, or delete".to_string())),
    }
}

pub(crate) fn mcp_manage_district_piping_run(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let (action, rest) = split_mcp_action(args)?;
    match action.as_str() {
        "list" => {
            let _: EmptyListArgs = serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            list_district_piping_runs_inner(state)
        }
        "create" => {
            require_editor(role)?;
            let req: CreateDistrictPipingRunRequest = serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            let rec = create_district_piping_run_inner(state, req)?;
            Ok(json!(rec))
        }
        "delete" => {
            require_editor(role)?;
            let del: DeleteByIdArgs = serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            delete_district_piping_run_inner(state, del.id)
        }
        _ => Err((StatusCode::BAD_REQUEST, "action must be list, create, or delete".to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phase107_unit_physics_and_nan_inf_boundaries() {
        let base_de = CreateDistrictEnergyPlantRequest {
            name: "Plant-1".to_string(),
            plant_type: "chp_gas_turbine".to_string(),
            thermal_capacity_mw: 45.0,
            electrical_output_mw: 35.0,
            fuel_or_elec_input_mw: 96.0,
            supply_temp_c: 95.0,
            return_temp_c: 55.0,
            annual_load_factor_pct: 65.0,
            distribution_loss_pct: 7.5,
            locked: false,
        };
        assert!(compute_district_energy_plant(&base_de).expect("de").ashrae_idea_compliant);

        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            for idx in 0..7 {
                let mut r = base_de.clone();
                match idx {
                    0 => r.thermal_capacity_mw = bad,
                    1 => r.electrical_output_mw = bad,
                    2 => r.fuel_or_elec_input_mw = bad,
                    3 => r.supply_temp_c = bad,
                    4 => r.return_temp_c = bad,
                    5 => r.annual_load_factor_pct = bad,
                    _ => r.distribution_loss_pct = bad,
                }
                assert!(compute_district_energy_plant(&r).is_err());
            }
        }

        let base_ts = CreateThermalEnergyStorageRequest {
            name: "TES-1".to_string(),
            tes_mode: "chilled_water_stratified".to_string(),
            tank_diameter_m: 20.0,
            water_height_m: 16.0,
            hot_temp_c: 14.0,
            cold_temp_c: 5.0,
            figure_of_merit: 0.92,
            charge_discharge_hours: 6.0,
            diffuser_inlet_velocity_m_s: 0.06,
            diffuser_slot_height_m: 0.15,
            standby_loss_pct_day: 0.50,
            locked: false,
        };
        assert!(compute_thermal_energy_storage(&base_ts).expect("ts").ashrae150_compliant);

        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            for idx in 0..9 {
                let mut r = base_ts.clone();
                match idx {
                    0 => r.tank_diameter_m = bad,
                    1 => r.water_height_m = bad,
                    2 => r.hot_temp_c = bad,
                    3 => r.cold_temp_c = bad,
                    4 => r.figure_of_merit = bad,
                    5 => r.charge_discharge_hours = bad,
                    6 => r.diffuser_inlet_velocity_m_s = bad,
                    7 => r.diffuser_slot_height_m = bad,
                    _ => r.standby_loss_pct_day = bad,
                }
                assert!(compute_thermal_energy_storage(&r).is_err());
            }
        }

        let base_dp = CreateDistrictPipingRunRequest {
            name: "Pipe-1".to_string(),
            insulation_series: "series_2_reinforced".to_string(),
            mass_flow_kg_s: 120.0,
            pipe_id_mm: 300.0,
            pipe_length_m: 1500.0,
            roughness_mm: 0.05,
            fluid_temp_c: 90.0,
            ground_temp_c: 10.0,
            insulation_thickness_mm: 75.0,
            pu_foam_k_w_mk: 0.025,
            steel_smys_mpa: 265.0,
            operating_pressure_bar: 16.0,
            locked: false,
        };
        assert!(compute_district_piping_run(&base_dp).expect("dp").en13941_compliant);

        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            for idx in 0..10 {
                let mut r = base_dp.clone();
                match idx {
                    0 => r.mass_flow_kg_s = bad,
                    1 => r.pipe_id_mm = bad,
                    2 => r.pipe_length_m = bad,
                    3 => r.roughness_mm = bad,
                    4 => r.fluid_temp_c = bad,
                    5 => r.ground_temp_c = bad,
                    6 => r.insulation_thickness_mm = bad,
                    7 => r.pu_foam_k_w_mk = bad,
                    8 => r.steel_smys_mpa = bad,
                    _ => r.operating_pressure_bar = bad,
                }
                assert!(compute_district_piping_run(&r).is_err());
            }
        }

        // Verify 3-regime Darcy friction two-sided continuity at Re=2300 and Re=4000
        let f_lam_edge = darcy_friction_3_regime(2299.9, 1e-4);
        let f_tr_lo = darcy_friction_3_regime(2300.0, 1e-4);
        let f_tr_lo_hi = darcy_friction_3_regime(2300.1, 1e-4);
        assert!((f_lam_edge - f_tr_lo).abs() < 1e-4);
        assert!((f_tr_lo - f_tr_lo_hi).abs() < 1e-4);
        let f_tr_hi_lo = darcy_friction_3_regime(3999.9, 1e-4);
        let f_tr_hi = darcy_friction_3_regime(4000.0, 1e-4);
        let f_turb_edge = darcy_friction_3_regime(4000.1, 1e-4);
        assert!((f_tr_hi_lo - f_tr_hi).abs() < 1e-4);
        assert!((f_tr_hi - f_turb_edge).abs() < 1e-4);

        // Verify Tanaka water density maximum near 3.98 C and smooth transition across 40 C
        assert!(water_density_kg_m3(3.98) > water_density_kg_m3(0.0));
        assert!(water_density_kg_m3(3.98) > water_density_kg_m3(8.0));
        assert!((water_density_kg_m3(40.0) - water_density_kg_m3(40.1)).abs() < 0.05);
    }
}
