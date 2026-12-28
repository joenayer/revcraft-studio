//! Phase 88: Revit Industrial & Mission-Critical Data Center Systems Suite
//! (264 -> 267 MCP tools).
//!
//! - DC #265: Data Center Thermal / Hot-Cold Aisle Cooling & PUE Sizing
//!   (`revcraft_manage_data_center_cooling`,
//!   `GET/POST/DELETE /api/studio/mission-critical/data-center-cooling`) — ASHRAE TC 9.9
//!   (2021) thermal classes A1–A4, hot/cold aisle containment bypass factors, sensible
//!   cooling airflow sizing using $\rho c_p = 1200\text{ J/(m}^3\cdot\text{K)}$ from
//!   repo-local `bem-daylight-thermal` skill, N / N+1 / 2N firm cooling capacity, and
//!   ISO/IEC 30134-2 PUE / DCiE verification.
//! - CA #266: Industrial Compressed Air & Vacuum Plant Sizing
//!   (`revcraft_manage_compressed_air`,
//!   `GET/POST/DELETE /api/studio/mission-critical/compressed-air`) — CAGI / ISO 11011 /
//!   ASME B31.3 plant air, instrument air, oil-free process, and industrial vacuum sizing
//!   with 3-regime Darcy–Weisbach / Swamee–Jain header pressure drop from repo-local
//!   `mep-network-hardy-cross` skill, isothermal FAD-to-actual velocity conversion,
//!   receiver tank storage volume, N+1 firm compressor/pump capacity, and ISO 8573-1
//!   dew-point / oil-free air-quality compliance.
//! - UP #267: UPS, Standby Generator & N+1/2N Redundancy Power Distribution
//!   (`revcraft_manage_ups_generator`,
//!   `GET/POST/DELETE /api/studio/mission-critical/ups-generator`) — IEEE 446 (Orange Book),
//!   NFPA 110, and Uptime Institute Tier I–IV topology compliance (N, N+1, N+2, 2N, 2N+1),
//!   UPS firm kVA loading, IEEE 485 battery bank kWh sizing (80% usable DoD), standby
//!   generator step-load & UPS recharge demand ($\le 85\%$ firm load factor), on-site fuel
//!   autonomy (12h/24h/72h), and NFPA 110 Type 10 ATS transfer-time checks ($\le 10\text{ s}$).

use axum::{
    Json,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
};
use revcraft_cloud_workshare::Role;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{StudioCommand, StudioState, require_studio_role};

pub(crate) const MAX_DATA_CENTER_COOLING_SYSTEMS: usize = 512;
pub(crate) const MAX_COMPRESSED_AIR_SYSTEMS: usize = 512;
pub(crate) const MAX_UPS_GENERATOR_SYSTEMS: usize = 512;

/// Volumetric heat capacity of air $\rho c_p = 1200\text{ J/(m}^3\cdot\text{K)}$
/// per repo-local `bem-daylight-thermal` skill (ISO 13790).
const AIR_RHO_CP_J_M3_K: f64 = 1200.0;

/// Standard atmospheric pressure (kPa abs) and reference air density (kg/m^3 at 20 C).
const STD_ATM_KPA: f64 = 101.325;
const STD_AIR_DENSITY_KG_M3: f64 = 1.204;
const STD_AIR_VISCOSITY_PA_S: f64 = 1.81e-5;

fn validate_text(raw: &str, label: &str) -> Result<String, (StatusCode, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 128 {
        return Err((StatusCode::BAD_REQUEST, format!("{label} must be 1..=128 characters")));
    }
    if trimmed.bytes().any(|b| b < 0x20 || b == 0x7F) {
        return Err((StatusCode::BAD_REQUEST, format!("{label} contains invalid control characters")));
    }
    Ok(trimmed.to_string())
}

fn check_finite_range(val: f64, min: f64, max: f64, label: &str) -> Result<f64, (StatusCode, String)> {
    if !val.is_finite() || !(min..=max).contains(&val) {
        return Err((StatusCode::BAD_REQUEST, format!("{label} must be finite and within [{min}, {max}]")));
    }
    Ok(val)
}

fn ensure_editor(role: Role) -> Result<(), (StatusCode, String)> {
    if !role.can_edit() {
        return Err((StatusCode::FORBIDDEN, "Editor or Admin role required".into()));
    }
    Ok(())
}

/// 3-regime Darcy-Weisbach friction factor (laminar + cubic Hermite transition + Swamee-Jain)
/// per repo-local `mep-network-hardy-cross` skill.
fn darcy_friction_factor(re: f64, roughness_m: f64, diameter_m: f64) -> f64 {
    if re <= 1.0 {
        return 64.0;
    }
    let rel_rough = roughness_m / diameter_m;
    let swamee_jain = |r: f64| -> f64 {
        let denom = (rel_rough / 3.7 + 5.74 / r.powf(0.9)).log10();
        0.25 / (denom * denom)
    };
    if re < 2300.0 {
        64.0 / re
    } else if re > 4000.0 {
        swamee_jain(re)
    } else {
        let t = (re - 2300.0) / 1700.0;
        let f_lam = 64.0 / 2300.0;
        let f_turb = swamee_jain(4000.0);
        let h00 = 2.0 * t * t * t - 3.0 * t * t + 1.0;
        let h01 = -2.0 * t * t * t + 3.0 * t * t;
        (h00 * f_lam + h01 * f_turb).max(0.008)
    }
}

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

