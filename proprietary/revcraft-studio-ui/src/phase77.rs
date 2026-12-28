//! Phase 77: Revit MEP Mechanical / HVAC Systems Suite (`231 -> 234` MCP tools).
//!
//! - Duct Runs (`DT`): `GET/POST/DELETE /api/studio/mep/ducts`, MCP `#232 revcraft_manage_ducts`
//!   (ASHRAE Handbook Ch. 21 Altshul-Tsal friction loss, hydraulic diameter, velocity caps, aspect ratio).
//! - Air Terminals & Diffusers (`AT`): `GET/POST/DELETE /api/studio/mep/air-terminals`, MCP `#233 revcraft_manage_air_terminals`
//!   (optional `host_duct_id` cascade/locked guards, ADPI throw ratio, NC noise, CFM face velocity).
//! - Mechanical Equipment & AHUs (`ME`): `GET/POST/DELETE /api/studio/mep/equipment`, MCP `#234 revcraft_manage_mechanical_equipment`
//!   (ASHRAE 90.1 COP/EER, airflow balance ratio, external static pressure utilization).

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use revcraft_cloud_workshare::Role;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{StudioCommand, StudioState, require_studio_role};

pub const MAX_MEP_DUCTS: usize = 512;
pub const MAX_MEP_AIR_TERMINALS: usize = 512;
pub const MAX_MEP_EQUIPMENT: usize = 512;

