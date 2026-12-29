//! Phase 97: Mining, Tailings & Ore Processing Infrastructure Suite (291 -> 294 MCP tools).
//! - TS #292 (`revcraft_manage_tailings_embankment`): GISTM / ICOLD tailings storage facility embankment
//!   mid-height (`z = 0.5*H`) planar infinite-slope static & pseudo-static seismic screening FS (does not
//!   evaluate undrained liquefaction per GISTM Req. 4.6) + Dupuit zero-tailwater phreatic seepage.
//! - MV #293 (`revcraft_manage_mine_ventilation`): Atkinson underground mine airway density-corrected
//!   resistance, friction + shock pressure drop, fan shaft power, Murgue equivalent orifice (`Cd ≈ 0.65`,
//!   coefficient `1.2`), and `0.06 m^3/s per kW` diesel-dilution screening baseline (international statutory
//!   guideline; US MSHA engine airflow is certified per engine under 30 CFR Part 7, while 30 CFR §57.5060
//!   regulates DPM exposure at 160 ug/m^3).
//! - MC #294 (`revcraft_manage_ore_comminution`): Bond's Third Theory of Comminution (1952) specific grinding
//!   energy (metric-tonne `Wi`), pinion/motor power, tumbling-mill centrifuging critical speed (`Nc` skipped
//!   for counter-rotating `HpgrCircuit` rolls), and hydrocyclone circulating-load mass balance.
//!
//! Note: All `compliant` flags are evaluated on full-precision floats before display rounding (`round_n`).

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

fn require_editor(role: Role, op: &str) -> Result<(), (StatusCode, String)> {
    if matches!(role, Role::Editor | Role::Admin) {
        Ok(())
    } else {
        Err((StatusCode::FORBIDDEN, format!("Editor or Admin role required to {op}")))
    }
}

const MAX_PHASE97_ITEMS: usize = 512;
const GRAVITY_M_S2: f64 = 9.80665;

fn validate_name(raw: &str, label: &str) -> Result<String, (StatusCode, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 120 || trimmed.chars().any(char::is_control) {
        return Err((StatusCode::BAD_REQUEST, format!("{label} name must be 1..=120 non-control characters")));
    }
    Ok(trimmed.to_string())
}

fn validate_range(val: f64, min: f64, max: f64, label: &str) -> Result<f64, (StatusCode, String)> {
    if !val.is_finite() || val < min || val > max {
        return Err((StatusCode::BAD_REQUEST, format!("{label} must be finite in {min}..={max}")));
    }
    Ok(val)
}

fn validate_id(id: u32, label: &str) -> Result<u32, (StatusCode, String)> {
    if id == 0 {
        return Err((StatusCode::BAD_REQUEST, format!("{label} id must be >= 1")));
    }
    Ok(id)
}

fn round_n(v: f64, decimals: i32) -> f64 {
    let factor = 10.0_f64.powi(decimals);
    (v * factor).round() / factor
}

// ============================================================================
// 1. TS #292: Tailings Storage Facility (TSF) Embankment Stability & Seepage
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TailingsRaiseMethod {
    Downstream,
    Centerline,
    Upstream,
    FilteredDryStack,
}

impl TailingsRaiseMethod {
    fn min_fs_seismic(self) -> f64 {
        match self {
            Self::Upstream => 1.15,
            Self::Downstream | Self::Centerline | Self::FilteredDryStack => 1.10,
        }
    }

    fn min_beach_width_m(self) -> f64 {
        match self {
            Self::Upstream => 150.0,
            Self::Centerline => 100.0,
            Self::Downstream => 50.0,
            Self::FilteredDryStack => 0.0,
        }
    }

