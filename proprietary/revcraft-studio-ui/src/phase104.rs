//! Phase 104: Battery Gigafactory Dry Room, Electrode Slurry Coating & Formation Cycler Suite
//! (312 -> 315 MCP tools):
//! - DR #313: `revcraft_manage_gigafactory_dry_room` (`/api/studio/battery-gigafactory/dry-rooms`)
//! - SC #314: `revcraft_manage_electrode_coating_line` (`/api/studio/battery-gigafactory/coating-lines`)
//! - FC #315: `revcraft_manage_formation_aging_rack` (`/api/studio/battery-gigafactory/formation-racks`)

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use revcraft_cloud_workshare::Role;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{StudioCommand, StudioState, require_studio_role_with_member_role};

const MAX_RECORDS: usize = 512;
const STD_AIR_DENSITY_KG_M3: f64 = 1.2;
const NORMAL_AIR_DENSITY_KG_NM3: f64 = 1.293;
const STD_ATM_PA: f64 = 101_325.0;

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
    if trimmed.is_empty() || trimmed.chars().count() > 128 {
        return Err((StatusCode::BAD_REQUEST, "name must be 1..=128 characters".to_string()));
    }
    if trimmed.chars().any(|c| c.is_control()) {
        return Err((StatusCode::BAD_REQUEST, "name must not contain control characters".to_string()));
    }
    Ok(trimmed.to_string())
}

fn check_finite(val: f64, field: &str) -> Result<(), (StatusCode, String)> {
    if !val.is_finite() {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must be finite")));
    }
    Ok(())
}

