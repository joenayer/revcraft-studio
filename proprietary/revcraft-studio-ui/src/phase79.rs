//! Phase 79: Revit MEP Electrical Systems Suite (`237 -> 240` MCP tools).
//!
//! - Panelboards & Distribution (`EP`): `GET/POST/DELETE /api/studio/mep/panels`, MCP `#238 revcraft_manage_panels`
//!   (NEC 220 tiered demand factors, 3-phase / split-phase load balancing, 80% continuous breaker utilization & NEC 110.9 AIC fault-current checks).
//! - Lighting Fixtures & Circuits (`LT`): `GET/POST/DELETE /api/studio/mep/lighting`, MCP `#239 revcraft_manage_lighting`
//!   (optional `host_panel_id` cascade/locked guards, IES lumen-method average illuminance, ASHRAE 90.1-2022 space-by-space LPD & 80% circuit checks).
//! - Conduits & Cable Trays (`CT`): `GET/POST/DELETE /api/studio/mep/conduits`, MCP `#240 revcraft_manage_conduits`
//!   (NEC Chapter 9 Table 1 / Article 392 fill-ratio caps, conductor ampacity & Table 8 75C voltage-drop <= 3%/5% checks).

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use revcraft_cloud_workshare::Role;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{StudioCommand, StudioState, require_studio_role};

pub const MAX_MEP_PANELS: usize = 512;
pub const MAX_MEP_LIGHTING_CIRCUITS: usize = 512;
pub const MAX_MEP_CONDUITS: usize = 512;