    fn phreatic_head_ratio(self) -> f64 {
        match self {
            Self::FilteredDryStack => 0.15,
            Self::Downstream | Self::Centerline | Self::Upstream => 0.85,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateTailingsEmbankmentRequest {
    pub name: String,
    pub raise_method: TailingsRaiseMethod,
    pub embankment_height_m: f64,
    pub downstream_slope_h_to_v: f64,
    pub crest_width_m: f64,
    pub friction_angle_deg: f64,
    pub cohesion_kpa: f64,
    pub unit_weight_kn_m3: f64,
    pub pore_pressure_ratio_ru: f64,
    pub seismic_coeff_kh: f64,
    pub beach_width_m: f64,
    pub hydraulic_conductivity_m_s: f64,
    #[serde(default)]
    pub locked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TailingsEmbankmentRecord {
    pub id: u32,
    pub name: String,
    pub raise_method: TailingsRaiseMethod,
    pub embankment_height_m: f64,
    pub downstream_slope_h_to_v: f64,
    pub crest_width_m: f64,
    pub friction_angle_deg: f64,
    pub cohesion_kpa: f64,
    pub unit_weight_kn_m3: f64,
    pub pore_pressure_ratio_ru: f64,
    pub seismic_coeff_kh: f64,
    pub beach_width_m: f64,
    pub hydraulic_conductivity_m_s: f64,
    pub slope_angle_deg: f64,
    pub embankment_area_m2_per_m: f64,
    pub fs_static: f64,
    pub fs_seismic: f64,
    pub seepage_m3_day_m: f64,
    pub compliant: bool,
    pub locked: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct TailingsEmbankmentListResponse {
    pub count: usize,
    pub items: Vec<TailingsEmbankmentRecord>,
}

struct ComputedTailings {
    name: String,
    slope_angle_deg: f64,
    embankment_area_m2_per_m: f64,
    fs_static: f64,
    fs_seismic: f64,
    seepage_m3_day_m: f64,
    compliant: bool,
}

fn compute_tailings_embankment(req: &CreateTailingsEmbankmentRequest) -> Result<ComputedTailings, (StatusCode, String)> {
    let name = validate_name(&req.name, "tailings embankment")?;
    let h = validate_range(req.embankment_height_m, 5.0, 300.0, "embankment_height_m")?;
    let m = validate_range(req.downstream_slope_h_to_v, 1.2, 8.0, "downstream_slope_h_to_v")?;
    let b_c = validate_range(req.crest_width_m, 4.0, 50.0, "crest_width_m")?;
    let phi_deg = validate_range(req.friction_angle_deg, 15.0, 45.0, "friction_angle_deg")?;
    let c_kpa = validate_range(req.cohesion_kpa, 0.0, 150.0, "cohesion_kpa")?;
    let gamma = validate_range(req.unit_weight_kn_m3, 14.0, 26.0, "unit_weight_kn_m3")?;
    let ru = validate_range(req.pore_pressure_ratio_ru, 0.0, 0.65, "pore_pressure_ratio_ru")?;
    let kh = validate_range(req.seismic_coeff_kh, 0.0, 0.40, "seismic_coeff_kh")?;
    let beach_m = validate_range(req.beach_width_m, 0.0, 2000.0, "beach_width_m")?;
    let k_ms = validate_range(req.hydraulic_conductivity_m_s, 1e-9, 1e-2, "hydraulic_conductivity_m_s")?;

    let beta = (1.0 / m).atan();
    let slope_angle_deg = beta.to_degrees();
    let sin_b = beta.sin();
    let cos_b = beta.cos();
    let tan_phi = phi_deg.to_radians().tan();
    let z_crit = 0.5 * h;

    // Cross-sectional area per linear meter of crest (1.5H:1V upstream starter shell + m:1 downstream slope)
    let embankment_area = h * (b_c + 0.5 * h * (m + 1.5));

    // Exact infinite-slope / planar effective-stress FS(kh):
    // tau_d = gamma * z * cos(beta) * (sin(beta) + kh * cos(beta))
    // sigma'_n = max(0, gamma * z * (cos(beta)*(cos(beta) - kh*sin(beta)) - ru))
    let eval_fs = |kh_val: f64| -> f64 {
        let eff_normal_factor = (cos_b * (cos_b - kh_val * sin_b) - ru).max(0.0);
        let resisting = c_kpa + gamma * z_crit * eff_normal_factor * tan_phi;
        let driving = gamma * z_crit * cos_b * (sin_b + kh_val * cos_b);
        resisting / driving
    };
    let fs_static = eval_fs(0.0);
    let fs_seismic = eval_fs(kh);

    // Casagrande / Dupuit-Forchheimer phreatic seepage rate per unit crest length
    let h_w = req.raise_method.phreatic_head_ratio() * h;
    let l_seep = b_c + m * h + 0.3 * beach_m;
    let seepage_m3_day_m = k_ms * (h_w * h_w) / (2.0 * l_seep) * 86_400.0;

    let compliant = fs_static >= 1.50 && fs_seismic >= req.raise_method.min_fs_seismic() && beach_m >= req.raise_method.min_beach_width_m();

    Ok(ComputedTailings {
        name,
        slope_angle_deg: round_n(slope_angle_deg, 2),
        embankment_area_m2_per_m: round_n(embankment_area, 2),
        fs_static: round_n(fs_static, 4),
        fs_seismic: round_n(fs_seismic, 4),
        seepage_m3_day_m: round_n(seepage_m3_day_m, 4),
        compliant,
    })
}

pub(crate) fn list_tailings_embankments_inner(state: &StudioState) -> Result<Vec<TailingsEmbankmentRecord>, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".into()))?;
    Ok(cat.tailings_embankments.clone())
}

pub(crate) fn create_tailings_embankment_inner(
    state: &StudioState,
    req: CreateTailingsEmbankmentRequest,
) -> Result<TailingsEmbankmentRecord, (StatusCode, String)> {
    let comp = compute_tailings_embankment(&req)?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".into()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".into()))?;
    if cat.tailings_embankments.len() >= MAX_PHASE97_ITEMS {
        return Err((StatusCode::BAD_REQUEST, format!("tailings embankment cap ({MAX_PHASE97_ITEMS}) reached")));
    }
    let next_id = cat
        .tailings_embankments
        .iter()
        .map(|x| x.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "tailings embankment id overflow".into()))?;
    let rec = TailingsEmbankmentRecord {
        id: next_id,
        name: comp.name,
        raise_method: req.raise_method,
        embankment_height_m: req.embankment_height_m,
        downstream_slope_h_to_v: req.downstream_slope_h_to_v,
        crest_width_m: req.crest_width_m,
        friction_angle_deg: req.friction_angle_deg,
        cohesion_kpa: req.cohesion_kpa,
        unit_weight_kn_m3: req.unit_weight_kn_m3,
        pore_pressure_ratio_ru: req.pore_pressure_ratio_ru,
        seismic_coeff_kh: req.seismic_coeff_kh,
        beach_width_m: req.beach_width_m,
        hydraulic_conductivity_m_s: req.hydraulic_conductivity_m_s,
        slope_angle_deg: comp.slope_angle_deg,
        embankment_area_m2_per_m: comp.embankment_area_m2_per_m,
        fs_static: comp.fs_static,
        fs_seismic: comp.fs_seismic,
        seepage_m3_day_m: comp.seepage_m3_day_m,
        compliant: comp.compliant,
        locked: req.locked,
    };
    let before = cat.tailings_embankments.clone();
    cat.tailings_embankments.push(rec.clone());
    let after = cat.tailings_embankments.clone();
    hist.push_undo(StudioCommand::TailingsEmbankmentsChanged { before, after });
    Ok(rec)
}

pub(crate) fn delete_tailings_embankment_inner(
    state: &StudioState,
    id: u32,
    role: Role,
) -> Result<TailingsEmbankmentRecord, (StatusCode, String)> {
    let id = validate_id(id, "tailings embankment")?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".into()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".into()))?;
    let idx = cat
        .tailings_embankments
        .iter()
        .position(|x| x.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("tailings embankment {id} not found")))?;
    if cat.tailings_embankments[idx].locked && role != Role::Admin {
        return Err((StatusCode::CONFLICT, format!("tailings embankment {id} is locked; Admin role required")));
    }
    let before = cat.tailings_embankments.clone();
    let removed = cat.tailings_embankments.remove(idx);
    let after = cat.tailings_embankments.clone();
    hist.push_undo(StudioCommand::TailingsEmbankmentsChanged { before, after });
    Ok(removed)
}

