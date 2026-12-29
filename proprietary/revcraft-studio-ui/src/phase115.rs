//! Phase 115: Chilled Water Central Plant, Cooling Towers & Hydronic Pumping / Distribution Suite
//! (345 -> 348 MCP tools):
//! - CW #346: `revcraft_manage_chilled_water_plant` (`/api/studio/chiller-plant/chillers`)
//!   — AHRI 550/590 & ASHRAE 90.1 Table 6.8.1-3 chiller efficiency (full-load kW/RT, IPLV), N+1 firm
//!   capacity, Low-Delta-T prevention (>= 5.5 C), condenser heat rejection, and ASHRAE 15 machinery
//!   room emergency ventilation.
//! - CT #347: `revcraft_manage_cooling_tower_system` (`/api/studio/chiller-plant/cooling-towers`)
//!   — CTI STD-201 range/approach thermal sizing, evaporation/drift/blowdown makeup balance at Cycles
//!   of Concentration, ASHRAE 188 high-efficiency drift eliminators (<= 0.002%), and ASHRAE 90.1
//!   Table 6.8.1-7 fan efficiency (gpm/hp).
//! - HP #348: `revcraft_manage_hydronic_distribution` (`/api/studio/chiller-plant/hydronic-distribution`)
//!   — 3-regime Darcy-Weisbach friction (laminar 64/Re, C1 cubic Hermite transition 2300..=4000,
//!   turbulent Swamee-Jain) per `mep-network-hardy-cross`, pipe erosion/noise velocity cap (<= 2.4 m/s),
//!   ASHRAE 90.1 §6.5.4.1 pump power density (W/gpm), and NPSH cavitation margin (>= 0.6 m).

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
const KW_PER_RT: f64 = 3.51685;
const GRAVITY_M_S2: f64 = 9.80665;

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

/// 3-regime Darcy-Weisbach friction factor (Hagen-Poiseuille laminar, C1 cubic Hermite
/// transition 2300..=4000, Swamee-Jain turbulent) matching `mep-network-hardy-cross`.
fn darcy_friction_3_regime(re: f64, rel_roughness: f64) -> f64 {
    let swamee_jain = |r: f64| -> f64 {
        let term = (rel_roughness / 3.7) + (5.74 / r.powf(0.9));
        let denom = term.log10();
        0.25 / (denom * denom)
    };
    if re < 2300.0 {
        64.0 / re.max(1.0)
    } else if re > 4000.0 {
        swamee_jain(re)
    } else {
        let r0 = 2300.0;
        let r1 = 4000.0;
        let dr = r1 - r0;
        let t = (re - r0) / dr;
        let f0 = 64.0 / r0;
        let df0 = -64.0 / (r0 * r0);
        let f1 = swamee_jain(r1);
        let eps = 1.0;
        let df1 = (swamee_jain(r1 + eps) - swamee_jain(r1 - eps)) / (2.0 * eps);
        let h00 = 2.0 * t * t * t - 3.0 * t * t + 1.0;
        let h10 = t * t * t - 2.0 * t * t + t;
        let h01 = -2.0 * t * t * t + 3.0 * t * t;
        let h11 = t * t * t - t * t;
        (h00 * f0 + h10 * dr * df0 + h01 * f1 + h11 * dr * df1).max(0.005)
    }
}

// ---------------------------------------------------------------------------
// CW #346 — Chilled Water Central Plant (AHRI 550/590 / ASHRAE 90.1 / 15)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChillerType {
    #[serde(rename = "water_cooled_centrifugal")]
    CentrifugalWaterCooled,
    #[serde(rename = "magnetic_bearing_oil_free")]
    MagneticBearingOilFree,
    #[serde(rename = "water_cooled_screw")]
    ScrewWaterCooled,
    #[serde(rename = "air_cooled_scroll")]
    ScrollAirCooled,
}

