//! Phase 105: Green Hydrogen Electrolysis, Compression Storage & SAE J2601 / ASME B31.12 Pipeline Suite
//! (315 -> 318 MCP tools):
//! - EL #316: `revcraft_manage_hydrogen_electrolyzer_bay` (`/api/studio/green-hydrogen/electrolyzer-bays`)
//! - HC #317: `revcraft_manage_hydrogen_compression_storage` (`/api/studio/green-hydrogen/compression-storage`)
//! - HD #318: `revcraft_manage_hydrogen_dispenser_pipeline` (`/api/studio/green-hydrogen/dispenser-pipelines`)

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use revcraft_cloud_workshare::Role;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{StudioCommand, StudioState, require_studio_role_with_member_role};

const MAX_RECORDS: usize = 512;
const H2_NM3_PER_KG: f64 = 11.126;
const H2_HHV_KWH_PER_KG: f64 = 39.4;
const H2_LFL_PCT_VOL: f64 = 4.0;
const H2_CP_KJ_KG_K: f64 = 14.304;
const H2_GAMMA: f64 = 1.405;
const H2_GAS_CONST_J_KG_K: f64 = 4124.2;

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
// EL #316 — Green Hydrogen Electrolyzer Bay (ISO 22734 / NFPA 2)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HydrogenElectrolyzerBayRecord {
    pub id: u32,
    pub name: String,
    pub electrolyzer_type: String,
    pub stack_power_mw: f64,
    pub specific_energy_kwh_kg: f64,
    pub operating_pressure_bar: f64,
    pub bay_volume_m3: f64,
    pub ventilation_ach: f64,
    pub credible_leak_nm3_h: f64,
    pub h2_production_kg_h: f64,
    pub h2_production_nm3_h: f64,
    pub di_water_feed_m3_h: f64,
    pub cooling_rejection_kw: f64,
    pub leak_lfl_pct: f64,
    pub iso22734_compliant: bool,
    pub locked: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateElectrolyzerBayRequest {
    pub name: String,
    pub electrolyzer_type: String,
    pub stack_power_mw: f64,
    pub specific_energy_kwh_kg: f64,
    pub operating_pressure_bar: f64,
    pub bay_volume_m3: f64,
    pub ventilation_ach: f64,
    pub credible_leak_nm3_h: f64,
    #[serde(default)]
    pub locked: bool,
}

/// Computes ISO 22734 / NFPA 2 electrolyzer bay H2 production, DI water demand, thermal cooling load
/// (HHV thermoneutral basis 39.4 kWh/kg), and ventilation dilution against 4.0% vol H2 LFL (<= 25% LFL).
fn compute_electrolyzer_bay(req: &CreateElectrolyzerBayRequest) -> Result<HydrogenElectrolyzerBayRecord, (StatusCode, String)> {
    let name = validate_name(&req.name)?;
    let (min_spec_kwh_kg, max_spec_kwh_kg) = match req.electrolyzer_type.as_str() {
        "pem" | "alkaline" => (H2_HHV_KWH_PER_KG, 58.0),
        "soec" => (33.33, 45.0),
        _ => {
            return Err((StatusCode::BAD_REQUEST, "electrolyzer_type must be pem, alkaline, or soec".to_string()));
        }
    };
    check_range(req.stack_power_mw, 0.5, 500.0, "stack_power_mw")?;
    check_range(req.specific_energy_kwh_kg, min_spec_kwh_kg, 80.0, "specific_energy_kwh_kg")?;
    check_range(req.operating_pressure_bar, 1.0, 100.0, "operating_pressure_bar")?;
    check_range(req.bay_volume_m3, 50.0, 100_000.0, "bay_volume_m3")?;
    check_range(req.ventilation_ach, 1.0, 120.0, "ventilation_ach")?;
    check_range(req.credible_leak_nm3_h, 0.1, 50_000.0, "credible_leak_nm3_h")?;

    let power_kw = req.stack_power_mw * 1000.0;
    let h2_production_kg_h = power_kw / req.specific_energy_kwh_kg;
    let h2_production_nm3_h = h2_production_kg_h * H2_NM3_PER_KG;
    // Stoichiometric 9.0 kg H2O/kg H2 plus ~11% demineralizer/purge allowance -> 0.010 m3/kg H2.
    let di_water_feed_m3_h = h2_production_kg_h * 0.010;
    let cooling_rejection_kw = (power_kw - h2_production_kg_h * H2_HHV_KWH_PER_KG).max(0.0);

    let vent_airflow_m3_h = req.bay_volume_m3 * req.ventilation_ach;
    let leak_conc_pct_vol = (req.credible_leak_nm3_h / vent_airflow_m3_h) * 100.0;
    let leak_lfl_pct = (leak_conc_pct_vol / H2_LFL_PCT_VOL) * 100.0;

    let iso22734_compliant = req.ventilation_ach >= 12.0 && leak_lfl_pct <= 25.0 && req.specific_energy_kwh_kg <= max_spec_kwh_kg;

    Ok(HydrogenElectrolyzerBayRecord {
        id: 0,
        name,
        electrolyzer_type: req.electrolyzer_type.clone(),
        stack_power_mw: round2(req.stack_power_mw),
        specific_energy_kwh_kg: round2(req.specific_energy_kwh_kg),
        operating_pressure_bar: round2(req.operating_pressure_bar),
        bay_volume_m3: round2(req.bay_volume_m3),
        ventilation_ach: round2(req.ventilation_ach),
        credible_leak_nm3_h: round2(req.credible_leak_nm3_h),
        h2_production_kg_h: round2(h2_production_kg_h),
        h2_production_nm3_h: round2(h2_production_nm3_h),
        di_water_feed_m3_h: round3(di_water_feed_m3_h),
        cooling_rejection_kw: round2(cooling_rejection_kw),
        leak_lfl_pct: round2(leak_lfl_pct),
        iso22734_compliant,
        locked: req.locked,
    })
}