pub(crate) async fn api_list_tailings_embankments(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<TailingsEmbankmentListResponse>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let items = list_tailings_embankments_inner(&state)?;
    Ok(Json(TailingsEmbankmentListResponse { count: items.len(), items }))
}

pub(crate) async fn api_create_tailings_embankment(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateTailingsEmbankmentRequest>,
) -> Result<(StatusCode, Json<TailingsEmbankmentRecord>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let rec = create_tailings_embankment_inner(&state, req)?;
    Ok((StatusCode::CREATED, Json(rec)))
}

pub(crate) async fn api_delete_tailings_embankment(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let (_actor, role) = require_studio_role_with_member_role(&state, &headers, Role::Editor)?;
    let removed = delete_tailings_embankment_inner(&state, id, role)?;
    Ok((StatusCode::OK, Json(json!({ "deleted": removed }))))
}

// ============================================================================
// 2. MV #293: Underground Mine Ventilation & Main Fan Network
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MineAirwayType {
    ConcreteLinedShaft,
    ShotcreteMainDrift,
    UnlinedRaise,
    ProductionStope,
}

impl MineAirwayType {
    fn max_velocity_m_s(self) -> f64 {
        match self {
            Self::ConcreteLinedShaft => 20.0,
            Self::UnlinedRaise => 15.0,
            Self::ShotcreteMainDrift => 8.0,
            Self::ProductionStope => 4.0,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateMineVentilationRequest {
    pub name: String,
    pub airway_type: MineAirwayType,
    pub airflow_m3_s: f64,
    pub airway_length_m: f64,
    pub cross_section_area_m2: f64,
    pub perimeter_m: f64,
    pub atkinson_k_kg_m3: f64,
    pub air_density_kg_m3: f64,
    pub shock_loss_factor_x: f64,
    pub fan_total_efficiency: f64,
    pub diesel_fleet_kw: f64,
    #[serde(default)]
    pub locked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MineVentilationRecord {
    pub id: u32,
    pub name: String,
    pub airway_type: MineAirwayType,
    pub airflow_m3_s: f64,
    pub airway_length_m: f64,
    pub cross_section_area_m2: f64,
    pub perimeter_m: f64,
    pub atkinson_k_kg_m3: f64,
    pub air_density_kg_m3: f64,
    pub shock_loss_factor_x: f64,
    pub fan_total_efficiency: f64,
    pub diesel_fleet_kw: f64,
    pub air_velocity_m_s: f64,
    pub atkinson_resistance_ns2_m8: f64,
    pub friction_pressure_pa: f64,
    pub shock_pressure_pa: f64,
    pub total_pressure_pa: f64,
    pub air_power_kw: f64,
    pub fan_shaft_power_kw: f64,
    pub equivalent_orifice_m2: f64,
    pub required_diesel_airflow_m3_s: f64,
    pub compliant: bool,
    pub locked: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct MineVentilationListResponse {
    pub count: usize,
    pub items: Vec<MineVentilationRecord>,
}

struct ComputedMineVentilation {
    name: String,
    air_velocity_m_s: f64,
    atkinson_resistance_ns2_m8: f64,
    friction_pressure_pa: f64,
    shock_pressure_pa: f64,
    total_pressure_pa: f64,
    air_power_kw: f64,
    fan_shaft_power_kw: f64,
    equivalent_orifice_m2: f64,
    required_diesel_airflow_m3_s: f64,
    compliant: bool,
}

fn compute_mine_ventilation(req: &CreateMineVentilationRequest) -> Result<ComputedMineVentilation, (StatusCode, String)> {
    let name = validate_name(&req.name, "mine ventilation")?;
    let q = validate_range(req.airflow_m3_s, 5.0, 1000.0, "airflow_m3_s")?;
    let l = validate_range(req.airway_length_m, 10.0, 15_000.0, "airway_length_m")?;
    let area = validate_range(req.cross_section_area_m2, 2.0, 120.0, "cross_section_area_m2")?;
    let perim = validate_range(req.perimeter_m, 5.0, 50.0, "perimeter_m")?;
    let k_atk = validate_range(req.atkinson_k_kg_m3, 0.0020, 0.0300, "atkinson_k_kg_m3")?;
    let rho = validate_range(req.air_density_kg_m3, 0.80, 1.50, "air_density_kg_m3")?;
    let x_shock = validate_range(req.shock_loss_factor_x, 0.0, 20.0, "shock_loss_factor_x")?;
    let eta_fan = validate_range(req.fan_total_efficiency, 0.45, 0.90, "fan_total_efficiency")?;
    let diesel_kw = validate_range(req.diesel_fleet_kw, 0.0, 5000.0, "diesel_fleet_kw")?;

    // Cross-field geometric feasibility: isoperimetric inequality P >= sqrt(4 * pi * A)
    let min_perim = (4.0 * PI * area).sqrt();
    if perim < min_perim * 0.999 {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("perimeter_m ({perim:.3}) violates isoperimetric bound >= {min_perim:.3} m for cross_section_area_m2 ({area:.3})"),
        ));
    }

    let velocity = q / area;
    let r_friction = (k_atk * l * perim / area.powi(3)) * (rho / 1.2);
    let dp_friction = r_friction * q * q;
    let dp_shock = x_shock * 0.5 * rho * velocity * velocity;
    let dp_total = dp_friction + dp_shock;
    let air_power_kw = dp_total * q / 1000.0;
    let fan_shaft_power_kw = air_power_kw / eta_fan;
    // Murgue equivalent orifice at standard air density 1.2 kg/m^3 (Cd ≈ 0.65 -> textbook 1.2 rounding of 1.1917):
    // A_eq = 1.2 * Q / sqrt(dP_std)
    let dp_std = dp_total * (1.2 / rho);
    let equivalent_orifice_m2 = 1.2 * q / dp_std.sqrt();
    // International statutory/industry diesel-dilution screening baseline: 0.06 m^3/s per kW rated diesel power
    // (US MSHA certifies per-engine rates under 30 CFR Part 7; 30 CFR §57.5060 regulates DPM personal exposure)
    let req_diesel_q = 0.06 * diesel_kw;

    let compliant = velocity <= req.airway_type.max_velocity_m_s() && q >= req_diesel_q && dp_total <= 6000.0;

    Ok(ComputedMineVentilation {
        name,
        air_velocity_m_s: round_n(velocity, 3),
        atkinson_resistance_ns2_m8: round_n(r_friction, 6),
        friction_pressure_pa: round_n(dp_friction, 2),
        shock_pressure_pa: round_n(dp_shock, 2),
        total_pressure_pa: round_n(dp_total, 2),
        air_power_kw: round_n(air_power_kw, 2),
        fan_shaft_power_kw: round_n(fan_shaft_power_kw, 2),
        equivalent_orifice_m2: round_n(equivalent_orifice_m2, 3),
        required_diesel_airflow_m3_s: round_n(req_diesel_q, 2),
        compliant,
    })
}

pub(crate) fn list_mine_ventilations_inner(state: &StudioState) -> Result<Vec<MineVentilationRecord>, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".into()))?;
    Ok(cat.mine_ventilations.clone())
}

pub(crate) fn create_mine_ventilation_inner(
    state: &StudioState,
    req: CreateMineVentilationRequest,
) -> Result<MineVentilationRecord, (StatusCode, String)> {
    let comp = compute_mine_ventilation(&req)?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".into()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".into()))?;
    if cat.mine_ventilations.len() >= MAX_PHASE97_ITEMS {
        return Err((StatusCode::BAD_REQUEST, format!("mine ventilation cap ({MAX_PHASE97_ITEMS}) reached")));
    }
    let next_id = cat
        .mine_ventilations
        .iter()
        .map(|x| x.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "mine ventilation id overflow".into()))?;
    let rec = MineVentilationRecord {
        id: next_id,
        name: comp.name,
        airway_type: req.airway_type,
        airflow_m3_s: req.airflow_m3_s,
        airway_length_m: req.airway_length_m,
        cross_section_area_m2: req.cross_section_area_m2,
        perimeter_m: req.perimeter_m,
        atkinson_k_kg_m3: req.atkinson_k_kg_m3,
        air_density_kg_m3: req.air_density_kg_m3,
        shock_loss_factor_x: req.shock_loss_factor_x,
        fan_total_efficiency: req.fan_total_efficiency,
        diesel_fleet_kw: req.diesel_fleet_kw,
        air_velocity_m_s: comp.air_velocity_m_s,
        atkinson_resistance_ns2_m8: comp.atkinson_resistance_ns2_m8,
        friction_pressure_pa: comp.friction_pressure_pa,
        shock_pressure_pa: comp.shock_pressure_pa,
        total_pressure_pa: comp.total_pressure_pa,
        air_power_kw: comp.air_power_kw,
        fan_shaft_power_kw: comp.fan_shaft_power_kw,
        equivalent_orifice_m2: comp.equivalent_orifice_m2,
        required_diesel_airflow_m3_s: comp.required_diesel_airflow_m3_s,
        compliant: comp.compliant,
        locked: req.locked,
    };
    let before = cat.mine_ventilations.clone();
    cat.mine_ventilations.push(rec.clone());
    let after = cat.mine_ventilations.clone();
    hist.push_undo(StudioCommand::MineVentilationsChanged { before, after });
    Ok(rec)
}

