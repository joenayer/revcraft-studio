//! Phase 98: Cryogenic LNG Storage, Process Pressure Vessel & Industrial Flare Systems Suite (294 -> 297 MCP tools).
//!
//! - CT #295 (`revcraft_manage_cryogenic_tank`): Flat-bottom vertical cylindrical cryogenic storage tank screening —
//!   API 620 Appendix Q / EN 14620 scope (`design_pressure_kpa <= 103.4 kPa` / 15 psig vapor-space limit) applies to
//!   `full_containment_lng` and `membrane_lng`; `double_wall_liquid_hydrogen` (-253 C) and `liquid_nitrogen_cylindrical`
//!   (-196 C) are general cryogenic screening models outside API 620 App. Q / EN 14620 temperature scope (typically
//!   ASME BPVC Sec. VIII / EN 13458 vacuum-jacketed vessels). Evaluates 1D thermal conduction heat ingress, daily
//!   boil-off rate (BOR %/day), separate vapor-space (`<= 103.4 kPa`) and bottom pressure (`<= 650 kPa`) checks, and
//!   seismic sloshing aspect-ratio screening (`H/D <= 1.5`).
//!
//! - PV #296 (`revcraft_manage_pressure_vessel`): ASME BPVC Section VIII Division 1 cylindrical pressure vessel
//!   screening in the **corroded condition** (`r_corr = r_mm + ca`, `d_corr = d_mm + 2*ca`) — UG-27(c)(1) circumferential
//!   shell thickness & thin-wall validity (`P <= 0.385*S*E` and `t_corr <= 0.5*r_corr`), UG-32(d)/(e)/(f) ellipsoidal
//!   (2:1), torispherical (standard 6% knuckle, `L = D_corr`), and hemispherical head thickness, UG-16(b) `1.5 mm`
//!   minimum corroded thickness, governing corroded MAWP, and UG-99(b) ambient hydrotest pressure (`1.3*MAWP`,
//!   `LSR = S_test/S_design = 1.0` screening; `tangent_length_m` stored as vessel envelope metadata).
//!
//! - FS #297 (`revcraft_manage_flare_stack`): API STD 521 point-source industrial flare stack screening —
//!   heat release rate, Brzustowski-Sommer / API 521 flame length (`L_f = 0.0045 * Q_W^0.477`), downwind wind-tilt
//!   flame center (`wind_speed_m_s`, default `9.0 m/s`, `0.0 m/s` for calm-air screening), conservative MW-dependent
//!   radiative fraction `F` scaling (`1.0x` at `MW <= 20` up to `1.5x` at `MW >= 80`, capped at `0.40`), ground-level
//!   thermal radiation at sterile boundary (`tau = 1.0`, excluding solar), and ideal-gas atmospheric-discharge tip exit
//!   velocity & Mach number (`Z = 1.0`, `gamma = 1.30`, `P_atm = 101.325 kPa`).
//!
//! All `compliant` flags are evaluated on full-precision `f64` quantities prior to display rounding (`round_n`).

use std::f64::consts::{FRAC_PI_4, PI};

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use revcraft_cloud_workshare::Role;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{StudioCommand, StudioState, require_studio_role, require_studio_role_with_member_role};

const MAX_PHASE98_ITEMS: usize = 512;
const GRAVITY_M_S2: f64 = 9.80665;
const P_ATM_KPA: f64 = 101.325;
const API620_MAX_VAPOR_KPA: f64 = 103.4;
const R_UNIVERSAL_KJ_KMOL_K: f64 = 8.3144626;
const FLARE_GAMMA: f64 = 1.30;

fn default_flare_wind_m_s() -> f64 {
    9.0
}

fn round_n(v: f64, decimals: i32) -> f64 {
    let f = 10_f64.powi(decimals);
    (v * f).round() / f
}

fn validate_name(raw: &str, label: &str) -> Result<String, (StatusCode, String)> {
    let trimmed = raw.trim();
    let char_count = trimmed.chars().count();
    if char_count == 0 || char_count > 120 {
        return Err((StatusCode::BAD_REQUEST, format!("{label} name must be 1..=120 non-whitespace chars")));
    }
    if trimmed.chars().any(|c| c.is_control() || matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')) {
        return Err((StatusCode::BAD_REQUEST, format!("{label} name must not contain control or bidi override chars")));
    }
    Ok(trimmed.to_string())
}

fn validate_finite_range(v: f64, min: f64, max: f64, field: &str) -> Result<f64, (StatusCode, String)> {
    if !v.is_finite() || v < min || v > max {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must be finite and within [{min}, {max}]")));
    }
    Ok(v)
}

// ============================================================================
// 1. CT #295: API 620 / EN 14620 Cryogenic Storage Tank
// ============================================================================

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CryogenicTankType {
    FullContainmentLng,
    MembraneLng,
    DoubleWallLiquidHydrogen,
    LiquidNitrogenCylindrical,
}

