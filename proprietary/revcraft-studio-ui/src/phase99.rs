//! Phase 99: Nuclear Containment, Spent Fuel Pool & Radiation Shielding Infrastructure Suite (297 -> 300 MCP tools).
//! - NC #298: `revcraft_manage_nuclear_containment` (`/api/studio/nuclear-shielding/containments`)
//!   ASME BPVC Section III Div. 2 / ACI 359 / Subsection NE & 10 CFR 50 App. J Type A screening
//! - SF #299: `revcraft_manage_spent_fuel_pool` (`/api/studio/nuclear-shielding/spent-fuel-pools`)
//!   ANS-5.1 / NRC SRP 9.1.3 decay heat, adiabatic time-to-boil & makeup evaporation screening
//! - RS #300: `revcraft_manage_radiation_shield` (`/api/studio/nuclear-shielding/radiation-shields`)
//!   ANSI/ANS-6.4 / NCRP 147 / 10 CFR 20 broad-beam gamma biological shielding screening

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use revcraft_cloud_workshare::Role;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{StudioCommand, StudioState, require_studio_role, require_studio_role_with_member_role};

const MAX_PHASE99_RECORDS: usize = 512;

fn validate_name(raw: &str) -> Result<String, (StatusCode, String)> {
    let trimmed = raw.trim();
    let char_count = trimmed.chars().count();
    if char_count == 0 || char_count > 120 {
        return Err((StatusCode::BAD_REQUEST, "name must be 1..=120 non-whitespace characters".to_string()));
    }
    if trimmed.chars().any(|c| {
        c.is_control()
            || matches!(
                c,
                '\u{061C}'
                    | '\u{200B}'..='\u{200F}'
                    | '\u{2028}'..='\u{202E}'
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
// 1. Nuclear Containment Vessel (NC #298)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContainmentType {
    /// Prestressed concrete dry containment (ASME BPVC III Div. 2 / ACI 359; net compression <= 0 MPa, App. J La <= 0.10%/day).
    PrestressedConcreteDry,
    /// Free-standing steel containment shell (ASME BPVC III Div. 1 Subsec. NE; SA-516 Gr. 70 Sm = 138 MPa, La <= 0.10%/day).
    FreeStandingSteel,
    /// Concrete ice-condenser containment (low design pressure; net tension <= 1.5 MPa, La <= 0.25%/day).
    IceCondenserConcrete,
    /// BWR Mark III concrete/steel-lined suppression containment (net tension <= 1.5 MPa, La <= 0.25%/day).
    BoilingWaterMarkIii,
}

impl ContainmentType {
    fn limits(self) -> (f64, f64, bool) {
        // (allowable_net_hoop_mpa, max_leak_rate_pct_day, uses_prestress)
        match self {
            Self::PrestressedConcreteDry => (0.0, 0.10, true),
            Self::FreeStandingSteel => (138.0, 0.10, false),
            Self::IceCondenserConcrete => (1.5, 0.25, false),
            Self::BoilingWaterMarkIii => (1.5, 0.25, false),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateNuclearContainmentRequest {
    pub name: String,
    pub containment_type: ContainmentType,
    pub inside_diameter_m: f64,
    pub cylinder_height_m: f64,
    pub wall_thickness_m: f64,
    pub design_pressure_kpa: f64,
    pub prestress_compression_mpa: f64,
    pub liner_leak_rate_pct_day: f64,
    pub seismic_pga_g: f64,
    #[serde(default)]
    pub locked: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NuclearContainmentRecord {
    pub id: u32,
    pub name: String,
    pub containment_type: ContainmentType,
    pub inside_diameter_m: f64,
    pub cylinder_height_m: f64,
    pub wall_thickness_m: f64,
    pub design_pressure_kpa: f64,
    pub prestress_compression_mpa: f64,
    pub liner_leak_rate_pct_day: f64,
    pub seismic_pga_g: f64,
    pub free_volume_m3: f64,
    pub hoop_stress_mpa: f64,
    pub net_hoop_stress_mpa: f64,
    pub allowable_net_hoop_mpa: f64,
    pub max_leak_rate_pct_day: f64,
    pub compliant: bool,
    pub locked: bool,
}

pub(crate) fn compute_nuclear_containment(req: &CreateNuclearContainmentRequest) -> Result<NuclearContainmentRecord, (StatusCode, String)> {
    let name = validate_name(&req.name)?;
    let d = check_range(req.inside_diameter_m, 15.0, 65.0, "inside_diameter_m")?;
    let h = check_range(req.cylinder_height_m, 20.0, 75.0, "cylinder_height_m")?;
    let t = check_range(req.wall_thickness_m, 0.025, 2.5, "wall_thickness_m")?;
    let p_kpa = check_range(req.design_pressure_kpa, 50.0, 600.0, "design_pressure_kpa")?;
    let prestress = check_range(req.prestress_compression_mpa, 0.0, 25.0, "prestress_compression_mpa")?;
    let leak = check_range(req.liner_leak_rate_pct_day, 0.01, 1.0, "liner_leak_rate_pct_day")?;
    let pga = check_range(req.seismic_pga_g, 0.05, 1.0, "seismic_pga_g")?;

    // Net free internal volume: right circular cylinder + hemispherical dome with 20% conservative internals displacement
    let gross_volume_m3 = std::f64::consts::FRAC_PI_4 * d * d * h + (std::f64::consts::PI / 12.0) * d.powi(3);
    let free_volume_m3 = 0.80 * gross_volume_m3;
    // Hoop tension stress: Lamé thick-wall inner-surface formula when R_i / t < 10, else thin-shell membrane P * R_i / t
    let p_mpa = p_kpa / 1000.0;
    let r_i = d * 0.5;
    let hoop_stress_mpa = if r_i / t < 10.0 {
        let r_o = r_i + t;
        p_mpa * (r_o * r_o + r_i * r_i) / (r_o * r_o - r_i * r_i)
    } else {
        (p_mpa * r_i) / t
    };
    let (allowable_net_hoop_mpa, max_leak_rate_pct_day, uses_prestress) = req.containment_type.limits();
    let effective_prestress = if uses_prestress { prestress } else { 0.0 };
    let net_hoop_stress_mpa = hoop_stress_mpa - effective_prestress;

    // SSE screening envelope: 0.50 g (RG 1.60 / AP1000-class screening limit)
    let compliant = net_hoop_stress_mpa <= allowable_net_hoop_mpa && leak <= max_leak_rate_pct_day && pga <= 0.50;

    Ok(NuclearContainmentRecord {
        id: 0,
        name,
        containment_type: req.containment_type,
        inside_diameter_m: d,
        cylinder_height_m: h,
        wall_thickness_m: t,
        design_pressure_kpa: p_kpa,
        prestress_compression_mpa: prestress,
        liner_leak_rate_pct_day: leak,
        seismic_pga_g: pga,
        free_volume_m3: round4(free_volume_m3),
        hoop_stress_mpa: round4(hoop_stress_mpa),
        net_hoop_stress_mpa: round4(net_hoop_stress_mpa),
        allowable_net_hoop_mpa,
        max_leak_rate_pct_day,
        compliant,
        locked: req.locked,
    })
}

pub(crate) fn list_nuclear_containments_inner(state: &StudioState) -> Result<Vec<NuclearContainmentRecord>, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    Ok(cat.nuclear_containments.clone())
}

pub(crate) fn create_nuclear_containment_inner(
    state: &StudioState,
    req: CreateNuclearContainmentRequest,
) -> Result<NuclearContainmentRecord, (StatusCode, String)> {
    let mut rec = compute_nuclear_containment(&req)?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    if cat.nuclear_containments.len() >= MAX_PHASE99_RECORDS {
        return Err((StatusCode::BAD_REQUEST, format!("nuclear containment limit ({MAX_PHASE99_RECORDS}) reached")));
    }
    let next_id = cat
        .nuclear_containments
        .iter()
        .map(|x| x.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "nuclear containment ID overflow".to_string()))?;
    rec.id = next_id;
    let before = cat.nuclear_containments.clone();
    cat.nuclear_containments.push(rec.clone());
    let after = cat.nuclear_containments.clone();
    hist.push_undo(StudioCommand::NuclearContainmentsReplaced { before, after });
    Ok(rec)
}

pub(crate) fn delete_nuclear_containment_inner(
    state: &StudioState,
    id: u32,
    role: Role,
) -> Result<NuclearContainmentRecord, (StatusCode, String)> {
    if id == 0 {
        return Err((StatusCode::BAD_REQUEST, "nuclear containment id must be >= 1".to_string()));
    }
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let idx = cat
        .nuclear_containments
        .iter()
        .position(|x| x.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("nuclear containment {id} not found")))?;
    if cat.nuclear_containments[idx].locked && role != Role::Admin {
        return Err((StatusCode::CONFLICT, format!("nuclear containment {id} is locked; Admin role required to delete")));
    }
    let before = cat.nuclear_containments.clone();
    let removed = cat.nuclear_containments.remove(idx);
    let after = cat.nuclear_containments.clone();
    hist.push_undo(StudioCommand::NuclearContainmentsReplaced { before, after });
    Ok(removed)
}

pub(crate) async fn api_list_nuclear_containments(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Vec<NuclearContainmentRecord>>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(list_nuclear_containments_inner(&state)?))
}

pub(crate) async fn api_create_nuclear_containment(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateNuclearContainmentRequest>,
) -> Result<(StatusCode, Json<NuclearContainmentRecord>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    Ok((StatusCode::CREATED, Json(create_nuclear_containment_inner(&state, req)?)))
}

pub(crate) async fn api_delete_nuclear_containment(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let (_actor, role) = require_studio_role_with_member_role(&state, &headers, Role::Editor)?;
    let removed = delete_nuclear_containment_inner(&state, id, role)?;
    Ok(Json(json!({ "deleted": removed })))
}

// ============================================================================
// 2. Spent Fuel Pool Decay Heat & Thermal-Hydraulic Cooling (SF #299)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpentFuelPoolType {
    /// PWR borated water spent fuel storage pool (NRC SRP 9.1.3 screening; 22% rack/fuel displacement).
    PwrBoratedPool,
    /// BWR demineralized water spent fuel storage pool (NRC SRP 9.1.3 screening; 20% rack/channel displacement).
    BwrDemineralizedPool,
    /// Dry-cask loading & transfer bay pool (NRC SRP 9.1.3 screening; 12% cask/internals displacement).
    DryCaskTransferBay,
}

impl SpentFuelPoolType {
    fn net_water_fraction(self) -> f64 {
        match self {
            Self::PwrBoratedPool => 0.78,
            Self::BwrDemineralizedPool => 0.80,
            Self::DryCaskTransferBay => 0.88,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateSpentFuelPoolRequest {
    pub name: String,
    pub pool_type: SpentFuelPoolType,
    pub pool_length_m: f64,
    pub pool_width_m: f64,
    pub water_depth_m: f64,
    pub decay_heat_mw: f64,
    pub cooling_capacity_mw: f64,
    pub bulk_water_temp_c: f64,
    pub submergence_above_fuel_m: f64,
    #[serde(default)]
    pub locked: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpentFuelPoolRecord {
    pub id: u32,
    pub name: String,
    pub pool_type: SpentFuelPoolType,
    pub pool_length_m: f64,
    pub pool_width_m: f64,
    pub water_depth_m: f64,
    pub decay_heat_mw: f64,
    pub cooling_capacity_mw: f64,
    pub bulk_water_temp_c: f64,
    pub submergence_above_fuel_m: f64,
    pub water_volume_m3: f64,
    pub cooling_margin_mw: f64,
    pub time_to_boil_hr: f64,
    pub boil_off_makeup_m3_hr: f64,
    pub compliant: bool,
    pub locked: bool,
}

pub(crate) fn compute_spent_fuel_pool(req: &CreateSpentFuelPoolRequest) -> Result<SpentFuelPoolRecord, (StatusCode, String)> {
    let name = validate_name(&req.name)?;
    let length = check_range(req.pool_length_m, 6.0, 30.0, "pool_length_m")?;
    let width = check_range(req.pool_width_m, 4.0, 20.0, "pool_width_m")?;
    let depth = check_range(req.water_depth_m, 8.0, 16.0, "water_depth_m")?;
    let q_decay = check_range(req.decay_heat_mw, 0.5, 25.0, "decay_heat_mw")?;
    let q_cool = check_range(req.cooling_capacity_mw, 0.5, 35.0, "cooling_capacity_mw")?;
    let t_bulk = check_range(req.bulk_water_temp_c, 20.0, 95.0, "bulk_water_temp_c")?;
    let submergence = check_range(req.submergence_above_fuel_m, 3.0, 10.0, "submergence_above_fuel_m")?;

    if submergence >= depth {
        return Err((StatusCode::BAD_REQUEST, "submergence_above_fuel_m must be strictly less than water_depth_m".to_string()));
    }

    // Net water volume accounting for fuel-rack & assembly displacement; NIST-anchored liquid density rho(T) over 20..=95 C
    let water_volume_m3 = length * width * depth * req.pool_type.net_water_fraction();
    let rho_water_kg_m3 = 1001.5 - 0.095 * t_bulk - 0.0034 * t_bulk * t_bulk;
    let water_mass_kg = rho_water_kg_m3 * water_volume_m3;
    let cooling_margin_mw = q_cool - q_decay;
    // Adiabatic time to 100 C boiling on total loss of forced cooling (hours)
    let time_to_boil_hr = (water_mass_kg * 4.184 * (100.0 - t_bulk)) / (q_decay * 1000.0 * 3600.0);
    // Saturated steam boil-off makeup rate at 100 C (h_fg = 2257 kJ/kg, rho_sat = 958.4 kg/m3)
    let boil_off_makeup_m3_hr = (q_decay * 1000.0 * 3600.0) / (2257.0 * 958.4);

    // NRC SRP 9.1.3 screening: net cooling margin >= 0, normal bulk temp <= 60 C, submergence >= 6.0 m, time-to-boil >= 4.0 hr
    let compliant = cooling_margin_mw >= 0.0 && t_bulk <= 60.0 && submergence >= 6.0 && time_to_boil_hr >= 4.0;

    Ok(SpentFuelPoolRecord {
        id: 0,
        name,
        pool_type: req.pool_type,
        pool_length_m: length,
        pool_width_m: width,
        water_depth_m: depth,
        decay_heat_mw: q_decay,
        cooling_capacity_mw: q_cool,
        bulk_water_temp_c: t_bulk,
        submergence_above_fuel_m: submergence,
        water_volume_m3: round4(water_volume_m3),
        cooling_margin_mw: round4(cooling_margin_mw),
        time_to_boil_hr: round4(time_to_boil_hr),
        boil_off_makeup_m3_hr: round4(boil_off_makeup_m3_hr),
        compliant,
        locked: req.locked,
    })
}

pub(crate) fn list_spent_fuel_pools_inner(state: &StudioState) -> Result<Vec<SpentFuelPoolRecord>, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    Ok(cat.spent_fuel_pools.clone())
}

pub(crate) fn create_spent_fuel_pool_inner(
    state: &StudioState,
    req: CreateSpentFuelPoolRequest,
) -> Result<SpentFuelPoolRecord, (StatusCode, String)> {
    let mut rec = compute_spent_fuel_pool(&req)?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    if cat.spent_fuel_pools.len() >= MAX_PHASE99_RECORDS {
        return Err((StatusCode::BAD_REQUEST, format!("spent fuel pool limit ({MAX_PHASE99_RECORDS}) reached")));
    }
    let next_id = cat
        .spent_fuel_pools
        .iter()
        .map(|x| x.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "spent fuel pool ID overflow".to_string()))?;
    rec.id = next_id;
    let before = cat.spent_fuel_pools.clone();
    cat.spent_fuel_pools.push(rec.clone());
    let after = cat.spent_fuel_pools.clone();
    hist.push_undo(StudioCommand::SpentFuelPoolsReplaced { before, after });
    Ok(rec)
}

pub(crate) fn delete_spent_fuel_pool_inner(state: &StudioState, id: u32, role: Role) -> Result<SpentFuelPoolRecord, (StatusCode, String)> {
    if id == 0 {
        return Err((StatusCode::BAD_REQUEST, "spent fuel pool id must be >= 1".to_string()));
    }
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let idx = cat
        .spent_fuel_pools
        .iter()
        .position(|x| x.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("spent fuel pool {id} not found")))?;
    if cat.spent_fuel_pools[idx].locked && role != Role::Admin {
        return Err((StatusCode::CONFLICT, format!("spent fuel pool {id} is locked; Admin role required to delete")));
    }
    let before = cat.spent_fuel_pools.clone();
    let removed = cat.spent_fuel_pools.remove(idx);
    let after = cat.spent_fuel_pools.clone();
    hist.push_undo(StudioCommand::SpentFuelPoolsReplaced { before, after });
    Ok(removed)
}

pub(crate) async fn api_list_spent_fuel_pools(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Vec<SpentFuelPoolRecord>>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(list_spent_fuel_pools_inner(&state)?))
}

pub(crate) async fn api_create_spent_fuel_pool(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateSpentFuelPoolRequest>,
) -> Result<(StatusCode, Json<SpentFuelPoolRecord>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    Ok((StatusCode::CREATED, Json(create_spent_fuel_pool_inner(&state, req)?)))
}

pub(crate) async fn api_delete_spent_fuel_pool(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let (_actor, role) = require_studio_role_with_member_role(&state, &headers, Role::Editor)?;
    let removed = delete_spent_fuel_pool_inner(&state, id, role)?;
    Ok(Json(json!({ "deleted": removed })))
}

// ============================================================================
// 3. Biological Gamma Radiation Shielding (RS #300 — Milestone 300th MCP Tool!)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShieldMaterial {
    /// Ordinary concrete (rho = 2.35 g/cm3; mu_1MeV = 0.149 cm^-1).
    OrdinaryConcrete,
    /// Barite heavy concrete (rho = 3.35 g/cm3; mu_1MeV = 0.211 cm^-1).
    BariteHeavyConcrete,
    /// Carbon steel plate (rho = 7.85 g/cm3; mu_1MeV = 0.470 cm^-1).
    CarbonSteel,
    /// Lead plate (rho = 11.34 g/cm3; mu_1MeV = 0.797 cm^-1).
    LeadPlate,
    /// Borated polyethylene (rho = 0.95 g/cm3; primary neutron moderator, low gamma mu_1MeV = 0.068 cm^-1).
    BoratedPolyethylene,
}

fn default_photon_yield() -> f64 {
    1.0
}

impl ShieldMaterial {
    /// Material-specific NIST XCOM-anchored linear attenuation table `(energy_mev, mu_cm_inv)`.
    /// Captures low-energy photoelectric absorption in high-Z Lead/Steel and high-energy pair-production upturn (> 5 MeV).
    /// Note: `BoratedPolyethylene` is evaluated strictly for primary gamma attenuation here (omitting neutron moderation
    /// and secondary 0.478 MeV B-10 / 2.22 MeV H capture-gamma transport).
    fn mu_table(self) -> [(f64, f64); 7] {
        match self {
            Self::OrdinaryConcrete => [(0.1, 0.397), (0.2, 0.291), (0.5, 0.204), (1.0, 0.149), (2.0, 0.105), (5.0, 0.0674), (10.0, 0.0538)],
            Self::BariteHeavyConcrete => {
                [(0.1, 3.85), (0.2, 0.720), (0.5, 0.305), (1.0, 0.211), (2.0, 0.146), (5.0, 0.103), (10.0, 0.0985)]
            }
            Self::CarbonSteel => [(0.1, 2.91), (0.2, 1.14), (0.5, 0.659), (1.0, 0.470), (2.0, 0.334), (5.0, 0.246), (10.0, 0.235)],
            Self::LeadPlate => [(0.1, 62.9), (0.2, 11.3), (0.5, 1.83), (1.0, 0.797), (2.0, 0.522), (5.0, 0.484), (10.0, 0.564)],
            Self::BoratedPolyethylene => {
                [(0.1, 0.163), (0.2, 0.132), (0.5, 0.093), (1.0, 0.068), (2.0, 0.047), (5.0, 0.0285), (10.0, 0.0205)]
            }
        }
    }

    fn linear_attenuation_cm_inv(self, energy_mev: f64) -> f64 {
        let tbl = self.mu_table();
        if energy_mev <= tbl[0].0 {
            return tbl[0].1;
        }
        if energy_mev >= tbl[tbl.len() - 1].0 {
            return tbl[tbl.len() - 1].1;
        }
        for w in tbl.windows(2) {
            let (e0, m0) = w[0];
            let (e1, m1) = w[1];
            if energy_mev >= e0 && energy_mev <= e1 {
                let t = (energy_mev.ln() - e0.ln()) / (e1.ln() - e0.ln());
                return (m0.ln() + t * (m1.ln() - m0.ln())).exp();
            }
        }
        tbl[tbl.len() - 1].1
    }

    /// Conservative material- and energy-aware broad-beam exposure buildup envelope anchored to ANSI/ANS-6.4.3.
    fn buildup_factor(self, mfp: f64, energy_mev: f64) -> f64 {
        let x = mfp.min(60.0);
        match self {
            Self::OrdinaryConcrete | Self::BoratedPolyethylene => {
                let e_boost = (1.0 / energy_mev).powf(0.55).clamp(0.45, 3.5);
                1.0 + e_boost * x * (1.0 + 0.55 * x + 0.04 * x * x)
            }
            Self::BariteHeavyConcrete | Self::CarbonSteel => {
                let e_boost = (1.0 / energy_mev).powf(0.35).clamp(0.55, 2.2);
                1.0 + e_boost * x * (1.0 + 0.35 * x + 0.015 * x * x)
            }
            Self::LeadPlate => {
                let e_boost = energy_mev.powf(0.25).clamp(0.35, 1.8);
                1.0 + e_boost * x * (1.0 + 0.18 * x + 0.005 * x * x)
            }
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateRadiationShieldRequest {
    pub name: String,
    pub shield_material: ShieldMaterial,
    pub source_activity_tbq: f64,
    pub gamma_energy_mev: f64,
    pub shield_thickness_cm: f64,
    pub standoff_distance_m: f64,
    pub occupancy_factor: f64,
    pub dose_limit_usv_hr: f64,
    #[serde(default = "default_photon_yield")]
    pub photon_yield_per_decay: f64,
    #[serde(default)]
    pub locked: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RadiationShieldRecord {
    pub id: u32,
    pub name: String,
    pub shield_material: ShieldMaterial,
    pub source_activity_tbq: f64,
    pub gamma_energy_mev: f64,
    pub shield_thickness_cm: f64,
    pub standoff_distance_m: f64,
    pub occupancy_factor: f64,
    pub dose_limit_usv_hr: f64,
    pub photon_yield_per_decay: f64,
    pub linear_attenuation_cm_inv: f64,
    pub mean_free_paths: f64,
    pub tvl_cm: f64,
    pub buildup_factor: f64,
    pub unshielded_dose_usv_hr: f64,
    /// Physical instantaneous shielded gamma dose rate (uSv/hr), unweighted by occupancy.
    pub shielded_dose_usv_hr: f64,
    /// Occupancy-weighted effective dose rate (`shielded_dose_usv_hr * occupancy_factor`) compared to `dose_limit_usv_hr`.
    pub effective_dose_usv_hr: f64,
    pub compliant: bool,
    pub locked: bool,
}

pub(crate) fn compute_radiation_shield(req: &CreateRadiationShieldRequest) -> Result<RadiationShieldRecord, (StatusCode, String)> {
    let name = validate_name(&req.name)?;
    let activity = check_range(req.source_activity_tbq, 0.01, 10_000.0, "source_activity_tbq")?;
    let energy = check_range(req.gamma_energy_mev, 0.1, 10.0, "gamma_energy_mev")?;
    let thickness = check_range(req.shield_thickness_cm, 1.0, 300.0, "shield_thickness_cm")?;
    let standoff = check_range(req.standoff_distance_m, 0.5, 50.0, "standoff_distance_m")?;
    let occupancy = check_range(req.occupancy_factor, 0.05, 1.0, "occupancy_factor")?;
    let dose_limit = check_range(req.dose_limit_usv_hr, 0.5, 25.0, "dose_limit_usv_hr")?;
    let photon_yield = check_range(req.photon_yield_per_decay, 0.01, 10.0, "photon_yield_per_decay")?;

    // Material-specific NIST XCOM-anchored linear attenuation & ANSI/ANS-6.4.3 broad-beam buildup
    let mu = req.shield_material.linear_attenuation_cm_inv(energy);
    let mean_free_paths = mu * thickness;
    let tvl_cm = std::f64::consts::LN_10 / mu;
    let buildup_factor = req.shield_material.buildup_factor(mean_free_paths, energy);
    // Point-source unshielded dose rate using gamma constant ~0.14 * E_MeV * Y mSv*m2/(h*GBq) = 140_000 * E_MeV * Y uSv*m2/(h*TBq)
    let unshielded_dose_usv_hr = (140_000.0 * energy * photon_yield * activity) / (standoff * standoff);
    let shielded_dose_usv_hr = unshielded_dose_usv_hr * buildup_factor * (-mean_free_paths).exp();
    let effective_dose_usv_hr = shielded_dose_usv_hr * occupancy;

    // 10 CFR 20 / NCRP 147 screening: occupancy-weighted effective dose <= design dose limit (public 0.5 uSv/hr to occupational 25 uSv/hr)
    let compliant = effective_dose_usv_hr <= dose_limit;

    Ok(RadiationShieldRecord {
        id: 0,
        name,
        shield_material: req.shield_material,
        source_activity_tbq: activity,
        gamma_energy_mev: energy,
        shield_thickness_cm: thickness,
        standoff_distance_m: standoff,
        occupancy_factor: occupancy,
        dose_limit_usv_hr: dose_limit,
        photon_yield_per_decay: photon_yield,
        linear_attenuation_cm_inv: round4(mu),
        mean_free_paths: round4(mean_free_paths),
        tvl_cm: round4(tvl_cm),
        buildup_factor: round4(buildup_factor),
        unshielded_dose_usv_hr: round4(unshielded_dose_usv_hr),
        shielded_dose_usv_hr: round4(shielded_dose_usv_hr),
        effective_dose_usv_hr: round4(effective_dose_usv_hr),
        compliant,
        locked: req.locked,
    })
}

pub(crate) fn list_radiation_shields_inner(state: &StudioState) -> Result<Vec<RadiationShieldRecord>, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    Ok(cat.radiation_shields.clone())
}

pub(crate) fn create_radiation_shield_inner(
    state: &StudioState,
    req: CreateRadiationShieldRequest,
) -> Result<RadiationShieldRecord, (StatusCode, String)> {
    let mut rec = compute_radiation_shield(&req)?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    if cat.radiation_shields.len() >= MAX_PHASE99_RECORDS {
        return Err((StatusCode::BAD_REQUEST, format!("radiation shield limit ({MAX_PHASE99_RECORDS}) reached")));
    }
    let next_id = cat
        .radiation_shields
        .iter()
        .map(|x| x.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "radiation shield ID overflow".to_string()))?;
    rec.id = next_id;
    let before = cat.radiation_shields.clone();
    cat.radiation_shields.push(rec.clone());
    let after = cat.radiation_shields.clone();
    hist.push_undo(StudioCommand::RadiationShieldsReplaced { before, after });
    Ok(rec)
}

pub(crate) fn delete_radiation_shield_inner(
    state: &StudioState,
    id: u32,
    role: Role,
) -> Result<RadiationShieldRecord, (StatusCode, String)> {
    if id == 0 {
        return Err((StatusCode::BAD_REQUEST, "radiation shield id must be >= 1".to_string()));
    }
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let idx = cat
        .radiation_shields
        .iter()
        .position(|x| x.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("radiation shield {id} not found")))?;
    if cat.radiation_shields[idx].locked && role != Role::Admin {
        return Err((StatusCode::CONFLICT, format!("radiation shield {id} is locked; Admin role required to delete")));
    }
    let before = cat.radiation_shields.clone();
    let removed = cat.radiation_shields.remove(idx);
    let after = cat.radiation_shields.clone();
    hist.push_undo(StudioCommand::RadiationShieldsReplaced { before, after });
    Ok(removed)
}

pub(crate) async fn api_list_radiation_shields(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Vec<RadiationShieldRecord>>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(list_radiation_shields_inner(&state)?))
}

pub(crate) async fn api_create_radiation_shield(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateRadiationShieldRequest>,
) -> Result<(StatusCode, Json<RadiationShieldRecord>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    Ok((StatusCode::CREATED, Json(create_radiation_shield_inner(&state, req)?)))
}

pub(crate) async fn api_delete_radiation_shield(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let (_actor, role) = require_studio_role_with_member_role(&state, &headers, Role::Editor)?;
    let removed = delete_radiation_shield_inner(&state, id, role)?;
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

pub(crate) fn mcp_manage_nuclear_containment(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let (action, rest) = extract_action_and_rest(args)?;
    match action.as_str() {
        "list" => {
            require_empty_object(rest)?;
            let items = list_nuclear_containments_inner(state)?;
            Ok(json!({ "nuclear_containments": items }))
        }
        "create" => {
            if !matches!(role, Role::Editor | Role::Admin) {
                return Err((StatusCode::FORBIDDEN, "Editor role required to create nuclear containment".to_string()));
            }
            let req: CreateNuclearContainmentRequest =
                serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid nuclear containment args: {e}")))?;
            let rec = create_nuclear_containment_inner(state, req)?;
            serde_json::to_value(rec).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        }
        "delete" => {
            if !matches!(role, Role::Editor | Role::Admin) {
                return Err((StatusCode::FORBIDDEN, "Editor role required to delete nuclear containment".to_string()));
            }
            let id = require_id_only(rest)?;
            let removed = delete_nuclear_containment_inner(state, id, role)?;
            Ok(json!({ "deleted": removed }))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{other}'; expected list|create|delete"))),
    }
}

pub(crate) fn mcp_manage_spent_fuel_pool(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let (action, rest) = extract_action_and_rest(args)?;
    match action.as_str() {
        "list" => {
            require_empty_object(rest)?;
            let items = list_spent_fuel_pools_inner(state)?;
            Ok(json!({ "spent_fuel_pools": items }))
        }
        "create" => {
            if !matches!(role, Role::Editor | Role::Admin) {
                return Err((StatusCode::FORBIDDEN, "Editor role required to create spent fuel pool".to_string()));
            }
            let req: CreateSpentFuelPoolRequest =
                serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid spent fuel pool args: {e}")))?;
            let rec = create_spent_fuel_pool_inner(state, req)?;
            serde_json::to_value(rec).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        }
        "delete" => {
            if !matches!(role, Role::Editor | Role::Admin) {
                return Err((StatusCode::FORBIDDEN, "Editor role required to delete spent fuel pool".to_string()));
            }
            let id = require_id_only(rest)?;
            let removed = delete_spent_fuel_pool_inner(state, id, role)?;
            Ok(json!({ "deleted": removed }))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{other}'; expected list|create|delete"))),
    }
}

pub(crate) fn mcp_manage_radiation_shield(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let (action, rest) = extract_action_and_rest(args)?;
    match action.as_str() {
        "list" => {
            require_empty_object(rest)?;
            let items = list_radiation_shields_inner(state)?;
            Ok(json!({ "radiation_shields": items }))
        }
        "create" => {
            if !matches!(role, Role::Editor | Role::Admin) {
                return Err((StatusCode::FORBIDDEN, "Editor role required to create radiation shield".to_string()));
            }
            let req: CreateRadiationShieldRequest =
                serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid radiation shield args: {e}")))?;
            let rec = create_radiation_shield_inner(state, req)?;
            serde_json::to_value(rec).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        }
        "delete" => {
            if !matches!(role, Role::Editor | Role::Admin) {
                return Err((StatusCode::FORBIDDEN, "Editor role required to delete radiation shield".to_string()));
            }
            let id = require_id_only(rest)?;
            let removed = delete_radiation_shield_inner(state, id, role)?;
            Ok(json!({ "deleted": removed }))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{other}'; expected list|create|delete"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phase99_unit_nan_inf_full_field_sweep_and_physics_ordering() {
        let base_nc = CreateNuclearContainmentRequest {
            name: "NC".to_string(),
            containment_type: ContainmentType::PrestressedConcreteDry,
            inside_diameter_m: 42.0,
            cylinder_height_m: 45.0,
            wall_thickness_m: 1.2,
            design_pressure_kpa: 415.0,
            prestress_compression_mpa: 9.0,
            liner_leak_rate_pct_day: 0.08,
            seismic_pga_g: 0.30,
            locked: false,
        };
        let base_sf = CreateSpentFuelPoolRequest {
            name: "SF".to_string(),
            pool_type: SpentFuelPoolType::PwrBoratedPool,
            pool_length_m: 14.0,
            pool_width_m: 10.0,
            water_depth_m: 12.5,
            decay_heat_mw: 6.5,
            cooling_capacity_mw: 10.0,
            bulk_water_temp_c: 38.0,
            submergence_above_fuel_m: 7.2,
            locked: false,
        };
        let base_rs = CreateRadiationShieldRequest {
            name: "RS".to_string(),
            shield_material: ShieldMaterial::OrdinaryConcrete,
            source_activity_tbq: 50.0,
            gamma_energy_mev: 1.25,
            shield_thickness_cm: 165.0,
            standoff_distance_m: 4.0,
            occupancy_factor: 1.0,
            dose_limit_usv_hr: 2.5,
            photon_yield_per_decay: 1.0,
            locked: false,
        };

        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            for field in 0..7 {
                let mut r = base_nc.clone();
                match field {
                    0 => r.inside_diameter_m = bad,
                    1 => r.cylinder_height_m = bad,
                    2 => r.wall_thickness_m = bad,
                    3 => r.design_pressure_kpa = bad,
                    4 => r.prestress_compression_mpa = bad,
                    5 => r.liner_leak_rate_pct_day = bad,
                    _ => r.seismic_pga_g = bad,
                }
                assert!(compute_nuclear_containment(&r).is_err());
            }
            for field in 0..7 {
                let mut r = base_sf.clone();
                match field {
                    0 => r.pool_length_m = bad,
                    1 => r.pool_width_m = bad,
                    2 => r.water_depth_m = bad,
                    3 => r.decay_heat_mw = bad,
                    4 => r.cooling_capacity_mw = bad,
                    5 => r.bulk_water_temp_c = bad,
                    _ => r.submergence_above_fuel_m = bad,
                }
                assert!(compute_spent_fuel_pool(&r).is_err());
            }
            for field in 0..7 {
                let mut r = base_rs.clone();
                match field {
                    0 => r.source_activity_tbq = bad,
                    1 => r.gamma_energy_mev = bad,
                    2 => r.shield_thickness_cm = bad,
                    3 => r.standoff_distance_m = bad,
                    4 => r.occupancy_factor = bad,
                    5 => r.dose_limit_usv_hr = bad,
                    _ => r.photon_yield_per_decay = bad,
                }
                assert!(compute_radiation_shield(&r).is_err());
            }
        }

        // Material gamma attenuation ordering at 1.0 MeV (Lead > Steel > Barite > Concrete > Poly)
        let mk_rs = |mat| CreateRadiationShieldRequest {
            name: "Compare".to_string(),
            shield_material: mat,
            source_activity_tbq: 10.0,
            gamma_energy_mev: 1.0,
            shield_thickness_cm: 20.0,
            standoff_distance_m: 3.0,
            occupancy_factor: 1.0,
            dose_limit_usv_hr: 2.5,
            photon_yield_per_decay: 1.0,
            locked: false,
        };
        let lead = compute_radiation_shield(&mk_rs(ShieldMaterial::LeadPlate)).expect("lead");
        let steel = compute_radiation_shield(&mk_rs(ShieldMaterial::CarbonSteel)).expect("steel");
        let barite = compute_radiation_shield(&mk_rs(ShieldMaterial::BariteHeavyConcrete)).expect("barite");
        let conc = compute_radiation_shield(&mk_rs(ShieldMaterial::OrdinaryConcrete)).expect("conc");
        let poly = compute_radiation_shield(&mk_rs(ShieldMaterial::BoratedPolyethylene)).expect("poly");
        assert!(lead.shielded_dose_usv_hr < steel.shielded_dose_usv_hr);
        assert!(steel.shielded_dose_usv_hr < barite.shielded_dose_usv_hr);
        assert!(barite.shielded_dose_usv_hr < conc.shielded_dose_usv_hr);
        assert!(conc.shielded_dose_usv_hr < poly.shielded_dose_usv_hr);
        assert!((lead.tvl_cm - (std::f64::consts::LN_10 / 0.797)).abs() < 0.01);

        // High-Z Lead XCOM energy physics: photoelectric dominance at 0.1 MeV (> 50 cm^-1) & pair-production upturn 5 -> 10 MeV
        let mut pb_low = mk_rs(ShieldMaterial::LeadPlate);
        pb_low.gamma_energy_mev = 0.1;
        let mut pb_5 = mk_rs(ShieldMaterial::LeadPlate);
        pb_5.gamma_energy_mev = 5.0;
        let mut pb_10 = mk_rs(ShieldMaterial::LeadPlate);
        pb_10.gamma_energy_mev = 10.0;
        let r_low = compute_radiation_shield(&pb_low).expect("pb_low");
        let r_5 = compute_radiation_shield(&pb_5).expect("pb_5");
        let r_10 = compute_radiation_shield(&pb_10).expect("pb_10");
        assert!(r_low.linear_attenuation_cm_inv > 50.0);
        assert!(r_10.linear_attenuation_cm_inv > r_5.linear_attenuation_cm_inv);
    }
}