pub(crate) fn delete_mine_ventilation_inner(
    state: &StudioState,
    id: u32,
    role: Role,
) -> Result<MineVentilationRecord, (StatusCode, String)> {
    let id = validate_id(id, "mine ventilation")?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".into()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".into()))?;
    let idx = cat
        .mine_ventilations
        .iter()
        .position(|x| x.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("mine ventilation {id} not found")))?;
    if cat.mine_ventilations[idx].locked && role != Role::Admin {
        return Err((StatusCode::CONFLICT, format!("mine ventilation {id} is locked; Admin role required")));
    }
    let before = cat.mine_ventilations.clone();
    let removed = cat.mine_ventilations.remove(idx);
    let after = cat.mine_ventilations.clone();
    hist.push_undo(StudioCommand::MineVentilationsChanged { before, after });
    Ok(removed)
}

pub(crate) async fn api_list_mine_ventilations(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<MineVentilationListResponse>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let items = list_mine_ventilations_inner(&state)?;
    Ok(Json(MineVentilationListResponse { count: items.len(), items }))
}

pub(crate) async fn api_create_mine_ventilation(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateMineVentilationRequest>,
) -> Result<(StatusCode, Json<MineVentilationRecord>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let rec = create_mine_ventilation_inner(&state, req)?;
    Ok((StatusCode::CREATED, Json(rec)))
}

