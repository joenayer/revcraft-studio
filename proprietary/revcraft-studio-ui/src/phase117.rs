//! Phase 117: VRF Heat Recovery, Ground-Source Heat Pump (GSHP) Borefield & Radiant Hydronic Slab / Chilled Beam Suite
//! (MCP tools #352-#354).
//!
//! - VRF #352: `revcraft_manage_vrf_heat_recovery` (`/api/studio/heat-pump-radiant/vrf-systems`)
//!   AHRI 1230 diversity ratio (50-130%), ASHRAE 15 / 34 refrigerant concentration limit (RCL for R-32 A2L,
//!   R-410A A1, R-454B A2L), piping length derate, and simultaneous cooling/heating SCHP COP.
//! - GSHP #353: `revcraft_manage_gshp_borefield` (`/api/studio/heat-pump-radiant/gshp-borefields`)
//!   IGSHPA / ASHRAE borefield thermal sizing across soil lithologies (granite bedrock, saturated sand/clay,
//!   dry silty loam), vertical single-U / double-U / helical energy piles, entering water temperatures (EWT),
//!   borehole spacing thermal interference, and annual load imbalance.
//! - RAD #354: `revcraft_manage_radiant_chilled_beam` (`/api/studio/heat-pump-radiant/radiant-beams`)
//!   ISO 11855 radiant slab (TABS) & EN 14240 active/passive chilled beam sizing with Magnus-Tetens
//!   condensation margin (>= 1.5 C above dew point in cooling mode), 3-regime C1 Hermite Darcy-Weisbach
//!   circuit pressure drop (<= 35 kPa), and pipe velocity cap (<= 1.2 m/s).

use std::f64::consts::PI;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{Role, StudioCommand, StudioState, require_studio_role, require_studio_role_with_member_role};

const MAX_RECORDS: usize = 512;
const RADIANT_PIPE_ROUGHNESS_MM: f64 = 0.007; // PEX-a / drawn copper smooth hydronic tubing

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

fn round4(v: f64) -> f64 {
    (v * 10000.0).round() / 10000.0
}

fn check_range(v: f64, lo: f64, hi: f64, field: &str) -> Result<(), (StatusCode, String)> {
    if !v.is_finite() || v < lo || v > hi {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must be finite and in [{lo}, {hi}]")));
    }
    Ok(())
}

fn validate_name(raw: &str) -> Result<String, (StatusCode, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 120 {
        return Err((StatusCode::BAD_REQUEST, "name must be 1..=120 non-blank characters".to_string()));
    }
    Ok(trimmed.to_string())
}

fn require_editor(role: Role) -> Result<(), (StatusCode, String)> {
    if matches!(role, Role::Viewer | Role::Reviewer) {
        return Err((StatusCode::FORBIDDEN, "Editor role or higher required".to_string()));
    }
    Ok(())
}

fn next_id<T>(items: &[T], get_id: impl Fn(&T) -> u32) -> Result<u32, (StatusCode, String)> {
    let max_id = items.iter().map(get_id).max().unwrap_or(0);
    max_id.checked_add(1).ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "record ID overflow".to_string()))
}

fn parse_mcp_id(args: &Value) -> Result<u32, (StatusCode, String)> {
    let obj = args.as_object().ok_or_else(|| (StatusCode::BAD_REQUEST, "arguments must be a JSON object".to_string()))?;
    if obj.len() != 1 || !obj.contains_key("id") {
        return Err((StatusCode::BAD_REQUEST, "delete requires only 'id' (no extra fields)".to_string()));
    }
    let id_u64 =
        obj.get("id").and_then(Value::as_u64).ok_or_else(|| (StatusCode::BAD_REQUEST, "id must be a positive integer".to_string()))?;
    let id = u32::try_from(id_u64).map_err(|_| (StatusCode::BAD_REQUEST, "id out of u32 range".to_string()))?;
    if id == 0 {
        return Err((StatusCode::BAD_REQUEST, "id must be >= 1".to_string()));
    }
    Ok(id)
}

/// 3-regime Darcy-Weisbach friction factor: laminar (`Re <= 2300`), C1 cubic Hermite transition
/// (`2300 < Re < 4000`), and Swamee-Jain turbulent (`Re >= 4000`).
fn darcy_friction_3_regime(re: f64, rel_roughness: f64) -> f64 {
    let re_safe = re.max(1.0);
    let swamee_jain = |r: f64| -> f64 {
        let term = (rel_roughness / 3.7) + (5.74 / r.powf(0.9));
        let denom = term.log10();
        0.25 / (denom * denom)
    };
    if re_safe <= 2300.0 {
        64.0 / re_safe
    } else if re_safe >= 4000.0 {
        swamee_jain(re_safe)
    } else {
        let f_lam = 64.0 / 2300.0;
        let df_lam = -64.0 / (2300.0 * 2300.0);
        let f_turb = swamee_jain(4000.0);
        let h = 1.0;
        let df_turb = (swamee_jain(4000.0 + h) - swamee_jain(4000.0 - h)) / (2.0 * h);
        let span = 4000.0 - 2300.0;
        let t = (re_safe - 2300.0) / span;
        let t2 = t * t;
        let t3 = t2 * t;
        let h00 = 2.0 * t3 - 3.0 * t2 + 1.0;
        let h10 = t3 - 2.0 * t2 + t;
        let h01 = -2.0 * t3 + 3.0 * t2;
        let h11 = t3 - t2;
        h00 * f_lam + h10 * span * df_lam + h01 * f_turb + h11 * span * df_turb
    }
}

/// Magnus-Tetens dew-point temperature (°C) from zone dry-bulb (°C) and relative humidity (%).
fn magnus_dew_point_c(temp_c: f64, rh_pct: f64) -> f64 {
    let alpha = (17.27 * temp_c) / (temp_c + 237.3) + (rh_pct / 100.0).ln();
    (237.3 * alpha) / (17.27 - alpha)
}