/// NEC Chapter 9 Table 8 effective conductor resistivity at 75°C (Ohm·mm²/m).
const COPPER_RESISTIVITY_75C: f64 = 0.0214;
const ALUMINUM_RESISTIVITY_75C: f64 = 0.0352;
/// NEC Chapter 9 Table 9 representative 60 Hz inductive reactance X_L (Ohm/m).
const MAGNETIC_RACEWAY_REACTANCE_OHM_M: f64 = 0.000164;
const NON_MAGNETIC_RACEWAY_REACTANCE_OHM_M: f64 = 0.000131;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MepPanelboard {
    pub id: u32,
    pub name: String,
    pub system_voltage_v: f64,
    pub phases: u8,
    pub main_breaker_a: f64,
    pub aic_rating_ka: f64,
    pub available_fault_ka: f64,
    pub phase_a_kva: f64,
    pub phase_b_kva: f64,
    pub phase_c_kva: f64,
    pub occupancy_kind: String,
    pub connected_load_kva: f64,
    pub demand_load_kva: f64,
    pub effective_demand_factor: f64,
    pub demand_current_a: f64,
    pub peak_phase_current_a: f64,
    pub breaker_utilization: f64,
    pub phase_imbalance_pct: f64,
    pub aic_compliant: bool,
    pub panel_compliant: bool,
    pub locked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MepLightingCircuit {
    pub id: u32,
    pub name: String,
    pub space_type: String,
    pub host_panel_id: Option<u32>,
    pub fixture_count: u32,
    pub lumens_per_fixture: f64,
    pub watts_per_fixture: f64,
    pub room_area_m2: f64,
    pub coefficient_of_utilization: f64,
    pub light_loss_factor: f64,
    pub circuit_voltage_v: f64,
    pub circuit_breaker_a: f64,
    pub average_illuminance_lux: f64,
    pub min_illuminance_lux: f64,
    pub total_power_w: f64,
    pub lpd_w_m2: f64,
    pub max_lpd_w_m2: f64,
    pub circuit_current_a: f64,
    pub circuit_utilization: f64,
    pub illuminance_compliant: bool,
    pub lpd_compliant: bool,
    pub lighting_compliant: bool,
    pub locked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MepConduitRun {
    pub id: u32,
    pub name: String,
    pub raceway_kind: String,
    pub circuit_role: String,
    pub conductor_material: String,
    pub phases: u8,
    pub system_voltage_v: f64,
    pub load_current_a: f64,
    pub conductor_ampacity_a: f64,
    pub length_m: f64,
    pub conductor_count: u32,
    pub conductor_area_mm2: f64,
    pub conductor_outer_area_mm2: f64,
    pub raceway_inner_area_mm2: f64,
    pub power_factor: f64,
    pub fill_ratio_pct: f64,
    pub max_fill_ratio_pct: f64,
    pub resistance_ohm: f64,
    pub reactance_ohm: f64,
    pub voltage_drop_v: f64,
    pub voltage_drop_pct: f64,
    pub max_voltage_drop_pct: f64,
    pub ampacity_adjustment_factor: f64,
    pub adjusted_ampacity_a: f64,
    pub ampacity_utilization: f64,
    pub fill_compliant: bool,
    pub voltage_drop_compliant: bool,
    pub ampacity_compliant: bool,
    pub conduit_compliant: bool,
    pub locked: bool,
}

fn validate_short_text(field: &str, raw: &str, max_len: usize) -> Result<String, (StatusCode, String)> {
    if raw.chars().any(char::is_control) {
        return Err((StatusCode::BAD_REQUEST, format!("{field} contains control characters")));
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > max_len {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must be 1..={max_len} characters")));
    }
    Ok(trimmed.to_string())
}

fn validate_finite_range(field: &str, val: f64, min: f64, max: f64) -> Result<f64, (StatusCode, String)> {
    if !val.is_finite() || val < min || val > max {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must be finite and within {min}..={max}")));
    }
    Ok(val)
}

fn normalize_action(raw: &str) -> Result<String, (StatusCode, String)> {
    if raw.chars().any(char::is_control) {
        return Err((StatusCode::BAD_REQUEST, "action contains control characters".to_string()));
    }
    Ok(raw.trim().to_ascii_lowercase())
}

fn normalize_occupancy_kind(raw: &str) -> Result<String, (StatusCode, String)> {
    if raw.chars().any(char::is_control) {
        return Err((StatusCode::BAD_REQUEST, "occupancy_kind contains control characters".to_string()));
    }
    let k = raw.trim().to_ascii_lowercase();
    match k.as_str() {
        "office" | "retail" | "residential" | "industrial" | "healthcare" => Ok(k),
        _ => Err((StatusCode::BAD_REQUEST, format!("unsupported occupancy_kind '{k}'"))),
    }
}

fn normalize_space_type(raw: &str) -> Result<String, (StatusCode, String)> {
    if raw.chars().any(char::is_control) {
        return Err((StatusCode::BAD_REQUEST, "space_type contains control characters".to_string()));
    }
    let k = raw.trim().to_ascii_lowercase();
    match k.as_str() {
        "office" | "corridor" | "classroom" | "warehouse" | "lobby" | "retail" => Ok(k),
        _ => Err((StatusCode::BAD_REQUEST, format!("unsupported space_type '{k}'"))),
    }
}

fn normalize_raceway_kind(raw: &str) -> Result<String, (StatusCode, String)> {
    if raw.chars().any(char::is_control) {
        return Err((StatusCode::BAD_REQUEST, "raceway_kind contains control characters".to_string()));
    }
    let k = raw.trim().to_ascii_lowercase();
    match k.as_str() {
        "emt" | "pvc_sch40" | "rmc" | "cable_tray" => Ok(k),
        _ => Err((StatusCode::BAD_REQUEST, format!("unsupported raceway_kind '{k}'"))),
    }
}

fn normalize_circuit_role(raw: &str) -> Result<String, (StatusCode, String)> {
    if raw.chars().any(char::is_control) {
        return Err((StatusCode::BAD_REQUEST, "circuit_role contains control characters".to_string()));
    }
    let k = raw.trim().to_ascii_lowercase();
    match k.as_str() {
        "branch" | "feeder" | "combined" => Ok(k),
        _ => Err((StatusCode::BAD_REQUEST, format!("unsupported circuit_role '{k}'"))),
    }
}

fn normalize_conductor_material(raw: &str) -> Result<String, (StatusCode, String)> {
    if raw.chars().any(char::is_control) {
        return Err((StatusCode::BAD_REQUEST, "conductor_material contains control characters".to_string()));
    }
    let k = raw.trim().to_ascii_lowercase();
    match k.as_str() {
        "copper" | "aluminum" => Ok(k),
        _ => Err((StatusCode::BAD_REQUEST, format!("unsupported conductor_material '{k}'"))),
    }
}

fn next_id(ids: impl Iterator<Item = u32>) -> Result<u32, (StatusCode, String)> {
    ids.max().unwrap_or(0).checked_add(1).ok_or_else(|| (StatusCode::BAD_REQUEST, "identifier overflow".to_string()))
}

/// NEC 2023 Article 220 demand factors:
/// - `residential` / `healthcare` / `retail` / `industrial`: Table 220.45 general lighting / feeder demand tiers.
/// - `office`: Table 220.44 non-dwelling receptacle demand tier (first 10 kVA @ 100%, remainder @ 50%).
fn nec220_demand_load_kva(occupancy_kind: &str, connected_kva: f64) -> f64 {
    match occupancy_kind {
        // NEC 2023 Table 220.45 Dwelling Units: first 3 kVA @ 100%, next 117 kVA @ 35%, >120 kVA @ 25%
        "residential" => {
            let t1 = connected_kva.min(3.0);
            let t2 = (connected_kva - 3.0).clamp(0.0, 117.0) * 0.35;
            let t3 = (connected_kva - 120.0).max(0.0) * 0.25;
            t1 + t2 + t3
        }
        // NEC 2023 Table 220.45 Hospitals: first 50 kVA @ 40%, >50 kVA @ 20%
        "healthcare" => {
            let t1 = connected_kva.min(50.0) * 0.40;
            let t2 = (connected_kva - 50.0).max(0.0) * 0.20;
            t1 + t2
        }
        // NEC 2023 Table 220.44 Non-dwelling receptacles: first 10 kVA @ 100%, remainder @ 50%
        "office" => {
            let t1 = connected_kva.min(10.0);
            let t2 = (connected_kva - 10.0).max(0.0) * 0.50;
            t1 + t2
        }
        // NEC 2023 Table 220.45 "All Others" (retail / industrial): 100%
        _ => connected_kva,
    }
}

/// NEC 2023 Table 310.15(C)(1) conductor bundling ampacity adjustment factor.
fn nec310_15_c1_adjustment_factor(conductor_count: u32) -> f64 {
    match conductor_count {
        0..=3 => 1.00,
        4..=6 => 0.80,
        7..=9 => 0.70,
        10..=20 => 0.50,
        21..=30 => 0.45,
        31..=40 => 0.40,
        _ => 0.35,
    }
}

fn ies_ashrae901_space_targets(space_type: &str) -> (f64, f64) {
    // (min_illuminance_lux [IES], max_lpd_w_m2 [ASHRAE 90.1-2022 Table 9.6.1])
    match space_type {
        "office" => (300.0, 7.97),
        "corridor" => (100.0, 4.41),
        "classroom" => (300.0, 7.64),
        "warehouse" => (150.0, 4.84),
        "lobby" => (150.0, 9.04),
        // ASHRAE 90.1-2022 Table 9.6.1 Retail Sales Area: 1.05 W/ft² = 11.30 W/m²
        "retail" => (500.0, 11.30),
        _ => (300.0, 7.97),
    }
}

fn default_cu() -> f64 {
    0.70
}

fn default_llf() -> f64 {
    0.80
}

fn default_circuit_voltage_v() -> f64 {
    277.0
}

fn default_circuit_breaker_a() -> f64 {
    20.0
}

fn default_power_factor() -> f64 {
    0.90
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreatePanelRequest {
    pub name: String,
    pub system_voltage_v: f64,
    pub phases: u8,
    pub main_breaker_a: f64,
    pub aic_rating_ka: f64,
    pub available_fault_ka: f64,
    pub phase_a_kva: f64,
    pub phase_b_kva: f64,
    #[serde(default)]
    pub phase_c_kva: f64,
    pub occupancy_kind: String,
    #[serde(default)]
    pub locked: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateLightingRequest {
    pub name: String,
    pub space_type: String,
    #[serde(default)]
    pub host_panel_id: Option<u32>,
    pub fixture_count: u32,
    pub lumens_per_fixture: f64,
    pub watts_per_fixture: f64,
    pub room_area_m2: f64,
    #[serde(default = "default_cu")]
    pub coefficient_of_utilization: f64,
    #[serde(default = "default_llf")]
    pub light_loss_factor: f64,
    #[serde(default = "default_circuit_voltage_v")]
    pub circuit_voltage_v: f64,
    #[serde(default = "default_circuit_breaker_a")]
    pub circuit_breaker_a: f64,
    #[serde(default)]
    pub locked: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateConduitRequest {
    pub name: String,
    pub raceway_kind: String,
    pub circuit_role: String,
    pub conductor_material: String,
    pub phases: u8,
    pub system_voltage_v: f64,
    pub load_current_a: f64,
    pub conductor_ampacity_a: f64,
    pub length_m: f64,
    pub conductor_count: u32,
    pub conductor_area_mm2: f64,
    pub conductor_outer_area_mm2: f64,
    pub raceway_inner_area_mm2: f64,
    #[serde(default = "default_power_factor")]
    pub power_factor: f64,
    #[serde(default)]
    pub locked: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PanelMcpRequest {
    pub action: String,
    #[serde(default)]
    pub panel_id: Option<u32>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub system_voltage_v: Option<f64>,
    #[serde(default)]
    pub phases: Option<u8>,
    #[serde(default)]
    pub main_breaker_a: Option<f64>,
    #[serde(default)]
    pub aic_rating_ka: Option<f64>,
    #[serde(default)]
    pub available_fault_ka: Option<f64>,
    #[serde(default)]
    pub phase_a_kva: Option<f64>,
    #[serde(default)]
    pub phase_b_kva: Option<f64>,
    #[serde(default)]
    pub phase_c_kva: Option<f64>,
    #[serde(default)]
    pub occupancy_kind: Option<String>,
    #[serde(default)]
    pub locked: Option<bool>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LightingMcpRequest {
    pub action: String,
    #[serde(default)]
    pub lighting_id: Option<u32>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub space_type: Option<String>,
    #[serde(default)]
    pub host_panel_id: Option<u32>,
    #[serde(default)]
    pub fixture_count: Option<u32>,
    #[serde(default)]
    pub lumens_per_fixture: Option<f64>,
    #[serde(default)]
    pub watts_per_fixture: Option<f64>,
    #[serde(default)]
    pub room_area_m2: Option<f64>,
    #[serde(default)]
    pub coefficient_of_utilization: Option<f64>,
    #[serde(default)]
    pub light_loss_factor: Option<f64>,
    #[serde(default)]
    pub circuit_voltage_v: Option<f64>,
    #[serde(default)]
    pub circuit_breaker_a: Option<f64>,
    #[serde(default)]
    pub locked: Option<bool>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConduitMcpRequest {
    pub action: String,
    #[serde(default)]
    pub conduit_id: Option<u32>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub raceway_kind: Option<String>,
    #[serde(default)]
    pub circuit_role: Option<String>,
    #[serde(default)]
    pub conductor_material: Option<String>,
    #[serde(default)]
    pub phases: Option<u8>,
    #[serde(default)]
    pub system_voltage_v: Option<f64>,
    #[serde(default)]
    pub load_current_a: Option<f64>,
    #[serde(default)]
    pub conductor_ampacity_a: Option<f64>,
    #[serde(default)]
    pub length_m: Option<f64>,
    #[serde(default)]
    pub conductor_count: Option<u32>,
    #[serde(default)]
    pub conductor_area_mm2: Option<f64>,
    #[serde(default)]
    pub conductor_outer_area_mm2: Option<f64>,
    #[serde(default)]
    pub raceway_inner_area_mm2: Option<f64>,
    #[serde(default)]
    pub power_factor: Option<f64>,
    #[serde(default)]
    pub locked: Option<bool>,
}

pub(crate) fn create_panel_inner(state: &StudioState, req: CreatePanelRequest) -> Result<MepPanelboard, (StatusCode, String)> {
    let name = validate_short_text("name", &req.name, 80)?;
    let system_voltage_v = validate_finite_range("system_voltage_v", req.system_voltage_v, 110.0, 600.0)?;
    if req.phases != 1 && req.phases != 3 {
        return Err((StatusCode::BAD_REQUEST, "phases must be 1 or 3".to_string()));
    }
    let main_breaker_a = validate_finite_range("main_breaker_a", req.main_breaker_a, 15.0, 4000.0)?;
    let aic_rating_ka = validate_finite_range("aic_rating_ka", req.aic_rating_ka, 5.0, 200.0)?;
    let available_fault_ka = validate_finite_range("available_fault_ka", req.available_fault_ka, 0.5, 200.0)?;
    let phase_a_kva = validate_finite_range("phase_a_kva", req.phase_a_kva, 0.0, 2000.0)?;
    let phase_b_kva = validate_finite_range("phase_b_kva", req.phase_b_kva, 0.0, 2000.0)?;
    let phase_c_kva = validate_finite_range("phase_c_kva", req.phase_c_kva, 0.0, 2000.0)?;
    if req.phases == 1 && phase_c_kva > 0.0 {
        return Err((StatusCode::BAD_REQUEST, "phase_c_kva must be 0.0 for single-phase panelboards".to_string()));
    }
    let occupancy_kind = normalize_occupancy_kind(&req.occupancy_kind)?;

    let connected_load_kva = phase_a_kva + phase_b_kva + phase_c_kva;
    let demand_load_kva = nec220_demand_load_kva(&occupancy_kind, connected_load_kva);
    let effective_demand_factor = if connected_load_kva > 0.0 { demand_load_kva / connected_load_kva } else { 1.0 };
    let demand_current_a = if req.phases == 3 {
        (demand_load_kva * 1000.0) / (3.0_f64.sqrt() * system_voltage_v)
    } else {
        (demand_load_kva * 1000.0) / system_voltage_v
    };
    let peak_phase_current_a = if req.phases == 3 {
        let max_phase_kva = phase_a_kva.max(phase_b_kva).max(phase_c_kva);
        let v_ln = system_voltage_v / 3.0_f64.sqrt();
        (max_phase_kva * effective_demand_factor * 1000.0) / v_ln
    } else if phase_b_kva > 0.0 {
        let max_leg_kva = phase_a_kva.max(phase_b_kva);
        (max_leg_kva * effective_demand_factor * 1000.0) / (system_voltage_v * 0.5)
    } else {
        (phase_a_kva * effective_demand_factor * 1000.0) / system_voltage_v
    };
    let breaker_utilization = peak_phase_current_a / main_breaker_a;

    let phase_imbalance_pct = if req.phases == 3 {
        let avg = connected_load_kva / 3.0;
        if avg > 0.0 {
            let max_dev = (phase_a_kva - avg).abs().max((phase_b_kva - avg).abs()).max((phase_c_kva - avg).abs());
            (max_dev / avg) * 100.0
        } else {
            0.0
        }
    } else if phase_b_kva > 0.0 {
        let avg = (phase_a_kva + phase_b_kva) / 2.0;
        if avg > 0.0 { ((phase_a_kva - avg).abs() / avg) * 100.0 } else { 0.0 }
    } else {
        0.0
    };

    let aic_compliant = aic_rating_ka >= available_fault_ka - 1e-9;
    let panel_compliant = breaker_utilization <= 0.80 + 1e-9 && phase_imbalance_pct <= 20.0 + 1e-9 && aic_compliant;

    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    if cat.mep_panels.len() >= MAX_MEP_PANELS {
        return Err((StatusCode::BAD_REQUEST, format!("panelboard cap reached ({MAX_MEP_PANELS})")));
    }
    let id = next_id(cat.mep_panels.iter().map(|p| p.id))?;
    let panel = MepPanelboard {
        id,
        name,
        system_voltage_v,
        phases: req.phases,
        main_breaker_a,
        aic_rating_ka,
        available_fault_ka,
        phase_a_kva,
        phase_b_kva,
        phase_c_kva,
        occupancy_kind,
        connected_load_kva,
        demand_load_kva,
        effective_demand_factor,
        demand_current_a,
        peak_phase_current_a,
        breaker_utilization,
        phase_imbalance_pct,
        aic_compliant,
        panel_compliant,
        locked: req.locked,
    };
    let before = cat.mep_panels.clone();
    cat.mep_panels.push(panel.clone());
    let after = cat.mep_panels.clone();
    hist.push_undo(StudioCommand::SetMepPanels { before, after, before_lighting: None, after_lighting: None });
    Ok(panel)
}

pub(crate) fn delete_panel_inner(state: &StudioState, panel_id: u32) -> Result<usize, (StatusCode, String)> {
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let idx = cat
        .mep_panels
        .iter()
        .position(|p| p.id == panel_id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("panelboard #{panel_id} not found")))?;
    if cat.mep_panels[idx].locked {
        return Err((StatusCode::CONFLICT, format!("panelboard #{panel_id} is locked")));
    }
    if cat.mep_lighting_circuits.iter().any(|l| l.host_panel_id == Some(panel_id) && l.locked) {
        return Err((StatusCode::CONFLICT, format!("panelboard #{panel_id} hosts a locked lighting circuit")));
    }
    let before = cat.mep_panels.clone();
    let before_lighting = cat.mep_lighting_circuits.clone();
    cat.mep_panels.remove(idx);
    let before_lt_len = cat.mep_lighting_circuits.len();
    cat.mep_lighting_circuits.retain(|l| l.host_panel_id != Some(panel_id));
    let pruned = before_lt_len.saturating_sub(cat.mep_lighting_circuits.len());
    let after = cat.mep_panels.clone();
    let after_lighting = if pruned > 0 { Some(cat.mep_lighting_circuits.clone()) } else { None };
    hist.push_undo(StudioCommand::SetMepPanels {
        before,
        after,
        before_lighting: if pruned > 0 { Some(before_lighting) } else { None },
        after_lighting,
    });
    Ok(pruned)
}

pub(crate) fn create_lighting_inner(state: &StudioState, req: CreateLightingRequest) -> Result<MepLightingCircuit, (StatusCode, String)> {
    let name = validate_short_text("name", &req.name, 80)?;
    let space_type = normalize_space_type(&req.space_type)?;
    if req.fixture_count == 0 || req.fixture_count > 5000 {
        return Err((StatusCode::BAD_REQUEST, "fixture_count must be within 1..=5000".to_string()));
    }
    let lumens_per_fixture = validate_finite_range("lumens_per_fixture", req.lumens_per_fixture, 100.0, 150_000.0)?;
    let watts_per_fixture = validate_finite_range("watts_per_fixture", req.watts_per_fixture, 1.0, 2000.0)?;
    let room_area_m2 = validate_finite_range("room_area_m2", req.room_area_m2, 1.0, 50_000.0)?;
    let coefficient_of_utilization = validate_finite_range("coefficient_of_utilization", req.coefficient_of_utilization, 0.20, 0.95)?;
    let light_loss_factor = validate_finite_range("light_loss_factor", req.light_loss_factor, 0.50, 1.00)?;
    let circuit_voltage_v = validate_finite_range("circuit_voltage_v", req.circuit_voltage_v, 110.0, 480.0)?;
    let circuit_breaker_a = validate_finite_range("circuit_breaker_a", req.circuit_breaker_a, 15.0, 60.0)?;

    let (min_illuminance_lux, max_lpd_w_m2) = ies_ashrae901_space_targets(&space_type);
    let average_illuminance_lux =
        (f64::from(req.fixture_count) * lumens_per_fixture * coefficient_of_utilization * light_loss_factor) / room_area_m2;
    let total_power_w = f64::from(req.fixture_count) * watts_per_fixture;
    let lpd_w_m2 = total_power_w / room_area_m2;
    let circuit_current_a = total_power_w / circuit_voltage_v;
    let circuit_utilization = circuit_current_a / circuit_breaker_a;
    let illuminance_compliant = average_illuminance_lux >= min_illuminance_lux - 1e-9;
    let lpd_compliant = lpd_w_m2 <= max_lpd_w_m2 + 1e-9;
    let lighting_compliant = illuminance_compliant && lpd_compliant && circuit_utilization <= 0.80 + 1e-9;

    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    if cat.mep_lighting_circuits.len() >= MAX_MEP_LIGHTING_CIRCUITS {
        return Err((StatusCode::BAD_REQUEST, format!("lighting circuit cap reached ({MAX_MEP_LIGHTING_CIRCUITS})")));
    }
    if let Some(pid) = req.host_panel_id
        && !cat.mep_panels.iter().any(|p| p.id == pid)
    {
        return Err((StatusCode::NOT_FOUND, format!("host panelboard #{pid} not found")));
    }
    let id = next_id(cat.mep_lighting_circuits.iter().map(|l| l.id))?;
    let circuit = MepLightingCircuit {
        id,
        name,
        space_type,
        host_panel_id: req.host_panel_id,
        fixture_count: req.fixture_count,
        lumens_per_fixture,
        watts_per_fixture,
        room_area_m2,
        coefficient_of_utilization,
        light_loss_factor,
        circuit_voltage_v,
        circuit_breaker_a,
        average_illuminance_lux,
        min_illuminance_lux,
        total_power_w,
        lpd_w_m2,
        max_lpd_w_m2,
        circuit_current_a,
        circuit_utilization,
        illuminance_compliant,
        lpd_compliant,
        lighting_compliant,
        locked: req.locked,
    };
    let before = cat.mep_lighting_circuits.clone();
    cat.mep_lighting_circuits.push(circuit.clone());
    let after = cat.mep_lighting_circuits.clone();
    hist.push_undo(StudioCommand::SetMepLightingCircuits { before, after });
    Ok(circuit)
}

pub(crate) fn delete_lighting_inner(state: &StudioState, lighting_id: u32) -> Result<(), (StatusCode, String)> {
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let idx = cat
        .mep_lighting_circuits
        .iter()
        .position(|l| l.id == lighting_id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("lighting circuit #{lighting_id} not found")))?;
    if cat.mep_lighting_circuits[idx].locked {
        return Err((StatusCode::CONFLICT, format!("lighting circuit #{lighting_id} is locked")));
    }
    let before = cat.mep_lighting_circuits.clone();
    cat.mep_lighting_circuits.remove(idx);
    let after = cat.mep_lighting_circuits.clone();
    hist.push_undo(StudioCommand::SetMepLightingCircuits { before, after });
    Ok(())
}

pub(crate) fn create_conduit_inner(state: &StudioState, req: CreateConduitRequest) -> Result<MepConduitRun, (StatusCode, String)> {
    let name = validate_short_text("name", &req.name, 80)?;
    let raceway_kind = normalize_raceway_kind(&req.raceway_kind)?;
    let circuit_role = normalize_circuit_role(&req.circuit_role)?;
    let conductor_material = normalize_conductor_material(&req.conductor_material)?;
    if req.phases != 1 && req.phases != 3 {
        return Err((StatusCode::BAD_REQUEST, "phases must be 1 or 3".to_string()));
    }
    let system_voltage_v = validate_finite_range("system_voltage_v", req.system_voltage_v, 110.0, 600.0)?;
    let load_current_a = validate_finite_range("load_current_a", req.load_current_a, 0.5, 2000.0)?;
    let conductor_ampacity_a = validate_finite_range("conductor_ampacity_a", req.conductor_ampacity_a, 10.0, 3000.0)?;
    let length_m = validate_finite_range("length_m", req.length_m, 0.5, 500.0)?;
    if req.conductor_count == 0 || req.conductor_count > 200 {
        return Err((StatusCode::BAD_REQUEST, "conductor_count must be within 1..=200".to_string()));
    }
    let conductor_area_mm2 = validate_finite_range("conductor_area_mm2", req.conductor_area_mm2, 1.5, 500.0)?;
    let conductor_outer_area_mm2 = validate_finite_range("conductor_outer_area_mm2", req.conductor_outer_area_mm2, 2.0, 800.0)?;
    if conductor_outer_area_mm2 < conductor_area_mm2 {
        return Err((StatusCode::BAD_REQUEST, "conductor_outer_area_mm2 must be >= conductor_area_mm2".to_string()));
    }
    let raceway_inner_area_mm2 = validate_finite_range("raceway_inner_area_mm2", req.raceway_inner_area_mm2, 50.0, 200_000.0)?;
    let power_factor = validate_finite_range("power_factor", req.power_factor, 0.50, 1.00)?;

    let fill_ratio_pct = ((f64::from(req.conductor_count) * conductor_outer_area_mm2) / raceway_inner_area_mm2) * 100.0;
    let max_fill_ratio_pct = if raceway_kind == "cable_tray" {
        50.0
    } else {
        match req.conductor_count {
            1 => 53.0,
            2 => 31.0,
            _ => 40.0,
        }
    };
    let rho = if conductor_material == "copper" { COPPER_RESISTIVITY_75C } else { ALUMINUM_RESISTIVITY_75C };
    let resistance_ohm = (rho * length_m) / conductor_area_mm2;
    let x_per_m = if raceway_kind == "emt" || raceway_kind == "rmc" {
        MAGNETIC_RACEWAY_REACTANCE_OHM_M
    } else {
        NON_MAGNETIC_RACEWAY_REACTANCE_OHM_M
    };
    let reactance_ohm = x_per_m * length_m;
    let sin_theta = (1.0 - power_factor * power_factor).max(0.0).sqrt();
    let effective_z_ohm = resistance_ohm * power_factor + reactance_ohm * sin_theta;
    let phase_mult = if req.phases == 3 { 3.0_f64.sqrt() } else { 2.0 };
    let voltage_drop_v = phase_mult * load_current_a * effective_z_ohm;
    let voltage_drop_pct = (voltage_drop_v / system_voltage_v) * 100.0;
    let max_voltage_drop_pct = if circuit_role == "combined" { 5.0 } else { 3.0 };
    let ampacity_adjustment_factor = nec310_15_c1_adjustment_factor(req.conductor_count);
    let adjusted_ampacity_a = conductor_ampacity_a * ampacity_adjustment_factor;
    let ampacity_utilization = load_current_a / adjusted_ampacity_a;

    let fill_compliant = fill_ratio_pct <= max_fill_ratio_pct + 1e-9;
    let voltage_drop_compliant = voltage_drop_pct <= max_voltage_drop_pct + 1e-9;
    let ampacity_compliant = load_current_a <= adjusted_ampacity_a + 1e-9;
    let conduit_compliant = fill_compliant && voltage_drop_compliant && ampacity_compliant;

    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    if cat.mep_conduits.len() >= MAX_MEP_CONDUITS {
        return Err((StatusCode::BAD_REQUEST, format!("conduit cap reached ({MAX_MEP_CONDUITS})")));
    }
    let id = next_id(cat.mep_conduits.iter().map(|c| c.id))?;
    let conduit = MepConduitRun {
        id,
        name,
        raceway_kind,
        circuit_role,
        conductor_material,
        phases: req.phases,
        system_voltage_v,
        load_current_a,
        conductor_ampacity_a,
        length_m,
        conductor_count: req.conductor_count,
        conductor_area_mm2,
        conductor_outer_area_mm2,
        raceway_inner_area_mm2,
        power_factor,
        fill_ratio_pct,
        max_fill_ratio_pct,
        resistance_ohm,
        reactance_ohm,
        voltage_drop_v,
        voltage_drop_pct,
        max_voltage_drop_pct,
        ampacity_adjustment_factor,
        adjusted_ampacity_a,
        ampacity_utilization,
        fill_compliant,
        voltage_drop_compliant,
        ampacity_compliant,
        conduit_compliant,
        locked: req.locked,
    };
    let before = cat.mep_conduits.clone();
    cat.mep_conduits.push(conduit.clone());
    let after = cat.mep_conduits.clone();
    hist.push_undo(StudioCommand::SetMepConduits { before, after });
    Ok(conduit)
}

pub(crate) fn delete_conduit_inner(state: &StudioState, conduit_id: u32) -> Result<(), (StatusCode, String)> {
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let idx = cat
        .mep_conduits
        .iter()
        .position(|c| c.id == conduit_id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("conduit run #{conduit_id} not found")))?;
    if cat.mep_conduits[idx].locked {
        return Err((StatusCode::CONFLICT, format!("conduit run #{conduit_id} is locked")));
    }
    let before = cat.mep_conduits.clone();
    cat.mep_conduits.remove(idx);
    let after = cat.mep_conduits.clone();
    hist.push_undo(StudioCommand::SetMepConduits { before, after });
    Ok(())
}

// -----------------------------------------------------------------------------
// HTTP Handlers
// -----------------------------------------------------------------------------

pub(crate) async fn api_list_panels(State(state): State<StudioState>, headers: HeaderMap) -> impl IntoResponse {
    if let Err(resp) = require_studio_role(&state, &headers, Role::Viewer) {
        return resp.into_response();
    }
    let Ok(cat) = state.catalog.read() else {
        return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": "catalog lock poisoned" }))).into_response();
    };
    (
        StatusCode::OK,
        Json(json!({
            "panels": cat.mep_panels,
            "total_panels": cat.mep_panels.len(),
            "compliant_panels": cat.mep_panels.iter().filter(|p| p.panel_compliant).count(),
        })),
    )
        .into_response()
}

pub(crate) async fn api_create_panel(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreatePanelRequest>,
) -> impl IntoResponse {
    if let Err(resp) = require_studio_role(&state, &headers, Role::Editor) {
        return resp.into_response();
    }
    match create_panel_inner(&state, req) {
        Ok(panel) => (StatusCode::CREATED, Json(json!({ "panel": panel }))).into_response(),
        Err((code, msg)) => (code, Json(json!({ "error": msg }))).into_response(),
    }
}

pub(crate) async fn api_delete_panel(State(state): State<StudioState>, headers: HeaderMap, Path(id): Path<u32>) -> impl IntoResponse {
    if let Err(resp) = require_studio_role(&state, &headers, Role::Editor) {
        return resp.into_response();
    }
    match delete_panel_inner(&state, id) {
        Ok(pruned) => (StatusCode::OK, Json(json!({ "deleted_panel_id": id, "pruned_lighting_circuits": pruned }))).into_response(),
        Err((code, msg)) => (code, Json(json!({ "error": msg }))).into_response(),
    }
}

pub(crate) async fn api_list_lighting(State(state): State<StudioState>, headers: HeaderMap) -> impl IntoResponse {
    if let Err(resp) = require_studio_role(&state, &headers, Role::Viewer) {
        return resp.into_response();
    }
    let Ok(cat) = state.catalog.read() else {
        return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": "catalog lock poisoned" }))).into_response();
    };
    (
        StatusCode::OK,
        Json(json!({
            "lighting_circuits": cat.mep_lighting_circuits,
            "total_lighting_circuits": cat.mep_lighting_circuits.len(),
            "compliant_lighting_circuits": cat.mep_lighting_circuits.iter().filter(|l| l.lighting_compliant).count(),
        })),
    )
        .into_response()
}

pub(crate) async fn api_create_lighting(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateLightingRequest>,
) -> impl IntoResponse {
    if let Err(resp) = require_studio_role(&state, &headers, Role::Editor) {
        return resp.into_response();
    }
    match create_lighting_inner(&state, req) {
        Ok(circuit) => (StatusCode::CREATED, Json(json!({ "lighting_circuit": circuit }))).into_response(),
        Err((code, msg)) => (code, Json(json!({ "error": msg }))).into_response(),
    }
}

pub(crate) async fn api_delete_lighting(State(state): State<StudioState>, headers: HeaderMap, Path(id): Path<u32>) -> impl IntoResponse {
    if let Err(resp) = require_studio_role(&state, &headers, Role::Editor) {
        return resp.into_response();
    }
    match delete_lighting_inner(&state, id) {
        Ok(()) => (StatusCode::OK, Json(json!({ "deleted_lighting_id": id }))).into_response(),
        Err((code, msg)) => (code, Json(json!({ "error": msg }))).into_response(),
    }
}

pub(crate) async fn api_list_conduits(State(state): State<StudioState>, headers: HeaderMap) -> impl IntoResponse {
    if let Err(resp) = require_studio_role(&state, &headers, Role::Viewer) {
        return resp.into_response();
    }
    let Ok(cat) = state.catalog.read() else {
        return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": "catalog lock poisoned" }))).into_response();
    };
    (
        StatusCode::OK,
        Json(json!({
            "conduits": cat.mep_conduits,
            "total_conduits": cat.mep_conduits.len(),
            "compliant_conduits": cat.mep_conduits.iter().filter(|c| c.conduit_compliant).count(),
        })),
    )
        .into_response()
}

pub(crate) async fn api_create_conduit(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateConduitRequest>,
) -> impl IntoResponse {
    if let Err(resp) = require_studio_role(&state, &headers, Role::Editor) {
        return resp.into_response();
    }
    match create_conduit_inner(&state, req) {
        Ok(conduit) => (StatusCode::CREATED, Json(json!({ "conduit": conduit }))).into_response(),
        Err((code, msg)) => (code, Json(json!({ "error": msg }))).into_response(),
    }
}

pub(crate) async fn api_delete_conduit(State(state): State<StudioState>, headers: HeaderMap, Path(id): Path<u32>) -> impl IntoResponse {
    if let Err(resp) = require_studio_role(&state, &headers, Role::Editor) {
        return resp.into_response();
    }
    match delete_conduit_inner(&state, id) {
        Ok(()) => (StatusCode::OK, Json(json!({ "deleted_conduit_id": id }))).into_response(),
        Err((code, msg)) => (code, Json(json!({ "error": msg }))).into_response(),
    }
}

// -----------------------------------------------------------------------------
// MCP Handlers (#238, #239, #240)
// -----------------------------------------------------------------------------

pub(crate) fn mcp_manage_panels(
    state: &StudioState,
    _actor: &str,
    role: Role,
    req: PanelMcpRequest,
) -> Result<(Value, String), (StatusCode, String)> {
    let action = normalize_action(&req.action)?;
    match action.as_str() {
        "list" => {
            let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
            let count = cat.mep_panels.len();
            let compliant = cat.mep_panels.iter().filter(|p| p.panel_compliant).count();
            Ok((
                json!({ "panels": cat.mep_panels, "total_panels": count, "compliant_panels": compliant }),
                format!("Listed {count} electrical panelboard(s) ({compliant} NEC 220 compliant)"),
            ))
        }
        "create" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "Editor or Admin role required to create panelboards".to_string()));
            }
            let create = CreatePanelRequest {
                name: req.name.ok_or_else(|| (StatusCode::BAD_REQUEST, "name is required".to_string()))?,
                system_voltage_v: req
                    .system_voltage_v
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "system_voltage_v is required".to_string()))?,
                phases: req.phases.unwrap_or(3),
                main_breaker_a: req.main_breaker_a.ok_or_else(|| (StatusCode::BAD_REQUEST, "main_breaker_a is required".to_string()))?,
                aic_rating_ka: req.aic_rating_ka.unwrap_or(22.0),
                available_fault_ka: req.available_fault_ka.unwrap_or(10.0),
                phase_a_kva: req.phase_a_kva.unwrap_or(0.0),
                phase_b_kva: req.phase_b_kva.unwrap_or(0.0),
                phase_c_kva: req.phase_c_kva.unwrap_or(0.0),
                occupancy_kind: req.occupancy_kind.unwrap_or_else(|| "office".to_string()),
                locked: req.locked.unwrap_or(false),
            };
            let panel = create_panel_inner(state, create)?;
            let summary = format!(
                "Created panelboard #{} '{}' ({:.1} kVA demand, {:.1}% util, {:.1}% imbalance, compliant={})",
                panel.id,
                panel.name,
                panel.demand_load_kva,
                panel.breaker_utilization * 100.0,
                panel.phase_imbalance_pct,
                panel.panel_compliant
            );
            Ok((json!({ "panel": panel }), summary))
        }
        "delete" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "Editor or Admin role required to delete panelboards".to_string()));
            }
            let id = req.panel_id.ok_or_else(|| (StatusCode::BAD_REQUEST, "panel_id is required".to_string()))?;
            let pruned = delete_panel_inner(state, id)?;
            Ok((
                json!({ "deleted_panel_id": id, "pruned_lighting_circuits": pruned }),
                format!("Deleted panelboard #{id} (pruned {pruned} hosted lighting circuit(s))"),
            ))
        }
        _ => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{action}'; expected list|create|delete"))),
    }
}