// ============================================================================
// 1. DC #265: Data Center Thermal / Hot-Cold Aisle Cooling & PUE Sizing
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DataCenterCoolingRecord {
    pub id: u32,
    pub name: String,
    pub ashrae_class: String,
    pub containment_type: String,
    pub redundancy_topology: String,
    pub rack_count: u32,
    pub kw_per_rack: f64,
    pub total_it_load_kw: f64,
    pub supply_air_temp_c: f64,
    pub delta_t_c: f64,
    pub return_air_temp_c: f64,
    pub airflow_bypass_factor: f64,
    pub design_airflow_m3_s: f64,
    pub cooling_unit_capacity_kw: f64,
    pub cooling_unit_count: u32,
    pub installed_cooling_kw: f64,
    pub firm_cooling_kw: f64,
    pub cooling_cop: f64,
    pub cooling_power_kw: f64,
    pub ups_and_pd_loss_pct: f64,
    pub electrical_loss_kw: f64,
    pub lighting_and_misc_kw: f64,
    pub total_facility_power_kw: f64,
    pub pue: f64,
    pub dcie_pct: f64,
    pub target_pue: f64,
    pub ashrae_recommended_ok: bool,
    pub ashrae_allowable_ok: bool,
    pub firm_cooling_ok: bool,
    pub delta_t_ok: bool,
    pub pue_ok: bool,
    pub code_compliant: bool,
    pub locked: bool,
    pub created_by: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateDataCenterCoolingRequest {
    pub name: String,
    pub ashrae_class: String,
    pub containment_type: String,
    pub redundancy_topology: String,
    pub rack_count: u32,
    pub kw_per_rack: f64,
    pub supply_air_temp_c: f64,
    pub delta_t_c: f64,
    pub cooling_unit_capacity_kw: f64,
    pub cooling_unit_count: u32,
    pub cooling_cop: f64,
    pub ups_and_pd_loss_pct: f64,
    pub lighting_and_misc_kw: f64,
    pub target_pue: f64,
    #[serde(default)]
    pub locked: bool,
}

fn ashrae_allowable_temp_bounds(class: &str) -> Result<(f64, f64), (StatusCode, String)> {
    match class {
        "a1" => Ok((15.0, 32.0)),
        "a2" => Ok((10.0, 35.0)),
        "a3" => Ok((5.0, 40.0)),
        "a4" => Ok((5.0, 45.0)),
        _ => Err((StatusCode::BAD_REQUEST, "ashrae_class must be one of: a1, a2, a3, a4".into())),
    }
}

fn containment_bypass_and_min_dt(containment: &str) -> Result<(f64, f64), (StatusCode, String)> {
    match containment {
        "hot_aisle_containment" => Ok((1.05, 8.0)),
        "cold_aisle_containment" => Ok((1.08, 8.0)),
        "open_aisle" => Ok((1.30, 8.0)),
        "liquid_direct_to_chip" => Ok((1.02, 4.0)),
        _ => Err((
            StatusCode::BAD_REQUEST,
            "containment_type must be one of: hot_aisle_containment, cold_aisle_containment, open_aisle, liquid_direct_to_chip".into(),
        )),
    }
}

fn compute_data_center_cooling(
    id: u32,
    req: &CreateDataCenterCoolingRequest,
    actor: &str,
) -> Result<DataCenterCoolingRecord, (StatusCode, String)> {
    let name = validate_text(&req.name, "name")?;
    let ashrae_class = req.ashrae_class.trim().to_ascii_lowercase();
    let (allow_min, allow_max) = ashrae_allowable_temp_bounds(&ashrae_class)?;
    let containment_type = req.containment_type.trim().to_ascii_lowercase();
    let (bypass_factor, min_dt_c) = containment_bypass_and_min_dt(&containment_type)?;
    let redundancy_topology = req.redundancy_topology.trim().to_ascii_lowercase();
    if !matches!(redundancy_topology.as_str(), "n" | "n_plus_1" | "2n") {
        return Err((StatusCode::BAD_REQUEST, "redundancy_topology must be one of: n, n_plus_1, 2n".into()));
    }
    if !(1..=5000).contains(&req.rack_count) {
        return Err((StatusCode::BAD_REQUEST, "rack_count must be within 1..=5000".into()));
    }
    if !(1..=128).contains(&req.cooling_unit_count) {
        return Err((StatusCode::BAD_REQUEST, "cooling_unit_count must be within 1..=128".into()));
    }
    if redundancy_topology == "2n" && (req.cooling_unit_count < 2 || !req.cooling_unit_count.is_multiple_of(2)) {
        return Err((StatusCode::BAD_REQUEST, "2n redundancy requires an even cooling_unit_count >= 2".into()));
    }

    let kw_per_rack = check_finite_range(req.kw_per_rack, 0.5, 150.0, "kw_per_rack")?;
    let supply_air_temp_c = check_finite_range(req.supply_air_temp_c, 5.0, 45.0, "supply_air_temp_c")?;
    let delta_t_c = check_finite_range(req.delta_t_c, 4.0, 30.0, "delta_t_c")?;
    let cooling_unit_capacity_kw = check_finite_range(req.cooling_unit_capacity_kw, 5.0, 5000.0, "cooling_unit_capacity_kw")?;
    let cooling_cop = check_finite_range(req.cooling_cop, 1.5, 12.0, "cooling_cop")?;
    let ups_and_pd_loss_pct = check_finite_range(req.ups_and_pd_loss_pct, 1.0, 25.0, "ups_and_pd_loss_pct")?;
    let lighting_and_misc_kw = check_finite_range(req.lighting_and_misc_kw, 0.0, 5000.0, "lighting_and_misc_kw")?;
    let target_pue = check_finite_range(req.target_pue, 1.05, 3.0, "target_pue")?;

    let total_it_load_kw = f64::from(req.rack_count) * kw_per_rack;
    let return_air_temp_c = supply_air_temp_c + delta_t_c;
    // Sensible air-side load: direct-to-chip liquid loops capture ~75% of IT heat on water/glycol,
    // leaving 25% rejected to room air; air-cooled containment rejects 100% to room air.
    // Air-side sensible airflow Q = P_air[W] / (rho*cp * deltaT) * bypass_factor (rho*cp = 1200 J/(m^3*K)).
    let air_sensible_load_kw = if containment_type == "liquid_direct_to_chip" { total_it_load_kw * 0.25 } else { total_it_load_kw };
    let design_airflow_m3_s = (air_sensible_load_kw * 1000.0) / (AIR_RHO_CP_J_M3_K * delta_t_c) * bypass_factor;

    let installed_cooling_kw = f64::from(req.cooling_unit_count) * cooling_unit_capacity_kw;
    let firm_units = match redundancy_topology.as_str() {
        "n" => req.cooling_unit_count,
        "n_plus_1" => req.cooling_unit_count.saturating_sub(1),
        _ => req.cooling_unit_count / 2,
    };
    let firm_cooling_kw = f64::from(firm_units) * cooling_unit_capacity_kw;

    let electrical_loss_kw = total_it_load_kw * (ups_and_pd_loss_pct / 100.0);
    // Total conditioned room heat load includes IT load + indoor electrical losses + lighting/misc gains
    let total_heat_rejection_kw = total_it_load_kw + electrical_loss_kw + lighting_and_misc_kw;
    let cooling_power_kw = total_heat_rejection_kw / cooling_cop;
    let total_facility_power_kw = total_it_load_kw + cooling_power_kw + electrical_loss_kw + lighting_and_misc_kw;
    let pue = total_facility_power_kw / total_it_load_kw;
    let dcie_pct = 100.0 / pue;

    let ashrae_recommended_ok = (18.0 - 1e-6..=27.0 + 1e-6).contains(&supply_air_temp_c);
    let ashrae_allowable_ok = (allow_min - 1e-6..=allow_max + 1e-6).contains(&supply_air_temp_c);
    // Firm cooling must cover total conditioned room heat rejection with 10% design/SHR safety margin
    let firm_cooling_ok = firm_cooling_kw >= total_heat_rejection_kw * 1.10 - 1e-6;
    let delta_t_ok = delta_t_c >= min_dt_c - 1e-6;
    let pue_ok = pue <= target_pue + 1e-6;
    let code_compliant = ashrae_allowable_ok && firm_cooling_ok && delta_t_ok && pue_ok;

    Ok(DataCenterCoolingRecord {
        id,
        name,
        ashrae_class,
        containment_type,
        redundancy_topology,
        rack_count: req.rack_count,
        kw_per_rack: round2(kw_per_rack),
        total_it_load_kw: round2(total_it_load_kw),
        supply_air_temp_c: round2(supply_air_temp_c),
        delta_t_c: round2(delta_t_c),
        return_air_temp_c: round2(return_air_temp_c),
        airflow_bypass_factor: round2(bypass_factor),
        design_airflow_m3_s: round3(design_airflow_m3_s),
        cooling_unit_capacity_kw: round2(cooling_unit_capacity_kw),
        cooling_unit_count: req.cooling_unit_count,
        installed_cooling_kw: round2(installed_cooling_kw),
        firm_cooling_kw: round2(firm_cooling_kw),
        cooling_cop: round2(cooling_cop),
        cooling_power_kw: round2(cooling_power_kw),
        ups_and_pd_loss_pct: round2(ups_and_pd_loss_pct),
        electrical_loss_kw: round2(electrical_loss_kw),
        lighting_and_misc_kw: round2(lighting_and_misc_kw),
        total_facility_power_kw: round2(total_facility_power_kw),
        pue: round3(pue),
        dcie_pct: round2(dcie_pct),
        target_pue: round3(target_pue),
        ashrae_recommended_ok,
        ashrae_allowable_ok,
        firm_cooling_ok,
        delta_t_ok,
        pue_ok,
        code_compliant,
        locked: req.locked,
        created_by: actor.to_string(),
    })
}

pub(crate) async fn api_list_data_center_cooling(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, String)> {
    let _principal = require_studio_role(&state, &headers, Role::Viewer)?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let items = cat.data_center_cooling_systems.clone();
    Ok(Json(json!({ "count": items.len(), "data_center_cooling_systems": items })))
}

pub(crate) async fn api_create_data_center_cooling(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateDataCenterCoolingRequest>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let principal = require_studio_role(&state, &headers, Role::Editor)?;
    let actor = principal.user;
    let rec = create_data_center_cooling_inner(&state, &actor, req)?;
    Ok((StatusCode::CREATED, Json(json!({ "data_center_cooling": rec }))))
}

fn create_data_center_cooling_inner(
    state: &StudioState,
    actor: &str,
    req: CreateDataCenterCoolingRequest,
) -> Result<DataCenterCoolingRecord, (StatusCode, String)> {
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    if cat.data_center_cooling_systems.len() >= MAX_DATA_CENTER_COOLING_SYSTEMS {
        return Err((StatusCode::BAD_REQUEST, format!("Maximum of {MAX_DATA_CENTER_COOLING_SYSTEMS} data center cooling systems reached")));
    }
    let next_id = cat
        .data_center_cooling_systems
        .iter()
        .map(|r| r.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "data center cooling ID overflow".to_string()))?;
    let rec = compute_data_center_cooling(next_id, &req, actor)?;
    let before = cat.data_center_cooling_systems.clone();
    cat.data_center_cooling_systems.push(rec.clone());
    let after = cat.data_center_cooling_systems.clone();
    hist.push_undo(StudioCommand::SetDataCenterCoolingSystems { before, after });
    Ok(rec)
}

