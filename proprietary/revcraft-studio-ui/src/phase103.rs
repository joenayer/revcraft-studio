//! Phase 103: Cold-Chain, Industrial Refrigeration & Sanitary Food/Beverage Process Suite
//! (309 -> 312 MCP tools):
//! - AM #310: `revcraft_manage_ammonia_refrigeration_plant` (`/api/studio/cold-chain-food/ammonia-plants`)
//!   IIAR 2 / ASHRAE 15 industrial ammonia (R-717) & CO2 (R-744) refrigeration machine room sizing:
//!   Carnot & actual COP, compressor shaft power, condenser heat rejection, specific refrigerant charge
//!   ratio, room charge density, emergency mechanical exhaust flow (>= 30 ACH), detector alarm setpoint
//!   (<= 25 ppm NH3 per IIAR 2 §6.13.2.1; <= 5000 ppm CO2 per OSHA PEL/ASHRAE 15), relief discharge
//!   elevation (>= 4.57 m / 15 ft per IIAR 2 §15.5.1.1), and minimum industrial COP (>= 1.5).
//! - BF #311: `revcraft_manage_blast_freezer_envelope` (`/api/studio/cold-chain-food/blast-freezers`)
//!   ASHRAE Refrigeration Ch. 24 cold-storage & blast-freezer insulated envelope thermal analysis:
//!   PIR/PUR/XPS panel U-value (with 0.17 m^2*K/W interior+exterior surface film resistance),
//!   square-plan envelope transmission load, product sensible+latent freezing load (c_p1=3.5 kJ/kg*K,
//!   h_fg=240 kJ/kg, c_p2=1.8 kJ/kg*K), humid ambient air infiltration load (1.35 latent multiplier),
//!   deep-freeze (<= -18 C) vs. chilled envelope U-value/thickness compliance, sub-slab frost-heave
//!   heating (>= 15 W/m^2 when interior < 0 C), and infiltration control (<= 1.5 ACH).
//! - CP #312: `revcraft_manage_cip_sanitary_skid` (`/api/studio/cold-chain-food/cip-skids`)
//!   3-A Sanitary Standards / EHEDG Clean-In-Place (CIP) skid hydraulics & wash compliance:
//!   pipe cleaning velocity (>= 1.5 m/s in largest pipe ID), temperature-adjusted kinematic viscosity,
//!   Reynolds number (>= 10,000 turbulent), Blasius Darcy-Weisbach wall shear stress (>= 3.0 Pa),
//!   25% make-up heating duty, NaOH caustic wash window (65..=85 C, 1.0..=3.0% w/w), product-contact
//!   surface roughness (Ra <= 0.8 um), and spray-ball impingement pressure (1.5..=3.5 bar).

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use revcraft_cloud_workshare::Role;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::f64::consts::PI;

use crate::{StudioCommand, StudioState, require_studio_role, require_studio_role_with_member_role};

pub(crate) const MAX_PHASE103_RECORDS: usize = 512;
const SURFACE_FILM_R_M2K_W: f64 = 0.17;
const AIR_DENSITY_KG_M3: f64 = 1.25;
const AIR_CP_KJ_KGK: f64 = 1.005;
const INFILTRATION_LATENT_FACTOR: f64 = 1.35;
const PRODUCT_CP_ABOVE_KJ_KGK: f64 = 3.5;
const PRODUCT_LATENT_KJ_KG: f64 = 240.0;
const PRODUCT_CP_BELOW_KJ_KGK: f64 = 1.8;
const CAUSTIC_DENSITY_KG_M3: f64 = 1010.0;
const CAUSTIC_CP_KJ_KGK: f64 = 4.18;
const CIP_MAKEUP_FRACTION: f64 = 0.25;
const CIP_COLD_WATER_C: f64 = 15.0;

fn validate_name(raw: &str) -> Result<String, (StatusCode, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 120 || trimmed.chars().any(|c| c.is_control()) {
        return Err((StatusCode::BAD_REQUEST, "name must be 1..=120 non-control characters".to_string()));
    }
    Ok(trimmed.to_string())
}

fn validate_finite_range(val: f64, min: f64, max: f64, label: &str) -> Result<f64, (StatusCode, String)> {
    if !val.is_finite() || val < min || val > max {
        return Err((StatusCode::BAD_REQUEST, format!("{label} must be finite within {min}..={max}")));
    }
    Ok(val)
}

fn validate_id(id: u32, label: &str) -> Result<u32, (StatusCode, String)> {
    if id == 0 {
        return Err((StatusCode::BAD_REQUEST, format!("{label} id must be >= 1")));
    }
    Ok(id)
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

fn next_id<T>(items: &[T], get_id: impl Fn(&T) -> u32) -> Result<u32, (StatusCode, String)> {
    let max_id = items.iter().map(get_id).max().unwrap_or(0);
    max_id.checked_add(1).ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "record id overflow".to_string()))
}

fn require_editor(role: Role) -> Result<(), (StatusCode, String)> {
    if matches!(role, Role::Editor | Role::Admin) {
        Ok(())
    } else {
        Err((StatusCode::FORBIDDEN, "editor or admin role required".to_string()))
    }
}

fn err_resp(st: StatusCode, msg: String) -> (StatusCode, Json<Value>) {
    (st, Json(json!({ "error": msg })))
}