const AIR_DENSITY_KG_M3: f64 = 1.204;
const AIR_KINEMATIC_VISCOSITY_M2_S: f64 = 1.516e-5;
const GALVANIZED_ROUGHNESS_M: f64 = 0.00009;
const COP_TO_EER: f64 = 3.412141633;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MepDuctRun {
    pub id: u32,
    pub name: String,
    pub duct_kind: String,
    pub width_mm: f64,
    pub height_mm: f64,
    pub length_m: f64,
    pub airflow_l_s: f64,
    pub hydraulic_diameter_mm: f64,
    pub velocity_m_s: f64,
    pub friction_loss_pa_m: f64,
    pub total_pressure_drop_pa: f64,
    pub aspect_ratio: f64,
    pub ashrae_duct_compliant: bool,
    pub locked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MepAirTerminal {
    pub id: u32,
    pub name: String,
    pub terminal_kind: String,
    pub host_duct_id: Option<u32>,
    pub airflow_cfm: f64,
    pub face_area_ft2: f64,
    pub throw_m: f64,
    pub characteristic_length_m: f64,
    pub nc_rating: f64,
    pub face_velocity_fpm: f64,
    pub throw_ratio: f64,
    pub terminal_compliant: bool,
    pub locked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MepMechanicalEquipment {
    pub id: u32,
    pub name: String,
    pub equipment_kind: String,
    pub cooling_capacity_kw: f64,
    pub heating_capacity_kw: f64,
    pub electrical_input_kw: f64,
    pub design_airflow_l_s: f64,
    pub connected_airflow_l_s: f64,
    pub external_static_pressure_pa: f64,
    pub system_pressure_drop_pa: f64,
    pub cop: f64,
    pub eer: f64,
    pub airflow_balance_ratio: f64,
    pub static_pressure_utilization: f64,
    pub equipment_compliant: bool,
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

fn normalize_duct_kind(raw: &str) -> Result<String, (StatusCode, String)> {
    if raw.chars().any(char::is_control) {
        return Err((StatusCode::BAD_REQUEST, "duct_kind contains control characters".to_string()));
    }
    let k = raw.trim().to_ascii_lowercase();
    match k.as_str() {
        "supply_main" | "return_main" | "exhaust_main" | "branch_run" | "fresh_air_intake" => Ok(k),
        _ => Err((StatusCode::BAD_REQUEST, format!("unsupported duct_kind '{k}'"))),
    }
}

fn normalize_terminal_kind(raw: &str) -> Result<String, (StatusCode, String)> {
    if raw.chars().any(char::is_control) {
        return Err((StatusCode::BAD_REQUEST, "terminal_kind contains control characters".to_string()));
    }
    let k = raw.trim().to_ascii_lowercase();
    match k.as_str() {
        "supply_diffuser" | "return_grille" | "exhaust_grille" | "linear_slot" | "jet_nozzle" => Ok(k),
        _ => Err((StatusCode::BAD_REQUEST, format!("unsupported terminal_kind '{k}'"))),
    }
}

fn normalize_equipment_kind(raw: &str) -> Result<String, (StatusCode, String)> {
    if raw.chars().any(char::is_control) {
        return Err((StatusCode::BAD_REQUEST, "equipment_kind contains control characters".to_string()));
    }
    let k = raw.trim().to_ascii_lowercase();
    match k.as_str() {
        "ahu" | "rtu" | "chiller" | "heat_pump" | "vav_box" => Ok(k),
        _ => Err((StatusCode::BAD_REQUEST, format!("unsupported equipment_kind '{k}'"))),
    }
}

// ---------------------------------------------------------------------------
// 1. Duct Runs (DT)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DuctCreateRequest {
    pub name: String,
    pub duct_kind: String,
    pub width_mm: f64,
    pub height_mm: f64,
    pub length_m: f64,
    pub airflow_l_s: f64,
    #[serde(default)]
    pub locked: bool,
}

pub fn list_ducts_inner(state: &StudioState) -> Value {
    let cat = state.catalog.read().unwrap_or_else(|e| e.into_inner());
    json!({
        "ducts": cat.mep_ducts,
        "total_ducts": cat.mep_ducts.len(),
    })
}

pub fn create_duct_inner(state: &StudioState, actor: &str, req: DuctCreateRequest) -> Result<Value, (StatusCode, String)> {
    let name = validate_short_text("name", &req.name, 80)?;
    let duct_kind = normalize_duct_kind(&req.duct_kind)?;
    let width_mm = validate_finite_range("width_mm", req.width_mm, 100.0, 3000.0)?;
    let height_mm = validate_finite_range("height_mm", req.height_mm, 100.0, 3000.0)?;
    let length_m = validate_finite_range("length_m", req.length_m, 0.5, 200.0)?;
    let airflow_l_s = validate_finite_range("airflow_l_s", req.airflow_l_s, 10.0, 50000.0)?;

    let hydraulic_diameter_mm = (2.0 * width_mm * height_mm) / (width_mm + height_mm);
    let dh_m = hydraulic_diameter_mm / 1000.0;
    let area_m2 = (width_mm / 1000.0) * (height_mm / 1000.0);
    let velocity_m_s = (airflow_l_s / 1000.0) / area_m2;
    let re = (velocity_m_s * dh_m) / AIR_KINEMATIC_VISCOSITY_M2_S;
    let f_prime = 0.11 * ((GALVANIZED_ROUGHNESS_M / dh_m) + (68.0 / re)).powf(0.25);
    let f = if f_prime >= 0.018 { f_prime } else { 0.85 * f_prime + 0.0028 };
    let friction_loss_pa_m = (f / dh_m) * 0.5 * AIR_DENSITY_KG_M3 * velocity_m_s * velocity_m_s;
    let total_pressure_drop_pa = friction_loss_pa_m * length_m;
    let aspect_ratio = width_mm.max(height_mm) / width_mm.min(height_mm);
    let max_velocity_m_s = if duct_kind == "branch_run" { 4.5 } else { 7.5 };
    let ashrae_duct_compliant = velocity_m_s <= max_velocity_m_s + 1e-9 && friction_loss_pa_m <= 1.0 + 1e-9 && aspect_ratio <= 4.0 + 1e-9;

    // Canonical lock order: history -> catalog
    let mut hist = state.history.write().unwrap_or_else(|e| e.into_inner());
    let mut cat = state.catalog.write().unwrap_or_else(|e| e.into_inner());
    if cat.mep_ducts.len() >= MAX_MEP_DUCTS {
        return Err((StatusCode::BAD_REQUEST, format!("duct limit reached ({MAX_MEP_DUCTS})")));
    }
    let next_id = cat
        .mep_ducts
        .iter()
        .map(|d| d.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "duct id overflow".to_string()))?;

    let before = cat.mep_ducts.clone();
    let item = MepDuctRun {
        id: next_id,
        name: name.clone(),
        duct_kind,
        width_mm,
        height_mm,
        length_m,
        airflow_l_s,
        hydraulic_diameter_mm,
        velocity_m_s,
        friction_loss_pa_m,
        total_pressure_drop_pa,
        aspect_ratio,
        ashrae_duct_compliant,
        locked: req.locked,
    };
    cat.mep_ducts.push(item.clone());
    let after = cat.mep_ducts.clone();
    let total = cat.mep_ducts.len();
    hist.push_undo(StudioCommand::MepDuctsChanged { before, after, before_terminals: None, after_terminals: None });
    drop(cat);
    drop(hist);
    state.emit_studio_event("mep_duct_created", actor, Some(next_id), Some(name));
    Ok(json!({ "duct": item, "total_ducts": total }))
}

pub fn delete_duct_inner(state: &StudioState, actor: &str, duct_id: u32) -> Result<Value, (StatusCode, String)> {
    // Canonical lock order: history -> catalog
    let mut hist = state.history.write().unwrap_or_else(|e| e.into_inner());
    let mut cat = state.catalog.write().unwrap_or_else(|e| e.into_inner());
    let Some(idx) = cat.mep_ducts.iter().position(|d| d.id == duct_id) else {
        return Err((StatusCode::NOT_FOUND, format!("duct #{duct_id} not found")));
    };
    if cat.mep_ducts[idx].locked {
        return Err((StatusCode::CONFLICT, format!("duct #{duct_id} is locked")));
    }
    if cat.mep_air_terminals.iter().any(|t| t.host_duct_id == Some(duct_id) && t.locked) {
        return Err((StatusCode::CONFLICT, format!("duct #{duct_id} hosts a locked air terminal")));
    }

    let before = cat.mep_ducts.clone();
    let before_terminals = cat.mep_air_terminals.clone();
    let _removed = cat.mep_ducts.remove(idx);
    let before_term_len = cat.mep_air_terminals.len();
    cat.mep_air_terminals.retain(|t| t.host_duct_id != Some(duct_id));
    let pruned_air_terminals = before_term_len.saturating_sub(cat.mep_air_terminals.len());
    let after = cat.mep_ducts.clone();
    let after_terminals = cat.mep_air_terminals.clone();
    let total = cat.mep_ducts.len();

    hist.push_undo(StudioCommand::MepDuctsChanged {
        before,
        after,
        before_terminals: Some(before_terminals),
        after_terminals: Some(after_terminals),
    });
    drop(cat);
    drop(hist);
    state.emit_studio_event("mep_duct_deleted", actor, Some(duct_id), Some(format!("pruned_air_terminals={pruned_air_terminals}")));
    Ok(json!({
        "deleted_duct_id": duct_id,
        "pruned_air_terminals": pruned_air_terminals,
        "total_ducts": total,
    }))
}

pub async fn api_list_ducts(State(state): State<StudioState>, headers: HeaderMap) -> impl IntoResponse {
    if let Err(resp) = require_studio_role(&state, &headers, Role::Viewer) {
        return resp.into_response();
    }
    (StatusCode::OK, Json(list_ducts_inner(&state))).into_response()
}

pub async fn api_create_duct(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<DuctCreateRequest>,
) -> impl IntoResponse {
    let principal = match require_studio_role(&state, &headers, Role::Editor) {
        Ok(p) => p,
        Err(resp) => return resp.into_response(),
    };
    match create_duct_inner(&state, &principal.user, req) {
        Ok(val) => (StatusCode::CREATED, Json(val)).into_response(),
        Err((st, msg)) => (st, Json(json!({ "error": msg }))).into_response(),
    }
}

pub async fn api_delete_duct(State(state): State<StudioState>, headers: HeaderMap, Path(duct_id): Path<u32>) -> impl IntoResponse {
    let principal = match require_studio_role(&state, &headers, Role::Editor) {
        Ok(p) => p,
        Err(resp) => return resp.into_response(),
    };
    match delete_duct_inner(&state, &principal.user, duct_id) {
        Ok(val) => (StatusCode::OK, Json(val)).into_response(),
        Err((st, msg)) => (st, Json(json!({ "error": msg }))).into_response(),
    }
}

// ---------------------------------------------------------------------------
// 2. Air Terminals & Diffusers (AT)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AirTerminalCreateRequest {
    pub name: String,
    pub terminal_kind: String,
    #[serde(default)]
    pub host_duct_id: Option<u32>,
    pub airflow_cfm: f64,
    pub face_area_ft2: f64,
    pub throw_m: f64,
    pub characteristic_length_m: f64,
    pub nc_rating: f64,
    #[serde(default)]
    pub locked: bool,
}

