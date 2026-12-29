//! Phase 108: Vertical Farming, Controlled-Environment Agriculture (CEA) & Greenhouse Systems Suite
//! (324 -> 327 MCP tools):
//! - VF #325: `revcraft_manage_vertical_farm_grow_rack` (`/api/studio/controlled-agriculture/grow-racks`)
//!   ASABE S640 / ASHRAE 2023 Applications Ch. 24 multi-tier LED lighting, DLI, DLC V3.0 PPE,
//!   Tetens leaf-to-air VPD, Magnus-Tetens dew-point margin, and sensible/latent canopy heat rejection.
//! - GH #326: `revcraft_manage_greenhouse_envelope_hvac` (`/api/studio/controlled-agriculture/greenhouse-envelopes`)
//!   NGMA / ASABE EP406.4 greenhouse glazing thermal envelope, winter conduction + infiltration heating,
//!   summer solar heat gain, evaporative pad-and-fan discharge temperature, and ventilation ΔT.
//! - HF #327: `revcraft_manage_hydroponic_fertigation_loop` (`/api/studio/controlled-agriculture/fertigation-loops`)
//!   Recirculating hydroponic fertigation piping (Tanaka water density, Vogel viscosity, 3-regime Darcy-Weisbach),
//!   EPA UV-C 254 nm pathogen dosing, and Benson-Krause (1984) dissolved oxygen saturation screening.

use std::f64::consts::PI;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use revcraft_cloud_workshare::Role;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{StudioCommand, StudioState, require_studio_role};

const MAX_RECORDS: usize = 512;
const AIR_DENSITY_KG_M3: f64 = 1.20;
const AIR_CP_J_KG_K: f64 = 1006.0;
const CROP_SENSIBLE_SOLAR_FRACTION: f64 = 0.50;
const PVC_ROUGHNESS_M: f64 = 1.5e-6; // 0.0015 mm smooth PVC/HDPE pipe

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

fn round4(v: f64) -> f64 {
    (v * 10000.0).round() / 10000.0
}

fn check_name(name: &str) -> Result<String, (StatusCode, String)> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.len() > 120 {
        return Err((StatusCode::BAD_REQUEST, "name must be 1..=120 non-whitespace characters".to_string()));
    }
    Ok(trimmed.to_string())
}

fn check_finite_range(field: &str, v: f64, lo: f64, hi: f64) -> Result<(), (StatusCode, String)> {
    if !v.is_finite() || v < lo || v > hi {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must be finite and within {lo}..={hi}")));
    }
    Ok(())
}

/// Tetens saturation vapor pressure of water (kPa) for temperature `temp_c` (°C).
fn tetens_es_kpa(temp_c: f64) -> f64 {
    0.61078 * ((17.27 * temp_c) / (temp_c + 237.3)).exp()
}

/// Magnus-Tetens dew point temperature (°C) from dry-bulb `temp_c` (°C) and relative humidity `rh_pct` (%).
fn magnus_dew_point_c(temp_c: f64, rh_pct: f64) -> f64 {
    let gamma = (rh_pct / 100.0).ln() + (17.27 * temp_c) / (237.3 + temp_c);
    (237.3 * gamma) / (17.27 - gamma)
}

/// Tanaka et al. (2001) CIPM air-free liquid water density (kg/m³) at 1 atm.
fn water_density_kg_m3(temp_c: f64) -> f64 {
    let dt = temp_c - 3.983035;
    999.974950 * (1.0 - (dt * dt * (temp_c + 301.797)) / (522_528.9 * (temp_c + 69.34881)))
}

/// Vogel equation for liquid water dynamic viscosity (Pa·s) across 0..=100 °C.
fn water_viscosity_pa_s(temp_c: f64) -> f64 {
    2.414e-5 * 10.0_f64.powf(247.8 / (temp_c + 133.15))
}

/// Benson & Krause (1984) freshwater dissolved oxygen saturation at 1 atm (mg/L).
fn benson_krause_do_sat_mg_l(temp_c: f64) -> f64 {
    let t_k = temp_c + 273.15;
    let ln_c =
        -139.34411 + 1.575701e5 / t_k - 6.642308e7 / (t_k * t_k) + 1.243800e10 / (t_k * t_k * t_k) - 8.621949e11 / (t_k * t_k * t_k * t_k);
    ln_c.exp()
}