pub(crate) fn list_electrolyzer_bays_inner(state: &StudioState) -> Result<Value, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    Ok(json!({ "electrolyzer_bays": cat.electrolyzer_bays }))
}

pub(crate) fn create_electrolyzer_bay_inner(
    state: &StudioState,
    req: CreateElectrolyzerBayRequest,
) -> Result<HydrogenElectrolyzerBayRecord, (StatusCode, String)> {
    let mut rec = compute_electrolyzer_bay(&req)?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    if cat.electrolyzer_bays.len() >= MAX_RECORDS {
        return Err((StatusCode::BAD_REQUEST, format!("electrolyzer_bays cap of {MAX_RECORDS} reached")));
    }
    let id = next_id(&cat.electrolyzer_bays, |x| x.id)?;
    let before = cat.electrolyzer_bays.clone();
    rec.id = id;
    cat.electrolyzer_bays.push(rec.clone());
    let after = cat.electrolyzer_bays.clone();
    hist.push_undo(StudioCommand::ElectrolyzerBaysMutated { before, after });
    Ok(rec)
}

pub(crate) fn delete_electrolyzer_bay_inner(state: &StudioState, id: u32) -> Result<Value, (StatusCode, String)> {
    if id == 0 {
        return Err((StatusCode::BAD_REQUEST, "id must be >= 1".to_string()));
    }
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let pos = cat
        .electrolyzer_bays
        .iter()
        .position(|r| r.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("electrolyzer_bay {id} not found")))?;
    if cat.electrolyzer_bays[pos].locked {
        return Err((StatusCode::CONFLICT, format!("electrolyzer_bay {id} is locked")));
    }
    let before = cat.electrolyzer_bays.clone();
    let removed = cat.electrolyzer_bays.remove(pos);
    let after = cat.electrolyzer_bays.clone();
    hist.push_undo(StudioCommand::ElectrolyzerBaysMutated { before, after });
    Ok(json!({ "deleted": removed }))
}

// ============================================================================
// HC #317 — Multi-Stage H2 Compression & Cascade Storage (ASME VIII Div 3 / NFPA 2)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HydrogenCompressionStorageRecord {
    pub id: u32,
    pub name: String,
    pub compressor_type: String,
    pub mass_flow_kg_h: f64,
    pub suction_pressure_bar: f64,
    pub discharge_pressure_bar: f64,
    pub stages: u32,
    pub suction_temp_c: f64,
    pub isentropic_efficiency_pct: f64,
    pub storage_volume_m3: f64,
    pub setback_distance_m: f64,
    pub stage_pressure_ratio: f64,
    pub stage_discharge_temp_c: f64,
    pub compression_power_kw: f64,
    pub intercooler_heat_kw: f64,
    pub stored_h2_mass_kg: f64,
    pub nfpa2_compliant: bool,
    pub locked: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateCompressionStorageRequest {
    pub name: String,
    pub compressor_type: String,
    pub mass_flow_kg_h: f64,
    pub suction_pressure_bar: f64,
    pub discharge_pressure_bar: f64,
    pub stages: u32,
    pub suction_temp_c: f64,
    pub isentropic_efficiency_pct: f64,
    pub storage_volume_m3: f64,
    pub setback_distance_m: f64,
    #[serde(default)]
    pub locked: bool,
}