pub(crate) async fn api_delete_data_center_cooling(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let _principal = require_studio_role(&state, &headers, Role::Editor)?;
    delete_data_center_cooling_inner(&state, id)?;
    Ok(Json(json!({ "deleted": id })))
}

fn delete_data_center_cooling_inner(state: &StudioState, id: u32) -> Result<(), (StatusCode, String)> {
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let pos = cat
        .data_center_cooling_systems
        .iter()
        .position(|r| r.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("Data center cooling system #{id} not found")))?;
    if cat.data_center_cooling_systems[pos].locked {
        return Err((StatusCode::CONFLICT, format!("Data center cooling system #{id} is locked")));
    }
    let before = cat.data_center_cooling_systems.clone();
    cat.data_center_cooling_systems.remove(pos);
    let after = cat.data_center_cooling_systems.clone();
    hist.push_undo(StudioCommand::SetDataCenterCoolingSystems { before, after });
    Ok(())
}

// ============================================================================
// 2. CA #266: Industrial Compressed Air & Vacuum Plant Sizing
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompressedAirRecord {
    pub id: u32,
    pub name: String,
    pub service_type: String,
    pub pipe_material: String,
    pub peak_demand_fad_m3_min: f64,
    pub diversity_factor: f64,
    pub design_fad_m3_min: f64,
    pub working_pressure_kpa_abs: f64,
    pub actual_flow_m3_min: f64,
    pub compressor_unit_capacity_m3_min: f64,
    pub compressor_unit_count: u32,
    pub firm_capacity_m3_min: f64,
    pub receiver_volume_m3: f64,
    pub required_receiver_m3: f64,
    pub header_diameter_mm: f64,
    pub equivalent_header_length_m: f64,
    pub header_velocity_m_s: f64,
    pub reynolds_number: f64,
    pub darcy_friction_factor: f64,
    pub pressure_drop_kpa: f64,
    pub max_allowable_dp_kpa: f64,
    pub pressure_dew_point_c: f64,
    pub oil_free_certified: bool,
    pub pressure_regime_ok: bool,
    pub velocity_ok: bool,
    pub pressure_drop_ok: bool,
    pub firm_capacity_ok: bool,
    pub receiver_ok: bool,
    pub air_quality_ok: bool,
    pub code_compliant: bool,
    pub locked: bool,
    pub created_by: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateCompressedAirRequest {
    pub name: String,
    pub service_type: String,
    pub pipe_material: String,
    pub peak_demand_fad_m3_min: f64,
    pub diversity_factor: f64,
    pub working_pressure_kpa_abs: f64,
    pub compressor_unit_capacity_m3_min: f64,
    pub compressor_unit_count: u32,
    pub receiver_volume_m3: f64,
    pub header_diameter_mm: f64,
    pub equivalent_header_length_m: f64,
    pub pressure_dew_point_c: f64,
    #[serde(default)]
    pub oil_free_certified: bool,
    #[serde(default)]
    pub locked: bool,
}

fn pipe_roughness_m(material: &str) -> Result<f64, (StatusCode, String)> {
    match material {
        "carbon_steel" => Ok(0.000_045),
        "stainless_steel" => Ok(0.000_015),
        "aluminum_extruded" => Ok(0.000_005),
        _ => Err((StatusCode::BAD_REQUEST, "pipe_material must be one of: carbon_steel, stainless_steel, aluminum_extruded".into())),
    }
}

fn compute_compressed_air(id: u32, req: &CreateCompressedAirRequest, actor: &str) -> Result<CompressedAirRecord, (StatusCode, String)> {
    let name = validate_text(&req.name, "name")?;
    let service_type = req.service_type.trim().to_ascii_lowercase();
    if !matches!(service_type.as_str(), "plant_air" | "instrument_air" | "oil_free_process" | "industrial_vacuum") {
        return Err((
            StatusCode::BAD_REQUEST,
            "service_type must be one of: plant_air, instrument_air, oil_free_process, industrial_vacuum".into(),
        ));
    }
    let pipe_material = req.pipe_material.trim().to_ascii_lowercase();
    let roughness_m = pipe_roughness_m(&pipe_material)?;
    if !(1..=32).contains(&req.compressor_unit_count) {
        return Err((StatusCode::BAD_REQUEST, "compressor_unit_count must be within 1..=32".into()));
    }

    let peak_demand_fad_m3_min = check_finite_range(req.peak_demand_fad_m3_min, 0.1, 500.0, "peak_demand_fad_m3_min")?;
    let diversity_factor = check_finite_range(req.diversity_factor, 0.2, 1.0, "diversity_factor")?;
    let working_pressure_kpa_abs = check_finite_range(req.working_pressure_kpa_abs, 15.0, 4000.0, "working_pressure_kpa_abs")?;
    let compressor_unit_capacity_m3_min =
        check_finite_range(req.compressor_unit_capacity_m3_min, 0.1, 500.0, "compressor_unit_capacity_m3_min")?;
    let receiver_volume_m3 = check_finite_range(req.receiver_volume_m3, 0.05, 200.0, "receiver_volume_m3")?;
    let header_diameter_mm = check_finite_range(req.header_diameter_mm, 15.0, 500.0, "header_diameter_mm")?;
    let equivalent_header_length_m = check_finite_range(req.equivalent_header_length_m, 1.0, 2000.0, "equivalent_header_length_m")?;
    let pressure_dew_point_c = check_finite_range(req.pressure_dew_point_c, -70.0, 20.0, "pressure_dew_point_c")?;

    let is_vacuum = service_type == "industrial_vacuum";
    let design_fad_m3_min = peak_demand_fad_m3_min * diversity_factor;
    let actual_flow_m3_min = design_fad_m3_min * (STD_ATM_KPA / working_pressure_kpa_abs);
    let actual_flow_m3_s = actual_flow_m3_min / 60.0;

    let d_m = header_diameter_mm / 1000.0;
    let area_m2 = std::f64::consts::FRAC_PI_4 * d_m * d_m;
    let velocity_m_s = actual_flow_m3_s / area_m2;
    let density = STD_AIR_DENSITY_KG_M3 * (working_pressure_kpa_abs / STD_ATM_KPA);
    let reynolds = (density * velocity_m_s * d_m) / STD_AIR_VISCOSITY_PA_S;
    let f = darcy_friction_factor(reynolds, roughness_m, d_m);
    let dp_incomp_pa = f * (equivalent_header_length_m / d_m) * 0.5 * density * velocity_m_s * velocity_m_s;
    let p1_pa = working_pressure_kpa_abs * 1000.0;
    // Compressible isothermal pipe flow: P1^2 - P2^2 = 2 * P1 * dP_incomp (smoothly reduces to
    // incompressible Darcy-Weisbach when dP << P1, and remains physically valid in deep vacuum).
    let dp_pa = if is_vacuum || dp_incomp_pa > 0.10 * p1_pa {
        let p2_sq = (p1_pa * p1_pa - 2.0 * p1_pa * dp_incomp_pa).max(0.0);
        p1_pa - p2_sq.sqrt()
    } else {
        dp_incomp_pa
    };
    let dp_kpa = dp_pa / 1000.0;

    let firm_capacity_m3_min = f64::from(req.compressor_unit_count.saturating_sub(1)) * compressor_unit_capacity_m3_min;
    // Vacuum pumps & receivers are sized in actual displaced inlet volumetric flow (m^3/min at working vacuum);
    // positive-pressure compressed air uses FAD (30s storage across 70 kPa band per CAGI).
    let required_receiver_m3 = if is_vacuum { 0.25 * actual_flow_m3_min } else { (design_fad_m3_min * STD_ATM_KPA * 30.0) / (60.0 * 70.0) };

    // ASME B31.3 material MAWP limit (kPa abs) aligned with pipe_roughness_m() enum
    let max_mawp_kpa_abs = match pipe_material.as_str() {
        "aluminum_extruded" => 1600.0,
        "carbon_steel" => 3500.0,
        "stainless_steel" => 4000.0,
        _ => 0.0,
    };
    let pressure_regime_ok = if is_vacuum {
        working_pressure_kpa_abs <= 85.0 + 1e-6
    } else {
        working_pressure_kpa_abs >= 500.0 - 1e-6 && working_pressure_kpa_abs <= max_mawp_kpa_abs + 1e-6
    };
    let max_vel = if is_vacuum { 25.0 } else { 15.0 };
    let velocity_ok = velocity_m_s <= max_vel + 1e-6;
    let max_allowable_dp_kpa = if is_vacuum {
        (0.10 * working_pressure_kpa_abs).min(3.5)
    } else {
        let gauge_kpa = (working_pressure_kpa_abs - STD_ATM_KPA).max(0.0);
        (0.03 * gauge_kpa).clamp(10.0, 25.0)
    };
    let pressure_drop_ok = dp_kpa <= max_allowable_dp_kpa + 1e-6;
    let required_firm_flow = if is_vacuum { actual_flow_m3_min } else { design_fad_m3_min };
    let firm_capacity_ok = req.compressor_unit_count >= 2 && firm_capacity_m3_min >= required_firm_flow - 1e-6;
    let receiver_ok = receiver_volume_m3 >= required_receiver_m3 - 1e-6;
    let air_quality_ok = match service_type.as_str() {
        "plant_air" => pressure_dew_point_c <= 3.0 + 1e-6,
        "instrument_air" => pressure_dew_point_c <= -40.0 + 1e-6 && req.oil_free_certified,
        "oil_free_process" => pressure_dew_point_c <= -20.0 + 1e-6 && req.oil_free_certified,
        _ => true,
    };
    let code_compliant = pressure_regime_ok && velocity_ok && pressure_drop_ok && firm_capacity_ok && receiver_ok && air_quality_ok;

    Ok(CompressedAirRecord {
        id,
        name,
        service_type,
        pipe_material,
        peak_demand_fad_m3_min: round3(peak_demand_fad_m3_min),
        diversity_factor: round3(diversity_factor),
        design_fad_m3_min: round3(design_fad_m3_min),
        working_pressure_kpa_abs: round2(working_pressure_kpa_abs),
        actual_flow_m3_min: round3(actual_flow_m3_min),
        compressor_unit_capacity_m3_min: round3(compressor_unit_capacity_m3_min),
        compressor_unit_count: req.compressor_unit_count,
        firm_capacity_m3_min: round3(firm_capacity_m3_min),
        receiver_volume_m3: round3(receiver_volume_m3),
        required_receiver_m3: round3(required_receiver_m3),
        header_diameter_mm: round2(header_diameter_mm),
        equivalent_header_length_m: round2(equivalent_header_length_m),
        header_velocity_m_s: round3(velocity_m_s),
        reynolds_number: round2(reynolds),
        darcy_friction_factor: round3(f),
        pressure_drop_kpa: round3(dp_kpa),
        max_allowable_dp_kpa: round3(max_allowable_dp_kpa),
        pressure_dew_point_c: round2(pressure_dew_point_c),
        oil_free_certified: req.oil_free_certified,
        pressure_regime_ok,
        velocity_ok,
        pressure_drop_ok,
        firm_capacity_ok,
        receiver_ok,
        air_quality_ok,
        code_compliant,
        locked: req.locked,
        created_by: actor.to_string(),
    })
}

pub(crate) async fn api_list_compressed_air(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, String)> {
    let _principal = require_studio_role(&state, &headers, Role::Viewer)?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let items = cat.compressed_air_systems.clone();
    Ok(Json(json!({ "count": items.len(), "compressed_air_systems": items })))
}

pub(crate) async fn api_create_compressed_air(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateCompressedAirRequest>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let principal = require_studio_role(&state, &headers, Role::Editor)?;
    let actor = principal.user;
    let rec = create_compressed_air_inner(&state, &actor, req)?;
    Ok((StatusCode::CREATED, Json(json!({ "compressed_air": rec }))))
}

fn create_compressed_air_inner(
    state: &StudioState,
    actor: &str,
    req: CreateCompressedAirRequest,
) -> Result<CompressedAirRecord, (StatusCode, String)> {
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    if cat.compressed_air_systems.len() >= MAX_COMPRESSED_AIR_SYSTEMS {
        return Err((StatusCode::BAD_REQUEST, format!("Maximum of {MAX_COMPRESSED_AIR_SYSTEMS} compressed air systems reached")));
    }
    let next_id = cat
        .compressed_air_systems
        .iter()
        .map(|r| r.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "compressed air ID overflow".to_string()))?;
    let rec = compute_compressed_air(next_id, &req, actor)?;
    let before = cat.compressed_air_systems.clone();
    cat.compressed_air_systems.push(rec.clone());
    let after = cat.compressed_air_systems.clone();
    hist.push_undo(StudioCommand::SetCompressedAirSystems { before, after });
    Ok(rec)
}