pub(crate) async fn api_delete_mine_ventilation(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let (_actor, role) = require_studio_role_with_member_role(&state, &headers, Role::Editor)?;
    let removed = delete_mine_ventilation_inner(&state, id, role)?;
    Ok((StatusCode::OK, Json(json!({ "deleted": removed }))))
}

// ============================================================================
// 3. MC #294: Ore Comminution Mill & Hydrocyclone Classification
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ComminutionCircuitType {
    BallMillClosed,
    SagMillPrimary,
    RodMillOpen,
    HpgrCircuit,
}

impl ComminutionCircuitType {
    fn bond_efficiency_factor(self) -> f64 {
        match self {
            Self::BallMillClosed | Self::SagMillPrimary => 1.00,
            Self::RodMillOpen => 1.20,
            Self::HpgrCircuit => 0.80,
        }
    }

    fn is_tumbling_mill(self) -> bool {
        !matches!(self, Self::HpgrCircuit)
    }

    fn critical_speed_ok(self, frac_nc: f64) -> bool {
        match self {
            // HPGR uses counter-rotating rolls rather than a tumbling drum; centrifugal pinning Nc does not apply.
            Self::HpgrCircuit => true,
            Self::BallMillClosed | Self::SagMillPrimary | Self::RodMillOpen => (0.55..=0.82).contains(&frac_nc),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateOreComminutionRequest {
    pub name: String,
    pub circuit_type: ComminutionCircuitType,
    pub throughput_tph: f64,
    pub bond_work_index_kwh_t: f64,
    pub feed_f80_um: f64,
    pub product_p80_um: f64,
    pub mill_diameter_m: f64,
    pub mill_speed_rpm: f64,
    pub installed_motor_kw: f64,
    pub drivetrain_efficiency: f64,
    pub circulating_load_pct: f64,
    #[serde(default)]
    pub locked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OreComminutionRecord {
    pub id: u32,
    pub name: String,
    pub circuit_type: ComminutionCircuitType,
    pub throughput_tph: f64,
    pub bond_work_index_kwh_t: f64,
    pub feed_f80_um: f64,
    pub product_p80_um: f64,
    pub mill_diameter_m: f64,
    pub mill_speed_rpm: f64,
    pub installed_motor_kw: f64,
    pub drivetrain_efficiency: f64,
    pub circulating_load_pct: f64,
    pub reduction_ratio: f64,
    pub specific_energy_kwh_t: f64,
    pub required_pinion_kw: f64,
    pub required_motor_kw: f64,
    pub motor_utilization: f64,
    pub critical_speed_rpm: f64,
    pub fraction_critical_speed: f64,
    pub total_mill_feed_tph: f64,
    pub compliant: bool,
    pub locked: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct OreComminutionListResponse {
    pub count: usize,
    pub items: Vec<OreComminutionRecord>,
}

struct ComputedOreComminution {
    name: String,
    reduction_ratio: f64,
    specific_energy_kwh_t: f64,
    required_pinion_kw: f64,
    required_motor_kw: f64,
    motor_utilization: f64,
    critical_speed_rpm: f64,
    fraction_critical_speed: f64,
    total_mill_feed_tph: f64,
    compliant: bool,
}

fn compute_ore_comminution(req: &CreateOreComminutionRequest) -> Result<ComputedOreComminution, (StatusCode, String)> {
    let name = validate_name(&req.name, "ore comminution")?;
    let tph = validate_range(req.throughput_tph, 10.0, 10_000.0, "throughput_tph")?;
    let wi = validate_range(req.bond_work_index_kwh_t, 5.0, 35.0, "bond_work_index_kwh_t")?;
    let f80 = validate_range(req.feed_f80_um, 100.0, 250_000.0, "feed_f80_um")?;
    let p80 = validate_range(req.product_p80_um, 15.0, 25_000.0, "product_p80_um")?;
    let diam = validate_range(req.mill_diameter_m, 1.5, 14.0, "mill_diameter_m")?;
    let rpm = validate_range(req.mill_speed_rpm, 5.0, 40.0, "mill_speed_rpm")?;
    let motor_kw = validate_range(req.installed_motor_kw, 100.0, 40_000.0, "installed_motor_kw")?;
    let eta_drive = validate_range(req.drivetrain_efficiency, 0.85, 0.98, "drivetrain_efficiency")?;
    let cl_pct = validate_range(req.circulating_load_pct, 0.0, 500.0, "circulating_load_pct")?;

    if p80 >= f80 {
        return Err((StatusCode::BAD_REQUEST, format!("product_p80_um ({p80}) must be strictly less than feed_f80_um ({f80})")));
    }

    let reduction_ratio = f80 / p80;
    let ef = req.circuit_type.bond_efficiency_factor();
    // Bond's Third Theory of Comminution (1952): W = 10 * Wi * Ef * (1/sqrt(P80) - 1/sqrt(F80))
    let w_spec = 10.0 * wi * ef * (1.0 / p80.sqrt() - 1.0 / f80.sqrt());
    let p_pinion = w_spec * tph;
    let p_motor = p_pinion / eta_drive;
    let motor_utilization = p_motor / motor_kw;
    // Tumbling-mill centrifuging critical speed (inside-shell D convention): Nc = (60 / (2*pi)) * sqrt(2*g / D).
    // Not applicable to counter-rotating HPGR roll presses (reported as 0.0 and exempt from Nc gating).
    let (nc, frac_nc) = if req.circuit_type.is_tumbling_mill() {
        let nc_val = (60.0 / (2.0 * PI)) * (2.0 * GRAVITY_M_S2 / diam).sqrt();
        (nc_val, rpm / nc_val)
    } else {
        (0.0, 0.0)
    };
    let total_mill_feed_tph = tph * (1.0 + cl_pct / 100.0);

    let compliant = motor_utilization <= 0.95 && req.circuit_type.critical_speed_ok(frac_nc);

    Ok(ComputedOreComminution {
        name,
        reduction_ratio: round_n(reduction_ratio, 2),
        specific_energy_kwh_t: round_n(w_spec, 4),
        required_pinion_kw: round_n(p_pinion, 2),
        required_motor_kw: round_n(p_motor, 2),
        motor_utilization: round_n(motor_utilization, 4),
        critical_speed_rpm: round_n(nc, 3),
        fraction_critical_speed: round_n(frac_nc, 4),
        total_mill_feed_tph: round_n(total_mill_feed_tph, 2),
        compliant,
    })
}

pub(crate) fn list_ore_comminutions_inner(state: &StudioState) -> Result<Vec<OreComminutionRecord>, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".into()))?;
    Ok(cat.ore_comminutions.clone())
}

pub(crate) fn create_ore_comminution_inner(
    state: &StudioState,
    req: CreateOreComminutionRequest,
) -> Result<OreComminutionRecord, (StatusCode, String)> {
    let comp = compute_ore_comminution(&req)?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".into()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".into()))?;
    if cat.ore_comminutions.len() >= MAX_PHASE97_ITEMS {
        return Err((StatusCode::BAD_REQUEST, format!("ore comminution cap ({MAX_PHASE97_ITEMS}) reached")));
    }
    let next_id = cat
        .ore_comminutions
        .iter()
        .map(|x| x.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "ore comminution id overflow".into()))?;
    let rec = OreComminutionRecord {
        id: next_id,
        name: comp.name,
        circuit_type: req.circuit_type,
        throughput_tph: req.throughput_tph,
        bond_work_index_kwh_t: req.bond_work_index_kwh_t,
        feed_f80_um: req.feed_f80_um,
        product_p80_um: req.product_p80_um,
        mill_diameter_m: req.mill_diameter_m,
        mill_speed_rpm: req.mill_speed_rpm,
        installed_motor_kw: req.installed_motor_kw,
        drivetrain_efficiency: req.drivetrain_efficiency,
        circulating_load_pct: req.circulating_load_pct,
        reduction_ratio: comp.reduction_ratio,
        specific_energy_kwh_t: comp.specific_energy_kwh_t,
        required_pinion_kw: comp.required_pinion_kw,
        required_motor_kw: comp.required_motor_kw,
        motor_utilization: comp.motor_utilization,
        critical_speed_rpm: comp.critical_speed_rpm,
        fraction_critical_speed: comp.fraction_critical_speed,
        total_mill_feed_tph: comp.total_mill_feed_tph,
        compliant: comp.compliant,
        locked: req.locked,
    };
    let before = cat.ore_comminutions.clone();
    cat.ore_comminutions.push(rec.clone());
    let after = cat.ore_comminutions.clone();
    hist.push_undo(StudioCommand::OreComminutionsChanged { before, after });
    Ok(rec)
}

pub(crate) fn delete_ore_comminution_inner(state: &StudioState, id: u32, role: Role) -> Result<OreComminutionRecord, (StatusCode, String)> {
    let id = validate_id(id, "ore comminution")?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".into()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".into()))?;
    let idx = cat
        .ore_comminutions
        .iter()
        .position(|x| x.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("ore comminution {id} not found")))?;
    if cat.ore_comminutions[idx].locked && role != Role::Admin {
        return Err((StatusCode::CONFLICT, format!("ore comminution {id} is locked; Admin role required")));
    }
    let before = cat.ore_comminutions.clone();
    let removed = cat.ore_comminutions.remove(idx);
    let after = cat.ore_comminutions.clone();
    hist.push_undo(StudioCommand::OreComminutionsChanged { before, after });
    Ok(removed)
}