/// Computes multi-stage H2 isentropic compression power, stage discharge temperature (<= 135 C seal limit),
/// intercooler rejection duty, and real-gas Z(P) cascade tube storage mass at 25 C (298.15 K).
fn compute_compression_storage(req: &CreateCompressionStorageRequest) -> Result<HydrogenCompressionStorageRecord, (StatusCode, String)> {
    let name = validate_name(&req.name)?;
    match req.compressor_type.as_str() {
        "diaphragm_oil_free" | "ionic_liquid_piston" | "reciprocating_labyrinth" | "electrochemical" => {}
        _ => {
            return Err((
                StatusCode::BAD_REQUEST,
                "compressor_type must be diaphragm_oil_free, ionic_liquid_piston, reciprocating_labyrinth, or electrochemical".to_string(),
            ));
        }
    }
    check_range(req.mass_flow_kg_h, 1.0, 10_000.0, "mass_flow_kg_h")?;
    check_range(req.suction_pressure_bar, 1.0, 500.0, "suction_pressure_bar")?;
    check_range(req.discharge_pressure_bar, 10.0, 1000.0, "discharge_pressure_bar")?;
    if req.discharge_pressure_bar <= req.suction_pressure_bar {
        return Err((StatusCode::BAD_REQUEST, "discharge_pressure_bar must exceed suction_pressure_bar".to_string()));
    }
    if req.stages < 1 || req.stages > 6 {
        return Err((StatusCode::BAD_REQUEST, "stages must be in 1..=6".to_string()));
    }
    check_range(req.suction_temp_c, -20.0, 60.0, "suction_temp_c")?;
    check_range(req.isentropic_efficiency_pct, 40.0, 95.0, "isentropic_efficiency_pct")?;
    check_range(req.storage_volume_m3, 1.0, 5000.0, "storage_volume_m3")?;
    check_range(req.setback_distance_m, 0.0, 200.0, "setback_distance_m")?;

    let stages_f = f64::from(req.stages);
    let stage_pressure_ratio = (req.discharge_pressure_bar / req.suction_pressure_bar).powf(1.0 / stages_f);
    let k_exp = (H2_GAMMA - 1.0) / H2_GAMMA;
    let t_suction_k = req.suction_temp_c + 273.15;
    let eta = req.isentropic_efficiency_pct / 100.0;
    let delta_t_stage_k = t_suction_k * (stage_pressure_ratio.powf(k_exp) - 1.0) / eta;
    let stage_discharge_temp_c = req.suction_temp_c + delta_t_stage_k;

    let m_dot_kg_s = req.mass_flow_kg_h / 3600.0;
    let compression_power_kw = m_dot_kg_s * H2_CP_KJ_KG_K * delta_t_stage_k * stages_f;
    let intercooler_heat_kw = compression_power_kw * 0.92;

    // Real-gas compressibility correlation Z(P, 298.15 K) ~= 1 + 0.00062 * P_bar for H2 up to 1000 bar.
    let z_factor = 1.0 + 0.00062 * req.discharge_pressure_bar;
    let rho_h2_kg_m3 = (req.discharge_pressure_bar * 100_000.0) / (z_factor * H2_GAS_CONST_J_KG_K * 298.15);
    let stored_h2_mass_kg = rho_h2_kg_m3 * req.storage_volume_m3;

    let nfpa2_compliant = stage_discharge_temp_c <= 135.0 && req.setback_distance_m >= 15.0 && req.isentropic_efficiency_pct >= 70.0;

    Ok(HydrogenCompressionStorageRecord {
        id: 0,
        name,
        compressor_type: req.compressor_type.clone(),
        mass_flow_kg_h: round2(req.mass_flow_kg_h),
        suction_pressure_bar: round2(req.suction_pressure_bar),
        discharge_pressure_bar: round2(req.discharge_pressure_bar),
        stages: req.stages,
        suction_temp_c: round2(req.suction_temp_c),
        isentropic_efficiency_pct: round2(req.isentropic_efficiency_pct),
        storage_volume_m3: round2(req.storage_volume_m3),
        setback_distance_m: round2(req.setback_distance_m),
        stage_pressure_ratio: round3(stage_pressure_ratio),
        stage_discharge_temp_c: round2(stage_discharge_temp_c),
        compression_power_kw: round2(compression_power_kw),
        intercooler_heat_kw: round2(intercooler_heat_kw),
        stored_h2_mass_kg: round2(stored_h2_mass_kg),
        nfpa2_compliant,
        locked: req.locked,
    })
}

