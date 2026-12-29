//! Phase 111: Commercial Kitchen, Exhaust Hood Ventilation & Grease/Fire Suppression Systems Suite
//! (333 -> 336 MCP tools):
//! - KH #334: `revcraft_manage_kitchen_exhaust_hood` (`/api/studio/kitchen/exhaust-hoods`)
//!   ASHRAE Standard 154 / IMC Ch. 5 (§506–§507) / NFPA 96 commercial kitchen exhaust hood &
//!   makeup-air system: linear capture/containment exhaust rates by hood type & cooking duty class,
//!   ASHRAE Ch. 21 (`mep-network-hardy-cross`) Huebscher equivalent circular diameter, Altshul–Tsal
//!   friction factor, grease-duct transport velocity (2.54..=12.7 m/s Type I, 2.0..=10.0 m/s Type II),
//!   fan static pressure & shaft power, makeup air negative-pressure balance (80%..=92%), canopy
//!   overhang (>= 152.4 mm), and duct aspect ratio (<= 4.0).
//! - GI #335: `revcraft_manage_grease_interceptor` (`/api/studio/kitchen/grease-interceptors`)
//!   IPC §1003 / ASME A112.14.3 / PDI-G101 commercial grease interceptor & kitchen grease-waste
//!   drainage hydraulics: hydraulic retention time (>= 30 min gravity, >= 2 min PDI-G101, >= 1.5 min
//!   AGRU), rated flow capacity, meal-based FOG accumulation & pump-out storage utilization (<= 100%),
//!   influent thermal emulsification ceiling (<= 60 C), and 3-regime Darcy-Weisbach (`mep-network-hardy-cross`)
//!   drain self-cleansing scouring velocity (0.60..=3.0 m/s) & friction head loss.
//! - KF #336: `revcraft_manage_kitchen_fire_suppression` (`/api/studio/kitchen/fire-suppression`)
//!   NFPA 96 / NFPA 17A / UL 300 commercial kitchen wet-chemical fire suppression & automatic
//!   fuel/electric shunt-trip interlock: appliance + plenum + duct-collar flow-point demand, stored
//!   wet-chemical agent volume & 3-gal equivalent cylinder count, discharge duration (>= 30 s) &
//!   discharge rate, mandatory fuel/electric shunt-trip interlock, manual pull station travel
//!   distance (<= 9.144 m), and Class K portable extinguisher travel distance (<= 9.144 m).

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use revcraft_cloud_workshare::Role;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::f64::consts::PI;

use crate::{StudioCommand, StudioState, require_studio_role, require_studio_role_with_member_role};

const MAX_RECORDS: usize = 512;
const EXHAUST_AIR_DENSITY_KG_M3: f64 = 1.12; // ~40 C kitchen exhaust plume
const EXHAUST_AIR_KINEMATIC_VISC_M2_S: f64 = 1.70e-5;
const GREASE_DUCT_ROUGHNESS_M: f64 = 0.00015; // welded steel grease duct
const DRAIN_WATER_DENSITY_KG_M3: f64 = 990.0; // ~40 C kitchen grease effluent
const DRAIN_WATER_DYN_VISC_PA_S: f64 = 6.5e-4;
const DRAIN_PIPE_ROUGHNESS_M: f64 = 0.00015; // cast-iron / sanitary grease waste
const GRAVITY_M_S2: f64 = 9.80665;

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

/// ASHRAE Ch. 21 Altshul-Tsal duct friction factor (`mep-network-hardy-cross`).
fn altshul_tsal_friction(re: f64, rel_roughness: f64) -> f64 {
    if re <= 0.0 {
        return 0.0;
    }
    let f_prime = 0.11 * (rel_roughness + (68.0 / re)).powf(0.25);
    if f_prime >= 0.018 { f_prime } else { 0.85 * f_prime + 0.0028 }
}