/// Smooth 3-regime Darcy-Weisbach friction factor continuous at Re=2300 and Re=4000.
fn darcy_friction_3_regime(re: f64, rel_rough: f64) -> f64 {
    let re_safe = re.max(1.0);
    if re_safe <= 2300.0 {
        64.0 / re_safe
    } else if re_safe >= 4000.0 {
        let denom = (rel_rough / 3.7 + 5.74 / re_safe.powf(0.9)).log10();
        0.25 / (denom * denom)
    } else {
        let f_lam = 64.0 / 2300.0;
        let d_turb = (rel_rough / 3.7 + 5.74 / 4000.0_f64.powf(0.9)).log10();
        let f_turb = 0.25 / (d_turb * d_turb);
        let t = (re_safe - 2300.0) / (4000.0 - 2300.0);
        f_lam + t * (f_turb - f_lam)
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct EmptyListArgs {}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct DeleteByIdArgs {
    id: u32,
}

// ============================================================================
// Tool 1: VF #325 — Vertical Farm Multi-Tier Grow Rack (ASABE S640 / ASHRAE)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateVerticalFarmGrowRackRequest {
    pub name: String,
    pub crop_profile: String,
    pub rack_length_m: f64,
    pub rack_width_m: f64,
    pub tier_count: u32,
    pub ppfd_umol_m2_s: f64,
    pub photoperiod_h_day: f64,
    pub led_efficacy_umol_j: f64,
    pub air_temp_c: f64,
    pub air_rh_pct: f64,
    pub leaf_temp_offset_c: f64,
    pub transpiration_fraction: f64,
    #[serde(default)]
    pub locked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct VerticalFarmGrowRackRecord {
    pub id: u32,
    pub name: String,
    pub crop_profile: String,
    pub rack_length_m: f64,
    pub rack_width_m: f64,
    pub tier_count: u32,
    pub ppfd_umol_m2_s: f64,
    pub photoperiod_h_day: f64,
    pub led_efficacy_umol_j: f64,
    pub air_temp_c: f64,
    pub air_rh_pct: f64,
    pub leaf_temp_offset_c: f64,
    pub transpiration_fraction: f64,
    pub canopy_area_m2: f64,
    pub dli_mol_m2_day: f64,
    pub lighting_power_kw: f64,
    pub sensible_heat_kw: f64,
    pub latent_heat_kw: f64,
    pub leaf_temp_c: f64,
    pub dew_point_c: f64,
    pub dew_point_margin_c: f64,
    pub leaf_vpd_kpa: f64,
    pub asabe_cea_compliant: bool,
    pub locked: bool,
}

fn compute_vertical_farm_grow_rack(req: &CreateVerticalFarmGrowRackRequest) -> Result<VerticalFarmGrowRackRecord, (StatusCode, String)> {
    let name = check_name(&req.name)?;
    let (dli_range, vpd_range) = match req.crop_profile.as_str() {
        "leafy_greens" => (12.0..=20.0, 0.60..=1.20),
        "fruiting_vine" => (20.0..=35.0, 0.80..=1.50),
        "microgreens" => (8.0..=16.0, 0.50..=1.00),
        "propagation_nursery" => (6.0..=14.0, 0.40..=0.80),
        _ => {
            return Err((
                StatusCode::BAD_REQUEST,
                "crop_profile must be leafy_greens, fruiting_vine, microgreens, or propagation_nursery".to_string(),
            ));
        }
    };
    check_finite_range("rack_length_m", req.rack_length_m, 1.0, 50.0)?;
    check_finite_range("rack_width_m", req.rack_width_m, 0.5, 4.0)?;
    if req.tier_count == 0 || req.tier_count > 20 {
        return Err((StatusCode::BAD_REQUEST, "tier_count must be within 1..=20".to_string()));
    }
    check_finite_range("ppfd_umol_m2_s", req.ppfd_umol_m2_s, 50.0, 1500.0)?;
    check_finite_range("photoperiod_h_day", req.photoperiod_h_day, 4.0, 24.0)?;
    check_finite_range("led_efficacy_umol_j", req.led_efficacy_umol_j, 1.5, 4.5)?;
    check_finite_range("air_temp_c", req.air_temp_c, 10.0, 35.0)?;
    check_finite_range("air_rh_pct", req.air_rh_pct, 25.0, 95.0)?;
    check_finite_range("leaf_temp_offset_c", req.leaf_temp_offset_c, -4.0, 4.0)?;
    check_finite_range("transpiration_fraction", req.transpiration_fraction, 0.10, 0.80)?;

    let canopy_area_m2 = req.rack_length_m * req.rack_width_m * f64::from(req.tier_count);
    let dli = req.ppfd_umol_m2_s * req.photoperiod_h_day * 3600.0 / 1_000_000.0;
    let lighting_kw = (req.ppfd_umol_m2_s * canopy_area_m2) / (req.led_efficacy_umol_j * 1000.0);
    let latent_kw = lighting_kw * req.transpiration_fraction;
    let sensible_kw = lighting_kw * (1.0 - req.transpiration_fraction);

    let leaf_temp_c = req.air_temp_c + req.leaf_temp_offset_c;
    let es_leaf = tetens_es_kpa(leaf_temp_c);
    let ea_air = tetens_es_kpa(req.air_temp_c) * (req.air_rh_pct / 100.0);
    let leaf_vpd_kpa = (es_leaf - ea_air).max(0.0);
    let dew_point_c = magnus_dew_point_c(req.air_temp_c, req.air_rh_pct);
    let dew_point_margin_c = leaf_temp_c - dew_point_c;

    let compliant =
        dli_range.contains(&dli) && vpd_range.contains(&leaf_vpd_kpa) && req.led_efficacy_umol_j >= 2.60 && dew_point_margin_c >= 2.0;

    Ok(VerticalFarmGrowRackRecord {
        id: 0,
        name,
        crop_profile: req.crop_profile.clone(),
        rack_length_m: req.rack_length_m,
        rack_width_m: req.rack_width_m,
        tier_count: req.tier_count,
        ppfd_umol_m2_s: req.ppfd_umol_m2_s,
        photoperiod_h_day: req.photoperiod_h_day,
        led_efficacy_umol_j: req.led_efficacy_umol_j,
        air_temp_c: req.air_temp_c,
        air_rh_pct: req.air_rh_pct,
        leaf_temp_offset_c: req.leaf_temp_offset_c,
        transpiration_fraction: req.transpiration_fraction,
        canopy_area_m2: round2(canopy_area_m2),
        dli_mol_m2_day: round2(dli),
        lighting_power_kw: round2(lighting_kw),
        sensible_heat_kw: round2(sensible_kw),
        latent_heat_kw: round2(latent_kw),
        leaf_temp_c: round2(leaf_temp_c),
        dew_point_c: round2(dew_point_c),
        dew_point_margin_c: round2(dew_point_margin_c),
        leaf_vpd_kpa: round3(leaf_vpd_kpa),
        asabe_cea_compliant: compliant,
        locked: req.locked,
    })
}

pub(crate) fn list_vertical_farm_grow_racks_inner(state: &StudioState) -> Result<Vec<VerticalFarmGrowRackRecord>, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    Ok(cat.vertical_farm_grow_racks.clone())
}

pub(crate) fn create_vertical_farm_grow_rack_inner(
    state: &StudioState,
    req: CreateVerticalFarmGrowRackRequest,
) -> Result<VerticalFarmGrowRackRecord, (StatusCode, String)> {
    let mut rec = compute_vertical_farm_grow_rack(&req)?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    if cat.vertical_farm_grow_racks.len() >= MAX_RECORDS {
        return Err((StatusCode::BAD_REQUEST, format!("vertical farm grow rack limit ({MAX_RECORDS}) reached")));
    }
    let next_id = cat
        .next_vertical_farm_grow_rack_id
        .checked_add(1)
        .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "grow rack ID overflow".to_string()))?;
    let before = cat.vertical_farm_grow_racks.clone();
    rec.id = cat.next_vertical_farm_grow_rack_id;
    cat.next_vertical_farm_grow_rack_id = next_id;
    cat.vertical_farm_grow_racks.push(rec.clone());
    let after = cat.vertical_farm_grow_racks.clone();
    hist.push_undo(StudioCommand::VerticalFarmGrowRacksMutated { before, after });
    Ok(rec)
}

