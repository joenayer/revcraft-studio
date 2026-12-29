//! Phase 113: Enclosed Parking Garage Ventilation, EV Charging Load Management & EV Fire Protection Suite
//! (339 -> 342 MCP tools):
//! - PG #340: `revcraft_manage_parking_ventilation` (`/api/studio/parking-ev/ventilation`)
//!   — IMC §404 / ASHRAE 62.1 enclosed parking exhaust (3.81 L/(s·m²) = 0.75 cfm/ft²), CO dilution (<= 35 ppm peak),
//!   makeup-air negative balance (0.85–0.95), fan electrical power & SFP, and CO sensor coverage (1 per 465 m²).
//! - EV #341: `revcraft_manage_ev_charging_system` (`/api/studio/parking-ev/ev-charging`)
//!   — NEC Art. 625 / §625.41 (125% continuous) / §625.42 (EMS load management), 3-phase feeder ampacity,
//!   transformer utilization, feeder voltage drop (<= 3.0% NEC §215.2 FPN), DC fast >= 480 V check, & ADA EV stalls.
//! - EF #342: `revcraft_manage_ev_fire_protection` (`/api/studio/parking-ev/fire-protection`)
//!   — NFPA 88A (2023) / NFPA 13 (OH2 / EH1) sprinkler density & remote area (with 30% dry/preaction penalty),
//!   hose stream allowance, firewater storage (60/90 min), EV thermal-runaway runoff containment (>= 50%), & deck fire rating.

use axum::{
    Json,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
};
use revcraft_cloud_workshare::Role;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{StudioCommand, StudioState, require_studio_role, require_studio_role_with_member_role};

const MAX_RECORDS: usize = 512;
const MAX_NAME_LEN: usize = 120;

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

fn validate_name(raw: &str) -> Result<String, (StatusCode, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err((StatusCode::BAD_REQUEST, "name must not be empty".to_string()));
    }
    if trimmed.chars().count() > MAX_NAME_LEN {
        return Err((StatusCode::BAD_REQUEST, format!("name exceeds {MAX_NAME_LEN} characters")));
    }
    if trimmed.chars().any(|c| c.is_control()) {
        return Err((StatusCode::BAD_REQUEST, "name must not contain control characters".to_string()));
    }
    Ok(trimmed.to_string())
}

fn check_range(val: f64, min: f64, max: f64, field: &str) -> Result<(), (StatusCode, String)> {
    if !val.is_finite() || val < min || val > max {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must be finite and in [{min}, {max}]")));
    }
    Ok(())
}

fn next_id<T>(items: &[T], id_fn: impl Fn(&T) -> u32) -> Result<u32, (StatusCode, String)> {
    let max_id = items.iter().map(id_fn).max().unwrap_or(0);
    max_id.checked_add(1).ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "id overflow".to_string()))
}

fn require_editor(role: Role) -> Result<(), (StatusCode, String)> {
    if matches!(role, Role::Viewer | Role::Reviewer) {
        return Err((StatusCode::FORBIDDEN, "editor or admin role required".to_string()));
    }
    Ok(())
}

fn parse_mcp_id(args: &Value) -> Result<u32, (StatusCode, String)> {
    let obj = args.as_object().ok_or_else(|| (StatusCode::BAD_REQUEST, "arguments must be an object".to_string()))?;
    if obj.len() != 1 || !obj.contains_key("id") {
        return Err((StatusCode::BAD_REQUEST, "delete action accepts only integer id".to_string()));
    }
    let raw = obj.get("id").and_then(|v| v.as_u64()).ok_or_else(|| (StatusCode::BAD_REQUEST, "missing integer id".to_string()))?;
    if raw == 0 || raw > u32::MAX as u64 {
        return Err((StatusCode::BAD_REQUEST, "id must be a positive 32-bit integer".to_string()));
    }
    Ok(raw as u32)
}

// ============================================================================
// PG #340: Enclosed Parking Garage Ventilation (IMC §404 / ASHRAE 62.1)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum GarageVentilationMode {
    #[serde(rename = "constant_volume_imc404")]
    ConstantVolumeImc404,
    #[serde(rename = "demand_controlled_co_no2")]
    DemandControlledCoNo2,
    #[serde(rename = "impulse_jet_fan_induction")]
    ImpulseJetFan,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FuelFleetMix {
    #[serde(rename = "gasoline_dominant")]
    GasolineDominant,
    #[serde(rename = "mixed_ice_ev_fleet")]
    MixedIceEv,
    #[serde(rename = "diesel_commercial")]
    DieselCommercial,
}