impl CryogenicTankType {
    /// Returns `(liquid_density_kg_m3, latent_heat_kj_kg, liquid_temp_c, max_bor_pct_day)`.
    fn fluid_props(self) -> (f64, f64, f64, f64) {
        match self {
            Self::FullContainmentLng => (450.0, 510.0, -162.0, 0.05),
            Self::MembraneLng => (450.0, 510.0, -162.0, 0.08),
            Self::DoubleWallLiquidHydrogen => (70.8, 445.0, -253.0, 0.15),
            Self::LiquidNitrogenCylindrical => (808.0, 199.0, -196.0, 0.20),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateCryogenicTankRequest {
    pub name: String,
    pub tank_type: CryogenicTankType,
    pub inner_diameter_m: f64,
    pub liquid_height_m: f64,
    pub insulation_thickness_m: f64,
    pub insulation_k_w_mk: f64,
    pub ambient_temp_c: f64,
    pub design_pressure_kpa: f64,
    #[serde(default)]
    pub locked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CryogenicTankRecord {
    pub id: u32,
    pub name: String,
    pub tank_type: CryogenicTankType,
    pub inner_diameter_m: f64,
    pub liquid_height_m: f64,
    pub insulation_thickness_m: f64,
    pub insulation_k_w_mk: f64,
    pub ambient_temp_c: f64,
    pub design_pressure_kpa: f64,
    pub liquid_volume_m3: f64,
    pub heat_ingress_kw: f64,
    pub bog_mass_rate_kg_day: f64,
    pub boil_off_rate_pct_day: f64,
    pub total_bottom_pressure_kpa: f64,
    pub aspect_ratio_h_to_d: f64,
    pub compliant: bool,
    pub locked: bool,
}

struct ComputedCryogenicTank {
    name: String,
    liquid_volume_m3: f64,
    heat_ingress_kw: f64,
    bog_mass_rate_kg_day: f64,
    boil_off_rate_pct_day: f64,
    total_bottom_pressure_kpa: f64,
    aspect_ratio_h_to_d: f64,
    compliant: bool,
}

fn compute_cryogenic_tank(req: &CreateCryogenicTankRequest) -> Result<ComputedCryogenicTank, (StatusCode, String)> {
    let name = validate_name(&req.name, "cryogenic tank")?;
    let d = validate_finite_range(req.inner_diameter_m, 5.0, 120.0, "inner_diameter_m")?;
    let h = validate_finite_range(req.liquid_height_m, 3.0, 60.0, "liquid_height_m")?;
    let t_ins = validate_finite_range(req.insulation_thickness_m, 0.10, 2.50, "insulation_thickness_m")?;
    let k_ins = validate_finite_range(req.insulation_k_w_mk, 0.002, 0.10, "insulation_k_w_mk")?;
    let t_amb = validate_finite_range(req.ambient_temp_c, -40.0, 55.0, "ambient_temp_c")?;
    let p_des = validate_finite_range(req.design_pressure_kpa, 5.0, 500.0, "design_pressure_kpa")?;

    let (rho_l, h_fg, t_liq, max_bor) = req.tank_type.fluid_props();
    let volume = FRAC_PI_4 * d * d * h;
    let mass_liq = rho_l * volume;
    let area_env = PI * d * h + 2.0 * FRAC_PI_4 * d * d;
    let delta_t = t_amb - t_liq;
    let q_in_kw = (k_ins * area_env * delta_t / t_ins) / 1000.0;
    let bog_kg_s = q_in_kw / h_fg;
    let bog_kg_day = bog_kg_s * 86_400.0;
    let bor_pct_day = 100.0 * bog_kg_day / mass_liq;
    let p_hydro_kpa = (rho_l * GRAVITY_M_S2 * h) / 1000.0;
    let p_total_kpa = p_des + p_hydro_kpa;
    let aspect_ratio = h / d;

    // Enforce API 620 App. Q internal vapor-space design pressure limit (<= 103.4 kPa / 15 psig) separately from liquid hydrostatic head
    let compliant = bor_pct_day <= max_bor && p_des <= API620_MAX_VAPOR_KPA && p_total_kpa <= 650.0 && aspect_ratio <= 1.5;

    Ok(ComputedCryogenicTank {
        name,
        liquid_volume_m3: round_n(volume, 2),
        heat_ingress_kw: round_n(q_in_kw, 3),
        bog_mass_rate_kg_day: round_n(bog_kg_day, 2),
        boil_off_rate_pct_day: round_n(bor_pct_day, 5),
        total_bottom_pressure_kpa: round_n(p_total_kpa, 2),
        aspect_ratio_h_to_d: round_n(aspect_ratio, 4),
        compliant,
    })
}

pub(crate) fn list_cryogenic_tanks_inner(state: &StudioState) -> Result<Vec<CryogenicTankRecord>, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    Ok(cat.cryogenic_tanks.clone())
}

pub(crate) fn create_cryogenic_tank_inner(
    state: &StudioState,
    req: CreateCryogenicTankRequest,
) -> Result<CryogenicTankRecord, (StatusCode, String)> {
    let comp = compute_cryogenic_tank(&req)?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    if cat.cryogenic_tanks.len() >= MAX_PHASE98_ITEMS {
        return Err((StatusCode::BAD_REQUEST, format!("cryogenic tank cap ({MAX_PHASE98_ITEMS}) reached")));
    }
    let next_id = cat
        .cryogenic_tanks
        .iter()
        .map(|r| r.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "cryogenic tank ID overflow".to_string()))?;
    let rec = CryogenicTankRecord {
        id: next_id,
        name: comp.name,
        tank_type: req.tank_type,
        inner_diameter_m: req.inner_diameter_m,
        liquid_height_m: req.liquid_height_m,
        insulation_thickness_m: req.insulation_thickness_m,
        insulation_k_w_mk: req.insulation_k_w_mk,
        ambient_temp_c: req.ambient_temp_c,
        design_pressure_kpa: req.design_pressure_kpa,
        liquid_volume_m3: comp.liquid_volume_m3,
        heat_ingress_kw: comp.heat_ingress_kw,
        bog_mass_rate_kg_day: comp.bog_mass_rate_kg_day,
        boil_off_rate_pct_day: comp.boil_off_rate_pct_day,
        total_bottom_pressure_kpa: comp.total_bottom_pressure_kpa,
        aspect_ratio_h_to_d: comp.aspect_ratio_h_to_d,
        compliant: comp.compliant,
        locked: req.locked,
    };
    let before = cat.cryogenic_tanks.clone();
    cat.cryogenic_tanks.push(rec.clone());
    let after = cat.cryogenic_tanks.clone();
    hist.push_undo(StudioCommand::CryogenicTanksChanged { before, after });
    Ok(rec)
}

pub(crate) fn delete_cryogenic_tank_inner(state: &StudioState, id: u32, role: Role) -> Result<CryogenicTankRecord, (StatusCode, String)> {
    if id == 0 {
        return Err((StatusCode::BAD_REQUEST, "id must be >= 1".to_string()));
    }
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let idx = cat
        .cryogenic_tanks
        .iter()
        .position(|r| r.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("cryogenic tank {id} not found")))?;
    if cat.cryogenic_tanks[idx].locked && role != Role::Admin {
        return Err((StatusCode::CONFLICT, format!("cryogenic tank {id} is locked; Admin role required")));
    }
    let before = cat.cryogenic_tanks.clone();
    let removed = cat.cryogenic_tanks.remove(idx);
    let after = cat.cryogenic_tanks.clone();
    hist.push_undo(StudioCommand::CryogenicTanksChanged { before, after });
    Ok(removed)
}

pub(crate) async fn api_list_cryogenic_tanks(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Vec<CryogenicTankRecord>>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(list_cryogenic_tanks_inner(&state)?))
}