pub(crate) async fn api_delete_compressed_air(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let _principal = require_studio_role(&state, &headers, Role::Editor)?;
    delete_compressed_air_inner(&state, id)?;
    Ok(Json(json!({ "deleted": id })))
}

fn delete_compressed_air_inner(state: &StudioState, id: u32) -> Result<(), (StatusCode, String)> {
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let pos = cat
        .compressed_air_systems
        .iter()
        .position(|r| r.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("Compressed air system #{id} not found")))?;
    if cat.compressed_air_systems[pos].locked {
        return Err((StatusCode::CONFLICT, format!("Compressed air system #{id} is locked")));
    }
    let before = cat.compressed_air_systems.clone();
    cat.compressed_air_systems.remove(pos);
    let after = cat.compressed_air_systems.clone();
    hist.push_undo(StudioCommand::SetCompressedAirSystems { before, after });
    Ok(())
}

// ============================================================================
// 3. UP #267: UPS, Standby Generator & N+1/2N Redundancy Power Distribution
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpsGeneratorRecord {
    pub id: u32,
    pub name: String,
    pub tier_level: String,
    pub redundancy_topology: String,
    pub critical_it_load_kw: f64,
    pub mechanical_aux_load_kw: f64,
    pub power_factor: f64,
    pub critical_it_load_kva: f64,
    pub ups_module_kva: f64,
    pub ups_module_count: u32,
    pub ups_efficiency: f64,
    pub ups_firm_kva: f64,
    pub ups_firm_utilization_pct: f64,
    pub battery_runtime_min: f64,
    pub battery_bank_kwh: f64,
    pub required_battery_kwh: f64,
    pub generator_unit_kw: f64,
    pub generator_unit_count: u32,
    pub ups_recharge_kw: f64,
    pub total_generator_demand_kw: f64,
    pub generator_firm_kw: f64,
    pub generator_firm_load_pct: f64,
    pub fuel_storage_hours: f64,
    pub required_fuel_hours: f64,
    pub ats_transfer_time_s: f64,
    pub dual_bus_sts_installed: bool,
    pub tier_topology_ok: bool,
    pub ups_capacity_ok: bool,
    pub battery_ok: bool,
    pub generator_capacity_ok: bool,
    pub fuel_autonomy_ok: bool,
    pub ats_transfer_ok: bool,
    pub code_compliant: bool,
    pub locked: bool,
    pub created_by: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateUpsGeneratorRequest {
    pub name: String,
    pub tier_level: String,
    pub redundancy_topology: String,
    pub critical_it_load_kw: f64,
    pub mechanical_aux_load_kw: f64,
    pub power_factor: f64,
    pub ups_module_kva: f64,
    pub ups_module_count: u32,
    pub ups_efficiency: f64,
    pub battery_runtime_min: f64,
    pub battery_bank_kwh: f64,
    pub generator_unit_kw: f64,
    pub generator_unit_count: u32,
    pub fuel_storage_hours: f64,
    pub ats_transfer_time_s: f64,
    #[serde(default)]
    pub dual_bus_sts_installed: bool,
    #[serde(default)]
    pub locked: bool,
}

fn firm_unit_count(total_units: u32, topology: &str) -> u32 {
    match topology {
        "n" => total_units,
        "n_plus_1" => total_units.saturating_sub(1),
        "n_plus_2" => total_units.saturating_sub(2),
        "2n" => total_units / 2,
        "2n_plus_1" => total_units.saturating_sub(1) / 2,
        _ => 0,
    }
}

fn compute_ups_generator(id: u32, req: &CreateUpsGeneratorRequest, actor: &str) -> Result<UpsGeneratorRecord, (StatusCode, String)> {
    let name = validate_text(&req.name, "name")?;
    let tier_level = req.tier_level.trim().to_ascii_lowercase();
    if !matches!(tier_level.as_str(), "tier_1" | "tier_2" | "tier_3" | "tier_4") {
        return Err((StatusCode::BAD_REQUEST, "tier_level must be one of: tier_1, tier_2, tier_3, tier_4".into()));
    }
    let redundancy_topology = req.redundancy_topology.trim().to_ascii_lowercase();
    if !matches!(redundancy_topology.as_str(), "n" | "n_plus_1" | "n_plus_2" | "2n" | "2n_plus_1") {
        return Err((StatusCode::BAD_REQUEST, "redundancy_topology must be one of: n, n_plus_1, n_plus_2, 2n, 2n_plus_1".into()));
    }
    if !(1..=64).contains(&req.ups_module_count) {
        return Err((StatusCode::BAD_REQUEST, "ups_module_count must be within 1..=64".into()));
    }
    if !(1..=32).contains(&req.generator_unit_count) {
        return Err((StatusCode::BAD_REQUEST, "generator_unit_count must be within 1..=32".into()));
    }
    if redundancy_topology == "2n" && (req.ups_module_count < 2 || !req.ups_module_count.is_multiple_of(2)) {
        return Err((StatusCode::BAD_REQUEST, "2n redundancy requires an even ups_module_count >= 2".into()));
    }
    if redundancy_topology == "2n" && (req.generator_unit_count < 2 || !req.generator_unit_count.is_multiple_of(2)) {
        return Err((StatusCode::BAD_REQUEST, "2n redundancy requires an even generator_unit_count >= 2".into()));
    }
    if redundancy_topology == "2n_plus_1" && (req.ups_module_count < 3 || req.ups_module_count.is_multiple_of(2)) {
        return Err((StatusCode::BAD_REQUEST, "2n_plus_1 redundancy requires an odd ups_module_count >= 3".into()));
    }
    if redundancy_topology == "2n_plus_1" && (req.generator_unit_count < 3 || req.generator_unit_count.is_multiple_of(2)) {
        return Err((StatusCode::BAD_REQUEST, "2n_plus_1 redundancy requires an odd generator_unit_count >= 3".into()));
    }

    let critical_it_load_kw = check_finite_range(req.critical_it_load_kw, 5.0, 50_000.0, "critical_it_load_kw")?;
    let mechanical_aux_load_kw = check_finite_range(req.mechanical_aux_load_kw, 0.0, 50_000.0, "mechanical_aux_load_kw")?;
    let power_factor = check_finite_range(req.power_factor, 0.70, 1.0, "power_factor")?;
    let ups_module_kva = check_finite_range(req.ups_module_kva, 10.0, 5_000.0, "ups_module_kva")?;
    let ups_efficiency = check_finite_range(req.ups_efficiency, 0.80, 0.99, "ups_efficiency")?;
    let battery_runtime_min = check_finite_range(req.battery_runtime_min, 5.0, 240.0, "battery_runtime_min")?;
    let battery_bank_kwh = check_finite_range(req.battery_bank_kwh, 1.0, 500_000.0, "battery_bank_kwh")?;
    let generator_unit_kw = check_finite_range(req.generator_unit_kw, 25.0, 10_000.0, "generator_unit_kw")?;
    let fuel_storage_hours = check_finite_range(req.fuel_storage_hours, 0.0, 336.0, "fuel_storage_hours")?;
    let ats_transfer_time_s = check_finite_range(req.ats_transfer_time_s, 0.0, 60.0, "ats_transfer_time_s")?;

    let critical_it_load_kva = critical_it_load_kw / power_factor;
    let ups_firm_kva = f64::from(firm_unit_count(req.ups_module_count, &redundancy_topology)) * ups_module_kva;
    let ups_firm_utilization_pct = if ups_firm_kva > 1e-6 { (critical_it_load_kva / ups_firm_kva) * 100.0 } else { 999.9 };

    // IEEE 485 battery sizing: aging factor (1.25) * design margin (1.10) * high-rate discharge factor
    // (1.15 for <=15 min short autonomy, 1.05 otherwise) / usable DoD (0.80).
    let high_rate_factor = if battery_runtime_min <= 15.0 { 1.15 } else { 1.05 };
    let required_battery_kwh =
        (critical_it_load_kw / ups_efficiency) * (battery_runtime_min / 60.0) * 1.25 * 1.10 * high_rate_factor / 0.80;
    let ups_recharge_kw = critical_it_load_kw * 0.15;
    let total_generator_demand_kw = (critical_it_load_kw / ups_efficiency) + ups_recharge_kw + mechanical_aux_load_kw;
    let generator_firm_kw = f64::from(firm_unit_count(req.generator_unit_count, &redundancy_topology)) * generator_unit_kw;
    let generator_firm_load_pct = if generator_firm_kw > 1e-6 { (total_generator_demand_kw / generator_firm_kw) * 100.0 } else { 999.9 };

    let required_fuel_hours = match tier_level.as_str() {
        "tier_1" | "tier_2" => 12.0,
        "tier_3" => 24.0,
        _ => 72.0,
    };

    let tier_topology_ok = match tier_level.as_str() {
        "tier_1" => true,
        "tier_2" => matches!(redundancy_topology.as_str(), "n_plus_1" | "n_plus_2" | "2n" | "2n_plus_1"),
        "tier_3" => matches!(redundancy_topology.as_str(), "n_plus_1" | "n_plus_2" | "2n" | "2n_plus_1") && req.dual_bus_sts_installed,
        _ => matches!(redundancy_topology.as_str(), "2n" | "2n_plus_1") && req.dual_bus_sts_installed,
    };
    // Enforce <= 90% continuous firm kVA design loading margin AND 0.90 UPS output PF real-power derating
    let ups_capacity_ok = ups_firm_utilization_pct <= 90.0 + 1e-6 && critical_it_load_kw <= ups_firm_kva * 0.90 + 1e-6;
    let battery_ok = battery_bank_kwh >= required_battery_kwh - 1e-6;
    let generator_capacity_ok = generator_firm_load_pct <= 85.0 + 1e-6;
    let fuel_autonomy_ok = fuel_storage_hours >= required_fuel_hours - 1e-6;
    let ats_transfer_ok = ats_transfer_time_s <= 10.0 + 1e-6;
    let code_compliant = tier_topology_ok && ups_capacity_ok && battery_ok && generator_capacity_ok && fuel_autonomy_ok && ats_transfer_ok;

    Ok(UpsGeneratorRecord {
        id,
        name,
        tier_level,
        redundancy_topology,
        critical_it_load_kw: round2(critical_it_load_kw),
        mechanical_aux_load_kw: round2(mechanical_aux_load_kw),
        power_factor: round3(power_factor),
        critical_it_load_kva: round2(critical_it_load_kva),
        ups_module_kva: round2(ups_module_kva),
        ups_module_count: req.ups_module_count,
        ups_efficiency: round3(ups_efficiency),
        ups_firm_kva: round2(ups_firm_kva),
        ups_firm_utilization_pct: round2(ups_firm_utilization_pct),
        battery_runtime_min: round2(battery_runtime_min),
        battery_bank_kwh: round2(battery_bank_kwh),
        required_battery_kwh: round2(required_battery_kwh),
        generator_unit_kw: round2(generator_unit_kw),
        generator_unit_count: req.generator_unit_count,
        ups_recharge_kw: round2(ups_recharge_kw),
        total_generator_demand_kw: round2(total_generator_demand_kw),
        generator_firm_kw: round2(generator_firm_kw),
        generator_firm_load_pct: round2(generator_firm_load_pct),
        fuel_storage_hours: round2(fuel_storage_hours),
        required_fuel_hours,
        ats_transfer_time_s: round2(ats_transfer_time_s),
        dual_bus_sts_installed: req.dual_bus_sts_installed,
        tier_topology_ok,
        ups_capacity_ok,
        battery_ok,
        generator_capacity_ok,
        fuel_autonomy_ok,
        ats_transfer_ok,
        code_compliant,
        locked: req.locked,
        created_by: actor.to_string(),
    })
}

pub(crate) async fn api_list_ups_generator(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, String)> {
    let _principal = require_studio_role(&state, &headers, Role::Viewer)?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let items = cat.ups_generator_systems.clone();
    Ok(Json(json!({ "count": items.len(), "ups_generator_systems": items })))
}

pub(crate) async fn api_create_ups_generator(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateUpsGeneratorRequest>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let principal = require_studio_role(&state, &headers, Role::Editor)?;
    let actor = principal.user;
    let rec = create_ups_generator_inner(&state, &actor, req)?;
    Ok((StatusCode::CREATED, Json(json!({ "ups_generator": rec }))))
}

fn create_ups_generator_inner(
    state: &StudioState,
    actor: &str,
    req: CreateUpsGeneratorRequest,
) -> Result<UpsGeneratorRecord, (StatusCode, String)> {
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    if cat.ups_generator_systems.len() >= MAX_UPS_GENERATOR_SYSTEMS {
        return Err((StatusCode::BAD_REQUEST, format!("Maximum of {MAX_UPS_GENERATOR_SYSTEMS} UPS/generator systems reached")));
    }
    let next_id = cat
        .ups_generator_systems
        .iter()
        .map(|r| r.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "UPS/generator ID overflow".to_string()))?;
    let rec = compute_ups_generator(next_id, &req, actor)?;
    let before = cat.ups_generator_systems.clone();
    cat.ups_generator_systems.push(rec.clone());
    let after = cat.ups_generator_systems.clone();
    hist.push_undo(StudioCommand::SetUpsGeneratorSystems { before, after });
    Ok(rec)
}

