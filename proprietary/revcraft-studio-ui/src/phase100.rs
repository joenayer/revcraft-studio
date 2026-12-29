//! Phase 100: Aerospace Launch Complex, Wind Tunnel & Spacecraft TVAC Chamber Suite (300 -> 303 MCP tools).
//! - LP #301: `revcraft_manage_launch_pad` (`/api/studio/aerospace-launch/launch-pads`)
//!   NASA-STD-5005 / NASA SP-8072 / NFPA 460 flame trench, deluge acoustics & Hopkinson-Cranz IBD screening
//! - WT #302: `revcraft_manage_wind_tunnel` (`/api/studio/aerospace-launch/wind-tunnels`)
//!   AIAA S-071A isentropic compressible flow (gamma=1.4 screening), Sutherland/Keyes viscosity, normal-shock diffuser recovery, compressor+heater drive power, solid blockage & Clausius-Clapeyron liquefaction screening
//! - TV #303: `revcraft_manage_thermal_vacuum_chamber` (`/api/studio/aerospace-launch/tvac-chambers`)
//!   NASA-STD-7002 / ECSS-E-ST-10-03C outgassing vacuum, two-surface grey-body cryoshroud radiation & ASME VIII-1 UG-28 Windenburg-Trilling + P_inf / 304L yield buckling

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use revcraft_cloud_workshare::Role;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{StudioCommand, StudioState, require_studio_role, require_studio_role_with_member_role};

const MAX_PHASE100_RECORDS: usize = 512;

fn validate_name(raw: &str) -> Result<String, (StatusCode, String)> {
    let trimmed = raw.trim();
    let char_count = trimmed.chars().count();
    if char_count == 0 || char_count > 120 {
        return Err((StatusCode::BAD_REQUEST, "name must be 1..=120 characters after trimming".to_string()));
    }
    if trimmed.chars().any(|c| {
        c.is_control()
            || matches!(
                c,
                '\u{00AD}'
                    | '\u{061C}'
                    | '\u{200B}'..='\u{200F}'
                    | '\u{2028}'..='\u{202E}'
                    | '\u{2060}'
                    | '\u{2066}'..='\u{2069}'
                    | '\u{FEFF}'
            )
    }) {
        return Err((StatusCode::BAD_REQUEST, "name contains forbidden control or directional characters".to_string()));
    }
    Ok(trimmed.to_string())
}

fn check_range(val: f64, min: f64, max: f64, field: &str) -> Result<f64, (StatusCode, String)> {
    if !val.is_finite() || val < min || val > max {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must be finite and within [{min}, {max}]")));
    }
    Ok(val)
}

fn round4(v: f64) -> f64 {
    (v * 10_000.0).round() / 10_000.0
}

// ============================================================================
// 1. Aerospace Launch Pad & Flame Trench (LP #301)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LaunchPadType {
    /// Orbital heavy-lift launch complex (NASA-STD-5005 / SP-8072: trench ratio >= 10, deluge ratio >= 1.5, OASPL <= 165 dB).
    OrbitalHeavyLift,
    /// Medium-lift orbital launch pad (trench ratio >= 8, deluge ratio >= 1.0, OASPL <= 160 dB).
    MediumLiftPad,
    /// Small-satellite launch pad (trench ratio >= 6, deluge ratio >= 0.5, OASPL <= 155 dB).
    SmallSatPad,
    /// Vertical booster landing pad / dry surface apron (no trench or deluge required; OASPL <= 155 dB).
    VerticalLandingPad,
}