pub(crate) fn mcp_manage_lighting(
    state: &StudioState,
    _actor: &str,
    role: Role,
    req: LightingMcpRequest,
) -> Result<(Value, String), (StatusCode, String)> {
    let action = normalize_action(&req.action)?;
    match action.as_str() {
        "list" => {
            let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
            let count = cat.mep_lighting_circuits.len();
            let compliant = cat.mep_lighting_circuits.iter().filter(|l| l.lighting_compliant).count();
            Ok((
                json!({
                    "lighting_circuits": cat.mep_lighting_circuits,
                    "total_lighting_circuits": count,
                    "compliant_lighting_circuits": compliant
                }),
                format!("Listed {count} lighting circuit(s) ({compliant} IES/ASHRAE 90.1 compliant)"),
            ))
        }
        "create" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "Editor or Admin role required to create lighting circuits".to_string()));
            }
            let create = CreateLightingRequest {
                name: req.name.ok_or_else(|| (StatusCode::BAD_REQUEST, "name is required".to_string()))?,
                space_type: req.space_type.unwrap_or_else(|| "office".to_string()),
                host_panel_id: req.host_panel_id,
                fixture_count: req.fixture_count.ok_or_else(|| (StatusCode::BAD_REQUEST, "fixture_count is required".to_string()))?,
                lumens_per_fixture: req
                    .lumens_per_fixture
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "lumens_per_fixture is required".to_string()))?,
                watts_per_fixture: req
                    .watts_per_fixture
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "watts_per_fixture is required".to_string()))?,
                room_area_m2: req.room_area_m2.ok_or_else(|| (StatusCode::BAD_REQUEST, "room_area_m2 is required".to_string()))?,
                coefficient_of_utilization: req.coefficient_of_utilization.unwrap_or_else(default_cu),
                light_loss_factor: req.light_loss_factor.unwrap_or_else(default_llf),
                circuit_voltage_v: req.circuit_voltage_v.unwrap_or_else(default_circuit_voltage_v),
                circuit_breaker_a: req.circuit_breaker_a.unwrap_or_else(default_circuit_breaker_a),
                locked: req.locked.unwrap_or(false),
            };
            let circuit = create_lighting_inner(state, create)?;
            let summary = format!(
                "Created lighting circuit #{} '{}' ({:.0} lux, {:.2} W/m2 LPD, compliant={})",
                circuit.id, circuit.name, circuit.average_illuminance_lux, circuit.lpd_w_m2, circuit.lighting_compliant
            );
            Ok((json!({ "lighting_circuit": circuit }), summary))
        }
        "delete" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "Editor or Admin role required to delete lighting circuits".to_string()));
            }
            let id = req.lighting_id.ok_or_else(|| (StatusCode::BAD_REQUEST, "lighting_id is required".to_string()))?;
            delete_lighting_inner(state, id)?;
            Ok((json!({ "deleted_lighting_id": id }), format!("Deleted lighting circuit #{id}")))
        }
        _ => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{action}'; expected list|create|delete"))),
    }
}