pub(crate) fn list_compression_storage_inner(state: &StudioState) -> Result<Value, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    Ok(json!({ "compression_storage": cat.compression_storage }))
}

pub(crate) fn create_compression_storage_inner(
    state: &StudioState,
    req: CreateCompressionStorageRequest,
) -> Result<HydrogenCompressionStorageRecord, (StatusCode, String)> {
    let mut rec = compute_compression_storage(&req)?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    if cat.compression_storage.len() >= MAX_RECORDS {
        return Err((StatusCode::BAD_REQUEST, format!("compression_storage cap of {MAX_RECORDS} reached")));
    }
    let id = next_id(&cat.compression_storage, |x| x.id)?;
    let before = cat.compression_storage.clone();
    rec.id = id;
    cat.compression_storage.push(rec.clone());
    let after = cat.compression_storage.clone();
    hist.push_undo(StudioCommand::CompressionStorageMutated { before, after });
    Ok(rec)
}

pub(crate) fn delete_compression_storage_inner(state: &StudioState, id: u32) -> Result<Value, (StatusCode, String)> {
    if id == 0 {
        return Err((StatusCode::BAD_REQUEST, "id must be >= 1".to_string()));
    }
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let pos = cat
        .compression_storage
        .iter()
        .position(|r| r.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("compression_storage {id} not found")))?;
    if cat.compression_storage[pos].locked {
        return Err((StatusCode::CONFLICT, format!("compression_storage {id} is locked")));
    }
    let before = cat.compression_storage.clone();
    let removed = cat.compression_storage.remove(pos);
    let after = cat.compression_storage.clone();
    hist.push_undo(StudioCommand::CompressionStorageMutated { before, after });
    Ok(json!({ "deleted": removed }))
}