/// 3-regime Darcy-Weisbach pipe friction factor (`mep-network-hardy-cross`).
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
// KH #334: Commercial Kitchen Exhaust Hood & Makeup Air
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum KitchenHoodType {
    #[serde(rename = "type_i_wall_canopy")]
    WallCanopyTypeI,
    #[serde(rename = "type_i_island_canopy")]
    IslandCanopyTypeI,
    #[serde(rename = "type_i_backshelf")]
    BackshelfTypeI,
    #[serde(rename = "type_ii_condensate")]
    CondensateTypeII,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CookingDutyClass {
    #[serde(rename = "light_duty")]
    Light,
    #[serde(rename = "medium_duty")]
    Medium,
    #[serde(rename = "heavy_duty")]
    Heavy,
    #[serde(rename = "extra_heavy_duty")]
    ExtraHeavy,
}

impl KitchenHoodType {
    /// IMC Table 507.12.1 / ASHRAE 154 minimum linear exhaust rate in L/(s·m) of hood length.
    fn min_linear_exhaust_l_s_per_m(self, duty: CookingDutyClass) -> f64 {
        match (self, duty) {
            (Self::WallCanopyTypeI, CookingDutyClass::Light) => 310.0,
            (Self::WallCanopyTypeI, CookingDutyClass::Medium) => 465.0,
            (Self::WallCanopyTypeI, CookingDutyClass::Heavy) => 620.0,
            (Self::WallCanopyTypeI, CookingDutyClass::ExtraHeavy) => 850.0,
            (Self::IslandCanopyTypeI, CookingDutyClass::Light) => 620.0,
            (Self::IslandCanopyTypeI, CookingDutyClass::Medium) => 775.0,
            (Self::IslandCanopyTypeI, CookingDutyClass::Heavy) => 930.0,
            (Self::IslandCanopyTypeI, CookingDutyClass::ExtraHeavy) => 1085.0,
            (Self::BackshelfTypeI, CookingDutyClass::Light) => 310.0,
            (Self::BackshelfTypeI, CookingDutyClass::Medium) => 465.0,
            (Self::BackshelfTypeI, CookingDutyClass::Heavy) => 620.0,
            (Self::BackshelfTypeI, CookingDutyClass::ExtraHeavy) => 775.0,
            (Self::CondensateTypeII, CookingDutyClass::Light) => 230.0,
            (Self::CondensateTypeII, CookingDutyClass::Medium) => 260.0,
            (Self::CondensateTypeII, CookingDutyClass::Heavy) => 310.0,
            (Self::CondensateTypeII, CookingDutyClass::ExtraHeavy) => 350.0,
        }
    }

    fn min_overhang_mm(self) -> f64 {
        match self {
            Self::WallCanopyTypeI | Self::IslandCanopyTypeI => 152.4, // IMC §507.2.5 (6 in)
            Self::BackshelfTypeI | Self::CondensateTypeII => 0.0,
        }
    }

    fn velocity_band_m_s(self) -> (f64, f64) {
        match self {
            Self::CondensateTypeII => (2.0, 10.0),
            _ => (2.54, 12.7), // IMC 2021 §506.3.4 / NFPA 96-2021 §8.2.1.1 (500..=2500 fpm)
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateKitchenExhaustHoodRequest {
    pub name: String,
    pub hood_type: KitchenHoodType,
    pub duty_class: CookingDutyClass,
    pub hood_length_m: f64,
    pub hood_width_m: f64,
    pub hood_overhang_mm: f64,
    pub exhaust_airflow_l_s: f64,
    pub makeup_air_l_s: f64,
    pub duct_width_mm: f64,
    pub duct_height_mm: f64,
    pub duct_length_m: f64,
    pub fitting_loss_coeff_sum: f64,
    pub filter_pressure_drop_pa: f64,
    pub fan_efficiency: f64,
    #[serde(default)]
    pub locked: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KitchenExhaustHoodRecord {
    pub id: u32,
    pub name: String,
    pub hood_type: KitchenHoodType,
    pub duty_class: CookingDutyClass,
    pub hood_length_m: f64,
    pub hood_width_m: f64,
    pub hood_overhang_mm: f64,
    pub exhaust_airflow_l_s: f64,
    pub makeup_air_l_s: f64,
    pub duct_width_mm: f64,
    pub duct_height_mm: f64,
    pub duct_length_m: f64,
    pub fitting_loss_coeff_sum: f64,
    pub filter_pressure_drop_pa: f64,
    pub fan_efficiency: f64,
    pub min_exhaust_l_s: f64,
    pub makeup_air_ratio_pct: f64,
    pub duct_aspect_ratio: f64,
    pub huebscher_equiv_diam_mm: f64,
    pub duct_velocity_m_s: f64,
    pub reynolds_number: f64,
    pub altshul_tsal_friction: f64,
    pub duct_friction_loss_pa: f64,
    pub fitting_dynamic_loss_pa: f64,
    pub fan_static_pressure_pa: f64,
    pub fan_shaft_power_kw: f64,
    pub exhaust_rate_compliant: bool,
    pub transport_velocity_compliant: bool,
    pub makeup_air_balanced: bool,
    pub overhang_compliant: bool,
    pub ashrae_154_nfpa_96_compliant: bool,
    pub locked: bool,
}

pub fn compute_kitchen_exhaust_hood(
    id: u32,
    req: &CreateKitchenExhaustHoodRequest,
) -> Result<KitchenExhaustHoodRecord, (StatusCode, String)> {
    let name = validate_name(&req.name)?;
    check_range(req.hood_length_m, 0.6, 20.0, "hood_length_m")?;
    check_range(req.hood_width_m, 0.5, 6.0, "hood_width_m")?;
    check_range(req.hood_overhang_mm, 0.0, 1000.0, "hood_overhang_mm")?;
    check_range(req.exhaust_airflow_l_s, 50.0, 50_000.0, "exhaust_airflow_l_s")?;
    check_range(req.makeup_air_l_s, 0.0, 50_000.0, "makeup_air_l_s")?;
    check_range(req.duct_width_mm, 100.0, 2500.0, "duct_width_mm")?;
    check_range(req.duct_height_mm, 100.0, 2500.0, "duct_height_mm")?;
    check_range(req.duct_length_m, 1.0, 200.0, "duct_length_m")?;
    check_range(req.fitting_loss_coeff_sum, 0.0, 40.0, "fitting_loss_coeff_sum")?;
    check_range(req.filter_pressure_drop_pa, 10.0, 800.0, "filter_pressure_drop_pa")?;
    check_range(req.fan_efficiency, 0.20, 0.90, "fan_efficiency")?;

    let min_exhaust_l_s = req.hood_type.min_linear_exhaust_l_s_per_m(req.duty_class) * req.hood_length_m;
    let makeup_air_ratio_pct = 100.0 * req.makeup_air_l_s / req.exhaust_airflow_l_s;

    let a_m = req.duct_width_mm / 1000.0;
    let b_m = req.duct_height_mm / 1000.0;
    let duct_area_m2 = a_m * b_m;
    let duct_aspect_ratio = a_m.max(b_m) / a_m.min(b_m);
    let d_h_m = 2.0 * a_m * b_m / (a_m + b_m);
    // Huebscher equivalent circular diameter (ASHRAE Ch. 21) reported for round-duct sizing reference;
    // friction loss below uses hydraulic-diameter Darcy-Weisbach (d_h) with rectangular duct velocity.
    let d_e_mm = 1.30 * (req.duct_width_mm * req.duct_height_mm).powf(0.625) / (req.duct_width_mm + req.duct_height_mm).powf(0.25);

    let q_m3_s = req.exhaust_airflow_l_s / 1000.0;
    let duct_velocity_m_s = q_m3_s / duct_area_m2;
    let reynolds_number = duct_velocity_m_s * d_h_m / EXHAUST_AIR_KINEMATIC_VISC_M2_S;
    let rel_roughness = GREASE_DUCT_ROUGHNESS_M / d_h_m;
    let f = altshul_tsal_friction(reynolds_number, rel_roughness);

    let vel_pressure_pa = 0.5 * EXHAUST_AIR_DENSITY_KG_M3 * duct_velocity_m_s * duct_velocity_m_s;
    let duct_friction_loss_pa = f * (req.duct_length_m / d_h_m) * vel_pressure_pa;
    let fitting_dynamic_loss_pa = req.fitting_loss_coeff_sum * vel_pressure_pa;
    let fan_static_pressure_pa = duct_friction_loss_pa + fitting_dynamic_loss_pa + req.filter_pressure_drop_pa;
    let fan_shaft_power_kw = (q_m3_s * fan_static_pressure_pa) / (1000.0 * req.fan_efficiency);

    let exhaust_rate_compliant = req.exhaust_airflow_l_s >= min_exhaust_l_s;
    let (v_min, v_max) = req.hood_type.velocity_band_m_s();
    let transport_velocity_compliant = duct_velocity_m_s >= v_min && duct_velocity_m_s <= v_max;
    let makeup_air_balanced = (80.0..=92.0).contains(&makeup_air_ratio_pct);
    let overhang_compliant = req.hood_overhang_mm >= req.hood_type.min_overhang_mm();
    // IMC §507.2 / §507.3 & NFPA 96: grease-laden Heavy / Extra-Heavy duty cooking requires Type I hood.
    let hood_duty_compliant = !matches!(
        (req.hood_type, req.duty_class),
        (KitchenHoodType::CondensateTypeII, CookingDutyClass::Heavy | CookingDutyClass::ExtraHeavy)
    );
    let ashrae_154_nfpa_96_compliant = exhaust_rate_compliant
        && transport_velocity_compliant
        && makeup_air_balanced
        && overhang_compliant
        && hood_duty_compliant
        && duct_aspect_ratio <= 4.0;

    Ok(KitchenExhaustHoodRecord {
        id,
        name,
        hood_type: req.hood_type,
        duty_class: req.duty_class,
        hood_length_m: round2(req.hood_length_m),
        hood_width_m: round2(req.hood_width_m),
        hood_overhang_mm: round2(req.hood_overhang_mm),
        exhaust_airflow_l_s: round2(req.exhaust_airflow_l_s),
        makeup_air_l_s: round2(req.makeup_air_l_s),
        duct_width_mm: round2(req.duct_width_mm),
        duct_height_mm: round2(req.duct_height_mm),
        duct_length_m: round2(req.duct_length_m),
        fitting_loss_coeff_sum: round2(req.fitting_loss_coeff_sum),
        filter_pressure_drop_pa: round2(req.filter_pressure_drop_pa),
        fan_efficiency: round3(req.fan_efficiency),
        min_exhaust_l_s: round2(min_exhaust_l_s),
        makeup_air_ratio_pct: round2(makeup_air_ratio_pct),
        duct_aspect_ratio: round2(duct_aspect_ratio),
        huebscher_equiv_diam_mm: round2(d_e_mm),
        duct_velocity_m_s: round3(duct_velocity_m_s),
        reynolds_number: round2(reynolds_number),
        altshul_tsal_friction: round4(f),
        duct_friction_loss_pa: round2(duct_friction_loss_pa),
        fitting_dynamic_loss_pa: round2(fitting_dynamic_loss_pa),
        fan_static_pressure_pa: round2(fan_static_pressure_pa),
        fan_shaft_power_kw: round3(fan_shaft_power_kw),
        exhaust_rate_compliant,
        transport_velocity_compliant,
        makeup_air_balanced,
        overhang_compliant,
        ashrae_154_nfpa_96_compliant,
        locked: req.locked,
    })
}

pub fn list_kitchen_exhaust_hoods_inner(state: &StudioState) -> Result<Vec<KitchenExhaustHoodRecord>, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    Ok(cat.kitchen_exhaust_hoods.clone())
}

pub fn create_kitchen_exhaust_hood_inner(
    state: &StudioState,
    role: Role,
    req: CreateKitchenExhaustHoodRequest,
) -> Result<KitchenExhaustHoodRecord, (StatusCode, String)> {
    require_editor(role)?;
    let mut record = compute_kitchen_exhaust_hood(0, &req)?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    if cat.kitchen_exhaust_hoods.len() >= MAX_RECORDS {
        return Err((StatusCode::BAD_REQUEST, format!("kitchen exhaust hood limit ({MAX_RECORDS}) reached")));
    }
    record.id = next_id(&cat.kitchen_exhaust_hoods, |r| r.id)?;
    let before = cat.kitchen_exhaust_hoods.clone();
    cat.kitchen_exhaust_hoods.push(record.clone());
    let after = cat.kitchen_exhaust_hoods.clone();
    hist.push_undo(StudioCommand::KitchenExhaustHoodsChanged { before, after });
    Ok(record)
}

pub fn delete_kitchen_exhaust_hood_inner(
    state: &StudioState,
    role: Role,
    id: u32,
) -> Result<KitchenExhaustHoodRecord, (StatusCode, String)> {
    require_editor(role)?;
    if id == 0 {
        return Err((StatusCode::BAD_REQUEST, "id must be >= 1".to_string()));
    }
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let pos = cat
        .kitchen_exhaust_hoods
        .iter()
        .position(|r| r.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("kitchen exhaust hood {id} not found")))?;
    if cat.kitchen_exhaust_hoods[pos].locked {
        return Err((StatusCode::CONFLICT, format!("kitchen exhaust hood {id} is locked")));
    }
    let before = cat.kitchen_exhaust_hoods.clone();
    let removed = cat.kitchen_exhaust_hoods.remove(pos);
    let after = cat.kitchen_exhaust_hoods.clone();
    hist.push_undo(StudioCommand::KitchenExhaustHoodsChanged { before, after });
    Ok(removed)
}

pub(crate) async fn api_list_kitchen_exhaust_hoods(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Vec<KitchenExhaustHoodRecord>>, (StatusCode, Json<Value>)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer).map_err(|(s, m)| err_resp(s, m))?;
    let items = list_kitchen_exhaust_hoods_inner(&state).map_err(|(s, m)| err_resp(s, m))?;
    Ok(Json(items))
}

pub(crate) async fn api_create_kitchen_exhaust_hood(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateKitchenExhaustHoodRequest>,
) -> Result<(StatusCode, Json<KitchenExhaustHoodRecord>), (StatusCode, Json<Value>)> {
    let (_principal, role) = require_studio_role_with_member_role(&state, &headers, Role::Editor).map_err(|(s, m)| err_resp(s, m))?;
    let rec = create_kitchen_exhaust_hood_inner(&state, role, req).map_err(|(s, m)| err_resp(s, m))?;
    Ok((StatusCode::CREATED, Json(rec)))
}

pub(crate) async fn api_delete_kitchen_exhaust_hood(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let (_principal, role) = require_studio_role_with_member_role(&state, &headers, Role::Editor).map_err(|(s, m)| err_resp(s, m))?;
    let removed = delete_kitchen_exhaust_hood_inner(&state, role, id).map_err(|(s, m)| err_resp(s, m))?;
    Ok(Json(json!({ "deleted": removed })))
}

// ============================================================================
// GI #335: Commercial Grease Interceptor & Kitchen Drainage Hydraulics
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InterceptorType {
    HydromechanicalPdiG101,
    GravityExteriorTank,
    AutomaticGreaseRemoval,
}

impl InterceptorType {
    fn min_retention_time_min(self) -> f64 {
        match self {
            Self::GravityExteriorTank => 30.0,   // IPC §1003.3.7 / UPC gravity interceptor
            Self::HydromechanicalPdiG101 => 2.0, // PDI-G101 / ASME A112.14.3 baffled HGI
            Self::AutomaticGreaseRemoval => 1.5, // active skimming AGRU
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KitchenFacilityClass {
    QuickServiceCafe,
    FullServiceRestaurant,
    HotelBanquetKitchen,
    HospitalCommissary,
}

impl KitchenFacilityClass {
    fn fog_kg_per_meal(self) -> f64 {
        match self {
            Self::QuickServiceCafe => 0.012,
            Self::FullServiceRestaurant => 0.025,
            Self::HotelBanquetKitchen => 0.030,
            Self::HospitalCommissary => 0.018,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateGreaseInterceptorRequest {
    pub name: String,
    pub interceptor_type: InterceptorType,
    pub facility_class: KitchenFacilityClass,
    pub fixture_unit_dfu: u32,
    pub peak_influent_flow_l_s: f64,
    pub interceptor_liquid_vol_l: f64,
    pub rated_flow_capacity_l_s: f64,
    pub fog_storage_capacity_kg: f64,
    pub daily_meals_served: u32,
    pub pumpout_interval_days: u32,
    pub influent_temp_c: f64,
    pub drain_pipe_dn_mm: f64,
    pub drain_pipe_length_m: f64,
    #[serde(default)]
    pub locked: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GreaseInterceptorRecord {
    pub id: u32,
    pub name: String,
    pub interceptor_type: InterceptorType,
    pub facility_class: KitchenFacilityClass,
    pub fixture_unit_dfu: u32,
    pub peak_influent_flow_l_s: f64,
    pub interceptor_liquid_vol_l: f64,
    pub rated_flow_capacity_l_s: f64,
    pub fog_storage_capacity_kg: f64,
    pub daily_meals_served: u32,
    pub pumpout_interval_days: u32,
    pub influent_temp_c: f64,
    pub drain_pipe_dn_mm: f64,
    pub drain_pipe_length_m: f64,
    pub retention_time_min: f64,
    pub min_retention_time_min: f64,
    pub fog_generated_kg: f64,
    pub fog_utilization_pct: f64,
    pub drain_velocity_m_s: f64,
    pub reynolds_number: f64,
    pub darcy_friction_factor: f64,
    pub friction_head_loss_m: f64,
    pub hydraulic_slope_m_per_m: f64,
    pub retention_compliant: bool,
    pub flow_capacity_compliant: bool,
    pub fog_capacity_compliant: bool,
    pub temp_compliant: bool,
    pub self_cleansing_compliant: bool,
    pub ipc_pdi_g101_compliant: bool,
    pub locked: bool,
}

pub fn compute_grease_interceptor(id: u32, req: &CreateGreaseInterceptorRequest) -> Result<GreaseInterceptorRecord, (StatusCode, String)> {
    let name = validate_name(&req.name)?;
    if req.fixture_unit_dfu < 1 || req.fixture_unit_dfu > 500 {
        return Err((StatusCode::BAD_REQUEST, "fixture_unit_dfu must be in 1..=500".to_string()));
    }
    if req.daily_meals_served < 10 || req.daily_meals_served > 20_000 {
        return Err((StatusCode::BAD_REQUEST, "daily_meals_served must be in 10..=20000".to_string()));
    }
    if req.pumpout_interval_days < 1 || req.pumpout_interval_days > 180 {
        return Err((StatusCode::BAD_REQUEST, "pumpout_interval_days must be in 1..=180".to_string()));
    }
    check_range(req.peak_influent_flow_l_s, 0.2, 50.0, "peak_influent_flow_l_s")?;
    check_range(req.interceptor_liquid_vol_l, 50.0, 50_000.0, "interceptor_liquid_vol_l")?;
    check_range(req.rated_flow_capacity_l_s, 0.2, 60.0, "rated_flow_capacity_l_s")?;
    check_range(req.fog_storage_capacity_kg, 5.0, 10_000.0, "fog_storage_capacity_kg")?;
    check_range(req.influent_temp_c, 15.0, 95.0, "influent_temp_c")?;
    check_range(req.drain_pipe_dn_mm, 50.0, 400.0, "drain_pipe_dn_mm")?;
    check_range(req.drain_pipe_length_m, 1.0, 200.0, "drain_pipe_length_m")?;

    let retention_time_min = req.interceptor_liquid_vol_l / (req.peak_influent_flow_l_s * 60.0);
    let min_retention_time_min = req.interceptor_type.min_retention_time_min();
    let fog_generated_kg = f64::from(req.daily_meals_served) * req.facility_class.fog_kg_per_meal() * f64::from(req.pumpout_interval_days);
    let fog_utilization_pct = 100.0 * fog_generated_kg / req.fog_storage_capacity_kg;

    // 3-regime Darcy-Weisbach drain line hydraulics (`mep-network-hardy-cross`)
    let d_m = req.drain_pipe_dn_mm / 1000.0;
    let area_m2 = PI * 0.25 * d_m * d_m;
    let q_m3_s = req.peak_influent_flow_l_s / 1000.0;
    let drain_velocity_m_s = q_m3_s / area_m2;
    let reynolds_number = DRAIN_WATER_DENSITY_KG_M3 * drain_velocity_m_s * d_m / DRAIN_WATER_DYN_VISC_PA_S;
    let f = darcy_friction_factor(reynolds_number, DRAIN_PIPE_ROUGHNESS_M / d_m);
    let friction_head_loss_m = f * (req.drain_pipe_length_m / d_m) * (drain_velocity_m_s * drain_velocity_m_s) / (2.0 * GRAVITY_M_S2);
    let hydraulic_slope_m_per_m = friction_head_loss_m / req.drain_pipe_length_m;

    let retention_compliant = retention_time_min >= min_retention_time_min;
    let flow_capacity_compliant = req.rated_flow_capacity_l_s >= req.peak_influent_flow_l_s;
    let fog_capacity_compliant = fog_utilization_pct <= 100.0;
    let temp_compliant = req.influent_temp_c <= 60.0;
    let self_cleansing_compliant = (0.60..=3.0).contains(&drain_velocity_m_s);
    let ipc_pdi_g101_compliant =
        retention_compliant && flow_capacity_compliant && fog_capacity_compliant && temp_compliant && self_cleansing_compliant;

    Ok(GreaseInterceptorRecord {
        id,
        name,
        interceptor_type: req.interceptor_type,
        facility_class: req.facility_class,
        fixture_unit_dfu: req.fixture_unit_dfu,
        peak_influent_flow_l_s: round2(req.peak_influent_flow_l_s),
        interceptor_liquid_vol_l: round2(req.interceptor_liquid_vol_l),
        rated_flow_capacity_l_s: round2(req.rated_flow_capacity_l_s),
        fog_storage_capacity_kg: round2(req.fog_storage_capacity_kg),
        daily_meals_served: req.daily_meals_served,
        pumpout_interval_days: req.pumpout_interval_days,
        influent_temp_c: round2(req.influent_temp_c),
        drain_pipe_dn_mm: round2(req.drain_pipe_dn_mm),
        drain_pipe_length_m: round2(req.drain_pipe_length_m),
        retention_time_min: round2(retention_time_min),
        min_retention_time_min: round2(min_retention_time_min),
        fog_generated_kg: round2(fog_generated_kg),
        fog_utilization_pct: round2(fog_utilization_pct),
        drain_velocity_m_s: round3(drain_velocity_m_s),
        reynolds_number: round2(reynolds_number),
        darcy_friction_factor: round4(f),
        friction_head_loss_m: round3(friction_head_loss_m),
        hydraulic_slope_m_per_m: round4(hydraulic_slope_m_per_m),
        retention_compliant,
        flow_capacity_compliant,
        fog_capacity_compliant,
        temp_compliant,
        self_cleansing_compliant,
        ipc_pdi_g101_compliant,
        locked: req.locked,
    })
}

pub fn list_grease_interceptors_inner(state: &StudioState) -> Result<Vec<GreaseInterceptorRecord>, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    Ok(cat.grease_interceptors.clone())
}

pub fn create_grease_interceptor_inner(
    state: &StudioState,
    role: Role,
    req: CreateGreaseInterceptorRequest,
) -> Result<GreaseInterceptorRecord, (StatusCode, String)> {
    require_editor(role)?;
    let mut record = compute_grease_interceptor(0, &req)?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    if cat.grease_interceptors.len() >= MAX_RECORDS {
        return Err((StatusCode::BAD_REQUEST, format!("grease interceptor limit ({MAX_RECORDS}) reached")));
    }
    record.id = next_id(&cat.grease_interceptors, |r| r.id)?;
    let before = cat.grease_interceptors.clone();
    cat.grease_interceptors.push(record.clone());
    let after = cat.grease_interceptors.clone();
    hist.push_undo(StudioCommand::GreaseInterceptorsChanged { before, after });
    Ok(record)
}

pub fn delete_grease_interceptor_inner(state: &StudioState, role: Role, id: u32) -> Result<GreaseInterceptorRecord, (StatusCode, String)> {
    require_editor(role)?;
    if id == 0 {
        return Err((StatusCode::BAD_REQUEST, "id must be >= 1".to_string()));
    }
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let pos = cat
        .grease_interceptors
        .iter()
        .position(|r| r.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("grease interceptor {id} not found")))?;
    if cat.grease_interceptors[pos].locked {
        return Err((StatusCode::CONFLICT, format!("grease interceptor {id} is locked")));
    }
    let before = cat.grease_interceptors.clone();
    let removed = cat.grease_interceptors.remove(pos);
    let after = cat.grease_interceptors.clone();
    hist.push_undo(StudioCommand::GreaseInterceptorsChanged { before, after });
    Ok(removed)
}

pub(crate) async fn api_list_grease_interceptors(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Vec<GreaseInterceptorRecord>>, (StatusCode, Json<Value>)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer).map_err(|(s, m)| err_resp(s, m))?;
    let items = list_grease_interceptors_inner(&state).map_err(|(s, m)| err_resp(s, m))?;
    Ok(Json(items))
}

pub(crate) async fn api_create_grease_interceptor(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateGreaseInterceptorRequest>,
) -> Result<(StatusCode, Json<GreaseInterceptorRecord>), (StatusCode, Json<Value>)> {
    let (_principal, role) = require_studio_role_with_member_role(&state, &headers, Role::Editor).map_err(|(s, m)| err_resp(s, m))?;
    let rec = create_grease_interceptor_inner(&state, role, req).map_err(|(s, m)| err_resp(s, m))?;
    Ok((StatusCode::CREATED, Json(rec)))
}

pub(crate) async fn api_delete_grease_interceptor(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let (_principal, role) = require_studio_role_with_member_role(&state, &headers, Role::Editor).map_err(|(s, m)| err_resp(s, m))?;
    let removed = delete_grease_interceptor_inner(&state, role, id).map_err(|(s, m)| err_resp(s, m))?;
    Ok(Json(json!({ "deleted": removed })))
}

// ============================================================================
// KF #336: Commercial Kitchen Wet-Chemical Fire Suppression & Gas Interlock
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SuppressionAgent {
    PotassiumCarbonateWetChem,
    PotassiumAcetateWetChem,
    WaterMistUl300,
}

impl SuppressionAgent {
    fn liters_per_flow_point(self) -> f64 {
        match self {
            Self::PotassiumCarbonateWetChem => 1.80,
            Self::PotassiumAcetateWetChem => 1.65,
            Self::WaterMistUl300 => 3.50,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApplianceHazardClass {
    DeepFatFryerLine,
    CharbroilerGriddleLine,
    WokRangeLine,
    MixedCommercialCookline,
}

impl ApplianceHazardClass {
    fn flow_points_per_appliance(self) -> u32 {
        match self {
            Self::DeepFatFryerLine | Self::WokRangeLine => 3,
            Self::CharbroilerGriddleLine | Self::MixedCommercialCookline => 2,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateKitchenFireSuppressionRequest {
    pub name: String,
    pub agent: SuppressionAgent,
    pub hazard_class: ApplianceHazardClass,
    pub hood_length_m: f64,
    pub protected_appliances_count: u32,
    pub duct_exhaust_collars_count: u32,
    pub installed_flow_points: u32,
    pub installed_agent_volume_l: f64,
    pub discharge_duration_s: f64,
    pub fuel_electric_shunt_interlock: bool,
    pub manual_pull_distance_m: f64,
    pub class_k_extinguisher_distance_m: f64,
    #[serde(default)]
    pub locked: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KitchenFireSuppressionRecord {
    pub id: u32,
    pub name: String,
    pub agent: SuppressionAgent,
    pub hazard_class: ApplianceHazardClass,
    pub hood_length_m: f64,
    pub protected_appliances_count: u32,
    pub duct_exhaust_collars_count: u32,
    pub installed_flow_points: u32,
    pub installed_agent_volume_l: f64,
    pub discharge_duration_s: f64,
    pub fuel_electric_shunt_interlock: bool,
    pub manual_pull_distance_m: f64,
    pub class_k_extinguisher_distance_m: f64,
    pub required_flow_points: u32,
    pub flow_point_margin_pct: f64,
    pub required_agent_volume_l: f64,
    pub agent_discharge_rate_l_s: f64,
    pub cylinder_count_3gal_equiv: u32,
    pub flow_points_compliant: bool,
    pub agent_volume_compliant: bool,
    pub discharge_duration_compliant: bool,
    pub interlock_compliant: bool,
    pub manual_pull_compliant: bool,
    pub class_k_travel_compliant: bool,
    pub nfpa_96_ul300_compliant: bool,
    pub locked: bool,
}

pub fn compute_kitchen_fire_suppression(
    id: u32,
    req: &CreateKitchenFireSuppressionRequest,
) -> Result<KitchenFireSuppressionRecord, (StatusCode, String)> {
    let name = validate_name(&req.name)?;
    check_range(req.hood_length_m, 0.6, 20.0, "hood_length_m")?;
    if req.protected_appliances_count < 1 || req.protected_appliances_count > 40 {
        return Err((StatusCode::BAD_REQUEST, "protected_appliances_count must be in 1..=40".to_string()));
    }
    if req.duct_exhaust_collars_count < 1 || req.duct_exhaust_collars_count > 12 {
        return Err((StatusCode::BAD_REQUEST, "duct_exhaust_collars_count must be in 1..=12".to_string()));
    }
    if req.installed_flow_points < 1 || req.installed_flow_points > 200 {
        return Err((StatusCode::BAD_REQUEST, "installed_flow_points must be in 1..=200".to_string()));
    }
    check_range(req.installed_agent_volume_l, 5.0, 500.0, "installed_agent_volume_l")?;
    check_range(req.discharge_duration_s, 10.0, 120.0, "discharge_duration_s")?;
    check_range(req.manual_pull_distance_m, 0.5, 40.0, "manual_pull_distance_m")?;
    check_range(req.class_k_extinguisher_distance_m, 0.5, 40.0, "class_k_extinguisher_distance_m")?;

    let plenum_points = (req.hood_length_m / 3.0).ceil() as u32;
    let duct_points = req.duct_exhaust_collars_count.saturating_mul(2);
    let appliance_points = req.protected_appliances_count.saturating_mul(req.hazard_class.flow_points_per_appliance());
    let required_flow_points = appliance_points.saturating_add(plenum_points).saturating_add(duct_points);

    let flow_point_margin_pct =
        100.0 * (f64::from(req.installed_flow_points) - f64::from(required_flow_points)) / f64::from(required_flow_points).max(1.0);
    let required_agent_volume_l = f64::from(required_flow_points) * req.agent.liters_per_flow_point();
    let agent_discharge_rate_l_s = req.installed_agent_volume_l / req.discharge_duration_s;
    let cylinder_count_3gal_equiv = (req.installed_agent_volume_l / 11.356).ceil() as u32;

    let flow_points_compliant = req.installed_flow_points >= required_flow_points;
    let agent_volume_compliant = req.installed_agent_volume_l >= required_agent_volume_l;
    let discharge_duration_compliant = req.discharge_duration_s >= 30.0;
    let interlock_compliant = req.fuel_electric_shunt_interlock;
    let manual_pull_compliant = req.manual_pull_distance_m <= 9.144; // NFPA 10 / NFPA 96 (30 ft)
    let class_k_travel_compliant = req.class_k_extinguisher_distance_m <= 9.144;
    let nfpa_96_ul300_compliant = flow_points_compliant
        && agent_volume_compliant
        && discharge_duration_compliant
        && interlock_compliant
        && manual_pull_compliant
        && class_k_travel_compliant;

    Ok(KitchenFireSuppressionRecord {
        id,
        name,
        agent: req.agent,
        hazard_class: req.hazard_class,
        hood_length_m: round2(req.hood_length_m),
        protected_appliances_count: req.protected_appliances_count,
        duct_exhaust_collars_count: req.duct_exhaust_collars_count,
        installed_flow_points: req.installed_flow_points,
        installed_agent_volume_l: round2(req.installed_agent_volume_l),
        discharge_duration_s: round2(req.discharge_duration_s),
        fuel_electric_shunt_interlock: req.fuel_electric_shunt_interlock,
        manual_pull_distance_m: round2(req.manual_pull_distance_m),
        class_k_extinguisher_distance_m: round2(req.class_k_extinguisher_distance_m),
        required_flow_points,
        flow_point_margin_pct: round2(flow_point_margin_pct),
        required_agent_volume_l: round2(required_agent_volume_l),
        agent_discharge_rate_l_s: round3(agent_discharge_rate_l_s),
        cylinder_count_3gal_equiv,
        flow_points_compliant,
        agent_volume_compliant,
        discharge_duration_compliant,
        interlock_compliant,
        manual_pull_compliant,
        class_k_travel_compliant,
        nfpa_96_ul300_compliant,
        locked: req.locked,
    })
}

pub fn list_kitchen_fire_suppression_inner(state: &StudioState) -> Result<Vec<KitchenFireSuppressionRecord>, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    Ok(cat.kitchen_fire_suppression.clone())
}

pub fn create_kitchen_fire_suppression_inner(
    state: &StudioState,
    role: Role,
    req: CreateKitchenFireSuppressionRequest,
) -> Result<KitchenFireSuppressionRecord, (StatusCode, String)> {
    require_editor(role)?;
    let mut record = compute_kitchen_fire_suppression(0, &req)?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    if cat.kitchen_fire_suppression.len() >= MAX_RECORDS {
        return Err((StatusCode::BAD_REQUEST, format!("kitchen fire suppression limit ({MAX_RECORDS}) reached")));
    }
    record.id = next_id(&cat.kitchen_fire_suppression, |r| r.id)?;
    let before = cat.kitchen_fire_suppression.clone();
    cat.kitchen_fire_suppression.push(record.clone());
    let after = cat.kitchen_fire_suppression.clone();
    hist.push_undo(StudioCommand::KitchenFireSuppressionChanged { before, after });
    Ok(record)
}

pub fn delete_kitchen_fire_suppression_inner(
    state: &StudioState,
    role: Role,
    id: u32,
) -> Result<KitchenFireSuppressionRecord, (StatusCode, String)> {
    require_editor(role)?;
    if id == 0 {
        return Err((StatusCode::BAD_REQUEST, "id must be >= 1".to_string()));
    }
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let pos = cat
        .kitchen_fire_suppression
        .iter()
        .position(|r| r.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("kitchen fire suppression {id} not found")))?;
    if cat.kitchen_fire_suppression[pos].locked {
        return Err((StatusCode::CONFLICT, format!("kitchen fire suppression {id} is locked")));
    }
    let before = cat.kitchen_fire_suppression.clone();
    let removed = cat.kitchen_fire_suppression.remove(pos);
    let after = cat.kitchen_fire_suppression.clone();
    hist.push_undo(StudioCommand::KitchenFireSuppressionChanged { before, after });
    Ok(removed)
}

pub(crate) async fn api_list_kitchen_fire_suppression(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Vec<KitchenFireSuppressionRecord>>, (StatusCode, Json<Value>)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer).map_err(|(s, m)| err_resp(s, m))?;
    let items = list_kitchen_fire_suppression_inner(&state).map_err(|(s, m)| err_resp(s, m))?;
    Ok(Json(items))
}

pub(crate) async fn api_create_kitchen_fire_suppression(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateKitchenFireSuppressionRequest>,
) -> Result<(StatusCode, Json<KitchenFireSuppressionRecord>), (StatusCode, Json<Value>)> {
    let (_principal, role) = require_studio_role_with_member_role(&state, &headers, Role::Editor).map_err(|(s, m)| err_resp(s, m))?;
    let rec = create_kitchen_fire_suppression_inner(&state, role, req).map_err(|(s, m)| err_resp(s, m))?;
    Ok((StatusCode::CREATED, Json(rec)))
}

pub(crate) async fn api_delete_kitchen_fire_suppression(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let (_principal, role) = require_studio_role_with_member_role(&state, &headers, Role::Editor).map_err(|(s, m)| err_resp(s, m))?;
    let removed = delete_kitchen_fire_suppression_inner(&state, role, id).map_err(|(s, m)| err_resp(s, m))?;
    Ok(Json(json!({ "deleted": removed })))
}

// ============================================================================
// MCP Dispatchers (#334, #335, #336)
// ============================================================================

fn parse_mcp_id(obj: &serde_json::Map<String, Value>) -> Result<u32, (StatusCode, String)> {
    let raw = obj.get("id").and_then(Value::as_u64).ok_or_else(|| (StatusCode::BAD_REQUEST, "id is required".to_string()))?;
    if raw == 0 || raw > u64::from(u32::MAX) {
        return Err((StatusCode::BAD_REQUEST, "id must be in 1..=u32::MAX".to_string()));
    }
    Ok(raw as u32)
}

pub fn mcp_manage_kitchen_exhaust_hood(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let mut obj = match args {
        Value::Object(m) => m,
        _ => return Err((StatusCode::BAD_REQUEST, "arguments must be a JSON object".to_string())),
    };
    let action = obj
        .remove("action")
        .and_then(|v| v.as_str().map(str::to_string))
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "action is required".to_string()))?;
    match action.as_str() {
        "list" => {
            if !obj.is_empty() {
                return Err((StatusCode::BAD_REQUEST, "unexpected fields for list action".to_string()));
            }
            let items = list_kitchen_exhaust_hoods_inner(state)?;
            Ok(json!({ "items": items, "count": items.len() }))
        }
        "create" => {
            let req: CreateKitchenExhaustHoodRequest =
                serde_json::from_value(Value::Object(obj)).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid create args: {e}")))?;
            let rec = create_kitchen_exhaust_hood_inner(state, role, req)?;
            serde_json::to_value(rec).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        }
        "delete" => {
            let id = parse_mcp_id(&obj)?;
            if obj.len() != 1 {
                return Err((StatusCode::BAD_REQUEST, "unexpected fields for delete action".to_string()));
            }
            let removed = delete_kitchen_exhaust_hood_inner(state, role, id)?;
            Ok(json!({ "deleted": removed }))
        }
        _ => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{action}'"))),
    }
}

pub fn mcp_manage_grease_interceptor(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let mut obj = match args {
        Value::Object(m) => m,
        _ => return Err((StatusCode::BAD_REQUEST, "arguments must be a JSON object".to_string())),
    };
    let action = obj
        .remove("action")
        .and_then(|v| v.as_str().map(str::to_string))
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "action is required".to_string()))?;
    match action.as_str() {
        "list" => {
            if !obj.is_empty() {
                return Err((StatusCode::BAD_REQUEST, "unexpected fields for list action".to_string()));
            }
            let items = list_grease_interceptors_inner(state)?;
            Ok(json!({ "items": items, "count": items.len() }))
        }
        "create" => {
            let req: CreateGreaseInterceptorRequest =
                serde_json::from_value(Value::Object(obj)).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid create args: {e}")))?;
            let rec = create_grease_interceptor_inner(state, role, req)?;
            serde_json::to_value(rec).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        }
        "delete" => {
            let id = parse_mcp_id(&obj)?;
            if obj.len() != 1 {
                return Err((StatusCode::BAD_REQUEST, "unexpected fields for delete action".to_string()));
            }
            let removed = delete_grease_interceptor_inner(state, role, id)?;
            Ok(json!({ "deleted": removed }))
        }
        _ => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{action}'"))),
    }
}

pub fn mcp_manage_kitchen_fire_suppression(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let mut obj = match args {
        Value::Object(m) => m,
        _ => return Err((StatusCode::BAD_REQUEST, "arguments must be a JSON object".to_string())),
    };
    let action = obj
        .remove("action")
        .and_then(|v| v.as_str().map(str::to_string))
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "action is required".to_string()))?;
    match action.as_str() {
        "list" => {
            if !obj.is_empty() {
                return Err((StatusCode::BAD_REQUEST, "unexpected fields for list action".to_string()));
            }
            let items = list_kitchen_fire_suppression_inner(state)?;
            Ok(json!({ "items": items, "count": items.len() }))
        }
        "create" => {
            let req: CreateKitchenFireSuppressionRequest =
                serde_json::from_value(Value::Object(obj)).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid create args: {e}")))?;
            let rec = create_kitchen_fire_suppression_inner(state, role, req)?;
            serde_json::to_value(rec).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        }
        "delete" => {
            let id = parse_mcp_id(&obj)?;
            if obj.len() != 1 {
                return Err((StatusCode::BAD_REQUEST, "unexpected fields for delete action".to_string()));
            }
            let removed = delete_kitchen_fire_suppression_inner(state, role, id)?;
            Ok(json!({ "deleted": removed }))
        }
        _ => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{action}'"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phase111_unit_nan_inf_sweep_darcy_altshul_and_physics() {
        // 3-regime Darcy-Weisbach checks
        assert!((darcy_friction_factor(1000.0, 1e-4) - 0.064).abs() < 1e-9);
        let f_trans = darcy_friction_factor(3000.0, 1e-4);
        assert!(f_trans > 0.02 && f_trans < 0.06);
        let f_turb = darcy_friction_factor(100_000.0, 1e-4);
        assert!(f_turb > 0.015 && f_turb < 0.025);

        // Altshul-Tsal duct friction check
        let f_duct = altshul_tsal_friction(250_000.0, 0.00026);
        assert!(f_duct > 0.015 && f_duct < 0.025);

        // Name boundary checks (1..=120)
        assert!(validate_name("").is_err());
        assert!(validate_name(&"k".repeat(120)).is_ok());
        assert!(validate_name(&"k".repeat(121)).is_err());
        assert!(validate_name("bad\tname").is_err());

        // Non-finite sweep across all 23 float fields (11 KH + 7 GI + 5 KF)
        let base_kh = CreateKitchenExhaustHoodRequest {
            name: "KH".to_string(),
            hood_type: KitchenHoodType::WallCanopyTypeI,
            duty_class: CookingDutyClass::Heavy,
            hood_length_m: 3.6,
            hood_width_m: 1.35,
            hood_overhang_mm: 200.0,
            exhaust_airflow_l_s: 2600.0,
            makeup_air_l_s: 2210.0,
            duct_width_mm: 650.0,
            duct_height_mm: 500.0,
            duct_length_m: 24.0,
            fitting_loss_coeff_sum: 4.2,
            filter_pressure_drop_pa: 140.0,
            fan_efficiency: 0.68,
            locked: false,
        };
        assert!(compute_kitchen_exhaust_hood(1, &base_kh).unwrap().ashrae_154_nfpa_96_compliant);
        let kh_setters: [fn(&mut CreateKitchenExhaustHoodRequest, f64); 11] = [
            |r, v| r.hood_length_m = v,
            |r, v| r.hood_width_m = v,
            |r, v| r.hood_overhang_mm = v,
            |r, v| r.exhaust_airflow_l_s = v,
            |r, v| r.makeup_air_l_s = v,
            |r, v| r.duct_width_mm = v,
            |r, v| r.duct_height_mm = v,
            |r, v| r.duct_length_m = v,
            |r, v| r.fitting_loss_coeff_sum = v,
            |r, v| r.filter_pressure_drop_pa = v,
            |r, v| r.fan_efficiency = v,
        ];
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            for set in kh_setters {
                let mut r = base_kh.clone();
                set(&mut r, bad);
                assert!(compute_kitchen_exhaust_hood(1, &r).is_err());
            }
        }

        let base_gi = CreateGreaseInterceptorRequest {
            name: "GI".to_string(),
            interceptor_type: InterceptorType::GravityExteriorTank,
            facility_class: KitchenFacilityClass::FullServiceRestaurant,
            fixture_unit_dfu: 28,
            peak_influent_flow_l_s: 3.2,
            interceptor_liquid_vol_l: 7500.0,
            rated_flow_capacity_l_s: 4.5,
            fog_storage_capacity_kg: 500.0,
            daily_meals_served: 400,
            pumpout_interval_days: 30,
            influent_temp_c: 48.0,
            drain_pipe_dn_mm: 75.0,
            drain_pipe_length_m: 22.0,
            locked: false,
        };
        assert!(compute_grease_interceptor(1, &base_gi).unwrap().ipc_pdi_g101_compliant);
        let gi_setters: [fn(&mut CreateGreaseInterceptorRequest, f64); 7] = [
            |r, v| r.peak_influent_flow_l_s = v,
            |r, v| r.interceptor_liquid_vol_l = v,
            |r, v| r.rated_flow_capacity_l_s = v,
            |r, v| r.fog_storage_capacity_kg = v,
            |r, v| r.influent_temp_c = v,
            |r, v| r.drain_pipe_dn_mm = v,
            |r, v| r.drain_pipe_length_m = v,
        ];
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            for set in gi_setters {
                let mut r = base_gi.clone();
                set(&mut r, bad);
                assert!(compute_grease_interceptor(1, &r).is_err());
            }
        }

        let base_kf = CreateKitchenFireSuppressionRequest {
            name: "KF".to_string(),
            agent: SuppressionAgent::PotassiumCarbonateWetChem,
            hazard_class: ApplianceHazardClass::DeepFatFryerLine,
            hood_length_m: 3.6,
            protected_appliances_count: 6,
            duct_exhaust_collars_count: 2,
            installed_flow_points: 30,
            installed_agent_volume_l: 105.0,
            discharge_duration_s: 45.0,
            fuel_electric_shunt_interlock: true,
            manual_pull_distance_m: 5.5,
            class_k_extinguisher_distance_m: 6.5,
            locked: false,
        };
        assert!(compute_kitchen_fire_suppression(1, &base_kf).unwrap().nfpa_96_ul300_compliant);
        let kf_setters: [fn(&mut CreateKitchenFireSuppressionRequest, f64); 5] = [
            |r, v| r.hood_length_m = v,
            |r, v| r.installed_agent_volume_l = v,
            |r, v| r.discharge_duration_s = v,
            |r, v| r.manual_pull_distance_m = v,
            |r, v| r.class_k_extinguisher_distance_m = v,
        ];
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            for set in kf_setters {
                let mut r = base_kf.clone();
                set(&mut r, bad);
                assert!(compute_kitchen_fire_suppression(1, &r).is_err());
            }
        }
    }
}