pub(crate) async fn api_list_ore_comminutions(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<OreComminutionListResponse>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let items = list_ore_comminutions_inner(&state)?;
    Ok(Json(OreComminutionListResponse { count: items.len(), items }))
}

pub(crate) async fn api_create_ore_comminution(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateOreComminutionRequest>,
) -> Result<(StatusCode, Json<OreComminutionRecord>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let rec = create_ore_comminution_inner(&state, req)?;
    Ok((StatusCode::CREATED, Json(rec)))
}

pub(crate) async fn api_delete_ore_comminution(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let (_actor, role) = require_studio_role_with_member_role(&state, &headers, Role::Editor)?;
    let removed = delete_ore_comminution_inner(&state, id, role)?;
    Ok((StatusCode::OK, Json(json!({ "deleted": removed }))))
}

// ============================================================================
// MCP Tool Dispatchers (TS #292, MV #293, MC #294)
// ============================================================================

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct DeleteActionArgs {
    #[serde(rename = "action")]
    _action: String,
    id: u32,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ListActionArgs {
    #[serde(rename = "action")]
    _action: String,
}

fn extract_action(args: &Value) -> Result<String, (StatusCode, String)> {
    args.get("action")
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "missing string 'action' (list|create|delete)".into()))
}

fn strip_action_field(args: Value) -> Result<Value, (StatusCode, String)> {
    let mut obj = match args {
        Value::Object(map) => map,
        _ => return Err((StatusCode::BAD_REQUEST, "arguments must be a JSON object".into())),
    };
    obj.remove("action");
    Ok(Value::Object(obj))
}