fn check_range(val: f64, min: f64, max: f64, field: &str) -> Result<(), (StatusCode, String)> {
    check_finite(val, field)?;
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

// ============================================================================
// DR #313 — Gigafactory Ultra-Low Dew-Point Dry Room (ASHRAE / ISO 14644-1)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GigafactoryDryRoomRecord {
    pub id: u32,
    pub name: String,
    pub room_class: String,
    pub floor_area_m2: f64,
    pub clear_height_m: f64,
    pub supply_dew_point_c: f64,
    pub room_temp_c: f64,
    pub occupant_count: u32,
    pub air_changes_per_hour: f64,
    pub ambient_humidity_ratio_g_kg: f64,
    pub desiccant_regeneration_temp_c: f64,
    pub positive_pressure_pa: f64,
    pub room_volume_m3: f64,
    pub supply_airflow_m3_h: f64,
    pub supply_humidity_ratio_g_kg: f64,
    pub room_humidity_ratio_g_kg: f64,
    pub total_moisture_load_kg_h: f64,
    pub regen_power_kw: f64,
    pub dry_room_compliant: bool,
    pub locked: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateDryRoomRequest {
    pub name: String,
    pub room_class: String,
    pub floor_area_m2: f64,
    pub clear_height_m: f64,
    pub supply_dew_point_c: f64,
    pub room_temp_c: f64,
    pub occupant_count: u32,
    pub air_changes_per_hour: f64,
    pub ambient_humidity_ratio_g_kg: f64,
    pub desiccant_regeneration_temp_c: f64,
    pub positive_pressure_pa: f64,
    #[serde(default)]
    pub locked: bool,
}

/// Magnus-Tetens saturation vapor pressure over ice (Pa) for sub-zero dry-room dew points,
/// converted to humidity ratio in g_water / kg_dry_air at standard sea-level pressure (101,325 Pa).
fn dew_point_to_humidity_ratio_g_kg(td_c: f64) -> f64 {
    // Saturation vapor pressure over ice (Alduchov-Eskridge / Magnus form):
    // e_s(T) = 611.21 * exp(22.587 * T / (T + 273.86)) [Pa]
    let e_s_pa = 611.21 * ((22.587 * td_c) / (td_c + 273.86)).exp();
    let denom = (STD_ATM_PA - e_s_pa).max(1.0);
    621.98 * e_s_pa / denom
}

fn compute_dry_room(req: &CreateDryRoomRequest) -> Result<GigafactoryDryRoomRecord, (StatusCode, String)> {
    let name = validate_name(&req.name)?;
    let (max_dp_c, max_w_g_kg) = match req.room_class.as_str() {
        "electrolyte_filling" | "cell_assembly_stacking" => (-40.0, 0.15),
        "electrode_mixing" | "pouch_sealing" => (-30.0, 0.35),
        _ => {
            return Err((
                StatusCode::BAD_REQUEST,
                "room_class must be electrode_mixing, cell_assembly_stacking, electrolyte_filling, or pouch_sealing".to_string(),
            ));
        }
    };
    check_range(req.floor_area_m2, 10.0, 50_000.0, "floor_area_m2")?;
    check_range(req.clear_height_m, 2.5, 20.0, "clear_height_m")?;
    check_range(req.supply_dew_point_c, -80.0, -10.0, "supply_dew_point_c")?;
    check_range(req.room_temp_c, 15.0, 30.0, "room_temp_c")?;
    if req.occupant_count > 500 {
        return Err((StatusCode::BAD_REQUEST, "occupant_count must be in 0..=500".to_string()));
    }
    check_range(req.air_changes_per_hour, 10.0, 120.0, "air_changes_per_hour")?;
    check_range(req.ambient_humidity_ratio_g_kg, 2.0, 35.0, "ambient_humidity_ratio_g_kg")?;
    check_range(req.desiccant_regeneration_temp_c, 80.0, 200.0, "desiccant_regeneration_temp_c")?;
    check_range(req.positive_pressure_pa, 0.0, 100.0, "positive_pressure_pa")?;

    let room_volume_m3 = req.floor_area_m2 * req.clear_height_m;
    let supply_airflow_m3_h = room_volume_m3 * req.air_changes_per_hour;
    let w_supply_g_kg = dew_point_to_humidity_ratio_g_kg(req.supply_dew_point_c);

    // Internal latent load: 45 g/h per seated/light-work dry-room operator + 2 g/(h*m2) envelope vapor permeation.
    let m_int_kg_h = f64::from(req.occupant_count) * 0.045 + req.floor_area_m2 * 0.002;
    // Outdoor make-up air fraction assumed at 10% of total supply airflow for pressurization & ventilation.
    let m_oa_kg_h =
        0.10 * supply_airflow_m3_h * STD_AIR_DENSITY_KG_M3 * (req.ambient_humidity_ratio_g_kg - w_supply_g_kg).max(0.0) / 1000.0;
    let total_moisture_load_kg_h = m_int_kg_h + m_oa_kg_h;
    let w_room_g_kg = w_supply_g_kg + (m_int_kg_h * 1000.0) / (supply_airflow_m3_h * STD_AIR_DENSITY_KG_M3);
    // Desiccant wheel regeneration thermal load (~1.15 kWh/kg water removed, scaled gently above 120 C).
    let regen_power_kw = total_moisture_load_kg_h * 1.15 * (1.0 + (req.desiccant_regeneration_temp_c - 120.0).max(0.0) / 400.0);

    let dry_room_compliant = req.supply_dew_point_c <= max_dp_c
        && req.air_changes_per_hour >= 25.0
        && req.positive_pressure_pa >= 15.0
        && req.desiccant_regeneration_temp_c >= 110.0
        && w_room_g_kg <= max_w_g_kg;

    Ok(GigafactoryDryRoomRecord {
        id: 0,
        name,
        room_class: req.room_class.clone(),
        floor_area_m2: round2(req.floor_area_m2),
        clear_height_m: round2(req.clear_height_m),
        supply_dew_point_c: round2(req.supply_dew_point_c),
        room_temp_c: round2(req.room_temp_c),
        occupant_count: req.occupant_count,
        air_changes_per_hour: round2(req.air_changes_per_hour),
        ambient_humidity_ratio_g_kg: round2(req.ambient_humidity_ratio_g_kg),
        desiccant_regeneration_temp_c: round2(req.desiccant_regeneration_temp_c),
        positive_pressure_pa: round2(req.positive_pressure_pa),
        room_volume_m3: round2(room_volume_m3),
        supply_airflow_m3_h: round2(supply_airflow_m3_h),
        supply_humidity_ratio_g_kg: round4(w_supply_g_kg),
        room_humidity_ratio_g_kg: round4(w_room_g_kg),
        total_moisture_load_kg_h: round2(total_moisture_load_kg_h),
        regen_power_kw: round2(regen_power_kw),
        dry_room_compliant,
        locked: req.locked,
    })
}

pub(crate) fn list_dry_rooms_inner(state: &StudioState) -> Result<Value, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    Ok(json!({ "dry_rooms": cat.dry_rooms }))
}

pub(crate) fn create_dry_room_inner(
    state: &StudioState,
    req: CreateDryRoomRequest,
) -> Result<GigafactoryDryRoomRecord, (StatusCode, String)> {
    let mut rec = compute_dry_room(&req)?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    if cat.dry_rooms.len() >= MAX_RECORDS {
        return Err((StatusCode::BAD_REQUEST, format!("dry_rooms cap of {MAX_RECORDS} reached")));
    }
    let id = next_id(&cat.dry_rooms, |x| x.id)?;
    let before = cat.dry_rooms.clone();
    rec.id = id;
    cat.dry_rooms.push(rec.clone());
    let after = cat.dry_rooms.clone();
    hist.push_undo(StudioCommand::DryRoomsMutated { before, after });
    Ok(rec)
}

