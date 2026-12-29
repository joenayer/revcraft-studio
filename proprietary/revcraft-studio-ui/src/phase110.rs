//! Phase 110: Commercial Ice Rink, Refrigeration Floor Slab & Arena Dehumidification Systems Suite
//! (330 -> 333 MCP tools):
//! - IS #331: `revcraft_manage_ice_rink_slab_piping` (`/api/studio/ice-rink/slab-piping-systems`)
//!   ASHRAE Refrigeration Handbook Ch. 44 ice-sheet thermal load & secondary-coolant floor piping:
//!   convective air-to-ice transfer, Lewis-analogy latent condensation load, Stefan-Boltzmann
//!   ceiling-to-ice longwave radiation with low-e ceiling emissivity, lighting + Zamboni resurfacing
//!   heat load, 3-regime Darcy-Weisbach secondary-coolant header hydraulics (`mep-network-hardy-cross`),
//!   pump wire power, sport-profile ice temperature bands, and ASHRAE Ch. 44 compliance.
//! - ID #332: `revcraft_manage_ice_arena_dehumidification` (`/api/studio/ice-rink/dehumidification-units`)
//!   ASHRAE Ch. 44 & ANSI/ASHRAE 62.1 ice arena desiccant dehumidification & fog/condensation control:
//!   Magnus-Tetens arena dew point (<= 4.5 C ceiling), RH (<= 55%), spectator + outdoor air +
//!   infiltration + resurfacing moisture loads, ASHRAE 62.1 outdoor air ventilation floor, and
//!   fossil-fuel vs electric ice-resurfacer exhaust ventilation verification.
//! - FH #333: `revcraft_manage_rink_subfloor_heat_recovery` (`/api/studio/ice-rink/subfloor-heat-recovery`)
//!   ASHRAE Ch. 44 sub-floor frost-heave prevention & refrigeration condenser waste-heat recovery:
//!   sub-slab XPS insulation R-value (>= 1.76 m²·K/W), conductive sub-soil heat loss with 15% safety
//!   factor, propylene-glycol freeze point (<= -15 C), condenser heat rejection & recovery utilization
//!   (sub-floor + DHW/snow-melt pit), and annual avoided natural-gas CO2e emissions.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use revcraft_cloud_workshare::Role;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::f64::consts::PI;

use crate::{StudioCommand, StudioState, require_studio_role};