// ============================================================================
// AM #310: Industrial Ammonia / CO2 Refrigeration Plant (IIAR 2 / ASHRAE 15)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct AmmoniaRefrigerationPlantRecord {
    pub(crate) id: u32,
    pub(crate) name: String,
    pub(crate) refrigerant_type: String,
    pub(crate) cooling_capacity_kw: f64,
    pub(crate) evaporating_temp_c: f64,
    pub(crate) condensing_temp_c: f64,
    pub(crate) charge_kg: f64,
    pub(crate) machine_room_volume_m3: f64,
    pub(crate) emergency_ventilation_ach: f64,
    pub(crate) nh3_detector_setpoint_ppm: f64,
    pub(crate) relief_discharge_height_m: f64,
    pub(crate) locked: bool,
    pub(crate) carnot_cop: f64,
    pub(crate) actual_cop: f64,
    pub(crate) compressor_power_kw: f64,
    pub(crate) condenser_rejection_kw: f64,
    pub(crate) specific_charge_kg_kw: f64,
    pub(crate) room_charge_density_kg_m3: f64,
    pub(crate) emergency_exhaust_m3_s: f64,
    pub(crate) iiar_compliant: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateAmmoniaPlantRequest {
    pub(crate) name: String,
    pub(crate) refrigerant_type: String,
    pub(crate) cooling_capacity_kw: f64,
    pub(crate) evaporating_temp_c: f64,
    pub(crate) condensing_temp_c: f64,
    pub(crate) charge_kg: f64,
    pub(crate) machine_room_volume_m3: f64,
    pub(crate) emergency_ventilation_ach: f64,
    pub(crate) nh3_detector_setpoint_ppm: f64,
    pub(crate) relief_discharge_height_m: f64,
    #[serde(default)]
    pub(crate) locked: bool,
}

#[derive(Debug, Clone)]
struct ComputedAmmoniaPlant {
    name: String,
    refrigerant_type: String,
    cooling_capacity_kw: f64,
    evaporating_temp_c: f64,
    condensing_temp_c: f64,
    charge_kg: f64,
    machine_room_volume_m3: f64,
    emergency_ventilation_ach: f64,
    nh3_detector_setpoint_ppm: f64,
    relief_discharge_height_m: f64,
    locked: bool,
    carnot_cop: f64,
    actual_cop: f64,
    compressor_power_kw: f64,
    condenser_rejection_kw: f64,
    specific_charge_kg_kw: f64,
    room_charge_density_kg_m3: f64,
    emergency_exhaust_m3_s: f64,
    iiar_compliant: bool,
}

fn compute_ammonia_plant(req: &CreateAmmoniaPlantRequest) -> Result<ComputedAmmoniaPlant, (StatusCode, String)> {
    let name = validate_name(&req.name)?;
    let (eta_comp, max_detector_ppm) = match req.refrigerant_type.as_str() {
        "ammonia_r717" => (0.62, 25.0),
        "co2_r744_transcritical" => (0.48, 5000.0),
        "ammonia_co2_cascade" => (0.58, 25.0),
        _ => {
            return Err((
                StatusCode::BAD_REQUEST,
                "refrigerant_type must be ammonia_r717, co2_r744_transcritical, or ammonia_co2_cascade".to_string(),
            ));
        }
    };

    let cooling_capacity_kw = validate_finite_range(req.cooling_capacity_kw, 10.0, 50_000.0, "cooling_capacity_kw")?;
    let evaporating_temp_c = validate_finite_range(req.evaporating_temp_c, -55.0, 15.0, "evaporating_temp_c")?;
    let condensing_temp_c = validate_finite_range(req.condensing_temp_c, 15.0, 60.0, "condensing_temp_c")?;
    if condensing_temp_c <= evaporating_temp_c + 5.0 {
        return Err((StatusCode::BAD_REQUEST, "condensing_temp_c must exceed evaporating_temp_c by more than 5.0 C".to_string()));
    }
    let charge_kg = validate_finite_range(req.charge_kg, 5.0, 100_000.0, "charge_kg")?;
    let machine_room_volume_m3 = validate_finite_range(req.machine_room_volume_m3, 20.0, 50_000.0, "machine_room_volume_m3")?;
    let emergency_ventilation_ach = validate_finite_range(req.emergency_ventilation_ach, 1.0, 120.0, "emergency_ventilation_ach")?;
    let nh3_detector_setpoint_ppm = validate_finite_range(req.nh3_detector_setpoint_ppm, 1.0, 20_000.0, "nh3_detector_setpoint_ppm")?;
    let relief_discharge_height_m = validate_finite_range(req.relief_discharge_height_m, 0.5, 50.0, "relief_discharge_height_m")?;

    // Note: For `co2_r744_transcritical` above CO2's critical temperature (30.98 C),
    // Carnot COP with gas-cooler outlet temperature is used as an idealized upper-bound reference.
    let t_evap_k = evaporating_temp_c + 273.15;
    let delta_t_k = condensing_temp_c - evaporating_temp_c;
    let carnot_cop = t_evap_k / delta_t_k;
    let actual_cop = carnot_cop * eta_comp;
    let compressor_power_kw = cooling_capacity_kw / actual_cop;
    let condenser_rejection_kw = cooling_capacity_kw + compressor_power_kw;
    let specific_charge_kg_kw = charge_kg / cooling_capacity_kw;
    let room_charge_density_kg_m3 = charge_kg / machine_room_volume_m3;
    let emergency_exhaust_m3_s = (machine_room_volume_m3 * emergency_ventilation_ach) / 3600.0;

    let iiar_compliant = emergency_ventilation_ach >= 30.0
        && nh3_detector_setpoint_ppm <= max_detector_ppm
        && relief_discharge_height_m >= 4.57
        && actual_cop >= 1.5;

    Ok(ComputedAmmoniaPlant {
        name,
        refrigerant_type: req.refrigerant_type.clone(),
        cooling_capacity_kw,
        evaporating_temp_c,
        condensing_temp_c,
        charge_kg,
        machine_room_volume_m3,
        emergency_ventilation_ach,
        nh3_detector_setpoint_ppm,
        relief_discharge_height_m,
        locked: req.locked,
        carnot_cop: round3(carnot_cop),
        actual_cop: round3(actual_cop),
        compressor_power_kw: round2(compressor_power_kw),
        condenser_rejection_kw: round2(condenser_rejection_kw),
        specific_charge_kg_kw: round3(specific_charge_kg_kw),
        room_charge_density_kg_m3: round3(room_charge_density_kg_m3),
        emergency_exhaust_m3_s: round3(emergency_exhaust_m3_s),
        iiar_compliant,
    })
}