pub(crate) fn mcp_manage_tailings_embankment(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let action = extract_action(&args)?;
    match action.as_str() {
        "list" => {
            let _: ListActionArgs = serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid args: {e}")))?;
            let items = list_tailings_embankments_inner(state)?;
            Ok(json!({ "count": items.len(), "items": items }))
        }
        "create" => {
            require_editor(role, "create tailings embankment")?;
            let req: CreateTailingsEmbankmentRequest =
                serde_json::from_value(strip_action_field(args)?).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid args: {e}")))?;
            let rec = create_tailings_embankment_inner(state, req)?;
            serde_json::to_value(rec).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        }
        "delete" => {
            require_editor(role, "delete tailings embankment")?;
            let del: DeleteActionArgs =
                serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid args: {e}")))?;
            let removed = delete_tailings_embankment_inner(state, del.id, role)?;
            Ok(json!({ "deleted": removed }))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unknown action '{other}' (expected list|create|delete)"))),
    }
}

pub(crate) fn mcp_manage_mine_ventilation(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let action = extract_action(&args)?;
    match action.as_str() {
        "list" => {
            let _: ListActionArgs = serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid args: {e}")))?;
            let items = list_mine_ventilations_inner(state)?;
            Ok(json!({ "count": items.len(), "items": items }))
        }
        "create" => {
            require_editor(role, "create mine ventilation")?;
            let req: CreateMineVentilationRequest =
                serde_json::from_value(strip_action_field(args)?).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid args: {e}")))?;
            let rec = create_mine_ventilation_inner(state, req)?;
            serde_json::to_value(rec).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        }
        "delete" => {
            require_editor(role, "delete mine ventilation")?;
            let del: DeleteActionArgs =
                serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid args: {e}")))?;
            let removed = delete_mine_ventilation_inner(state, del.id, role)?;
            Ok(json!({ "deleted": removed }))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unknown action '{other}' (expected list|create|delete)"))),
    }
}

pub(crate) fn mcp_manage_ore_comminution(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let action = extract_action(&args)?;
    match action.as_str() {
        "list" => {
            let _: ListActionArgs = serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid args: {e}")))?;
            let items = list_ore_comminutions_inner(state)?;
            Ok(json!({ "count": items.len(), "items": items }))
        }
        "create" => {
            require_editor(role, "create ore comminution")?;
            let req: CreateOreComminutionRequest =
                serde_json::from_value(strip_action_field(args)?).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid args: {e}")))?;
            let rec = create_ore_comminution_inner(state, req)?;
            serde_json::to_value(rec).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        }
        "delete" => {
            require_editor(role, "delete ore comminution")?;
            let del: DeleteActionArgs =
                serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid args: {e}")))?;
            let removed = delete_ore_comminution_inner(state, del.id, role)?;
            Ok(json!({ "deleted": removed }))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unknown action '{other}' (expected list|create|delete)"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phase97_unit_static_equals_pseudostatic_at_zero_kh_and_liquefaction_clamps() {
        let mut req = CreateTailingsEmbankmentRequest {
            name: "Unit-TSF".into(),
            raise_method: TailingsRaiseMethod::Downstream,
            embankment_height_m: 40.0,
            downstream_slope_h_to_v: 3.0,
            crest_width_m: 12.0,
            friction_angle_deg: 32.0,
            cohesion_kpa: 10.0,
            unit_weight_kn_m3: 19.0,
            pore_pressure_ratio_ru: 0.20,
            seismic_coeff_kh: 0.0,
            beach_width_m: 120.0,
            hydraulic_conductivity_m_s: 1e-6,
            locked: false,
        };
        let res = compute_tailings_embankment(&req).expect("valid");
        assert!((res.fs_static - res.fs_seismic).abs() < 1e-9);

        // Liquefaction clamp: at m = 1.2, cos^2(beta) = 1.44 / 2.44 ≈ 0.5902 < ru = 0.65.
        // With c' = 0 and kh = 0, eff_normal_factor clamps to 0.0 -> finite fs_static == 0.0, compliant == false.
        let mut liq = req.clone();
        liq.downstream_slope_h_to_v = 1.2;
        liq.cohesion_kpa = 0.0;
        liq.pore_pressure_ratio_ru = 0.65;
        let liq_res = compute_tailings_embankment(&liq).expect("liquefaction clamped");
        assert!(liq_res.fs_static.is_finite() && liq_res.fs_static == 0.0);
        assert!(liq_res.fs_seismic.is_finite() && liq_res.fs_seismic == 0.0);
        assert!(!liq_res.compliant);

        req.pore_pressure_ratio_ru = f64::NAN;
        assert!(compute_tailings_embankment(&req).is_err());
    }

    #[test]
    fn phase97_unit_isoperimetric_and_bond_nan_inf_rejected() {
        let mv = CreateMineVentilationRequest {
            name: "Unit-MV".into(),
            airway_type: MineAirwayType::ConcreteLinedShaft,
            airflow_m3_s: 100.0,
            airway_length_m: 500.0,
            cross_section_area_m2: 20.0,
            perimeter_m: f64::INFINITY,
            atkinson_k_kg_m3: 0.005,
            air_density_kg_m3: 1.2,
            shock_loss_factor_x: 1.0,
            fan_total_efficiency: 0.8,
            diesel_fleet_kw: 0.0,
            locked: false,
        };
        assert!(compute_mine_ventilation(&mv).is_err());

        // HPGR skips tumbling-mill critical-speed gating even at high rpm (40 rpm)
        let mut mc = CreateOreComminutionRequest {
            name: "Unit-MC".into(),
            circuit_type: ComminutionCircuitType::HpgrCircuit,
            throughput_tph: 1000.0,
            bond_work_index_kwh_t: 15.0,
            feed_f80_um: 5000.0,
            product_p80_um: 100.0,
            mill_diameter_m: 2.0,
            mill_speed_rpm: 40.0,
            installed_motor_kw: 15000.0,
            drivetrain_efficiency: 0.95,
            circulating_load_pct: 150.0,
            locked: false,
        };
        let res = compute_ore_comminution(&mc).expect("valid hpgr");
        // Ef = 0.80 => 20% lower energy than Ef = 1.00
        let expected_w = 10.0 * 15.0 * 0.80 * (1.0 / 100.0_f64.sqrt() - 1.0 / 5000.0_f64.sqrt());
        assert!((res.specific_energy_kwh_t - expected_w).abs() < 1e-3);
        assert_eq!(res.critical_speed_rpm, 0.0);
        assert_eq!(res.fraction_critical_speed, 0.0);
        assert!(res.compliant);

        // Explicit Bond NaN / Inf / -Inf rejection
        mc.feed_f80_um = f64::NAN;
        assert!(compute_ore_comminution(&mc).is_err());
        mc.feed_f80_um = 5000.0;
        mc.product_p80_um = f64::INFINITY;
        assert!(compute_ore_comminution(&mc).is_err());
        mc.product_p80_um = 100.0;
        mc.bond_work_index_kwh_t = f64::NEG_INFINITY;
        assert!(compute_ore_comminution(&mc).is_err());
    }
}