const MAX_RECORDS: usize = 512;
const HDPE_ROUGHNESS_M: f64 = 7.0e-6;
const STEFAN_BOLTZMANN: f64 = 5.670374419e-8;
const ICE_EMISSIVITY: f64 = 0.96;
const PUMP_WIRE_EFFICIENCY: f64 = 0.72;
const HEADER_MINOR_ALLOWANCE_KPA: f64 = 45.0;
const AIR_DENSITY_KG_M3: f64 = 1.225;
const NATURAL_GAS_BOILER_EFF: f64 = 0.85;
const NATURAL_GAS_CO2E_T_PER_MWH: f64 = 0.181; // numerically equal to 0.181 kg CO2e / kWh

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
    if trimmed.is_empty() || trimmed.chars().count() > 120 {
        return Err((StatusCode::BAD_REQUEST, "name must be 1..=120 characters".to_string()));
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

/// Saturation vapor pressure over liquid water (kPa) via Tetens equation.
fn sat_vapor_pressure_water_kpa(temp_c: f64) -> f64 {
    0.61078 * ((17.27 * temp_c) / (temp_c + 237.3)).exp()
}

/// Saturation vapor pressure over ice (kPa) via Buck/Tetens sublimation form (T <= 0 C).
fn sat_vapor_pressure_ice_kpa(temp_c: f64) -> f64 {
    0.61115 * ((22.452 * temp_c) / (temp_c + 272.55)).exp()
}

/// Dew-point temperature (C) via Magnus-Tetens inversion.
fn dew_point_c(temp_c: f64, rh_pct: f64) -> f64 {
    let rh = (rh_pct / 100.0).clamp(0.01, 1.0);
    let gamma = (17.27 * temp_c) / (temp_c + 237.3) + rh.ln();
    (237.3 * gamma) / (17.27 - gamma)
}

/// Humidity ratio (g_water / kg_dry_air) at standard 101.325 kPa barometric pressure.
fn humidity_ratio_g_kg(temp_c: f64, rh_pct: f64) -> f64 {
    let pv = sat_vapor_pressure_water_kpa(temp_c) * (rh_pct / 100.0);
    let denom = (101.325 - pv).max(1.0);
    621.945 * pv / denom
}

/// 3-regime Darcy-Weisbach friction factor (`mep-network-hardy-cross`).
fn darcy_friction_factor(re: f64, rel_roughness: f64) -> f64 {
    if re <= 0.0 {
        return 0.0;
    }
    if re < 2300.0 {
        64.0 / re
    } else if re <= 4000.0 {
        let f_lam = 64.0 / 2300.0;
        let f_turb = swamee_jain(4000.0, rel_roughness);
        let t = (re - 2300.0) / 1700.0;
        f_lam + t * (f_turb - f_lam)
    } else {
        swamee_jain(re, rel_roughness)
    }
}

fn swamee_jain(re: f64, rel_roughness: f64) -> f64 {
    let term = (rel_roughness / 3.7) + (5.74 / re.powf(0.9));
    0.25 / term.log10().powi(2)
}

// ============================================================================
// IS #331: Ice Rink Refrigeration Floor Slab & Brine Piping
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IceRinkProfile {
    NhlHockey,
    IihfOlympic,
    FigureSkating,
    CurlingSheet,
    RecreationalPublic,
}

impl IceRinkProfile {
    fn ice_temp_band_c(self) -> (f64, f64) {
        match self {
            Self::NhlHockey | Self::IihfOlympic => (-6.5, -4.0),
            Self::FigureSkating => (-5.0, -3.0),
            Self::CurlingSheet => (-5.5, -3.5),
            Self::RecreationalPublic => (-5.5, -2.5),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SecondaryCoolant {
    CalciumChlorideBrine,
    PropyleneGlycol,
    Co2Secondary,
    AmmoniaDirect,
}

impl SecondaryCoolant {
    /// Returns conceptual single-phase liquid (density kg/m3, specific heat kJ/(kg·K), dynamic viscosity Pa·s) at -10 C.
    /// Note: Co2Secondary and AmmoniaDirect are modeled with single-phase sensible cp*dT header sizing
    /// for uniform conceptual comparison against brine/glycol secondary loops.
    fn fluid_props(self) -> (f64, f64, f64) {
        match self {
            Self::CalciumChlorideBrine => (1200.0, 2.95, 3.8e-3),
            Self::PropyleneGlycol => (1045.0, 3.55, 8.5e-3),
            Self::Co2Secondary => (985.0, 2.25, 1.2e-4),
            Self::AmmoniaDirect => (652.0, 4.56, 1.9e-4),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateIceRinkSlabPipingRequest {
    pub name: String,
    pub profile: IceRinkProfile,
    pub coolant: SecondaryCoolant,
    pub ice_length_m: f64,
    pub ice_width_m: f64,
    pub ice_surface_temp_c: f64,
    pub arena_air_temp_c: f64,
    pub arena_rh_pct: f64,
    pub ceiling_temp_c: f64,
    pub ceiling_emissivity: f64,
    pub lighting_power_w_m2: f64,
    pub resurfacing_events_per_day: u32,
    pub brine_delta_t_c: f64,
    pub header_pipe_dn_mm: f64,
    pub loop_equiv_length_m: f64,
    pub installed_refrigeration_kw: f64,
    #[serde(default)]
    pub locked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IceRinkSlabPipingRecord {
    pub id: u32,
    pub name: String,
    pub profile: IceRinkProfile,
    pub coolant: SecondaryCoolant,
    pub ice_length_m: f64,
    pub ice_width_m: f64,
    pub ice_area_m2: f64,
    pub ice_surface_temp_c: f64,
    pub arena_air_temp_c: f64,
    pub arena_rh_pct: f64,
    pub ceiling_temp_c: f64,
    pub ceiling_emissivity: f64,
    pub lighting_power_w_m2: f64,
    pub resurfacing_events_per_day: u32,
    pub brine_delta_t_c: f64,
    pub header_pipe_dn_mm: f64,
    pub loop_equiv_length_m: f64,
    pub installed_refrigeration_kw: f64,
    pub convective_load_kw: f64,
    pub latent_condensation_load_kw: f64,
    pub radiation_load_kw: f64,
    pub lighting_resurfacing_load_kw: f64,
    pub total_peak_load_kw: f64,
    pub total_peak_load_tr: f64,
    pub brine_flow_l_s: f64,
    pub brine_velocity_m_s: f64,
    pub reynolds_number: f64,
    pub darcy_friction_factor: f64,
    pub loop_head_loss_kpa: f64,
    pub pump_power_kw: f64,
    pub ice_temp_compliant: bool,
    pub ashrae_ch44_compliant: bool,
    pub locked: bool,
}

fn compute_ice_rink_slab_piping(id: u32, req: &CreateIceRinkSlabPipingRequest) -> Result<IceRinkSlabPipingRecord, (StatusCode, String)> {
    let name = validate_name(&req.name)?;
    check_range(req.ice_length_m, 10.0, 100.0, "ice_length_m")?;
    check_range(req.ice_width_m, 4.0, 60.0, "ice_width_m")?;
    check_range(req.ice_surface_temp_c, -12.0, -1.0, "ice_surface_temp_c")?;
    check_range(req.arena_air_temp_c, 4.0, 26.0, "arena_air_temp_c")?;
    check_range(req.arena_rh_pct, 20.0, 85.0, "arena_rh_pct")?;
    check_range(req.ceiling_temp_c, 5.0, 35.0, "ceiling_temp_c")?;
    check_range(req.ceiling_emissivity, 0.03, 0.95, "ceiling_emissivity")?;
    check_range(req.lighting_power_w_m2, 1.0, 60.0, "lighting_power_w_m2")?;
    if req.resurfacing_events_per_day == 0 || req.resurfacing_events_per_day > 30 {
        return Err((StatusCode::BAD_REQUEST, "resurfacing_events_per_day must be in 1..=30".to_string()));
    }
    check_range(req.brine_delta_t_c, 0.3, 4.0, "brine_delta_t_c")?;
    check_range(req.header_pipe_dn_mm, 25.0, 350.0, "header_pipe_dn_mm")?;
    check_range(req.loop_equiv_length_m, 20.0, 600.0, "loop_equiv_length_m")?;
    check_range(req.installed_refrigeration_kw, 20.0, 3000.0, "installed_refrigeration_kw")?;

    let ice_area_m2 = req.ice_length_m * req.ice_width_m;
    // Convective air-to-ice heat transfer (ASHRAE Ch. 44 h_c ~ 6.5 W/(m2*K))
    let convective_load_kw = 6.5 * ice_area_m2 * (req.arena_air_temp_c - req.ice_surface_temp_c).max(0.0) / 1000.0;

    // Latent condensation load on ice via Lewis analogy (15.5 W/(m2*kPa))
    let pv_air = sat_vapor_pressure_water_kpa(req.arena_air_temp_c) * (req.arena_rh_pct / 100.0);
    let pv_ice = sat_vapor_pressure_ice_kpa(req.ice_surface_temp_c);
    let latent_condensation_load_kw = 15.5 * ice_area_m2 * (pv_air - pv_ice).max(0.0) / 1000.0;

    // Overhead ceiling-to-ice Stefan-Boltzmann longwave radiation
    let eps_eff = 1.0 / ((1.0 / req.ceiling_emissivity) + (1.0 / ICE_EMISSIVITY) - 1.0);
    let t_ceil_k = req.ceiling_temp_c + 273.15;
    let t_ice_k = req.ice_surface_temp_c + 273.15;
    let rad_w_m2 = STEFAN_BOLTZMANN * eps_eff * (t_ceil_k.powi(4) - t_ice_k.powi(4)).max(0.0);
    let radiation_load_kw = rad_w_m2 * ice_area_m2 / 1000.0;

    // Lighting absorption (0.85 factor) + daily-averaged Zamboni floodwater heat load
    // (500 L/event at 55 C -> ice_surface_temp_c + latent 334 kJ/kg) included in peak sizing
    let lighting_kw = req.lighting_power_w_m2 * 0.85 * ice_area_m2 / 1000.0;
    let energy_per_resurface_kj = 500.0 * (4.184 * 55.0 + 334.0 + 2.1 * req.ice_surface_temp_c.abs());
    let resurfacing_kw = (f64::from(req.resurfacing_events_per_day) * energy_per_resurface_kj) / 86_400.0;
    let lighting_resurfacing_load_kw = lighting_kw + resurfacing_kw;

    // Add 10% sub-floor conduction & skater activity allowance
    let total_peak_load_kw = (convective_load_kw + latent_condensation_load_kw + radiation_load_kw + lighting_resurfacing_load_kw) * 1.10;
    let total_peak_load_tr = total_peak_load_kw / 3.51685;

    // Secondary-coolant floor header hydraulics (3-regime Darcy-Weisbach)
    let (rho, cp, mu) = req.coolant.fluid_props();
    let mass_flow_kg_s = total_peak_load_kw / (cp * req.brine_delta_t_c);
    let vol_flow_m3_s = mass_flow_kg_s / rho;
    let brine_flow_l_s = vol_flow_m3_s * 1000.0;

    let d_m = req.header_pipe_dn_mm / 1000.0;
    let area_pipe = PI * 0.25 * d_m * d_m;
    let brine_velocity_m_s = vol_flow_m3_s / area_pipe;
    let reynolds_number = (rho * brine_velocity_m_s * d_m) / mu;
    let darcy_f = darcy_friction_factor(reynolds_number, HDPE_ROUGHNESS_M / d_m);
    let pipe_loss_kpa = darcy_f * (req.loop_equiv_length_m / d_m) * (0.5 * rho * brine_velocity_m_s * brine_velocity_m_s) / 1000.0;
    let loop_head_loss_kpa = pipe_loss_kpa + HEADER_MINOR_ALLOWANCE_KPA;
    let pump_power_kw = (vol_flow_m3_s * loop_head_loss_kpa) / PUMP_WIRE_EFFICIENCY;

    let (t_min, t_max) = req.profile.ice_temp_band_c();
    let ice_temp_compliant = req.ice_surface_temp_c >= t_min && req.ice_surface_temp_c <= t_max;
    let ashrae_ch44_compliant = ice_temp_compliant
        && req.brine_delta_t_c <= 1.1
        && brine_velocity_m_s <= 1.5
        && req.installed_refrigeration_kw >= total_peak_load_kw
        && req.ceiling_emissivity <= 0.15;

    Ok(IceRinkSlabPipingRecord {
        id,
        name,
        profile: req.profile,
        coolant: req.coolant,
        ice_length_m: round2(req.ice_length_m),
        ice_width_m: round2(req.ice_width_m),
        ice_area_m2: round2(ice_area_m2),
        ice_surface_temp_c: round2(req.ice_surface_temp_c),
        arena_air_temp_c: round2(req.arena_air_temp_c),
        arena_rh_pct: round2(req.arena_rh_pct),
        ceiling_temp_c: round2(req.ceiling_temp_c),
        ceiling_emissivity: round3(req.ceiling_emissivity),
        lighting_power_w_m2: round2(req.lighting_power_w_m2),
        resurfacing_events_per_day: req.resurfacing_events_per_day,
        brine_delta_t_c: round2(req.brine_delta_t_c),
        header_pipe_dn_mm: round2(req.header_pipe_dn_mm),
        loop_equiv_length_m: round2(req.loop_equiv_length_m),
        installed_refrigeration_kw: round2(req.installed_refrigeration_kw),
        convective_load_kw: round2(convective_load_kw),
        latent_condensation_load_kw: round2(latent_condensation_load_kw),
        radiation_load_kw: round2(radiation_load_kw),
        lighting_resurfacing_load_kw: round2(lighting_resurfacing_load_kw),
        total_peak_load_kw: round2(total_peak_load_kw),
        total_peak_load_tr: round2(total_peak_load_tr),
        brine_flow_l_s: round2(brine_flow_l_s),
        brine_velocity_m_s: round3(brine_velocity_m_s),
        reynolds_number: round2(reynolds_number),
        darcy_friction_factor: round4(darcy_f),
        loop_head_loss_kpa: round2(loop_head_loss_kpa),
        pump_power_kw: round2(pump_power_kw),
        ice_temp_compliant,
        ashrae_ch44_compliant,
        locked: req.locked,
    })
}

pub async fn api_list_ice_rink_slab_piping(State(state): State<StudioState>, headers: HeaderMap) -> (StatusCode, Json<Value>) {
    if let Err(e) = require_studio_role(&state, &headers, Role::Viewer) {
        return err_resp(e.0, e.1);
    }
    let cat = match state.catalog.read() {
        Ok(c) => c,
        Err(_) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()),
    };
    (StatusCode::OK, Json(json!(cat.ice_rink_slab_piping)))
}

pub async fn api_create_ice_rink_slab_piping(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateIceRinkSlabPipingRequest>,
) -> (StatusCode, Json<Value>) {
    if let Err(e) = require_studio_role(&state, &headers, Role::Editor) {
        return err_resp(e.0, e.1);
    }
    let preview = match compute_ice_rink_slab_piping(1, &req) {
        Ok(r) => r,
        Err((s, m)) => return err_resp(s, m),
    };
    let mut hist = match state.history.write() {
        Ok(h) => h,
        Err(_) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()),
    };
    let mut cat = match state.catalog.write() {
        Ok(c) => c,
        Err(_) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()),
    };
    if cat.ice_rink_slab_piping.len() >= MAX_RECORDS {
        return err_resp(StatusCode::BAD_REQUEST, format!("limit of {MAX_RECORDS} ice rink slab piping records reached"));
    }
    let id = match next_id(&cat.ice_rink_slab_piping, |r| r.id) {
        Ok(i) => i,
        Err((s, m)) => return err_resp(s, m),
    };
    let mut record = preview;
    record.id = id;
    let before = cat.ice_rink_slab_piping.clone();
    cat.ice_rink_slab_piping.push(record.clone());
    let after = cat.ice_rink_slab_piping.clone();
    hist.push_undo(StudioCommand::IceRinkSlabPipingMutated { before, after });
    (StatusCode::CREATED, Json(json!(record)))
}

pub async fn api_delete_ice_rink_slab_piping(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> (StatusCode, Json<Value>) {
    if let Err(e) = require_studio_role(&state, &headers, Role::Editor) {
        return err_resp(e.0, e.1);
    }
    if id == 0 {
        return err_resp(StatusCode::BAD_REQUEST, "id must be >= 1".to_string());
    }
    let mut hist = match state.history.write() {
        Ok(h) => h,
        Err(_) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()),
    };
    let mut cat = match state.catalog.write() {
        Ok(c) => c,
        Err(_) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()),
    };
    if let Some(pos) = cat.ice_rink_slab_piping.iter().position(|r| r.id == id) {
        if cat.ice_rink_slab_piping[pos].locked {
            return err_resp(StatusCode::CONFLICT, format!("ice rink slab piping {id} is locked"));
        }
        let before = cat.ice_rink_slab_piping.clone();
        let removed = cat.ice_rink_slab_piping.remove(pos);
        let after = cat.ice_rink_slab_piping.clone();
        hist.push_undo(StudioCommand::IceRinkSlabPipingMutated { before, after });
        (StatusCode::OK, Json(json!({ "deleted": removed })))
    } else {
        err_resp(StatusCode::NOT_FOUND, format!("ice rink slab piping {id} not found"))
    }
}

pub fn mcp_manage_ice_rink_slab_piping(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let action = args.get("action").and_then(Value::as_str).unwrap_or("list");
    match action {
        "list" => {
            let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
            Ok(json!({ "items": cat.ice_rink_slab_piping }))
        }
        "create" => {
            require_editor(role)?;
            let mut obj = args.as_object().cloned().ok_or_else(|| (StatusCode::BAD_REQUEST, "arguments must be an object".to_string()))?;
            obj.remove("action");
            let req: CreateIceRinkSlabPipingRequest =
                serde_json::from_value(Value::Object(obj)).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid arguments: {e}")))?;
            let preview = compute_ice_rink_slab_piping(1, &req)?;
            let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
            let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
            if cat.ice_rink_slab_piping.len() >= MAX_RECORDS {
                return Err((StatusCode::BAD_REQUEST, format!("limit of {MAX_RECORDS} ice rink slab piping records reached")));
            }
            let id = next_id(&cat.ice_rink_slab_piping, |r| r.id)?;
            let mut record = preview;
            record.id = id;
            let before = cat.ice_rink_slab_piping.clone();
            cat.ice_rink_slab_piping.push(record.clone());
            let after = cat.ice_rink_slab_piping.clone();
            hist.push_undo(StudioCommand::IceRinkSlabPipingMutated { before, after });
            Ok(json!(record))
        }
        "delete" => {
            require_editor(role)?;
            let id = args.get("id").and_then(Value::as_u64).and_then(|v| u32::try_from(v).ok()).unwrap_or(0);
            if id == 0 {
                return Err((StatusCode::BAD_REQUEST, "id must be >= 1".to_string()));
            }
            let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
            let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
            if let Some(pos) = cat.ice_rink_slab_piping.iter().position(|r| r.id == id) {
                if cat.ice_rink_slab_piping[pos].locked {
                    return Err((StatusCode::CONFLICT, format!("ice rink slab piping {id} is locked")));
                }
                let before = cat.ice_rink_slab_piping.clone();
                let removed = cat.ice_rink_slab_piping.remove(pos);
                let after = cat.ice_rink_slab_piping.clone();
                hist.push_undo(StudioCommand::IceRinkSlabPipingMutated { before, after });
                Ok(json!({ "deleted": removed }))
            } else {
                Err((StatusCode::NOT_FOUND, format!("ice rink slab piping {id} not found")))
            }
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{other}'; expected list, create, or delete"))),
    }
}

// ============================================================================
// ID #332: Ice Arena Desiccant Dehumidification & Fog Prevention
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArenaUsageProfile {
    CompetitionSpectator,
    PracticeTraining,
    CurlingClub,
    MultiPurposeArena,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResurfacerFuel {
    ElectricBattery,
    PropaneLpg,
    NaturalGasCng,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateIceArenaDehumidificationRequest {
    pub name: String,
    pub profile: ArenaUsageProfile,
    pub resurfacer_fuel: ResurfacerFuel,
    pub arena_floor_area_m2: f64,
    pub ice_surface_temp_c: f64,
    pub arena_air_temp_c: f64,
    pub arena_rh_pct: f64,
    pub spectator_count: u32,
    pub outdoor_air_l_s: f64,
    pub outdoor_humidity_ratio_g_kg: f64,
    pub infiltration_ach: f64,
    pub arena_volume_m3: f64,
    pub resurfacer_exhaust_l_s: f64,
    pub desiccant_mrc_kg_h: f64,
    #[serde(default)]
    pub locked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IceArenaDehumidificationRecord {
    pub id: u32,
    pub name: String,
    pub profile: ArenaUsageProfile,
    pub resurfacer_fuel: ResurfacerFuel,
    pub arena_floor_area_m2: f64,
    pub ice_surface_temp_c: f64,
    pub arena_air_temp_c: f64,
    pub arena_rh_pct: f64,
    pub spectator_count: u32,
    pub outdoor_air_l_s: f64,
    pub outdoor_humidity_ratio_g_kg: f64,
    pub infiltration_ach: f64,
    pub arena_volume_m3: f64,
    pub resurfacer_exhaust_l_s: f64,
    pub desiccant_mrc_kg_h: f64,
    pub arena_dew_point_c: f64,
    pub dew_point_margin_c: f64,
    pub indoor_humidity_ratio_g_kg: f64,
    pub spectator_moisture_kg_h: f64,
    pub ventilation_infiltration_moisture_kg_h: f64,
    pub resurfacing_moisture_kg_h: f64,
    pub total_moisture_load_kg_h: f64,
    pub min_oa_required_l_s: f64,
    pub min_resurfacer_exhaust_l_s: f64,
    pub mrc_utilization_pct: f64,
    pub fog_risk_controlled: bool,
    pub ashrae_62_1_compliant: bool,
    pub locked: bool,
}

fn compute_ice_arena_dehumidification(
    id: u32,
    req: &CreateIceArenaDehumidificationRequest,
) -> Result<IceArenaDehumidificationRecord, (StatusCode, String)> {
    let name = validate_name(&req.name)?;
    check_range(req.arena_floor_area_m2, 400.0, 15_000.0, "arena_floor_area_m2")?;
    check_range(req.ice_surface_temp_c, -12.0, -1.0, "ice_surface_temp_c")?;
    check_range(req.arena_air_temp_c, 4.0, 26.0, "arena_air_temp_c")?;
    check_range(req.arena_rh_pct, 20.0, 85.0, "arena_rh_pct")?;
    if req.spectator_count > 25_000 {
        return Err((StatusCode::BAD_REQUEST, "spectator_count must be in 0..=25000".to_string()));
    }
    check_range(req.outdoor_air_l_s, 200.0, 150_000.0, "outdoor_air_l_s")?;
    check_range(req.outdoor_humidity_ratio_g_kg, 1.0, 28.0, "outdoor_humidity_ratio_g_kg")?;
    check_range(req.infiltration_ach, 0.05, 2.0, "infiltration_ach")?;
    check_range(req.arena_volume_m3, 2_000.0, 250_000.0, "arena_volume_m3")?;
    check_range(req.resurfacer_exhaust_l_s, 0.0, 50_000.0, "resurfacer_exhaust_l_s")?;
    check_range(req.desiccant_mrc_kg_h, 5.0, 1_500.0, "desiccant_mrc_kg_h")?;

    let arena_dp = dew_point_c(req.arena_air_temp_c, req.arena_rh_pct);
    let dew_point_margin_c = 4.5 - arena_dp;
    let w_in = humidity_ratio_g_kg(req.arena_air_temp_c, req.arena_rh_pct);
    let delta_w_kg_kg = ((req.outdoor_humidity_ratio_g_kg - w_in).max(0.0)) / 1000.0;

    // Spectator moisture generation: 0.045 kg/h per seated spectator
    let spectator_moisture_kg_h = f64::from(req.spectator_count) * 0.045;
    // Outdoor air + infiltration moisture load
    let oa_m3_h = req.outdoor_air_l_s * 3.6;
    let inf_m3_h = req.infiltration_ach * req.arena_volume_m3;
    let ventilation_infiltration_moisture_kg_h = (oa_m3_h + inf_m3_h) * AIR_DENSITY_KG_M3 * delta_w_kg_kg;
    // Resurfacing vapor burst allowance (5.0 kg/h competition/multi-purpose, 3.5 kg/h practice, 2.0 kg/h curling)
    let resurfacing_moisture_kg_h = match req.profile {
        ArenaUsageProfile::CurlingClub => 2.0,
        ArenaUsageProfile::PracticeTraining => 3.5,
        ArenaUsageProfile::CompetitionSpectator | ArenaUsageProfile::MultiPurposeArena => 5.0,
    };
    let total_moisture_load_kg_h = spectator_moisture_kg_h + ventilation_infiltration_moisture_kg_h + resurfacing_moisture_kg_h;

    // ASHRAE 62.1 Table 6-1 Sports Arena OA: 2.5 L/s·person + 0.3 L/s·m2
    let min_oa_required_l_s = f64::from(req.spectator_count) * 2.5 + req.arena_floor_area_m2 * 0.3;
    // Fossil-fuel resurfacer CO/NO2 exhaust: 1.5 L/s·m2 vs 0 for electric battery
    let min_resurfacer_exhaust_l_s = match req.resurfacer_fuel {
        ResurfacerFuel::ElectricBattery => 0.0,
        ResurfacerFuel::PropaneLpg | ResurfacerFuel::NaturalGasCng => req.arena_floor_area_m2 * 1.5,
    };
    let mrc_utilization_pct = (total_moisture_load_kg_h / req.desiccant_mrc_kg_h) * 100.0;
    // ASHRAE Ch. 44 fog/condensation ceiling (ice_surface_temp_c is validated and persisted as design metadata)
    let fog_risk_controlled = arena_dp <= 4.5 && req.arena_rh_pct <= 55.0;
    let ashrae_62_1_compliant = fog_risk_controlled
        && req.outdoor_air_l_s >= min_oa_required_l_s
        && req.resurfacer_exhaust_l_s >= min_resurfacer_exhaust_l_s
        && req.desiccant_mrc_kg_h >= total_moisture_load_kg_h;

    Ok(IceArenaDehumidificationRecord {
        id,
        name,
        profile: req.profile,
        resurfacer_fuel: req.resurfacer_fuel,
        arena_floor_area_m2: round2(req.arena_floor_area_m2),
        ice_surface_temp_c: round2(req.ice_surface_temp_c),
        arena_air_temp_c: round2(req.arena_air_temp_c),
        arena_rh_pct: round2(req.arena_rh_pct),
        spectator_count: req.spectator_count,
        outdoor_air_l_s: round2(req.outdoor_air_l_s),
        outdoor_humidity_ratio_g_kg: round2(req.outdoor_humidity_ratio_g_kg),
        infiltration_ach: round3(req.infiltration_ach),
        arena_volume_m3: round2(req.arena_volume_m3),
        resurfacer_exhaust_l_s: round2(req.resurfacer_exhaust_l_s),
        desiccant_mrc_kg_h: round2(req.desiccant_mrc_kg_h),
        arena_dew_point_c: round2(arena_dp),
        dew_point_margin_c: round2(dew_point_margin_c),
        indoor_humidity_ratio_g_kg: round2(w_in),
        spectator_moisture_kg_h: round2(spectator_moisture_kg_h),
        ventilation_infiltration_moisture_kg_h: round2(ventilation_infiltration_moisture_kg_h),
        resurfacing_moisture_kg_h: round2(resurfacing_moisture_kg_h),
        total_moisture_load_kg_h: round2(total_moisture_load_kg_h),
        min_oa_required_l_s: round2(min_oa_required_l_s),
        min_resurfacer_exhaust_l_s: round2(min_resurfacer_exhaust_l_s),
        mrc_utilization_pct: round2(mrc_utilization_pct),
        fog_risk_controlled,
        ashrae_62_1_compliant,
        locked: req.locked,
    })
}

pub async fn api_list_ice_arena_dehumidifiers(State(state): State<StudioState>, headers: HeaderMap) -> (StatusCode, Json<Value>) {
    if let Err(e) = require_studio_role(&state, &headers, Role::Viewer) {
        return err_resp(e.0, e.1);
    }
    let cat = match state.catalog.read() {
        Ok(c) => c,
        Err(_) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()),
    };
    (StatusCode::OK, Json(json!(cat.ice_arena_dehumidifiers)))
}

pub async fn api_create_ice_arena_dehumidifier(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateIceArenaDehumidificationRequest>,
) -> (StatusCode, Json<Value>) {
    if let Err(e) = require_studio_role(&state, &headers, Role::Editor) {
        return err_resp(e.0, e.1);
    }
    let preview = match compute_ice_arena_dehumidification(1, &req) {
        Ok(r) => r,
        Err((s, m)) => return err_resp(s, m),
    };
    let mut hist = match state.history.write() {
        Ok(h) => h,
        Err(_) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()),
    };
    let mut cat = match state.catalog.write() {
        Ok(c) => c,
        Err(_) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()),
    };
    if cat.ice_arena_dehumidifiers.len() >= MAX_RECORDS {
        return err_resp(StatusCode::BAD_REQUEST, format!("limit of {MAX_RECORDS} ice arena dehumidifier records reached"));
    }
    let id = match next_id(&cat.ice_arena_dehumidifiers, |r| r.id) {
        Ok(i) => i,
        Err((s, m)) => return err_resp(s, m),
    };
    let mut record = preview;
    record.id = id;
    let before = cat.ice_arena_dehumidifiers.clone();
    cat.ice_arena_dehumidifiers.push(record.clone());
    let after = cat.ice_arena_dehumidifiers.clone();
    hist.push_undo(StudioCommand::IceArenaDehumidifiersMutated { before, after });
    (StatusCode::CREATED, Json(json!(record)))
}

pub async fn api_delete_ice_arena_dehumidifier(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> (StatusCode, Json<Value>) {
    if let Err(e) = require_studio_role(&state, &headers, Role::Editor) {
        return err_resp(e.0, e.1);
    }
    if id == 0 {
        return err_resp(StatusCode::BAD_REQUEST, "id must be >= 1".to_string());
    }
    let mut hist = match state.history.write() {
        Ok(h) => h,
        Err(_) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()),
    };
    let mut cat = match state.catalog.write() {
        Ok(c) => c,
        Err(_) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()),
    };
    if let Some(pos) = cat.ice_arena_dehumidifiers.iter().position(|r| r.id == id) {
        if cat.ice_arena_dehumidifiers[pos].locked {
            return err_resp(StatusCode::CONFLICT, format!("ice arena dehumidifier {id} is locked"));
        }
        let before = cat.ice_arena_dehumidifiers.clone();
        let removed = cat.ice_arena_dehumidifiers.remove(pos);
        let after = cat.ice_arena_dehumidifiers.clone();
        hist.push_undo(StudioCommand::IceArenaDehumidifiersMutated { before, after });
        (StatusCode::OK, Json(json!({ "deleted": removed })))
    } else {
        err_resp(StatusCode::NOT_FOUND, format!("ice arena dehumidifier {id} not found"))
    }
}

pub fn mcp_manage_ice_arena_dehumidification(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let action = args.get("action").and_then(Value::as_str).unwrap_or("list");
    match action {
        "list" => {
            let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
            Ok(json!({ "items": cat.ice_arena_dehumidifiers }))
        }
        "create" => {
            require_editor(role)?;
            let mut obj = args.as_object().cloned().ok_or_else(|| (StatusCode::BAD_REQUEST, "arguments must be an object".to_string()))?;
            obj.remove("action");
            let req: CreateIceArenaDehumidificationRequest =
                serde_json::from_value(Value::Object(obj)).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid arguments: {e}")))?;
            let preview = compute_ice_arena_dehumidification(1, &req)?;
            let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
            let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
            if cat.ice_arena_dehumidifiers.len() >= MAX_RECORDS {
                return Err((StatusCode::BAD_REQUEST, format!("limit of {MAX_RECORDS} ice arena dehumidifier records reached")));
            }
            let id = next_id(&cat.ice_arena_dehumidifiers, |r| r.id)?;
            let mut record = preview;
            record.id = id;
            let before = cat.ice_arena_dehumidifiers.clone();
            cat.ice_arena_dehumidifiers.push(record.clone());
            let after = cat.ice_arena_dehumidifiers.clone();
            hist.push_undo(StudioCommand::IceArenaDehumidifiersMutated { before, after });
            Ok(json!(record))
        }
        "delete" => {
            require_editor(role)?;
            let id = args.get("id").and_then(Value::as_u64).and_then(|v| u32::try_from(v).ok()).unwrap_or(0);
            if id == 0 {
                return Err((StatusCode::BAD_REQUEST, "id must be >= 1".to_string()));
            }
            let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
            let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
            if let Some(pos) = cat.ice_arena_dehumidifiers.iter().position(|r| r.id == id) {
                if cat.ice_arena_dehumidifiers[pos].locked {
                    return Err((StatusCode::CONFLICT, format!("ice arena dehumidifier {id} is locked")));
                }
                let before = cat.ice_arena_dehumidifiers.clone();
                let removed = cat.ice_arena_dehumidifiers.remove(pos);
                let after = cat.ice_arena_dehumidifiers.clone();
                hist.push_undo(StudioCommand::IceArenaDehumidifiersMutated { before, after });
                Ok(json!({ "deleted": removed }))
            } else {
                Err((StatusCode::NOT_FOUND, format!("ice arena dehumidifier {id} not found")))
            }
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{other}'; expected list, create, or delete"))),
    }
}

// ============================================================================
// FH #333: Sub-Floor Frost-Heave Prevention & Condenser Heat Recovery Plant
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubfloorType {
    HeatedConcreteSlab,
    SandFloorSeasonal,
    ElevatedStructuralDeck,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateRinkSubfloorHeatRecoveryRequest {
    pub name: String,
    pub subfloor_type: SubfloorType,
    pub rink_area_m2: f64,
    pub brine_temp_c: f64,
    pub target_subfloor_temp_c: f64,
    pub insulation_thickness_mm: f64,
    pub insulation_k_w_mk: f64,
    pub glycol_concentration_pct: f64,
    pub plant_evaporator_kw: f64,
    pub plant_cop: f64,
    pub installed_subfloor_heating_kw: f64,
    pub dhw_snowmelt_demand_kw: f64,
    pub operating_hours_per_year: f64,
    #[serde(default)]
    pub locked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RinkSubfloorHeatRecoveryRecord {
    pub id: u32,
    pub name: String,
    pub subfloor_type: SubfloorType,
    pub rink_area_m2: f64,
    pub brine_temp_c: f64,
    pub target_subfloor_temp_c: f64,
    pub insulation_thickness_mm: f64,
    pub insulation_k_w_mk: f64,
    pub glycol_concentration_pct: f64,
    pub plant_evaporator_kw: f64,
    pub plant_cop: f64,
    pub installed_subfloor_heating_kw: f64,
    pub dhw_snowmelt_demand_kw: f64,
    pub operating_hours_per_year: f64,
    pub insulation_r_value_m2k_w: f64,
    pub required_subfloor_kw: f64,
    pub condenser_heat_rejection_kw: f64,
    pub recovered_heat_kw: f64,
    pub heat_recovery_utilization_pct: f64,
    pub annual_recovered_mwh: f64,
    pub annual_co2e_avoided_tonnes: f64,
    pub glycol_freeze_point_c: f64,
    pub frost_heave_protected: bool,
    pub locked: bool,
}

fn propylene_glycol_freeze_point_c(conc_pct: f64) -> f64 {
    // ASHRAE Fundamentals Ch. 31 / Dowfrost aqueous propylene-glycol (% wt) freeze points (C)
    const TABLE: [(f64, f64); 8] =
        [(10.0, -3.3), (20.0, -7.4), (30.0, -13.0), (34.0, -15.4), (35.0, -16.1), (40.0, -21.0), (50.0, -33.5), (60.0, -49.0)];
    for w in TABLE.windows(2) {
        let (x0, y0) = w[0];
        let (x1, y1) = w[1];
        if conc_pct <= x1 {
            let t = ((conc_pct - x0) / (x1 - x0)).clamp(0.0, 1.0);
            return y0 + t * (y1 - y0);
        }
    }
    TABLE[TABLE.len() - 1].1
}

fn compute_rink_subfloor_heat_recovery(
    id: u32,
    req: &CreateRinkSubfloorHeatRecoveryRequest,
) -> Result<RinkSubfloorHeatRecoveryRecord, (StatusCode, String)> {
    let name = validate_name(&req.name)?;
    check_range(req.rink_area_m2, 200.0, 5_000.0, "rink_area_m2")?;
    check_range(req.brine_temp_c, -16.0, -4.0, "brine_temp_c")?;
    check_range(req.target_subfloor_temp_c, 0.0, 15.0, "target_subfloor_temp_c")?;
    check_range(req.insulation_thickness_mm, 25.0, 300.0, "insulation_thickness_mm")?;
    check_range(req.insulation_k_w_mk, 0.018, 0.060, "insulation_k_w_mk")?;
    check_range(req.glycol_concentration_pct, 10.0, 60.0, "glycol_concentration_pct")?;
    check_range(req.plant_evaporator_kw, 20.0, 3_000.0, "plant_evaporator_kw")?;
    check_range(req.plant_cop, 1.5, 6.0, "plant_cop")?;
    check_range(req.installed_subfloor_heating_kw, 5.0, 500.0, "installed_subfloor_heating_kw")?;
    check_range(req.dhw_snowmelt_demand_kw, 0.0, 500.0, "dhw_snowmelt_demand_kw")?;
    check_range(req.operating_hours_per_year, 500.0, 8_760.0, "operating_hours_per_year")?;

    let insulation_r_value_m2k_w = (req.insulation_thickness_mm / 1000.0) / req.insulation_k_w_mk;
    let required_subfloor_kw =
        (req.rink_area_m2 * (req.target_subfloor_temp_c - req.brine_temp_c) / insulation_r_value_m2k_w / 1000.0) * 1.15;
    let condenser_heat_rejection_kw = req.plant_evaporator_kw * (1.0 + (1.0 / req.plant_cop));
    let recovered_heat_kw = (required_subfloor_kw + req.dhw_snowmelt_demand_kw).min(condenser_heat_rejection_kw);
    let heat_recovery_utilization_pct = (recovered_heat_kw / condenser_heat_rejection_kw) * 100.0;
    let annual_recovered_mwh = recovered_heat_kw * req.operating_hours_per_year / 1000.0;
    let annual_co2e_avoided_tonnes = (annual_recovered_mwh / NATURAL_GAS_BOILER_EFF) * NATURAL_GAS_CO2E_T_PER_MWH;

    // Calibrated ASHRAE Ch. 31 aqueous propylene-glycol freeze point (requires >= ~34% wt for -15 C)
    let glycol_freeze_point_c = propylene_glycol_freeze_point_c(req.glycol_concentration_pct);

    let frost_heave_protected = req.target_subfloor_temp_c >= 4.5
        && insulation_r_value_m2k_w >= 1.76
        && req.installed_subfloor_heating_kw >= required_subfloor_kw
        && glycol_freeze_point_c <= -15.0;

    Ok(RinkSubfloorHeatRecoveryRecord {
        id,
        name,
        subfloor_type: req.subfloor_type,
        rink_area_m2: round2(req.rink_area_m2),
        brine_temp_c: round2(req.brine_temp_c),
        target_subfloor_temp_c: round2(req.target_subfloor_temp_c),
        insulation_thickness_mm: round2(req.insulation_thickness_mm),
        insulation_k_w_mk: round4(req.insulation_k_w_mk),
        glycol_concentration_pct: round2(req.glycol_concentration_pct),
        plant_evaporator_kw: round2(req.plant_evaporator_kw),
        plant_cop: round2(req.plant_cop),
        installed_subfloor_heating_kw: round2(req.installed_subfloor_heating_kw),
        dhw_snowmelt_demand_kw: round2(req.dhw_snowmelt_demand_kw),
        operating_hours_per_year: round2(req.operating_hours_per_year),
        insulation_r_value_m2k_w: round3(insulation_r_value_m2k_w),
        required_subfloor_kw: round2(required_subfloor_kw),
        condenser_heat_rejection_kw: round2(condenser_heat_rejection_kw),
        recovered_heat_kw: round2(recovered_heat_kw),
        heat_recovery_utilization_pct: round2(heat_recovery_utilization_pct),
        annual_recovered_mwh: round2(annual_recovered_mwh),
        annual_co2e_avoided_tonnes: round2(annual_co2e_avoided_tonnes),
        glycol_freeze_point_c: round2(glycol_freeze_point_c),
        frost_heave_protected,
        locked: req.locked,
    })
}

pub async fn api_list_rink_subfloor_heat_recovery(State(state): State<StudioState>, headers: HeaderMap) -> (StatusCode, Json<Value>) {
    if let Err(e) = require_studio_role(&state, &headers, Role::Viewer) {
        return err_resp(e.0, e.1);
    }
    let cat = match state.catalog.read() {
        Ok(c) => c,
        Err(_) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()),
    };
    (StatusCode::OK, Json(json!(cat.rink_subfloor_heat_recovery)))
}

pub async fn api_create_rink_subfloor_heat_recovery(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateRinkSubfloorHeatRecoveryRequest>,
) -> (StatusCode, Json<Value>) {
    if let Err(e) = require_studio_role(&state, &headers, Role::Editor) {
        return err_resp(e.0, e.1);
    }
    let preview = match compute_rink_subfloor_heat_recovery(1, &req) {
        Ok(r) => r,
        Err((s, m)) => return err_resp(s, m),
    };
    let mut hist = match state.history.write() {
        Ok(h) => h,
        Err(_) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()),
    };
    let mut cat = match state.catalog.write() {
        Ok(c) => c,
        Err(_) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()),
    };
    if cat.rink_subfloor_heat_recovery.len() >= MAX_RECORDS {
        return err_resp(StatusCode::BAD_REQUEST, format!("limit of {MAX_RECORDS} rink subfloor heat recovery records reached"));
    }
    let id = match next_id(&cat.rink_subfloor_heat_recovery, |r| r.id) {
        Ok(i) => i,
        Err((s, m)) => return err_resp(s, m),
    };
    let mut record = preview;
    record.id = id;
    let before = cat.rink_subfloor_heat_recovery.clone();
    cat.rink_subfloor_heat_recovery.push(record.clone());
    let after = cat.rink_subfloor_heat_recovery.clone();
    hist.push_undo(StudioCommand::RinkSubfloorHeatRecoveryMutated { before, after });
    (StatusCode::CREATED, Json(json!(record)))
}

pub async fn api_delete_rink_subfloor_heat_recovery(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> (StatusCode, Json<Value>) {
    if let Err(e) = require_studio_role(&state, &headers, Role::Editor) {
        return err_resp(e.0, e.1);
    }
    if id == 0 {
        return err_resp(StatusCode::BAD_REQUEST, "id must be >= 1".to_string());
    }
    let mut hist = match state.history.write() {
        Ok(h) => h,
        Err(_) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()),
    };
    let mut cat = match state.catalog.write() {
        Ok(c) => c,
        Err(_) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()),
    };
    if let Some(pos) = cat.rink_subfloor_heat_recovery.iter().position(|r| r.id == id) {
        if cat.rink_subfloor_heat_recovery[pos].locked {
            return err_resp(StatusCode::CONFLICT, format!("rink subfloor heat recovery {id} is locked"));
        }
        let before = cat.rink_subfloor_heat_recovery.clone();
        let removed = cat.rink_subfloor_heat_recovery.remove(pos);
        let after = cat.rink_subfloor_heat_recovery.clone();
        hist.push_undo(StudioCommand::RinkSubfloorHeatRecoveryMutated { before, after });
        (StatusCode::OK, Json(json!({ "deleted": removed })))
    } else {
        err_resp(StatusCode::NOT_FOUND, format!("rink subfloor heat recovery {id} not found"))
    }
}

pub fn mcp_manage_rink_subfloor_heat_recovery(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let action = args.get("action").and_then(Value::as_str).unwrap_or("list");
    match action {
        "list" => {
            let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
            Ok(json!({ "items": cat.rink_subfloor_heat_recovery }))
        }
        "create" => {
            require_editor(role)?;
            let mut obj = args.as_object().cloned().ok_or_else(|| (StatusCode::BAD_REQUEST, "arguments must be an object".to_string()))?;
            obj.remove("action");
            let req: CreateRinkSubfloorHeatRecoveryRequest =
                serde_json::from_value(Value::Object(obj)).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid arguments: {e}")))?;
            let preview = compute_rink_subfloor_heat_recovery(1, &req)?;
            let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
            let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
            if cat.rink_subfloor_heat_recovery.len() >= MAX_RECORDS {
                return Err((StatusCode::BAD_REQUEST, format!("limit of {MAX_RECORDS} rink subfloor heat recovery records reached")));
            }
            let id = next_id(&cat.rink_subfloor_heat_recovery, |r| r.id)?;
            let mut record = preview;
            record.id = id;
            let before = cat.rink_subfloor_heat_recovery.clone();
            cat.rink_subfloor_heat_recovery.push(record.clone());
            let after = cat.rink_subfloor_heat_recovery.clone();
            hist.push_undo(StudioCommand::RinkSubfloorHeatRecoveryMutated { before, after });
            Ok(json!(record))
        }
        "delete" => {
            require_editor(role)?;
            let id = args.get("id").and_then(Value::as_u64).and_then(|v| u32::try_from(v).ok()).unwrap_or(0);
            if id == 0 {
                return Err((StatusCode::BAD_REQUEST, "id must be >= 1".to_string()));
            }
            let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
            let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
            if let Some(pos) = cat.rink_subfloor_heat_recovery.iter().position(|r| r.id == id) {
                if cat.rink_subfloor_heat_recovery[pos].locked {
                    return Err((StatusCode::CONFLICT, format!("rink subfloor heat recovery {id} is locked")));
                }
                let before = cat.rink_subfloor_heat_recovery.clone();
                let removed = cat.rink_subfloor_heat_recovery.remove(pos);
                let after = cat.rink_subfloor_heat_recovery.clone();
                hist.push_undo(StudioCommand::RinkSubfloorHeatRecoveryMutated { before, after });
                Ok(json!({ "deleted": removed }))
            } else {
                Err((StatusCode::NOT_FOUND, format!("rink subfloor heat recovery {id} not found")))
            }
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{other}'; expected list, create, or delete"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phase110_unit_nan_inf_sweep_darcy_regimes_and_physics() {
        // Darcy 3-regime checks
        assert!((darcy_friction_factor(1000.0, 1e-4) - 0.064).abs() < 1e-9);
        let f_trans = darcy_friction_factor(3000.0, 1e-4);
        assert!(f_trans > 0.02 && f_trans < 0.06);
        let f_turb = darcy_friction_factor(100_000.0, 1e-4);
        assert!(f_turb > 0.015 && f_turb < 0.025);

        // Name boundary checks (1..=120)
        assert!(validate_name("").is_err());
        assert!(validate_name(&"x".repeat(120)).is_ok());
        assert!(validate_name(&"x".repeat(121)).is_err());
        assert!(validate_name("bad\nname").is_err());

        // Non-finite sweep across all 33 float fields (12 IS + 10 ID + 11 FH)
        let base_is = CreateIceRinkSlabPipingRequest {
            name: "NHL".to_string(),
            profile: IceRinkProfile::NhlHockey,
            coolant: SecondaryCoolant::CalciumChlorideBrine,
            ice_length_m: 60.96,
            ice_width_m: 25.91,
            ice_surface_temp_c: -5.0,
            arena_air_temp_c: 13.0,
            arena_rh_pct: 45.0,
            ceiling_temp_c: 16.0,
            ceiling_emissivity: 0.08,
            lighting_power_w_m2: 12.0,
            resurfacing_events_per_day: 10,
            brine_delta_t_c: 0.9,
            header_pipe_dn_mm: 300.0,
            loop_equiv_length_m: 150.0,
            installed_refrigeration_kw: 500.0,
            locked: false,
        };
        assert!(compute_ice_rink_slab_piping(1, &base_is).unwrap().ashrae_ch44_compliant);
        let is_setters: [fn(&mut CreateIceRinkSlabPipingRequest, f64); 12] = [
            |r, v| r.ice_length_m = v,
            |r, v| r.ice_width_m = v,
            |r, v| r.ice_surface_temp_c = v,
            |r, v| r.arena_air_temp_c = v,
            |r, v| r.arena_rh_pct = v,
            |r, v| r.ceiling_temp_c = v,
            |r, v| r.ceiling_emissivity = v,
            |r, v| r.lighting_power_w_m2 = v,
            |r, v| r.brine_delta_t_c = v,
            |r, v| r.header_pipe_dn_mm = v,
            |r, v| r.loop_equiv_length_m = v,
            |r, v| r.installed_refrigeration_kw = v,
        ];
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            for set in is_setters {
                let mut r = base_is.clone();
                set(&mut r, bad);
                assert!(compute_ice_rink_slab_piping(1, &r).is_err());
            }
        }

        let base_id = CreateIceArenaDehumidificationRequest {
            name: "DH".to_string(),
            profile: ArenaUsageProfile::CompetitionSpectator,
            resurfacer_fuel: ResurfacerFuel::ElectricBattery,
            arena_floor_area_m2: 3200.0,
            ice_surface_temp_c: -5.0,
            arena_air_temp_c: 13.0,
            arena_rh_pct: 45.0,
            spectator_count: 1200,
            outdoor_air_l_s: 4200.0,
            outdoor_humidity_ratio_g_kg: 12.0,
            infiltration_ach: 0.15,
            arena_volume_m3: 36000.0,
            resurfacer_exhaust_l_s: 0.0,
            desiccant_mrc_kg_h: 260.0,
            locked: false,
        };
        assert!(compute_ice_arena_dehumidification(1, &base_id).unwrap().ashrae_62_1_compliant);
        let id_setters: [fn(&mut CreateIceArenaDehumidificationRequest, f64); 10] = [
            |r, v| r.arena_floor_area_m2 = v,
            |r, v| r.ice_surface_temp_c = v,
            |r, v| r.arena_air_temp_c = v,
            |r, v| r.arena_rh_pct = v,
            |r, v| r.outdoor_air_l_s = v,
            |r, v| r.outdoor_humidity_ratio_g_kg = v,
            |r, v| r.infiltration_ach = v,
            |r, v| r.arena_volume_m3 = v,
            |r, v| r.resurfacer_exhaust_l_s = v,
            |r, v| r.desiccant_mrc_kg_h = v,
        ];
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            for set in id_setters {
                let mut r = base_id.clone();
                set(&mut r, bad);
                assert!(compute_ice_arena_dehumidification(1, &r).is_err());
            }
        }

        let base_fh = CreateRinkSubfloorHeatRecoveryRequest {
            name: "FH".to_string(),
            subfloor_type: SubfloorType::HeatedConcreteSlab,
            rink_area_m2: 1580.0,
            brine_temp_c: -10.0,
            target_subfloor_temp_c: 6.0,
            insulation_thickness_mm: 100.0,
            insulation_k_w_mk: 0.029,
            glycol_concentration_pct: 35.0,
            plant_evaporator_kw: 350.0,
            plant_cop: 3.2,
            installed_subfloor_heating_kw: 25.0,
            dhw_snowmelt_demand_kw: 85.0,
            operating_hours_per_year: 5000.0,
            locked: false,
        };
        assert!(compute_rink_subfloor_heat_recovery(1, &base_fh).unwrap().frost_heave_protected);
        // Calibrated propylene-glycol freeze-point boundary: 30% (> -15 C) fails, 34% (<= -15 C) passes
        let mut pg30 = base_fh.clone();
        pg30.glycol_concentration_pct = 30.0;
        let rec30 = compute_rink_subfloor_heat_recovery(1, &pg30).unwrap();
        assert!(rec30.glycol_freeze_point_c > -15.0 && !rec30.frost_heave_protected);
        let mut pg34 = base_fh.clone();
        pg34.glycol_concentration_pct = 34.0;
        let rec34 = compute_rink_subfloor_heat_recovery(1, &pg34).unwrap();
        assert!(rec34.glycol_freeze_point_c <= -15.0 && rec34.frost_heave_protected);

        let fh_setters: [fn(&mut CreateRinkSubfloorHeatRecoveryRequest, f64); 11] = [
            |r, v| r.rink_area_m2 = v,
            |r, v| r.brine_temp_c = v,
            |r, v| r.target_subfloor_temp_c = v,
            |r, v| r.insulation_thickness_mm = v,
            |r, v| r.insulation_k_w_mk = v,
            |r, v| r.glycol_concentration_pct = v,
            |r, v| r.plant_evaporator_kw = v,
            |r, v| r.plant_cop = v,
            |r, v| r.installed_subfloor_heating_kw = v,
            |r, v| r.dhw_snowmelt_demand_kw = v,
            |r, v| r.operating_hours_per_year = v,
        ];
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            for set in fh_setters {
                let mut r = base_fh.clone();
                set(&mut r, bad);
                assert!(compute_rink_subfloor_heat_recovery(1, &r).is_err());
            }
        }
    }
}