impl ChillerType {
    fn ashrae_90_1_limits(self) -> (f64, f64) {
        match self {
            Self::CentrifugalWaterCooled => (0.56, 0.52),
            Self::MagneticBearingOilFree => (0.56, 0.42),
            Self::ScrewWaterCooled => (0.68, 0.58),
            Self::ScrollAirCooled => (1.18, 0.90),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RefrigerantClass {
    #[serde(rename = "r1233zd_e_a1")]
    R1233zdE,
    #[serde(rename = "r1234ze_a2l")]
    R1234ze,
    #[serde(rename = "r513a_a1")]
    R513A,
    #[serde(rename = "r134a_a1")]
    R134a,
}

impl RefrigerantClass {
    fn ashrae_15_ach_factor(self) -> f64 {
        match self {
            Self::R1234ze => 1.5, // A2L mildly flammable requires enhanced purge
            Self::R1233zdE | Self::R513A | Self::R134a => 1.0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateChilledWaterPlantRequest {
    pub name: String,
    pub chiller_type: ChillerType,
    pub refrigerant_class: RefrigerantClass,
    pub chiller_count: u32,
    pub unit_capacity_rt: f64,
    pub design_load_rt: f64,
    pub full_load_kw_per_rt: f64,
    pub iplv_kw_per_rt: f64,
    pub chw_supply_temp_c: f64,
    pub chw_return_temp_c: f64,
    pub machinery_room_volume_m3: f64,
    pub ventilation_cfm: f64,
    #[serde(default)]
    pub locked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChilledWaterPlantRecord {
    pub id: u32,
    pub name: String,
    pub chiller_type: ChillerType,
    pub refrigerant_class: RefrigerantClass,
    pub chiller_count: u32,
    pub unit_capacity_rt: f64,
    pub design_load_rt: f64,
    pub full_load_kw_per_rt: f64,
    pub iplv_kw_per_rt: f64,
    pub chw_supply_temp_c: f64,
    pub chw_return_temp_c: f64,
    pub machinery_room_volume_m3: f64,
    pub ventilation_cfm: f64,
    pub locked: bool,
    pub installed_capacity_rt: f64,
    pub firm_n_plus_1_rt: f64,
    pub cooling_load_kw: f64,
    pub chw_delta_t_c: f64,
    pub evaporator_flow_l_s: f64,
    pub full_load_cop: f64,
    pub condenser_rejection_kw: f64,
    pub ashrae_15_min_vent_cfm: f64,
    pub ashrae_90_1_compliant: bool,
}

pub fn compute_chilled_water_plant(id: u32, req: CreateChilledWaterPlantRequest) -> Result<ChilledWaterPlantRecord, (StatusCode, String)> {
    let name = validate_name(&req.name)?;
    if req.chiller_count == 0 || req.chiller_count > 16 {
        return Err((StatusCode::BAD_REQUEST, "chiller_count must be in [1, 16]".to_string()));
    }
    check_range(req.unit_capacity_rt, 50.0, 5000.0, "unit_capacity_rt")?;
    check_range(req.design_load_rt, 10.0, 50000.0, "design_load_rt")?;
    check_range(req.full_load_kw_per_rt, 0.35, 1.50, "full_load_kw_per_rt")?;
    check_range(req.iplv_kw_per_rt, 0.25, 1.30, "iplv_kw_per_rt")?;
    check_range(req.chw_supply_temp_c, 3.0, 15.0, "chw_supply_temp_c")?;
    check_range(req.chw_return_temp_c, 6.0, 24.0, "chw_return_temp_c")?;
    if req.chw_return_temp_c <= req.chw_supply_temp_c + 1.0 {
        return Err((StatusCode::BAD_REQUEST, "chw_return_temp_c must exceed chw_supply_temp_c by > 1.0 C".to_string()));
    }
    check_range(req.machinery_room_volume_m3, 20.0, 20000.0, "machinery_room_volume_m3")?;
    check_range(req.ventilation_cfm, 100.0, 100000.0, "ventilation_cfm")?;

    let installed_capacity_rt = f64::from(req.chiller_count) * req.unit_capacity_rt;
    let firm_n_plus_1_rt = if req.chiller_count > 1 { f64::from(req.chiller_count - 1) * req.unit_capacity_rt } else { 0.0 };
    let cooling_load_kw = req.design_load_rt * KW_PER_RT;
    let chw_delta_t_c = req.chw_return_temp_c - req.chw_supply_temp_c;
    let evaporator_flow_l_s = cooling_load_kw / (4.186 * chw_delta_t_c);
    let full_load_cop = KW_PER_RT / req.full_load_kw_per_rt;
    let condenser_rejection_kw = cooling_load_kw * (1.0 + 1.0 / full_load_cop);

    // ASHRAE 15 machinery room emergency purge baseline (~2 ACH * safety factor)
    let room_vol_ft3 = req.machinery_room_volume_m3 * 35.3147;
    let ashrae_15_min_vent_cfm = ((room_vol_ft3 * 2.0 / 60.0) * req.refrigerant_class.ashrae_15_ach_factor()).max(500.0);

    let (max_fl, max_iplv) = req.chiller_type.ashrae_90_1_limits();
    let capacity_ok =
        if req.chiller_count >= 2 { firm_n_plus_1_rt >= req.design_load_rt } else { installed_capacity_rt >= req.design_load_rt };
    let ashrae_90_1_compliant = capacity_ok
        && req.full_load_kw_per_rt <= max_fl
        && req.iplv_kw_per_rt <= max_iplv
        && chw_delta_t_c >= 5.5
        && req.ventilation_cfm >= ashrae_15_min_vent_cfm;

    Ok(ChilledWaterPlantRecord {
        id,
        name,
        chiller_type: req.chiller_type,
        refrigerant_class: req.refrigerant_class,
        chiller_count: req.chiller_count,
        unit_capacity_rt: round2(req.unit_capacity_rt),
        design_load_rt: round2(req.design_load_rt),
        full_load_kw_per_rt: round3(req.full_load_kw_per_rt),
        iplv_kw_per_rt: round3(req.iplv_kw_per_rt),
        chw_supply_temp_c: round2(req.chw_supply_temp_c),
        chw_return_temp_c: round2(req.chw_return_temp_c),
        machinery_room_volume_m3: round2(req.machinery_room_volume_m3),
        ventilation_cfm: round2(req.ventilation_cfm),
        locked: req.locked,
        installed_capacity_rt: round2(installed_capacity_rt),
        firm_n_plus_1_rt: round2(firm_n_plus_1_rt),
        cooling_load_kw: round2(cooling_load_kw),
        chw_delta_t_c: round2(chw_delta_t_c),
        evaporator_flow_l_s: round2(evaporator_flow_l_s),
        full_load_cop: round2(full_load_cop),
        condenser_rejection_kw: round2(condenser_rejection_kw),
        ashrae_15_min_vent_cfm: round2(ashrae_15_min_vent_cfm),
        ashrae_90_1_compliant,
    })
}

// ---------------------------------------------------------------------------
// CT #347 — Cooling Tower & Condenser Water System (CTI STD-201 / ASHRAE 188)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TowerType {
    #[serde(rename = "induced_counterflow")]
    CounterflowInduced,
    #[serde(rename = "induced_crossflow")]
    CrossflowInduced,
    #[serde(rename = "closed_circuit_cooler")]
    ClosedCircuitFluid,
}

impl TowerType {
    fn ashrae_90_1_min_gpm_per_hp(self) -> f64 {
        match self {
            Self::CounterflowInduced | Self::CrossflowInduced => 40.2,
            Self::ClosedCircuitFluid => 20.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FillMedia {
    #[serde(rename = "pvc_film")]
    PvcFilm,
    #[serde(rename = "splash_bar")]
    SplashBar,
    #[serde(rename = "hybrid_coil")]
    HybridCoil,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateCoolingTowerRequest {
    pub name: String,
    pub tower_type: TowerType,
    pub fill_media: FillMedia,
    pub cell_count: u32,
    pub heat_rejection_kw: f64,
    pub entering_water_temp_c: f64,
    pub leaving_water_temp_c: f64,
    pub ambient_wet_bulb_c: f64,
    pub cycles_of_concentration: f64,
    pub drift_loss_pct: f64,
    pub fan_power_kw: f64,
    #[serde(default)]
    pub locked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CoolingTowerRecord {
    pub id: u32,
    pub name: String,
    pub tower_type: TowerType,
    pub fill_media: FillMedia,
    pub cell_count: u32,
    pub heat_rejection_kw: f64,
    pub entering_water_temp_c: f64,
    pub leaving_water_temp_c: f64,
    pub ambient_wet_bulb_c: f64,
    pub cycles_of_concentration: f64,
    pub drift_loss_pct: f64,
    pub fan_power_kw: f64,
    pub locked: bool,
    pub range_c: f64,
    pub approach_c: f64,
    pub condenser_flow_l_s: f64,
    pub evaporation_l_s: f64,
    pub drift_l_s: f64,
    pub blowdown_l_s: f64,
    pub total_makeup_l_s: f64,
    pub fan_efficiency_gpm_per_hp: f64,
    pub cti_ashrae188_compliant: bool,
}

pub fn compute_cooling_tower(id: u32, req: CreateCoolingTowerRequest) -> Result<CoolingTowerRecord, (StatusCode, String)> {
    let name = validate_name(&req.name)?;
    if req.cell_count == 0 || req.cell_count > 16 {
        return Err((StatusCode::BAD_REQUEST, "cell_count must be in [1, 16]".to_string()));
    }
    check_range(req.heat_rejection_kw, 50.0, 100000.0, "heat_rejection_kw")?;
    check_range(req.entering_water_temp_c, 24.0, 55.0, "entering_water_temp_c")?;
    check_range(req.leaving_water_temp_c, 18.0, 45.0, "leaving_water_temp_c")?;
    check_range(req.ambient_wet_bulb_c, 5.0, 34.0, "ambient_wet_bulb_c")?;
    if req.entering_water_temp_c <= req.leaving_water_temp_c + 1.0 {
        return Err((StatusCode::BAD_REQUEST, "entering_water_temp_c must exceed leaving_water_temp_c by > 1.0 C".to_string()));
    }
    if req.leaving_water_temp_c <= req.ambient_wet_bulb_c + 0.5 {
        return Err((StatusCode::BAD_REQUEST, "leaving_water_temp_c must exceed ambient_wet_bulb_c by > 0.5 C".to_string()));
    }
    check_range(req.cycles_of_concentration, 2.0, 12.0, "cycles_of_concentration")?;
    check_range(req.drift_loss_pct, 0.0001, 0.05, "drift_loss_pct")?;
    check_range(req.fan_power_kw, 1.0, 2000.0, "fan_power_kw")?;

    let range_c = req.entering_water_temp_c - req.leaving_water_temp_c;
    let approach_c = req.leaving_water_temp_c - req.ambient_wet_bulb_c;
    let condenser_flow_l_s = req.heat_rejection_kw / (4.186 * range_c);
    let evaporation_l_s = condenser_flow_l_s * 0.00153 * range_c;
    let drift_l_s = condenser_flow_l_s * (req.drift_loss_pct / 100.0);
    let blowdown_l_s = (evaporation_l_s / (req.cycles_of_concentration - 1.0) - drift_l_s).max(0.0);
    let total_makeup_l_s = evaporation_l_s + drift_l_s + blowdown_l_s;
    let fan_efficiency_gpm_per_hp = (condenser_flow_l_s * 15.8503) / (req.fan_power_kw * 1.34102);

    let cti_ashrae188_compliant = (2.8..=8.5).contains(&approach_c)
        && range_c >= 4.0
        && req.drift_loss_pct <= 0.002
        && req.cycles_of_concentration >= 3.0
        && fan_efficiency_gpm_per_hp >= req.tower_type.ashrae_90_1_min_gpm_per_hp();

    Ok(CoolingTowerRecord {
        id,
        name,
        tower_type: req.tower_type,
        fill_media: req.fill_media,
        cell_count: req.cell_count,
        heat_rejection_kw: round2(req.heat_rejection_kw),
        entering_water_temp_c: round2(req.entering_water_temp_c),
        leaving_water_temp_c: round2(req.leaving_water_temp_c),
        ambient_wet_bulb_c: round2(req.ambient_wet_bulb_c),
        cycles_of_concentration: round2(req.cycles_of_concentration),
        drift_loss_pct: (req.drift_loss_pct * 10000.0).round() / 10000.0,
        fan_power_kw: round2(req.fan_power_kw),
        locked: req.locked,
        range_c: round2(range_c),
        approach_c: round2(approach_c),
        condenser_flow_l_s: round2(condenser_flow_l_s),
        evaporation_l_s: round3(evaporation_l_s),
        drift_l_s: round3(drift_l_s),
        blowdown_l_s: round3(blowdown_l_s),
        total_makeup_l_s: round3(total_makeup_l_s),
        fan_efficiency_gpm_per_hp: round2(fan_efficiency_gpm_per_hp),
        cti_ashrae188_compliant,
    })
}

// ---------------------------------------------------------------------------
// HP #348 — Hydronic Pumping & Piping Distribution (Darcy-Weisbach / ASHRAE 90.1)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PumpingTopology {
    #[serde(rename = "variable_primary")]
    VariablePrimary,
    #[serde(rename = "primary_secondary")]
    PrimarySecondary,
    #[serde(rename = "distributed_secondary")]
    DistributedSecondary,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HydronicFluid {
    #[serde(rename = "chilled_water")]
    ChilledWater,
    #[serde(rename = "glycol_30pct")]
    Glycol30Pct,
    #[serde(rename = "condenser_water")]
    CondenserWater,
}

impl HydronicFluid {
    fn properties(self) -> (f64, f64, f64) {
        // (density kg/m3, kinematic viscosity m2/s, ASHRAE 90.1 §6.5.4.1 max W/gpm)
        match self {
            Self::ChilledWater => (999.7, 1.307e-6, 22.0),
            Self::Glycol30Pct => (1038.0, 3.40e-6, 26.0),
            Self::CondenserWater => (995.0, 8.01e-7, 19.0),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateHydronicDistributionRequest {
    pub name: String,
    pub pumping_topology: PumpingTopology,
    pub hydronic_fluid: HydronicFluid,
    pub flow_rate_l_s: f64,
    pub pipe_id_mm: f64,
    pub pipe_length_m: f64,
    pub minor_loss_k: f64,
    pub roughness_mm: f64,
    pub pump_efficiency: f64,
    pub motor_efficiency: f64,
    pub system_volume_m3: f64,
    pub static_npsh_available_m: f64,
    pub pump_npsh_required_m: f64,
    #[serde(default)]
    pub locked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HydronicDistributionRecord {
    pub id: u32,
    pub name: String,
    pub pumping_topology: PumpingTopology,
    pub hydronic_fluid: HydronicFluid,
    pub flow_rate_l_s: f64,
    pub pipe_id_mm: f64,
    pub pipe_length_m: f64,
    pub minor_loss_k: f64,
    pub roughness_mm: f64,
    pub pump_efficiency: f64,
    pub motor_efficiency: f64,
    pub system_volume_m3: f64,
    pub static_npsh_available_m: f64,
    pub pump_npsh_required_m: f64,
    pub locked: bool,
    pub velocity_m_s: f64,
    pub reynolds_number: f64,
    pub friction_factor: f64,
    pub head_loss_m: f64,
    pub friction_gradient_pa_m: f64,
    pub pump_power_kw: f64,
    pub specific_pump_power_w_per_gpm: f64,
    pub npsh_margin_m: f64,
    pub ashrae_hydronic_compliant: bool,
}

pub fn compute_hydronic_distribution(
    id: u32,
    req: CreateHydronicDistributionRequest,
) -> Result<HydronicDistributionRecord, (StatusCode, String)> {
    let name = validate_name(&req.name)?;
    check_range(req.flow_rate_l_s, 0.5, 2000.0, "flow_rate_l_s")?;
    check_range(req.pipe_id_mm, 25.0, 1200.0, "pipe_id_mm")?;
    check_range(req.pipe_length_m, 5.0, 5000.0, "pipe_length_m")?;
    check_range(req.minor_loss_k, 0.0, 100.0, "minor_loss_k")?;
    check_range(req.roughness_mm, 0.001, 2.0, "roughness_mm")?;
    check_range(req.pump_efficiency, 0.40, 0.92, "pump_efficiency")?;
    check_range(req.motor_efficiency, 0.75, 0.98, "motor_efficiency")?;
    check_range(req.system_volume_m3, 0.5, 500.0, "system_volume_m3")?;
    check_range(req.static_npsh_available_m, 1.0, 50.0, "static_npsh_available_m")?;
    check_range(req.pump_npsh_required_m, 0.5, 20.0, "pump_npsh_required_m")?;

    let (rho, nu, max_w_per_gpm) = req.hydronic_fluid.properties();
    let d_m = req.pipe_id_mm / 1000.0;
    let q_m3_s = req.flow_rate_l_s / 1000.0;
    let area_m2 = PI * (d_m * 0.5) * (d_m * 0.5);
    let velocity_m_s = q_m3_s / area_m2;
    let reynolds_number = (velocity_m_s * d_m) / nu;
    let rel_roughness = req.roughness_mm / req.pipe_id_mm;
    let friction_factor = darcy_friction_3_regime(reynolds_number, rel_roughness);

    let dyn_head_m = (velocity_m_s * velocity_m_s) / (2.0 * GRAVITY_M_S2);
    let major_loss_m = friction_factor * (req.pipe_length_m / d_m) * dyn_head_m;
    let minor_loss_m = req.minor_loss_k * dyn_head_m;
    let head_loss_m = major_loss_m + minor_loss_m;
    let friction_gradient_pa_m = (rho * GRAVITY_M_S2 * major_loss_m) / req.pipe_length_m;

    let pump_power_kw = (rho * GRAVITY_M_S2 * q_m3_s * head_loss_m) / (1000.0 * req.pump_efficiency * req.motor_efficiency);
    let specific_pump_power_w_per_gpm = (pump_power_kw * 1000.0) / (req.flow_rate_l_s * 15.8503);
    let npsh_margin_m = req.static_npsh_available_m - req.pump_npsh_required_m;

    let ashrae_hydronic_compliant =
        velocity_m_s <= 2.4 && friction_gradient_pa_m <= 400.0 && specific_pump_power_w_per_gpm <= max_w_per_gpm && npsh_margin_m >= 0.6;

    Ok(HydronicDistributionRecord {
        id,
        name,
        pumping_topology: req.pumping_topology,
        hydronic_fluid: req.hydronic_fluid,
        flow_rate_l_s: round2(req.flow_rate_l_s),
        pipe_id_mm: round2(req.pipe_id_mm),
        pipe_length_m: round2(req.pipe_length_m),
        minor_loss_k: round2(req.minor_loss_k),
        roughness_mm: round3(req.roughness_mm),
        pump_efficiency: round3(req.pump_efficiency),
        motor_efficiency: round3(req.motor_efficiency),
        system_volume_m3: round2(req.system_volume_m3),
        static_npsh_available_m: round2(req.static_npsh_available_m),
        pump_npsh_required_m: round2(req.pump_npsh_required_m),
        locked: req.locked,
        velocity_m_s: round3(velocity_m_s),
        reynolds_number: round2(reynolds_number),
        friction_factor: (friction_factor * 10000.0).round() / 10000.0,
        head_loss_m: round3(head_loss_m),
        friction_gradient_pa_m: round2(friction_gradient_pa_m),
        pump_power_kw: round3(pump_power_kw),
        specific_pump_power_w_per_gpm: round2(specific_pump_power_w_per_gpm),
        npsh_margin_m: round2(npsh_margin_m),
        ashrae_hydronic_compliant,
    })
}

// ---------------------------------------------------------------------------
// Inner CRUD helpers (canonical history -> catalog lock order)
// ---------------------------------------------------------------------------

pub(crate) fn list_chilled_water_plants_inner(state: &StudioState) -> Result<Vec<ChilledWaterPlantRecord>, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    Ok(cat.chilled_water_plants.clone())
}

pub(crate) fn create_chilled_water_plant_inner(
    state: &StudioState,
    role: Role,
    req: CreateChilledWaterPlantRequest,
) -> Result<ChilledWaterPlantRecord, (StatusCode, String)> {
    require_editor(role)?;
    let mut rec = compute_chilled_water_plant(1, req)?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    if cat.chilled_water_plants.len() >= MAX_RECORDS {
        return Err((StatusCode::BAD_REQUEST, format!("maximum {MAX_RECORDS} chilled water plants reached")));
    }
    let before = cat.chilled_water_plants.clone();
    rec.id = next_id(&cat.chilled_water_plants, |r| r.id)?;
    cat.chilled_water_plants.push(rec.clone());
    let after = cat.chilled_water_plants.clone();
    hist.push_undo(StudioCommand::ChilledWaterPlantsChanged { before, after });
    Ok(rec)
}

pub(crate) fn delete_chilled_water_plant_inner(
    state: &StudioState,
    role: Role,
    id: u32,
) -> Result<ChilledWaterPlantRecord, (StatusCode, String)> {
    require_editor(role)?;
    if id == 0 {
        return Err((StatusCode::BAD_REQUEST, "id must be >= 1".to_string()));
    }
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let pos = cat
        .chilled_water_plants
        .iter()
        .position(|r| r.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("chilled water plant {id} not found")))?;
    if cat.chilled_water_plants[pos].locked {
        return Err((StatusCode::CONFLICT, format!("chilled water plant {id} is locked")));
    }
    let before = cat.chilled_water_plants.clone();
    let removed = cat.chilled_water_plants.remove(pos);
    let after = cat.chilled_water_plants.clone();
    hist.push_undo(StudioCommand::ChilledWaterPlantsChanged { before, after });
    Ok(removed)
}

pub(crate) fn list_cooling_towers_inner(state: &StudioState) -> Result<Vec<CoolingTowerRecord>, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    Ok(cat.cooling_towers.clone())
}

pub(crate) fn create_cooling_tower_inner(
    state: &StudioState,
    role: Role,
    req: CreateCoolingTowerRequest,
) -> Result<CoolingTowerRecord, (StatusCode, String)> {
    require_editor(role)?;
    let mut rec = compute_cooling_tower(1, req)?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    if cat.cooling_towers.len() >= MAX_RECORDS {
        return Err((StatusCode::BAD_REQUEST, format!("maximum {MAX_RECORDS} cooling towers reached")));
    }
    let before = cat.cooling_towers.clone();
    rec.id = next_id(&cat.cooling_towers, |r| r.id)?;
    cat.cooling_towers.push(rec.clone());
    let after = cat.cooling_towers.clone();
    hist.push_undo(StudioCommand::CoolingTowersChanged { before, after });
    Ok(rec)
}

pub(crate) fn delete_cooling_tower_inner(state: &StudioState, role: Role, id: u32) -> Result<CoolingTowerRecord, (StatusCode, String)> {
    require_editor(role)?;
    if id == 0 {
        return Err((StatusCode::BAD_REQUEST, "id must be >= 1".to_string()));
    }
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let pos = cat
        .cooling_towers
        .iter()
        .position(|r| r.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("cooling tower {id} not found")))?;
    if cat.cooling_towers[pos].locked {
        return Err((StatusCode::CONFLICT, format!("cooling tower {id} is locked")));
    }
    let before = cat.cooling_towers.clone();
    let removed = cat.cooling_towers.remove(pos);
    let after = cat.cooling_towers.clone();
    hist.push_undo(StudioCommand::CoolingTowersChanged { before, after });
    Ok(removed)
}

pub(crate) fn list_hydronic_distributions_inner(state: &StudioState) -> Result<Vec<HydronicDistributionRecord>, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    Ok(cat.hydronic_distributions.clone())
}

pub(crate) fn create_hydronic_distribution_inner(
    state: &StudioState,
    role: Role,
    req: CreateHydronicDistributionRequest,
) -> Result<HydronicDistributionRecord, (StatusCode, String)> {
    require_editor(role)?;
    let mut rec = compute_hydronic_distribution(1, req)?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    if cat.hydronic_distributions.len() >= MAX_RECORDS {
        return Err((StatusCode::BAD_REQUEST, format!("maximum {MAX_RECORDS} hydronic distributions reached")));
    }
    let before = cat.hydronic_distributions.clone();
    rec.id = next_id(&cat.hydronic_distributions, |r| r.id)?;
    cat.hydronic_distributions.push(rec.clone());
    let after = cat.hydronic_distributions.clone();
    hist.push_undo(StudioCommand::HydronicDistributionsChanged { before, after });
    Ok(rec)
}

pub(crate) fn delete_hydronic_distribution_inner(
    state: &StudioState,
    role: Role,
    id: u32,
) -> Result<HydronicDistributionRecord, (StatusCode, String)> {
    require_editor(role)?;
    if id == 0 {
        return Err((StatusCode::BAD_REQUEST, "id must be >= 1".to_string()));
    }
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let pos = cat
        .hydronic_distributions
        .iter()
        .position(|r| r.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("hydronic distribution {id} not found")))?;
    if cat.hydronic_distributions[pos].locked {
        return Err((StatusCode::CONFLICT, format!("hydronic distribution {id} is locked")));
    }
    let before = cat.hydronic_distributions.clone();
    let removed = cat.hydronic_distributions.remove(pos);
    let after = cat.hydronic_distributions.clone();
    hist.push_undo(StudioCommand::HydronicDistributionsChanged { before, after });
    Ok(removed)
}

// ---------------------------------------------------------------------------
// Axum REST Handlers
// ---------------------------------------------------------------------------

pub(crate) async fn api_list_chilled_water_plants(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Vec<ChilledWaterPlantRecord>>, (StatusCode, String)> {
    require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(list_chilled_water_plants_inner(&state)?))
}

pub(crate) async fn api_create_chilled_water_plant(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateChilledWaterPlantRequest>,
) -> Result<(StatusCode, Json<ChilledWaterPlantRecord>), (StatusCode, String)> {
    let (_, role) = require_studio_role_with_member_role(&state, &headers, Role::Editor)?;
    let rec = create_chilled_water_plant_inner(&state, role, req)?;
    Ok((StatusCode::CREATED, Json(rec)))
}

pub(crate) async fn api_delete_chilled_water_plant(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let (_, role) = require_studio_role_with_member_role(&state, &headers, Role::Editor)?;
    let removed = delete_chilled_water_plant_inner(&state, role, id)?;
    Ok(Json(json!({ "deleted": removed })))
}

pub(crate) async fn api_list_cooling_towers(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Vec<CoolingTowerRecord>>, (StatusCode, String)> {
    require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(list_cooling_towers_inner(&state)?))
}

pub(crate) async fn api_create_cooling_tower(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateCoolingTowerRequest>,
) -> Result<(StatusCode, Json<CoolingTowerRecord>), (StatusCode, String)> {
    let (_, role) = require_studio_role_with_member_role(&state, &headers, Role::Editor)?;
    let rec = create_cooling_tower_inner(&state, role, req)?;
    Ok((StatusCode::CREATED, Json(rec)))
}

pub(crate) async fn api_delete_cooling_tower(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let (_, role) = require_studio_role_with_member_role(&state, &headers, Role::Editor)?;
    let removed = delete_cooling_tower_inner(&state, role, id)?;
    Ok(Json(json!({ "deleted": removed })))
}

pub(crate) async fn api_list_hydronic_distributions(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Vec<HydronicDistributionRecord>>, (StatusCode, String)> {
    require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(list_hydronic_distributions_inner(&state)?))
}

pub(crate) async fn api_create_hydronic_distribution(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateHydronicDistributionRequest>,
) -> Result<(StatusCode, Json<HydronicDistributionRecord>), (StatusCode, String)> {
    let (_, role) = require_studio_role_with_member_role(&state, &headers, Role::Editor)?;
    let rec = create_hydronic_distribution_inner(&state, role, req)?;
    Ok((StatusCode::CREATED, Json(rec)))
}

pub(crate) async fn api_delete_hydronic_distribution(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let (_, role) = require_studio_role_with_member_role(&state, &headers, Role::Editor)?;
    let removed = delete_hydronic_distribution_inner(&state, role, id)?;
    Ok(Json(json!({ "deleted": removed })))
}

// ---------------------------------------------------------------------------
// MCP 2025-03-26 Dispatchers (345 -> 348)
// ---------------------------------------------------------------------------

fn strip_action(args: Value) -> Result<(String, Value), (StatusCode, String)> {
    let mut map = match args {
        Value::Object(m) => m,
        _ => return Err((StatusCode::BAD_REQUEST, "arguments must be an object".to_string())),
    };
    let action = map
        .remove("action")
        .and_then(|v| v.as_str().map(ToString::to_string))
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "missing string action".to_string()))?;
    Ok((action, Value::Object(map)))
}

pub(crate) fn mcp_manage_chilled_water_plant(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let (action, rest) = strip_action(args)?;
    match action.as_str() {
        "list" => {
            if !rest.as_object().is_some_and(|m| m.is_empty()) {
                return Err((StatusCode::BAD_REQUEST, "list action accepts no extra fields".to_string()));
            }
            let items = list_chilled_water_plants_inner(state)?;
            Ok(json!({ "count": items.len(), "items": items }))
        }
        "create" => {
            let req: CreateChilledWaterPlantRequest =
                serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid chilled water plant payload: {e}")))?;
            let rec = create_chilled_water_plant_inner(state, role, req)?;
            serde_json::to_value(rec).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        }
        "delete" => {
            let id = parse_mcp_id(&rest)?;
            let removed = delete_chilled_water_plant_inner(state, role, id)?;
            Ok(json!({ "deleted": removed }))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{other}'; expected list, create, or delete"))),
    }
}

pub(crate) fn mcp_manage_cooling_tower_system(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let (action, rest) = strip_action(args)?;
    match action.as_str() {
        "list" => {
            if !rest.as_object().is_some_and(|m| m.is_empty()) {
                return Err((StatusCode::BAD_REQUEST, "list action accepts no extra fields".to_string()));
            }
            let items = list_cooling_towers_inner(state)?;
            Ok(json!({ "count": items.len(), "items": items }))
        }
        "create" => {
            let req: CreateCoolingTowerRequest =
                serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid cooling tower payload: {e}")))?;
            let rec = create_cooling_tower_inner(state, role, req)?;
            serde_json::to_value(rec).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        }
        "delete" => {
            let id = parse_mcp_id(&rest)?;
            let removed = delete_cooling_tower_inner(state, role, id)?;
            Ok(json!({ "deleted": removed }))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{other}'; expected list, create, or delete"))),
    }
}

pub(crate) fn mcp_manage_hydronic_distribution(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let (action, rest) = strip_action(args)?;
    match action.as_str() {
        "list" => {
            if !rest.as_object().is_some_and(|m| m.is_empty()) {
                return Err((StatusCode::BAD_REQUEST, "list action accepts no extra fields".to_string()));
            }
            let items = list_hydronic_distributions_inner(state)?;
            Ok(json!({ "count": items.len(), "items": items }))
        }
        "create" => {
            let req: CreateHydronicDistributionRequest = serde_json::from_value(rest)
                .map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid hydronic distribution payload: {e}")))?;
            let rec = create_hydronic_distribution_inner(state, role, req)?;
            serde_json::to_value(rec).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        }
        "delete" => {
            let id = parse_mcp_id(&rest)?;
            let removed = delete_hydronic_distribution_inner(state, role, id)?;
            Ok(json!({ "deleted": removed }))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{other}'; expected list, create, or delete"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phase115_unit_nan_inf_sweep_darcy_regimes_and_ashrae_boundaries() {
        // 3-regime Darcy-Weisbach continuity & monotonicity
        let f_lam = darcy_friction_3_regime(1500.0, 0.00015);
        assert!((f_lam - 64.0 / 1500.0).abs() < 1e-9);
        let f_trans = darcy_friction_3_regime(3150.0, 0.00015);
        assert!(f_trans.is_finite() && f_trans > 0.01 && f_trans < 0.06);
        let f_turb = darcy_friction_3_regime(100_000.0, 0.00015);
        assert!(f_turb.is_finite() && f_turb > 0.015 && f_turb < 0.025);

        let cw_base = CreateChilledWaterPlantRequest {
            name: "CW-Unit".to_string(),
            chiller_type: ChillerType::CentrifugalWaterCooled,
            refrigerant_class: RefrigerantClass::R1233zdE,
            chiller_count: 3,
            unit_capacity_rt: 600.0,
            design_load_rt: 1100.0,
            full_load_kw_per_rt: 0.52,
            iplv_kw_per_rt: 0.36,
            chw_supply_temp_c: 6.5,
            chw_return_temp_c: 13.5,
            machinery_room_volume_m3: 1200.0,
            ventilation_cfm: 2500.0,
            locked: false,
        };
        let cw_ok = compute_chilled_water_plant(1, cw_base.clone()).unwrap();
        assert!(cw_ok.ashrae_90_1_compliant);
        for bad_val in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let mut r = cw_base.clone();
            r.unit_capacity_rt = bad_val;
            assert!(compute_chilled_water_plant(1, r).is_err());
            let mut r = cw_base.clone();
            r.design_load_rt = bad_val;
            assert!(compute_chilled_water_plant(1, r).is_err());
            let mut r = cw_base.clone();
            r.full_load_kw_per_rt = bad_val;
            assert!(compute_chilled_water_plant(1, r).is_err());
            let mut r = cw_base.clone();
            r.iplv_kw_per_rt = bad_val;
            assert!(compute_chilled_water_plant(1, r).is_err());
            let mut r = cw_base.clone();
            r.chw_supply_temp_c = bad_val;
            assert!(compute_chilled_water_plant(1, r).is_err());
            let mut r = cw_base.clone();
            r.chw_return_temp_c = bad_val;
            assert!(compute_chilled_water_plant(1, r).is_err());
            let mut r = cw_base.clone();
            r.machinery_room_volume_m3 = bad_val;
            assert!(compute_chilled_water_plant(1, r).is_err());
            let mut r = cw_base.clone();
            r.ventilation_cfm = bad_val;
            assert!(compute_chilled_water_plant(1, r).is_err());
        }

        let ct_base = CreateCoolingTowerRequest {
            name: "CT-Unit".to_string(),
            tower_type: TowerType::CounterflowInduced,
            fill_media: FillMedia::PvcFilm,
            cell_count: 3,
            heat_rejection_kw: 4600.0,
            entering_water_temp_c: 35.0,
            leaving_water_temp_c: 29.4,
            ambient_wet_bulb_c: 25.5,
            cycles_of_concentration: 5.0,
            drift_loss_pct: 0.001,
            fan_power_kw: 45.0,
            locked: false,
        };
        let ct_ok = compute_cooling_tower(1, ct_base.clone()).unwrap();
        assert!(ct_ok.cti_ashrae188_compliant);
        for bad_val in [f64::NAN, f64::INFINITY] {
            let mut r = ct_base.clone();
            r.heat_rejection_kw = bad_val;
            assert!(compute_cooling_tower(1, r).is_err());
            let mut r = ct_base.clone();
            r.cycles_of_concentration = bad_val;
            assert!(compute_cooling_tower(1, r).is_err());
            let mut r = ct_base.clone();
            r.drift_loss_pct = bad_val;
            assert!(compute_cooling_tower(1, r).is_err());
            let mut r = ct_base.clone();
            r.fan_power_kw = bad_val;
            assert!(compute_cooling_tower(1, r).is_err());
        }

        let hp_base = CreateHydronicDistributionRequest {
            name: "HP-Unit".to_string(),
            pumping_topology: PumpingTopology::VariablePrimary,
            hydronic_fluid: HydronicFluid::ChilledWater,
            flow_rate_l_s: 130.0,
            pipe_id_mm: 300.0,
            pipe_length_m: 240.0,
            minor_loss_k: 14.0,
            roughness_mm: 0.045,
            pump_efficiency: 0.82,
            motor_efficiency: 0.95,
            system_volume_m3: 45.0,
            static_npsh_available_m: 6.5,
            pump_npsh_required_m: 2.8,
            locked: false,
        };
        let hp_ok = compute_hydronic_distribution(1, hp_base.clone()).unwrap();
        assert!(hp_ok.ashrae_hydronic_compliant);
        for bad_val in [f64::NAN, f64::INFINITY] {
            let mut r = hp_base.clone();
            r.flow_rate_l_s = bad_val;
            assert!(compute_hydronic_distribution(1, r).is_err());
            let mut r = hp_base.clone();
            r.pipe_id_mm = bad_val;
            assert!(compute_hydronic_distribution(1, r).is_err());
            let mut r = hp_base.clone();
            r.pump_efficiency = bad_val;
            assert!(compute_hydronic_distribution(1, r).is_err());
            let mut r = hp_base.clone();
            r.static_npsh_available_m = bad_val;
            assert!(compute_hydronic_distribution(1, r).is_err());
        }
    }
}