pub(crate) fn delete_dry_room_inner(state: &StudioState, id: u32) -> Result<Value, (StatusCode, String)> {
    if id == 0 {
        return Err((StatusCode::BAD_REQUEST, "id must be >= 1".to_string()));
    }
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let pos = cat.dry_rooms.iter().position(|r| r.id == id).ok_or_else(|| (StatusCode::NOT_FOUND, format!("dry_room {id} not found")))?;
    if cat.dry_rooms[pos].locked {
        return Err((StatusCode::CONFLICT, format!("dry_room {id} is locked")));
    }
    let before = cat.dry_rooms.clone();
    let removed = cat.dry_rooms.remove(pos);
    let after = cat.dry_rooms.clone();
    hist.push_undo(StudioCommand::DryRoomsMutated { before, after });
    Ok(json!({ "deleted": removed }))
}

// ============================================================================
// SC #314 — Slot-Die Electrode Coating Line & NMP Recovery (NFPA 86 Class A)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ElectrodeCoatingLineRecord {
    pub id: u32,
    pub name: String,
    pub electrode_type: String,
    pub web_width_m: f64,
    pub line_speed_m_min: f64,
    pub wet_coating_thickness_um: f64,
    pub solvent_mass_fraction: f64,
    pub oven_exhaust_flow_nm3_h: f64,
    pub oven_temp_c: f64,
    pub nmp_recovery_efficiency_pct: f64,
    pub wet_mass_kg_h: f64,
    pub solvent_evap_kg_h: f64,
    pub vapor_conc_pct_vol: f64,
    pub lel_pct: f64,
    pub dryer_thermal_kw: f64,
    pub voc_emission_kg_h: f64,
    pub nfpa86_compliant: bool,
    pub locked: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateCoatingLineRequest {
    pub name: String,
    pub electrode_type: String,
    pub web_width_m: f64,
    pub line_speed_m_min: f64,
    pub wet_coating_thickness_um: f64,
    pub solvent_mass_fraction: f64,
    pub oven_exhaust_flow_nm3_h: f64,
    pub oven_temp_c: f64,
    pub nmp_recovery_efficiency_pct: f64,
    #[serde(default)]
    pub locked: bool,
}