fn list_ammonia_plants_inner(state: &StudioState) -> Result<Value, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    Ok(json!({ "ammonia_plants": cat.ammonia_plants }))
}

fn create_ammonia_plant_inner(
    state: &StudioState,
    req: CreateAmmoniaPlantRequest,
) -> Result<AmmoniaRefrigerationPlantRecord, (StatusCode, String)> {
    let computed = compute_ammonia_plant(&req)?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    if cat.ammonia_plants.len() >= MAX_PHASE103_RECORDS {
        return Err((StatusCode::BAD_REQUEST, format!("maximum {MAX_PHASE103_RECORDS} ammonia refrigeration plants reached")));
    }
    let id = next_id(&cat.ammonia_plants, |x| x.id)?;
    let before = cat.ammonia_plants.clone();
    let rec = AmmoniaRefrigerationPlantRecord {
        id,
        name: computed.name,
        refrigerant_type: computed.refrigerant_type,
        cooling_capacity_kw: computed.cooling_capacity_kw,
        evaporating_temp_c: computed.evaporating_temp_c,
        condensing_temp_c: computed.condensing_temp_c,
        charge_kg: computed.charge_kg,
        machine_room_volume_m3: computed.machine_room_volume_m3,
        emergency_ventilation_ach: computed.emergency_ventilation_ach,
        nh3_detector_setpoint_ppm: computed.nh3_detector_setpoint_ppm,
        relief_discharge_height_m: computed.relief_discharge_height_m,
        locked: computed.locked,
        carnot_cop: computed.carnot_cop,
        actual_cop: computed.actual_cop,
        compressor_power_kw: computed.compressor_power_kw,
        condenser_rejection_kw: computed.condenser_rejection_kw,
        specific_charge_kg_kw: computed.specific_charge_kg_kw,
        room_charge_density_kg_m3: computed.room_charge_density_kg_m3,
        emergency_exhaust_m3_s: computed.emergency_exhaust_m3_s,
        iiar_compliant: computed.iiar_compliant,
    };
    cat.ammonia_plants.push(rec.clone());
    let after = cat.ammonia_plants.clone();
    hist.push_undo(StudioCommand::AmmoniaPlantsMutated { before, after });
    Ok(rec)
}

fn delete_ammonia_plant_inner(state: &StudioState, id: u32) -> Result<Value, (StatusCode, String)> {
    let id = validate_id(id, "ammonia_plant")?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let idx = cat
        .ammonia_plants
        .iter()
        .position(|x| x.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("ammonia plant {id} not found")))?;
    if cat.ammonia_plants[idx].locked {
        return Err((StatusCode::CONFLICT, format!("ammonia plant {id} is locked")));
    }
    let before = cat.ammonia_plants.clone();
    let removed = cat.ammonia_plants.remove(idx);
    let after = cat.ammonia_plants.clone();
    hist.push_undo(StudioCommand::AmmoniaPlantsMutated { before, after });
    Ok(json!({ "deleted": removed }))
}

pub(crate) async fn api_list_ammonia_plants(State(state): State<StudioState>, headers: HeaderMap) -> (StatusCode, Json<Value>) {
    if let Err((st, m)) = require_studio_role(&state, &headers, Role::Viewer) {
        return err_resp(st, m);
    }
    match list_ammonia_plants_inner(&state) {
        Ok(v) => (StatusCode::OK, Json(v)),
        Err((st, m)) => err_resp(st, m),
    }
}

pub(crate) async fn api_create_ammonia_plant(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateAmmoniaPlantRequest>,
) -> (StatusCode, Json<Value>) {
    if let Err((st, m)) = require_studio_role(&state, &headers, Role::Editor) {
        return err_resp(st, m);
    }
    match create_ammonia_plant_inner(&state, req) {
        Ok(rec) => (StatusCode::CREATED, Json(json!(rec))),
        Err((st, m)) => err_resp(st, m),
    }
}