impl FuelFleetMix {
    /// Peak CO emission rate per active moving/idling vehicle (g/min), ASHRAE Applications Ch. 15.
    fn co_emission_g_per_min(self) -> f64 {
        match self {
            Self::GasolineDominant => 14.0,
            Self::MixedIceEv => 8.5,
            Self::DieselCommercial => 6.0,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateParkingVentilationRequest {
    pub name: String,
    pub ventilation_mode: GarageVentilationMode,
    pub fuel_fleet_mix: FuelFleetMix,
    pub floor_area_m2: f64,
    pub ceiling_height_m: f64,
    pub total_spaces: u32,
    pub peak_activity_pct: f64,
    pub exhaust_airflow_m3_s: f64,
    pub makeup_airflow_m3_s: f64,
    pub static_pressure_pa: f64,
    pub fan_efficiency: f64,
    pub co_sensor_count: u32,
    #[serde(default)]
    pub locked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParkingVentilationRecord {
    pub id: u32,
    pub name: String,
    pub ventilation_mode: GarageVentilationMode,
    pub fuel_fleet_mix: FuelFleetMix,
    pub floor_area_m2: f64,
    pub min_imc404_exhaust_m3_s: f64,
    pub exhaust_airflow_m3_s: f64,
    pub makeup_ratio: f64,
    pub ach: f64,
    pub steady_state_co_ppm: f64,
    pub fan_power_kw: f64,
    pub specific_fan_power_w_per_l_s: f64,
    pub min_co_sensors_required: u32,
    pub co_sensor_count: u32,
    pub exhaust_rate_compliant: bool,
    pub co_limit_compliant: bool,
    pub makeup_balance_compliant: bool,
    pub sensor_coverage_compliant: bool,
    pub imc404_ashrae62_compliant: bool,
    pub locked: bool,
}

pub fn compute_parking_ventilation(
    id: u32,
    req: &CreateParkingVentilationRequest,
) -> Result<ParkingVentilationRecord, (StatusCode, String)> {
    let name = validate_name(&req.name)?;
    check_range(req.floor_area_m2, 100.0, 100_000.0, "floor_area_m2")?;
    check_range(req.ceiling_height_m, 2.2, 8.0, "ceiling_height_m")?;
    if req.total_spaces == 0 || req.total_spaces > 10_000 {
        return Err((StatusCode::BAD_REQUEST, "total_spaces must be in [1, 10000]".to_string()));
    }
    check_range(req.peak_activity_pct, 1.0, 40.0, "peak_activity_pct")?;
    check_range(req.exhaust_airflow_m3_s, 0.2, 500.0, "exhaust_airflow_m3_s")?;
    check_range(req.makeup_airflow_m3_s, 0.0, 500.0, "makeup_airflow_m3_s")?;
    check_range(req.static_pressure_pa, 50.0, 2500.0, "static_pressure_pa")?;
    check_range(req.fan_efficiency, 0.35, 0.90, "fan_efficiency")?;
    if req.co_sensor_count > 1000 {
        return Err((StatusCode::BAD_REQUEST, "co_sensor_count must be <= 1000".to_string()));
    }

    // IMC §404.2: 0.75 cfm/ft^2 = 3.81 L/(s·m^2) = 0.00381 m^3/(s·m^2)
    let min_imc404_exhaust_m3_s = 0.00381 * req.floor_area_m2;
    let makeup_ratio = req.makeup_airflow_m3_s / req.exhaust_airflow_m3_s;
    let volume_m3 = req.floor_area_m2 * req.ceiling_height_m;
    let ach = (req.exhaust_airflow_m3_s * 3600.0) / volume_m3;

    // Steady-state CO concentration: C (ppm) = (E_mg_s / Q_m3_s) / 1.145 (at 25 C)
    let active_vehicles = (req.total_spaces as f64) * (req.peak_activity_pct / 100.0);
    let co_emission_mg_s = active_vehicles * req.fuel_fleet_mix.co_emission_g_per_min() * (1000.0 / 60.0);
    let steady_state_co_ppm = (co_emission_mg_s / req.exhaust_airflow_m3_s) / 1.145;

    // Fan electrical power (kW) & Specific Fan Power (W / (L/s))
    let fan_power_kw = (req.exhaust_airflow_m3_s * req.static_pressure_pa) / (1000.0 * req.fan_efficiency);
    let specific_fan_power_w_per_l_s = fan_power_kw / req.exhaust_airflow_m3_s;

    // CO sensor coverage: 1 sensor per 465 m^2 (~5,000 ft^2) for DCV / impulse jet-fan modes
    let min_co_sensors_required = match req.ventilation_mode {
        GarageVentilationMode::ConstantVolumeImc404 => 0,
        GarageVentilationMode::DemandControlledCoNo2 | GarageVentilationMode::ImpulseJetFan => {
            (req.floor_area_m2 / 465.0).ceil().max(1.0) as u32
        }
    };

    let exhaust_rate_compliant = req.exhaust_airflow_m3_s >= min_imc404_exhaust_m3_s;
    let co_limit_compliant = steady_state_co_ppm <= 35.0;
    let makeup_balance_compliant = (0.85..=0.95).contains(&makeup_ratio);
    let sensor_coverage_compliant = req.co_sensor_count >= min_co_sensors_required;
    let imc404_ashrae62_compliant = exhaust_rate_compliant && co_limit_compliant && makeup_balance_compliant && sensor_coverage_compliant;

    Ok(ParkingVentilationRecord {
        id,
        name,
        ventilation_mode: req.ventilation_mode,
        fuel_fleet_mix: req.fuel_fleet_mix,
        floor_area_m2: round2(req.floor_area_m2),
        min_imc404_exhaust_m3_s: round2(min_imc404_exhaust_m3_s),
        exhaust_airflow_m3_s: round2(req.exhaust_airflow_m3_s),
        makeup_ratio: round3(makeup_ratio),
        ach: round2(ach),
        steady_state_co_ppm: round2(steady_state_co_ppm),
        fan_power_kw: round2(fan_power_kw),
        specific_fan_power_w_per_l_s: round3(specific_fan_power_w_per_l_s),
        min_co_sensors_required,
        co_sensor_count: req.co_sensor_count,
        exhaust_rate_compliant,
        co_limit_compliant,
        makeup_balance_compliant,
        sensor_coverage_compliant,
        imc404_ashrae62_compliant,
        locked: req.locked,
    })
}

// ============================================================================
// EV #341: EV Charging Electrical Load Management (NEC Art. 625)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EvseChargerLevel {
    #[serde(rename = "level2_ac_7kw")]
    L2Ac7kw,
    #[serde(rename = "level2_ac_11kw")]
    L2Ac11kw,
    #[serde(rename = "level2_ac_19kw")]
    L2Ac19kw,
    #[serde(rename = "dc_fast_50kw")]
    DcFast50kw,
    #[serde(rename = "dc_fast_150kw")]
    DcFast150kw,
    #[serde(rename = "dc_ultra_350kw")]
    DcUltra350kw,
}

impl EvseChargerLevel {
    fn nominal_kw(self) -> f64 {
        match self {
            Self::L2Ac7kw => 7.2,
            Self::L2Ac11kw => 11.5,
            Self::L2Ac19kw => 19.2,
            Self::DcFast50kw => 50.0,
            Self::DcFast150kw => 150.0,
            Self::DcUltra350kw => 350.0,
        }
    }

    fn requires_480v(self) -> bool {
        matches!(self, Self::DcFast50kw | Self::DcFast150kw | Self::DcUltra350kw)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LoadManagementMode {
    #[serde(rename = "dedicated_uncontrolled")]
    DedicatedUncontrolled,
    #[serde(rename = "static_power_sharing")]
    StaticPowerSharing,
    #[serde(rename = "dynamic_ems_nec625_42")]
    DynamicEmsNec625,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateEvChargingSystemRequest {
    pub name: String,
    pub charger_level: EvseChargerLevel,
    pub load_management: LoadManagementMode,
    pub charger_count: u32,
    pub service_voltage_v: f64,
    pub power_factor: f64,
    pub sharing_ratio: f64,
    pub ems_diversity_factor: f64,
    pub ems_setpoint_kw: f64,
    pub transformer_kva: f64,
    pub feeder_length_m: f64,
    pub conductor_r_ohm_per_km: f64,
    pub ada_ev_stalls: u32,
    #[serde(default)]
    pub locked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EvChargingSystemRecord {
    pub id: u32,
    pub name: String,
    pub charger_level: EvseChargerLevel,
    pub load_management: LoadManagementMode,
    pub charger_count: u32,
    pub connected_load_kw: f64,
    pub demand_kw: f64,
    pub nec_continuous_load_kva: f64,
    pub feeder_ampacity_a: f64,
    pub transformer_utilization_pct: f64,
    pub feeder_voltage_drop_pct: f64,
    pub min_ada_stalls_required: u32,
    pub ada_ev_stalls: u32,
    pub transformer_compliant: bool,
    pub voltage_drop_compliant: bool,
    pub voltage_class_compliant: bool,
    pub ada_compliant: bool,
    pub nec625_compliant: bool,
    pub locked: bool,
}

fn min_ada_ev_stalls(charger_count: u32) -> u32 {
    match charger_count {
        0 => 0,
        1..=25 => 1,
        26..=50 => 2,
        51..=75 => 3,
        76..=100 => 4,
        n => ((n as f64) * 0.04).ceil() as u32,
    }
}

pub fn compute_ev_charging_system(id: u32, req: &CreateEvChargingSystemRequest) -> Result<EvChargingSystemRecord, (StatusCode, String)> {
    let name = validate_name(&req.name)?;
    if req.charger_count == 0 || req.charger_count > 1000 {
        return Err((StatusCode::BAD_REQUEST, "charger_count must be in [1, 1000]".to_string()));
    }
    check_range(req.service_voltage_v, 200.0, 1000.0, "service_voltage_v")?;
    check_range(req.power_factor, 0.80, 1.00, "power_factor")?;
    check_range(req.sharing_ratio, 1.0, 4.0, "sharing_ratio")?;
    check_range(req.ems_diversity_factor, 0.20, 1.00, "ems_diversity_factor")?;
    check_range(req.ems_setpoint_kw, 10.0, 20_000.0, "ems_setpoint_kw")?;
    check_range(req.transformer_kva, 25.0, 25_000.0, "transformer_kva")?;
    check_range(req.feeder_length_m, 1.0, 500.0, "feeder_length_m")?;
    check_range(req.conductor_r_ohm_per_km, 0.005, 5.0, "conductor_r_ohm_per_km")?;
    if req.ada_ev_stalls > req.charger_count {
        return Err((StatusCode::BAD_REQUEST, "ada_ev_stalls cannot exceed charger_count".to_string()));
    }

    let connected_load_kw = (req.charger_count as f64) * req.charger_level.nominal_kw();
    let demand_kw = match req.load_management {
        LoadManagementMode::DedicatedUncontrolled => connected_load_kw,
        LoadManagementMode::StaticPowerSharing => connected_load_kw / req.sharing_ratio,
        LoadManagementMode::DynamicEmsNec625 => (connected_load_kw * req.ems_diversity_factor).min(req.ems_setpoint_kw),
    };

    // NEC §625.41: EVSE is a continuous load (125% factor)
    let apparent_demand_kva = demand_kw / req.power_factor;
    let nec_continuous_load_kva = apparent_demand_kva * 1.25;
    let sqrt3 = 3.0_f64.sqrt();
    let feeder_ampacity_a = (nec_continuous_load_kva * 1000.0) / (sqrt3 * req.service_voltage_v);
    let transformer_utilization_pct = (nec_continuous_load_kva / req.transformer_kva) * 100.0;

    // 3-phase feeder voltage drop at operating demand current:
    // V_drop = sqrt(3) * I_op * (L/1000) * R_km; I_op = (demand_kw * 1000) / (sqrt(3) * V * pf)
    // => V_drop / V * 100 = (demand_kw * L * R_km) / (V^2 * pf) * 100
    let feeder_voltage_drop_pct = (demand_kw * req.feeder_length_m * req.conductor_r_ohm_per_km)
        / (req.service_voltage_v * req.service_voltage_v * req.power_factor)
        * 100.0;

    let min_ada_stalls_required = min_ada_ev_stalls(req.charger_count);
    let transformer_compliant = nec_continuous_load_kva <= req.transformer_kva;
    let voltage_drop_compliant = feeder_voltage_drop_pct <= 3.0;
    let voltage_class_compliant = !req.charger_level.requires_480v() || req.service_voltage_v >= 480.0;
    let ada_compliant = req.ada_ev_stalls >= min_ada_stalls_required;
    let nec625_compliant = transformer_compliant && voltage_drop_compliant && voltage_class_compliant && ada_compliant;

    Ok(EvChargingSystemRecord {
        id,
        name,
        charger_level: req.charger_level,
        load_management: req.load_management,
        charger_count: req.charger_count,
        connected_load_kw: round2(connected_load_kw),
        demand_kw: round2(demand_kw),
        nec_continuous_load_kva: round2(nec_continuous_load_kva),
        feeder_ampacity_a: round2(feeder_ampacity_a),
        transformer_utilization_pct: round2(transformer_utilization_pct),
        feeder_voltage_drop_pct: round3(feeder_voltage_drop_pct),
        min_ada_stalls_required,
        ada_ev_stalls: req.ada_ev_stalls,
        transformer_compliant,
        voltage_drop_compliant,
        voltage_class_compliant,
        ada_compliant,
        nec625_compliant,
        locked: req.locked,
    })
}

// ============================================================================
// EF #342: Parking & EV Battery Fire Protection (NFPA 88A / NFPA 13 / FM 7-11)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ParkingStructureType {
    #[serde(rename = "enclosed_multilevel")]
    EnclosedMultilevel,
    #[serde(rename = "open_deck_garage")]
    OpenDeckGarage,
    #[serde(rename = "automated_mechanical_stacker")]
    AutomatedStacker,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EvFireHazardClass {
    #[serde(rename = "standard_ice_parking_oh2")]
    StandardIceOh2,
    #[serde(rename = "ev_charging_zone_oh2_enhanced")]
    EvZoneOh2Enhanced,
    #[serde(rename = "high_density_ev_stacker_eh1")]
    HighDensityStackerEh1,
}

impl EvFireHazardClass {
    /// Minimum design density (mm/min), base wet remote area (m^2), hose allowance (L/min), duration (min).
    fn nfpa_basis(self) -> (f64, f64, f64, f64) {
        match self {
            Self::StandardIceOh2 => (8.1, 139.4, 946.0, 60.0),
            Self::EvZoneOh2Enhanced => (8.1, 232.3, 946.0, 90.0),
            Self::HighDensityStackerEh1 => (12.2, 232.3, 1893.0, 90.0),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateEvFireProtectionRequest {
    pub name: String,
    pub structure_type: ParkingStructureType,
    pub hazard_class: EvFireHazardClass,
    pub dry_or_preaction: bool,
    pub installed_density_mm_min: f64,
    pub installed_area_m2: f64,
    pub water_supply_lpm: f64,
    pub containment_volume_m3: f64,
    pub deck_fire_rating_hr: f64,
    #[serde(default)]
    pub locked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EvFireProtectionRecord {
    pub id: u32,
    pub name: String,
    pub structure_type: ParkingStructureType,
    pub hazard_class: EvFireHazardClass,
    pub dry_or_preaction: bool,
    pub min_density_mm_min: f64,
    pub min_area_m2: f64,
    pub sprinkler_flow_lpm: f64,
    pub hose_stream_lpm: f64,
    pub total_flow_lpm: f64,
    pub required_storage_m3: f64,
    pub runoff_containment_ratio: f64,
    pub density_area_compliant: bool,
    pub water_supply_compliant: bool,
    pub containment_compliant: bool,
    pub fire_rating_compliant: bool,
    pub nfpa88a_nfpa13_compliant: bool,
    pub locked: bool,
}

pub fn compute_ev_fire_protection(id: u32, req: &CreateEvFireProtectionRequest) -> Result<EvFireProtectionRecord, (StatusCode, String)> {
    let name = validate_name(&req.name)?;
    check_range(req.installed_density_mm_min, 2.0, 40.0, "installed_density_mm_min")?;
    check_range(req.installed_area_m2, 50.0, 1000.0, "installed_area_m2")?;
    check_range(req.water_supply_lpm, 200.0, 30_000.0, "water_supply_lpm")?;
    check_range(req.containment_volume_m3, 0.0, 5000.0, "containment_volume_m3")?;
    check_range(req.deck_fire_rating_hr, 0.0, 4.0, "deck_fire_rating_hr")?;

    let (min_density_mm_min, base_area_m2, hose_stream_lpm, duration_min) = req.hazard_class.nfpa_basis();
    // NFPA 13 §19.2.3.2.5: dry-pipe / double-interlock preaction increases remote area by 30%
    let min_area_m2 = if req.dry_or_preaction { base_area_m2 * 1.30 } else { base_area_m2 };

    // 1 mm/min * 1 m^2 = 1 L/min exact
    let design_density = req.installed_density_mm_min.max(min_density_mm_min);
    let design_area = req.installed_area_m2.max(min_area_m2);
    let sprinkler_flow_lpm = design_density * design_area;
    let total_flow_lpm = sprinkler_flow_lpm + hose_stream_lpm;
    let required_storage_m3 = (total_flow_lpm * duration_min) / 1000.0;
    let runoff_containment_ratio = req.containment_volume_m3 / required_storage_m3;

    let min_fire_rating_hr = match req.structure_type {
        ParkingStructureType::OpenDeckGarage => 1.0,
        ParkingStructureType::EnclosedMultilevel | ParkingStructureType::AutomatedStacker => 2.0,
    };

    let density_area_compliant = req.installed_density_mm_min >= min_density_mm_min && req.installed_area_m2 >= min_area_m2;
    let water_supply_compliant = req.water_supply_lpm >= total_flow_lpm;
    let containment_compliant = runoff_containment_ratio >= 0.50;
    let fire_rating_compliant = req.deck_fire_rating_hr >= min_fire_rating_hr;
    let nfpa88a_nfpa13_compliant = density_area_compliant && water_supply_compliant && containment_compliant && fire_rating_compliant;

    Ok(EvFireProtectionRecord {
        id,
        name,
        structure_type: req.structure_type,
        hazard_class: req.hazard_class,
        dry_or_preaction: req.dry_or_preaction,
        min_density_mm_min: round2(min_density_mm_min),
        min_area_m2: round2(min_area_m2),
        sprinkler_flow_lpm: round2(sprinkler_flow_lpm),
        hose_stream_lpm: round2(hose_stream_lpm),
        total_flow_lpm: round2(total_flow_lpm),
        required_storage_m3: round2(required_storage_m3),
        runoff_containment_ratio: round3(runoff_containment_ratio),
        density_area_compliant,
        water_supply_compliant,
        containment_compliant,
        fire_rating_compliant,
        nfpa88a_nfpa13_compliant,
        locked: req.locked,
    })
}

// ============================================================================
// Inner CRUD Operations (Canonical Lock Order: history.write() -> catalog.write())
// ============================================================================

pub fn list_parking_ventilations_inner(state: &StudioState) -> Vec<ParkingVentilationRecord> {
    state.catalog.read().unwrap_or_else(|e| e.into_inner()).parking_ventilations.clone()
}

pub fn create_parking_ventilation_inner(
    state: &StudioState,
    role: Role,
    req: CreateParkingVentilationRequest,
) -> Result<ParkingVentilationRecord, (StatusCode, String)> {
    require_editor(role)?;
    let mut record = compute_parking_ventilation(0, &req)?;
    let mut hist = state.history.write().unwrap_or_else(|e| e.into_inner());
    let mut cat = state.catalog.write().unwrap_or_else(|e| e.into_inner());
    if cat.parking_ventilations.len() >= MAX_RECORDS {
        return Err((StatusCode::BAD_REQUEST, format!("parking_ventilations cap of {MAX_RECORDS} reached")));
    }
    record.id = next_id(&cat.parking_ventilations, |r| r.id)?;
    let before = cat.parking_ventilations.clone();
    cat.parking_ventilations.push(record.clone());
    let after = cat.parking_ventilations.clone();
    hist.push_undo(StudioCommand::ParkingVentilationsChanged { before, after });
    Ok(record)
}

pub fn delete_parking_ventilation_inner(
    state: &StudioState,
    role: Role,
    id: u32,
) -> Result<ParkingVentilationRecord, (StatusCode, String)> {
    require_editor(role)?;
    if id == 0 {
        return Err((StatusCode::BAD_REQUEST, "id must be positive".to_string()));
    }
    let mut hist = state.history.write().unwrap_or_else(|e| e.into_inner());
    let mut cat = state.catalog.write().unwrap_or_else(|e| e.into_inner());
    let idx = cat
        .parking_ventilations
        .iter()
        .position(|r| r.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("parking ventilation {id} not found")))?;
    if cat.parking_ventilations[idx].locked {
        return Err((StatusCode::CONFLICT, format!("parking ventilation {id} is locked")));
    }
    let before = cat.parking_ventilations.clone();
    let removed = cat.parking_ventilations.remove(idx);
    let after = cat.parking_ventilations.clone();
    hist.push_undo(StudioCommand::ParkingVentilationsChanged { before, after });
    Ok(removed)
}

pub fn list_ev_charging_systems_inner(state: &StudioState) -> Vec<EvChargingSystemRecord> {
    state.catalog.read().unwrap_or_else(|e| e.into_inner()).ev_charging_systems.clone()
}

pub fn create_ev_charging_system_inner(
    state: &StudioState,
    role: Role,
    req: CreateEvChargingSystemRequest,
) -> Result<EvChargingSystemRecord, (StatusCode, String)> {
    require_editor(role)?;
    let mut record = compute_ev_charging_system(0, &req)?;
    let mut hist = state.history.write().unwrap_or_else(|e| e.into_inner());
    let mut cat = state.catalog.write().unwrap_or_else(|e| e.into_inner());
    if cat.ev_charging_systems.len() >= MAX_RECORDS {
        return Err((StatusCode::BAD_REQUEST, format!("ev_charging_systems cap of {MAX_RECORDS} reached")));
    }
    record.id = next_id(&cat.ev_charging_systems, |r| r.id)?;
    let before = cat.ev_charging_systems.clone();
    cat.ev_charging_systems.push(record.clone());
    let after = cat.ev_charging_systems.clone();
    hist.push_undo(StudioCommand::EvChargingSystemsChanged { before, after });
    Ok(record)
}

pub fn delete_ev_charging_system_inner(state: &StudioState, role: Role, id: u32) -> Result<EvChargingSystemRecord, (StatusCode, String)> {
    require_editor(role)?;
    if id == 0 {
        return Err((StatusCode::BAD_REQUEST, "id must be positive".to_string()));
    }
    let mut hist = state.history.write().unwrap_or_else(|e| e.into_inner());
    let mut cat = state.catalog.write().unwrap_or_else(|e| e.into_inner());
    let idx = cat
        .ev_charging_systems
        .iter()
        .position(|r| r.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("ev charging system {id} not found")))?;
    if cat.ev_charging_systems[idx].locked {
        return Err((StatusCode::CONFLICT, format!("ev charging system {id} is locked")));
    }
    let before = cat.ev_charging_systems.clone();
    let removed = cat.ev_charging_systems.remove(idx);
    let after = cat.ev_charging_systems.clone();
    hist.push_undo(StudioCommand::EvChargingSystemsChanged { before, after });
    Ok(removed)
}

pub fn list_ev_fire_protections_inner(state: &StudioState) -> Vec<EvFireProtectionRecord> {
    state.catalog.read().unwrap_or_else(|e| e.into_inner()).ev_fire_protections.clone()
}

pub fn create_ev_fire_protection_inner(
    state: &StudioState,
    role: Role,
    req: CreateEvFireProtectionRequest,
) -> Result<EvFireProtectionRecord, (StatusCode, String)> {
    require_editor(role)?;
    let mut record = compute_ev_fire_protection(0, &req)?;
    let mut hist = state.history.write().unwrap_or_else(|e| e.into_inner());
    let mut cat = state.catalog.write().unwrap_or_else(|e| e.into_inner());
    if cat.ev_fire_protections.len() >= MAX_RECORDS {
        return Err((StatusCode::BAD_REQUEST, format!("ev_fire_protections cap of {MAX_RECORDS} reached")));
    }
    record.id = next_id(&cat.ev_fire_protections, |r| r.id)?;
    let before = cat.ev_fire_protections.clone();
    cat.ev_fire_protections.push(record.clone());
    let after = cat.ev_fire_protections.clone();
    hist.push_undo(StudioCommand::EvFireProtectionsChanged { before, after });
    Ok(record)
}

pub fn delete_ev_fire_protection_inner(state: &StudioState, role: Role, id: u32) -> Result<EvFireProtectionRecord, (StatusCode, String)> {
    require_editor(role)?;
    if id == 0 {
        return Err((StatusCode::BAD_REQUEST, "id must be positive".to_string()));
    }
    let mut hist = state.history.write().unwrap_or_else(|e| e.into_inner());
    let mut cat = state.catalog.write().unwrap_or_else(|e| e.into_inner());
    let idx = cat
        .ev_fire_protections
        .iter()
        .position(|r| r.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("ev fire protection {id} not found")))?;
    if cat.ev_fire_protections[idx].locked {
        return Err((StatusCode::CONFLICT, format!("ev fire protection {id} is locked")));
    }
    let before = cat.ev_fire_protections.clone();
    let removed = cat.ev_fire_protections.remove(idx);
    let after = cat.ev_fire_protections.clone();
    hist.push_undo(StudioCommand::EvFireProtectionsChanged { before, after });
    Ok(removed)
}

// ============================================================================
// REST Handlers
// ============================================================================

pub async fn api_list_parking_ventilations(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Vec<ParkingVentilationRecord>>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(list_parking_ventilations_inner(&state)))
}

pub async fn api_create_parking_ventilation(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateParkingVentilationRequest>,
) -> Result<(StatusCode, Json<ParkingVentilationRecord>), (StatusCode, String)> {
    let (_principal, role) = require_studio_role_with_member_role(&state, &headers, Role::Editor)?;
    let rec = create_parking_ventilation_inner(&state, role, req)?;
    Ok((StatusCode::CREATED, Json(rec)))
}

pub async fn api_delete_parking_ventilation(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let (_principal, role) = require_studio_role_with_member_role(&state, &headers, Role::Editor)?;
    let removed = delete_parking_ventilation_inner(&state, role, id)?;
    Ok(Json(json!({ "deleted": removed })))
}

pub async fn api_list_ev_charging_systems(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Vec<EvChargingSystemRecord>>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(list_ev_charging_systems_inner(&state)))
}

pub async fn api_create_ev_charging_system(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateEvChargingSystemRequest>,
) -> Result<(StatusCode, Json<EvChargingSystemRecord>), (StatusCode, String)> {
    let (_principal, role) = require_studio_role_with_member_role(&state, &headers, Role::Editor)?;
    let rec = create_ev_charging_system_inner(&state, role, req)?;
    Ok((StatusCode::CREATED, Json(rec)))
}

pub async fn api_delete_ev_charging_system(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let (_principal, role) = require_studio_role_with_member_role(&state, &headers, Role::Editor)?;
    let removed = delete_ev_charging_system_inner(&state, role, id)?;
    Ok(Json(json!({ "deleted": removed })))
}

pub async fn api_list_ev_fire_protections(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Vec<EvFireProtectionRecord>>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(list_ev_fire_protections_inner(&state)))
}

pub async fn api_create_ev_fire_protection(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateEvFireProtectionRequest>,
) -> Result<(StatusCode, Json<EvFireProtectionRecord>), (StatusCode, String)> {
    let (_principal, role) = require_studio_role_with_member_role(&state, &headers, Role::Editor)?;
    let rec = create_ev_fire_protection_inner(&state, role, req)?;
    Ok((StatusCode::CREATED, Json(rec)))
}

pub async fn api_delete_ev_fire_protection(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let (_principal, role) = require_studio_role_with_member_role(&state, &headers, Role::Editor)?;
    let removed = delete_ev_fire_protection_inner(&state, role, id)?;
    Ok(Json(json!({ "deleted": removed })))
}

// ============================================================================
// MCP Tool Dispatchers
// ============================================================================

pub fn mcp_manage_parking_ventilation(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let mut obj = args.as_object().cloned().ok_or_else(|| (StatusCode::BAD_REQUEST, "arguments must be an object".to_string()))?;
    let action = obj
        .remove("action")
        .and_then(|v| v.as_str().map(str::to_string))
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "missing action (list|create|delete)".to_string()))?;
    match action.as_str() {
        "list" => {
            if !obj.is_empty() {
                return Err((StatusCode::BAD_REQUEST, "list action does not accept extra fields".to_string()));
            }
            Ok(json!({ "items": list_parking_ventilations_inner(state) }))
        }
        "create" => {
            let req: CreateParkingVentilationRequest = serde_json::from_value(Value::Object(obj))
                .map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid create payload: {e}")))?;
            let rec = create_parking_ventilation_inner(state, role, req)?;
            Ok(json!(rec))
        }
        "delete" => {
            let id = parse_mcp_id(&Value::Object(obj))?;
            let removed = delete_parking_ventilation_inner(state, role, id)?;
            Ok(json!({ "deleted": removed }))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{other}' (expected list|create|delete)"))),
    }
}

pub fn mcp_manage_ev_charging_system(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let mut obj = args.as_object().cloned().ok_or_else(|| (StatusCode::BAD_REQUEST, "arguments must be an object".to_string()))?;
    let action = obj
        .remove("action")
        .and_then(|v| v.as_str().map(str::to_string))
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "missing action (list|create|delete)".to_string()))?;
    match action.as_str() {
        "list" => {
            if !obj.is_empty() {
                return Err((StatusCode::BAD_REQUEST, "list action does not accept extra fields".to_string()));
            }
            Ok(json!({ "items": list_ev_charging_systems_inner(state) }))
        }
        "create" => {
            let req: CreateEvChargingSystemRequest = serde_json::from_value(Value::Object(obj))
                .map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid create payload: {e}")))?;
            let rec = create_ev_charging_system_inner(state, role, req)?;
            Ok(json!(rec))
        }
        "delete" => {
            let id = parse_mcp_id(&Value::Object(obj))?;
            let removed = delete_ev_charging_system_inner(state, role, id)?;
            Ok(json!({ "deleted": removed }))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{other}' (expected list|create|delete)"))),
    }
}

pub fn mcp_manage_ev_fire_protection(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let mut obj = args.as_object().cloned().ok_or_else(|| (StatusCode::BAD_REQUEST, "arguments must be an object".to_string()))?;
    let action = obj
        .remove("action")
        .and_then(|v| v.as_str().map(str::to_string))
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "missing action (list|create|delete)".to_string()))?;
    match action.as_str() {
        "list" => {
            if !obj.is_empty() {
                return Err((StatusCode::BAD_REQUEST, "list action does not accept extra fields".to_string()));
            }
            Ok(json!({ "items": list_ev_fire_protections_inner(state) }))
        }
        "create" => {
            let req: CreateEvFireProtectionRequest = serde_json::from_value(Value::Object(obj))
                .map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid create payload: {e}")))?;
            let rec = create_ev_fire_protection_inner(state, role, req)?;
            Ok(json!(rec))
        }
        "delete" => {
            let id = parse_mcp_id(&Value::Object(obj))?;
            let removed = delete_ev_fire_protection_inner(state, role, id)?;
            Ok(json!({ "deleted": removed }))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{other}' (expected list|create|delete)"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phase113_unit_nan_inf_sweep_imc404_nec625_and_nfpa88a_boundaries() {
        let base_pg = CreateParkingVentilationRequest {
            name: "PG-Unit".to_string(),
            ventilation_mode: GarageVentilationMode::DemandControlledCoNo2,
            fuel_fleet_mix: FuelFleetMix::MixedIceEv,
            floor_area_m2: 4000.0,
            ceiling_height_m: 3.2,
            total_spaces: 120,
            peak_activity_pct: 3.0,
            exhaust_airflow_m3_s: 16.5,
            makeup_airflow_m3_s: 15.0,
            static_pressure_pa: 450.0,
            fan_efficiency: 0.72,
            co_sensor_count: 9,
            locked: false,
        };
        let pg_rec = compute_parking_ventilation(1, &base_pg).unwrap();
        assert!(pg_rec.imc404_ashrae62_compliant);
        assert_eq!(pg_rec.min_co_sensors_required, 9);
        assert!((pg_rec.min_imc404_exhaust_m3_s - 15.24).abs() < 0.02);

        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let mut r = base_pg.clone();
            r.exhaust_airflow_m3_s = bad;
            assert!(compute_parking_ventilation(1, &r).is_err());
        }

        let base_ev = CreateEvChargingSystemRequest {
            name: "EV-Unit".to_string(),
            charger_level: EvseChargerLevel::L2Ac11kw,
            load_management: LoadManagementMode::DynamicEmsNec625,
            charger_count: 40,
            service_voltage_v: 480.0,
            power_factor: 0.98,
            sharing_ratio: 1.0,
            ems_diversity_factor: 0.55,
            ems_setpoint_kw: 250.0,
            transformer_kva: 500.0,
            feeder_length_m: 60.0,
            conductor_r_ohm_per_km: 0.08,
            ada_ev_stalls: 2,
            locked: false,
        };
        let ev_rec = compute_ev_charging_system(1, &base_ev).unwrap();
        assert!(ev_rec.nec625_compliant);
        assert_eq!(ev_rec.min_ada_stalls_required, 2);
        assert!(ev_rec.feeder_voltage_drop_pct > 0.0 && ev_rec.feeder_voltage_drop_pct < 1.0);

        for bad in [f64::NAN, f64::INFINITY] {
            let mut r = base_ev.clone();
            r.service_voltage_v = bad;
            assert!(compute_ev_charging_system(1, &r).is_err());
        }

        let mut base_ef = CreateEvFireProtectionRequest {
            name: "EF-Unit".to_string(),
            structure_type: ParkingStructureType::EnclosedMultilevel,
            hazard_class: EvFireHazardClass::EvZoneOh2Enhanced,
            dry_or_preaction: true,
            installed_density_mm_min: 8.1,
            installed_area_m2: 302.0,
            water_supply_lpm: 3500.0,
            containment_volume_m3: 160.0,
            deck_fire_rating_hr: 2.0,
            locked: false,
        };
        let ef_rec = compute_ev_fire_protection(1, &base_ef).unwrap();
        assert!(ef_rec.nfpa88a_nfpa13_compliant);
        assert!((ef_rec.min_area_m2 - 301.99).abs() < 0.05);
        base_ef.installed_area_m2 = 301.0;
        assert!(!compute_ev_fire_protection(1, &base_ef).unwrap().nfpa88a_nfpa13_compliant);

        for bad in [f64::NAN, f64::INFINITY] {
            let mut r = base_ef.clone();
            r.installed_density_mm_min = bad;
            assert!(compute_ev_fire_protection(1, &r).is_err());
        }
    }
}