impl LaunchPadType {
    fn limits(self) -> (f64, f64, f64) {
        // (min_trench_area_ratio, min_deluge_mass_ratio, max_oaspl_db)
        match self {
            Self::OrbitalHeavyLift => (10.0, 1.5, 165.0),
            Self::MediumLiftPad => (8.0, 1.0, 160.0),
            Self::SmallSatPad => (6.0, 0.5, 155.0),
            Self::VerticalLandingPad => (0.0, 0.0, 155.0),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateLaunchPadRequest {
    pub name: String,
    pub pad_type: LaunchPadType,
    pub engine_thrust_mn: f64,
    pub exhaust_velocity_m_s: f64,
    pub nozzle_exit_area_m2: f64,
    pub trench_area_m2: f64,
    pub deluge_flow_m3_s: f64,
    pub standoff_distance_m: f64,
    pub tnt_equiv_tonnes: f64,
    #[serde(default)]
    pub locked: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LaunchPadRecord {
    pub id: u32,
    pub name: String,
    pub pad_type: LaunchPadType,
    pub engine_thrust_mn: f64,
    pub exhaust_velocity_m_s: f64,
    pub nozzle_exit_area_m2: f64,
    pub trench_area_m2: f64,
    pub deluge_flow_m3_s: f64,
    pub standoff_distance_m: f64,
    pub tnt_equiv_tonnes: f64,
    pub exhaust_mass_flow_kg_s: f64,
    pub trench_area_ratio: f64,
    pub deluge_mass_ratio: f64,
    pub acoustic_power_mw: f64,
    pub deluge_attenuation_db: f64,
    pub oaspl_db: f64,
    pub scaled_distance_m_kg13: f64,
    pub compliant: bool,
    pub locked: bool,
}

pub(crate) fn compute_launch_pad(req: &CreateLaunchPadRequest) -> Result<LaunchPadRecord, (StatusCode, String)> {
    let name = validate_name(&req.name)?;
    let thrust_mn = check_range(req.engine_thrust_mn, 0.5, 100.0, "engine_thrust_mn")?;
    let v_e = check_range(req.exhaust_velocity_m_s, 2000.0, 4600.0, "exhaust_velocity_m_s")?;
    let a_exit = check_range(req.nozzle_exit_area_m2, 0.2, 120.0, "nozzle_exit_area_m2")?;
    let a_trench = check_range(req.trench_area_m2, 1.0, 2000.0, "trench_area_m2")?;
    let q_deluge = check_range(req.deluge_flow_m3_s, 0.0, 60.0, "deluge_flow_m3_s")?;
    let standoff_m = check_range(req.standoff_distance_m, 50.0, 10_000.0, "standoff_distance_m")?;
    let tnt_tonnes = check_range(req.tnt_equiv_tonnes, 0.5, 2500.0, "tnt_equiv_tonnes")?;

    let thrust_n = thrust_mn * 1.0e6;
    let exhaust_mass_flow_kg_s = thrust_n / v_e;
    let trench_area_ratio = a_trench / a_exit;
    let deluge_mass_ratio = (q_deluge * 1000.0) / exhaust_mass_flow_kg_s;

    // NASA SP-8072 chemical rocket acoustic efficiency eta = 0.005 (0.5% of jet mechanical power 0.5 * F * v_e);
    // hemispherical free-field screening model (omits plume directivity and atmospheric absorption).
    let acoustic_power_w = 0.005 * 0.5 * thrust_n * v_e;
    let acoustic_power_mw = acoustic_power_w / 1.0e6;
    // Smooth saturating water deluge acoustic attenuation in [0, 8) dB (anchored to LC-39A / NASA SP-8072 measurements)
    let deluge_attenuation_db = 8.0 * (deluge_mass_ratio / (deluge_mass_ratio + 1.0));
    // Hemispherical free-field spreading over reflective ground plane (2 * pi * R^2, I_0 = 1e-12 W/m^2)
    let intensity_w_m2 = acoustic_power_w / (2.0 * std::f64::consts::PI * standoff_m * standoff_m);
    let oaspl_db = 10.0 * (intensity_w_m2 / 1.0e-12).log10() - deluge_attenuation_db;

    // Hopkinson-Cranz scaled blast distance Z = R / W^(1/3) (m/kg^(1/3)); NFPA 460 / DoD 6055.09-M IBD >= 15.87 m/kg^(1/3) (40 ft/lb^(1/3))
    let scaled_distance_m_kg13 = standoff_m / (tnt_tonnes * 1000.0).cbrt();

    let (min_trench_ratio, min_deluge_ratio, max_oaspl_db) = req.pad_type.limits();
    let compliant = trench_area_ratio >= min_trench_ratio
        && deluge_mass_ratio >= min_deluge_ratio
        && oaspl_db <= max_oaspl_db
        && scaled_distance_m_kg13 >= 15.87;

    Ok(LaunchPadRecord {
        id: 0,
        name,
        pad_type: req.pad_type,
        engine_thrust_mn: thrust_mn,
        exhaust_velocity_m_s: v_e,
        nozzle_exit_area_m2: a_exit,
        trench_area_m2: a_trench,
        deluge_flow_m3_s: q_deluge,
        standoff_distance_m: standoff_m,
        tnt_equiv_tonnes: tnt_tonnes,
        exhaust_mass_flow_kg_s: round4(exhaust_mass_flow_kg_s),
        trench_area_ratio: round4(trench_area_ratio),
        deluge_mass_ratio: round4(deluge_mass_ratio),
        acoustic_power_mw: round4(acoustic_power_mw),
        deluge_attenuation_db: round4(deluge_attenuation_db),
        oaspl_db: round4(oaspl_db),
        scaled_distance_m_kg13: round4(scaled_distance_m_kg13),
        compliant,
        locked: req.locked,
    })
}

pub(crate) fn list_launch_pads_inner(state: &StudioState) -> Result<Vec<LaunchPadRecord>, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    Ok(cat.launch_pads.clone())
}

pub(crate) fn create_launch_pad_inner(state: &StudioState, req: CreateLaunchPadRequest) -> Result<LaunchPadRecord, (StatusCode, String)> {
    let mut rec = compute_launch_pad(&req)?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    if cat.launch_pads.len() >= MAX_PHASE100_RECORDS {
        return Err((StatusCode::BAD_REQUEST, format!("launch pad limit ({MAX_PHASE100_RECORDS}) reached")));
    }
    let next_id = cat
        .launch_pads
        .iter()
        .map(|x| x.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "launch pad ID overflow".to_string()))?;
    rec.id = next_id;
    let before = cat.launch_pads.clone();
    cat.launch_pads.push(rec.clone());
    let after = cat.launch_pads.clone();
    hist.push_undo(StudioCommand::LaunchPadsReplaced { before, after });
    Ok(rec)
}

pub(crate) fn delete_launch_pad_inner(state: &StudioState, id: u32, role: Role) -> Result<LaunchPadRecord, (StatusCode, String)> {
    if id == 0 {
        return Err((StatusCode::BAD_REQUEST, "launch pad id must be >= 1".to_string()));
    }
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let idx =
        cat.launch_pads.iter().position(|x| x.id == id).ok_or_else(|| (StatusCode::NOT_FOUND, format!("launch pad {id} not found")))?;
    if cat.launch_pads[idx].locked && role != Role::Admin {
        return Err((StatusCode::CONFLICT, format!("launch pad {id} is locked; Admin role required to delete")));
    }
    let before = cat.launch_pads.clone();
    let removed = cat.launch_pads.remove(idx);
    let after = cat.launch_pads.clone();
    hist.push_undo(StudioCommand::LaunchPadsReplaced { before, after });
    Ok(removed)
}

pub(crate) async fn api_list_launch_pads(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Vec<LaunchPadRecord>>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(list_launch_pads_inner(&state)?))
}

pub(crate) async fn api_create_launch_pad(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateLaunchPadRequest>,
) -> Result<(StatusCode, Json<LaunchPadRecord>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    Ok((StatusCode::CREATED, Json(create_launch_pad_inner(&state, req)?)))
}

pub(crate) async fn api_delete_launch_pad(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let (_actor, role) = require_studio_role_with_member_role(&state, &headers, Role::Editor)?;
    let removed = delete_launch_pad_inner(&state, id, role)?;
    Ok(Json(json!({ "deleted": removed })))
}

// ============================================================================
// 2. Aerospace Wind Tunnel Facility (WT #302)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WindTunnelType {
    /// Subsonic closed-return tunnel (M 0.05..=0.80, blockage <= 5%, contraction ratio >= 6.0).
    SubsonicClosedReturn,
    /// Transonic slotted-wall tunnel (M 0.80..=1.25, blockage <= 5%, contraction ratio >= 6.0).
    TransonicSlottedWall,
    /// Supersonic blowdown tunnel (M 1.25..=5.0, blockage <= 8%, contraction ratio >= 4.0).
    SupersonicBlowdown,
    /// Hypersonic arc-jet / heated blowdown tunnel (M 5.0..=12.0, blockage <= 10%, contraction ratio >= 4.0).
    HypersonicArcJet,
}