/// Computes slot-die electrode slurry evaporation, NMP vapor %LEL (NFPA 86 Class A <= 25% LEL,
/// referenced to 25 C ambient NMP LEL = 1.3% vol, MW = 99.13 g/mol), flotation dryer thermal load,
/// and VOC emissions.
fn compute_coating_line(req: &CreateCoatingLineRequest) -> Result<ElectrodeCoatingLineRecord, (StatusCode, String)> {
    let name = validate_name(&req.name)?;
    let (is_nmp, slurry_density_kg_m3) = match req.electrode_type.as_str() {
        "nmc_cathode_nmp" | "lfp_cathode_nmp" => (true, 2600.0),
        "graphite_anode_water" | "silicon_anode_water" => (false, 1600.0),
        _ => {
            return Err((
                StatusCode::BAD_REQUEST,
                "electrode_type must be nmc_cathode_nmp, lfp_cathode_nmp, graphite_anode_water, or silicon_anode_water".to_string(),
            ));
        }
    };
    check_range(req.web_width_m, 0.2, 2.5, "web_width_m")?;
    check_range(req.line_speed_m_min, 5.0, 150.0, "line_speed_m_min")?;
    check_range(req.wet_coating_thickness_um, 20.0, 500.0, "wet_coating_thickness_um")?;
    check_range(req.solvent_mass_fraction, 0.15, 0.75, "solvent_mass_fraction")?;
    check_range(req.oven_exhaust_flow_nm3_h, 500.0, 500_000.0, "oven_exhaust_flow_nm3_h")?;
    check_range(req.oven_temp_c, 60.0, 220.0, "oven_temp_c")?;
    check_range(req.nmp_recovery_efficiency_pct, 0.0, 99.9, "nmp_recovery_efficiency_pct")?;

    let area_m2_h = req.web_width_m * req.line_speed_m_min * 60.0;
    let wet_mass_kg_h = area_m2_h * (req.wet_coating_thickness_um * 1e-6) * slurry_density_kg_m3;
    let solvent_evap_kg_h = wet_mass_kg_h * req.solvent_mass_fraction;

    let (mw_g_mol, h_fg_kj_kg) = if is_nmp { (99.13, 530.0) } else { (18.015, 2260.0) };
    let vapor_nm3_h = (solvent_evap_kg_h / mw_g_mol) * 22.414;
    let vapor_conc_pct_vol = (vapor_nm3_h / req.oven_exhaust_flow_nm3_h) * 100.0;
    let lel_pct = if is_nmp { (vapor_conc_pct_vol / 1.3) * 100.0 } else { 0.0 };

    // Latent solvent evaporation + sensible heating of normal-basis exhaust air (1.293 kg/Nm3) from 25 C ambient (cp = 1.005 kJ/(kg*K)).
    let dryer_thermal_kw = (solvent_evap_kg_h * h_fg_kj_kg
        + req.oven_exhaust_flow_nm3_h * NORMAL_AIR_DENSITY_KG_NM3 * 1.005 * (req.oven_temp_c - 25.0))
        / 3600.0;
    let voc_emission_kg_h = if is_nmp { solvent_evap_kg_h * (1.0 - req.nmp_recovery_efficiency_pct / 100.0) } else { 0.0 };

    let nfpa86_compliant = if is_nmp {
        lel_pct <= 25.0 && req.nmp_recovery_efficiency_pct >= 98.0 && req.oven_temp_c <= 160.0
    } else {
        req.oven_temp_c <= 180.0 && req.oven_exhaust_flow_nm3_h >= 2000.0
    };

    Ok(ElectrodeCoatingLineRecord {
        id: 0,
        name,
        electrode_type: req.electrode_type.clone(),
        web_width_m: round2(req.web_width_m),
        line_speed_m_min: round2(req.line_speed_m_min),
        wet_coating_thickness_um: round2(req.wet_coating_thickness_um),
        solvent_mass_fraction: round3(req.solvent_mass_fraction),
        oven_exhaust_flow_nm3_h: round2(req.oven_exhaust_flow_nm3_h),
        oven_temp_c: round2(req.oven_temp_c),
        nmp_recovery_efficiency_pct: round2(req.nmp_recovery_efficiency_pct),
        wet_mass_kg_h: round2(wet_mass_kg_h),
        solvent_evap_kg_h: round2(solvent_evap_kg_h),
        vapor_conc_pct_vol: round4(vapor_conc_pct_vol),
        lel_pct: round2(lel_pct),
        dryer_thermal_kw: round2(dryer_thermal_kw),
        voc_emission_kg_h: round3(voc_emission_kg_h),
        nfpa86_compliant,
        locked: req.locked,
    })
}

pub(crate) fn list_coating_lines_inner(state: &StudioState) -> Result<Value, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    Ok(json!({ "coating_lines": cat.coating_lines }))
}

pub(crate) fn create_coating_line_inner(
    state: &StudioState,
    req: CreateCoatingLineRequest,
) -> Result<ElectrodeCoatingLineRecord, (StatusCode, String)> {
    let mut rec = compute_coating_line(&req)?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    if cat.coating_lines.len() >= MAX_RECORDS {
        return Err((StatusCode::BAD_REQUEST, format!("coating_lines cap of {MAX_RECORDS} reached")));
    }
    let id = next_id(&cat.coating_lines, |x| x.id)?;
    let before = cat.coating_lines.clone();
    rec.id = id;
    cat.coating_lines.push(rec.clone());
    let after = cat.coating_lines.clone();
    hist.push_undo(StudioCommand::CoatingLinesMutated { before, after });
    Ok(rec)
}

pub(crate) fn delete_coating_line_inner(state: &StudioState, id: u32) -> Result<Value, (StatusCode, String)> {
    if id == 0 {
        return Err((StatusCode::BAD_REQUEST, "id must be >= 1".to_string()));
    }
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let pos =
        cat.coating_lines.iter().position(|r| r.id == id).ok_or_else(|| (StatusCode::NOT_FOUND, format!("coating_line {id} not found")))?;
    if cat.coating_lines[pos].locked {
        return Err((StatusCode::CONFLICT, format!("coating_line {id} is locked")));
    }
    let before = cat.coating_lines.clone();
    let removed = cat.coating_lines.remove(pos);
    let after = cat.coating_lines.clone();
    hist.push_undo(StudioCommand::CoatingLinesMutated { before, after });
    Ok(json!({ "deleted": removed }))
}