pub(crate) async fn api_delete_ammonia_plant(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> (StatusCode, Json<Value>) {
    if let Err((st, m)) = require_studio_role_with_member_role(&state, &headers, Role::Editor) {
        return err_resp(st, m);
    }
    match delete_ammonia_plant_inner(&state, id) {
        Ok(v) => (StatusCode::OK, Json(v)),
        Err((st, m)) => err_resp(st, m),
    }
}

// ============================================================================
// BF #311: Blast Freezer & Cold-Storage Insulated Envelope (ASHRAE Ch. 24)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct BlastFreezerEnvelopeRecord {
    pub(crate) id: u32,
    pub(crate) name: String,
    pub(crate) insulation_type: String,
    pub(crate) floor_area_m2: f64,
    pub(crate) clear_height_m: f64,
    pub(crate) interior_temp_c: f64,
    pub(crate) ambient_temp_c: f64,
    pub(crate) panel_thickness_mm: f64,
    pub(crate) product_throughput_kg_h: f64,
    pub(crate) product_inlet_temp_c: f64,
    pub(crate) product_freezing_point_c: f64,
    pub(crate) infiltration_ach: f64,
    pub(crate) underfloor_heating_w_m2: f64,
    pub(crate) locked: bool,
    pub(crate) u_value_w_m2k: f64,
    pub(crate) envelope_area_m2: f64,
    pub(crate) transmission_load_kw: f64,
    pub(crate) product_load_kw: f64,
    pub(crate) infiltration_load_kw: f64,
    pub(crate) total_refrigeration_load_kw: f64,
    pub(crate) envelope_compliant: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateBlastFreezerRequest {
    pub(crate) name: String,
    pub(crate) insulation_type: String,
    pub(crate) floor_area_m2: f64,
    pub(crate) clear_height_m: f64,
    pub(crate) interior_temp_c: f64,
    pub(crate) ambient_temp_c: f64,
    pub(crate) panel_thickness_mm: f64,
    pub(crate) product_throughput_kg_h: f64,
    pub(crate) product_inlet_temp_c: f64,
    pub(crate) product_freezing_point_c: f64,
    pub(crate) infiltration_ach: f64,
    pub(crate) underfloor_heating_w_m2: f64,
    #[serde(default)]
    pub(crate) locked: bool,
}

#[derive(Debug, Clone)]
struct ComputedBlastFreezer {
    name: String,
    insulation_type: String,
    floor_area_m2: f64,
    clear_height_m: f64,
    interior_temp_c: f64,
    ambient_temp_c: f64,
    panel_thickness_mm: f64,
    product_throughput_kg_h: f64,
    product_inlet_temp_c: f64,
    product_freezing_point_c: f64,
    infiltration_ach: f64,
    underfloor_heating_w_m2: f64,
    locked: bool,
    u_value_w_m2k: f64,
    envelope_area_m2: f64,
    transmission_load_kw: f64,
    product_load_kw: f64,
    infiltration_load_kw: f64,
    total_refrigeration_load_kw: f64,
    envelope_compliant: bool,
}

fn compute_blast_freezer(req: &CreateBlastFreezerRequest) -> Result<ComputedBlastFreezer, (StatusCode, String)> {
    let name = validate_name(&req.name)?;
    let k_w_mk = match req.insulation_type.as_str() {
        "pir_panel" => 0.022,
        "pur_panel" => 0.024,
        "xps_foam" => 0.032,
        _ => {
            return Err((StatusCode::BAD_REQUEST, "insulation_type must be pir_panel, pur_panel, or xps_foam".to_string()));
        }
    };

    let floor_area_m2 = validate_finite_range(req.floor_area_m2, 10.0, 50_000.0, "floor_area_m2")?;
    let clear_height_m = validate_finite_range(req.clear_height_m, 2.5, 30.0, "clear_height_m")?;
    let interior_temp_c = validate_finite_range(req.interior_temp_c, -45.0, 15.0, "interior_temp_c")?;
    let ambient_temp_c = validate_finite_range(req.ambient_temp_c, 5.0, 55.0, "ambient_temp_c")?;
    if ambient_temp_c <= interior_temp_c {
        return Err((StatusCode::BAD_REQUEST, "ambient_temp_c must be strictly greater than interior_temp_c".to_string()));
    }
    let panel_thickness_mm = validate_finite_range(req.panel_thickness_mm, 40.0, 400.0, "panel_thickness_mm")?;
    let product_throughput_kg_h = validate_finite_range(req.product_throughput_kg_h, 0.0, 100_000.0, "product_throughput_kg_h")?;
    let product_inlet_temp_c = validate_finite_range(req.product_inlet_temp_c, -10.0, 45.0, "product_inlet_temp_c")?;
    let product_freezing_point_c = validate_finite_range(req.product_freezing_point_c, -10.0, 2.0, "product_freezing_point_c")?;
    if product_inlet_temp_c <= interior_temp_c {
        return Err((StatusCode::BAD_REQUEST, "product_inlet_temp_c must be strictly greater than interior_temp_c".to_string()));
    }
    let infiltration_ach = validate_finite_range(req.infiltration_ach, 0.05, 10.0, "infiltration_ach")?;
    let underfloor_heating_w_m2 = validate_finite_range(req.underfloor_heating_w_m2, 0.0, 100.0, "underfloor_heating_w_m2")?;

    let d_m = panel_thickness_mm / 1000.0;
    let u_value = 1.0 / (d_m / k_w_mk + SURFACE_FILM_R_M2K_W);
    let side_m = floor_area_m2.sqrt();
    let envelope_area_m2 = 2.0 * floor_area_m2 + 4.0 * side_m * clear_height_m;
    let delta_t_env = ambient_temp_c - interior_temp_c;
    let transmission_load_kw = (u_value * envelope_area_m2 * delta_t_env) / 1000.0;

    let m_dot_kg_s = product_throughput_kg_h / 3600.0;
    let sensible_above = PRODUCT_CP_ABOVE_KJ_KGK * (product_inlet_temp_c - interior_temp_c.max(product_freezing_point_c)).max(0.0);
    let freezing_and_below = if interior_temp_c < product_freezing_point_c && product_inlet_temp_c > product_freezing_point_c {
        PRODUCT_LATENT_KJ_KG + PRODUCT_CP_BELOW_KJ_KGK * (product_freezing_point_c - interior_temp_c)
    } else if interior_temp_c < product_freezing_point_c {
        PRODUCT_CP_BELOW_KJ_KGK * (product_inlet_temp_c - interior_temp_c).max(0.0)
    } else {
        0.0
    };
    let product_load_kw = m_dot_kg_s * (sensible_above + freezing_and_below);

    let volume_m3 = floor_area_m2 * clear_height_m;
    let infiltration_load_kw =
        ((volume_m3 * infiltration_ach) / 3600.0) * AIR_DENSITY_KG_M3 * AIR_CP_KJ_KGK * delta_t_env * INFILTRATION_LATENT_FACTOR;
    let total_load_kw = transmission_load_kw + product_load_kw + infiltration_load_kw;

    let is_deep_freeze = interior_temp_c <= -18.0;
    let max_u = if is_deep_freeze { 0.15 } else { 0.25 };
    let min_thick_mm = if is_deep_freeze { 150.0 } else { 100.0 };
    let frost_heave_ok = if interior_temp_c < 0.0 { underfloor_heating_w_m2 >= 15.0 } else { true };
    let envelope_compliant = u_value <= max_u && panel_thickness_mm >= min_thick_mm && frost_heave_ok && infiltration_ach <= 1.5;

    Ok(ComputedBlastFreezer {
        name,
        insulation_type: req.insulation_type.clone(),
        floor_area_m2,
        clear_height_m,
        interior_temp_c,
        ambient_temp_c,
        panel_thickness_mm,
        product_throughput_kg_h,
        product_inlet_temp_c,
        product_freezing_point_c,
        infiltration_ach,
        underfloor_heating_w_m2,
        locked: req.locked,
        u_value_w_m2k: round3(u_value),
        envelope_area_m2: round2(envelope_area_m2),
        transmission_load_kw: round2(transmission_load_kw),
        product_load_kw: round2(product_load_kw),
        infiltration_load_kw: round2(infiltration_load_kw),
        total_refrigeration_load_kw: round2(total_load_kw),
        envelope_compliant,
    })
}

fn list_blast_freezers_inner(state: &StudioState) -> Result<Value, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    Ok(json!({ "blast_freezers": cat.blast_freezers }))
}