pub fn list_air_terminals_inner(state: &StudioState) -> Value {
    let cat = state.catalog.read().unwrap_or_else(|e| e.into_inner());
    json!({
        "air_terminals": cat.mep_air_terminals,
        "total_air_terminals": cat.mep_air_terminals.len(),
    })
}

pub fn create_air_terminal_inner(state: &StudioState, actor: &str, req: AirTerminalCreateRequest) -> Result<Value, (StatusCode, String)> {
    let name = validate_short_text("name", &req.name, 80)?;
    let terminal_kind = normalize_terminal_kind(&req.terminal_kind)?;
    let airflow_cfm = validate_finite_range("airflow_cfm", req.airflow_cfm, 10.0, 10000.0)?;
    let face_area_ft2 = validate_finite_range("face_area_ft2", req.face_area_ft2, 0.1, 50.0)?;
    let throw_m = validate_finite_range("throw_m", req.throw_m, 0.5, 30.0)?;
    let characteristic_length_m = validate_finite_range("characteristic_length_m", req.characteristic_length_m, 1.0, 40.0)?;
    let nc_rating = validate_finite_range("nc_rating", req.nc_rating, 10.0, 70.0)?;

    let face_velocity_fpm = airflow_cfm / face_area_ft2;
    let throw_ratio = throw_m / characteristic_length_m;
    let terminal_compliant =
        face_velocity_fpm <= 500.0 + 1e-9 && (0.50 - 1e-9..=1.20 + 1e-9).contains(&throw_ratio) && nc_rating <= 35.0 + 1e-9;

    // Canonical lock order: history -> catalog
    let mut hist = state.history.write().unwrap_or_else(|e| e.into_inner());
    let mut cat = state.catalog.write().unwrap_or_else(|e| e.into_inner());
    if let Some(host_id) = req.host_duct_id
        && !cat.mep_ducts.iter().any(|d| d.id == host_id)
    {
        return Err((StatusCode::NOT_FOUND, format!("host duct #{host_id} not found")));
    }
    if cat.mep_air_terminals.len() >= MAX_MEP_AIR_TERMINALS {
        return Err((StatusCode::BAD_REQUEST, format!("air terminal limit reached ({MAX_MEP_AIR_TERMINALS})")));
    }
    let next_id = cat
        .mep_air_terminals
        .iter()
        .map(|t| t.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "air terminal id overflow".to_string()))?;

    let before = cat.mep_air_terminals.clone();
    let item = MepAirTerminal {
        id: next_id,
        name: name.clone(),
        terminal_kind,
        host_duct_id: req.host_duct_id,
        airflow_cfm,
        face_area_ft2,
        throw_m,
        characteristic_length_m,
        nc_rating,
        face_velocity_fpm,
        throw_ratio,
        terminal_compliant,
        locked: req.locked,
    };
    cat.mep_air_terminals.push(item.clone());
    let after = cat.mep_air_terminals.clone();
    let total = cat.mep_air_terminals.len();
    hist.push_undo(StudioCommand::MepAirTerminalsChanged { before, after });
    drop(cat);
    drop(hist);
    state.emit_studio_event("mep_air_terminal_created", actor, Some(next_id), Some(name));
    Ok(json!({ "air_terminal": item, "total_air_terminals": total }))
}