// ============================================================================
// FC #315 — Cell Formation Aging Rack & Thermal Runaway Vent (UL 9540A / NFPA 855)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FormationAgingRackRecord {
    pub id: u32,
    pub name: String,
    pub cell_format: String,
    pub cells_per_rack: u32,
    pub cell_capacity_ah: f64,
    pub nominal_voltage_v: f64,
    pub charge_c_rate: f64,
    pub cycler_efficiency_pct: f64,
    pub regen_bus_enabled: bool,
    pub rack_exhaust_m3_h: f64,
    pub fire_suppression_type: String,
    pub rack_energy_kwh: f64,
    pub dc_power_kw: f64,
    pub ac_grid_draw_kw: f64,
    pub heat_rejection_kw: f64,
    pub required_vent_m3_h: f64,
    pub nfpa855_compliant: bool,
    pub locked: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateFormationRackRequest {
    pub name: String,
    pub cell_format: String,
    pub cells_per_rack: u32,
    pub cell_capacity_ah: f64,
    pub nominal_voltage_v: f64,
    pub charge_c_rate: f64,
    pub cycler_efficiency_pct: f64,
    pub regen_bus_enabled: bool,
    pub rack_exhaust_m3_h: f64,
    pub fire_suppression_type: String,
    #[serde(default)]
    pub locked: bool,
}

fn compute_formation_rack(req: &CreateFormationRackRequest) -> Result<FormationAgingRackRecord, (StatusCode, String)> {
    let name = validate_name(&req.name)?;
    let high_ni_thermal_class = match req.cell_format.as_str() {
        "prismatic_nmc" | "pouch_high_ni" => true,
        "prismatic_lfp" | "cylindrical_4680" => false,
        _ => {
            return Err((
                StatusCode::BAD_REQUEST,
                "cell_format must be prismatic_lfp, prismatic_nmc, cylindrical_4680, or pouch_high_ni".to_string(),
            ));
        }
    };
    let suppression_ok = match req.fire_suppression_type.as_str() {
        "water_mist_deluge" | "novec_1230_clean_agent" => true,
        "co2_flood" => !high_ni_thermal_class,
        "none" => false,
        _ => {
            return Err((
                StatusCode::BAD_REQUEST,
                "fire_suppression_type must be water_mist_deluge, novec_1230_clean_agent, co2_flood, or none".to_string(),
            ));
        }
    };
    if req.cells_per_rack < 16 || req.cells_per_rack > 4096 {
        return Err((StatusCode::BAD_REQUEST, "cells_per_rack must be in 16..=4096".to_string()));
    }
    check_range(req.cell_capacity_ah, 2.0, 500.0, "cell_capacity_ah")?;
    check_range(req.nominal_voltage_v, 2.5, 4.5, "nominal_voltage_v")?;
    check_range(req.charge_c_rate, 0.05, 5.0, "charge_c_rate")?;
    check_range(req.cycler_efficiency_pct, 60.0, 99.5, "cycler_efficiency_pct")?;
    check_range(req.rack_exhaust_m3_h, 50.0, 50_000.0, "rack_exhaust_m3_h")?;

    let rack_energy_kwh = f64::from(req.cells_per_rack) * req.cell_capacity_ah * req.nominal_voltage_v / 1000.0;
    let dc_power_kw = rack_energy_kwh * req.charge_c_rate;
    let eta = req.cycler_efficiency_pct / 100.0;
    // Regenerative DC bus recycles ~85% of discharge energy internally across concurrent formation channels.
    let ac_grid_draw_kw = if req.regen_bus_enabled { dc_power_kw * (1.0 - eta * 0.85) } else { dc_power_kw / eta };
    let heat_rejection_kw = dc_power_kw * (1.0 - eta) / eta;
    // UL 9540A / NFPA 855 thermal-runaway off-gas dilution basis: 12 m3/h per stored kWh.
    let required_vent_m3_h = rack_energy_kwh * 12.0;

    let nfpa855_compliant =
        req.rack_exhaust_m3_h >= required_vent_m3_h && suppression_ok && req.cycler_efficiency_pct >= 88.0 && req.charge_c_rate <= 2.0;

    Ok(FormationAgingRackRecord {
        id: 0,
        name,
        cell_format: req.cell_format.clone(),
        cells_per_rack: req.cells_per_rack,
        cell_capacity_ah: round2(req.cell_capacity_ah),
        nominal_voltage_v: round3(req.nominal_voltage_v),
        charge_c_rate: round3(req.charge_c_rate),
        cycler_efficiency_pct: round2(req.cycler_efficiency_pct),
        regen_bus_enabled: req.regen_bus_enabled,
        rack_exhaust_m3_h: round2(req.rack_exhaust_m3_h),
        fire_suppression_type: req.fire_suppression_type.clone(),
        rack_energy_kwh: round2(rack_energy_kwh),
        dc_power_kw: round2(dc_power_kw),
        ac_grid_draw_kw: round2(ac_grid_draw_kw),
        heat_rejection_kw: round2(heat_rejection_kw),
        required_vent_m3_h: round2(required_vent_m3_h),
        nfpa855_compliant,
        locked: req.locked,
    })
}

