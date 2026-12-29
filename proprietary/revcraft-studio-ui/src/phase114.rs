//! Phase 114: Steam Boiler Plant, High-Pressure Condensate Return & Steam Piping / Trap Systems Suite
//! (342 -> 345 MCP tools):
//! - SB #343: `revcraft_manage_steam_boiler_plant` (`/api/studio/steam-plant/boilers`)
//!   — ASME BPVC Section I & IV / ASHRAE Ch. 32 thermal output, BHP, blowdown & TDS cycles, N+1 firm capacity,
//!   safety relief valve capacity, and IMC §701.4.2 boiler room combustion air (5.50 cm²/kW).
//! - CR #344: `revcraft_manage_condensate_return` (`/api/studio/steam-plant/condensate-return`)
//!   — Flash steam percentage & mass rate, hot condensate return pipe velocity, Hydraulic Institute saturated
//!   receiver/deaerator NPSH margin (>= 0.6 m), retention time (5/10 min), and 2x pump sizing factor.
//! - ST #345: `revcraft_manage_steam_piping_traps` (`/api/studio/steam-plant/piping-traps`)
//!   — ASME B31.1 / Spirax Sarco steam velocity limits, safety-factored steam trap sizing (2x–3x),
//!   differential & back-pressure checks, drip-leg spacing (<= 45 m), and carbon-steel thermal expansion.

use std::f64::consts::PI;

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
// SB #343: Steam Boiler Plant (ASME BPVC Section I & IV / ASHRAE Ch. 32)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BoilerType {
    #[serde(rename = "firetube_scotch_marine")]
    FiretubeScotchMarine,
    #[serde(rename = "watertube_packaged")]
    WatertubePackaged,
    #[serde(rename = "condensing_modular_cast")]
    CondensingModularCast,
    #[serde(rename = "electrode_zero_carbon")]
    ElectrodeZeroCarbon,
}

impl BoilerType {
    /// ASHRAE 90.1 minimum thermal efficiency.
    fn min_efficiency(self) -> f64 {
        match self {
            Self::FiretubeScotchMarine => 0.80,
            Self::WatertubePackaged => 0.82,
            Self::CondensingModularCast => 0.90,
            Self::ElectrodeZeroCarbon => 0.98,
        }
    }