pub(crate) async fn api_create_cryogenic_tank(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateCryogenicTankRequest>,
) -> Result<(StatusCode, Json<CryogenicTankRecord>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    Ok((StatusCode::CREATED, Json(create_cryogenic_tank_inner(&state, req)?)))
}

pub(crate) async fn api_delete_cryogenic_tank(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let (_actor, role) = require_studio_role_with_member_role(&state, &headers, Role::Editor)?;
    let removed = delete_cryogenic_tank_inner(&state, id, role)?;
    Ok(Json(json!({ "deleted": removed })))
}

// ============================================================================
// 2. PV #296: ASME BPVC Section VIII Division 1 Cylindrical Pressure Vessel
// ============================================================================

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum VesselHeadType {
    #[serde(rename = "ellipsoidal_2to1")]
    Ellipsoidal2to1,
    Hemispherical,
    TorisphericalAsme,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreatePressureVesselRequest {
    pub name: String,
    pub head_type: VesselHeadType,
    pub inside_diameter_m: f64,
    pub tangent_length_m: f64,
    pub design_pressure_mpa: f64,
    pub allowable_stress_mpa: f64,
    pub joint_efficiency: f64,
    pub corrosion_allowance_mm: f64,
    pub nominal_wall_mm: f64,
    #[serde(default)]
    pub locked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PressureVesselRecord {
    pub id: u32,
    pub name: String,
    pub head_type: VesselHeadType,
    pub inside_diameter_m: f64,
    pub tangent_length_m: f64,
    pub design_pressure_mpa: f64,
    pub allowable_stress_mpa: f64,
    pub joint_efficiency: f64,
    pub corrosion_allowance_mm: f64,
    pub nominal_wall_mm: f64,
    pub required_shell_mm: f64,
    pub required_head_mm: f64,
    pub min_total_wall_mm: f64,
    pub mawp_mpa: f64,
    pub hydrotest_pressure_mpa: f64,
    pub wall_utilization: f64,
    pub compliant: bool,
    pub locked: bool,
}

struct ComputedPressureVessel {
    name: String,
    required_shell_mm: f64,
    required_head_mm: f64,
    min_total_wall_mm: f64,
    mawp_mpa: f64,
    hydrotest_pressure_mpa: f64,
    wall_utilization: f64,
    compliant: bool,
}

fn compute_pressure_vessel(req: &CreatePressureVesselRequest) -> Result<ComputedPressureVessel, (StatusCode, String)> {
    let name = validate_name(&req.name, "pressure vessel")?;
    let d_m = validate_finite_range(req.inside_diameter_m, 0.30, 12.0, "inside_diameter_m")?;
    let _l_m = validate_finite_range(req.tangent_length_m, 0.50, 40.0, "tangent_length_m")?;
    let p = validate_finite_range(req.design_pressure_mpa, 0.10, 25.0, "design_pressure_mpa")?;
    let s = validate_finite_range(req.allowable_stress_mpa, 50.0, 300.0, "allowable_stress_mpa")?;
    let e = validate_finite_range(req.joint_efficiency, 0.70, 1.00, "joint_efficiency")?;
    let ca = validate_finite_range(req.corrosion_allowance_mm, 0.0, 12.0, "corrosion_allowance_mm")?;
    let t_nom = validate_finite_range(req.nominal_wall_mm, 3.0, 250.0, "nominal_wall_mm")?;

    let d_mm = d_m * 1000.0;
    let r_mm = 0.5 * d_mm;
    // ASME BPVC Section VIII Div. 1 requires UG-27/UG-32 thickness & MAWP in the corroded condition
    let r_corr = r_mm + ca;
    let d_corr = d_mm + 2.0 * ca;
    let se = s * e;

    // UG-27(c)(1) circumferential stress (SE - 0.6P >= 35 - 15 = 20 MPa > 0 over valid bounds)
    let t_shell_req = (p * r_corr) / (se - 0.6 * p);

    // UG-32 corroded head thickness
    let t_head_req = match req.head_type {
        VesselHeadType::Ellipsoidal2to1 => (p * d_corr) / (2.0 * se - 0.2 * p),
        VesselHeadType::Hemispherical => (p * r_corr) / (2.0 * se - 0.2 * p),
        VesselHeadType::TorisphericalAsme => (0.885 * p * d_corr) / (se - 0.1 * p),
    };

    let t_corr = (t_nom - ca).max(0.0);
    let t_min_total = t_shell_req.max(t_head_req) + ca;

    // Corroded MAWP (governing minimum of shell & head using corroded r_corr/d_corr)
    let mawp_shell = (se * t_corr) / (r_corr + 0.6 * t_corr);
    let mawp_head = match req.head_type {
        VesselHeadType::Ellipsoidal2to1 => (2.0 * se * t_corr) / (d_corr + 0.2 * t_corr),
        VesselHeadType::Hemispherical => (2.0 * se * t_corr) / (r_corr + 0.2 * t_corr),
        VesselHeadType::TorisphericalAsme => (se * t_corr) / (0.885 * d_corr + 0.1 * t_corr),
    };
    let mawp = mawp_shell.min(mawp_head);
    let hydrotest = 1.3 * mawp;
    let utilization = t_min_total / t_nom;

    // UG-27(c)(1) thin-wall regime (P <= 0.385*S*E and t_corr <= 0.5*r_corr), UG-16(b) min corroded wall 1.5 mm, and wall adequacy
    let compliant = t_nom >= t_min_total && p <= 0.385 * se && t_corr >= 1.5 && t_corr <= 0.5 * r_corr;

    Ok(ComputedPressureVessel {
        name,
        required_shell_mm: round_n(t_shell_req, 3),
        required_head_mm: round_n(t_head_req, 3),
        min_total_wall_mm: round_n(t_min_total, 3),
        mawp_mpa: round_n(mawp, 4),
        hydrotest_pressure_mpa: round_n(hydrotest, 4),
        wall_utilization: round_n(utilization, 4),
        compliant,
    })
}

pub(crate) fn list_pressure_vessels_inner(state: &StudioState) -> Result<Vec<PressureVesselRecord>, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    Ok(cat.pressure_vessels.clone())
}

pub(crate) fn create_pressure_vessel_inner(
    state: &StudioState,
    req: CreatePressureVesselRequest,
) -> Result<PressureVesselRecord, (StatusCode, String)> {
    let comp = compute_pressure_vessel(&req)?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    if cat.pressure_vessels.len() >= MAX_PHASE98_ITEMS {
        return Err((StatusCode::BAD_REQUEST, format!("pressure vessel cap ({MAX_PHASE98_ITEMS}) reached")));
    }
    let next_id = cat
        .pressure_vessels
        .iter()
        .map(|r| r.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "pressure vessel ID overflow".to_string()))?;
    let rec = PressureVesselRecord {
        id: next_id,
        name: comp.name,
        head_type: req.head_type,
        inside_diameter_m: req.inside_diameter_m,
        tangent_length_m: req.tangent_length_m,
        design_pressure_mpa: req.design_pressure_mpa,
        allowable_stress_mpa: req.allowable_stress_mpa,
        joint_efficiency: req.joint_efficiency,
        corrosion_allowance_mm: req.corrosion_allowance_mm,
        nominal_wall_mm: req.nominal_wall_mm,
        required_shell_mm: comp.required_shell_mm,
        required_head_mm: comp.required_head_mm,
        min_total_wall_mm: comp.min_total_wall_mm,
        mawp_mpa: comp.mawp_mpa,
        hydrotest_pressure_mpa: comp.hydrotest_pressure_mpa,
        wall_utilization: comp.wall_utilization,
        compliant: comp.compliant,
        locked: req.locked,
    };
    let before = cat.pressure_vessels.clone();
    cat.pressure_vessels.push(rec.clone());
    let after = cat.pressure_vessels.clone();
    hist.push_undo(StudioCommand::PressureVesselsChanged { before, after });
    Ok(rec)
}