fn create_blast_freezer_inner(
    state: &StudioState,
    req: CreateBlastFreezerRequest,
) -> Result<BlastFreezerEnvelopeRecord, (StatusCode, String)> {
    let computed = compute_blast_freezer(&req)?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    if cat.blast_freezers.len() >= MAX_PHASE103_RECORDS {
        return Err((StatusCode::BAD_REQUEST, format!("maximum {MAX_PHASE103_RECORDS} blast freezer envelopes reached")));
    }
    let id = next_id(&cat.blast_freezers, |x| x.id)?;
    let before = cat.blast_freezers.clone();
    let rec = BlastFreezerEnvelopeRecord {
        id,
        name: computed.name,
        insulation_type: computed.insulation_type,
        floor_area_m2: computed.floor_area_m2,
        clear_height_m: computed.clear_height_m,
        interior_temp_c: computed.interior_temp_c,
        ambient_temp_c: computed.ambient_temp_c,
        panel_thickness_mm: computed.panel_thickness_mm,
        product_throughput_kg_h: computed.product_throughput_kg_h,
        product_inlet_temp_c: computed.product_inlet_temp_c,
        product_freezing_point_c: computed.product_freezing_point_c,
        infiltration_ach: computed.infiltration_ach,
        underfloor_heating_w_m2: computed.underfloor_heating_w_m2,
        locked: computed.locked,
        u_value_w_m2k: computed.u_value_w_m2k,
        envelope_area_m2: computed.envelope_area_m2,
        transmission_load_kw: computed.transmission_load_kw,
        product_load_kw: computed.product_load_kw,
        infiltration_load_kw: computed.infiltration_load_kw,
        total_refrigeration_load_kw: computed.total_refrigeration_load_kw,
        envelope_compliant: computed.envelope_compliant,
    };
    cat.blast_freezers.push(rec.clone());
    let after = cat.blast_freezers.clone();
    hist.push_undo(StudioCommand::BlastFreezersMutated { before, after });
    Ok(rec)
}

fn delete_blast_freezer_inner(state: &StudioState, id: u32) -> Result<Value, (StatusCode, String)> {
    let id = validate_id(id, "blast_freezer")?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let idx = cat
        .blast_freezers
        .iter()
        .position(|x| x.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("blast freezer {id} not found")))?;
    if cat.blast_freezers[idx].locked {
        return Err((StatusCode::CONFLICT, format!("blast freezer {id} is locked")));
    }
    let before = cat.blast_freezers.clone();
    let removed = cat.blast_freezers.remove(idx);
    let after = cat.blast_freezers.clone();
    hist.push_undo(StudioCommand::BlastFreezersMutated { before, after });
    Ok(json!({ "deleted": removed }))
}

pub(crate) async fn api_list_blast_freezers(State(state): State<StudioState>, headers: HeaderMap) -> (StatusCode, Json<Value>) {
    if let Err((st, m)) = require_studio_role(&state, &headers, Role::Viewer) {
        return err_resp(st, m);
    }
    match list_blast_freezers_inner(&state) {
        Ok(v) => (StatusCode::OK, Json(v)),
        Err((st, m)) => err_resp(st, m),
    }
}

pub(crate) async fn api_create_blast_freezer(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateBlastFreezerRequest>,
) -> (StatusCode, Json<Value>) {
    if let Err((st, m)) = require_studio_role(&state, &headers, Role::Editor) {
        return err_resp(st, m);
    }
    match create_blast_freezer_inner(&state, req) {
        Ok(rec) => (StatusCode::CREATED, Json(json!(rec))),
        Err((st, m)) => err_resp(st, m),
    }
}