    fn requires_combustion_air(self) -> bool {
        !matches!(self, Self::ElectrodeZeroCarbon)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SteamPressureClass {
    #[serde(rename = "low_pressure_15psig")]
    LowPressure15,
    #[serde(rename = "medium_pressure_100psig")]
    MediumPressure100,
    #[serde(rename = "high_pressure_150psig")]
    HighPressure150,
}

impl SteamPressureClass {
    /// Saturated steam latent heat of vaporization h_fg (kJ/kg).
    fn latent_heat_kj_kg(self) -> f64 {
        match self {
            Self::LowPressure15 => 2198.0,
            Self::MediumPressure100 => 2049.0,
            Self::HighPressure150 => 1995.0,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateSteamBoilerPlantRequest {
    pub name: String,
    pub boiler_type: BoilerType,
    pub pressure_class: SteamPressureClass,
    pub boiler_count: u32,
    pub unit_capacity_kg_h: f64,
    pub design_load_kg_h: f64,
    pub thermal_efficiency: f64,
    pub feedwater_tds_ppm: f64,
    pub max_boiler_tds_ppm: f64,
    pub relief_valve_capacity_kg_h: f64,
    pub combustion_air_area_cm2: f64,
    #[serde(default)]
    pub locked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SteamBoilerPlantRecord {
    pub id: u32,
    pub name: String,
    pub boiler_type: BoilerType,
    pub pressure_class: SteamPressureClass,
    pub boiler_count: u32,
    pub thermal_output_kw: f64,
    pub boiler_horsepower: f64,
    pub design_fuel_input_kw: f64,
    pub firm_capacity_kg_h: f64,
    pub blowdown_pct: f64,
    pub blowdown_rate_kg_h: f64,
    pub min_combustion_air_cm2: f64,
    pub efficiency_compliant: bool,
    pub redundancy_compliant: bool,
    pub relief_valve_compliant: bool,
    pub combustion_air_compliant: bool,
    pub asme_bpvc_compliant: bool,
    pub locked: bool,
}

pub fn compute_steam_boiler_plant(id: u32, req: &CreateSteamBoilerPlantRequest) -> Result<SteamBoilerPlantRecord, (StatusCode, String)> {
    let name = validate_name(&req.name)?;
    if req.boiler_count == 0 || req.boiler_count > 24 {
        return Err((StatusCode::BAD_REQUEST, "boiler_count must be in [1, 24]".to_string()));
    }
    check_range(req.unit_capacity_kg_h, 50.0, 200_000.0, "unit_capacity_kg_h")?;
    check_range(req.design_load_kg_h, 10.0, 1_000_000.0, "design_load_kg_h")?;
    check_range(req.thermal_efficiency, 0.50, 0.995, "thermal_efficiency")?;
    check_range(req.feedwater_tds_ppm, 1.0, 2000.0, "feedwater_tds_ppm")?;
    check_range(req.max_boiler_tds_ppm, 100.0, 10_000.0, "max_boiler_tds_ppm")?;
    if req.max_boiler_tds_ppm <= req.feedwater_tds_ppm {
        return Err((StatusCode::BAD_REQUEST, "max_boiler_tds_ppm must exceed feedwater_tds_ppm".to_string()));
    }
    check_range(req.relief_valve_capacity_kg_h, 10.0, 400_000.0, "relief_valve_capacity_kg_h")?;
    check_range(req.combustion_air_area_cm2, 0.0, 500_000.0, "combustion_air_area_cm2")?;

    let h_fg = req.pressure_class.latent_heat_kj_kg();
    let thermal_output_kw = (req.unit_capacity_kg_h * h_fg) / 3600.0;
    // 1 Boiler Horsepower (BHP) = 33,475 BTU/h = 9.8095 kW
    let boiler_horsepower = thermal_output_kw / 9.8095;
    let design_thermal_kw = (req.design_load_kg_h * h_fg) / 3600.0;
    let design_fuel_input_kw = design_thermal_kw / req.thermal_efficiency;

    let firm_capacity_kg_h = if req.boiler_count <= 1 { 0.0 } else { ((req.boiler_count - 1) as f64) * req.unit_capacity_kg_h };

    // Boiler surface blowdown percentage: B = F / (C_max - F) * 100
    let blowdown_pct = (req.feedwater_tds_ppm / (req.max_boiler_tds_ppm - req.feedwater_tds_ppm)) * 100.0;
    let blowdown_rate_kg_h = req.design_load_kg_h * (blowdown_pct / 100.0);

    // IMC §701.4.2 two-opening direct outdoor combustion air: 1 in^2 per 4,000 BTU/h = 5.50 cm^2/kW
    let min_combustion_air_cm2 = if req.boiler_type.requires_combustion_air() { design_fuel_input_kw * 5.50 } else { 0.0 };

    let efficiency_compliant = req.thermal_efficiency >= req.boiler_type.min_efficiency();
    let redundancy_compliant = firm_capacity_kg_h >= req.design_load_kg_h;
    let relief_valve_compliant = req.relief_valve_capacity_kg_h >= req.unit_capacity_kg_h;
    let combustion_air_compliant = req.combustion_air_area_cm2 >= min_combustion_air_cm2;
    let asme_bpvc_compliant = efficiency_compliant && redundancy_compliant && relief_valve_compliant && combustion_air_compliant;

    Ok(SteamBoilerPlantRecord {
        id,
        name,
        boiler_type: req.boiler_type,
        pressure_class: req.pressure_class,
        boiler_count: req.boiler_count,
        thermal_output_kw: round2(thermal_output_kw),
        boiler_horsepower: round2(boiler_horsepower),
        design_fuel_input_kw: round2(design_fuel_input_kw),
        firm_capacity_kg_h: round2(firm_capacity_kg_h),
        blowdown_pct: round2(blowdown_pct),
        blowdown_rate_kg_h: round2(blowdown_rate_kg_h),
        min_combustion_air_cm2: round2(min_combustion_air_cm2),
        efficiency_compliant,
        redundancy_compliant,
        relief_valve_compliant,
        combustion_air_compliant,
        asme_bpvc_compliant,
        locked: req.locked,
    })
}

// ============================================================================
// CR #344: Condensate Return & Deaerator System (ASHRAE / Hydraulic Institute)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CondensateSystemType {
    #[serde(rename = "gravity_vented_receiver")]
    GravityVentedReceiver,
    #[serde(rename = "duplex_electric_pump")]
    DuplexElectricPump,
    #[serde(rename = "steam_powered_motive_pump")]
    SteamPoweredMotivePump,
    #[serde(rename = "pressurized_deaerator")]
    PressurizedDeaerator,
}

impl CondensateSystemType {
    fn min_retention_min(self) -> f64 {
        match self {
            Self::PressurizedDeaerator => 10.0,
            _ => 5.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReturnPipeMaterial {
    #[serde(rename = "schedule80_carbon_steel")]
    Schedule80CarbonSteel,
    #[serde(rename = "stainless_316l")]
    Stainless316L,
    #[serde(rename = "copper_type_k")]
    CopperTypeK,
}

impl ReturnPipeMaterial {
    fn max_velocity_m_s(self) -> f64 {
        match self {
            Self::Stainless316L => 2.0,
            Self::Schedule80CarbonSteel | Self::CopperTypeK => 1.5,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateCondensateReturnRequest {
    pub name: String,
    pub system_type: CondensateSystemType,
    pub pipe_material: ReturnPipeMaterial,
    pub condensate_load_kg_h: f64,
    pub supply_condensate_temp_c: f64,
    pub receiver_temp_c: f64,
    pub pipe_id_mm: f64,
    pub static_head_m: f64,
    pub friction_loss_m: f64,
    pub pump_npsh_required_m: f64,
    pub receiver_volume_l: f64,
    pub pump_capacity_lpm: f64,
    #[serde(default)]
    pub locked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CondensateReturnRecord {
    pub id: u32,
    pub name: String,
    pub system_type: CondensateSystemType,
    pub pipe_material: ReturnPipeMaterial,
    pub flash_steam_pct: f64,
    pub flash_steam_kg_h: f64,
    pub condensate_flow_lpm: f64,
    pub condensate_velocity_m_s: f64,
    pub npsh_available_m: f64,
    pub npsh_margin_m: f64,
    pub retention_min: f64,
    pub velocity_compliant: bool,
    pub npsh_compliant: bool,
    pub retention_compliant: bool,
    pub pump_capacity_compliant: bool,
    pub condensate_system_compliant: bool,
    pub locked: bool,
}

pub fn compute_condensate_return(id: u32, req: &CreateCondensateReturnRequest) -> Result<CondensateReturnRecord, (StatusCode, String)> {
    let name = validate_name(&req.name)?;
    check_range(req.condensate_load_kg_h, 10.0, 500_000.0, "condensate_load_kg_h")?;
    check_range(req.supply_condensate_temp_c, 60.0, 220.0, "supply_condensate_temp_c")?;
    check_range(req.receiver_temp_c, 50.0, 150.0, "receiver_temp_c")?;
    check_range(req.pipe_id_mm, 12.0, 600.0, "pipe_id_mm")?;
    check_range(req.static_head_m, 0.2, 30.0, "static_head_m")?;
    check_range(req.friction_loss_m, 0.0, 15.0, "friction_loss_m")?;
    check_range(req.pump_npsh_required_m, 0.2, 12.0, "pump_npsh_required_m")?;
    check_range(req.receiver_volume_l, 20.0, 100_000.0, "receiver_volume_l")?;
    check_range(req.pump_capacity_lpm, 5.0, 50_000.0, "pump_capacity_lpm")?;

    // Flash steam percentage from saturated condensate throttling to receiver pressure:
    // %flash = c_p * (T_supply - T_receiver) / h_fg(T_receiver) * 100
    let delta_t_c = (req.supply_condensate_temp_c - req.receiver_temp_c).max(0.0);
    let h_fg_receiver_kj_kg = 2257.0 - 2.38 * (req.receiver_temp_c - 100.0).max(0.0);
    let flash_steam_pct = ((4.19 * delta_t_c) / h_fg_receiver_kj_kg) * 100.0;
    let flash_steam_kg_h = req.condensate_load_kg_h * (flash_steam_pct / 100.0);

    // Hot condensate density ~960 kg/m^3 at ~95-100 C
    let vol_flow_m3_s = (req.condensate_load_kg_h / 3600.0) / 960.0;
    let condensate_flow_lpm = vol_flow_m3_s * 60_000.0;
    let pipe_d_m = req.pipe_id_mm / 1000.0;
    let pipe_area_m2 = PI * pipe_d_m * pipe_d_m / 4.0;
    let condensate_velocity_m_s = vol_flow_m3_s / pipe_area_m2;

    // Saturated condensate receiver / deaerator: P_surface == P_vapor => NPSHa = H_static - H_friction
    let npsh_available_m = req.static_head_m - req.friction_loss_m;
    let npsh_margin_m = npsh_available_m - req.pump_npsh_required_m;
    let retention_min = req.receiver_volume_l / condensate_flow_lpm;

    let velocity_compliant = condensate_velocity_m_s <= req.pipe_material.max_velocity_m_s();
    let npsh_compliant = npsh_margin_m >= 0.6;
    let retention_compliant = retention_min >= req.system_type.min_retention_min();
    let pump_capacity_compliant = req.pump_capacity_lpm >= condensate_flow_lpm * 2.0;
    let condensate_system_compliant = velocity_compliant && npsh_compliant && retention_compliant && pump_capacity_compliant;

    Ok(CondensateReturnRecord {
        id,
        name,
        system_type: req.system_type,
        pipe_material: req.pipe_material,
        flash_steam_pct: round2(flash_steam_pct),
        flash_steam_kg_h: round2(flash_steam_kg_h),
        condensate_flow_lpm: round2(condensate_flow_lpm),
        condensate_velocity_m_s: round3(condensate_velocity_m_s),
        npsh_available_m: round2(npsh_available_m),
        npsh_margin_m: round2(npsh_margin_m),
        retention_min: round2(retention_min),
        velocity_compliant,
        npsh_compliant,
        retention_compliant,
        pump_capacity_compliant,
        condensate_system_compliant,
        locked: req.locked,
    })
}

// ============================================================================
// ST #345: Steam Distribution Piping & Trap Sizing (ASME B31.1 / Spirax Sarco)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SteamTrapType {
    #[serde(rename = "float_and_thermostatic")]
    FloatAndThermostatic,
    #[serde(rename = "inverted_bucket")]
    InvertedBucket,
    #[serde(rename = "thermodynamic_disc")]
    ThermodynamicDisc,
    #[serde(rename = "thermostatic_bellows")]
    ThermostaticBellows,
}

impl SteamTrapType {
    fn safety_factor(self) -> f64 {
        match self {
            Self::FloatAndThermostatic | Self::ThermodynamicDisc => 2.0,
            Self::ThermostaticBellows => 2.5,
            Self::InvertedBucket => 3.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SteamHeaderService {
    #[serde(rename = "saturated_main_header")]
    SaturatedMainHeader,
    #[serde(rename = "branch_equipment_runout")]
    BranchEquipmentRunout,
    #[serde(rename = "superheated_process")]
    SuperheatedProcess,
}

impl SteamHeaderService {
    fn max_velocity_m_s(self) -> f64 {
        match self {
            Self::SaturatedMainHeader => 35.0,
            Self::BranchEquipmentRunout => 25.0,
            Self::SuperheatedProcess => 50.0,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateSteamPipingTrapsRequest {
    pub name: String,
    pub trap_type: SteamTrapType,
    pub header_service: SteamHeaderService,
    pub steam_mass_flow_kg_h: f64,
    pub steam_density_kg_m3: f64,
    pub pipe_id_mm: f64,
    pub condensate_design_kg_h: f64,
    pub installed_trap_capacity_kg_h: f64,
    pub upstream_pressure_bar: f64,
    pub back_pressure_bar: f64,
    pub drip_leg_spacing_m: f64,
    pub pipe_length_m: f64,
    pub steam_temp_c: f64,
    pub ambient_temp_c: f64,
    #[serde(default)]
    pub locked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SteamPipingTrapsRecord {
    pub id: u32,
    pub name: String,
    pub trap_type: SteamTrapType,
    pub header_service: SteamHeaderService,
    pub steam_velocity_m_s: f64,
    pub max_velocity_m_s: f64,
    pub required_trap_capacity_kg_h: f64,
    pub diff_pressure_bar: f64,
    pub thermal_expansion_mm: f64,
    pub velocity_compliant: bool,
    pub trap_capacity_compliant: bool,
    pub diff_pressure_compliant: bool,
    pub drip_spacing_compliant: bool,
    pub asme_b31_1_compliant: bool,
    pub locked: bool,
}

pub fn compute_steam_piping_traps(id: u32, req: &CreateSteamPipingTrapsRequest) -> Result<SteamPipingTrapsRecord, (StatusCode, String)> {
    let name = validate_name(&req.name)?;
    check_range(req.steam_mass_flow_kg_h, 10.0, 500_000.0, "steam_mass_flow_kg_h")?;
    check_range(req.steam_density_kg_m3, 0.5, 60.0, "steam_density_kg_m3")?;
    check_range(req.pipe_id_mm, 15.0, 1200.0, "pipe_id_mm")?;
    check_range(req.condensate_design_kg_h, 1.0, 100_000.0, "condensate_design_kg_h")?;
    check_range(req.installed_trap_capacity_kg_h, 1.0, 400_000.0, "installed_trap_capacity_kg_h")?;
    check_range(req.upstream_pressure_bar, 0.5, 100.0, "upstream_pressure_bar")?;
    check_range(req.back_pressure_bar, 0.0, 80.0, "back_pressure_bar")?;
    check_range(req.drip_leg_spacing_m, 5.0, 200.0, "drip_leg_spacing_m")?;
    check_range(req.pipe_length_m, 1.0, 2000.0, "pipe_length_m")?;
    check_range(req.steam_temp_c, 100.0, 540.0, "steam_temp_c")?;
    check_range(req.ambient_temp_c, -40.0, 60.0, "ambient_temp_c")?;

    let vol_flow_m3_s = (req.steam_mass_flow_kg_h / 3600.0) / req.steam_density_kg_m3;
    let pipe_d_m = req.pipe_id_mm / 1000.0;
    let pipe_area_m2 = PI * pipe_d_m * pipe_d_m / 4.0;
    let steam_velocity_m_s = vol_flow_m3_s / pipe_area_m2;
    let max_velocity_m_s = req.header_service.max_velocity_m_s();

    let required_trap_capacity_kg_h = req.condensate_design_kg_h * req.trap_type.safety_factor();
    let diff_pressure_bar = req.upstream_pressure_bar - req.back_pressure_bar;

    // Carbon steel thermal expansion: alpha = 12e-6 / C
    let delta_t = (req.steam_temp_c - req.ambient_temp_c).max(0.0);
    let thermal_expansion_mm = req.pipe_length_m * 1000.0 * 12.0e-6 * delta_t;

    let velocity_compliant = steam_velocity_m_s <= max_velocity_m_s;
    let trap_capacity_compliant = req.installed_trap_capacity_kg_h >= required_trap_capacity_kg_h;
    let back_pressure_ok = match req.trap_type {
        SteamTrapType::ThermodynamicDisc => req.back_pressure_bar <= 0.80 * req.upstream_pressure_bar,
        _ => true,
    };
    let diff_pressure_compliant = diff_pressure_bar >= 0.35 && back_pressure_ok;
    let drip_spacing_compliant = req.drip_leg_spacing_m <= 45.0;
    let asme_b31_1_compliant = velocity_compliant && trap_capacity_compliant && diff_pressure_compliant && drip_spacing_compliant;

    Ok(SteamPipingTrapsRecord {
        id,
        name,
        trap_type: req.trap_type,
        header_service: req.header_service,
        steam_velocity_m_s: round2(steam_velocity_m_s),
        max_velocity_m_s,
        required_trap_capacity_kg_h: round2(required_trap_capacity_kg_h),
        diff_pressure_bar: round2(diff_pressure_bar),
        thermal_expansion_mm: round2(thermal_expansion_mm),
        velocity_compliant,
        trap_capacity_compliant,
        diff_pressure_compliant,
        drip_spacing_compliant,
        asme_b31_1_compliant,
        locked: req.locked,
    })
}

// ============================================================================
// Inner CRUD Operations (Canonical Lock Order: history.write() -> catalog.write())
// ============================================================================

pub fn list_steam_boiler_plants_inner(state: &StudioState) -> Vec<SteamBoilerPlantRecord> {
    state.catalog.read().unwrap_or_else(|e| e.into_inner()).steam_boiler_plants.clone()
}

pub fn create_steam_boiler_plant_inner(
    state: &StudioState,
    role: Role,
    req: CreateSteamBoilerPlantRequest,
) -> Result<SteamBoilerPlantRecord, (StatusCode, String)> {
    require_editor(role)?;
    let mut record = compute_steam_boiler_plant(0, &req)?;
    let mut hist = state.history.write().unwrap_or_else(|e| e.into_inner());
    let mut cat = state.catalog.write().unwrap_or_else(|e| e.into_inner());
    if cat.steam_boiler_plants.len() >= MAX_RECORDS {
        return Err((StatusCode::BAD_REQUEST, format!("steam_boiler_plants cap of {MAX_RECORDS} reached")));
    }
    record.id = next_id(&cat.steam_boiler_plants, |r| r.id)?;
    let before = cat.steam_boiler_plants.clone();
    cat.steam_boiler_plants.push(record.clone());
    let after = cat.steam_boiler_plants.clone();
    hist.push_undo(StudioCommand::SteamBoilerPlantsChanged { before, after });
    Ok(record)
}

pub fn delete_steam_boiler_plant_inner(state: &StudioState, role: Role, id: u32) -> Result<SteamBoilerPlantRecord, (StatusCode, String)> {
    require_editor(role)?;
    if id == 0 {
        return Err((StatusCode::BAD_REQUEST, "id must be positive".to_string()));
    }
    let mut hist = state.history.write().unwrap_or_else(|e| e.into_inner());
    let mut cat = state.catalog.write().unwrap_or_else(|e| e.into_inner());
    let idx = cat
        .steam_boiler_plants
        .iter()
        .position(|r| r.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("steam boiler plant {id} not found")))?;
    if cat.steam_boiler_plants[idx].locked {
        return Err((StatusCode::CONFLICT, format!("steam boiler plant {id} is locked")));
    }
    let before = cat.steam_boiler_plants.clone();
    let removed = cat.steam_boiler_plants.remove(idx);
    let after = cat.steam_boiler_plants.clone();
    hist.push_undo(StudioCommand::SteamBoilerPlantsChanged { before, after });
    Ok(removed)
}

pub fn list_condensate_returns_inner(state: &StudioState) -> Vec<CondensateReturnRecord> {
    state.catalog.read().unwrap_or_else(|e| e.into_inner()).condensate_returns.clone()
}

pub fn create_condensate_return_inner(
    state: &StudioState,
    role: Role,
    req: CreateCondensateReturnRequest,
) -> Result<CondensateReturnRecord, (StatusCode, String)> {
    require_editor(role)?;
    let mut record = compute_condensate_return(0, &req)?;
    let mut hist = state.history.write().unwrap_or_else(|e| e.into_inner());
    let mut cat = state.catalog.write().unwrap_or_else(|e| e.into_inner());
    if cat.condensate_returns.len() >= MAX_RECORDS {
        return Err((StatusCode::BAD_REQUEST, format!("condensate_returns cap of {MAX_RECORDS} reached")));
    }
    record.id = next_id(&cat.condensate_returns, |r| r.id)?;
    let before = cat.condensate_returns.clone();
    cat.condensate_returns.push(record.clone());
    let after = cat.condensate_returns.clone();
    hist.push_undo(StudioCommand::CondensateReturnsChanged { before, after });
    Ok(record)
}

pub fn delete_condensate_return_inner(state: &StudioState, role: Role, id: u32) -> Result<CondensateReturnRecord, (StatusCode, String)> {
    require_editor(role)?;
    if id == 0 {
        return Err((StatusCode::BAD_REQUEST, "id must be positive".to_string()));
    }
    let mut hist = state.history.write().unwrap_or_else(|e| e.into_inner());
    let mut cat = state.catalog.write().unwrap_or_else(|e| e.into_inner());
    let idx = cat
        .condensate_returns
        .iter()
        .position(|r| r.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("condensate return {id} not found")))?;
    if cat.condensate_returns[idx].locked {
        return Err((StatusCode::CONFLICT, format!("condensate return {id} is locked")));
    }
    let before = cat.condensate_returns.clone();
    let removed = cat.condensate_returns.remove(idx);
    let after = cat.condensate_returns.clone();
    hist.push_undo(StudioCommand::CondensateReturnsChanged { before, after });
    Ok(removed)
}

pub fn list_steam_piping_traps_inner(state: &StudioState) -> Vec<SteamPipingTrapsRecord> {
    state.catalog.read().unwrap_or_else(|e| e.into_inner()).steam_piping_traps.clone()
}

pub fn create_steam_piping_traps_inner(
    state: &StudioState,
    role: Role,
    req: CreateSteamPipingTrapsRequest,
) -> Result<SteamPipingTrapsRecord, (StatusCode, String)> {
    require_editor(role)?;
    let mut record = compute_steam_piping_traps(0, &req)?;
    let mut hist = state.history.write().unwrap_or_else(|e| e.into_inner());
    let mut cat = state.catalog.write().unwrap_or_else(|e| e.into_inner());
    if cat.steam_piping_traps.len() >= MAX_RECORDS {
        return Err((StatusCode::BAD_REQUEST, format!("steam_piping_traps cap of {MAX_RECORDS} reached")));
    }
    record.id = next_id(&cat.steam_piping_traps, |r| r.id)?;
    let before = cat.steam_piping_traps.clone();
    cat.steam_piping_traps.push(record.clone());
    let after = cat.steam_piping_traps.clone();
    hist.push_undo(StudioCommand::SteamPipingTrapsChanged { before, after });
    Ok(record)
}

pub fn delete_steam_piping_traps_inner(state: &StudioState, role: Role, id: u32) -> Result<SteamPipingTrapsRecord, (StatusCode, String)> {
    require_editor(role)?;
    if id == 0 {
        return Err((StatusCode::BAD_REQUEST, "id must be positive".to_string()));
    }
    let mut hist = state.history.write().unwrap_or_else(|e| e.into_inner());
    let mut cat = state.catalog.write().unwrap_or_else(|e| e.into_inner());
    let idx = cat
        .steam_piping_traps
        .iter()
        .position(|r| r.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("steam piping traps {id} not found")))?;
    if cat.steam_piping_traps[idx].locked {
        return Err((StatusCode::CONFLICT, format!("steam piping traps {id} is locked")));
    }
    let before = cat.steam_piping_traps.clone();
    let removed = cat.steam_piping_traps.remove(idx);
    let after = cat.steam_piping_traps.clone();
    hist.push_undo(StudioCommand::SteamPipingTrapsChanged { before, after });
    Ok(removed)
}

// ============================================================================
// REST Handlers
// ============================================================================

pub async fn api_list_steam_boiler_plants(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Vec<SteamBoilerPlantRecord>>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(list_steam_boiler_plants_inner(&state)))
}

pub async fn api_create_steam_boiler_plant(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateSteamBoilerPlantRequest>,
) -> Result<(StatusCode, Json<SteamBoilerPlantRecord>), (StatusCode, String)> {
    let (_principal, role) = require_studio_role_with_member_role(&state, &headers, Role::Editor)?;
    let rec = create_steam_boiler_plant_inner(&state, role, req)?;
    Ok((StatusCode::CREATED, Json(rec)))
}

pub async fn api_delete_steam_boiler_plant(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let (_principal, role) = require_studio_role_with_member_role(&state, &headers, Role::Editor)?;
    let removed = delete_steam_boiler_plant_inner(&state, role, id)?;
    Ok(Json(json!({ "deleted": removed })))
}

pub async fn api_list_condensate_returns(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Vec<CondensateReturnRecord>>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(list_condensate_returns_inner(&state)))
}

pub async fn api_create_condensate_return(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateCondensateReturnRequest>,
) -> Result<(StatusCode, Json<CondensateReturnRecord>), (StatusCode, String)> {
    let (_principal, role) = require_studio_role_with_member_role(&state, &headers, Role::Editor)?;
    let rec = create_condensate_return_inner(&state, role, req)?;
    Ok((StatusCode::CREATED, Json(rec)))
}

pub async fn api_delete_condensate_return(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let (_principal, role) = require_studio_role_with_member_role(&state, &headers, Role::Editor)?;
    let removed = delete_condensate_return_inner(&state, role, id)?;
    Ok(Json(json!({ "deleted": removed })))
}

pub async fn api_list_steam_piping_traps(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Vec<SteamPipingTrapsRecord>>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(list_steam_piping_traps_inner(&state)))
}

pub async fn api_create_steam_piping_traps(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateSteamPipingTrapsRequest>,
) -> Result<(StatusCode, Json<SteamPipingTrapsRecord>), (StatusCode, String)> {
    let (_principal, role) = require_studio_role_with_member_role(&state, &headers, Role::Editor)?;
    let rec = create_steam_piping_traps_inner(&state, role, req)?;
    Ok((StatusCode::CREATED, Json(rec)))
}

pub async fn api_delete_steam_piping_traps(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let (_principal, role) = require_studio_role_with_member_role(&state, &headers, Role::Editor)?;
    let removed = delete_steam_piping_traps_inner(&state, role, id)?;
    Ok(Json(json!({ "deleted": removed })))
}

// ============================================================================
// MCP Tool Dispatchers
// ============================================================================

pub fn mcp_manage_steam_boiler_plant(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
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
            Ok(json!({ "items": list_steam_boiler_plants_inner(state) }))
        }
        "create" => {
            let req: CreateSteamBoilerPlantRequest = serde_json::from_value(Value::Object(obj))
                .map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid create payload: {e}")))?;
            let rec = create_steam_boiler_plant_inner(state, role, req)?;
            Ok(json!(rec))
        }
        "delete" => {
            let id = parse_mcp_id(&Value::Object(obj))?;
            let removed = delete_steam_boiler_plant_inner(state, role, id)?;
            Ok(json!({ "deleted": removed }))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{other}' (expected list|create|delete)"))),
    }
}

pub fn mcp_manage_condensate_return(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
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
            Ok(json!({ "items": list_condensate_returns_inner(state) }))
        }
        "create" => {
            let req: CreateCondensateReturnRequest = serde_json::from_value(Value::Object(obj))
                .map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid create payload: {e}")))?;
            let rec = create_condensate_return_inner(state, role, req)?;
            Ok(json!(rec))
        }
        "delete" => {
            let id = parse_mcp_id(&Value::Object(obj))?;
            let removed = delete_condensate_return_inner(state, role, id)?;
            Ok(json!({ "deleted": removed }))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{other}' (expected list|create|delete)"))),
    }
}

pub fn mcp_manage_steam_piping_traps(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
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
            Ok(json!({ "items": list_steam_piping_traps_inner(state) }))
        }
        "create" => {
            let req: CreateSteamPipingTrapsRequest = serde_json::from_value(Value::Object(obj))
                .map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid create payload: {e}")))?;
            let rec = create_steam_piping_traps_inner(state, role, req)?;
            Ok(json!(rec))
        }
        "delete" => {
            let id = parse_mcp_id(&Value::Object(obj))?;
            let removed = delete_steam_piping_traps_inner(state, role, id)?;
            Ok(json!({ "deleted": removed }))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{other}' (expected list|create|delete)"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phase114_unit_nan_inf_sweep_asme_bpvc_npsh_and_b311_boundaries() {
        let base_sb = CreateSteamBoilerPlantRequest {
            name: "SB-Unit".to_string(),
            boiler_type: BoilerType::FiretubeScotchMarine,
            pressure_class: SteamPressureClass::MediumPressure100,
            boiler_count: 3,
            unit_capacity_kg_h: 2500.0,
            design_load_kg_h: 4500.0,
            thermal_efficiency: 0.84,
            feedwater_tds_ppm: 150.0,
            max_boiler_tds_ppm: 3000.0,
            relief_valve_capacity_kg_h: 2750.0,
            combustion_air_area_cm2: 20_000.0,
            locked: false,
        };
        let sb_rec = compute_steam_boiler_plant(1, &base_sb).unwrap();
        assert!(sb_rec.asme_bpvc_compliant);
        assert!((sb_rec.blowdown_pct - 5.26).abs() < 0.05);

        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let mut r = base_sb.clone();
            r.unit_capacity_kg_h = bad;
            assert!(compute_steam_boiler_plant(1, &r).is_err());
        }

        let base_cr = CreateCondensateReturnRequest {
            name: "CR-Unit".to_string(),
            system_type: CondensateSystemType::PressurizedDeaerator,
            pipe_material: ReturnPipeMaterial::Stainless316L,
            condensate_load_kg_h: 4000.0,
            supply_condensate_temp_c: 150.0,
            receiver_temp_c: 105.0,
            pipe_id_mm: 40.0,
            static_head_m: 3.0,
            friction_loss_m: 0.3,
            pump_npsh_required_m: 1.5,
            receiver_volume_l: 800.0,
            pump_capacity_lpm: 180.0,
            locked: false,
        };
        let cr_rec = compute_condensate_return(1, &base_cr).unwrap();
        assert!(cr_rec.condensate_system_compliant);
        assert!(cr_rec.retention_min >= 10.0);
        assert!(cr_rec.npsh_margin_m >= 0.6);

        for bad in [f64::NAN, f64::INFINITY] {
            let mut r = base_cr.clone();
            r.static_head_m = bad;
            assert!(compute_condensate_return(1, &r).is_err());
        }

        let mut base_st = CreateSteamPipingTrapsRequest {
            name: "ST-Unit".to_string(),
            trap_type: SteamTrapType::ThermodynamicDisc,
            header_service: SteamHeaderService::SaturatedMainHeader,
            steam_mass_flow_kg_h: 3500.0,
            steam_density_kg_m3: 4.12,
            pipe_id_mm: 102.3,
            condensate_design_kg_h: 450.0,
            installed_trap_capacity_kg_h: 1000.0,
            upstream_pressure_bar: 8.0,
            back_pressure_bar: 6.0,
            drip_leg_spacing_m: 40.0,
            pipe_length_m: 80.0,
            steam_temp_c: 170.0,
            ambient_temp_c: 20.0,
            locked: false,
        };
        let st_rec = compute_steam_piping_traps(1, &base_st).unwrap();
        assert!(st_rec.asme_b31_1_compliant);
        assert!((st_rec.thermal_expansion_mm - 144.0).abs() < 0.1);
        // Back pressure > 80% of upstream for thermodynamic disc fails
        base_st.back_pressure_bar = 6.8;
        assert!(!compute_steam_piping_traps(1, &base_st).unwrap().asme_b31_1_compliant);

        for bad in [f64::NAN, f64::INFINITY] {
            let mut r = base_st.clone();
            r.steam_density_kg_m3 = bad;
            assert!(compute_steam_piping_traps(1, &r).is_err());
        }
    }
}