pub(crate) fn list_formation_racks_inner(state: &StudioState) -> Result<Value, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    Ok(json!({ "formation_racks": cat.formation_racks }))
}

pub(crate) fn create_formation_rack_inner(
    state: &StudioState,
    req: CreateFormationRackRequest,
) -> Result<FormationAgingRackRecord, (StatusCode, String)> {
    let mut rec = compute_formation_rack(&req)?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    if cat.formation_racks.len() >= MAX_RECORDS {
        return Err((StatusCode::BAD_REQUEST, format!("formation_racks cap of {MAX_RECORDS} reached")));
    }
    let id = next_id(&cat.formation_racks, |x| x.id)?;
    let before = cat.formation_racks.clone();
    rec.id = id;
    cat.formation_racks.push(rec.clone());
    let after = cat.formation_racks.clone();
    hist.push_undo(StudioCommand::FormationRacksMutated { before, after });
    Ok(rec)
}

pub(crate) fn delete_formation_rack_inner(state: &StudioState, id: u32) -> Result<Value, (StatusCode, String)> {
    if id == 0 {
        return Err((StatusCode::BAD_REQUEST, "id must be >= 1".to_string()));
    }
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let pos = cat
        .formation_racks
        .iter()
        .position(|r| r.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("formation_rack {id} not found")))?;
    if cat.formation_racks[pos].locked {
        return Err((StatusCode::CONFLICT, format!("formation_rack {id} is locked")));
    }
    let before = cat.formation_racks.clone();
    let removed = cat.formation_racks.remove(pos);
    let after = cat.formation_racks.clone();
    hist.push_undo(StudioCommand::FormationRacksMutated { before, after });
    Ok(json!({ "deleted": removed }))
}

// ============================================================================
// REST Handlers
// ============================================================================

pub(crate) async fn api_list_dry_rooms(State(state): State<StudioState>, headers: HeaderMap) -> (StatusCode, Json<Value>) {
    if let Err((st, m)) = require_studio_role_with_member_role(&state, &headers, Role::Viewer) {
        return err_resp(st, m);
    }
    match list_dry_rooms_inner(&state) {
        Ok(v) => (StatusCode::OK, Json(v)),
        Err((st, m)) => err_resp(st, m),
    }
}

pub(crate) async fn api_create_dry_room(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateDryRoomRequest>,
) -> (StatusCode, Json<Value>) {
    if let Err((st, m)) = require_studio_role_with_member_role(&state, &headers, Role::Editor) {
        return err_resp(st, m);
    }
    match create_dry_room_inner(&state, req) {
        Ok(rec) => (StatusCode::CREATED, Json(json!(rec))),
        Err((st, m)) => err_resp(st, m),
    }
}