pub(crate) fn delete_vertical_farm_grow_rack_inner(
    state: &StudioState,
    id: u32,
) -> Result<VerticalFarmGrowRackRecord, (StatusCode, String)> {
    if id == 0 {
        return Err((StatusCode::BAD_REQUEST, "id must be >= 1".to_string()));
    }
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let pos = cat
        .vertical_farm_grow_racks
        .iter()
        .position(|r| r.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("vertical farm grow rack {id} not found")))?;
    if cat.vertical_farm_grow_racks[pos].locked {
        return Err((StatusCode::CONFLICT, format!("vertical farm grow rack {id} is locked")));
    }
    let before = cat.vertical_farm_grow_racks.clone();
    let removed = cat.vertical_farm_grow_racks.remove(pos);
    let after = cat.vertical_farm_grow_racks.clone();
    hist.push_undo(StudioCommand::VerticalFarmGrowRacksMutated { before, after });
    Ok(removed)
}

pub(crate) async fn api_list_vertical_farm_grow_racks(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Vec<VerticalFarmGrowRackRecord>>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(list_vertical_farm_grow_racks_inner(&state)?))
}

pub(crate) async fn api_create_vertical_farm_grow_rack(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateVerticalFarmGrowRackRequest>,
) -> Result<(StatusCode, Json<VerticalFarmGrowRackRecord>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let rec = create_vertical_farm_grow_rack_inner(&state, req)?;
    Ok((StatusCode::CREATED, Json(rec)))
}

pub(crate) async fn api_delete_vertical_farm_grow_rack(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let removed = delete_vertical_farm_grow_rack_inner(&state, id)?;
    Ok(Json(json!({ "deleted": removed })))
}

pub(crate) fn mcp_manage_vertical_farm_grow_rack(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let mut obj = args.as_object().cloned().ok_or_else(|| (StatusCode::BAD_REQUEST, "arguments must be an object".to_string()))?;
    let action = obj
        .remove("action")
        .and_then(|v| v.as_str().map(str::to_string))
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "missing action".to_string()))?;
    match action.as_str() {
        "list" => {
            let _: EmptyListArgs = serde_json::from_value(Value::Object(obj))
                .map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid list arguments: {e}")))?;
            let items = list_vertical_farm_grow_racks_inner(state)?;
            Ok(json!({ "grow_racks": items, "count": items.len() }))
        }
        "create" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "Editor role required to create".to_string()));
            }
            let req: CreateVerticalFarmGrowRackRequest = serde_json::from_value(Value::Object(obj))
                .map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid create arguments: {e}")))?;
            let rec = create_vertical_farm_grow_rack_inner(state, req)?;
            serde_json::to_value(rec).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("serialize error: {e}")))
        }
        "delete" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "Editor role required to delete".to_string()));
            }
            let del: DeleteByIdArgs = serde_json::from_value(Value::Object(obj))
                .map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid delete arguments: {e}")))?;
            let removed = delete_vertical_farm_grow_rack_inner(state, del.id)?;
            Ok(json!({ "deleted": removed }))
        }
        _ => Err((StatusCode::BAD_REQUEST, "action must be list, create, or delete".to_string())),
    }
}