// ============================================================================
// HD #318 — SAE J2601 Refueling Dispenser & ASME B31.12 H2 Pipeline
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HydrogenDispenserPipelineRecord {
    pub id: u32,
    pub name: String,
    pub fueling_protocol: String,
    pub dispense_rate_kg_min: f64,
    pub precooling_temp_c: f64,
    pub pipe_od_mm: f64,
    pub pipe_wall_mm: f64,
    pub design_pressure_bar: f64,
    pub smys_mpa: f64,
    pub material_performance_factor: f64,
    pub gas_velocity_m_s: f64,
    pub hoop_stress_mpa: f64,
    pub allowable_stress_mpa: f64,
    pub stress_utilization_ratio: f64,
    pub precooling_duty_kw: f64,
    pub asme_b31_12_compliant: bool,
    pub locked: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateDispenserPipelineRequest {
    pub name: String,
    pub fueling_protocol: String,
    pub dispense_rate_kg_min: f64,
    pub precooling_temp_c: f64,
    pub pipe_od_mm: f64,
    pub pipe_wall_mm: f64,
    pub design_pressure_bar: f64,
    pub smys_mpa: f64,
    pub material_performance_factor: f64,
    pub gas_velocity_m_s: f64,
    #[serde(default)]
    pub locked: bool,
}

/// Computes SAE J2601 dispenser pre-cooling duty (from 25 C ambient) and ASME B31.12 Option B
/// Barlow hoop stress utilization with hydrogen embrittlement material performance factor Mf.
fn compute_dispenser_pipeline(req: &CreateDispenserPipelineRequest) -> Result<HydrogenDispenserPipelineRecord, (StatusCode, String)> {
    let name = validate_name(&req.name)?;
    let (min_precool_c, max_precool_c, max_vel_m_s) = match req.fueling_protocol.as_str() {
        "sae_j2601_h70_t40" => (-40.0, -33.0, 20.0),
        "sae_j2601_h70_t20" => (-26.0, -17.5, 20.0),
        "sae_j2601_h35_t40" => (-40.0, -33.0, 25.0),
        "asme_b31_12_transmission" => (-20.0, 25.0, 30.0),
        _ => {
            return Err((
                StatusCode::BAD_REQUEST,
                "fueling_protocol must be sae_j2601_h70_t40, sae_j2601_h70_t20, sae_j2601_h35_t40, or asme_b31_12_transmission".to_string(),
            ));
        }
    };
    check_range(req.dispense_rate_kg_min, 0.1, 20.0, "dispense_rate_kg_min")?;
    check_range(req.precooling_temp_c, -45.0, 30.0, "precooling_temp_c")?;
    check_range(req.pipe_od_mm, 10.0, 1200.0, "pipe_od_mm")?;
    check_range(req.pipe_wall_mm, 1.0, 120.0, "pipe_wall_mm")?;
    if req.pipe_wall_mm >= req.pipe_od_mm / 2.0 {
        return Err((StatusCode::BAD_REQUEST, "pipe_wall_mm must be less than pipe_od_mm / 2".to_string()));
    }
    check_range(req.design_pressure_bar, 10.0, 1050.0, "design_pressure_bar")?;
    check_range(req.smys_mpa, 170.0, 700.0, "smys_mpa")?;
    check_range(req.material_performance_factor, 0.5, 1.0, "material_performance_factor")?;
    check_range(req.gas_velocity_m_s, 0.5, 60.0, "gas_velocity_m_s")?;

    let p_mpa = req.design_pressure_bar * 0.1;
    let hoop_stress_mpa = (p_mpa * req.pipe_od_mm) / (2.0 * req.pipe_wall_mm);
    // ASME B31.12 Option B Location Class 1 cap: F = 0.72 (seamless E = 1.0, ambient T = 1.0).
    let allowable_stress_mpa = 0.72 * req.smys_mpa * req.material_performance_factor;
    let stress_utilization_ratio = hoop_stress_mpa / allowable_stress_mpa;
    let precooling_duty_kw = (req.dispense_rate_kg_min / 60.0) * H2_CP_KJ_KG_K * (25.0 - req.precooling_temp_c).max(0.0);

    let asme_b31_12_compliant = stress_utilization_ratio <= 1.0
        && req.precooling_temp_c >= min_precool_c
        && req.precooling_temp_c <= max_precool_c
        && req.gas_velocity_m_s <= max_vel_m_s;

    Ok(HydrogenDispenserPipelineRecord {
        id: 0,
        name,
        fueling_protocol: req.fueling_protocol.clone(),
        dispense_rate_kg_min: round2(req.dispense_rate_kg_min),
        precooling_temp_c: round2(req.precooling_temp_c),
        pipe_od_mm: round2(req.pipe_od_mm),
        pipe_wall_mm: round2(req.pipe_wall_mm),
        design_pressure_bar: round2(req.design_pressure_bar),
        smys_mpa: round2(req.smys_mpa),
        material_performance_factor: round3(req.material_performance_factor),
        gas_velocity_m_s: round2(req.gas_velocity_m_s),
        hoop_stress_mpa: round2(hoop_stress_mpa),
        allowable_stress_mpa: round2(allowable_stress_mpa),
        stress_utilization_ratio: round4(stress_utilization_ratio),
        precooling_duty_kw: round2(precooling_duty_kw),
        asme_b31_12_compliant,
        locked: req.locked,
    })
}

pub(crate) fn list_dispenser_pipelines_inner(state: &StudioState) -> Result<Value, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    Ok(json!({ "dispenser_pipelines": cat.dispenser_pipelines }))
}

pub(crate) fn create_dispenser_pipeline_inner(
    state: &StudioState,
    req: CreateDispenserPipelineRequest,
) -> Result<HydrogenDispenserPipelineRecord, (StatusCode, String)> {
    let mut rec = compute_dispenser_pipeline(&req)?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    if cat.dispenser_pipelines.len() >= MAX_RECORDS {
        return Err((StatusCode::BAD_REQUEST, format!("dispenser_pipelines cap of {MAX_RECORDS} reached")));
    }
    let id = next_id(&cat.dispenser_pipelines, |x| x.id)?;
    let before = cat.dispenser_pipelines.clone();
    rec.id = id;
    cat.dispenser_pipelines.push(rec.clone());
    let after = cat.dispenser_pipelines.clone();
    hist.push_undo(StudioCommand::DispenserPipelinesMutated { before, after });
    Ok(rec)
}