pub fn delete_air_terminal_inner(state: &StudioState, actor: &str, terminal_id: u32) -> Result<Value, (StatusCode, String)> {
    // Canonical lock order: history -> catalog
    let mut hist = state.history.write().unwrap_or_else(|e| e.into_inner());
    let mut cat = state.catalog.write().unwrap_or_else(|e| e.into_inner());
    let Some(idx) = cat.mep_air_terminals.iter().position(|t| t.id == terminal_id) else {
        return Err((StatusCode::NOT_FOUND, format!("air terminal #{terminal_id} not found")));
    };
    if cat.mep_air_terminals[idx].locked {
        return Err((StatusCode::CONFLICT, format!("air terminal #{terminal_id} is locked")));
    }

    let before = cat.mep_air_terminals.clone();
    let _removed = cat.mep_air_terminals.remove(idx);
    let after = cat.mep_air_terminals.clone();
    let total = cat.mep_air_terminals.len();
    hist.push_undo(StudioCommand::MepAirTerminalsChanged { before, after });
    drop(cat);
    drop(hist);
    state.emit_studio_event("mep_air_terminal_deleted", actor, Some(terminal_id), None);
    Ok(json!({
        "deleted_terminal_id": terminal_id,
        "total_air_terminals": total,
    }))
}