pub(crate) fn delete_pressure_vessel_inner(state: &StudioState, id: u32, role: Role) -> Result<PressureVesselRecord, (StatusCode, String)> {
    if id == 0 {
        return Err((StatusCode::BAD_REQUEST, "id must be >= 1".to_string()));
    }
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let idx = cat
        .pressure_vessels
        .iter()
        .position(|r| r.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("pressure vessel {id} not found")))?;
    if cat.pressure_vessels[idx].locked && role != Role::Admin {
        return Err((StatusCode::CONFLICT, format!("pressure vessel {id} is locked; Admin role required")));
    }
    let before = cat.pressure_vessels.clone();
    let removed = cat.pressure_vessels.remove(idx);
    let after = cat.pressure_vessels.clone();
    hist.push_undo(StudioCommand::PressureVesselsChanged { before, after });
    Ok(removed)
}

pub(crate) async fn api_list_pressure_vessels(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Vec<PressureVesselRecord>>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(list_pressure_vessels_inner(&state)?))
}

pub(crate) async fn api_create_pressure_vessel(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreatePressureVesselRequest>,
) -> Result<(StatusCode, Json<PressureVesselRecord>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    Ok((StatusCode::CREATED, Json(create_pressure_vessel_inner(&state, req)?)))
}

pub(crate) async fn api_delete_pressure_vessel(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let (_actor, role) = require_studio_role_with_member_role(&state, &headers, Role::Editor)?;
    let removed = delete_pressure_vessel_inner(&state, id, role)?;
    Ok(Json(json!({ "deleted": removed })))
}