pub(crate) async fn api_delete_dry_room(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> (StatusCode, Json<Value>) {
    if let Err((st, m)) = require_studio_role_with_member_role(&state, &headers, Role::Editor) {
        return err_resp(st, m);
    }
    match delete_dry_room_inner(&state, id) {
        Ok(v) => (StatusCode::OK, Json(v)),
        Err((st, m)) => err_resp(st, m),
    }
}

pub(crate) async fn api_list_coating_lines(State(state): State<StudioState>, headers: HeaderMap) -> (StatusCode, Json<Value>) {
    if let Err((st, m)) = require_studio_role_with_member_role(&state, &headers, Role::Viewer) {
        return err_resp(st, m);
    }
    match list_coating_lines_inner(&state) {
        Ok(v) => (StatusCode::OK, Json(v)),
        Err((st, m)) => err_resp(st, m),
    }
}

pub(crate) async fn api_create_coating_line(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateCoatingLineRequest>,
) -> (StatusCode, Json<Value>) {
    if let Err((st, m)) = require_studio_role_with_member_role(&state, &headers, Role::Editor) {
        return err_resp(st, m);
    }
    match create_coating_line_inner(&state, req) {
        Ok(rec) => (StatusCode::CREATED, Json(json!(rec))),
        Err((st, m)) => err_resp(st, m),
    }
}

pub(crate) async fn api_delete_coating_line(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> (StatusCode, Json<Value>) {
    if let Err((st, m)) = require_studio_role_with_member_role(&state, &headers, Role::Editor) {
        return err_resp(st, m);
    }
    match delete_coating_line_inner(&state, id) {
        Ok(v) => (StatusCode::OK, Json(v)),
        Err((st, m)) => err_resp(st, m),
    }
}

pub(crate) async fn api_list_formation_racks(State(state): State<StudioState>, headers: HeaderMap) -> (StatusCode, Json<Value>) {
    if let Err((st, m)) = require_studio_role_with_member_role(&state, &headers, Role::Viewer) {
        return err_resp(st, m);
    }
    match list_formation_racks_inner(&state) {
        Ok(v) => (StatusCode::OK, Json(v)),
        Err((st, m)) => err_resp(st, m),
    }
}

pub(crate) async fn api_create_formation_rack(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateFormationRackRequest>,
) -> (StatusCode, Json<Value>) {
    if let Err((st, m)) = require_studio_role_with_member_role(&state, &headers, Role::Editor) {
        return err_resp(st, m);
    }
    match create_formation_rack_inner(&state, req) {
        Ok(rec) => (StatusCode::CREATED, Json(json!(rec))),
        Err((st, m)) => err_resp(st, m),
    }
}

pub(crate) async fn api_delete_formation_rack(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> (StatusCode, Json<Value>) {
    if let Err((st, m)) = require_studio_role_with_member_role(&state, &headers, Role::Editor) {
        return err_resp(st, m);
    }
    match delete_formation_rack_inner(&state, id) {
        Ok(v) => (StatusCode::OK, Json(v)),
        Err((st, m)) => err_resp(st, m),
    }
}

// ============================================================================
// MCP Dispatchers (312 -> 315)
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

pub(crate) fn mcp_manage_gigafactory_dry_room(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let (action, rest) = split_mcp_action(args)?;
    match action.as_str() {
        "list" => {
            let _: EmptyListArgs = serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            list_dry_rooms_inner(state)
        }
        "create" => {
            require_editor(role)?;
            let req: CreateDryRoomRequest = serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            let rec = create_dry_room_inner(state, req)?;
            Ok(json!(rec))
        }
        "delete" => {
            require_editor(role)?;
            let del: DeleteByIdArgs = serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            delete_dry_room_inner(state, del.id)
        }
        _ => Err((StatusCode::BAD_REQUEST, "action must be list, create, or delete".to_string())),
    }
}

pub(crate) fn mcp_manage_electrode_coating_line(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let (action, rest) = split_mcp_action(args)?;
    match action.as_str() {
        "list" => {
            let _: EmptyListArgs = serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            list_coating_lines_inner(state)
        }
        "create" => {
            require_editor(role)?;
            let req: CreateCoatingLineRequest = serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            let rec = create_coating_line_inner(state, req)?;
            Ok(json!(rec))
        }
        "delete" => {
            require_editor(role)?;
            let del: DeleteByIdArgs = serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            delete_coating_line_inner(state, del.id)
        }
        _ => Err((StatusCode::BAD_REQUEST, "action must be list, create, or delete".to_string())),
    }
}

pub(crate) fn mcp_manage_formation_aging_rack(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let (action, rest) = split_mcp_action(args)?;
    match action.as_str() {
        "list" => {
            let _: EmptyListArgs = serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            list_formation_racks_inner(state)
        }
        "create" => {
            require_editor(role)?;
            let req: CreateFormationRackRequest = serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            let rec = create_formation_rack_inner(state, req)?;
            Ok(json!(rec))
        }
        "delete" => {
            require_editor(role)?;
            let del: DeleteByIdArgs = serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            delete_formation_rack_inner(state, del.id)
        }
        _ => Err((StatusCode::BAD_REQUEST, "action must be list, create, or delete".to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phase104_unit_physics_boundaries() {
        let dr = compute_dry_room(&CreateDryRoomRequest {
            name: "Boundary-DR".to_string(),
            room_class: "electrolyte_filling".to_string(),
            floor_area_m2: 1200.0,
            clear_height_m: 4.5,
            supply_dew_point_c: -40.0,
            room_temp_c: 21.0,
            occupant_count: 10,
            air_changes_per_hour: 25.0,
            ambient_humidity_ratio_g_kg: 12.0,
            desiccant_regeneration_temp_c: 110.0,
            positive_pressure_pa: 15.0,
            locked: false,
        })
        .expect("dr boundary");
        assert!(dr.dry_room_compliant);

        let sc = compute_coating_line(&CreateCoatingLineRequest {
            name: "Boundary-SC".to_string(),
            electrode_type: "nmc_cathode_nmp".to_string(),
            web_width_m: 1.2,
            line_speed_m_min: 60.0,
            wet_coating_thickness_um: 140.0,
            solvent_mass_fraction: 0.42,
            oven_exhaust_flow_nm3_h: 65_000.0,
            oven_temp_c: 160.0,
            nmp_recovery_efficiency_pct: 98.0,
            locked: false,
        })
        .expect("sc boundary");
        assert!(sc.nfpa86_compliant);

        let fc = compute_formation_rack(&CreateFormationRackRequest {
            name: "Boundary-FC".to_string(),
            cell_format: "prismatic_nmc".to_string(),
            cells_per_rack: 256,
            cell_capacity_ah: 100.0,
            nominal_voltage_v: 3.65,
            charge_c_rate: 2.0,
            cycler_efficiency_pct: 88.0,
            regen_bus_enabled: true,
            rack_exhaust_m3_h: 93.44 * 12.0,
            fire_suppression_type: "novec_1230_clean_agent".to_string(),
            locked: false,
        })
        .expect("fc boundary");
        assert!(fc.nfpa855_compliant);

        // Non-finite (NaN / +Inf / -Inf) inputs rejected across every numeric f64 field of DR (8), SC (7), and FC (5)
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let base_dr = CreateDryRoomRequest {
                name: "Bad-DR".to_string(),
                room_class: "electrolyte_filling".to_string(),
                floor_area_m2: 1200.0,
                clear_height_m: 4.5,
                supply_dew_point_c: -45.0,
                room_temp_c: 21.0,
                occupant_count: 10,
                air_changes_per_hour: 30.0,
                ambient_humidity_ratio_g_kg: 12.0,
                desiccant_regeneration_temp_c: 130.0,
                positive_pressure_pa: 20.0,
                locked: false,
            };
            for f in 0..8 {
                let mut r = base_dr.clone();
                match f {
                    0 => r.floor_area_m2 = bad,
                    1 => r.clear_height_m = bad,
                    2 => r.supply_dew_point_c = bad,
                    3 => r.room_temp_c = bad,
                    4 => r.air_changes_per_hour = bad,
                    5 => r.ambient_humidity_ratio_g_kg = bad,
                    6 => r.desiccant_regeneration_temp_c = bad,
                    _ => r.positive_pressure_pa = bad,
                }
                assert_eq!(compute_dry_room(&r).unwrap_err().0, StatusCode::BAD_REQUEST);
            }

            let base_sc = CreateCoatingLineRequest {
                name: "Bad-SC".to_string(),
                electrode_type: "nmc_cathode_nmp".to_string(),
                web_width_m: 1.2,
                line_speed_m_min: 60.0,
                wet_coating_thickness_um: 140.0,
                solvent_mass_fraction: 0.42,
                oven_exhaust_flow_nm3_h: 65_000.0,
                oven_temp_c: 140.0,
                nmp_recovery_efficiency_pct: 99.0,
                locked: false,
            };
            for f in 0..7 {
                let mut r = base_sc.clone();
                match f {
                    0 => r.web_width_m = bad,
                    1 => r.line_speed_m_min = bad,
                    2 => r.wet_coating_thickness_um = bad,
                    3 => r.solvent_mass_fraction = bad,
                    4 => r.oven_exhaust_flow_nm3_h = bad,
                    5 => r.oven_temp_c = bad,
                    _ => r.nmp_recovery_efficiency_pct = bad,
                }
                assert_eq!(compute_coating_line(&r).unwrap_err().0, StatusCode::BAD_REQUEST);
            }

            let base_fc = CreateFormationRackRequest {
                name: "Bad-FC".to_string(),
                cell_format: "prismatic_nmc".to_string(),
                cells_per_rack: 256,
                cell_capacity_ah: 100.0,
                nominal_voltage_v: 3.65,
                charge_c_rate: 0.5,
                cycler_efficiency_pct: 92.0,
                regen_bus_enabled: true,
                rack_exhaust_m3_h: 1500.0,
                fire_suppression_type: "water_mist_deluge".to_string(),
                locked: false,
            };
            for f in 0..5 {
                let mut r = base_fc.clone();
                match f {
                    0 => r.cell_capacity_ah = bad,
                    1 => r.nominal_voltage_v = bad,
                    2 => r.charge_c_rate = bad,
                    3 => r.cycler_efficiency_pct = bad,
                    _ => r.rack_exhaust_m3_h = bad,
                }
                assert_eq!(compute_formation_rack(&r).unwrap_err().0, StatusCode::BAD_REQUEST);
            }
        }
    }
}