// ============================================================================
// Tool 2: GH #326 — Greenhouse Glazing Thermal Envelope & Pad-and-Fan HVAC
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateGreenhouseEnvelopeHvacRequest {
    pub name: String,
    pub glazing_type: String,
    pub floor_area_m2: f64,
    pub glazing_surface_ratio: f64,
    pub mean_height_m: f64,
    pub u_value_w_m2_k: f64,
    pub solar_transmittance: f64,
    pub winter_indoor_temp_c: f64,
    pub winter_outdoor_temp_c: f64,
    pub infiltration_ach: f64,
    pub summer_outdoor_db_c: f64,
    pub summer_outdoor_wb_c: f64,
    pub peak_solar_irradiance_w_m2: f64,
    pub pad_efficiency: f64,
    pub ventilation_rate_m3_m2_s: f64,
    pub installed_heating_w_m2: f64,
    #[serde(default)]
    pub locked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct GreenhouseEnvelopeHvacRecord {
    pub id: u32,
    pub name: String,
    pub glazing_type: String,
    pub floor_area_m2: f64,
    pub glazing_surface_ratio: f64,
    pub mean_height_m: f64,
    pub u_value_w_m2_k: f64,
    pub solar_transmittance: f64,
    pub winter_indoor_temp_c: f64,
    pub winter_outdoor_temp_c: f64,
    pub infiltration_ach: f64,
    pub summer_outdoor_db_c: f64,
    pub summer_outdoor_wb_c: f64,
    pub peak_solar_irradiance_w_m2: f64,
    pub pad_efficiency: f64,
    pub ventilation_rate_m3_m2_s: f64,
    pub installed_heating_w_m2: f64,
    pub glazing_area_m2: f64,
    pub winter_heating_load_kw: f64,
    pub required_heating_w_m2: f64,
    pub sensible_solar_gain_w_m2: f64,
    pub pad_discharge_temp_c: f64,
    pub ventilation_temp_rise_c: f64,
    pub house_exhaust_temp_c: f64,
    pub total_airflow_m3_s: f64,
    pub asabe_ep406_compliant: bool,
    pub locked: bool,
}

fn compute_greenhouse_envelope_hvac(
    req: &CreateGreenhouseEnvelopeHvacRequest,
) -> Result<GreenhouseEnvelopeHvacRecord, (StatusCode, String)> {
    let name = check_name(&req.name)?;
    let max_u_value = match req.glazing_type.as_str() {
        "single_glass" => 6.2,
        "double_venlo_glass" => 3.4,
        "twinwall_polycarbonate" => 3.8,
        "etfe_cushion" => 3.0,
        _ => {
            return Err((
                StatusCode::BAD_REQUEST,
                "glazing_type must be single_glass, double_venlo_glass, twinwall_polycarbonate, or etfe_cushion".to_string(),
            ));
        }
    };
    check_finite_range("floor_area_m2", req.floor_area_m2, 100.0, 100_000.0)?;
    check_finite_range("glazing_surface_ratio", req.glazing_surface_ratio, 1.15, 2.20)?;
    check_finite_range("mean_height_m", req.mean_height_m, 2.5, 10.0)?;
    check_finite_range("u_value_w_m2_k", req.u_value_w_m2_k, 1.2, 7.5)?;
    check_finite_range("solar_transmittance", req.solar_transmittance, 0.40, 0.92)?;
    check_finite_range("winter_indoor_temp_c", req.winter_indoor_temp_c, 10.0, 28.0)?;
    check_finite_range("winter_outdoor_temp_c", req.winter_outdoor_temp_c, -35.0, 15.0)?;
    if req.winter_outdoor_temp_c >= req.winter_indoor_temp_c {
        return Err((StatusCode::BAD_REQUEST, "winter_outdoor_temp_c must be < winter_indoor_temp_c".to_string()));
    }
    check_finite_range("infiltration_ach", req.infiltration_ach, 0.2, 3.0)?;
    check_finite_range("summer_outdoor_db_c", req.summer_outdoor_db_c, 20.0, 48.0)?;
    check_finite_range("summer_outdoor_wb_c", req.summer_outdoor_wb_c, 10.0, 32.0)?;
    if req.summer_outdoor_wb_c > req.summer_outdoor_db_c {
        return Err((StatusCode::BAD_REQUEST, "summer_outdoor_wb_c must be <= summer_outdoor_db_c".to_string()));
    }
    check_finite_range("peak_solar_irradiance_w_m2", req.peak_solar_irradiance_w_m2, 200.0, 1200.0)?;
    check_finite_range("pad_efficiency", req.pad_efficiency, 0.50, 0.92)?;
    check_finite_range("ventilation_rate_m3_m2_s", req.ventilation_rate_m3_m2_s, 0.02, 0.20)?;
    check_finite_range("installed_heating_w_m2", req.installed_heating_w_m2, 20.0, 600.0)?;

    let glazing_area_m2 = req.floor_area_m2 * req.glazing_surface_ratio;
    let winter_dt_k = req.winter_indoor_temp_c - req.winter_outdoor_temp_c;
    let air_volume_m3 = req.floor_area_m2 * req.mean_height_m;
    let q_cond_w = req.u_value_w_m2_k * glazing_area_m2 * winter_dt_k;
    let q_inf_w = AIR_DENSITY_KG_M3 * AIR_CP_J_KG_K * (air_volume_m3 * req.infiltration_ach / 3600.0) * winter_dt_k;
    let q_total_w = q_cond_w + q_inf_w;
    let winter_heating_load_kw = q_total_w / 1000.0;
    let required_heating_w_m2 = q_total_w / req.floor_area_m2;

    let sensible_solar_w_m2 = req.solar_transmittance * req.peak_solar_irradiance_w_m2 * CROP_SENSIBLE_SOLAR_FRACTION;
    let pad_discharge_temp_c = req.summer_outdoor_db_c - req.pad_efficiency * (req.summer_outdoor_db_c - req.summer_outdoor_wb_c);
    let vent_dt_c = sensible_solar_w_m2 / (AIR_DENSITY_KG_M3 * AIR_CP_J_KG_K * req.ventilation_rate_m3_m2_s);
    let house_exhaust_temp_c = pad_discharge_temp_c + vent_dt_c;
    let total_airflow_m3_s = req.ventilation_rate_m3_m2_s * req.floor_area_m2;

    let compliant = req.u_value_w_m2_k <= max_u_value
        && req.installed_heating_w_m2 >= required_heating_w_m2
        && req.ventilation_rate_m3_m2_s >= 0.04
        && vent_dt_c <= 4.5
        && house_exhaust_temp_c <= 32.0;

    Ok(GreenhouseEnvelopeHvacRecord {
        id: 0,
        name,
        glazing_type: req.glazing_type.clone(),
        floor_area_m2: req.floor_area_m2,
        glazing_surface_ratio: req.glazing_surface_ratio,
        mean_height_m: req.mean_height_m,
        u_value_w_m2_k: req.u_value_w_m2_k,
        solar_transmittance: req.solar_transmittance,
        winter_indoor_temp_c: req.winter_indoor_temp_c,
        winter_outdoor_temp_c: req.winter_outdoor_temp_c,
        infiltration_ach: req.infiltration_ach,
        summer_outdoor_db_c: req.summer_outdoor_db_c,
        summer_outdoor_wb_c: req.summer_outdoor_wb_c,
        peak_solar_irradiance_w_m2: req.peak_solar_irradiance_w_m2,
        pad_efficiency: req.pad_efficiency,
        ventilation_rate_m3_m2_s: req.ventilation_rate_m3_m2_s,
        installed_heating_w_m2: req.installed_heating_w_m2,
        glazing_area_m2: round2(glazing_area_m2),
        winter_heating_load_kw: round2(winter_heating_load_kw),
        required_heating_w_m2: round2(required_heating_w_m2),
        sensible_solar_gain_w_m2: round2(sensible_solar_w_m2),
        pad_discharge_temp_c: round2(pad_discharge_temp_c),
        ventilation_temp_rise_c: round2(vent_dt_c),
        house_exhaust_temp_c: round2(house_exhaust_temp_c),
        total_airflow_m3_s: round2(total_airflow_m3_s),
        asabe_ep406_compliant: compliant,
        locked: req.locked,
    })
}

pub(crate) fn list_greenhouse_envelopes_inner(state: &StudioState) -> Result<Vec<GreenhouseEnvelopeHvacRecord>, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    Ok(cat.greenhouse_envelopes.clone())
}