pub async fn api_list_air_terminals(State(state): State<StudioState>, headers: HeaderMap) -> impl IntoResponse {
    if let Err(resp) = require_studio_role(&state, &headers, Role::Viewer) {
        return resp.into_response();
    }
    (StatusCode::OK, Json(list_air_terminals_inner(&state))).into_response()
}

pub async fn api_create_air_terminal(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<AirTerminalCreateRequest>,
) -> impl IntoResponse {
    let principal = match require_studio_role(&state, &headers, Role::Editor) {
        Ok(p) => p,
        Err(resp) => return resp.into_response(),
    };
    match create_air_terminal_inner(&state, &principal.user, req) {
        Ok(val) => (StatusCode::CREATED, Json(val)).into_response(),
        Err((st, msg)) => (st, Json(json!({ "error": msg }))).into_response(),
    }
}

pub async fn api_delete_air_terminal(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(terminal_id): Path<u32>,
) -> impl IntoResponse {
    let principal = match require_studio_role(&state, &headers, Role::Editor) {
        Ok(p) => p,
        Err(resp) => return resp.into_response(),
    };
    match delete_air_terminal_inner(&state, &principal.user, terminal_id) {
        Ok(val) => (StatusCode::OK, Json(val)).into_response(),
        Err((st, msg)) => (st, Json(json!({ "error": msg }))).into_response(),
    }
}

// ---------------------------------------------------------------------------
// 3. Mechanical Equipment & AHUs (ME)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EquipmentCreateRequest {
    pub name: String,
    pub equipment_kind: String,
    pub cooling_capacity_kw: f64,
    pub heating_capacity_kw: f64,
    pub electrical_input_kw: f64,
    pub design_airflow_l_s: f64,
    pub connected_airflow_l_s: f64,
    pub external_static_pressure_pa: f64,
    pub system_pressure_drop_pa: f64,
    #[serde(default)]
    pub locked: bool,
}

pub fn list_equipment_inner(state: &StudioState) -> Value {
    let cat = state.catalog.read().unwrap_or_else(|e| e.into_inner());
    json!({
        "equipment": cat.mep_equipment,
        "total_equipment": cat.mep_equipment.len(),
    })
}

