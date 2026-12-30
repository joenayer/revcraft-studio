//! Phase 116: Central Air Handling Unit (AHU/DOAS) Energy Recovery, VAV Terminal & Duct Static Pressure,
//! and Air-Side Economizer / Psychrometrics Suite (MCP tools #349-#351).
//!
//! - AHU #349: `revcraft_manage_ahu_doas_erv` (`/api/studio/air-handling/ahu-doas`)
//!   AHRI 1060 ERV sensible/latent recovery, ASHRAE 90.1 Table 6.5.3.1-1 fan power limit (W/CFM),
//!   cooling-coil face velocity (<= 2.54 m/s), and ASHRAE 62.1 / 241 MERV filtration (>= MERV 13).
//! - VAV #350: `revcraft_manage_vav_duct_static` (`/api/studio/air-handling/vav-ducts`)
//!   SMACNA/ASHRAE 3-regime Darcy-Weisbach rectangular duct friction (hydraulic diameter Dh = 2ab/(a+b)),
//!   velocity & friction gradient (<= 1.0 Pa/m) caps, ASHRAE 90.1 §6.5.2.1 turndown (<= 30%),
//!   reheat load, and room NC acoustic limit.
//! - ECO #351: `revcraft_manage_airside_economizer` (`/api/studio/air-handling/economizers`)
//!   Magnus-Tetens psychrometrics (Pv, humidity ratio W, moist-air enthalpy h kJ/kg),
//!   ASHRAE 90.1 §6.5.1 differential/fixed economizer free-cooling activation & savings,
//!   AMCA Class 1A damper leakage (<= 4.0 cfm/ft²), and positive building pressurization (+12.5..+25 Pa).

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{Role, StudioCommand, StudioState, require_studio_role, require_studio_role_with_member_role};

const MAX_RECORDS: usize = 512;
const AIR_DENSITY_KG_M3: f64 = 1.204;
const AIR_CP_KJ_KG_K: f64 = 1.006;
const AIR_KINEMATIC_VISC_M2_S: f64 = 1.516e-5;
const DUCT_ROUGHNESS_MM: f64 = 0.09; // galvanized steel SMACNA medium-smooth
const ATM_PRESSURE_KPA: f64 = 101.325;
const CFM_PER_L_S: f64 = 2.11888;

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

/// Magnus-Tetens saturation vapor pressure (kPa) for dry-bulb temperature T (°C).
fn saturation_vapor_pressure_kpa(temp_c: f64) -> f64 {
    0.61078 * ((17.27 * temp_c) / (temp_c + 237.3)).exp()
}

/// Moist air humidity ratio W (kg_w / kg_da) and specific enthalpy h (kJ / kg_da).
fn psychrometrics_w_h(temp_c: f64, rh_pct: f64) -> (f64, f64) {
    let p_ws = saturation_vapor_pressure_kpa(temp_c);
    let p_w = ((rh_pct / 100.0) * p_ws).min(ATM_PRESSURE_KPA - 1.0);
    let w = 0.621945 * p_w / (ATM_PRESSURE_KPA - p_w);
    let h = AIR_CP_KJ_KG_K * temp_c + w * (2501.0 + 1.86 * temp_c);
    (w, h)
}

// ---------------------------------------------------------------------------
// AHU #349 — Central AHU / DOAS & Energy Recovery (AHRI 1060 / ASHRAE 90.1)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AhuUnitType {
    #[serde(rename = "doas_dedicated_oa")]
    DoasDedicatedOa,
    #[serde(rename = "vav_central_ahu")]
    VavCentralAhu,
    #[serde(rename = "cav_single_zone")]
    CavSingleZone,
}