pub(crate) async fn api_delete_ups_generator(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let _principal = require_studio_role(&state, &headers, Role::Editor)?;
    delete_ups_generator_inner(&state, id)?;
    Ok(Json(json!({ "deleted": id })))
}

fn delete_ups_generator_inner(state: &StudioState, id: u32) -> Result<(), (StatusCode, String)> {
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let pos = cat
        .ups_generator_systems
        .iter()
        .position(|r| r.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("UPS/generator system #{id} not found")))?;
    if cat.ups_generator_systems[pos].locked {
        return Err((StatusCode::CONFLICT, format!("UPS/generator system #{id} is locked")));
    }
    let before = cat.ups_generator_systems.clone();
    cat.ups_generator_systems.remove(pos);
    let after = cat.ups_generator_systems.clone();
    hist.push_undo(StudioCommand::SetUpsGeneratorSystems { before, after });
    Ok(())
}

// ============================================================================
// 4. MCP Tool Request Structs & Dispatch Handlers (#265 - #267)
// ============================================================================

fn default_ashrae_class() -> String {
    "a1".to_string()
}
fn default_containment_type() -> String {
    "hot_aisle_containment".to_string()
}
fn default_dc_redundancy() -> String {
    "n_plus_1".to_string()
}
fn default_supply_temp_c() -> f64 {
    22.0
}
fn default_delta_t_c() -> f64 {
    12.0
}
fn default_cooling_cop() -> f64 {
    4.5
}
fn default_ups_pd_loss_pct() -> f64 {
    6.0
}
fn default_target_pue() -> f64 {
    1.35
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DataCenterCoolingMcpRequest {
    pub(crate) action: String,
    #[serde(default)]
    pub(crate) id: Option<u32>,
    #[serde(default)]
    pub(crate) name: Option<String>,
    #[serde(default = "default_ashrae_class")]
    pub(crate) ashrae_class: String,
    #[serde(default = "default_containment_type")]
    pub(crate) containment_type: String,
    #[serde(default = "default_dc_redundancy")]
    pub(crate) redundancy_topology: String,
    #[serde(default)]
    pub(crate) rack_count: Option<u32>,
    #[serde(default)]
    pub(crate) kw_per_rack: Option<f64>,
    #[serde(default = "default_supply_temp_c")]
    pub(crate) supply_air_temp_c: f64,
    #[serde(default = "default_delta_t_c")]
    pub(crate) delta_t_c: f64,
    #[serde(default)]
    pub(crate) cooling_unit_capacity_kw: Option<f64>,
    #[serde(default)]
    pub(crate) cooling_unit_count: Option<u32>,
    #[serde(default = "default_cooling_cop")]
    pub(crate) cooling_cop: f64,
    #[serde(default = "default_ups_pd_loss_pct")]
    pub(crate) ups_and_pd_loss_pct: f64,
    #[serde(default)]
    pub(crate) lighting_and_misc_kw: f64,
    #[serde(default = "default_target_pue")]
    pub(crate) target_pue: f64,
    #[serde(default)]
    pub(crate) locked: bool,
}

pub(crate) fn mcp_manage_data_center_cooling(
    state: &StudioState,
    actor: &str,
    role: Role,
    req: DataCenterCoolingMcpRequest,
) -> Result<(Value, String), (StatusCode, String)> {
    match req.action.trim().to_ascii_lowercase().as_str() {
        "list" => {
            let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
            let items = cat.data_center_cooling_systems.clone();
            let count = items.len();
            Ok((json!({ "count": count, "data_center_cooling_systems": items }), format!("Listed {count} data center cooling system(s)")))
        }
        "create" => {
            ensure_editor(role)?;
            let create_req = CreateDataCenterCoolingRequest {
                name: req.name.ok_or_else(|| (StatusCode::BAD_REQUEST, "name is required".into()))?,
                ashrae_class: req.ashrae_class,
                containment_type: req.containment_type,
                redundancy_topology: req.redundancy_topology,
                rack_count: req.rack_count.ok_or_else(|| (StatusCode::BAD_REQUEST, "rack_count is required".into()))?,
                kw_per_rack: req.kw_per_rack.ok_or_else(|| (StatusCode::BAD_REQUEST, "kw_per_rack is required".into()))?,
                supply_air_temp_c: req.supply_air_temp_c,
                delta_t_c: req.delta_t_c,
                cooling_unit_capacity_kw: req
                    .cooling_unit_capacity_kw
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "cooling_unit_capacity_kw is required".into()))?,
                cooling_unit_count: req
                    .cooling_unit_count
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "cooling_unit_count is required".into()))?,
                cooling_cop: req.cooling_cop,
                ups_and_pd_loss_pct: req.ups_and_pd_loss_pct,
                lighting_and_misc_kw: req.lighting_and_misc_kw,
                target_pue: req.target_pue,
                locked: req.locked,
            };
            let rec = create_data_center_cooling_inner(state, actor, create_req)?;
            let summary = format!(
                "Created data center cooling #{} '{}' (IT={} kW, PUE={}, compliant={})",
                rec.id, rec.name, rec.total_it_load_kw, rec.pue, rec.code_compliant
            );
            Ok((json!({ "data_center_cooling": rec }), summary))
        }
        "delete" => {
            ensure_editor(role)?;
            let id = req.id.ok_or_else(|| (StatusCode::BAD_REQUEST, "id is required for delete".into()))?;
            delete_data_center_cooling_inner(state, id)?;
            Ok((json!({ "deleted": id }), format!("Deleted data center cooling #{id}")))
        }
        _ => Err((StatusCode::BAD_REQUEST, "action must be one of: list, create, delete".into())),
    }
}