pub fn create_equipment_inner(state: &StudioState, actor: &str, req: EquipmentCreateRequest) -> Result<Value, (StatusCode, String)> {
    let name = validate_short_text("name", &req.name, 80)?;
    let equipment_kind = normalize_equipment_kind(&req.equipment_kind)?;
    let cooling_capacity_kw = validate_finite_range("cooling_capacity_kw", req.cooling_capacity_kw, 1.0, 5000.0)?;
    let heating_capacity_kw = validate_finite_range("heating_capacity_kw", req.heating_capacity_kw, 0.0, 5000.0)?;
    let electrical_input_kw = validate_finite_range("electrical_input_kw", req.electrical_input_kw, 0.2, 2000.0)?;
    let design_airflow_l_s = validate_finite_range("design_airflow_l_s", req.design_airflow_l_s, 50.0, 100000.0)?;
    let connected_airflow_l_s = validate_finite_range("connected_airflow_l_s", req.connected_airflow_l_s, 0.0, 120000.0)?;
    let external_static_pressure_pa = validate_finite_range("external_static_pressure_pa", req.external_static_pressure_pa, 50.0, 2500.0)?;
    let system_pressure_drop_pa = validate_finite_range("system_pressure_drop_pa", req.system_pressure_drop_pa, 10.0, 2500.0)?;

    let cop = cooling_capacity_kw / electrical_input_kw;
    let eer = cop * COP_TO_EER;
    let airflow_balance_ratio = connected_airflow_l_s / design_airflow_l_s;
    let static_pressure_utilization = system_pressure_drop_pa / external_static_pressure_pa;
    let equipment_compliant =
        cop >= 3.0 - 1e-9 && (0.85 - 1e-9..=1.10 + 1e-9).contains(&airflow_balance_ratio) && static_pressure_utilization <= 1.0 + 1e-9;

    // Canonical lock order: history -> catalog
    let mut hist = state.history.write().unwrap_or_else(|e| e.into_inner());
    let mut cat = state.catalog.write().unwrap_or_else(|e| e.into_inner());
    if cat.mep_equipment.len() >= MAX_MEP_EQUIPMENT {
        return Err((StatusCode::BAD_REQUEST, format!("mechanical equipment limit reached ({MAX_MEP_EQUIPMENT})")));
    }
    let next_id = cat
        .mep_equipment
        .iter()
        .map(|e| e.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "equipment id overflow".to_string()))?;

    let before = cat.mep_equipment.clone();
    let item = MepMechanicalEquipment {
        id: next_id,
        name: name.clone(),
        equipment_kind,
        cooling_capacity_kw,
        heating_capacity_kw,
        electrical_input_kw,
        design_airflow_l_s,
        connected_airflow_l_s,
        external_static_pressure_pa,
        system_pressure_drop_pa,
        cop,
        eer,
        airflow_balance_ratio,
        static_pressure_utilization,
        equipment_compliant,
        locked: req.locked,
    };
    cat.mep_equipment.push(item.clone());
    let after = cat.mep_equipment.clone();
    let total = cat.mep_equipment.len();
    hist.push_undo(StudioCommand::MepEquipmentChanged { before, after });
    drop(cat);
    drop(hist);
    state.emit_studio_event("mep_equipment_created", actor, Some(next_id), Some(name));
    Ok(json!({ "equipment_item": item, "total_equipment": total }))
}

pub fn delete_equipment_inner(state: &StudioState, actor: &str, equipment_id: u32) -> Result<Value, (StatusCode, String)> {
    // Canonical lock order: history -> catalog
    let mut hist = state.history.write().unwrap_or_else(|e| e.into_inner());
    let mut cat = state.catalog.write().unwrap_or_else(|e| e.into_inner());
    let Some(idx) = cat.mep_equipment.iter().position(|e| e.id == equipment_id) else {
        return Err((StatusCode::NOT_FOUND, format!("mechanical equipment #{equipment_id} not found")));
    };
    if cat.mep_equipment[idx].locked {
        return Err((StatusCode::CONFLICT, format!("mechanical equipment #{equipment_id} is locked")));
    }

    let before = cat.mep_equipment.clone();
    let _removed = cat.mep_equipment.remove(idx);
    let after = cat.mep_equipment.clone();
    let total = cat.mep_equipment.len();
    hist.push_undo(StudioCommand::MepEquipmentChanged { before, after });
    drop(cat);
    drop(hist);
    state.emit_studio_event("mep_equipment_deleted", actor, Some(equipment_id), None);
    Ok(json!({
        "deleted_equipment_id": equipment_id,
        "total_equipment": total,
    }))
}

pub async fn api_list_equipment(State(state): State<StudioState>, headers: HeaderMap) -> impl IntoResponse {
    if let Err(resp) = require_studio_role(&state, &headers, Role::Viewer) {
        return resp.into_response();
    }
    (StatusCode::OK, Json(list_equipment_inner(&state))).into_response()
}

pub async fn api_create_equipment(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<EquipmentCreateRequest>,
) -> impl IntoResponse {
    let principal = match require_studio_role(&state, &headers, Role::Editor) {
        Ok(p) => p,
        Err(resp) => return resp.into_response(),
    };
    match create_equipment_inner(&state, &principal.user, req) {
        Ok(val) => (StatusCode::CREATED, Json(val)).into_response(),
        Err((st, msg)) => (st, Json(json!({ "error": msg }))).into_response(),
    }
}