pub(crate) fn delete_dispenser_pipeline_inner(state: &StudioState, id: u32) -> Result<Value, (StatusCode, String)> {
    if id == 0 {
        return Err((StatusCode::BAD_REQUEST, "id must be >= 1".to_string()));
    }
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let pos = cat
        .dispenser_pipelines
        .iter()
        .position(|r| r.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("dispenser_pipeline {id} not found")))?;
    if cat.dispenser_pipelines[pos].locked {
        return Err((StatusCode::CONFLICT, format!("dispenser_pipeline {id} is locked")));
    }
    let before = cat.dispenser_pipelines.clone();
    let removed = cat.dispenser_pipelines.remove(pos);
    let after = cat.dispenser_pipelines.clone();
    hist.push_undo(StudioCommand::DispenserPipelinesMutated { before, after });
    Ok(json!({ "deleted": removed }))
}

// ============================================================================
// REST Handlers
// ============================================================================

pub(crate) async fn api_list_electrolyzer_bays(State(state): State<StudioState>, headers: HeaderMap) -> (StatusCode, Json<Value>) {
    if let Err((st, m)) = require_studio_role_with_member_role(&state, &headers, Role::Viewer) {
        return err_resp(st, m);
    }
    match list_electrolyzer_bays_inner(&state) {
        Ok(v) => (StatusCode::OK, Json(v)),
        Err((st, m)) => err_resp(st, m),
    }
}

pub(crate) async fn api_create_electrolyzer_bay(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateElectrolyzerBayRequest>,
) -> (StatusCode, Json<Value>) {
    if let Err((st, m)) = require_studio_role_with_member_role(&state, &headers, Role::Editor) {
        return err_resp(st, m);
    }
    match create_electrolyzer_bay_inner(&state, req) {
        Ok(rec) => (StatusCode::CREATED, Json(json!(rec))),
        Err((st, m)) => err_resp(st, m),
    }
}