pub(crate) fn create_greenhouse_envelope_inner(
    state: &StudioState,
    req: CreateGreenhouseEnvelopeHvacRequest,
) -> Result<GreenhouseEnvelopeHvacRecord, (StatusCode, String)> {
    let mut rec = compute_greenhouse_envelope_hvac(&req)?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    if cat.greenhouse_envelopes.len() >= MAX_RECORDS {
        return Err((StatusCode::BAD_REQUEST, format!("greenhouse envelope limit ({MAX_RECORDS}) reached")));
    }
    let next_id = cat
        .next_greenhouse_envelope_id
        .checked_add(1)
        .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "greenhouse envelope ID overflow".to_string()))?;
    let before = cat.greenhouse_envelopes.clone();
    rec.id = cat.next_greenhouse_envelope_id;
    cat.next_greenhouse_envelope_id = next_id;
    cat.greenhouse_envelopes.push(rec.clone());
    let after = cat.greenhouse_envelopes.clone();
    hist.push_undo(StudioCommand::GreenhouseEnvelopesMutated { before, after });
    Ok(rec)
}

pub(crate) fn delete_greenhouse_envelope_inner(state: &StudioState, id: u32) -> Result<GreenhouseEnvelopeHvacRecord, (StatusCode, String)> {
    if id == 0 {
        return Err((StatusCode::BAD_REQUEST, "id must be >= 1".to_string()));
    }
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let pos = cat
        .greenhouse_envelopes
        .iter()
        .position(|r| r.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("greenhouse envelope {id} not found")))?;
    if cat.greenhouse_envelopes[pos].locked {
        return Err((StatusCode::CONFLICT, format!("greenhouse envelope {id} is locked")));
    }
    let before = cat.greenhouse_envelopes.clone();
    let removed = cat.greenhouse_envelopes.remove(pos);
    let after = cat.greenhouse_envelopes.clone();
    hist.push_undo(StudioCommand::GreenhouseEnvelopesMutated { before, after });
    Ok(removed)
}

pub(crate) async fn api_list_greenhouse_envelopes(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Vec<GreenhouseEnvelopeHvacRecord>>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(list_greenhouse_envelopes_inner(&state)?))
}

pub(crate) async fn api_create_greenhouse_envelope(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateGreenhouseEnvelopeHvacRequest>,
) -> Result<(StatusCode, Json<GreenhouseEnvelopeHvacRecord>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let rec = create_greenhouse_envelope_inner(&state, req)?;
    Ok((StatusCode::CREATED, Json(rec)))
}

pub(crate) async fn api_delete_greenhouse_envelope(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let removed = delete_greenhouse_envelope_inner(&state, id)?;
    Ok(Json(json!({ "deleted": removed })))
}

pub(crate) fn mcp_manage_greenhouse_envelope_hvac(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let mut obj = args.as_object().cloned().ok_or_else(|| (StatusCode::BAD_REQUEST, "arguments must be an object".to_string()))?;
    let action = obj
        .remove("action")
        .and_then(|v| v.as_str().map(str::to_string))
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "missing action".to_string()))?;
    match action.as_str() {
        "list" => {
            let _: EmptyListArgs = serde_json::from_value(Value::Object(obj))
                .map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid list arguments: {e}")))?;
            let items = list_greenhouse_envelopes_inner(state)?;
            Ok(json!({ "greenhouse_envelopes": items, "count": items.len() }))
        }
        "create" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "Editor role required to create".to_string()));
            }
            let req: CreateGreenhouseEnvelopeHvacRequest = serde_json::from_value(Value::Object(obj))
                .map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid create arguments: {e}")))?;
            let rec = create_greenhouse_envelope_inner(state, req)?;
            serde_json::to_value(rec).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("serialize error: {e}")))
        }
        "delete" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "Editor role required to delete".to_string()));
            }
            let del: DeleteByIdArgs = serde_json::from_value(Value::Object(obj))
                .map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid delete arguments: {e}")))?;
            let removed = delete_greenhouse_envelope_inner(state, del.id)?;
            Ok(json!({ "deleted": removed }))
        }
        _ => Err((StatusCode::BAD_REQUEST, "action must be list, create, or delete".to_string())),
    }
}