// ---------------------------------------------------------------------------
// VRF #352 — VRF Heat Recovery & Refrigerant Safety (AHRI 1230 / ASHRAE 15)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum VrfSystemType {
    #[serde(rename = "three_pipe_heat_recovery")]
    ThreePipeHeatRecovery,
    #[serde(rename = "two_pipe_heat_pump")]
    TwoPipeHeatPump,
    #[serde(rename = "water_source_vrf")]
    WaterSourceVrf,
}

impl VrfSystemType {
    fn min_cooling_ieer(self) -> f64 {
        match self {
            Self::WaterSourceVrf => 18.0,
            Self::ThreePipeHeatRecovery => 16.0,
            Self::TwoPipeHeatPump => 15.5,
        }
    }

    fn supports_heat_recovery(self) -> bool {
        matches!(self, Self::ThreePipeHeatRecovery | Self::WaterSourceVrf)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum VrfRefrigerant {
    #[serde(rename = "r32_a2l")]
    R32A2l,
    #[serde(rename = "r410a_a1")]
    R410aA1,
    #[serde(rename = "r454b_a2l")]
    R454bA2l,
}

impl VrfRefrigerant {
    /// ASHRAE 34 Refrigerant Concentration Limit (kg/m³).
    fn rcl_kg_m3(self) -> f64 {
        match self {
            Self::R32A2l => 0.036,
            Self::R410aA1 => 0.42,
            Self::R454bA2l => 0.046,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateVrfSystemRequest {
    pub name: String,
    pub system_type: VrfSystemType,
    pub refrigerant: VrfRefrigerant,
    pub outdoor_capacity_kw: f64,
    pub connected_indoor_kw: f64,
    pub cooling_ieer: f64,
    pub heating_cop: f64,
    pub simultaneous_recovery_pct: f64,
    pub refrigerant_charge_kg: f64,
    pub smallest_room_volume_m3: f64,
    pub max_piping_length_m: f64,
    #[serde(default)]
    pub locked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VrfSystemRecord {
    pub id: u32,
    pub name: String,
    pub system_type: VrfSystemType,
    pub refrigerant: VrfRefrigerant,
    pub outdoor_capacity_kw: f64,
    pub connected_indoor_kw: f64,
    pub cooling_ieer: f64,
    pub heating_cop: f64,
    pub simultaneous_recovery_pct: f64,
    pub refrigerant_charge_kg: f64,
    pub smallest_room_volume_m3: f64,
    pub max_piping_length_m: f64,
    pub locked: bool,
    pub diversity_ratio_pct: f64,
    pub refrigerant_conc_kg_m3: f64,
    pub rcl_limit_kg_m3: f64,
    pub piping_derate_factor: f64,
    pub effective_schp_cop: f64,
    pub ahri1230_ashrae15_compliant: bool,
}

pub fn compute_vrf_system(id: u32, req: CreateVrfSystemRequest) -> Result<VrfSystemRecord, (StatusCode, String)> {
    let name = validate_name(&req.name)?;
    check_range(req.outdoor_capacity_kw, 5.0, 500.0, "outdoor_capacity_kw")?;
    check_range(req.connected_indoor_kw, 5.0, 650.0, "connected_indoor_kw")?;
    check_range(req.cooling_ieer, 10.0, 40.0, "cooling_ieer")?;
    check_range(req.heating_cop, 2.0, 6.5, "heating_cop")?;
    check_range(req.simultaneous_recovery_pct, 0.0, 100.0, "simultaneous_recovery_pct")?;
    check_range(req.refrigerant_charge_kg, 1.0, 150.0, "refrigerant_charge_kg")?;
    check_range(req.smallest_room_volume_m3, 15.0, 5000.0, "smallest_room_volume_m3")?;
    check_range(req.max_piping_length_m, 5.0, 200.0, "max_piping_length_m")?;

    let diversity_ratio_pct = (req.connected_indoor_kw / req.outdoor_capacity_kw) * 100.0;
    let refrigerant_conc_kg_m3 = req.refrigerant_charge_kg / req.smallest_room_volume_m3;
    let rcl_limit_kg_m3 = req.refrigerant.rcl_kg_m3();
    let piping_derate_factor = (1.0 - 0.0012 * (req.max_piping_length_m - 15.0).max(0.0)).max(0.75);
    let recovery_bonus = if req.system_type.supports_heat_recovery() { 1.0 + 0.65 * (req.simultaneous_recovery_pct / 100.0) } else { 1.0 };
    let effective_schp_cop = req.heating_cop * recovery_bonus * piping_derate_factor;

    let ahri1230_ashrae15_compliant = (50.0..=130.0).contains(&diversity_ratio_pct)
        && refrigerant_conc_kg_m3 <= rcl_limit_kg_m3
        && req.cooling_ieer >= req.system_type.min_cooling_ieer()
        && req.heating_cop >= 2.8
        && req.max_piping_length_m <= 165.0;

    Ok(VrfSystemRecord {
        id,
        name,
        system_type: req.system_type,
        refrigerant: req.refrigerant,
        outdoor_capacity_kw: round2(req.outdoor_capacity_kw),
        connected_indoor_kw: round2(req.connected_indoor_kw),
        cooling_ieer: round2(req.cooling_ieer),
        heating_cop: round2(req.heating_cop),
        simultaneous_recovery_pct: round2(req.simultaneous_recovery_pct),
        refrigerant_charge_kg: round2(req.refrigerant_charge_kg),
        smallest_room_volume_m3: round2(req.smallest_room_volume_m3),
        max_piping_length_m: round2(req.max_piping_length_m),
        locked: req.locked,
        diversity_ratio_pct: round2(diversity_ratio_pct),
        refrigerant_conc_kg_m3: round4(refrigerant_conc_kg_m3),
        rcl_limit_kg_m3: round4(rcl_limit_kg_m3),
        piping_derate_factor: round3(piping_derate_factor),
        effective_schp_cop: round2(effective_schp_cop),
        ahri1230_ashrae15_compliant,
    })
}

// ---------------------------------------------------------------------------
// GSHP #353 — Ground-Source Heat Pump Borefield (IGSHPA / ASHRAE)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BoreholeConfig {
    #[serde(rename = "vertical_single_u")]
    VerticalSingleU,
    #[serde(rename = "vertical_double_u")]
    VerticalDoubleU,
    #[serde(rename = "energy_pile_helical")]
    EnergyPileHelical,
}

impl BoreholeConfig {
    fn heat_transfer_factor(self) -> f64 {
        match self {
            Self::VerticalSingleU => 0.95,
            Self::VerticalDoubleU => 1.08,
            Self::EnergyPileHelical => 0.85,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SoilLithology {
    #[serde(rename = "granite_bedrock")]
    GraniteBedrock,
    #[serde(rename = "saturated_sand_clay")]
    SaturatedSandClay,
    #[serde(rename = "dry_silty_loam")]
    DrySiltyLoam,
}

impl SoilLithology {
    /// Effective ground thermal conductivity k (W/(m·K)).
    fn thermal_conductivity_w_m_k(self) -> f64 {
        match self {
            Self::GraniteBedrock => 3.0,
            Self::SaturatedSandClay => 1.8,
            Self::DrySiltyLoam => 1.1,
        }
    }

    /// IGSHPA recommended maximum specific heat exchange rate (W/m).
    fn max_specific_exchange_w_m(self) -> f64 {
        match self {
            Self::GraniteBedrock => 75.0,
            Self::SaturatedSandClay => 55.0,
            Self::DrySiltyLoam => 35.0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateGshpBorefieldRequest {
    pub name: String,
    pub borehole_config: BoreholeConfig,
    pub soil_lithology: SoilLithology,
    pub borehole_count: u32,
    pub borehole_depth_m: f64,
    pub borehole_spacing_m: f64,
    pub peak_cooling_load_kw: f64,
    pub peak_heating_load_kw: f64,
    pub undisturbed_ground_temp_c: f64,
    pub loop_flow_l_s: f64,
    pub borehole_resistance_m_k_w: f64,
    #[serde(default)]
    pub locked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GshpBorefieldRecord {
    pub id: u32,
    pub name: String,
    pub borehole_config: BoreholeConfig,
    pub soil_lithology: SoilLithology,
    pub borehole_count: u32,
    pub borehole_depth_m: f64,
    pub borehole_spacing_m: f64,
    pub peak_cooling_load_kw: f64,
    pub peak_heating_load_kw: f64,
    pub undisturbed_ground_temp_c: f64,
    pub loop_flow_l_s: f64,
    pub borehole_resistance_m_k_w: f64,
    pub locked: bool,
    pub total_drilled_length_m: f64,
    pub specific_heat_exchange_w_m: f64,
    pub entering_water_temp_cool_c: f64,
    pub entering_water_temp_heat_c: f64,
    pub annual_load_imbalance_pct: f64,
    pub igshpa_ashrae_compliant: bool,
}

pub fn compute_gshp_borefield(id: u32, req: CreateGshpBorefieldRequest) -> Result<GshpBorefieldRecord, (StatusCode, String)> {
    let name = validate_name(&req.name)?;
    if req.borehole_count == 0 || req.borehole_count > 500 {
        return Err((StatusCode::BAD_REQUEST, "borehole_count must be in [1, 500]".to_string()));
    }
    check_range(req.borehole_depth_m, 30.0, 250.0, "borehole_depth_m")?;
    check_range(req.borehole_spacing_m, 4.0, 15.0, "borehole_spacing_m")?;
    check_range(req.peak_cooling_load_kw, 5.0, 5000.0, "peak_cooling_load_kw")?;
    check_range(req.peak_heating_load_kw, 5.0, 5000.0, "peak_heating_load_kw")?;
    check_range(req.undisturbed_ground_temp_c, 5.0, 25.0, "undisturbed_ground_temp_c")?;
    check_range(req.loop_flow_l_s, 0.5, 250.0, "loop_flow_l_s")?;
    check_range(req.borehole_resistance_m_k_w, 0.05, 0.35, "borehole_resistance_m_k_w")?;

    let total_drilled_length_m = f64::from(req.borehole_count) * req.borehole_depth_m;
    let peak_load_kw = req.peak_cooling_load_kw.max(req.peak_heating_load_kw);
    let specific_heat_exchange_w_m = (peak_load_kw * 1000.0) / total_drilled_length_m;

    let k_soil = req.soil_lithology.thermal_conductivity_w_m_k();
    let spacing_interference = if req.borehole_spacing_m < 5.5 { 1.0 + 0.22 * (5.5 - req.borehole_spacing_m) } else { 1.0 };
    let r_eff = (req.borehole_resistance_m_k_w / req.borehole_config.heat_transfer_factor()) + (0.28 / k_soil) * spacing_interference;

    let q_cool_w_m = (req.peak_cooling_load_kw * 1000.0) / total_drilled_length_m;
    let q_heat_w_m = (req.peak_heating_load_kw * 1000.0) / total_drilled_length_m;
    // 20% propylene glycol loop heat capacity (1025 kg/m³ * 3.95 kJ/(kg·K) = 4.04875 kJ/(L·K), matching RAD Glycol20pct)
    let loop_cap_kw_k = req.loop_flow_l_s * 4.04875;
    let dt_cool_c = req.peak_cooling_load_kw / loop_cap_kw_k;
    let dt_heat_c = req.peak_heating_load_kw / loop_cap_kw_k;

    let entering_water_temp_cool_c = req.undisturbed_ground_temp_c + (q_cool_w_m * r_eff) - 0.5 * dt_cool_c;
    let entering_water_temp_heat_c = req.undisturbed_ground_temp_c - (q_heat_w_m * r_eff) + 0.5 * dt_heat_c;
    let annual_load_imbalance_pct = ((req.peak_cooling_load_kw - req.peak_heating_load_kw).abs() / peak_load_kw) * 100.0;

    let igshpa_ashrae_compliant = specific_heat_exchange_w_m <= req.soil_lithology.max_specific_exchange_w_m()
        && dt_cool_c <= 10.0
        && dt_heat_c <= 10.0
        && entering_water_temp_cool_c >= req.undisturbed_ground_temp_c
        && entering_water_temp_cool_c <= 35.0
        && entering_water_temp_heat_c <= req.undisturbed_ground_temp_c
        && entering_water_temp_heat_c >= -2.0
        && req.borehole_spacing_m >= 5.0
        && annual_load_imbalance_pct <= 45.0;

    Ok(GshpBorefieldRecord {
        id,
        name,
        borehole_config: req.borehole_config,
        soil_lithology: req.soil_lithology,
        borehole_count: req.borehole_count,
        borehole_depth_m: round2(req.borehole_depth_m),
        borehole_spacing_m: round2(req.borehole_spacing_m),
        peak_cooling_load_kw: round2(req.peak_cooling_load_kw),
        peak_heating_load_kw: round2(req.peak_heating_load_kw),
        undisturbed_ground_temp_c: round2(req.undisturbed_ground_temp_c),
        loop_flow_l_s: round2(req.loop_flow_l_s),
        borehole_resistance_m_k_w: round3(req.borehole_resistance_m_k_w),
        locked: req.locked,
        total_drilled_length_m: round2(total_drilled_length_m),
        specific_heat_exchange_w_m: round2(specific_heat_exchange_w_m),
        entering_water_temp_cool_c: round2(entering_water_temp_cool_c),
        entering_water_temp_heat_c: round2(entering_water_temp_heat_c),
        annual_load_imbalance_pct: round2(annual_load_imbalance_pct),
        igshpa_ashrae_compliant,
    })
}

// ---------------------------------------------------------------------------
// RAD #354 — Radiant Hydronic Slab (TABS) & Chilled Beam (ISO 11855 / EN 14240)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TerminalSystemType {
    #[serde(rename = "tabs_radiant_slab")]
    TabsRadiantSlab,
    #[serde(rename = "active_chilled_beam")]
    ActiveChilledBeam,
    #[serde(rename = "passive_chilled_beam")]
    PassiveChilledBeam,
}

impl TerminalSystemType {
    fn max_specific_flux_w_m2(self) -> f64 {
        match self {
            Self::TabsRadiantSlab => 100.0,
            Self::ActiveChilledBeam => 250.0,
            Self::PassiveChilledBeam => 140.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FluidLoopType {
    #[serde(rename = "chilled_water_ht")]
    ChilledWaterHt,
    #[serde(rename = "glycol_20pct")]
    Glycol20pct,
    #[serde(rename = "heating_water_lt")]
    HeatingWaterLt,
}

impl FluidLoopType {
    /// Returns `(density_kg_m3, cp_kj_kg_k, kinematic_viscosity_m2_s, is_cooling_mode)`.
    fn properties(self) -> (f64, f64, f64, bool) {
        match self {
            Self::ChilledWaterHt => (999.0, 4.186, 1.14e-6, true),
            Self::Glycol20pct => (1025.0, 3.95, 2.20e-6, true),
            Self::HeatingWaterLt => (993.0, 4.18, 0.68e-6, false),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateRadiantBeamRequest {
    pub name: String,
    pub terminal_type: TerminalSystemType,
    pub fluid_type: FluidLoopType,
    pub zone_area_m2: f64,
    pub water_supply_temp_c: f64,
    pub water_return_temp_c: f64,
    pub zone_air_temp_c: f64,
    pub zone_rh_pct: f64,
    pub loop_flow_l_s: f64,
    pub pipe_id_mm: f64,
    pub circuit_length_m: f64,
    #[serde(default)]
    pub locked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RadiantBeamRecord {
    pub id: u32,
    pub name: String,
    pub terminal_type: TerminalSystemType,
    pub fluid_type: FluidLoopType,
    pub zone_area_m2: f64,
    pub water_supply_temp_c: f64,
    pub water_return_temp_c: f64,
    pub zone_air_temp_c: f64,
    pub zone_rh_pct: f64,
    pub loop_flow_l_s: f64,
    pub pipe_id_mm: f64,
    pub circuit_length_m: f64,
    pub locked: bool,
    pub zone_dew_point_c: f64,
    pub condensation_margin_c: f64,
    pub hydronic_capacity_kw: f64,
    pub specific_flux_w_m2: f64,
    pub pipe_velocity_m_s: f64,
    pub circuit_dp_kpa: f64,
    pub iso11855_en14240_compliant: bool,
}

pub fn compute_radiant_beam(id: u32, req: CreateRadiantBeamRequest) -> Result<RadiantBeamRecord, (StatusCode, String)> {
    let name = validate_name(&req.name)?;
    check_range(req.zone_area_m2, 10.0, 5000.0, "zone_area_m2")?;
    check_range(req.water_supply_temp_c, 12.0, 45.0, "water_supply_temp_c")?;
    check_range(req.water_return_temp_c, 14.0, 48.0, "water_return_temp_c")?;
    check_range(req.zone_air_temp_c, 18.0, 28.0, "zone_air_temp_c")?;
    check_range(req.zone_rh_pct, 20.0, 75.0, "zone_rh_pct")?;
    check_range(req.loop_flow_l_s, 0.05, 50.0, "loop_flow_l_s")?;
    check_range(req.pipe_id_mm, 10.0, 100.0, "pipe_id_mm")?;
    check_range(req.circuit_length_m, 10.0, 180.0, "circuit_length_m")?;

    let (rho, cp, nu, is_cooling) = req.fluid_type.properties();
    if is_cooling && req.water_return_temp_c <= req.water_supply_temp_c {
        return Err((StatusCode::BAD_REQUEST, "cooling fluid loop requires water_return_temp_c > water_supply_temp_c".to_string()));
    }
    if !is_cooling && req.water_supply_temp_c <= req.water_return_temp_c {
        return Err((StatusCode::BAD_REQUEST, "heating fluid loop requires water_supply_temp_c > water_return_temp_c".to_string()));
    }
    let zone_dew_point_c = magnus_dew_point_c(req.zone_air_temp_c, req.zone_rh_pct);
    let condensation_margin_c = req.water_supply_temp_c - zone_dew_point_c;
    let delta_t_c =
        if is_cooling { req.water_return_temp_c - req.water_supply_temp_c } else { req.water_supply_temp_c - req.water_return_temp_c };
    let q_m3_s = req.loop_flow_l_s / 1000.0;
    let hydronic_capacity_kw = q_m3_s * rho * cp * delta_t_c;
    let specific_flux_w_m2 = (hydronic_capacity_kw * 1000.0) / req.zone_area_m2;

    let pipe_id_m = req.pipe_id_mm / 1000.0;
    let pipe_area_m2 = PI * (pipe_id_m * 0.5).powi(2);
    let pipe_velocity_m_s = q_m3_s / pipe_area_m2;
    let re = (pipe_velocity_m_s * pipe_id_m) / nu;
    let f = darcy_friction_3_regime(re, RADIANT_PIPE_ROUGHNESS_MM / req.pipe_id_mm);
    let circuit_dp_kpa = (f * (req.circuit_length_m / pipe_id_m) * 0.5 * rho * pipe_velocity_m_s * pipe_velocity_m_s) / 1000.0;

    let condensation_ok = !is_cooling || condensation_margin_c >= 1.5;
    let iso11855_en14240_compliant = condensation_ok
        && pipe_velocity_m_s <= 1.2
        && circuit_dp_kpa <= 35.0
        && specific_flux_w_m2 <= req.terminal_type.max_specific_flux_w_m2()
        && delta_t_c >= 1.0;

    Ok(RadiantBeamRecord {
        id,
        name,
        terminal_type: req.terminal_type,
        fluid_type: req.fluid_type,
        zone_area_m2: round2(req.zone_area_m2),
        water_supply_temp_c: round2(req.water_supply_temp_c),
        water_return_temp_c: round2(req.water_return_temp_c),
        zone_air_temp_c: round2(req.zone_air_temp_c),
        zone_rh_pct: round2(req.zone_rh_pct),
        loop_flow_l_s: round3(req.loop_flow_l_s),
        pipe_id_mm: round2(req.pipe_id_mm),
        circuit_length_m: round2(req.circuit_length_m),
        locked: req.locked,
        zone_dew_point_c: round2(zone_dew_point_c),
        condensation_margin_c: round2(condensation_margin_c),
        hydronic_capacity_kw: round2(hydronic_capacity_kw),
        specific_flux_w_m2: round2(specific_flux_w_m2),
        pipe_velocity_m_s: round3(pipe_velocity_m_s),
        circuit_dp_kpa: round2(circuit_dp_kpa),
        iso11855_en14240_compliant,
    })
}

// ---------------------------------------------------------------------------
// State Operations (Canonical lock order: state.history.write -> state.catalog.write)
// ---------------------------------------------------------------------------

pub(crate) fn list_vrf_systems_inner(state: &StudioState) -> Result<Vec<VrfSystemRecord>, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    Ok(cat.vrf_heat_recovery_systems.clone())
}

pub(crate) fn create_vrf_system_inner(
    state: &StudioState,
    role: Role,
    req: CreateVrfSystemRequest,
) -> Result<VrfSystemRecord, (StatusCode, String)> {
    require_editor(role)?;
    let mut record = compute_vrf_system(0, req)?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    if cat.vrf_heat_recovery_systems.len() >= MAX_RECORDS {
        return Err((StatusCode::BAD_REQUEST, format!("VRF system catalog cap ({MAX_RECORDS}) reached")));
    }
    record.id = next_id(&cat.vrf_heat_recovery_systems, |r| r.id)?;
    let before = cat.vrf_heat_recovery_systems.clone();
    cat.vrf_heat_recovery_systems.push(record.clone());
    let after = cat.vrf_heat_recovery_systems.clone();
    hist.push_undo(StudioCommand::VrfHeatRecoverySystemsChanged { before, after });
    Ok(record)
}

pub(crate) fn delete_vrf_system_inner(state: &StudioState, role: Role, id: u32) -> Result<VrfSystemRecord, (StatusCode, String)> {
    require_editor(role)?;
    if id == 0 {
        return Err((StatusCode::BAD_REQUEST, "id must be >= 1".to_string()));
    }
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let idx = cat
        .vrf_heat_recovery_systems
        .iter()
        .position(|r| r.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("VRF system #{id} not found")))?;
    if cat.vrf_heat_recovery_systems[idx].locked {
        return Err((StatusCode::CONFLICT, format!("VRF system #{id} is locked")));
    }
    let before = cat.vrf_heat_recovery_systems.clone();
    let removed = cat.vrf_heat_recovery_systems.remove(idx);
    let after = cat.vrf_heat_recovery_systems.clone();
    hist.push_undo(StudioCommand::VrfHeatRecoverySystemsChanged { before, after });
    Ok(removed)
}

pub(crate) fn list_gshp_borefields_inner(state: &StudioState) -> Result<Vec<GshpBorefieldRecord>, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    Ok(cat.gshp_borefields.clone())
}

pub(crate) fn create_gshp_borefield_inner(
    state: &StudioState,
    role: Role,
    req: CreateGshpBorefieldRequest,
) -> Result<GshpBorefieldRecord, (StatusCode, String)> {
    require_editor(role)?;
    let mut record = compute_gshp_borefield(0, req)?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    if cat.gshp_borefields.len() >= MAX_RECORDS {
        return Err((StatusCode::BAD_REQUEST, format!("GSHP borefield catalog cap ({MAX_RECORDS}) reached")));
    }
    record.id = next_id(&cat.gshp_borefields, |r| r.id)?;
    let before = cat.gshp_borefields.clone();
    cat.gshp_borefields.push(record.clone());
    let after = cat.gshp_borefields.clone();
    hist.push_undo(StudioCommand::GshpBorefieldsChanged { before, after });
    Ok(record)
}

pub(crate) fn delete_gshp_borefield_inner(state: &StudioState, role: Role, id: u32) -> Result<GshpBorefieldRecord, (StatusCode, String)> {
    require_editor(role)?;
    if id == 0 {
        return Err((StatusCode::BAD_REQUEST, "id must be >= 1".to_string()));
    }
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let idx = cat
        .gshp_borefields
        .iter()
        .position(|r| r.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("GSHP borefield #{id} not found")))?;
    if cat.gshp_borefields[idx].locked {
        return Err((StatusCode::CONFLICT, format!("GSHP borefield #{id} is locked")));
    }
    let before = cat.gshp_borefields.clone();
    let removed = cat.gshp_borefields.remove(idx);
    let after = cat.gshp_borefields.clone();
    hist.push_undo(StudioCommand::GshpBorefieldsChanged { before, after });
    Ok(removed)
}

pub(crate) fn list_radiant_beams_inner(state: &StudioState) -> Result<Vec<RadiantBeamRecord>, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    Ok(cat.radiant_chilled_beams.clone())
}

pub(crate) fn create_radiant_beam_inner(
    state: &StudioState,
    role: Role,
    req: CreateRadiantBeamRequest,
) -> Result<RadiantBeamRecord, (StatusCode, String)> {
    require_editor(role)?;
    let mut record = compute_radiant_beam(0, req)?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    if cat.radiant_chilled_beams.len() >= MAX_RECORDS {
        return Err((StatusCode::BAD_REQUEST, format!("Radiant chilled beam catalog cap ({MAX_RECORDS}) reached")));
    }
    record.id = next_id(&cat.radiant_chilled_beams, |r| r.id)?;
    let before = cat.radiant_chilled_beams.clone();
    cat.radiant_chilled_beams.push(record.clone());
    let after = cat.radiant_chilled_beams.clone();
    hist.push_undo(StudioCommand::RadiantChilledBeamsChanged { before, after });
    Ok(record)
}

pub(crate) fn delete_radiant_beam_inner(state: &StudioState, role: Role, id: u32) -> Result<RadiantBeamRecord, (StatusCode, String)> {
    require_editor(role)?;
    if id == 0 {
        return Err((StatusCode::BAD_REQUEST, "id must be >= 1".to_string()));
    }
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let idx = cat
        .radiant_chilled_beams
        .iter()
        .position(|r| r.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("Radiant chilled beam #{id} not found")))?;
    if cat.radiant_chilled_beams[idx].locked {
        return Err((StatusCode::CONFLICT, format!("Radiant chilled beam #{id} is locked")));
    }
    let before = cat.radiant_chilled_beams.clone();
    let removed = cat.radiant_chilled_beams.remove(idx);
    let after = cat.radiant_chilled_beams.clone();
    hist.push_undo(StudioCommand::RadiantChilledBeamsChanged { before, after });
    Ok(removed)
}

// ---------------------------------------------------------------------------
// Axum REST Handlers
// ---------------------------------------------------------------------------

pub(crate) async fn api_list_vrf_systems(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Vec<VrfSystemRecord>>, (StatusCode, String)> {
    require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(list_vrf_systems_inner(&state)?))
}

pub(crate) async fn api_create_vrf_system(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateVrfSystemRequest>,
) -> Result<(StatusCode, Json<VrfSystemRecord>), (StatusCode, String)> {
    let (_, role) = require_studio_role_with_member_role(&state, &headers, Role::Editor)?;
    let rec = create_vrf_system_inner(&state, role, req)?;
    Ok((StatusCode::CREATED, Json(rec)))
}

pub(crate) async fn api_delete_vrf_system(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let (_, role) = require_studio_role_with_member_role(&state, &headers, Role::Editor)?;
    let removed = delete_vrf_system_inner(&state, role, id)?;
    Ok(Json(json!({ "deleted": removed })))
}

pub(crate) async fn api_list_gshp_borefields(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Vec<GshpBorefieldRecord>>, (StatusCode, String)> {
    require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(list_gshp_borefields_inner(&state)?))
}

pub(crate) async fn api_create_gshp_borefield(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateGshpBorefieldRequest>,
) -> Result<(StatusCode, Json<GshpBorefieldRecord>), (StatusCode, String)> {
    let (_, role) = require_studio_role_with_member_role(&state, &headers, Role::Editor)?;
    let rec = create_gshp_borefield_inner(&state, role, req)?;
    Ok((StatusCode::CREATED, Json(rec)))
}

pub(crate) async fn api_delete_gshp_borefield(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let (_, role) = require_studio_role_with_member_role(&state, &headers, Role::Editor)?;
    let removed = delete_gshp_borefield_inner(&state, role, id)?;
    Ok(Json(json!({ "deleted": removed })))
}

pub(crate) async fn api_list_radiant_beams(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Vec<RadiantBeamRecord>>, (StatusCode, String)> {
    require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(list_radiant_beams_inner(&state)?))
}

pub(crate) async fn api_create_radiant_beam(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateRadiantBeamRequest>,
) -> Result<(StatusCode, Json<RadiantBeamRecord>), (StatusCode, String)> {
    let (_, role) = require_studio_role_with_member_role(&state, &headers, Role::Editor)?;
    let rec = create_radiant_beam_inner(&state, role, req)?;
    Ok((StatusCode::CREATED, Json(rec)))
}

pub(crate) async fn api_delete_radiant_beam(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let (_, role) = require_studio_role_with_member_role(&state, &headers, Role::Editor)?;
    let removed = delete_radiant_beam_inner(&state, role, id)?;
    Ok(Json(json!({ "deleted": removed })))
}

// ---------------------------------------------------------------------------
// MCP 2025-03-26 Tool Dispatchers
// ---------------------------------------------------------------------------

fn extract_action_and_rest(args: Value) -> Result<(String, Value), (StatusCode, String)> {
    let mut obj = match args {
        Value::Object(m) => m,
        _ => return Err((StatusCode::BAD_REQUEST, "arguments must be a JSON object".to_string())),
    };
    let action = obj
        .remove("action")
        .and_then(|v| v.as_str().map(str::to_string))
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "missing string 'action' (list|create|delete)".to_string()))?;
    Ok((action, Value::Object(obj)))
}

fn ensure_empty_args(rest: &Value) -> Result<(), (StatusCode, String)> {
    let is_empty = rest.as_object().is_some_and(serde_json::Map::is_empty);
    if !is_empty {
        return Err((StatusCode::BAD_REQUEST, "list accepts no extra arguments".to_string()));
    }
    Ok(())
}

pub(crate) fn mcp_manage_vrf_heat_recovery(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let (action, rest) = extract_action_and_rest(args)?;
    match action.as_str() {
        "list" => {
            ensure_empty_args(&rest)?;
            let items = list_vrf_systems_inner(state)?;
            Ok(json!({ "items": items, "count": items.len() }))
        }
        "create" => {
            let req: CreateVrfSystemRequest =
                serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid VRF payload: {e}")))?;
            let rec = create_vrf_system_inner(state, role, req)?;
            serde_json::to_value(rec).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        }
        "delete" => {
            let id = parse_mcp_id(&rest)?;
            let removed = delete_vrf_system_inner(state, role, id)?;
            Ok(json!({ "deleted": removed }))
        }
        _ => Err((StatusCode::BAD_REQUEST, format!("unknown action '{action}'"))),
    }
}

pub(crate) fn mcp_manage_gshp_borefield(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let (action, rest) = extract_action_and_rest(args)?;
    match action.as_str() {
        "list" => {
            ensure_empty_args(&rest)?;
            let items = list_gshp_borefields_inner(state)?;
            Ok(json!({ "items": items, "count": items.len() }))
        }
        "create" => {
            let req: CreateGshpBorefieldRequest =
                serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid GSHP payload: {e}")))?;
            let rec = create_gshp_borefield_inner(state, role, req)?;
            serde_json::to_value(rec).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        }
        "delete" => {
            let id = parse_mcp_id(&rest)?;
            let removed = delete_gshp_borefield_inner(state, role, id)?;
            Ok(json!({ "deleted": removed }))
        }
        _ => Err((StatusCode::BAD_REQUEST, format!("unknown action '{action}'"))),
    }
}

pub(crate) fn mcp_manage_radiant_chilled_beam(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let (action, rest) = extract_action_and_rest(args)?;
    match action.as_str() {
        "list" => {
            ensure_empty_args(&rest)?;
            let items = list_radiant_beams_inner(state)?;
            Ok(json!({ "items": items, "count": items.len() }))
        }
        "create" => {
            let req: CreateRadiantBeamRequest =
                serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid radiant beam payload: {e}")))?;
            let rec = create_radiant_beam_inner(state, role, req)?;
            serde_json::to_value(rec).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        }
        "delete" => {
            let id = parse_mcp_id(&rest)?;
            let removed = delete_radiant_beam_inner(state, role, id)?;
            Ok(json!({ "deleted": removed }))
        }
        _ => Err((StatusCode::BAD_REQUEST, format!("unknown action '{action}'"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phase117_unit_full_nan_inf_sweep_darcy_continuity_and_dew_point() {
        // 3-regime Darcy-Weisbach boundary continuity at Re = 2300 and Re = 4000
        let rr = 0.0003;
        let f_lam_lo = darcy_friction_3_regime(2299.9, rr);
        let f_lam_hi = darcy_friction_3_regime(2300.1, rr);
        assert!((f_lam_lo - f_lam_hi).abs() < 1e-4, "discontinuity at Re=2300: {f_lam_lo} vs {f_lam_hi}");
        let f_turb_lo = darcy_friction_3_regime(3999.9, rr);
        let f_turb_hi = darcy_friction_3_regime(4000.1, rr);
        assert!((f_turb_lo - f_turb_hi).abs() < 1e-4, "discontinuity at Re=4000: {f_turb_lo} vs {f_turb_hi}");

        // Magnus-Tetens dew-point sanity: 24 C, 48% RH -> Td ~ 12.28 C
        let td = magnus_dew_point_c(24.0, 48.0);
        assert!((td - 12.28).abs() < 0.25, "unexpected dew point: {td}");

        // Full NaN / +Inf / -Inf sweep across VRF, GSHP, and RAD
        let base_vrf = CreateVrfSystemRequest {
            name: "VRF-Unit".to_string(),
            system_type: VrfSystemType::ThreePipeHeatRecovery,
            refrigerant: VrfRefrigerant::R410aA1,
            outdoor_capacity_kw: 70.0,
            connected_indoor_kw: 80.0,
            cooling_ieer: 22.5,
            heating_cop: 3.8,
            simultaneous_recovery_pct: 45.0,
            refrigerant_charge_kg: 18.0,
            smallest_room_volume_m3: 85.0,
            max_piping_length_m: 95.0,
            locked: false,
        };
        assert!(compute_vrf_system(1, base_vrf.clone()).unwrap().ahri1230_ashrae15_compliant);
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            for idx in 0..8 {
                let mut r = base_vrf.clone();
                match idx {
                    0 => r.outdoor_capacity_kw = bad,
                    1 => r.connected_indoor_kw = bad,
                    2 => r.cooling_ieer = bad,
                    3 => r.heating_cop = bad,
                    4 => r.simultaneous_recovery_pct = bad,
                    5 => r.refrigerant_charge_kg = bad,
                    6 => r.smallest_room_volume_m3 = bad,
                    _ => r.max_piping_length_m = bad,
                }
                assert!(compute_vrf_system(1, r).is_err());
            }
        }

        let base_gshp = CreateGshpBorefieldRequest {
            name: "GSHP-Unit".to_string(),
            borehole_config: BoreholeConfig::VerticalDoubleU,
            soil_lithology: SoilLithology::GraniteBedrock,
            borehole_count: 24,
            borehole_depth_m: 120.0,
            borehole_spacing_m: 6.5,
            peak_cooling_load_kw: 140.0,
            peak_heating_load_kw: 125.0,
            undisturbed_ground_temp_c: 13.5,
            loop_flow_l_s: 9.5,
            borehole_resistance_m_k_w: 0.11,
            locked: false,
        };
        assert!(compute_gshp_borefield(1, base_gshp.clone()).unwrap().igshpa_ashrae_compliant);
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            for idx in 0..7 {
                let mut r = base_gshp.clone();
                match idx {
                    0 => r.borehole_depth_m = bad,
                    1 => r.borehole_spacing_m = bad,
                    2 => r.peak_cooling_load_kw = bad,
                    3 => r.peak_heating_load_kw = bad,
                    4 => r.undisturbed_ground_temp_c = bad,
                    5 => r.loop_flow_l_s = bad,
                    _ => r.borehole_resistance_m_k_w = bad,
                }
                assert!(compute_gshp_borefield(1, r).is_err());
            }
        }

        let base_rad = CreateRadiantBeamRequest {
            name: "RAD-Unit".to_string(),
            terminal_type: TerminalSystemType::TabsRadiantSlab,
            fluid_type: FluidLoopType::ChilledWaterHt,
            zone_area_m2: 120.0,
            water_supply_temp_c: 16.5,
            water_return_temp_c: 19.5,
            zone_air_temp_c: 24.0,
            zone_rh_pct: 48.0,
            loop_flow_l_s: 0.45,
            pipe_id_mm: 26.0,
            circuit_length_m: 85.0,
            locked: false,
        };
        assert!(compute_radiant_beam(1, base_rad.clone()).unwrap().iso11855_en14240_compliant);
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            for idx in 0..8 {
                let mut r = base_rad.clone();
                match idx {
                    0 => r.zone_area_m2 = bad,
                    1 => r.water_supply_temp_c = bad,
                    2 => r.water_return_temp_c = bad,
                    3 => r.zone_air_temp_c = bad,
                    4 => r.zone_rh_pct = bad,
                    5 => r.loop_flow_l_s = bad,
                    6 => r.pipe_id_mm = bad,
                    _ => r.circuit_length_m = bad,
                }
                assert!(compute_radiant_beam(1, r).is_err());
            }
        }

        // Round 2 P1 #1 regression: GSHP low-flow / high-load EWT sign inversion must fail compliance
        let mut bad_gshp_dt = base_gshp.clone();
        bad_gshp_dt.borehole_count = 500;
        bad_gshp_dt.borehole_depth_m = 250.0;
        bad_gshp_dt.peak_cooling_load_kw = 5000.0;
        bad_gshp_dt.peak_heating_load_kw = 5000.0;
        bad_gshp_dt.loop_flow_l_s = 0.5;
        let bad_gshp_rec = compute_gshp_borefield(2, bad_gshp_dt).unwrap();
        assert!(!bad_gshp_rec.igshpa_ashrae_compliant, "unphysical GSHP dT / EWT inversion must not be compliant");

        // GSHP boundary non-compliance: spacing < 5.0 m and imbalance > 45%
        let mut bad_gshp_spacing = base_gshp.clone();
        bad_gshp_spacing.borehole_spacing_m = 4.5;
        assert!(!compute_gshp_borefield(3, bad_gshp_spacing).unwrap().igshpa_ashrae_compliant);
        let mut bad_gshp_imb = base_gshp.clone();
        bad_gshp_imb.peak_heating_load_kw = 40.0;
        assert!(!compute_gshp_borefield(4, bad_gshp_imb).unwrap().igshpa_ashrae_compliant);

        // Round 2 P1 #2 regression: RAD reversed supply/return temperatures must return 400
        let mut bad_rad_cool = base_rad.clone();
        bad_rad_cool.water_supply_temp_c = 45.0;
        bad_rad_cool.water_return_temp_c = 14.0;
        assert_eq!(compute_radiant_beam(2, bad_rad_cool).unwrap_err().0, StatusCode::BAD_REQUEST);

        let mut bad_rad_heat = base_rad.clone();
        bad_rad_heat.fluid_type = FluidLoopType::HeatingWaterLt;
        bad_rad_heat.water_supply_temp_c = 12.0;
        bad_rad_heat.water_return_temp_c = 48.0;
        assert_eq!(compute_radiant_beam(3, bad_rad_heat).unwrap_err().0, StatusCode::BAD_REQUEST);

        // RAD valid heating loop and condensation margin failure
        let mut ok_rad_heat = base_rad.clone();
        ok_rad_heat.fluid_type = FluidLoopType::HeatingWaterLt;
        ok_rad_heat.water_supply_temp_c = 36.0;
        ok_rad_heat.water_return_temp_c = 32.0;
        assert!(compute_radiant_beam(4, ok_rad_heat).unwrap().iso11855_en14240_compliant);

        let mut bad_rad_dew = base_rad.clone();
        bad_rad_dew.water_supply_temp_c = 12.5;
        bad_rad_dew.water_return_temp_c = 15.5;
        assert!(!compute_radiant_beam(5, bad_rad_dew).unwrap().iso11855_en14240_compliant);

        // VRF boundary non-compliance: diversity > 130% and R-32 A2L RCL violation
        let mut bad_vrf_div = base_vrf.clone();
        bad_vrf_div.connected_indoor_kw = 100.0;
        assert!(!compute_vrf_system(2, bad_vrf_div).unwrap().ahri1230_ashrae15_compliant);

        let mut bad_vrf_rcl = base_vrf.clone();
        bad_vrf_rcl.refrigerant = VrfRefrigerant::R32A2l;
        bad_vrf_rcl.refrigerant_charge_kg = 25.0;
        bad_vrf_rcl.smallest_room_volume_m3 = 20.0;
        assert!(!compute_vrf_system(3, bad_vrf_rcl).unwrap().ahri1230_ashrae15_compliant);
    }
}