// ============================================================================
// 3. FS #297: API STD 521 Industrial Flare Stack
// ============================================================================

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FlareTipType {
    PipeFlare,
    SteamAssisted,
    AirAssisted,
    SonicMultiPoint,
}

impl FlareTipType {
    /// Returns `(radiative_fraction_f, max_emergency_mach)`.
    fn tip_params(self) -> (f64, f64) {
        match self {
            Self::PipeFlare => (0.20, 0.50),
            Self::SteamAssisted => (0.18, 0.50),
            Self::AirAssisted => (0.15, 0.50),
            Self::SonicMultiPoint => (0.12, 1.00),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateFlareStackRequest {
    pub name: String,
    pub tip_type: FlareTipType,
    pub mass_flow_kg_s: f64,
    pub molecular_weight_kg_kmol: f64,
    pub lower_heating_value_mj_kg: f64,
    pub gas_temp_k: f64,
    pub tip_diameter_m: f64,
    pub stack_height_m: f64,
    pub sterile_radius_m: f64,
    pub max_radiation_kw_m2: f64,
    #[serde(default = "default_flare_wind_m_s")]
    pub wind_speed_m_s: f64,
    #[serde(default)]
    pub locked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FlareStackRecord {
    pub id: u32,
    pub name: String,
    pub tip_type: FlareTipType,
    pub mass_flow_kg_s: f64,
    pub molecular_weight_kg_kmol: f64,
    pub lower_heating_value_mj_kg: f64,
    pub gas_temp_k: f64,
    pub tip_diameter_m: f64,
    pub stack_height_m: f64,
    pub sterile_radius_m: f64,
    pub max_radiation_kw_m2: f64,
    pub wind_speed_m_s: f64,
    pub effective_radiative_fraction: f64,
    pub heat_release_kw: f64,
    pub flame_length_m: f64,
    pub slant_distance_m: f64,
    pub radiation_kw_m2: f64,
    pub exit_velocity_m_s: f64,
    pub exit_mach: f64,
    pub compliant: bool,
    pub locked: bool,
}

struct ComputedFlareStack {
    name: String,
    effective_radiative_fraction: f64,
    heat_release_kw: f64,
    flame_length_m: f64,
    slant_distance_m: f64,
    radiation_kw_m2: f64,
    exit_velocity_m_s: f64,
    exit_mach: f64,
    compliant: bool,
}

fn compute_flare_stack(req: &CreateFlareStackRequest) -> Result<ComputedFlareStack, (StatusCode, String)> {
    let name = validate_name(&req.name, "flare stack")?;
    let m_dot = validate_finite_range(req.mass_flow_kg_s, 0.5, 500.0, "mass_flow_kg_s")?;
    let mw = validate_finite_range(req.molecular_weight_kg_kmol, 2.0, 120.0, "molecular_weight_kg_kmol")?;
    let lhv = validate_finite_range(req.lower_heating_value_mj_kg, 10.0, 120.0, "lower_heating_value_mj_kg")?;
    let t_g = validate_finite_range(req.gas_temp_k, 200.0, 800.0, "gas_temp_k")?;
    let d_tip = validate_finite_range(req.tip_diameter_m, 0.10, 3.0, "tip_diameter_m")?;
    let h_stack = validate_finite_range(req.stack_height_m, 10.0, 180.0, "stack_height_m")?;
    let r_sterile = validate_finite_range(req.sterile_radius_m, 15.0, 400.0, "sterile_radius_m")?;
    let k_max = validate_finite_range(req.max_radiation_kw_m2, 1.58, 9.46, "max_radiation_kw_m2")?;
    let wind = validate_finite_range(req.wind_speed_m_s, 0.0, 40.0, "wind_speed_m_s")?;

    let (f_base, max_mach) = req.tip_type.tip_params();
    // Conservative API STD 521 MW-dependent radiative fraction scaling (1.0x for MW <= 20 up to 1.5x at MW >= 80, capped at 0.40)
    let mw_factor = 1.0 + 0.5 * ((mw - 20.0).clamp(0.0, 60.0) / 60.0);
    let f_rad = (f_base * mw_factor).min(0.40);

    let rho_g = (P_ATM_KPA * mw) / (R_UNIVERSAL_KJ_KMOL_K * t_g);
    let a_tip = FRAC_PI_4 * d_tip * d_tip;
    let v_exit = m_dot / (rho_g * a_tip);
    let c_sound = ((FLARE_GAMMA * R_UNIVERSAL_KJ_KMOL_K * 1000.0 * t_g) / mw).sqrt();
    let mach = v_exit / c_sound;

    let q_rel_kw = m_dot * lhv * 1000.0;
    let q_rel_w = q_rel_kw * 1000.0;
    let flame_len = 0.0045 * q_rel_w.powf(0.477);
    // API STD 521 downwind wind-tilt geometry (theta = 0 at wind = 0; capped at 45 deg)
    let tilt_rad = (wind / v_exit.max(1.0)).atan().min(FRAC_PI_4);
    let y_flame = h_stack + 0.5 * flame_len * tilt_rad.cos();
    let x_flame = 0.5 * flame_len * tilt_rad.sin();
    let dx_downwind = (r_sterile - x_flame).max(0.0);
    let d_slant = (y_flame * y_flame + dx_downwind * dx_downwind).sqrt();
    // API STD 521 point-source thermal radiation with conservative tau = 1.0 (excluding solar)
    let radiation_kw_m2 = (f_rad * q_rel_kw) / (4.0 * PI * d_slant * d_slant);

    let compliant = radiation_kw_m2 <= k_max && mach <= max_mach;

    Ok(ComputedFlareStack {
        name,
        effective_radiative_fraction: round_n(f_rad, 4),
        heat_release_kw: round_n(q_rel_kw, 1),
        flame_length_m: round_n(flame_len, 2),
        slant_distance_m: round_n(d_slant, 2),
        radiation_kw_m2: round_n(radiation_kw_m2, 4),
        exit_velocity_m_s: round_n(v_exit, 2),
        exit_mach: round_n(mach, 4),
        compliant,
    })
}

pub(crate) fn list_flare_stacks_inner(state: &StudioState) -> Result<Vec<FlareStackRecord>, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    Ok(cat.flare_stacks.clone())
}

pub(crate) fn create_flare_stack_inner(
    state: &StudioState,
    req: CreateFlareStackRequest,
) -> Result<FlareStackRecord, (StatusCode, String)> {
    let comp = compute_flare_stack(&req)?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    if cat.flare_stacks.len() >= MAX_PHASE98_ITEMS {
        return Err((StatusCode::BAD_REQUEST, format!("flare stack cap ({MAX_PHASE98_ITEMS}) reached")));
    }
    let next_id = cat
        .flare_stacks
        .iter()
        .map(|r| r.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "flare stack ID overflow".to_string()))?;
    let rec = FlareStackRecord {
        id: next_id,
        name: comp.name,
        tip_type: req.tip_type,
        mass_flow_kg_s: req.mass_flow_kg_s,
        molecular_weight_kg_kmol: req.molecular_weight_kg_kmol,
        lower_heating_value_mj_kg: req.lower_heating_value_mj_kg,
        gas_temp_k: req.gas_temp_k,
        tip_diameter_m: req.tip_diameter_m,
        stack_height_m: req.stack_height_m,
        sterile_radius_m: req.sterile_radius_m,
        max_radiation_kw_m2: req.max_radiation_kw_m2,
        wind_speed_m_s: req.wind_speed_m_s,
        effective_radiative_fraction: comp.effective_radiative_fraction,
        heat_release_kw: comp.heat_release_kw,
        flame_length_m: comp.flame_length_m,
        slant_distance_m: comp.slant_distance_m,
        radiation_kw_m2: comp.radiation_kw_m2,
        exit_velocity_m_s: comp.exit_velocity_m_s,
        exit_mach: comp.exit_mach,
        compliant: comp.compliant,
        locked: req.locked,
    };
    let before = cat.flare_stacks.clone();
    cat.flare_stacks.push(rec.clone());
    let after = cat.flare_stacks.clone();
    hist.push_undo(StudioCommand::FlareStacksChanged { before, after });
    Ok(rec)
}

pub(crate) fn delete_flare_stack_inner(state: &StudioState, id: u32, role: Role) -> Result<FlareStackRecord, (StatusCode, String)> {
    if id == 0 {
        return Err((StatusCode::BAD_REQUEST, "id must be >= 1".to_string()));
    }
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let idx =
        cat.flare_stacks.iter().position(|r| r.id == id).ok_or_else(|| (StatusCode::NOT_FOUND, format!("flare stack {id} not found")))?;
    if cat.flare_stacks[idx].locked && role != Role::Admin {
        return Err((StatusCode::CONFLICT, format!("flare stack {id} is locked; Admin role required")));
    }
    let before = cat.flare_stacks.clone();
    let removed = cat.flare_stacks.remove(idx);
    let after = cat.flare_stacks.clone();
    hist.push_undo(StudioCommand::FlareStacksChanged { before, after });
    Ok(removed)
}

pub(crate) async fn api_list_flare_stacks(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Vec<FlareStackRecord>>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(list_flare_stacks_inner(&state)?))
}

pub(crate) async fn api_create_flare_stack(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateFlareStackRequest>,
) -> Result<(StatusCode, Json<FlareStackRecord>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    Ok((StatusCode::CREATED, Json(create_flare_stack_inner(&state, req)?)))
}

pub(crate) async fn api_delete_flare_stack(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let (_actor, role) = require_studio_role_with_member_role(&state, &headers, Role::Editor)?;
    let removed = delete_flare_stack_inner(&state, id, role)?;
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

pub(crate) fn mcp_manage_cryogenic_tank(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let (action, rest) = extract_action_and_rest(args)?;
    match action.as_str() {
        "list" => {
            require_empty_object(rest)?;
            let items = list_cryogenic_tanks_inner(state)?;
            Ok(json!({ "cryogenic_tanks": items }))
        }
        "create" => {
            if !matches!(role, Role::Editor | Role::Admin) {
                return Err((StatusCode::FORBIDDEN, "Editor role required to create cryogenic tank".to_string()));
            }
            let req: CreateCryogenicTankRequest =
                serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid cryogenic tank args: {e}")))?;
            let rec = create_cryogenic_tank_inner(state, req)?;
            serde_json::to_value(rec).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        }
        "delete" => {
            if !matches!(role, Role::Editor | Role::Admin) {
                return Err((StatusCode::FORBIDDEN, "Editor role required to delete cryogenic tank".to_string()));
            }
            let id = require_id_only(rest)?;
            let removed = delete_cryogenic_tank_inner(state, id, role)?;
            Ok(json!({ "deleted": removed }))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{other}'; expected list|create|delete"))),
    }
}

pub(crate) fn mcp_manage_pressure_vessel(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let (action, rest) = extract_action_and_rest(args)?;
    match action.as_str() {
        "list" => {
            require_empty_object(rest)?;
            let items = list_pressure_vessels_inner(state)?;
            Ok(json!({ "pressure_vessels": items }))
        }
        "create" => {
            if !matches!(role, Role::Editor | Role::Admin) {
                return Err((StatusCode::FORBIDDEN, "Editor role required to create pressure vessel".to_string()));
            }
            let req: CreatePressureVesselRequest =
                serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid pressure vessel args: {e}")))?;
            let rec = create_pressure_vessel_inner(state, req)?;
            serde_json::to_value(rec).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        }
        "delete" => {
            if !matches!(role, Role::Editor | Role::Admin) {
                return Err((StatusCode::FORBIDDEN, "Editor role required to delete pressure vessel".to_string()));
            }
            let id = require_id_only(rest)?;
            let removed = delete_pressure_vessel_inner(state, id, role)?;
            Ok(json!({ "deleted": removed }))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{other}'; expected list|create|delete"))),
    }
}

pub(crate) fn mcp_manage_flare_stack(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let (action, rest) = extract_action_and_rest(args)?;
    match action.as_str() {
        "list" => {
            require_empty_object(rest)?;
            let items = list_flare_stacks_inner(state)?;
            Ok(json!({ "flare_stacks": items }))
        }
        "create" => {
            if !matches!(role, Role::Editor | Role::Admin) {
                return Err((StatusCode::FORBIDDEN, "Editor role required to create flare stack".to_string()));
            }
            let req: CreateFlareStackRequest =
                serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid flare stack args: {e}")))?;
            let rec = create_flare_stack_inner(state, req)?;
            serde_json::to_value(rec).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        }
        "delete" => {
            if !matches!(role, Role::Editor | Role::Admin) {
                return Err((StatusCode::FORBIDDEN, "Editor role required to delete flare stack".to_string()));
            }
            let id = require_id_only(rest)?;
            let removed = delete_flare_stack_inner(state, id, role)?;
            Ok(json!({ "deleted": removed }))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{other}'; expected list|create|delete"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phase98_unit_nan_inf_rejected_and_physics_exact() {
        // Parameterize NaN, +Inf, -Inf across all 3 solvers
        for bad_val in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let bad_ct = CreateCryogenicTankRequest {
                name: "Bad".to_string(),
                tank_type: CryogenicTankType::FullContainmentLng,
                inner_diameter_m: bad_val,
                liquid_height_m: 30.0,
                insulation_thickness_m: 1.0,
                insulation_k_w_mk: 0.03,
                ambient_temp_c: 25.0,
                design_pressure_kpa: 25.0,
                locked: false,
            };
            assert!(compute_cryogenic_tank(&bad_ct).is_err());

            let bad_pv = CreatePressureVesselRequest {
                name: "Bad".to_string(),
                head_type: VesselHeadType::Ellipsoidal2to1,
                inside_diameter_m: 2.0,
                tangent_length_m: 6.0,
                design_pressure_mpa: bad_val,
                allowable_stress_mpa: 138.0,
                joint_efficiency: 1.0,
                corrosion_allowance_mm: 3.0,
                nominal_wall_mm: 25.0,
                locked: false,
            };
            assert!(compute_pressure_vessel(&bad_pv).is_err());

            let bad_fs = CreateFlareStackRequest {
                name: "Bad".to_string(),
                tip_type: FlareTipType::PipeFlare,
                mass_flow_kg_s: bad_val,
                molecular_weight_kg_kmol: 28.0,
                lower_heating_value_mj_kg: 46.0,
                gas_temp_k: 350.0,
                tip_diameter_m: 1.2,
                stack_height_m: 85.0,
                sterile_radius_m: 120.0,
                max_radiation_kw_m2: 4.73,
                wind_speed_m_s: 9.0,
                locked: false,
            };
            assert!(compute_flare_stack(&bad_fs).is_err());
        }

        // Exact ASME VIII-1 corroded head ordering & reference values at D=2.4 m, CA=3 mm (d_corr=2406, r_corr=1203)
        let mk_pv = |head_type| CreatePressureVesselRequest {
            name: "Compare".to_string(),
            head_type,
            inside_diameter_m: 2.4,
            tangent_length_m: 8.0,
            design_pressure_mpa: 2.5,
            allowable_stress_mpa: 138.0,
            joint_efficiency: 1.0,
            corrosion_allowance_mm: 3.0,
            nominal_wall_mm: 45.0,
            locked: false,
        };
        let hemi = compute_pressure_vessel(&mk_pv(VesselHeadType::Hemispherical)).expect("hemi");
        let ellip = compute_pressure_vessel(&mk_pv(VesselHeadType::Ellipsoidal2to1)).expect("ellip");
        let tori = compute_pressure_vessel(&mk_pv(VesselHeadType::TorisphericalAsme)).expect("tori");
        assert!((hemi.required_head_mm - 10.917).abs() < 0.01);
        assert!((ellip.required_head_mm - 21.833).abs() < 0.01);
        assert!((tori.required_head_mm - 38.645).abs() < 0.01);
        assert!(hemi.compliant && ellip.compliant && tori.compliant);

        // API 521 radiative fraction ordering & MW scaling at identical flow/wind
        let mk_fs = |tip_type, mw, wind| CreateFlareStackRequest {
            name: "Flare".to_string(),
            tip_type,
            mass_flow_kg_s: 25.0,
            molecular_weight_kg_kmol: mw,
            lower_heating_value_mj_kg: 46.0,
            gas_temp_k: 350.0,
            tip_diameter_m: 1.2,
            stack_height_m: 85.0,
            sterile_radius_m: 120.0,
            max_radiation_kw_m2: 4.73,
            wind_speed_m_s: wind,
            locked: false,
        };
        let sonic = compute_flare_stack(&mk_fs(FlareTipType::SonicMultiPoint, 28.0, 9.0)).expect("sonic");
        let air = compute_flare_stack(&mk_fs(FlareTipType::AirAssisted, 28.0, 9.0)).expect("air");
        let steam = compute_flare_stack(&mk_fs(FlareTipType::SteamAssisted, 28.0, 9.0)).expect("steam");
        let pipe = compute_flare_stack(&mk_fs(FlareTipType::PipeFlare, 28.0, 9.0)).expect("pipe");
        assert!(sonic.radiation_kw_m2 < air.radiation_kw_m2);
        assert!(air.radiation_kw_m2 < steam.radiation_kw_m2);
        assert!(steam.radiation_kw_m2 < pipe.radiation_kw_m2);
        // Heavy MW (80) scales PipeFlare radiative fraction from 0.20 (at MW=16) to 0.30
        let pipe_light = compute_flare_stack(&mk_fs(FlareTipType::PipeFlare, 16.0, 0.0)).expect("pipe_light");
        let pipe_heavy = compute_flare_stack(&mk_fs(FlareTipType::PipeFlare, 80.0, 0.0)).expect("pipe_heavy");
        assert!((pipe_light.effective_radiative_fraction - 0.20).abs() < 1e-4);
        assert!((pipe_heavy.effective_radiative_fraction - 0.30).abs() < 1e-4);
    }
}