pub(crate) async fn api_delete_blast_freezer(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> (StatusCode, Json<Value>) {
    if let Err((st, m)) = require_studio_role_with_member_role(&state, &headers, Role::Editor) {
        return err_resp(st, m);
    }
    match delete_blast_freezer_inner(&state, id) {
        Ok(v) => (StatusCode::OK, Json(v)),
        Err((st, m)) => err_resp(st, m),
    }
}

// ============================================================================
// CP #312: Sanitary Clean-In-Place (CIP) Skid (3-A / EHEDG)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct CipSanitarySkidRecord {
    pub(crate) id: u32,
    pub(crate) name: String,
    pub(crate) circuit_type: String,
    pub(crate) largest_pipe_id_mm: f64,
    pub(crate) supply_flow_m3_h: f64,
    pub(crate) caustic_temp_c: f64,
    pub(crate) caustic_conc_pct: f64,
    pub(crate) acid_conc_pct: f64,
    pub(crate) spray_ball_pressure_bar: f64,
    pub(crate) surface_roughness_ra_um: f64,
    pub(crate) return_pump_head_m: f64,
    pub(crate) locked: bool,
    pub(crate) velocity_m_s: f64,
    pub(crate) reynolds_number: f64,
    pub(crate) wall_shear_pa: f64,
    pub(crate) heating_duty_kw: f64,
    pub(crate) sanitary_compliant: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateCipSkidRequest {
    pub(crate) name: String,
    pub(crate) circuit_type: String,
    pub(crate) largest_pipe_id_mm: f64,
    pub(crate) supply_flow_m3_h: f64,
    pub(crate) caustic_temp_c: f64,
    pub(crate) caustic_conc_pct: f64,
    pub(crate) acid_conc_pct: f64,
    pub(crate) spray_ball_pressure_bar: f64,
    pub(crate) surface_roughness_ra_um: f64,
    pub(crate) return_pump_head_m: f64,
    #[serde(default)]
    pub(crate) locked: bool,
}

#[derive(Debug, Clone)]
struct ComputedCipSkid {
    name: String,
    circuit_type: String,
    largest_pipe_id_mm: f64,
    supply_flow_m3_h: f64,
    caustic_temp_c: f64,
    caustic_conc_pct: f64,
    acid_conc_pct: f64,
    spray_ball_pressure_bar: f64,
    surface_roughness_ra_um: f64,
    return_pump_head_m: f64,
    locked: bool,
    velocity_m_s: f64,
    reynolds_number: f64,
    wall_shear_pa: f64,
    heating_duty_kw: f64,
    sanitary_compliant: bool,
}

fn compute_cip_skid(req: &CreateCipSkidRequest) -> Result<ComputedCipSkid, (StatusCode, String)> {
    let name = validate_name(&req.name)?;
    match req.circuit_type.as_str() {
        "dairy_pasteurizer" | "brewery_fermenter" | "beverage_filler" => {}
        _ => {
            return Err((
                StatusCode::BAD_REQUEST,
                "circuit_type must be dairy_pasteurizer, brewery_fermenter, or beverage_filler".to_string(),
            ));
        }
    }

    let largest_pipe_id_mm = validate_finite_range(req.largest_pipe_id_mm, 15.0, 200.0, "largest_pipe_id_mm")?;
    let supply_flow_m3_h = validate_finite_range(req.supply_flow_m3_h, 1.0, 250.0, "supply_flow_m3_h")?;
    let caustic_temp_c = validate_finite_range(req.caustic_temp_c, 20.0, 95.0, "caustic_temp_c")?;
    let caustic_conc_pct = validate_finite_range(req.caustic_conc_pct, 0.2, 6.0, "caustic_conc_pct")?;
    let acid_conc_pct = validate_finite_range(req.acid_conc_pct, 0.0, 4.0, "acid_conc_pct")?;
    let spray_ball_pressure_bar = validate_finite_range(req.spray_ball_pressure_bar, 0.5, 6.0, "spray_ball_pressure_bar")?;
    let surface_roughness_ra_um = validate_finite_range(req.surface_roughness_ra_um, 0.1, 3.2, "surface_roughness_ra_um")?;
    let return_pump_head_m = validate_finite_range(req.return_pump_head_m, 5.0, 80.0, "return_pump_head_m")?;

    // Note: Blasius correlation (0.3164 * Re^-0.25) models smooth sanitary stainless tubing;
    // `acid_conc_pct` and `return_pump_head_m` are validated design metadata stored on the record.
    let d_m = largest_pipe_id_mm / 1000.0;
    let area_m2 = PI * (d_m * 0.5).powi(2);
    let q_m3_s = supply_flow_m3_h / 3600.0;
    let velocity_m_s = q_m3_s / area_m2;
    let nu_m2_s = (1.004e-6 * (-0.018 * (caustic_temp_c - 20.0)).exp()).max(2.5e-7);
    let reynolds_number = (velocity_m_s * d_m) / nu_m2_s;
    let friction_factor = if reynolds_number >= 2300.0 { 0.3164 * reynolds_number.powf(-0.25) } else { 64.0 / reynolds_number.max(1.0) };
    let wall_shear_pa = (friction_factor / 8.0) * CAUSTIC_DENSITY_KG_M3 * velocity_m_s * velocity_m_s;
    let heating_duty_kw =
        CIP_MAKEUP_FRACTION * (q_m3_s * CAUSTIC_DENSITY_KG_M3) * CAUSTIC_CP_KJ_KGK * (caustic_temp_c - CIP_COLD_WATER_C).max(0.0);

    let sanitary_compliant = velocity_m_s >= 1.5
        && reynolds_number >= 10_000.0
        && wall_shear_pa >= 3.0
        && (65.0..=85.0).contains(&caustic_temp_c)
        && (1.0..=3.0).contains(&caustic_conc_pct)
        && surface_roughness_ra_um <= 0.8
        && (1.5..=3.5).contains(&spray_ball_pressure_bar);

    Ok(ComputedCipSkid {
        name,
        circuit_type: req.circuit_type.clone(),
        largest_pipe_id_mm,
        supply_flow_m3_h,
        caustic_temp_c,
        caustic_conc_pct,
        acid_conc_pct,
        spray_ball_pressure_bar,
        surface_roughness_ra_um,
        return_pump_head_m,
        locked: req.locked,
        velocity_m_s: round3(velocity_m_s),
        reynolds_number: round2(reynolds_number),
        wall_shear_pa: round3(wall_shear_pa),
        heating_duty_kw: round2(heating_duty_kw),
        sanitary_compliant,
    })
}

fn list_cip_skids_inner(state: &StudioState) -> Result<Value, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    Ok(json!({ "cip_skids": cat.cip_skids }))
}