// ============================================================================
// Tool 3: HF #327 — Hydroponic Recirculating Fertigation, UV-C & DO Loop
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateHydroponicFertigationLoopRequest {
    pub name: String,
    pub hydroponic_system: String,
    pub flow_rate_m3_h: f64,
    pub sump_volume_m3: f64,
    pub pipe_dn_mm: f64,
    pub pipe_length_m: f64,
    pub water_temp_c: f64,
    pub nutrient_ec_ms_cm: f64,
    pub nutrient_ph: f64,
    pub uv_intensity_mw_cm2: f64,
    pub uv_residence_time_s: f64,
    pub delivered_do_mg_l: f64,
    #[serde(default)]
    pub locked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HydroponicFertigationLoopRecord {
    pub id: u32,
    pub name: String,
    pub hydroponic_system: String,
    pub flow_rate_m3_h: f64,
    pub sump_volume_m3: f64,
    pub pipe_dn_mm: f64,
    pub pipe_length_m: f64,
    pub water_temp_c: f64,
    pub nutrient_ec_ms_cm: f64,
    pub nutrient_ph: f64,
    pub uv_intensity_mw_cm2: f64,
    pub uv_residence_time_s: f64,
    pub delivered_do_mg_l: f64,
    pub velocity_m_s: f64,
    pub reynolds_number: f64,
    pub darcy_friction_factor: f64,
    pub pressure_drop_kpa: f64,
    pub turnover_rate_per_h: f64,
    pub uv_dose_mj_cm2: f64,
    pub do_saturation_mg_l: f64,
    pub do_saturation_pct: f64,
    pub fertigation_compliant: bool,
    pub locked: bool,
}

fn compute_hydroponic_fertigation_loop(
    req: &CreateHydroponicFertigationLoopRequest,
) -> Result<HydroponicFertigationLoopRecord, (StatusCode, String)> {
    let name = check_name(&req.name)?;
    let (min_uv_dose, min_turnover) = match req.hydroponic_system.as_str() {
        "nft_channel" => (100.0, 2.0),
        "deep_water_culture" => (250.0, 1.0),
        "ebb_and_flow_bench" => (100.0, 2.0),
        "aeroponic_mist" => (250.0, 4.0),
        _ => {
            return Err((
                StatusCode::BAD_REQUEST,
                "hydroponic_system must be nft_channel, deep_water_culture, ebb_and_flow_bench, or aeroponic_mist".to_string(),
            ));
        }
    };
    check_finite_range("flow_rate_m3_h", req.flow_rate_m3_h, 0.5, 200.0)?;
    check_finite_range("sump_volume_m3", req.sump_volume_m3, 0.2, 200.0)?;
    check_finite_range("pipe_dn_mm", req.pipe_dn_mm, 20.0, 200.0)?;
    check_finite_range("pipe_length_m", req.pipe_length_m, 5.0, 500.0)?;
    check_finite_range("water_temp_c", req.water_temp_c, 10.0, 30.0)?;
    check_finite_range("nutrient_ec_ms_cm", req.nutrient_ec_ms_cm, 0.4, 5.0)?;
    check_finite_range("nutrient_ph", req.nutrient_ph, 4.5, 7.5)?;
    check_finite_range("uv_intensity_mw_cm2", req.uv_intensity_mw_cm2, 5.0, 150.0)?;
    check_finite_range("uv_residence_time_s", req.uv_residence_time_s, 1.0, 30.0)?;
    check_finite_range("delivered_do_mg_l", req.delivered_do_mg_l, 2.0, 15.0)?;

    let rho = water_density_kg_m3(req.water_temp_c);
    let mu = water_viscosity_pa_s(req.water_temp_c);
    let q_m3_s = req.flow_rate_m3_h / 3600.0;
    let d_m = req.pipe_dn_mm / 1000.0;
    let area_m2 = PI * d_m * d_m / 4.0;
    let velocity_m_s = q_m3_s / area_m2;
    let re = rho * velocity_m_s * d_m / mu;
    let rel_rough = PVC_ROUGHNESS_M / d_m;
    let f = darcy_friction_3_regime(re, rel_rough);
    let dp_kpa = (f * (req.pipe_length_m / d_m) * 0.5 * rho * velocity_m_s * velocity_m_s) / 1000.0;
    let turnover_rate_per_h = req.flow_rate_m3_h / req.sump_volume_m3;
    let uv_dose = req.uv_intensity_mw_cm2 * req.uv_residence_time_s;
    let do_sat = benson_krause_do_sat_mg_l(req.water_temp_c);
    let do_sat_pct = (req.delivered_do_mg_l / do_sat) * 100.0;

    let compliant = velocity_m_s <= 2.0
        && uv_dose >= min_uv_dose
        && req.delivered_do_mg_l >= 6.0
        && do_sat_pct >= 75.0
        && req.water_temp_c <= 22.0
        && (5.5..=6.5).contains(&req.nutrient_ph)
        && (0.8..=3.5).contains(&req.nutrient_ec_ms_cm)
        && turnover_rate_per_h >= min_turnover;

    Ok(HydroponicFertigationLoopRecord {
        id: 0,
        name,
        hydroponic_system: req.hydroponic_system.clone(),
        flow_rate_m3_h: req.flow_rate_m3_h,
        sump_volume_m3: req.sump_volume_m3,
        pipe_dn_mm: req.pipe_dn_mm,
        pipe_length_m: req.pipe_length_m,
        water_temp_c: req.water_temp_c,
        nutrient_ec_ms_cm: req.nutrient_ec_ms_cm,
        nutrient_ph: req.nutrient_ph,
        uv_intensity_mw_cm2: req.uv_intensity_mw_cm2,
        uv_residence_time_s: req.uv_residence_time_s,
        delivered_do_mg_l: req.delivered_do_mg_l,
        velocity_m_s: round4(velocity_m_s),
        reynolds_number: round2(re),
        darcy_friction_factor: round4(f),
        pressure_drop_kpa: round2(dp_kpa),
        turnover_rate_per_h: round2(turnover_rate_per_h),
        uv_dose_mj_cm2: round2(uv_dose),
        do_saturation_mg_l: round2(do_sat),
        do_saturation_pct: round2(do_sat_pct),
        fertigation_compliant: compliant,
        locked: req.locked,
    })
}

pub(crate) fn list_hydroponic_fertigation_loops_inner(
    state: &StudioState,
) -> Result<Vec<HydroponicFertigationLoopRecord>, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    Ok(cat.hydroponic_fertigation_loops.clone())
}