pub(crate) async fn api_delete_electrolyzer_bay(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> (StatusCode, Json<Value>) {
    if let Err((st, m)) = require_studio_role_with_member_role(&state, &headers, Role::Editor) {
        return err_resp(st, m);
    }
    match delete_electrolyzer_bay_inner(&state, id) {
        Ok(v) => (StatusCode::OK, Json(v)),
        Err((st, m)) => err_resp(st, m),
    }
}

pub(crate) async fn api_list_compression_storage(State(state): State<StudioState>, headers: HeaderMap) -> (StatusCode, Json<Value>) {
    if let Err((st, m)) = require_studio_role_with_member_role(&state, &headers, Role::Viewer) {
        return err_resp(st, m);
    }
    match list_compression_storage_inner(&state) {
        Ok(v) => (StatusCode::OK, Json(v)),
        Err((st, m)) => err_resp(st, m),
    }
}

pub(crate) async fn api_create_compression_storage(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateCompressionStorageRequest>,
) -> (StatusCode, Json<Value>) {
    if let Err((st, m)) = require_studio_role_with_member_role(&state, &headers, Role::Editor) {
        return err_resp(st, m);
    }
    match create_compression_storage_inner(&state, req) {
        Ok(rec) => (StatusCode::CREATED, Json(json!(rec))),
        Err((st, m)) => err_resp(st, m),
    }
}

pub(crate) async fn api_delete_compression_storage(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> (StatusCode, Json<Value>) {
    if let Err((st, m)) = require_studio_role_with_member_role(&state, &headers, Role::Editor) {
        return err_resp(st, m);
    }
    match delete_compression_storage_inner(&state, id) {
        Ok(v) => (StatusCode::OK, Json(v)),
        Err((st, m)) => err_resp(st, m),
    }
}

pub(crate) async fn api_list_dispenser_pipelines(State(state): State<StudioState>, headers: HeaderMap) -> (StatusCode, Json<Value>) {
    if let Err((st, m)) = require_studio_role_with_member_role(&state, &headers, Role::Viewer) {
        return err_resp(st, m);
    }
    match list_dispenser_pipelines_inner(&state) {
        Ok(v) => (StatusCode::OK, Json(v)),
        Err((st, m)) => err_resp(st, m),
    }
}

pub(crate) async fn api_create_dispenser_pipeline(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateDispenserPipelineRequest>,
) -> (StatusCode, Json<Value>) {
    if let Err((st, m)) = require_studio_role_with_member_role(&state, &headers, Role::Editor) {
        return err_resp(st, m);
    }
    match create_dispenser_pipeline_inner(&state, req) {
        Ok(rec) => (StatusCode::CREATED, Json(json!(rec))),
        Err((st, m)) => err_resp(st, m),
    }
}

pub(crate) async fn api_delete_dispenser_pipeline(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> (StatusCode, Json<Value>) {
    if let Err((st, m)) = require_studio_role_with_member_role(&state, &headers, Role::Editor) {
        return err_resp(st, m);
    }
    match delete_dispenser_pipeline_inner(&state, id) {
        Ok(v) => (StatusCode::OK, Json(v)),
        Err((st, m)) => err_resp(st, m),
    }
}

// ============================================================================
// MCP Dispatchers (315 -> 318)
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

pub(crate) fn mcp_manage_hydrogen_electrolyzer_bay(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let (action, rest) = split_mcp_action(args)?;
    match action.as_str() {
        "list" => {
            let _: EmptyListArgs = serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            list_electrolyzer_bays_inner(state)
        }
        "create" => {
            require_editor(role)?;
            let req: CreateElectrolyzerBayRequest = serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            let rec = create_electrolyzer_bay_inner(state, req)?;
            Ok(json!(rec))
        }
        "delete" => {
            require_editor(role)?;
            let del: DeleteByIdArgs = serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            delete_electrolyzer_bay_inner(state, del.id)
        }
        _ => Err((StatusCode::BAD_REQUEST, "action must be list, create, or delete".to_string())),
    }
}

pub(crate) fn mcp_manage_hydrogen_compression_storage(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let (action, rest) = split_mcp_action(args)?;
    match action.as_str() {
        "list" => {
            let _: EmptyListArgs = serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            list_compression_storage_inner(state)
        }
        "create" => {
            require_editor(role)?;
            let req: CreateCompressionStorageRequest =
                serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            let rec = create_compression_storage_inner(state, req)?;
            Ok(json!(rec))
        }
        "delete" => {
            require_editor(role)?;
            let del: DeleteByIdArgs = serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            delete_compression_storage_inner(state, del.id)
        }
        _ => Err((StatusCode::BAD_REQUEST, "action must be list, create, or delete".to_string())),
    }
}

pub(crate) fn mcp_manage_hydrogen_dispenser_pipeline(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let (action, rest) = split_mcp_action(args)?;
    match action.as_str() {
        "list" => {
            let _: EmptyListArgs = serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            list_dispenser_pipelines_inner(state)
        }
        "create" => {
            require_editor(role)?;
            let req: CreateDispenserPipelineRequest = serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            let rec = create_dispenser_pipeline_inner(state, req)?;
            Ok(json!(rec))
        }
        "delete" => {
            require_editor(role)?;
            let del: DeleteByIdArgs = serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            delete_dispenser_pipeline_inner(state, del.id)
        }
        _ => Err((StatusCode::BAD_REQUEST, "action must be list, create, or delete".to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phase105_unit_physics_boundaries() {
        let el = compute_electrolyzer_bay(&CreateElectrolyzerBayRequest {
            name: "Boundary-EL".to_string(),
            electrolyzer_type: "pem".to_string(),
            stack_power_mw: 20.0,
            specific_energy_kwh_kg: 58.0,
            operating_pressure_bar: 30.0,
            bay_volume_m3: 2400.0,
            ventilation_ach: 12.0,
            credible_leak_nm3_h: 288.0,
            locked: false,
        })
        .expect("el boundary");
        assert!(el.iso22734_compliant);

        let hc = compute_compression_storage(&CreateCompressionStorageRequest {
            name: "Boundary-HC".to_string(),
            compressor_type: "diaphragm_oil_free".to_string(),
            mass_flow_kg_h: 400.0,
            suction_pressure_bar: 30.0,
            discharge_pressure_bar: 900.0,
            stages: 4,
            suction_temp_c: 25.0,
            isentropic_efficiency_pct: 70.0,
            storage_volume_m3: 45.0,
            setback_distance_m: 15.0,
            locked: false,
        })
        .expect("hc boundary");
        // At eta=70%, 4 stages: delta_t = 298.15 * (30^0.25^0.288256 - 1) / 0.70 = 118.3 K -> T_out = 143.3 C > 135 C
        assert!(!hc.nfpa2_compliant);

        let hd = compute_dispenser_pipeline(&CreateDispenserPipelineRequest {
            name: "Boundary-HD".to_string(),
            fueling_protocol: "sae_j2601_h70_t40".to_string(),
            dispense_rate_kg_min: 3.6,
            precooling_temp_c: -33.0,
            pipe_od_mm: 60.3,
            pipe_wall_mm: 11.09,
            design_pressure_bar: 875.0,
            smys_mpa: 450.0,
            material_performance_factor: 0.9,
            gas_velocity_m_s: 20.0,
            locked: false,
        })
        .expect("hd boundary");
        assert!(hd.asme_b31_12_compliant);

        // Non-finite (NaN / +Inf / -Inf) rejected across every numeric f64 field of EL (6), HC (7), and HD (8)
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let base_el = CreateElectrolyzerBayRequest {
                name: "Bad-EL".to_string(),
                electrolyzer_type: "pem".to_string(),
                stack_power_mw: 20.0,
                specific_energy_kwh_kg: 52.0,
                operating_pressure_bar: 30.0,
                bay_volume_m3: 2400.0,
                ventilation_ach: 15.0,
                credible_leak_nm3_h: 250.0,
                locked: false,
            };
            for f in 0..6 {
                let mut r = base_el.clone();
                match f {
                    0 => r.stack_power_mw = bad,
                    1 => r.specific_energy_kwh_kg = bad,
                    2 => r.operating_pressure_bar = bad,
                    3 => r.bay_volume_m3 = bad,
                    4 => r.ventilation_ach = bad,
                    _ => r.credible_leak_nm3_h = bad,
                }
                assert_eq!(compute_electrolyzer_bay(&r).unwrap_err().0, StatusCode::BAD_REQUEST);
            }

            let base_hc = CreateCompressionStorageRequest {
                name: "Bad-HC".to_string(),
                compressor_type: "diaphragm_oil_free".to_string(),
                mass_flow_kg_h: 400.0,
                suction_pressure_bar: 30.0,
                discharge_pressure_bar: 900.0,
                stages: 4,
                suction_temp_c: 25.0,
                isentropic_efficiency_pct: 78.0,
                storage_volume_m3: 45.0,
                setback_distance_m: 18.0,
                locked: false,
            };
            for f in 0..7 {
                let mut r = base_hc.clone();
                match f {
                    0 => r.mass_flow_kg_h = bad,
                    1 => r.suction_pressure_bar = bad,
                    2 => r.discharge_pressure_bar = bad,
                    3 => r.suction_temp_c = bad,
                    4 => r.isentropic_efficiency_pct = bad,
                    5 => r.storage_volume_m3 = bad,
                    _ => r.setback_distance_m = bad,
                }
                assert_eq!(compute_compression_storage(&r).unwrap_err().0, StatusCode::BAD_REQUEST);
            }

            let base_hd = CreateDispenserPipelineRequest {
                name: "Bad-HD".to_string(),
                fueling_protocol: "sae_j2601_h70_t40".to_string(),
                dispense_rate_kg_min: 3.6,
                precooling_temp_c: -40.0,
                pipe_od_mm: 60.3,
                pipe_wall_mm: 8.74,
                design_pressure_bar: 875.0,
                smys_mpa: 450.0,
                material_performance_factor: 0.9,
                gas_velocity_m_s: 14.0,
                locked: false,
            };
            for f in 0..8 {
                let mut r = base_hd.clone();
                match f {
                    0 => r.dispense_rate_kg_min = bad,
                    1 => r.precooling_temp_c = bad,
                    2 => r.pipe_od_mm = bad,
                    3 => r.pipe_wall_mm = bad,
                    4 => r.design_pressure_bar = bad,
                    5 => r.smys_mpa = bad,
                    6 => r.material_performance_factor = bad,
                    _ => r.gas_velocity_m_s = bad,
                }
                assert_eq!(compute_dispenser_pipeline(&r).unwrap_err().0, StatusCode::BAD_REQUEST);
            }
        }
    }
}