pub async fn api_delete_equipment(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(equipment_id): Path<u32>,
) -> impl IntoResponse {
    let principal = match require_studio_role(&state, &headers, Role::Editor) {
        Ok(p) => p,
        Err(resp) => return resp.into_response(),
    };
    match delete_equipment_inner(&state, &principal.user, equipment_id) {
        Ok(val) => (StatusCode::OK, Json(val)).into_response(),
        Err((st, msg)) => (st, Json(json!({ "error": msg }))).into_response(),
    }
}

// ---------------------------------------------------------------------------
// 4. MCP Tool Dispatchers (#232-#234)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DuctMcpRequest {
    pub action: String,
    pub duct_id: Option<u32>,
    pub name: Option<String>,
    pub duct_kind: Option<String>,
    pub width_mm: Option<f64>,
    pub height_mm: Option<f64>,
    pub length_m: Option<f64>,
    pub airflow_l_s: Option<f64>,
    #[serde(default)]
    pub locked: bool,
}

pub fn mcp_manage_ducts(
    state: &StudioState,
    actor: &str,
    role: Role,
    req: DuctMcpRequest,
) -> Result<(Value, String), (StatusCode, String)> {
    match normalize_action(&req.action)?.as_str() {
        "list" => {
            let val = list_ducts_inner(state);
            let n = val["total_ducts"].as_u64().unwrap_or(0);
            Ok((val, format!("Listed {n} MEP duct run(s)")))
        }
        "create" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "editor role required".to_string()));
            }
            let create_req = DuctCreateRequest {
                name: req.name.ok_or_else(|| (StatusCode::BAD_REQUEST, "name is required".to_string()))?,
                duct_kind: req.duct_kind.ok_or_else(|| (StatusCode::BAD_REQUEST, "duct_kind is required".to_string()))?,
                width_mm: req.width_mm.ok_or_else(|| (StatusCode::BAD_REQUEST, "width_mm is required".to_string()))?,
                height_mm: req.height_mm.ok_or_else(|| (StatusCode::BAD_REQUEST, "height_mm is required".to_string()))?,
                length_m: req.length_m.ok_or_else(|| (StatusCode::BAD_REQUEST, "length_m is required".to_string()))?,
                airflow_l_s: req.airflow_l_s.ok_or_else(|| (StatusCode::BAD_REQUEST, "airflow_l_s is required".to_string()))?,
                locked: req.locked,
            };
            let val = create_duct_inner(state, actor, create_req)?;
            Ok((val, "Created MEP duct run".to_string()))
        }
        "delete" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "editor role required".to_string()));
            }
            let id = req.duct_id.ok_or_else(|| (StatusCode::BAD_REQUEST, "duct_id is required".to_string()))?;
            let val = delete_duct_inner(state, actor, id)?;
            Ok((val, format!("Deleted MEP duct run #{id}")))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{other}'"))),
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AirTerminalMcpRequest {
    pub action: String,
    pub terminal_id: Option<u32>,
    pub name: Option<String>,
    pub terminal_kind: Option<String>,
    pub host_duct_id: Option<u32>,
    pub airflow_cfm: Option<f64>,
    pub face_area_ft2: Option<f64>,
    pub throw_m: Option<f64>,
    pub characteristic_length_m: Option<f64>,
    pub nc_rating: Option<f64>,
    #[serde(default)]
    pub locked: bool,
}