pub(crate) fn create_hydroponic_fertigation_loop_inner(
    state: &StudioState,
    req: CreateHydroponicFertigationLoopRequest,
) -> Result<HydroponicFertigationLoopRecord, (StatusCode, String)> {
    let mut rec = compute_hydroponic_fertigation_loop(&req)?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    if cat.hydroponic_fertigation_loops.len() >= MAX_RECORDS {
        return Err((StatusCode::BAD_REQUEST, format!("hydroponic fertigation loop limit ({MAX_RECORDS}) reached")));
    }
    let next_id = cat
        .next_hydroponic_fertigation_loop_id
        .checked_add(1)
        .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "fertigation loop ID overflow".to_string()))?;
    let before = cat.hydroponic_fertigation_loops.clone();
    rec.id = cat.next_hydroponic_fertigation_loop_id;
    cat.next_hydroponic_fertigation_loop_id = next_id;
    cat.hydroponic_fertigation_loops.push(rec.clone());
    let after = cat.hydroponic_fertigation_loops.clone();
    hist.push_undo(StudioCommand::HydroponicFertigationLoopsMutated { before, after });
    Ok(rec)
}

pub(crate) fn delete_hydroponic_fertigation_loop_inner(
    state: &StudioState,
    id: u32,
) -> Result<HydroponicFertigationLoopRecord, (StatusCode, String)> {
    if id == 0 {
        return Err((StatusCode::BAD_REQUEST, "id must be >= 1".to_string()));
    }
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let pos = cat
        .hydroponic_fertigation_loops
        .iter()
        .position(|r| r.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("hydroponic fertigation loop {id} not found")))?;
    if cat.hydroponic_fertigation_loops[pos].locked {
        return Err((StatusCode::CONFLICT, format!("hydroponic fertigation loop {id} is locked")));
    }
    let before = cat.hydroponic_fertigation_loops.clone();
    let removed = cat.hydroponic_fertigation_loops.remove(pos);
    let after = cat.hydroponic_fertigation_loops.clone();
    hist.push_undo(StudioCommand::HydroponicFertigationLoopsMutated { before, after });
    Ok(removed)
}

pub(crate) async fn api_list_hydroponic_fertigation_loops(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Vec<HydroponicFertigationLoopRecord>>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(list_hydroponic_fertigation_loops_inner(&state)?))
}

pub(crate) async fn api_create_hydroponic_fertigation_loop(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateHydroponicFertigationLoopRequest>,
) -> Result<(StatusCode, Json<HydroponicFertigationLoopRecord>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let rec = create_hydroponic_fertigation_loop_inner(&state, req)?;
    Ok((StatusCode::CREATED, Json(rec)))
}

pub(crate) async fn api_delete_hydroponic_fertigation_loop(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let removed = delete_hydroponic_fertigation_loop_inner(&state, id)?;
    Ok(Json(json!({ "deleted": removed })))
}