fn default_ca_service_type() -> String {
    "plant_air".to_string()
}
fn default_pipe_material() -> String {
    "carbon_steel".to_string()
}
fn default_diversity() -> f64 {
    0.8
}
fn default_working_pressure_kpa() -> f64 {
    800.0
}
fn default_header_len_m() -> f64 {
    100.0
}
fn default_dew_point_c() -> f64 {
    2.0
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CompressedAirMcpRequest {
    pub(crate) action: String,
    #[serde(default)]
    pub(crate) id: Option<u32>,
    #[serde(default)]
    pub(crate) name: Option<String>,
    #[serde(default = "default_ca_service_type")]
    pub(crate) service_type: String,
    #[serde(default = "default_pipe_material")]
    pub(crate) pipe_material: String,
    #[serde(default)]
    pub(crate) peak_demand_fad_m3_min: Option<f64>,
    #[serde(default = "default_diversity")]
    pub(crate) diversity_factor: f64,
    #[serde(default = "default_working_pressure_kpa")]
    pub(crate) working_pressure_kpa_abs: f64,
    #[serde(default)]
    pub(crate) compressor_unit_capacity_m3_min: Option<f64>,
    #[serde(default)]
    pub(crate) compressor_unit_count: Option<u32>,
    #[serde(default)]
    pub(crate) receiver_volume_m3: Option<f64>,
    #[serde(default)]
    pub(crate) header_diameter_mm: Option<f64>,
    #[serde(default = "default_header_len_m")]
    pub(crate) equivalent_header_length_m: f64,
    #[serde(default = "default_dew_point_c")]
    pub(crate) pressure_dew_point_c: f64,
    #[serde(default)]
    pub(crate) oil_free_certified: bool,
    #[serde(default)]
    pub(crate) locked: bool,
}

pub(crate) fn mcp_manage_compressed_air(
    state: &StudioState,
    actor: &str,
    role: Role,
    req: CompressedAirMcpRequest,
) -> Result<(Value, String), (StatusCode, String)> {
    match req.action.trim().to_ascii_lowercase().as_str() {
        "list" => {
            let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
            let items = cat.compressed_air_systems.clone();
            let count = items.len();
            Ok((json!({ "count": count, "compressed_air_systems": items }), format!("Listed {count} compressed air/vacuum system(s)")))
        }
        "create" => {
            ensure_editor(role)?;
            let create_req = CreateCompressedAirRequest {
                name: req.name.ok_or_else(|| (StatusCode::BAD_REQUEST, "name is required".into()))?,
                service_type: req.service_type,
                pipe_material: req.pipe_material,
                peak_demand_fad_m3_min: req
                    .peak_demand_fad_m3_min
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "peak_demand_fad_m3_min is required".into()))?,
                diversity_factor: req.diversity_factor,
                working_pressure_kpa_abs: req.working_pressure_kpa_abs,
                compressor_unit_capacity_m3_min: req
                    .compressor_unit_capacity_m3_min
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "compressor_unit_capacity_m3_min is required".into()))?,
                compressor_unit_count: req
                    .compressor_unit_count
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "compressor_unit_count is required".into()))?,
                receiver_volume_m3: req
                    .receiver_volume_m3
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "receiver_volume_m3 is required".into()))?,
                header_diameter_mm: req
                    .header_diameter_mm
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "header_diameter_mm is required".into()))?,
                equivalent_header_length_m: req.equivalent_header_length_m,
                pressure_dew_point_c: req.pressure_dew_point_c,
                oil_free_certified: req.oil_free_certified,
                locked: req.locked,
            };
            let rec = create_compressed_air_inner(state, actor, create_req)?;
            let summary = format!(
                "Created compressed air system #{} '{}' ({}, FAD={} m3/min, dP={} kPa, compliant={})",
                rec.id, rec.name, rec.service_type, rec.design_fad_m3_min, rec.pressure_drop_kpa, rec.code_compliant
            );
            Ok((json!({ "compressed_air": rec }), summary))
        }
        "delete" => {
            ensure_editor(role)?;
            let id = req.id.ok_or_else(|| (StatusCode::BAD_REQUEST, "id is required for delete".into()))?;
            delete_compressed_air_inner(state, id)?;
            Ok((json!({ "deleted": id }), format!("Deleted compressed air system #{id}")))
        }
        _ => Err((StatusCode::BAD_REQUEST, "action must be one of: list, create, delete".into())),
    }
}