impl AhuUnitType {
    /// ASHRAE 90.1 Table 6.5.3.1-1 nominal fan power allowance (W / CFM).
    fn max_fan_w_per_cfm(self) -> f64 {
        match self {
            Self::DoasDedicatedOa => 1.05,
            Self::VavCentralAhu => 1.15,
            Self::CavSingleZone => 0.95,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ErvType {
    #[serde(rename = "enthalpy_wheel")]
    EnthalpyWheel,
    #[serde(rename = "plate_exchanger")]
    PlateExchanger,
    #[serde(rename = "runaround_loop")]
    RunaroundLoop,
}

impl ErvType {
    /// ASHRAE 90.1 §6.5.6.1 minimum sensible effectiveness floor.
    fn min_sensible_eff(self) -> f64 {
        match self {
            Self::EnthalpyWheel => 0.60,
            Self::PlateExchanger => 0.55,
            Self::RunaroundLoop => 0.50,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateAhuDoasRequest {
    pub name: String,
    pub unit_type: AhuUnitType,
    pub erv_type: ErvType,
    pub supply_airflow_l_s: f64,
    pub outdoor_air_fraction: f64,
    pub coil_face_area_m2: f64,
    pub total_static_pressure_pa: f64,
    pub fan_total_efficiency: f64,
    pub motor_efficiency: f64,
    pub erv_sensible_eff: f64,
    pub erv_latent_eff: f64,
    pub oa_temp_c: f64,
    pub exhaust_temp_c: f64,
    pub merv_rating: u32,
    #[serde(default)]
    pub locked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AhuDoasRecord {
    pub id: u32,
    pub name: String,
    pub unit_type: AhuUnitType,
    pub erv_type: ErvType,
    pub supply_airflow_l_s: f64,
    pub outdoor_air_fraction: f64,
    pub coil_face_area_m2: f64,
    pub total_static_pressure_pa: f64,
    pub fan_total_efficiency: f64,
    pub motor_efficiency: f64,
    pub erv_sensible_eff: f64,
    pub erv_latent_eff: f64,
    pub oa_temp_c: f64,
    pub exhaust_temp_c: f64,
    pub merv_rating: u32,
    pub locked: bool,
    pub supply_airflow_cfm: f64,
    pub oa_airflow_l_s: f64,
    pub coil_face_velocity_m_s: f64,
    pub fan_power_kw: f64,
    pub specific_fan_power_w_per_cfm: f64,
    pub erv_sensible_recovery_kw: f64,
    pub ashrae_90_1_compliant: bool,
}

pub fn compute_ahu_doas(id: u32, req: CreateAhuDoasRequest) -> Result<AhuDoasRecord, (StatusCode, String)> {
    let name = validate_name(&req.name)?;
    check_range(req.supply_airflow_l_s, 100.0, 100000.0, "supply_airflow_l_s")?;
    check_range(req.outdoor_air_fraction, 0.05, 1.0, "outdoor_air_fraction")?;
    check_range(req.coil_face_area_m2, 0.1, 50.0, "coil_face_area_m2")?;
    check_range(req.total_static_pressure_pa, 100.0, 2500.0, "total_static_pressure_pa")?;
    check_range(req.fan_total_efficiency, 0.40, 0.90, "fan_total_efficiency")?;
    check_range(req.motor_efficiency, 0.75, 0.98, "motor_efficiency")?;
    check_range(req.erv_sensible_eff, 0.0, 0.92, "erv_sensible_eff")?;
    check_range(req.erv_latent_eff, 0.0, 0.90, "erv_latent_eff")?;
    check_range(req.oa_temp_c, -40.0, 55.0, "oa_temp_c")?;
    check_range(req.exhaust_temp_c, 10.0, 35.0, "exhaust_temp_c")?;
    if req.merv_rating < 6 || req.merv_rating > 16 {
        return Err((StatusCode::BAD_REQUEST, "merv_rating must be in [6, 16]".to_string()));
    }

    let q_m3_s = req.supply_airflow_l_s / 1000.0;
    let supply_airflow_cfm = req.supply_airflow_l_s * CFM_PER_L_S;
    let oa_airflow_l_s = req.supply_airflow_l_s * req.outdoor_air_fraction;
    let coil_face_velocity_m_s = q_m3_s / req.coil_face_area_m2;
    let fan_power_kw = (q_m3_s * req.total_static_pressure_pa) / (1000.0 * req.fan_total_efficiency * req.motor_efficiency);
    let specific_fan_power_w_per_cfm = (fan_power_kw * 1000.0) / supply_airflow_cfm;
    let erv_sensible_recovery_kw =
        (oa_airflow_l_s / 1000.0) * AIR_DENSITY_KG_M3 * AIR_CP_KJ_KG_K * (req.oa_temp_c - req.exhaust_temp_c).abs() * req.erv_sensible_eff;

    let ashrae_90_1_compliant = coil_face_velocity_m_s <= 2.54
        && specific_fan_power_w_per_cfm <= req.unit_type.max_fan_w_per_cfm()
        && req.erv_sensible_eff >= req.erv_type.min_sensible_eff()
        && req.merv_rating >= 13;

    Ok(AhuDoasRecord {
        id,
        name,
        unit_type: req.unit_type,
        erv_type: req.erv_type,
        supply_airflow_l_s: round2(req.supply_airflow_l_s),
        outdoor_air_fraction: round3(req.outdoor_air_fraction),
        coil_face_area_m2: round2(req.coil_face_area_m2),
        total_static_pressure_pa: round2(req.total_static_pressure_pa),
        fan_total_efficiency: round3(req.fan_total_efficiency),
        motor_efficiency: round3(req.motor_efficiency),
        erv_sensible_eff: round3(req.erv_sensible_eff),
        erv_latent_eff: round3(req.erv_latent_eff),
        oa_temp_c: round2(req.oa_temp_c),
        exhaust_temp_c: round2(req.exhaust_temp_c),
        merv_rating: req.merv_rating,
        locked: req.locked,
        supply_airflow_cfm: round2(supply_airflow_cfm),
        oa_airflow_l_s: round2(oa_airflow_l_s),
        coil_face_velocity_m_s: round2(coil_face_velocity_m_s),
        fan_power_kw: round2(fan_power_kw),
        specific_fan_power_w_per_cfm: round3(specific_fan_power_w_per_cfm),
        erv_sensible_recovery_kw: round2(erv_sensible_recovery_kw),
        ashrae_90_1_compliant,
    })
}

// ---------------------------------------------------------------------------
// VAV #350 — VAV Terminal Box & Ductwork Static Pressure (SMACNA / ASHRAE)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum VavTerminalType {
    #[serde(rename = "single_duct_reheat")]
    SingleDuctReheat,
    #[serde(rename = "fan_powered_parallel")]
    FanPoweredParallel,
    #[serde(rename = "cooling_only_vav")]
    CoolingOnlyVav,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum VavSpaceClass {
    #[serde(rename = "office_open")]
    OfficeOpen,
    #[serde(rename = "conference_room")]
    ConferenceRoom,
    #[serde(rename = "corridor_lobby")]
    CorridorLobby,
}

impl VavSpaceClass {
    /// ASHRAE Applications Handbook maximum room Noise Criterion (NC).
    fn max_nc(self) -> f64 {
        match self {
            Self::OfficeOpen => 35.0,
            Self::ConferenceRoom => 30.0,
            Self::CorridorLobby => 40.0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateVavDuctRequest {
    pub name: String,
    pub terminal_type: VavTerminalType,
    pub space_class: VavSpaceClass,
    pub design_airflow_l_s: f64,
    pub min_airflow_l_s: f64,
    pub duct_width_mm: f64,
    pub duct_height_mm: f64,
    pub duct_length_m: f64,
    pub minor_loss_k: f64,
    pub reheat_supply_temp_c: f64,
    pub primary_air_temp_c: f64,
    pub nc_rating: f64,
    #[serde(default)]
    pub locked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VavDuctRecord {
    pub id: u32,
    pub name: String,
    pub terminal_type: VavTerminalType,
    pub space_class: VavSpaceClass,
    pub design_airflow_l_s: f64,
    pub min_airflow_l_s: f64,
    pub duct_width_mm: f64,
    pub duct_height_mm: f64,
    pub duct_length_m: f64,
    pub minor_loss_k: f64,
    pub reheat_supply_temp_c: f64,
    pub primary_air_temp_c: f64,
    pub nc_rating: f64,
    pub locked: bool,
    pub hydraulic_diameter_mm: f64,
    pub duct_velocity_m_s: f64,
    pub reynolds_number: f64,
    pub friction_factor: f64,
    pub friction_gradient_pa_m: f64,
    pub total_pressure_drop_pa: f64,
    pub turndown_ratio_pct: f64,
    pub reheat_capacity_kw: f64,
    pub smacna_ashrae_compliant: bool,
}

pub fn compute_vav_duct(id: u32, req: CreateVavDuctRequest) -> Result<VavDuctRecord, (StatusCode, String)> {
    let name = validate_name(&req.name)?;
    check_range(req.design_airflow_l_s, 50.0, 20000.0, "design_airflow_l_s")?;
    check_range(req.min_airflow_l_s, 10.0, 15000.0, "min_airflow_l_s")?;
    if req.min_airflow_l_s > req.design_airflow_l_s {
        return Err((StatusCode::BAD_REQUEST, "min_airflow_l_s must not exceed design_airflow_l_s".to_string()));
    }
    check_range(req.duct_width_mm, 150.0, 2400.0, "duct_width_mm")?;
    check_range(req.duct_height_mm, 150.0, 2400.0, "duct_height_mm")?;
    check_range(req.duct_length_m, 2.0, 500.0, "duct_length_m")?;
    check_range(req.minor_loss_k, 0.0, 50.0, "minor_loss_k")?;
    check_range(req.reheat_supply_temp_c, 15.0, 45.0, "reheat_supply_temp_c")?;
    check_range(req.primary_air_temp_c, 8.0, 20.0, "primary_air_temp_c")?;
    check_range(req.nc_rating, 15.0, 65.0, "nc_rating")?;

    let w_m = req.duct_width_mm / 1000.0;
    let h_m = req.duct_height_mm / 1000.0;
    let area_m2 = w_m * h_m;
    let dh_m = (2.0 * w_m * h_m) / (w_m + h_m);
    let q_m3_s = req.design_airflow_l_s / 1000.0;
    let duct_velocity_m_s = q_m3_s / area_m2;
    let reynolds_number = (duct_velocity_m_s * dh_m) / AIR_KINEMATIC_VISC_M2_S;
    let rel_roughness = (DUCT_ROUGHNESS_MM / 1000.0) / dh_m;
    let friction_factor = darcy_friction_3_regime(reynolds_number, rel_roughness);
    let dyn_press_pa = 0.5 * AIR_DENSITY_KG_M3 * duct_velocity_m_s * duct_velocity_m_s;
    let friction_gradient_pa_m = friction_factor * (1.0 / dh_m) * dyn_press_pa;
    let total_pressure_drop_pa = friction_gradient_pa_m * req.duct_length_m + req.minor_loss_k * dyn_press_pa;
    let turndown_ratio_pct = (req.min_airflow_l_s / req.design_airflow_l_s) * 100.0;
    let reheat_dt = (req.reheat_supply_temp_c - req.primary_air_temp_c).max(0.0);
    let reheat_capacity_kw = if matches!(req.terminal_type, VavTerminalType::CoolingOnlyVav) {
        0.0
    } else {
        (req.min_airflow_l_s / 1000.0) * AIR_DENSITY_KG_M3 * AIR_CP_KJ_KG_K * reheat_dt
    };

    let smacna_ashrae_compliant = duct_velocity_m_s <= 9.0
        && friction_gradient_pa_m <= 1.0
        && turndown_ratio_pct <= 30.0
        && req.nc_rating <= req.space_class.max_nc();

    Ok(VavDuctRecord {
        id,
        name,
        terminal_type: req.terminal_type,
        space_class: req.space_class,
        design_airflow_l_s: round2(req.design_airflow_l_s),
        min_airflow_l_s: round2(req.min_airflow_l_s),
        duct_width_mm: round2(req.duct_width_mm),
        duct_height_mm: round2(req.duct_height_mm),
        duct_length_m: round2(req.duct_length_m),
        minor_loss_k: round2(req.minor_loss_k),
        reheat_supply_temp_c: round2(req.reheat_supply_temp_c),
        primary_air_temp_c: round2(req.primary_air_temp_c),
        nc_rating: round2(req.nc_rating),
        locked: req.locked,
        hydraulic_diameter_mm: round2(dh_m * 1000.0),
        duct_velocity_m_s: round2(duct_velocity_m_s),
        reynolds_number: round2(reynolds_number),
        friction_factor: round4(friction_factor),
        friction_gradient_pa_m: round3(friction_gradient_pa_m),
        total_pressure_drop_pa: round2(total_pressure_drop_pa),
        turndown_ratio_pct: round2(turndown_ratio_pct),
        reheat_capacity_kw: round2(reheat_capacity_kw),
        smacna_ashrae_compliant,
    })
}

// ---------------------------------------------------------------------------
// ECO #351 — Air-Side Economizer & Psychrometrics (ASHRAE 90.1 §6.5.1)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EconomizerControl {
    #[serde(rename = "differential_enthalpy")]
    DifferentialEnthalpy,
    #[serde(rename = "fixed_enthalpy")]
    FixedEnthalpy,
    #[serde(rename = "differential_dry_bulb")]
    DifferentialDryBulb,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClimateZone {
    #[serde(rename = "zone_4a_mixed_humid")]
    Zone4AMixedHumid,
    #[serde(rename = "zone_5a_cool_humid")]
    Zone5ACoolHumid,
    #[serde(rename = "zone_3b_warm_dry")]
    Zone3BWarmDry,
}

impl ClimateZone {
    /// ASHRAE 90.1 Table 6.5.1.1.3 fixed enthalpy high-limit shutoff (kJ/kg).
    fn fixed_enthalpy_limit_kj_kg(self) -> f64 {
        match self {
            Self::Zone4AMixedHumid => 65.0,
            Self::Zone5ACoolHumid => 65.0,
            Self::Zone3BWarmDry => 70.0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateAirsideEconomizerRequest {
    pub name: String,
    pub economizer_control: EconomizerControl,
    pub climate_zone: ClimateZone,
    pub supply_airflow_l_s: f64,
    pub oa_dry_bulb_c: f64,
    pub oa_rel_humidity_pct: f64,
    pub ra_dry_bulb_c: f64,
    pub ra_rel_humidity_pct: f64,
    pub oa_fraction: f64,
    pub damper_leakage_cfm_ft2: f64,
    pub building_pressure_pa: f64,
    #[serde(default)]
    pub locked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AirsideEconomizerRecord {
    pub id: u32,
    pub name: String,
    pub economizer_control: EconomizerControl,
    pub climate_zone: ClimateZone,
    pub supply_airflow_l_s: f64,
    pub oa_dry_bulb_c: f64,
    pub oa_rel_humidity_pct: f64,
    pub ra_dry_bulb_c: f64,
    pub ra_rel_humidity_pct: f64,
    pub oa_fraction: f64,
    pub damper_leakage_cfm_ft2: f64,
    pub building_pressure_pa: f64,
    pub locked: bool,
    pub oa_enthalpy_kj_kg: f64,
    pub ra_enthalpy_kj_kg: f64,
    pub mixed_air_temp_c: f64,
    pub mixed_air_enthalpy_kj_kg: f64,
    pub economizer_free_cooling_active: bool,
    pub free_cooling_savings_kw: f64,
    pub ashrae_90_1_economizer_compliant: bool,
}

pub fn compute_airside_economizer(id: u32, req: CreateAirsideEconomizerRequest) -> Result<AirsideEconomizerRecord, (StatusCode, String)> {
    let name = validate_name(&req.name)?;
    check_range(req.supply_airflow_l_s, 200.0, 100000.0, "supply_airflow_l_s")?;
    check_range(req.oa_dry_bulb_c, -30.0, 50.0, "oa_dry_bulb_c")?;
    check_range(req.oa_rel_humidity_pct, 5.0, 100.0, "oa_rel_humidity_pct")?;
    check_range(req.ra_dry_bulb_c, 15.0, 35.0, "ra_dry_bulb_c")?;
    check_range(req.ra_rel_humidity_pct, 10.0, 90.0, "ra_rel_humidity_pct")?;
    check_range(req.oa_fraction, 0.05, 1.0, "oa_fraction")?;
    check_range(req.damper_leakage_cfm_ft2, 0.1, 20.0, "damper_leakage_cfm_ft2")?;
    check_range(req.building_pressure_pa, -25.0, 50.0, "building_pressure_pa")?;

    let (_w_oa, h_oa) = psychrometrics_w_h(req.oa_dry_bulb_c, req.oa_rel_humidity_pct);
    let (_w_ra, h_ra) = psychrometrics_w_h(req.ra_dry_bulb_c, req.ra_rel_humidity_pct);
    let mixed_air_temp_c = req.oa_fraction * req.oa_dry_bulb_c + (1.0 - req.oa_fraction) * req.ra_dry_bulb_c;
    let mixed_air_enthalpy_kj_kg = req.oa_fraction * h_oa + (1.0 - req.oa_fraction) * h_ra;

    let economizer_free_cooling_active = match req.economizer_control {
        EconomizerControl::DifferentialEnthalpy => h_oa < h_ra && req.oa_dry_bulb_c < req.ra_dry_bulb_c,
        EconomizerControl::FixedEnthalpy => h_oa <= req.climate_zone.fixed_enthalpy_limit_kj_kg() && req.oa_dry_bulb_c < req.ra_dry_bulb_c,
        EconomizerControl::DifferentialDryBulb => req.oa_dry_bulb_c < req.ra_dry_bulb_c,
    };
    let m_dot_kg_s = (req.supply_airflow_l_s / 1000.0) * AIR_DENSITY_KG_M3;
    let free_cooling_savings_kw =
        if economizer_free_cooling_active { m_dot_kg_s * (h_ra - mixed_air_enthalpy_kj_kg).max(0.0) } else { 0.0 };

    // ASHRAE 90.1 §6.5.1 + AMCA Class 1A damper leakage <= 4.0 cfm/ft² + positive building pressurization [12.5, 25.0] Pa
    let ashrae_90_1_economizer_compliant = req.damper_leakage_cfm_ft2 <= 4.0 && (12.5..=25.0).contains(&req.building_pressure_pa);

    Ok(AirsideEconomizerRecord {
        id,
        name,
        economizer_control: req.economizer_control,
        climate_zone: req.climate_zone,
        supply_airflow_l_s: round2(req.supply_airflow_l_s),
        oa_dry_bulb_c: round2(req.oa_dry_bulb_c),
        oa_rel_humidity_pct: round2(req.oa_rel_humidity_pct),
        ra_dry_bulb_c: round2(req.ra_dry_bulb_c),
        ra_rel_humidity_pct: round2(req.ra_rel_humidity_pct),
        oa_fraction: round3(req.oa_fraction),
        damper_leakage_cfm_ft2: round2(req.damper_leakage_cfm_ft2),
        building_pressure_pa: round2(req.building_pressure_pa),
        locked: req.locked,
        oa_enthalpy_kj_kg: round2(h_oa),
        ra_enthalpy_kj_kg: round2(h_ra),
        mixed_air_temp_c: round2(mixed_air_temp_c),
        mixed_air_enthalpy_kj_kg: round2(mixed_air_enthalpy_kj_kg),
        economizer_free_cooling_active,
        free_cooling_savings_kw: round2(free_cooling_savings_kw),
        ashrae_90_1_economizer_compliant,
    })
}

// ---------------------------------------------------------------------------
// State Operations (Canonical lock order: history.write() -> catalog.write())
// ---------------------------------------------------------------------------

pub(crate) fn list_ahu_doas_inner(state: &StudioState) -> Result<Vec<AhuDoasRecord>, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    Ok(cat.ahu_doas_units.clone())
}

pub(crate) fn create_ahu_doas_inner(
    state: &StudioState,
    role: Role,
    req: CreateAhuDoasRequest,
) -> Result<AhuDoasRecord, (StatusCode, String)> {
    require_editor(role)?;
    let mut rec = compute_ahu_doas(0, req)?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    if cat.ahu_doas_units.len() >= MAX_RECORDS {
        return Err((StatusCode::BAD_REQUEST, format!("ahu_doas_units limit ({MAX_RECORDS}) reached")));
    }
    let before = cat.ahu_doas_units.clone();
    rec.id = next_id(&cat.ahu_doas_units, |r| r.id)?;
    cat.ahu_doas_units.push(rec.clone());
    let after = cat.ahu_doas_units.clone();
    hist.push_undo(StudioCommand::AhuDoasUnitsChanged { before, after });
    Ok(rec)
}

pub(crate) fn delete_ahu_doas_inner(state: &StudioState, role: Role, id: u32) -> Result<AhuDoasRecord, (StatusCode, String)> {
    require_editor(role)?;
    if id == 0 {
        return Err((StatusCode::BAD_REQUEST, "id must be >= 1".to_string()));
    }
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let pos =
        cat.ahu_doas_units.iter().position(|r| r.id == id).ok_or_else(|| (StatusCode::NOT_FOUND, format!("AHU/DOAS {id} not found")))?;
    if cat.ahu_doas_units[pos].locked {
        return Err((StatusCode::CONFLICT, format!("AHU/DOAS {id} is locked")));
    }
    let before = cat.ahu_doas_units.clone();
    let removed = cat.ahu_doas_units.remove(pos);
    let after = cat.ahu_doas_units.clone();
    hist.push_undo(StudioCommand::AhuDoasUnitsChanged { before, after });
    Ok(removed)
}

pub(crate) fn list_vav_ducts_inner(state: &StudioState) -> Result<Vec<VavDuctRecord>, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    Ok(cat.vav_duct_systems.clone())
}

pub(crate) fn create_vav_duct_inner(
    state: &StudioState,
    role: Role,
    req: CreateVavDuctRequest,
) -> Result<VavDuctRecord, (StatusCode, String)> {
    require_editor(role)?;
    let mut rec = compute_vav_duct(0, req)?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    if cat.vav_duct_systems.len() >= MAX_RECORDS {
        return Err((StatusCode::BAD_REQUEST, format!("vav_duct_systems limit ({MAX_RECORDS}) reached")));
    }
    let before = cat.vav_duct_systems.clone();
    rec.id = next_id(&cat.vav_duct_systems, |r| r.id)?;
    cat.vav_duct_systems.push(rec.clone());
    let after = cat.vav_duct_systems.clone();
    hist.push_undo(StudioCommand::VavDuctSystemsChanged { before, after });
    Ok(rec)
}

pub(crate) fn delete_vav_duct_inner(state: &StudioState, role: Role, id: u32) -> Result<VavDuctRecord, (StatusCode, String)> {
    require_editor(role)?;
    if id == 0 {
        return Err((StatusCode::BAD_REQUEST, "id must be >= 1".to_string()));
    }
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let pos = cat
        .vav_duct_systems
        .iter()
        .position(|r| r.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("VAV duct system {id} not found")))?;
    if cat.vav_duct_systems[pos].locked {
        return Err((StatusCode::CONFLICT, format!("VAV duct system {id} is locked")));
    }
    let before = cat.vav_duct_systems.clone();
    let removed = cat.vav_duct_systems.remove(pos);
    let after = cat.vav_duct_systems.clone();
    hist.push_undo(StudioCommand::VavDuctSystemsChanged { before, after });
    Ok(removed)
}

pub(crate) fn list_airside_economizers_inner(state: &StudioState) -> Result<Vec<AirsideEconomizerRecord>, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    Ok(cat.airside_economizers.clone())
}

pub(crate) fn create_airside_economizer_inner(
    state: &StudioState,
    role: Role,
    req: CreateAirsideEconomizerRequest,
) -> Result<AirsideEconomizerRecord, (StatusCode, String)> {
    require_editor(role)?;
    let mut rec = compute_airside_economizer(0, req)?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    if cat.airside_economizers.len() >= MAX_RECORDS {
        return Err((StatusCode::BAD_REQUEST, format!("airside_economizers limit ({MAX_RECORDS}) reached")));
    }
    let before = cat.airside_economizers.clone();
    rec.id = next_id(&cat.airside_economizers, |r| r.id)?;
    cat.airside_economizers.push(rec.clone());
    let after = cat.airside_economizers.clone();
    hist.push_undo(StudioCommand::AirsideEconomizersChanged { before, after });
    Ok(rec)
}

pub(crate) fn delete_airside_economizer_inner(
    state: &StudioState,
    role: Role,
    id: u32,
) -> Result<AirsideEconomizerRecord, (StatusCode, String)> {
    require_editor(role)?;
    if id == 0 {
        return Err((StatusCode::BAD_REQUEST, "id must be >= 1".to_string()));
    }
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let pos = cat
        .airside_economizers
        .iter()
        .position(|r| r.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("Airside economizer {id} not found")))?;
    if cat.airside_economizers[pos].locked {
        return Err((StatusCode::CONFLICT, format!("Airside economizer {id} is locked")));
    }
    let before = cat.airside_economizers.clone();
    let removed = cat.airside_economizers.remove(pos);
    let after = cat.airside_economizers.clone();
    hist.push_undo(StudioCommand::AirsideEconomizersChanged { before, after });
    Ok(removed)
}

// ---------------------------------------------------------------------------
// Axum REST Handlers
// ---------------------------------------------------------------------------

pub(crate) async fn api_list_ahu_doas(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Vec<AhuDoasRecord>>, (StatusCode, String)> {
    require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(list_ahu_doas_inner(&state)?))
}

pub(crate) async fn api_create_ahu_doas(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateAhuDoasRequest>,
) -> Result<(StatusCode, Json<AhuDoasRecord>), (StatusCode, String)> {
    let (_, role) = require_studio_role_with_member_role(&state, &headers, Role::Editor)?;
    let rec = create_ahu_doas_inner(&state, role, req)?;
    Ok((StatusCode::CREATED, Json(rec)))
}

pub(crate) async fn api_delete_ahu_doas(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let (_, role) = require_studio_role_with_member_role(&state, &headers, Role::Editor)?;
    let removed = delete_ahu_doas_inner(&state, role, id)?;
    Ok(Json(json!({ "deleted": removed })))
}

pub(crate) async fn api_list_vav_ducts(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Vec<VavDuctRecord>>, (StatusCode, String)> {
    require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(list_vav_ducts_inner(&state)?))
}

pub(crate) async fn api_create_vav_duct(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateVavDuctRequest>,
) -> Result<(StatusCode, Json<VavDuctRecord>), (StatusCode, String)> {
    let (_, role) = require_studio_role_with_member_role(&state, &headers, Role::Editor)?;
    let rec = create_vav_duct_inner(&state, role, req)?;
    Ok((StatusCode::CREATED, Json(rec)))
}

pub(crate) async fn api_delete_vav_duct(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let (_, role) = require_studio_role_with_member_role(&state, &headers, Role::Editor)?;
    let removed = delete_vav_duct_inner(&state, role, id)?;
    Ok(Json(json!({ "deleted": removed })))
}

pub(crate) async fn api_list_airside_economizers(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Vec<AirsideEconomizerRecord>>, (StatusCode, String)> {
    require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(list_airside_economizers_inner(&state)?))
}

pub(crate) async fn api_create_airside_economizer(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateAirsideEconomizerRequest>,
) -> Result<(StatusCode, Json<AirsideEconomizerRecord>), (StatusCode, String)> {
    let (_, role) = require_studio_role_with_member_role(&state, &headers, Role::Editor)?;
    let rec = create_airside_economizer_inner(&state, role, req)?;
    Ok((StatusCode::CREATED, Json(rec)))
}

pub(crate) async fn api_delete_airside_economizer(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let (_, role) = require_studio_role_with_member_role(&state, &headers, Role::Editor)?;
    let removed = delete_airside_economizer_inner(&state, role, id)?;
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

pub(crate) fn mcp_manage_ahu_doas_erv(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let (action, rest) = extract_action_and_rest(args)?;
    match action.as_str() {
        "list" => {
            ensure_empty_args(&rest)?;
            let items = list_ahu_doas_inner(state)?;
            Ok(json!({ "items": items, "count": items.len() }))
        }
        "create" => {
            let req: CreateAhuDoasRequest =
                serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid AHU/DOAS payload: {e}")))?;
            let rec = create_ahu_doas_inner(state, role, req)?;
            serde_json::to_value(rec).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        }
        "delete" => {
            let id = parse_mcp_id(&rest)?;
            let removed = delete_ahu_doas_inner(state, role, id)?;
            Ok(json!({ "deleted": removed }))
        }
        _ => Err((StatusCode::BAD_REQUEST, format!("unknown action '{action}'"))),
    }
}

pub(crate) fn mcp_manage_vav_duct_static(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let (action, rest) = extract_action_and_rest(args)?;
    match action.as_str() {
        "list" => {
            ensure_empty_args(&rest)?;
            let items = list_vav_ducts_inner(state)?;
            Ok(json!({ "items": items, "count": items.len() }))
        }
        "create" => {
            let req: CreateVavDuctRequest =
                serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid VAV duct payload: {e}")))?;
            let rec = create_vav_duct_inner(state, role, req)?;
            serde_json::to_value(rec).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        }
        "delete" => {
            let id = parse_mcp_id(&rest)?;
            let removed = delete_vav_duct_inner(state, role, id)?;
            Ok(json!({ "deleted": removed }))
        }
        _ => Err((StatusCode::BAD_REQUEST, format!("unknown action '{action}'"))),
    }
}

pub(crate) fn mcp_manage_airside_economizer(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let (action, rest) = extract_action_and_rest(args)?;
    match action.as_str() {
        "list" => {
            ensure_empty_args(&rest)?;
            let items = list_airside_economizers_inner(state)?;
            Ok(json!({ "items": items, "count": items.len() }))
        }
        "create" => {
            let req: CreateAirsideEconomizerRequest =
                serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid economizer payload: {e}")))?;
            let rec = create_airside_economizer_inner(state, role, req)?;
            serde_json::to_value(rec).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        }
        "delete" => {
            let id = parse_mcp_id(&rest)?;
            let removed = delete_airside_economizer_inner(state, role, id)?;
            Ok(json!({ "deleted": removed }))
        }
        _ => Err((StatusCode::BAD_REQUEST, format!("unknown action '{action}'"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phase116_unit_full_nan_inf_sweep_darcy_continuity_and_psychrometrics() {
        // 3-regime Darcy-Weisbach boundary continuity at Re = 2300 and Re = 4000
        let rr = 0.0002;
        let f_lam_lo = darcy_friction_3_regime(2299.9, rr);
        let f_lam_hi = darcy_friction_3_regime(2300.1, rr);
        assert!((f_lam_lo - f_lam_hi).abs() < 1e-4, "discontinuity at Re=2300: {f_lam_lo} vs {f_lam_hi}");
        let f_turb_lo = darcy_friction_3_regime(3999.9, rr);
        let f_turb_hi = darcy_friction_3_regime(4000.1, rr);
        assert!((f_turb_lo - f_turb_hi).abs() < 1e-4, "discontinuity at Re=4000: {f_turb_lo} vs {f_turb_hi}");

        // Psychrometrics sanity: 25 C, 50% RH -> h ~ 50.3 kJ/kg
        let (w25, h25) = psychrometrics_w_h(25.0, 50.0);
        assert!((w25 - 0.0099).abs() < 0.001, "unexpected W={w25}");
        assert!((h25 - 50.3).abs() < 1.0, "unexpected h={h25}");

        // Full NaN / +Inf / -Inf sweep across AHU, VAV, and ECO
        let base_ahu = CreateAhuDoasRequest {
            name: "AHU-1".to_string(),
            unit_type: AhuUnitType::DoasDedicatedOa,
            erv_type: ErvType::EnthalpyWheel,
            supply_airflow_l_s: 5000.0,
            outdoor_air_fraction: 1.0,
            coil_face_area_m2: 2.4,
            total_static_pressure_pa: 650.0,
            fan_total_efficiency: 0.72,
            motor_efficiency: 0.94,
            erv_sensible_eff: 0.78,
            erv_latent_eff: 0.72,
            oa_temp_c: 35.0,
            exhaust_temp_c: 24.0,
            merv_rating: 14,
            locked: false,
        };
        assert!(compute_ahu_doas(1, base_ahu.clone()).unwrap().ashrae_90_1_compliant);
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            for idx in 0..10 {
                let mut r = base_ahu.clone();
                match idx {
                    0 => r.supply_airflow_l_s = bad,
                    1 => r.outdoor_air_fraction = bad,
                    2 => r.coil_face_area_m2 = bad,
                    3 => r.total_static_pressure_pa = bad,
                    4 => r.fan_total_efficiency = bad,
                    5 => r.motor_efficiency = bad,
                    6 => r.erv_sensible_eff = bad,
                    7 => r.erv_latent_eff = bad,
                    8 => r.oa_temp_c = bad,
                    _ => r.exhaust_temp_c = bad,
                }
                assert!(compute_ahu_doas(1, r).is_err());
            }
        }

        let base_vav = CreateVavDuctRequest {
            name: "VAV-1".to_string(),
            terminal_type: VavTerminalType::SingleDuctReheat,
            space_class: VavSpaceClass::OfficeOpen,
            design_airflow_l_s: 1200.0,
            min_airflow_l_s: 300.0,
            duct_width_mm: 600.0,
            duct_height_mm: 400.0,
            duct_length_m: 45.0,
            minor_loss_k: 3.5,
            reheat_supply_temp_c: 32.0,
            primary_air_temp_c: 13.0,
            nc_rating: 32.0,
            locked: false,
        };
        assert!(compute_vav_duct(1, base_vav.clone()).unwrap().smacna_ashrae_compliant);
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            for idx in 0..9 {
                let mut r = base_vav.clone();
                match idx {
                    0 => r.design_airflow_l_s = bad,
                    1 => r.min_airflow_l_s = bad,
                    2 => r.duct_width_mm = bad,
                    3 => r.duct_height_mm = bad,
                    4 => r.duct_length_m = bad,
                    5 => r.minor_loss_k = bad,
                    6 => r.reheat_supply_temp_c = bad,
                    7 => r.primary_air_temp_c = bad,
                    _ => r.nc_rating = bad,
                }
                assert!(compute_vav_duct(1, r).is_err());
            }
        }

        let base_eco = CreateAirsideEconomizerRequest {
            name: "ECO-1".to_string(),
            economizer_control: EconomizerControl::DifferentialEnthalpy,
            climate_zone: ClimateZone::Zone4AMixedHumid,
            supply_airflow_l_s: 8000.0,
            oa_dry_bulb_c: 16.0,
            oa_rel_humidity_pct: 55.0,
            ra_dry_bulb_c: 24.0,
            ra_rel_humidity_pct: 50.0,
            oa_fraction: 0.75,
            damper_leakage_cfm_ft2: 3.0,
            building_pressure_pa: 18.0,
            locked: false,
        };
        assert!(compute_airside_economizer(1, base_eco.clone()).unwrap().ashrae_90_1_economizer_compliant);
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            for idx in 0..8 {
                let mut r = base_eco.clone();
                match idx {
                    0 => r.supply_airflow_l_s = bad,
                    1 => r.oa_dry_bulb_c = bad,
                    2 => r.oa_rel_humidity_pct = bad,
                    3 => r.ra_dry_bulb_c = bad,
                    4 => r.ra_rel_humidity_pct = bad,
                    5 => r.oa_fraction = bad,
                    6 => r.damper_leakage_cfm_ft2 = bad,
                    _ => r.building_pressure_pa = bad,
                }
                assert!(compute_airside_economizer(1, r).is_err());
            }
        }
    }
}