fn create_cip_skid_inner(state: &StudioState, req: CreateCipSkidRequest) -> Result<CipSanitarySkidRecord, (StatusCode, String)> {
    let computed = compute_cip_skid(&req)?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    if cat.cip_skids.len() >= MAX_PHASE103_RECORDS {
        return Err((StatusCode::BAD_REQUEST, format!("maximum {MAX_PHASE103_RECORDS} CIP sanitary skids reached")));
    }
    let id = next_id(&cat.cip_skids, |x| x.id)?;
    let before = cat.cip_skids.clone();
    let rec = CipSanitarySkidRecord {
        id,
        name: computed.name,
        circuit_type: computed.circuit_type,
        largest_pipe_id_mm: computed.largest_pipe_id_mm,
        supply_flow_m3_h: computed.supply_flow_m3_h,
        caustic_temp_c: computed.caustic_temp_c,
        caustic_conc_pct: computed.caustic_conc_pct,
        acid_conc_pct: computed.acid_conc_pct,
        spray_ball_pressure_bar: computed.spray_ball_pressure_bar,
        surface_roughness_ra_um: computed.surface_roughness_ra_um,
        return_pump_head_m: computed.return_pump_head_m,
        locked: computed.locked,
        velocity_m_s: computed.velocity_m_s,
        reynolds_number: computed.reynolds_number,
        wall_shear_pa: computed.wall_shear_pa,
        heating_duty_kw: computed.heating_duty_kw,
        sanitary_compliant: computed.sanitary_compliant,
    };
    cat.cip_skids.push(rec.clone());
    let after = cat.cip_skids.clone();
    hist.push_undo(StudioCommand::CipSkidsMutated { before, after });
    Ok(rec)
}

fn delete_cip_skid_inner(state: &StudioState, id: u32) -> Result<Value, (StatusCode, String)> {
    let id = validate_id(id, "cip_skid")?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let idx = cat.cip_skids.iter().position(|x| x.id == id).ok_or_else(|| (StatusCode::NOT_FOUND, format!("CIP skid {id} not found")))?;
    if cat.cip_skids[idx].locked {
        return Err((StatusCode::CONFLICT, format!("CIP skid {id} is locked")));
    }
    let before = cat.cip_skids.clone();
    let removed = cat.cip_skids.remove(idx);
    let after = cat.cip_skids.clone();
    hist.push_undo(StudioCommand::CipSkidsMutated { before, after });
    Ok(json!({ "deleted": removed }))
}

pub(crate) async fn api_list_cip_skids(State(state): State<StudioState>, headers: HeaderMap) -> (StatusCode, Json<Value>) {
    if let Err((st, m)) = require_studio_role(&state, &headers, Role::Viewer) {
        return err_resp(st, m);
    }
    match list_cip_skids_inner(&state) {
        Ok(v) => (StatusCode::OK, Json(v)),
        Err((st, m)) => err_resp(st, m),
    }
}

pub(crate) async fn api_create_cip_skid(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateCipSkidRequest>,
) -> (StatusCode, Json<Value>) {
    if let Err((st, m)) = require_studio_role(&state, &headers, Role::Editor) {
        return err_resp(st, m);
    }
    match create_cip_skid_inner(&state, req) {
        Ok(rec) => (StatusCode::CREATED, Json(json!(rec))),
        Err((st, m)) => err_resp(st, m),
    }
}