fn default_tier_level() -> String {
    "tier_3".to_string()
}
fn default_power_factor() -> f64 {
    0.95
}
fn default_ups_efficiency() -> f64 {
    0.96
}
fn default_battery_runtime_min() -> f64 {
    15.0
}
fn default_ats_transfer_s() -> f64 {
    8.0
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpsGeneratorMcpRequest {
    pub(crate) action: String,
    #[serde(default)]
    pub(crate) id: Option<u32>,
    #[serde(default)]
    pub(crate) name: Option<String>,
    #[serde(default = "default_tier_level")]
    pub(crate) tier_level: String,
    #[serde(default = "default_dc_redundancy")]
    pub(crate) redundancy_topology: String,
    #[serde(default)]
    pub(crate) critical_it_load_kw: Option<f64>,
    #[serde(default)]
    pub(crate) mechanical_aux_load_kw: f64,
    #[serde(default = "default_power_factor")]
    pub(crate) power_factor: f64,
    #[serde(default)]
    pub(crate) ups_module_kva: Option<f64>,
    #[serde(default)]
    pub(crate) ups_module_count: Option<u32>,
    #[serde(default = "default_ups_efficiency")]
    pub(crate) ups_efficiency: f64,
    #[serde(default = "default_battery_runtime_min")]
    pub(crate) battery_runtime_min: f64,
    #[serde(default)]
    pub(crate) battery_bank_kwh: Option<f64>,
    #[serde(default)]
    pub(crate) generator_unit_kw: Option<f64>,
    #[serde(default)]
    pub(crate) generator_unit_count: Option<u32>,
    #[serde(default)]
    pub(crate) fuel_storage_hours: Option<f64>,
    #[serde(default = "default_ats_transfer_s")]
    pub(crate) ats_transfer_time_s: f64,
    #[serde(default)]
    pub(crate) dual_bus_sts_installed: bool,
    #[serde(default)]
    pub(crate) locked: bool,
}

pub(crate) fn mcp_manage_ups_generator(
    state: &StudioState,
    actor: &str,
    role: Role,
    req: UpsGeneratorMcpRequest,
) -> Result<(Value, String), (StatusCode, String)> {
    match req.action.trim().to_ascii_lowercase().as_str() {
        "list" => {
            let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
            let items = cat.ups_generator_systems.clone();
            let count = items.len();
            Ok((json!({ "count": count, "ups_generator_systems": items }), format!("Listed {count} UPS/generator system(s)")))
        }
        "create" => {
            ensure_editor(role)?;
            let create_req = CreateUpsGeneratorRequest {
                name: req.name.ok_or_else(|| (StatusCode::BAD_REQUEST, "name is required".into()))?,
                tier_level: req.tier_level,
                redundancy_topology: req.redundancy_topology,
                critical_it_load_kw: req
                    .critical_it_load_kw
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "critical_it_load_kw is required".into()))?,
                mechanical_aux_load_kw: req.mechanical_aux_load_kw,
                power_factor: req.power_factor,
                ups_module_kva: req.ups_module_kva.ok_or_else(|| (StatusCode::BAD_REQUEST, "ups_module_kva is required".into()))?,
                ups_module_count: req.ups_module_count.ok_or_else(|| (StatusCode::BAD_REQUEST, "ups_module_count is required".into()))?,
                ups_efficiency: req.ups_efficiency,
                battery_runtime_min: req.battery_runtime_min,
                battery_bank_kwh: req.battery_bank_kwh.ok_or_else(|| (StatusCode::BAD_REQUEST, "battery_bank_kwh is required".into()))?,
                generator_unit_kw: req
                    .generator_unit_kw
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "generator_unit_kw is required".into()))?,
                generator_unit_count: req
                    .generator_unit_count
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "generator_unit_count is required".into()))?,
                fuel_storage_hours: req
                    .fuel_storage_hours
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "fuel_storage_hours is required".into()))?,
                ats_transfer_time_s: req.ats_transfer_time_s,
                dual_bus_sts_installed: req.dual_bus_sts_installed,
                locked: req.locked,
            };
            let rec = create_ups_generator_inner(state, actor, create_req)?;
            let summary = format!(
                "Created UPS/generator system #{} '{}' ({}, {}, firmUPS={} kVA, genLoad={}%, compliant={})",
                rec.id,
                rec.name,
                rec.tier_level,
                rec.redundancy_topology,
                rec.ups_firm_kva,
                rec.generator_firm_load_pct,
                rec.code_compliant
            );
            Ok((json!({ "ups_generator": rec }), summary))
        }
        "delete" => {
            ensure_editor(role)?;
            let id = req.id.ok_or_else(|| (StatusCode::BAD_REQUEST, "id is required for delete".into()))?;
            delete_ups_generator_inner(state, id)?;
            Ok((json!({ "deleted": id }), format!("Deleted UPS/generator system #{id}")))
        }
        _ => Err((StatusCode::BAD_REQUEST, "action must be one of: list, create, delete".into())),
    }
}