pub(crate) fn mcp_manage_conduits(
    state: &StudioState,
    _actor: &str,
    role: Role,
    req: ConduitMcpRequest,
) -> Result<(Value, String), (StatusCode, String)> {
    let action = normalize_action(&req.action)?;
    match action.as_str() {
        "list" => {
            let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
            let count = cat.mep_conduits.len();
            let compliant = cat.mep_conduits.iter().filter(|c| c.conduit_compliant).count();
            Ok((
                json!({ "conduits": cat.mep_conduits, "total_conduits": count, "compliant_conduits": compliant }),
                format!("Listed {count} conduit/tray run(s) ({compliant} NEC Ch. 9 compliant)"),
            ))
        }
        "create" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "Editor or Admin role required to create conduits".to_string()));
            }
            let create = CreateConduitRequest {
                name: req.name.ok_or_else(|| (StatusCode::BAD_REQUEST, "name is required".to_string()))?,
                raceway_kind: req.raceway_kind.unwrap_or_else(|| "emt".to_string()),
                circuit_role: req.circuit_role.unwrap_or_else(|| "branch".to_string()),
                conductor_material: req.conductor_material.unwrap_or_else(|| "copper".to_string()),
                phases: req.phases.unwrap_or(1),
                system_voltage_v: req
                    .system_voltage_v
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "system_voltage_v is required".to_string()))?,
                load_current_a: req.load_current_a.ok_or_else(|| (StatusCode::BAD_REQUEST, "load_current_a is required".to_string()))?,
                conductor_ampacity_a: req
                    .conductor_ampacity_a
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "conductor_ampacity_a is required".to_string()))?,
                length_m: req.length_m.ok_or_else(|| (StatusCode::BAD_REQUEST, "length_m is required".to_string()))?,
                conductor_count: req.conductor_count.ok_or_else(|| (StatusCode::BAD_REQUEST, "conductor_count is required".to_string()))?,
                conductor_area_mm2: req
                    .conductor_area_mm2
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "conductor_area_mm2 is required".to_string()))?,
                conductor_outer_area_mm2: req
                    .conductor_outer_area_mm2
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "conductor_outer_area_mm2 is required".to_string()))?,
                raceway_inner_area_mm2: req
                    .raceway_inner_area_mm2
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "raceway_inner_area_mm2 is required".to_string()))?,
                power_factor: req.power_factor.unwrap_or_else(default_power_factor),
                locked: req.locked.unwrap_or(false),
            };
            let conduit = create_conduit_inner(state, create)?;
            let summary = format!(
                "Created conduit #{} '{}' ({:.1}% fill, {:.2}% V-drop, compliant={})",
                conduit.id, conduit.name, conduit.fill_ratio_pct, conduit.voltage_drop_pct, conduit.conduit_compliant
            );
            Ok((json!({ "conduit": conduit }), summary))
        }
        "delete" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "Editor or Admin role required to delete conduits".to_string()));
            }
            let id = req.conduit_id.ok_or_else(|| (StatusCode::BAD_REQUEST, "conduit_id is required".to_string()))?;
            delete_conduit_inner(state, id)?;
            Ok((json!({ "deleted_conduit_id": id }), format!("Deleted conduit run #{id}")))
        }
        _ => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{action}'; expected list|create|delete"))),
    }
}