pub(crate) async fn api_delete_cip_skid(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> (StatusCode, Json<Value>) {
    if let Err((st, m)) = require_studio_role_with_member_role(&state, &headers, Role::Editor) {
        return err_resp(st, m);
    }
    match delete_cip_skid_inner(&state, id) {
        Ok(v) => (StatusCode::OK, Json(v)),
        Err((st, m)) => err_resp(st, m),
    }
}

// ============================================================================
// MCP Dispatchers (309 -> 312)
// ============================================================================

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct DeleteByIdArgs {
    id: u32,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct EmptyListArgs {}

fn split_mcp_action(args: Value) -> Result<(String, Value), (StatusCode, String)> {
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

pub(crate) fn mcp_manage_ammonia_refrigeration_plant(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let (action, rest) = split_mcp_action(args)?;
    match action.as_str() {
        "list" => {
            let _: EmptyListArgs = serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            list_ammonia_plants_inner(state)
        }
        "create" => {
            require_editor(role)?;
            let req: CreateAmmoniaPlantRequest = serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            let rec = create_ammonia_plant_inner(state, req)?;
            Ok(json!(rec))
        }
        "delete" => {
            require_editor(role)?;
            let del: DeleteByIdArgs = serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            delete_ammonia_plant_inner(state, del.id)
        }
        _ => Err((StatusCode::BAD_REQUEST, "action must be list, create, or delete".to_string())),
    }
}

pub(crate) fn mcp_manage_blast_freezer_envelope(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let (action, rest) = split_mcp_action(args)?;
    match action.as_str() {
        "list" => {
            let _: EmptyListArgs = serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            list_blast_freezers_inner(state)
        }
        "create" => {
            require_editor(role)?;
            let req: CreateBlastFreezerRequest = serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            let rec = create_blast_freezer_inner(state, req)?;
            Ok(json!(rec))
        }
        "delete" => {
            require_editor(role)?;
            let del: DeleteByIdArgs = serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            delete_blast_freezer_inner(state, del.id)
        }
        _ => Err((StatusCode::BAD_REQUEST, "action must be list, create, or delete".to_string())),
    }
}

pub(crate) fn mcp_manage_cip_sanitary_skid(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let (action, rest) = split_mcp_action(args)?;
    match action.as_str() {
        "list" => {
            let _: EmptyListArgs = serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            list_cip_skids_inner(state)
        }
        "create" => {
            require_editor(role)?;
            let req: CreateCipSkidRequest = serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            let rec = create_cip_skid_inner(state, req)?;
            Ok(json!(rec))
        }
        "delete" => {
            require_editor(role)?;
            let del: DeleteByIdArgs = serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            delete_cip_skid_inner(state, del.id)
        }
        _ => Err((StatusCode::BAD_REQUEST, "action must be list, create, or delete".to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phase103_unit_physics_boundaries() {
        let am = compute_ammonia_plant(&CreateAmmoniaPlantRequest {
            name: "Boundary-NH3".to_string(),
            refrigerant_type: "ammonia_r717".to_string(),
            cooling_capacity_kw: 1000.0,
            evaporating_temp_c: -20.0,
            condensing_temp_c: 35.0,
            charge_kg: 1200.0,
            machine_room_volume_m3: 500.0,
            emergency_ventilation_ach: 30.0,
            nh3_detector_setpoint_ppm: 25.0,
            relief_discharge_height_m: 4.57,
            locked: false,
        })
        .expect("am boundary");
        assert!(am.iiar_compliant);

        let bf = compute_blast_freezer(&CreateBlastFreezerRequest {
            name: "Boundary-BF".to_string(),
            insulation_type: "pir_panel".to_string(),
            floor_area_m2: 200.0,
            clear_height_m: 6.0,
            interior_temp_c: -18.0,
            ambient_temp_c: 28.0,
            panel_thickness_mm: 150.0,
            product_throughput_kg_h: 1000.0,
            product_inlet_temp_c: 5.0,
            product_freezing_point_c: -1.0,
            infiltration_ach: 1.5,
            underfloor_heating_w_m2: 15.0,
            locked: false,
        })
        .expect("bf boundary");
        assert!(bf.envelope_compliant);

        let cp = compute_cip_skid(&CreateCipSkidRequest {
            name: "Boundary-CP".to_string(),
            circuit_type: "brewery_fermenter".to_string(),
            largest_pipe_id_mm: 50.0,
            supply_flow_m3_h: 12.0,
            caustic_temp_c: 65.0,
            caustic_conc_pct: 1.0,
            acid_conc_pct: 0.8,
            spray_ball_pressure_bar: 1.5,
            surface_roughness_ra_um: 0.8,
            return_pump_head_m: 25.0,
            locked: false,
        })
        .expect("cp boundary");
        assert!(cp.sanitary_compliant);

        // Non-finite (NaN / +Inf / -Inf) inputs rejected across every numeric field of AM, BF, and CP
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let base_am = CreateAmmoniaPlantRequest {
                name: "Bad-AM".to_string(),
                refrigerant_type: "ammonia_r717".to_string(),
                cooling_capacity_kw: 1000.0,
                evaporating_temp_c: -20.0,
                condensing_temp_c: 35.0,
                charge_kg: 1200.0,
                machine_room_volume_m3: 500.0,
                emergency_ventilation_ach: 30.0,
                nh3_detector_setpoint_ppm: 25.0,
                relief_discharge_height_m: 4.57,
                locked: false,
            };
            for f in 0..8 {
                let mut r = base_am.clone();
                match f {
                    0 => r.cooling_capacity_kw = bad,
                    1 => r.evaporating_temp_c = bad,
                    2 => r.condensing_temp_c = bad,
                    3 => r.charge_kg = bad,
                    4 => r.machine_room_volume_m3 = bad,
                    5 => r.emergency_ventilation_ach = bad,
                    6 => r.nh3_detector_setpoint_ppm = bad,
                    _ => r.relief_discharge_height_m = bad,
                }
                assert_eq!(compute_ammonia_plant(&r).unwrap_err().0, StatusCode::BAD_REQUEST);
            }

            let base_bf = CreateBlastFreezerRequest {
                name: "Bad-BF".to_string(),
                insulation_type: "pir_panel".to_string(),
                floor_area_m2: 200.0,
                clear_height_m: 6.0,
                interior_temp_c: -18.0,
                ambient_temp_c: 28.0,
                panel_thickness_mm: 150.0,
                product_throughput_kg_h: 1000.0,
                product_inlet_temp_c: 5.0,
                product_freezing_point_c: -1.0,
                infiltration_ach: 1.5,
                underfloor_heating_w_m2: 15.0,
                locked: false,
            };
            for f in 0..10 {
                let mut r = base_bf.clone();
                match f {
                    0 => r.floor_area_m2 = bad,
                    1 => r.clear_height_m = bad,
                    2 => r.interior_temp_c = bad,
                    3 => r.ambient_temp_c = bad,
                    4 => r.panel_thickness_mm = bad,
                    5 => r.product_throughput_kg_h = bad,
                    6 => r.product_inlet_temp_c = bad,
                    7 => r.product_freezing_point_c = bad,
                    8 => r.infiltration_ach = bad,
                    _ => r.underfloor_heating_w_m2 = bad,
                }
                assert_eq!(compute_blast_freezer(&r).unwrap_err().0, StatusCode::BAD_REQUEST);
            }

            let base_cp = CreateCipSkidRequest {
                name: "Bad-CP".to_string(),
                circuit_type: "dairy_pasteurizer".to_string(),
                largest_pipe_id_mm: 60.0,
                supply_flow_m3_h: 22.0,
                caustic_temp_c: 75.0,
                caustic_conc_pct: 2.0,
                acid_conc_pct: 1.0,
                spray_ball_pressure_bar: 2.4,
                surface_roughness_ra_um: 0.5,
                return_pump_head_m: 32.0,
                locked: false,
            };
            for f in 0..8 {
                let mut r = base_cp.clone();
                match f {
                    0 => r.largest_pipe_id_mm = bad,
                    1 => r.supply_flow_m3_h = bad,
                    2 => r.caustic_temp_c = bad,
                    3 => r.caustic_conc_pct = bad,
                    4 => r.acid_conc_pct = bad,
                    5 => r.spray_ball_pressure_bar = bad,
                    6 => r.surface_roughness_ra_um = bad,
                    _ => r.return_pump_head_m = bad,
                }
                assert_eq!(compute_cip_skid(&r).unwrap_err().0, StatusCode::BAD_REQUEST);
            }
        }
    }
}