pub fn mcp_manage_air_terminals(
    state: &StudioState,
    actor: &str,
    role: Role,
    req: AirTerminalMcpRequest,
) -> Result<(Value, String), (StatusCode, String)> {
    match normalize_action(&req.action)?.as_str() {
        "list" => {
            let val = list_air_terminals_inner(state);
            let n = val["total_air_terminals"].as_u64().unwrap_or(0);
            Ok((val, format!("Listed {n} MEP air terminal(s)")))
        }
        "create" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "editor role required".to_string()));
            }
            let create_req = AirTerminalCreateRequest {
                name: req.name.ok_or_else(|| (StatusCode::BAD_REQUEST, "name is required".to_string()))?,
                terminal_kind: req.terminal_kind.ok_or_else(|| (StatusCode::BAD_REQUEST, "terminal_kind is required".to_string()))?,
                host_duct_id: req.host_duct_id,
                airflow_cfm: req.airflow_cfm.ok_or_else(|| (StatusCode::BAD_REQUEST, "airflow_cfm is required".to_string()))?,
                face_area_ft2: req.face_area_ft2.ok_or_else(|| (StatusCode::BAD_REQUEST, "face_area_ft2 is required".to_string()))?,
                throw_m: req.throw_m.ok_or_else(|| (StatusCode::BAD_REQUEST, "throw_m is required".to_string()))?,
                characteristic_length_m: req
                    .characteristic_length_m
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "characteristic_length_m is required".to_string()))?,
                nc_rating: req.nc_rating.ok_or_else(|| (StatusCode::BAD_REQUEST, "nc_rating is required".to_string()))?,
                locked: req.locked,
            };
            let val = create_air_terminal_inner(state, actor, create_req)?;
            Ok((val, "Created MEP air terminal".to_string()))
        }
        "delete" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "editor role required".to_string()));
            }
            let id = req.terminal_id.ok_or_else(|| (StatusCode::BAD_REQUEST, "terminal_id is required".to_string()))?;
            let val = delete_air_terminal_inner(state, actor, id)?;
            Ok((val, format!("Deleted MEP air terminal #{id}")))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{other}'"))),
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EquipmentMcpRequest {
    pub action: String,
    pub equipment_id: Option<u32>,
    pub name: Option<String>,
    pub equipment_kind: Option<String>,
    pub cooling_capacity_kw: Option<f64>,
    pub heating_capacity_kw: Option<f64>,
    pub electrical_input_kw: Option<f64>,
    pub design_airflow_l_s: Option<f64>,
    pub connected_airflow_l_s: Option<f64>,
    pub external_static_pressure_pa: Option<f64>,
    pub system_pressure_drop_pa: Option<f64>,
    #[serde(default)]
    pub locked: bool,
}

pub fn mcp_manage_mechanical_equipment(
    state: &StudioState,
    actor: &str,
    role: Role,
    req: EquipmentMcpRequest,
) -> Result<(Value, String), (StatusCode, String)> {
    match normalize_action(&req.action)?.as_str() {
        "list" => {
            let val = list_equipment_inner(state);
            let n = val["total_equipment"].as_u64().unwrap_or(0);
            Ok((val, format!("Listed {n} MEP mechanical equipment item(s)")))
        }
        "create" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "editor role required".to_string()));
            }
            let create_req = EquipmentCreateRequest {
                name: req.name.ok_or_else(|| (StatusCode::BAD_REQUEST, "name is required".to_string()))?,
                equipment_kind: req.equipment_kind.ok_or_else(|| (StatusCode::BAD_REQUEST, "equipment_kind is required".to_string()))?,
                cooling_capacity_kw: req
                    .cooling_capacity_kw
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "cooling_capacity_kw is required".to_string()))?,
                heating_capacity_kw: req
                    .heating_capacity_kw
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "heating_capacity_kw is required".to_string()))?,
                electrical_input_kw: req
                    .electrical_input_kw
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "electrical_input_kw is required".to_string()))?,
                design_airflow_l_s: req
                    .design_airflow_l_s
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "design_airflow_l_s is required".to_string()))?,
                connected_airflow_l_s: req
                    .connected_airflow_l_s
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "connected_airflow_l_s is required".to_string()))?,
                external_static_pressure_pa: req
                    .external_static_pressure_pa
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "external_static_pressure_pa is required".to_string()))?,
                system_pressure_drop_pa: req
                    .system_pressure_drop_pa
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "system_pressure_drop_pa is required".to_string()))?,
                locked: req.locked,
            };
            let val = create_equipment_inner(state, actor, create_req)?;
            Ok((val, "Created MEP mechanical equipment".to_string()))
        }
        "delete" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "editor role required".to_string()));
            }
            let id = req.equipment_id.ok_or_else(|| (StatusCode::BAD_REQUEST, "equipment_id is required".to_string()))?;
            let val = delete_equipment_inner(state, actor, id)?;
            Ok((val, format!("Deleted MEP mechanical equipment #{id}")))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{other}'"))),
    }
}