pub(crate) fn mcp_manage_hydroponic_fertigation_loop(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let mut obj = args.as_object().cloned().ok_or_else(|| (StatusCode::BAD_REQUEST, "arguments must be an object".to_string()))?;
    let action = obj
        .remove("action")
        .and_then(|v| v.as_str().map(str::to_string))
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "missing action".to_string()))?;
    match action.as_str() {
        "list" => {
            let _: EmptyListArgs = serde_json::from_value(Value::Object(obj))
                .map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid list arguments: {e}")))?;
            let items = list_hydroponic_fertigation_loops_inner(state)?;
            Ok(json!({ "fertigation_loops": items, "count": items.len() }))
        }
        "create" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "Editor role required to create".to_string()));
            }
            let req: CreateHydroponicFertigationLoopRequest = serde_json::from_value(Value::Object(obj))
                .map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid create arguments: {e}")))?;
            let rec = create_hydroponic_fertigation_loop_inner(state, req)?;
            serde_json::to_value(rec).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("serialize error: {e}")))
        }
        "delete" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "Editor role required to delete".to_string()));
            }
            let del: DeleteByIdArgs = serde_json::from_value(Value::Object(obj))
                .map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid delete arguments: {e}")))?;
            let removed = delete_hydroponic_fertigation_loop_inner(state, del.id)?;
            Ok(json!({ "deleted": removed }))
        }
        _ => Err((StatusCode::BAD_REQUEST, "action must be list, create, or delete".to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phase108_non_finite_and_physics_benchmarks() {
        let base_vf = CreateVerticalFarmGrowRackRequest {
            name: "VF-1".to_string(),
            crop_profile: "leafy_greens".to_string(),
            rack_length_m: 12.0,
            rack_width_m: 1.2,
            tier_count: 6,
            ppfd_umol_m2_s: 280.0,
            photoperiod_h_day: 16.0,
            led_efficacy_umol_j: 3.1,
            air_temp_c: 22.0,
            air_rh_pct: 65.0,
            leaf_temp_offset_c: -0.5,
            transpiration_fraction: 0.45,
            locked: false,
        };
        assert!(compute_vertical_farm_grow_rack(&base_vf).expect("vf").asabe_cea_compliant);

        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            for idx in 0..9 {
                let mut r = base_vf.clone();
                match idx {
                    0 => r.rack_length_m = bad,
                    1 => r.rack_width_m = bad,
                    2 => r.ppfd_umol_m2_s = bad,
                    3 => r.photoperiod_h_day = bad,
                    4 => r.led_efficacy_umol_j = bad,
                    5 => r.air_temp_c = bad,
                    6 => r.air_rh_pct = bad,
                    7 => r.leaf_temp_offset_c = bad,
                    _ => r.transpiration_fraction = bad,
                }
                assert!(compute_vertical_farm_grow_rack(&r).is_err());
            }
        }

        let base_gh = CreateGreenhouseEnvelopeHvacRequest {
            name: "GH-1".to_string(),
            glazing_type: "double_venlo_glass".to_string(),
            floor_area_m2: 5000.0,
            glazing_surface_ratio: 1.35,
            mean_height_m: 5.5,
            u_value_w_m2_k: 3.1,
            solar_transmittance: 0.72,
            winter_indoor_temp_c: 20.0,
            winter_outdoor_temp_c: -5.0,
            infiltration_ach: 0.6,
            summer_outdoor_db_c: 34.0,
            summer_outdoor_wb_c: 22.0,
            peak_solar_irradiance_w_m2: 800.0,
            pad_efficiency: 0.82,
            ventilation_rate_m3_m2_s: 0.08,
            installed_heating_w_m2: 160.0,
            locked: false,
        };
        assert!(compute_greenhouse_envelope_hvac(&base_gh).expect("gh").asabe_ep406_compliant);

        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            for idx in 0..14 {
                let mut r = base_gh.clone();
                match idx {
                    0 => r.floor_area_m2 = bad,
                    1 => r.glazing_surface_ratio = bad,
                    2 => r.mean_height_m = bad,
                    3 => r.u_value_w_m2_k = bad,
                    4 => r.solar_transmittance = bad,
                    5 => r.winter_indoor_temp_c = bad,
                    6 => r.winter_outdoor_temp_c = bad,
                    7 => r.infiltration_ach = bad,
                    8 => r.summer_outdoor_db_c = bad,
                    9 => r.summer_outdoor_wb_c = bad,
                    10 => r.peak_solar_irradiance_w_m2 = bad,
                    11 => r.pad_efficiency = bad,
                    12 => r.ventilation_rate_m3_m2_s = bad,
                    _ => r.installed_heating_w_m2 = bad,
                }
                assert!(compute_greenhouse_envelope_hvac(&r).is_err());
            }
        }

        let base_hf = CreateHydroponicFertigationLoopRequest {
            name: "HF-1".to_string(),
            hydroponic_system: "nft_channel".to_string(),
            flow_rate_m3_h: 12.0,
            sump_volume_m3: 4.0,
            pipe_dn_mm: 65.0,
            pipe_length_m: 120.0,
            water_temp_c: 19.0,
            nutrient_ec_ms_cm: 1.8,
            nutrient_ph: 5.9,
            uv_intensity_mw_cm2: 25.0,
            uv_residence_time_s: 6.0,
            delivered_do_mg_l: 8.0,
            locked: false,
        };
        assert!(compute_hydroponic_fertigation_loop(&base_hf).expect("hf").fertigation_compliant);

        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            for idx in 0..10 {
                let mut r = base_hf.clone();
                match idx {
                    0 => r.flow_rate_m3_h = bad,
                    1 => r.sump_volume_m3 = bad,
                    2 => r.pipe_dn_mm = bad,
                    3 => r.pipe_length_m = bad,
                    4 => r.water_temp_c = bad,
                    5 => r.nutrient_ec_ms_cm = bad,
                    6 => r.nutrient_ph = bad,
                    7 => r.uv_intensity_mw_cm2 = bad,
                    8 => r.uv_residence_time_s = bad,
                    _ => r.delivered_do_mg_l = bad,
                }
                assert!(compute_hydroponic_fertigation_loop(&r).is_err());
            }
        }

        // Two-sided Darcy continuity at Re=2300 and Re=4000
        assert!((darcy_friction_3_regime(2299.9, 1e-4) - darcy_friction_3_regime(2300.0, 1e-4)).abs() < 1e-4);
        assert!((darcy_friction_3_regime(2300.0, 1e-4) - darcy_friction_3_regime(2300.1, 1e-4)).abs() < 1e-4);
        assert!((darcy_friction_3_regime(3999.9, 1e-4) - darcy_friction_3_regime(4000.0, 1e-4)).abs() < 1e-4);
        assert!((darcy_friction_3_regime(4000.0, 1e-4) - darcy_friction_3_regime(4000.1, 1e-4)).abs() < 1e-4);

        // Benson-Krause O2 saturation benchmarks (APHA 4500-O)
        assert!((benson_krause_do_sat_mg_l(10.0) - 11.29).abs() < 0.03);
        assert!((benson_krause_do_sat_mg_l(20.0) - 9.09).abs() < 0.03);
        assert!((benson_krause_do_sat_mg_l(30.0) - 7.56).abs() < 0.03);

        // Tetens / dew-point consistency at 100% RH
        assert!((magnus_dew_point_c(22.0, 100.0) - 22.0).abs() < 1e-6);
    }
}