impl WindTunnelType {
    fn limits(self) -> (f64, f64, f64, f64) {
        // (mach_min, mach_max, max_blockage_ratio, min_contraction_ratio)
        match self {
            Self::SubsonicClosedReturn => (0.05, 0.80, 0.05, 6.0),
            Self::TransonicSlottedWall => (0.80, 1.25, 0.05, 6.0),
            Self::SupersonicBlowdown => (1.25, 5.0, 0.08, 4.0),
            Self::HypersonicArcJet => (5.0, 12.0, 0.10, 4.0),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateWindTunnelRequest {
    pub name: String,
    pub tunnel_type: WindTunnelType,
    pub test_width_m: f64,
    pub test_height_m: f64,
    pub mach_number: f64,
    pub stagnation_pressure_kpa: f64,
    pub stagnation_temp_k: f64,
    pub contraction_ratio: f64,
    pub diffuser_recovery: f64,
    pub model_frontal_area_m2: f64,
    #[serde(default)]
    pub locked: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WindTunnelRecord {
    pub id: u32,
    pub name: String,
    pub tunnel_type: WindTunnelType,
    pub test_width_m: f64,
    pub test_height_m: f64,
    pub mach_number: f64,
    pub stagnation_pressure_kpa: f64,
    pub stagnation_temp_k: f64,
    pub contraction_ratio: f64,
    pub diffuser_recovery: f64,
    pub model_frontal_area_m2: f64,
    pub static_temp_k: f64,
    pub static_pressure_kpa: f64,
    pub velocity_m_s: f64,
    pub dynamic_pressure_kpa: f64,
    pub unit_reynolds_1e6_m: f64,
    pub blockage_ratio: f64,
    pub drive_power_mw: f64,
    pub compliant: bool,
    pub locked: bool,
}

pub(crate) fn compute_wind_tunnel(req: &CreateWindTunnelRequest) -> Result<WindTunnelRecord, (StatusCode, String)> {
    let name = validate_name(&req.name)?;
    let width = check_range(req.test_width_m, 0.3, 25.0, "test_width_m")?;
    let height = check_range(req.test_height_m, 0.3, 15.0, "test_height_m")?;
    let mach = check_range(req.mach_number, 0.05, 12.0, "mach_number")?;
    let p0_kpa = check_range(req.stagnation_pressure_kpa, 50.0, 5000.0, "stagnation_pressure_kpa")?;
    let t0_k = check_range(req.stagnation_temp_k, 250.0, 2500.0, "stagnation_temp_k")?;
    let cr = check_range(req.contraction_ratio, 2.0, 25.0, "contraction_ratio")?;
    let recovery = check_range(req.diffuser_recovery, 0.30, 0.95, "diffuser_recovery")?;
    let model_area = check_range(req.model_frontal_area_m2, 0.001, 50.0, "model_frontal_area_m2")?;

    let test_area = width * height;
    if model_area >= test_area {
        return Err((StatusCode::BAD_REQUEST, "model_frontal_area_m2 must be strictly less than test section area".to_string()));
    }

    // Calorically perfect ideal-gas air (gamma = 1.4, R = 287.05 J/(kg*K)) isentropic screening relations
    // (real-gas vibrational excitation / dissociation above ~800 K is outside screening scope).
    let gamma = 1.4_f64;
    let r_air = 287.05_f64;
    let isentropic = 1.0 + 0.5 * (gamma - 1.0) * mach * mach;
    let static_temp_k = t0_k / isentropic;
    let static_pressure_kpa = p0_kpa / isentropic.powf(gamma / (gamma - 1.0));
    let density_kg_m3 = (static_pressure_kpa * 1000.0) / (r_air * static_temp_k);
    let speed_of_sound = (gamma * r_air * static_temp_k).sqrt();
    let velocity_m_s = mach * speed_of_sound;
    let dynamic_pressure_kpa = 0.5 * gamma * static_pressure_kpa * mach * mach;

    // Dynamic viscosity: Keyes cryogenic law below 110 K; Sutherland's law at >= 110 K
    let mu_pa_s = if static_temp_k < 110.0 {
        1.488e-6 * static_temp_k.sqrt() / (1.0 + (122.1 / static_temp_k) * 10.0_f64.powf(-5.0 / static_temp_k))
    } else {
        1.716e-5 * (static_temp_k / 273.15).powf(1.5) * (273.15 + 110.4) / (static_temp_k + 110.4)
    };
    let unit_reynolds_1e6_m = (density_kg_m3 * velocity_m_s / mu_pa_s) / 1.0e6;
    let blockage_ratio = model_area / test_area;

    // Regime-split drive power:
    // - Subsonic/transonic (M <= 1.0): incompressible circuit kinetic-energy loss with diffuser recovery.
    // - Supersonic/hypersonic (M > 1.0): normal-shock-bounded stagnation pressure recovery + isentropic
    //   compressor power (eta_c = 0.80 from 300 K) + stagnation heater / arc-jet thermal power.
    let drive_power_mw = if mach <= 1.0 {
        (0.5 * density_kg_m3 * test_area * velocity_m_s.powi(3) * (1.0 - recovery)) / 1.0e6
    } else {
        let m2 = mach * mach;
        let term1 = (((gamma + 1.0) * m2) / ((gamma - 1.0) * m2 + 2.0)).powf(gamma / (gamma - 1.0));
        let term2 = ((gamma + 1.0) / (2.0 * gamma * m2 - (gamma - 1.0))).powf(1.0 / (gamma - 1.0));
        let p02_over_p01_ns = term1 * term2;
        let eff_recovery = recovery.min(p02_over_p01_ns.max(0.01));
        let m_dot = density_kg_m3 * test_area * velocity_m_s;
        let cp = (gamma / (gamma - 1.0)) * r_air;
        let pr = 1.0 / eff_recovery;
        let p_comp = (m_dot * cp * 300.0 / 0.80) * (pr.powf((gamma - 1.0) / gamma) - 1.0);
        let p_heat = m_dot * cp * (t0_k - 300.0).max(0.0);
        (p_comp + p_heat) / 1.0e6
    };

    // Clausius-Clapeyron pressure-dependent air liquefaction saturation temperature (T_nbp = 81.6 K @ 101.325 kPa, dH_vap/R = 750 K)
    let inv_t_sat = (1.0 / 81.6) - (static_pressure_kpa.max(1.0e-6) / 101.325).ln() / 750.0;
    let t_sat_k = 1.0 / inv_t_sat.max(1.0e-3);

    // Regime bounds + AIAA S-071A solid blockage + pressure-dependent air liquefaction margin
    let (m_min, m_max, max_blk, min_cr) = req.tunnel_type.limits();
    let compliant = mach >= m_min && mach <= m_max && blockage_ratio <= max_blk && cr >= min_cr && static_temp_k >= t_sat_k;

    Ok(WindTunnelRecord {
        id: 0,
        name,
        tunnel_type: req.tunnel_type,
        test_width_m: width,
        test_height_m: height,
        mach_number: mach,
        stagnation_pressure_kpa: p0_kpa,
        stagnation_temp_k: t0_k,
        contraction_ratio: cr,
        diffuser_recovery: recovery,
        model_frontal_area_m2: model_area,
        static_temp_k: round4(static_temp_k),
        static_pressure_kpa: round4(static_pressure_kpa),
        velocity_m_s: round4(velocity_m_s),
        dynamic_pressure_kpa: round4(dynamic_pressure_kpa),
        unit_reynolds_1e6_m: round4(unit_reynolds_1e6_m),
        blockage_ratio: round4(blockage_ratio),
        drive_power_mw: round4(drive_power_mw),
        compliant,
        locked: req.locked,
    })
}

pub(crate) fn list_wind_tunnels_inner(state: &StudioState) -> Result<Vec<WindTunnelRecord>, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    Ok(cat.wind_tunnels.clone())
}

pub(crate) fn create_wind_tunnel_inner(
    state: &StudioState,
    req: CreateWindTunnelRequest,
) -> Result<WindTunnelRecord, (StatusCode, String)> {
    let mut rec = compute_wind_tunnel(&req)?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    if cat.wind_tunnels.len() >= MAX_PHASE100_RECORDS {
        return Err((StatusCode::BAD_REQUEST, format!("wind tunnel limit ({MAX_PHASE100_RECORDS}) reached")));
    }
    let next_id = cat
        .wind_tunnels
        .iter()
        .map(|x| x.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "wind tunnel ID overflow".to_string()))?;
    rec.id = next_id;
    let before = cat.wind_tunnels.clone();
    cat.wind_tunnels.push(rec.clone());
    let after = cat.wind_tunnels.clone();
    hist.push_undo(StudioCommand::WindTunnelsReplaced { before, after });
    Ok(rec)
}

pub(crate) fn delete_wind_tunnel_inner(state: &StudioState, id: u32, role: Role) -> Result<WindTunnelRecord, (StatusCode, String)> {
    if id == 0 {
        return Err((StatusCode::BAD_REQUEST, "wind tunnel id must be >= 1".to_string()));
    }
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let idx =
        cat.wind_tunnels.iter().position(|x| x.id == id).ok_or_else(|| (StatusCode::NOT_FOUND, format!("wind tunnel {id} not found")))?;
    if cat.wind_tunnels[idx].locked && role != Role::Admin {
        return Err((StatusCode::CONFLICT, format!("wind tunnel {id} is locked; Admin role required to delete")));
    }
    let before = cat.wind_tunnels.clone();
    let removed = cat.wind_tunnels.remove(idx);
    let after = cat.wind_tunnels.clone();
    hist.push_undo(StudioCommand::WindTunnelsReplaced { before, after });
    Ok(removed)
}

pub(crate) async fn api_list_wind_tunnels(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Vec<WindTunnelRecord>>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(list_wind_tunnels_inner(&state)?))
}

pub(crate) async fn api_create_wind_tunnel(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateWindTunnelRequest>,
) -> Result<(StatusCode, Json<WindTunnelRecord>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    Ok((StatusCode::CREATED, Json(create_wind_tunnel_inner(&state, req)?)))
}

pub(crate) async fn api_delete_wind_tunnel(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let (_actor, role) = require_studio_role_with_member_role(&state, &headers, Role::Editor)?;
    let removed = delete_wind_tunnel_inner(&state, id, role)?;
    Ok(Json(json!({ "deleted": removed })))
}

// ============================================================================
// 3. Spacecraft Thermal-Vacuum (TVAC) Chamber (TV #303)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TvacChamberType {
    /// Small-satellite TVAC chamber (NASA-STD-7002 high vacuum <= 1.33e-3 Pa / 1e-5 Torr, buckling SF >= 4.0).
    #[serde(rename = "small_sat_tvac")]
    SmallSat,
    /// Large spacecraft TVAC chamber (<= 1.33e-3 Pa, buckling SF >= 4.0).
    #[serde(rename = "large_spacecraft_tvac")]
    LargeSpacecraft,
    /// Solar-simulator high-vacuum TVAC chamber (<= 1.33e-4 Pa / 1e-6 Torr, buckling SF >= 4.0).
    #[serde(rename = "solar_simulator_tvac")]
    SolarSimulator,
}

impl TvacChamberType {
    fn max_target_pressure_pa(self) -> f64 {
        match self {
            Self::SmallSat | Self::LargeSpacecraft => 1.33e-3,
            Self::SolarSimulator => 1.33e-4,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateTvacChamberRequest {
    pub name: String,
    pub chamber_type: TvacChamberType,
    pub inside_diameter_m: f64,
    pub cylinder_length_m: f64,
    pub target_pressure_pa: f64,
    pub shroud_temp_k: f64,
    pub wall_emissivity: f64,
    pub pumping_speed_l_s: f64,
    pub outgassing_flux_pa_m3_s_m2: f64,
    pub shell_thickness_mm: f64,
    pub stiffener_spacing_m: f64,
    #[serde(default)]
    pub locked: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TvacChamberRecord {
    pub id: u32,
    pub name: String,
    pub chamber_type: TvacChamberType,
    pub inside_diameter_m: f64,
    pub cylinder_length_m: f64,
    pub target_pressure_pa: f64,
    pub shroud_temp_k: f64,
    pub wall_emissivity: f64,
    pub pumping_speed_l_s: f64,
    pub outgassing_flux_pa_m3_s_m2: f64,
    pub shell_thickness_mm: f64,
    pub stiffener_spacing_m: f64,
    pub volume_m3: f64,
    pub surface_area_m2: f64,
    pub equilibrium_pressure_pa: f64,
    pub radiative_load_kw: f64,
    pub critical_buckling_kpa: f64,
    pub buckling_sf: f64,
    pub compliant: bool,
    pub locked: bool,
}

pub(crate) fn compute_tvac_chamber(req: &CreateTvacChamberRequest) -> Result<TvacChamberRecord, (StatusCode, String)> {
    let name = validate_name(&req.name)?;
    let d = check_range(req.inside_diameter_m, 1.0, 20.0, "inside_diameter_m")?;
    let l = check_range(req.cylinder_length_m, 1.0, 30.0, "cylinder_length_m")?;
    let p_target = check_range(req.target_pressure_pa, 1.0e-6, 1.0, "target_pressure_pa")?;
    let t_shroud = check_range(req.shroud_temp_k, 77.0, 400.0, "shroud_temp_k")?;
    let eps = check_range(req.wall_emissivity, 0.05, 0.98, "wall_emissivity")?;
    let s_pump = check_range(req.pumping_speed_l_s, 500.0, 500_000.0, "pumping_speed_l_s")?;
    let q_out = check_range(req.outgassing_flux_pa_m3_s_m2, 1.0e-9, 1.0e-3, "outgassing_flux_pa_m3_s_m2")?;
    let t_mm = check_range(req.shell_thickness_mm, 4.0, 80.0, "shell_thickness_mm")?;
    let l_s = check_range(req.stiffener_spacing_m, 0.3, 10.0, "stiffener_spacing_m")?;

    if l_s > l {
        return Err((StatusCode::BAD_REQUEST, "stiffener_spacing_m must be <= cylinder_length_m".to_string()));
    }

    let t_over_d = (t_mm / 1000.0) / d;
    let wt_geom_term = (l_s / d) - 0.45 * t_over_d.sqrt();
    if wt_geom_term <= 0.05 {
        return Err((
            StatusCode::BAD_REQUEST,
            "stiffener_spacing_m / inside_diameter_m is too small for thin-shell Windenburg-Trilling buckling validity".to_string(),
        ));
    }

    let volume_m3 = std::f64::consts::FRAC_PI_4 * d * d * l;
    let surface_area_m2 = std::f64::consts::PI * d * l + std::f64::consts::FRAC_PI_2 * d * d;
    // Outgassing equilibrium pressure P_eq = (q_out * A_surf) / S_pump_m3_s (Pa)
    let equilibrium_pressure_pa = (q_out * surface_area_m2) / (s_pump / 1000.0);
    // Two-surface concentric grey-body radiative heat exchange between 295 K vessel wall (wall_emissivity)
    // and cryoshroud/hot-shroud (eps_shroud = 0.90, A_shroud / A_wall ~ 1): positive = cooling load, negative = hot-soak heating.
    let sigma = 5.670_374_419e-8_f64;
    let eps_eff = 1.0 / (1.0 / eps + 1.0 / 0.90 - 1.0);
    let radiative_load_kw = (eps_eff * sigma * surface_area_m2 * (295.0_f64.powi(4) - t_shroud.powi(4))) / 1000.0;

    // ASME VIII-1 UG-28 external collapse pressure for 304L stainless steel (E = 193 GPa, nu = 0.29, S_y = 205 MPa):
    // short/intermediate Windenburg-Trilling with long-cylinder P_inf transition and hoop-yield cap P_y = 2 * S_y * (t/D).
    let e_kpa = 193_000_000.0_f64;
    let nu = 0.29_f64;
    let denom = (1.0 - nu * nu).powf(0.75) * wt_geom_term;
    let p_wt = (2.42 * e_kpa * t_over_d.powf(2.5)) / denom;
    let p_inf = (2.0 * e_kpa / (1.0 - nu * nu)) * t_over_d.powi(3);
    let p_elastic = if (l_s / d) >= 1.14 * (1.0 / t_over_d).sqrt() { p_inf } else { p_wt.max(p_inf) };
    let p_yield = 2.0 * 205_000.0 * t_over_d;
    let critical_buckling_kpa = p_elastic.min(p_yield);
    let buckling_sf = critical_buckling_kpa / 101.325;

    let max_target_pa = req.chamber_type.max_target_pressure_pa();
    let compliant = equilibrium_pressure_pa <= p_target && p_target <= max_target_pa && buckling_sf >= 4.0;

    Ok(TvacChamberRecord {
        id: 0,
        name,
        chamber_type: req.chamber_type,
        inside_diameter_m: d,
        cylinder_length_m: l,
        target_pressure_pa: p_target,
        shroud_temp_k: t_shroud,
        wall_emissivity: eps,
        pumping_speed_l_s: s_pump,
        outgassing_flux_pa_m3_s_m2: q_out,
        shell_thickness_mm: t_mm,
        stiffener_spacing_m: l_s,
        volume_m3: round4(volume_m3),
        surface_area_m2: round4(surface_area_m2),
        equilibrium_pressure_pa,
        radiative_load_kw: round4(radiative_load_kw),
        critical_buckling_kpa: round4(critical_buckling_kpa),
        buckling_sf: round4(buckling_sf),
        compliant,
        locked: req.locked,
    })
}

pub(crate) fn list_tvac_chambers_inner(state: &StudioState) -> Result<Vec<TvacChamberRecord>, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    Ok(cat.tvac_chambers.clone())
}

pub(crate) fn create_tvac_chamber_inner(
    state: &StudioState,
    req: CreateTvacChamberRequest,
) -> Result<TvacChamberRecord, (StatusCode, String)> {
    let mut rec = compute_tvac_chamber(&req)?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    if cat.tvac_chambers.len() >= MAX_PHASE100_RECORDS {
        return Err((StatusCode::BAD_REQUEST, format!("TVAC chamber limit ({MAX_PHASE100_RECORDS}) reached")));
    }
    let next_id = cat
        .tvac_chambers
        .iter()
        .map(|x| x.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "TVAC chamber ID overflow".to_string()))?;
    rec.id = next_id;
    let before = cat.tvac_chambers.clone();
    cat.tvac_chambers.push(rec.clone());
    let after = cat.tvac_chambers.clone();
    hist.push_undo(StudioCommand::TvacChambersReplaced { before, after });
    Ok(rec)
}

pub(crate) fn delete_tvac_chamber_inner(state: &StudioState, id: u32, role: Role) -> Result<TvacChamberRecord, (StatusCode, String)> {
    if id == 0 {
        return Err((StatusCode::BAD_REQUEST, "TVAC chamber id must be >= 1".to_string()));
    }
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let idx =
        cat.tvac_chambers.iter().position(|x| x.id == id).ok_or_else(|| (StatusCode::NOT_FOUND, format!("TVAC chamber {id} not found")))?;
    if cat.tvac_chambers[idx].locked && role != Role::Admin {
        return Err((StatusCode::CONFLICT, format!("TVAC chamber {id} is locked; Admin role required to delete")));
    }
    let before = cat.tvac_chambers.clone();
    let removed = cat.tvac_chambers.remove(idx);
    let after = cat.tvac_chambers.clone();
    hist.push_undo(StudioCommand::TvacChambersReplaced { before, after });
    Ok(removed)
}

pub(crate) async fn api_list_tvac_chambers(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Vec<TvacChamberRecord>>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(list_tvac_chambers_inner(&state)?))
}

pub(crate) async fn api_create_tvac_chamber(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateTvacChamberRequest>,
) -> Result<(StatusCode, Json<TvacChamberRecord>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    Ok((StatusCode::CREATED, Json(create_tvac_chamber_inner(&state, req)?)))
}

pub(crate) async fn api_delete_tvac_chamber(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let (_actor, role) = require_studio_role_with_member_role(&state, &headers, Role::Editor)?;
    let removed = delete_tvac_chamber_inner(&state, id, role)?;
    Ok(Json(json!({ "deleted": removed })))
}

// ============================================================================
// 4. MCP 2025-03-26 Dispatch Helpers
// ============================================================================

fn extract_action_and_rest(args: Value) -> Result<(String, Value), (StatusCode, String)> {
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

fn require_id_only(rest: Value) -> Result<u32, (StatusCode, String)> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct IdOnly {
        id: u32,
    }
    let parsed: IdOnly = serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid delete args: {e}")))?;
    Ok(parsed.id)
}

fn require_empty_object(rest: Value) -> Result<(), (StatusCode, String)> {
    match rest {
        Value::Object(m) if m.is_empty() => Ok(()),
        _ => Err((StatusCode::BAD_REQUEST, "unexpected extra arguments for list action".to_string())),
    }
}

pub(crate) fn mcp_manage_launch_pad(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let (action, rest) = extract_action_and_rest(args)?;
    match action.as_str() {
        "list" => {
            require_empty_object(rest)?;
            let items = list_launch_pads_inner(state)?;
            Ok(json!({ "launch_pads": items }))
        }
        "create" => {
            if !matches!(role, Role::Editor | Role::Admin) {
                return Err((StatusCode::FORBIDDEN, "Editor role required to create launch pad".to_string()));
            }
            let req: CreateLaunchPadRequest =
                serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid launch pad args: {e}")))?;
            let rec = create_launch_pad_inner(state, req)?;
            serde_json::to_value(rec).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        }
        "delete" => {
            if !matches!(role, Role::Editor | Role::Admin) {
                return Err((StatusCode::FORBIDDEN, "Editor role required to delete launch pad".to_string()));
            }
            let id = require_id_only(rest)?;
            let removed = delete_launch_pad_inner(state, id, role)?;
            Ok(json!({ "deleted": removed }))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{other}'; expected list|create|delete"))),
    }
}

pub(crate) fn mcp_manage_wind_tunnel(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let (action, rest) = extract_action_and_rest(args)?;
    match action.as_str() {
        "list" => {
            require_empty_object(rest)?;
            let items = list_wind_tunnels_inner(state)?;
            Ok(json!({ "wind_tunnels": items }))
        }
        "create" => {
            if !matches!(role, Role::Editor | Role::Admin) {
                return Err((StatusCode::FORBIDDEN, "Editor role required to create wind tunnel".to_string()));
            }
            let req: CreateWindTunnelRequest =
                serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid wind tunnel args: {e}")))?;
            let rec = create_wind_tunnel_inner(state, req)?;
            serde_json::to_value(rec).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        }
        "delete" => {
            if !matches!(role, Role::Editor | Role::Admin) {
                return Err((StatusCode::FORBIDDEN, "Editor role required to delete wind tunnel".to_string()));
            }
            let id = require_id_only(rest)?;
            let removed = delete_wind_tunnel_inner(state, id, role)?;
            Ok(json!({ "deleted": removed }))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{other}'; expected list|create|delete"))),
    }
}

pub(crate) fn mcp_manage_thermal_vacuum_chamber(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let (action, rest) = extract_action_and_rest(args)?;
    match action.as_str() {
        "list" => {
            require_empty_object(rest)?;
            let items = list_tvac_chambers_inner(state)?;
            Ok(json!({ "tvac_chambers": items }))
        }
        "create" => {
            if !matches!(role, Role::Editor | Role::Admin) {
                return Err((StatusCode::FORBIDDEN, "Editor role required to create TVAC chamber".to_string()));
            }
            let req: CreateTvacChamberRequest =
                serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid TVAC chamber args: {e}")))?;
            let rec = create_tvac_chamber_inner(state, req)?;
            serde_json::to_value(rec).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        }
        "delete" => {
            if !matches!(role, Role::Editor | Role::Admin) {
                return Err((StatusCode::FORBIDDEN, "Editor role required to delete TVAC chamber".to_string()));
            }
            let id = require_id_only(rest)?;
            let removed = delete_tvac_chamber_inner(state, id, role)?;
            Ok(json!({ "deleted": removed }))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{other}'; expected list|create|delete"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phase100_unit_nan_inf_full_field_sweep_and_aerospace_physics() {
        let base_lp = CreateLaunchPadRequest {
            name: "LP".to_string(),
            pad_type: LaunchPadType::OrbitalHeavyLift,
            engine_thrust_mn: 35.0,
            exhaust_velocity_m_s: 3100.0,
            nozzle_exit_area_m2: 22.0,
            trench_area_m2: 260.0,
            deluge_flow_m3_s: 22.0,
            standoff_distance_m: 1500.0,
            tnt_equiv_tonnes: 200.0,
            locked: false,
        };
        let base_wt = CreateWindTunnelRequest {
            name: "WT".to_string(),
            tunnel_type: WindTunnelType::SubsonicClosedReturn,
            test_width_m: 3.0,
            test_height_m: 2.5,
            mach_number: 0.30,
            stagnation_pressure_kpa: 101.325,
            stagnation_temp_k: 300.0,
            contraction_ratio: 9.0,
            diffuser_recovery: 0.80,
            model_frontal_area_m2: 0.25,
            locked: false,
        };
        let base_tv = CreateTvacChamberRequest {
            name: "TV".to_string(),
            chamber_type: TvacChamberType::LargeSpacecraft,
            inside_diameter_m: 4.0,
            cylinder_length_m: 6.0,
            target_pressure_pa: 1.0e-4,
            shroud_temp_k: 80.0,
            wall_emissivity: 0.85,
            pumping_speed_l_s: 100_000.0,
            outgassing_flux_pa_m3_s_m2: 1.0e-6,
            shell_thickness_mm: 16.0,
            stiffener_spacing_m: 1.5,
            locked: false,
        };

        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            for field in 0..7 {
                let mut r = base_lp.clone();
                match field {
                    0 => r.engine_thrust_mn = bad,
                    1 => r.exhaust_velocity_m_s = bad,
                    2 => r.nozzle_exit_area_m2 = bad,
                    3 => r.trench_area_m2 = bad,
                    4 => r.deluge_flow_m3_s = bad,
                    5 => r.standoff_distance_m = bad,
                    _ => r.tnt_equiv_tonnes = bad,
                }
                assert!(compute_launch_pad(&r).is_err());
            }
            for field in 0..8 {
                let mut r = base_wt.clone();
                match field {
                    0 => r.test_width_m = bad,
                    1 => r.test_height_m = bad,
                    2 => r.mach_number = bad,
                    3 => r.stagnation_pressure_kpa = bad,
                    4 => r.stagnation_temp_k = bad,
                    5 => r.contraction_ratio = bad,
                    6 => r.diffuser_recovery = bad,
                    _ => r.model_frontal_area_m2 = bad,
                }
                assert!(compute_wind_tunnel(&r).is_err());
            }
            for field in 0..9 {
                let mut r = base_tv.clone();
                match field {
                    0 => r.inside_diameter_m = bad,
                    1 => r.cylinder_length_m = bad,
                    2 => r.target_pressure_pa = bad,
                    3 => r.shroud_temp_k = bad,
                    4 => r.wall_emissivity = bad,
                    5 => r.pumping_speed_l_s = bad,
                    6 => r.outgassing_flux_pa_m3_s_m2 = bad,
                    7 => r.shell_thickness_mm = bad,
                    _ => r.stiffener_spacing_m = bad,
                }
                assert!(compute_tvac_chamber(&r).is_err());
            }
        }

        // Deluge strictly reduces OASPL vs dry pad
        let mut dry_lp = base_lp.clone();
        dry_lp.deluge_flow_m3_s = 0.0;
        let wet = compute_launch_pad(&base_lp).expect("wet");
        let dry = compute_launch_pad(&dry_lp).expect("dry");
        assert!(wet.oaspl_db < dry.oaspl_db - 4.0);

        // Isentropic static temp & pressure strictly decrease as Mach increases (0.3 -> 2.0)
        let mut sup_wt = base_wt.clone();
        sup_wt.tunnel_type = WindTunnelType::SupersonicBlowdown;
        sup_wt.mach_number = 2.0;
        let sub = compute_wind_tunnel(&base_wt).expect("sub");
        let sup = compute_wind_tunnel(&sup_wt).expect("sup");
        assert!(sup.static_temp_k < sub.static_temp_k);
        assert!(sup.static_pressure_kpa < sub.static_pressure_kpa);

        // Doubling thin-wall TVAC shell thickness (8mm -> 16mm) increases elastic Windenburg-Trilling buckling SF by > 5x (2^2.5 = 5.657)
        let mut thin8_tv = base_tv.clone();
        thin8_tv.shell_thickness_mm = 8.0;
        let thin8 = compute_tvac_chamber(&thin8_tv).expect("thin8");
        let mid16 = compute_tvac_chamber(&base_tv).expect("mid16");
        assert!(mid16.buckling_sf > thin8.buckling_sf * 5.0);

        // Thick-wall TVAC shell is capped by 304L hoop yield P_y = 2 * 205 MPa * (t/D)
        let mut thick_tv = base_tv.clone();
        thick_tv.inside_diameter_m = 1.0;
        thick_tv.cylinder_length_m = 2.0;
        thick_tv.shell_thickness_mm = 80.0;
        thick_tv.stiffener_spacing_m = 1.0;
        let thick = compute_tvac_chamber(&thick_tv).expect("thick");
        assert!(thick.critical_buckling_kpa <= 32_800.1);

        // Long-cylinder elastic collapse P_inf transition (L_s / D >= 1.14 / sqrt(t/D))
        let mut long_tv = base_tv.clone();
        long_tv.inside_diameter_m = 1.0;
        long_tv.cylinder_length_m = 12.0;
        long_tv.shell_thickness_mm = 20.0; // t/D = 0.02 -> transition L_s/D = 8.06
        long_tv.stiffener_spacing_m = 9.0; // L_s/D = 9.0 >= 8.06 -> P_inf
        let long = compute_tvac_chamber(&long_tv).expect("long");
        let expected_p_inf = (2.0 * 193_000_000.0 / (1.0 - 0.29_f64 * 0.29_f64)) * 0.02_f64.powi(3);
        assert!((long.critical_buckling_kpa - expected_p_inf).abs() < 1.0);
    }
}
