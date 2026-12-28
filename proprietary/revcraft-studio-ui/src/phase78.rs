//! Phase 78: Revit MEP Plumbing & Fire Protection Suite (`234 -> 237` MCP tools).
//!
//! - Pipe Runs (`PP`): `GET/POST/DELETE /api/studio/mep/pipes`, MCP `#235 revcraft_manage_pipes`
//!   (Darcy-Weisbach 3-regime friction + Hazen-Williams head loss, velocity caps, drain slope & pressure-rating checks).
//! - Plumbing Fixtures (`PF`): `GET/POST/DELETE /api/studio/mep/plumbing-fixtures`, MCP `#236 revcraft_manage_plumbing_fixtures`
//!   (optional `host_pipe_id` cascade/locked guards, IPC WSFU/DFU demand & trap/vent compliance checks).
//! - Fire Sprinkler Systems (`FS`): `GET/POST/DELETE /api/studio/mep/fire-sprinklers`, MCP `#237 revcraft_manage_fire_sprinklers`
//!   (NFPA 13 hazard class density/area, `Q = K * sqrt(P)` discharge, coverage-area & residual-pressure checks).

use std::f64::consts::PI;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use revcraft_cloud_workshare::Role;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{StudioCommand, StudioState, require_studio_role};

pub const MAX_MEP_PIPES: usize = 512;
pub const MAX_MEP_PLUMBING_FIXTURES: usize = 512;
pub const MAX_MEP_FIRE_SPRINKLERS: usize = 512;

const WATER_KINEMATIC_VISCOSITY_M2_S: f64 = 1.004e-6;
const GRAVITY_M_S2: f64 = 9.80665;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MepPipeRun {
    pub id: u32,
    pub name: String,
    pub pipe_kind: String,
    pub diameter_mm: f64,
    pub length_m: f64,
    pub flow_l_s: f64,
    pub roughness_mm: f64,
    pub hazen_williams_c: f64,
    pub slope_pct: f64,
    pub operating_pressure_kpa: f64,
    pub rated_pressure_kpa: f64,
    pub velocity_m_s: f64,
    pub reynolds_number: f64,
    pub darcy_friction_factor: f64,
    pub darcy_head_loss_m: f64,
    pub hazen_williams_head_loss_m: f64,
    pub pressure_utilization: f64,
    pub pipe_compliant: bool,
    pub locked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MepPlumbingFixture {
    pub id: u32,
    pub name: String,
    pub fixture_kind: String,
    pub host_pipe_id: Option<u32>,
    pub wsfu: f64,
    pub dfu: f64,
    pub trap_diameter_mm: f64,
    pub vent_diameter_mm: f64,
    pub vent_distance_m: f64,
    pub estimated_demand_l_s: f64,
    pub trap_vent_compliant: bool,
    pub fixture_compliant: bool,
    pub locked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MepFireSprinkler {
    pub id: u32,
    pub name: String,
    pub hazard_class: String,
    pub k_factor_metric: f64,
    pub residual_pressure_bar: f64,
    pub coverage_area_m2: f64,
    pub design_area_m2: f64,
    pub discharge_l_min: f64,
    pub delivered_density_mm_min: f64,
    pub required_density_mm_min: f64,
    pub max_coverage_m2: f64,
    pub min_design_area_m2: f64,
    pub total_system_demand_l_min: f64,
    pub nfpa13_compliant: bool,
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

fn normalize_pipe_kind(raw: &str) -> Result<String, (StatusCode, String)> {
    if raw.chars().any(char::is_control) {
        return Err((StatusCode::BAD_REQUEST, "pipe_kind contains control characters".to_string()));
    }
    let k = raw.trim().to_ascii_lowercase();
    match k.as_str() {
        "domestic_cold_water" | "domestic_hot_water" | "sanitary_drain" | "storm_drain" | "fire_main" => Ok(k),
        _ => Err((StatusCode::BAD_REQUEST, format!("unsupported pipe_kind '{k}'"))),
    }
}

fn normalize_fixture_kind(raw: &str) -> Result<String, (StatusCode, String)> {
    if raw.chars().any(char::is_control) {
        return Err((StatusCode::BAD_REQUEST, "fixture_kind contains control characters".to_string()));
    }
    let k = raw.trim().to_ascii_lowercase();
    match k.as_str() {
        "water_closet" | "lavatory" | "kitchen_sink" | "shower" | "floor_drain" => Ok(k),
        _ => Err((StatusCode::BAD_REQUEST, format!("unsupported fixture_kind '{k}'"))),
    }
}

fn normalize_hazard_class(raw: &str) -> Result<String, (StatusCode, String)> {
    if raw.chars().any(char::is_control) {
        return Err((StatusCode::BAD_REQUEST, "hazard_class contains control characters".to_string()));
    }
    let k = raw.trim().to_ascii_lowercase();
    match k.as_str() {
        "light" | "ordinary_1" | "ordinary_2" | "extra_1" | "extra_2" => Ok(k),
        _ => Err((StatusCode::BAD_REQUEST, format!("unsupported hazard_class '{k}'"))),
    }
}

/// Darcy-Weisbach 3-regime friction factor per `mep-network-hardy-cross` skill:
/// - Laminar (`Re < 2300`): `64 / Re`
/// - Turbulent (`Re > 4000`): Swamee-Jain
/// - Transition (`2300..=4000`): C1 cubic Hermite interpolation
fn darcy_friction_3regime(re: f64, rel_roughness: f64) -> f64 {
    let swamee_jain = |r: f64| -> f64 {
        let arg = (rel_roughness / 3.7) + (5.74 / r.powf(0.9));
        let log_term = arg.log10();
        0.25 / (log_term * log_term)
    };
    if re < 2300.0 {
        64.0 / re.max(1e-6)
    } else if re > 4000.0 {
        swamee_jain(re)
    } else {
        let re1 = 2300.0;
        let re2 = 4000.0;
        let span = re2 - re1;
        let f1 = 64.0 / re1;
        let df1 = -64.0 / (re1 * re1);
        let f2 = swamee_jain(re2);
        let eps = 1.0;
        let df2 = (swamee_jain(re2 + eps) - swamee_jain(re2 - eps)) / (2.0 * eps);
        let t = (re - re1) / span;
        let t2 = t * t;
        let t3 = t2 * t;
        let h00 = 2.0 * t3 - 3.0 * t2 + 1.0;
        let h10 = t3 - 2.0 * t2 + t;
        let h01 = -2.0 * t3 + 3.0 * t2;
        let h11 = t3 - t2;
        (h00 * f1 + h10 * span * df1 + h01 * f2 + h11 * span * df2).max(1e-5)
    }
}

// ---------------------------------------------------------------------------
// 1. Pipe Runs (PP)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PipeCreateRequest {
    pub name: String,
    pub pipe_kind: String,
    pub diameter_mm: f64,
    pub length_m: f64,
    pub flow_l_s: f64,
    pub roughness_mm: f64,
    pub hazen_williams_c: f64,
    pub slope_pct: f64,
    pub operating_pressure_kpa: f64,
    pub rated_pressure_kpa: f64,
    #[serde(default)]
    pub locked: bool,
}

pub fn list_pipes_inner(state: &StudioState) -> Value {
    let cat = state.catalog.read().unwrap_or_else(|e| e.into_inner());
    json!({
        "pipes": cat.mep_pipes,
        "total_pipes": cat.mep_pipes.len(),
    })
}

pub fn create_pipe_inner(state: &StudioState, actor: &str, req: PipeCreateRequest) -> Result<Value, (StatusCode, String)> {
    let name = validate_short_text("name", &req.name, 80)?;
    let pipe_kind = normalize_pipe_kind(&req.pipe_kind)?;
    let diameter_mm = validate_finite_range("diameter_mm", req.diameter_mm, 12.0, 1200.0)?;
    let length_m = validate_finite_range("length_m", req.length_m, 0.5, 500.0)?;
    let flow_l_s = validate_finite_range("flow_l_s", req.flow_l_s, 0.05, 2000.0)?;
    let roughness_mm = validate_finite_range("roughness_mm", req.roughness_mm, 0.001, 5.0)?;
    let hazen_williams_c = validate_finite_range("hazen_williams_c", req.hazen_williams_c, 60.0, 160.0)?;
    let slope_pct = validate_finite_range("slope_pct", req.slope_pct, 0.0, 25.0)?;
    let operating_pressure_kpa = validate_finite_range("operating_pressure_kpa", req.operating_pressure_kpa, 0.0, 3000.0)?;
    let rated_pressure_kpa = validate_finite_range("rated_pressure_kpa", req.rated_pressure_kpa, 50.0, 5000.0)?;

    let d_m = diameter_mm / 1000.0;
    let q_m3_s = flow_l_s / 1000.0;
    let area_m2 = 0.25 * PI * d_m * d_m;
    let velocity_m_s = q_m3_s / area_m2;
    let reynolds_number = (velocity_m_s * d_m) / WATER_KINEMATIC_VISCOSITY_M2_S;
    let rel_roughness = (roughness_mm / 1000.0) / d_m;
    let darcy_friction_factor = darcy_friction_3regime(reynolds_number, rel_roughness);
    let darcy_head_loss_m = darcy_friction_factor * (length_m / d_m) * (velocity_m_s * velocity_m_s) / (2.0 * GRAVITY_M_S2);
    let hazen_williams_head_loss_m = 10.67 * length_m * q_m3_s.powf(1.852) / (hazen_williams_c.powf(1.852) * d_m.powf(4.8704));
    let pressure_utilization = operating_pressure_kpa / rated_pressure_kpa;

    let min_drain_slope_pct = if diameter_mm <= 63.0 {
        2.0
    } else if diameter_mm < 200.0 {
        1.0
    } else {
        0.5
    };
    let velocity_and_slope_ok = match pipe_kind.as_str() {
        "domestic_hot_water" => velocity_m_s <= 1.5 + 1e-9,
        "domestic_cold_water" => velocity_m_s <= 2.4 + 1e-9,
        "fire_main" => velocity_m_s <= 6.0 + 1e-9,
        "sanitary_drain" | "storm_drain" => (0.6 - 1e-9..=3.0 + 1e-9).contains(&velocity_m_s) && slope_pct >= min_drain_slope_pct - 1e-9,
        _ => false,
    };
    let head_gradient_ok = (darcy_head_loss_m / length_m) <= 0.15 + 1e-9;
    let pipe_compliant = velocity_and_slope_ok && pressure_utilization <= 1.0 + 1e-9 && head_gradient_ok;

    // Canonical lock order: history -> catalog
    let mut hist = state.history.write().unwrap_or_else(|e| e.into_inner());
    let mut cat = state.catalog.write().unwrap_or_else(|e| e.into_inner());
    if cat.mep_pipes.len() >= MAX_MEP_PIPES {
        return Err((StatusCode::BAD_REQUEST, format!("pipe limit reached ({MAX_MEP_PIPES})")));
    }
    let next_id = cat
        .mep_pipes
        .iter()
        .map(|p| p.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "pipe id overflow".to_string()))?;

    let before = cat.mep_pipes.clone();
    let item = MepPipeRun {
        id: next_id,
        name: name.clone(),
        pipe_kind,
        diameter_mm,
        length_m,
        flow_l_s,
        roughness_mm,
        hazen_williams_c,
        slope_pct,
        operating_pressure_kpa,
        rated_pressure_kpa,
        velocity_m_s,
        reynolds_number,
        darcy_friction_factor,
        darcy_head_loss_m,
        hazen_williams_head_loss_m,
        pressure_utilization,
        pipe_compliant,
        locked: req.locked,
    };
    cat.mep_pipes.push(item.clone());
    let after = cat.mep_pipes.clone();
    let total = cat.mep_pipes.len();
    hist.push_undo(StudioCommand::MepPipesChanged { before, after, before_fixtures: None, after_fixtures: None });
    drop(cat);
    drop(hist);
    state.emit_studio_event("mep_pipe_created", actor, Some(next_id), Some(name));
    Ok(json!({ "pipe": item, "total_pipes": total }))
}

pub fn delete_pipe_inner(state: &StudioState, actor: &str, pipe_id: u32) -> Result<Value, (StatusCode, String)> {
    // Canonical lock order: history -> catalog
    let mut hist = state.history.write().unwrap_or_else(|e| e.into_inner());
    let mut cat = state.catalog.write().unwrap_or_else(|e| e.into_inner());
    let Some(idx) = cat.mep_pipes.iter().position(|p| p.id == pipe_id) else {
        return Err((StatusCode::NOT_FOUND, format!("pipe #{pipe_id} not found")));
    };
    if cat.mep_pipes[idx].locked {
        return Err((StatusCode::CONFLICT, format!("pipe #{pipe_id} is locked")));
    }
    if cat.mep_plumbing_fixtures.iter().any(|f| f.host_pipe_id == Some(pipe_id) && f.locked) {
        return Err((StatusCode::CONFLICT, format!("pipe #{pipe_id} hosts a locked plumbing fixture")));
    }

    let before = cat.mep_pipes.clone();
    let before_fixtures = cat.mep_plumbing_fixtures.clone();
    let _removed = cat.mep_pipes.remove(idx);
    let before_fix_len = cat.mep_plumbing_fixtures.len();
    cat.mep_plumbing_fixtures.retain(|f| f.host_pipe_id != Some(pipe_id));
    let pruned_plumbing_fixtures = before_fix_len.saturating_sub(cat.mep_plumbing_fixtures.len());
    let after = cat.mep_pipes.clone();
    let after_fixtures = cat.mep_plumbing_fixtures.clone();
    let total = cat.mep_pipes.len();

    hist.push_undo(StudioCommand::MepPipesChanged {
        before,
        after,
        before_fixtures: Some(before_fixtures),
        after_fixtures: Some(after_fixtures),
    });
    drop(cat);
    drop(hist);
    state.emit_studio_event("mep_pipe_deleted", actor, Some(pipe_id), Some(format!("pruned_plumbing_fixtures={pruned_plumbing_fixtures}")));
    Ok(json!({
        "deleted_pipe_id": pipe_id,
        "pruned_plumbing_fixtures": pruned_plumbing_fixtures,
        "total_pipes": total,
    }))
}

pub async fn api_list_pipes(State(state): State<StudioState>, headers: HeaderMap) -> impl IntoResponse {
    if let Err(resp) = require_studio_role(&state, &headers, Role::Viewer) {
        return resp.into_response();
    }
    (StatusCode::OK, Json(list_pipes_inner(&state))).into_response()
}

pub async fn api_create_pipe(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<PipeCreateRequest>,
) -> impl IntoResponse {
    let principal = match require_studio_role(&state, &headers, Role::Editor) {
        Ok(p) => p,
        Err(resp) => return resp.into_response(),
    };
    match create_pipe_inner(&state, &principal.user, req) {
        Ok(val) => (StatusCode::CREATED, Json(val)).into_response(),
        Err((st, msg)) => (st, Json(json!({ "error": msg }))).into_response(),
    }
}

pub async fn api_delete_pipe(State(state): State<StudioState>, headers: HeaderMap, Path(pipe_id): Path<u32>) -> impl IntoResponse {
    let principal = match require_studio_role(&state, &headers, Role::Editor) {
        Ok(p) => p,
        Err(resp) => return resp.into_response(),
    };
    match delete_pipe_inner(&state, &principal.user, pipe_id) {
        Ok(val) => (StatusCode::OK, Json(val)).into_response(),
        Err((st, msg)) => (st, Json(json!({ "error": msg }))).into_response(),
    }
}

// ---------------------------------------------------------------------------
// 2. Plumbing Fixtures (PF)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlumbingFixtureCreateRequest {
    pub name: String,
    pub fixture_kind: String,
    #[serde(default)]
    pub host_pipe_id: Option<u32>,
    pub wsfu: f64,
    pub dfu: f64,
    pub trap_diameter_mm: f64,
    pub vent_diameter_mm: f64,
    pub vent_distance_m: f64,
    #[serde(default)]
    pub locked: bool,
}

pub fn list_plumbing_fixtures_inner(state: &StudioState) -> Value {
    let cat = state.catalog.read().unwrap_or_else(|e| e.into_inner());
    json!({
        "plumbing_fixtures": cat.mep_plumbing_fixtures,
        "total_plumbing_fixtures": cat.mep_plumbing_fixtures.len(),
    })
}

pub fn create_plumbing_fixture_inner(
    state: &StudioState,
    actor: &str,
    req: PlumbingFixtureCreateRequest,
) -> Result<Value, (StatusCode, String)> {
    let name = validate_short_text("name", &req.name, 80)?;
    let fixture_kind = normalize_fixture_kind(&req.fixture_kind)?;
    let wsfu = validate_finite_range("wsfu", req.wsfu, 0.0, 50.0)?;
    let dfu = validate_finite_range("dfu", req.dfu, 0.5, 50.0)?;
    let trap_diameter_mm = validate_finite_range("trap_diameter_mm", req.trap_diameter_mm, 32.0, 150.0)?;
    let vent_diameter_mm = validate_finite_range("vent_diameter_mm", req.vent_diameter_mm, 32.0, 150.0)?;
    let vent_distance_m = validate_finite_range("vent_distance_m", req.vent_distance_m, 0.1, 10.0)?;

    let estimated_demand_l_s = if wsfu > 0.0 { 0.06309 * 1.2 * wsfu.powf(0.68) } else { 0.0 };
    let min_trap_mm = match fixture_kind.as_str() {
        "water_closet" => 75.0,
        "shower" | "floor_drain" => 50.0,
        "kitchen_sink" => 38.0,
        "lavatory" => 32.0,
        _ => 32.0,
    };
    let min_vent_mm = (trap_diameter_mm * 0.5).max(32.0);
    let max_vent_dist_m = if trap_diameter_mm >= 100.0 {
        4.88
    } else if trap_diameter_mm >= 75.0 {
        3.6
    } else if trap_diameter_mm >= 50.0 {
        2.4
    } else if trap_diameter_mm >= 38.0 {
        1.8
    } else {
        1.5
    };
    let trap_vent_compliant =
        trap_diameter_mm >= min_trap_mm - 1e-9 && vent_diameter_mm >= min_vent_mm - 1e-9 && vent_distance_m <= max_vent_dist_m + 1e-9;
    let supply_ok = fixture_kind == "floor_drain" || wsfu > 0.0;
    let fixture_compliant = trap_vent_compliant && supply_ok;

    // Canonical lock order: history -> catalog
    let mut hist = state.history.write().unwrap_or_else(|e| e.into_inner());
    let mut cat = state.catalog.write().unwrap_or_else(|e| e.into_inner());
    if let Some(host_id) = req.host_pipe_id
        && !cat.mep_pipes.iter().any(|p| p.id == host_id)
    {
        return Err((StatusCode::NOT_FOUND, format!("host pipe #{host_id} not found")));
    }
    if cat.mep_plumbing_fixtures.len() >= MAX_MEP_PLUMBING_FIXTURES {
        return Err((StatusCode::BAD_REQUEST, format!("plumbing fixture limit reached ({MAX_MEP_PLUMBING_FIXTURES})")));
    }
    let next_id = cat
        .mep_plumbing_fixtures
        .iter()
        .map(|f| f.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "plumbing fixture id overflow".to_string()))?;

    let before = cat.mep_plumbing_fixtures.clone();
    let item = MepPlumbingFixture {
        id: next_id,
        name: name.clone(),
        fixture_kind,
        host_pipe_id: req.host_pipe_id,
        wsfu,
        dfu,
        trap_diameter_mm,
        vent_diameter_mm,
        vent_distance_m,
        estimated_demand_l_s,
        trap_vent_compliant,
        fixture_compliant,
        locked: req.locked,
    };
    cat.mep_plumbing_fixtures.push(item.clone());
    let after = cat.mep_plumbing_fixtures.clone();
    let total = cat.mep_plumbing_fixtures.len();
    hist.push_undo(StudioCommand::MepPlumbingFixturesChanged { before, after });
    drop(cat);
    drop(hist);
    state.emit_studio_event("mep_plumbing_fixture_created", actor, Some(next_id), Some(name));
    Ok(json!({ "plumbing_fixture": item, "total_plumbing_fixtures": total }))
}

pub fn delete_plumbing_fixture_inner(state: &StudioState, actor: &str, fixture_id: u32) -> Result<Value, (StatusCode, String)> {
    // Canonical lock order: history -> catalog
    let mut hist = state.history.write().unwrap_or_else(|e| e.into_inner());
    let mut cat = state.catalog.write().unwrap_or_else(|e| e.into_inner());
    let Some(idx) = cat.mep_plumbing_fixtures.iter().position(|f| f.id == fixture_id) else {
        return Err((StatusCode::NOT_FOUND, format!("plumbing fixture #{fixture_id} not found")));
    };
    if cat.mep_plumbing_fixtures[idx].locked {
        return Err((StatusCode::CONFLICT, format!("plumbing fixture #{fixture_id} is locked")));
    }

    let before = cat.mep_plumbing_fixtures.clone();
    let _removed = cat.mep_plumbing_fixtures.remove(idx);
    let after = cat.mep_plumbing_fixtures.clone();
    let total = cat.mep_plumbing_fixtures.len();
    hist.push_undo(StudioCommand::MepPlumbingFixturesChanged { before, after });
    drop(cat);
    drop(hist);
    state.emit_studio_event("mep_plumbing_fixture_deleted", actor, Some(fixture_id), None);
    Ok(json!({
        "deleted_fixture_id": fixture_id,
        "total_plumbing_fixtures": total,
    }))
}

pub async fn api_list_plumbing_fixtures(State(state): State<StudioState>, headers: HeaderMap) -> impl IntoResponse {
    if let Err(resp) = require_studio_role(&state, &headers, Role::Viewer) {
        return resp.into_response();
    }
    (StatusCode::OK, Json(list_plumbing_fixtures_inner(&state))).into_response()
}

pub async fn api_create_plumbing_fixture(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<PlumbingFixtureCreateRequest>,
) -> impl IntoResponse {
    let principal = match require_studio_role(&state, &headers, Role::Editor) {
        Ok(p) => p,
        Err(resp) => return resp.into_response(),
    };
    match create_plumbing_fixture_inner(&state, &principal.user, req) {
        Ok(val) => (StatusCode::CREATED, Json(val)).into_response(),
        Err((st, msg)) => (st, Json(json!({ "error": msg }))).into_response(),
    }
}

pub async fn api_delete_plumbing_fixture(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(fixture_id): Path<u32>,
) -> impl IntoResponse {
    let principal = match require_studio_role(&state, &headers, Role::Editor) {
        Ok(p) => p,
        Err(resp) => return resp.into_response(),
    };
    match delete_plumbing_fixture_inner(&state, &principal.user, fixture_id) {
        Ok(val) => (StatusCode::OK, Json(val)).into_response(),
        Err((st, msg)) => (st, Json(json!({ "error": msg }))).into_response(),
    }
}

// ---------------------------------------------------------------------------
// 3. Fire Sprinkler Systems (FS)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FireSprinklerCreateRequest {
    pub name: String,
    pub hazard_class: String,
    pub k_factor_metric: f64,
    pub residual_pressure_bar: f64,
    pub coverage_area_m2: f64,
    pub design_area_m2: f64,
    #[serde(default)]
    pub locked: bool,
}

pub fn list_fire_sprinklers_inner(state: &StudioState) -> Value {
    let cat = state.catalog.read().unwrap_or_else(|e| e.into_inner());
    json!({
        "fire_sprinklers": cat.mep_fire_sprinklers,
        "total_fire_sprinklers": cat.mep_fire_sprinklers.len(),
    })
}

pub fn create_fire_sprinkler_inner(
    state: &StudioState,
    actor: &str,
    req: FireSprinklerCreateRequest,
) -> Result<Value, (StatusCode, String)> {
    let name = validate_short_text("name", &req.name, 80)?;
    let hazard_class = normalize_hazard_class(&req.hazard_class)?;
    let k_factor_metric = validate_finite_range("k_factor_metric", req.k_factor_metric, 40.0, 400.0)?;
    let residual_pressure_bar = validate_finite_range("residual_pressure_bar", req.residual_pressure_bar, 0.1, 12.0)?;
    let coverage_area_m2 = validate_finite_range("coverage_area_m2", req.coverage_area_m2, 2.0, 40.0)?;
    let design_area_m2 = validate_finite_range("design_area_m2", req.design_area_m2, 50.0, 500.0)?;

    let (required_density_mm_min, max_coverage_m2, min_design_area_m2) = match hazard_class.as_str() {
        "light" => (4.1, 20.9, 139.0),
        "ordinary_1" => (6.1, 12.1, 139.0),
        "ordinary_2" => (8.1, 12.1, 139.0),
        "extra_1" => (12.2, 9.3, 232.0),
        "extra_2" => (16.3, 9.3, 232.0),
        _ => (4.1, 20.9, 139.0),
    };
    let discharge_l_min = k_factor_metric * residual_pressure_bar.sqrt();
    let delivered_density_mm_min = discharge_l_min / coverage_area_m2;
    let total_system_demand_l_min = delivered_density_mm_min * design_area_m2;
    let nfpa13_compliant = residual_pressure_bar >= 0.48 - 1e-9
        && delivered_density_mm_min >= required_density_mm_min - 1e-9
        && coverage_area_m2 <= max_coverage_m2 + 1e-9
        && design_area_m2 >= min_design_area_m2 - 1e-9;

    // Canonical lock order: history -> catalog
    let mut hist = state.history.write().unwrap_or_else(|e| e.into_inner());
    let mut cat = state.catalog.write().unwrap_or_else(|e| e.into_inner());
    if cat.mep_fire_sprinklers.len() >= MAX_MEP_FIRE_SPRINKLERS {
        return Err((StatusCode::BAD_REQUEST, format!("fire sprinkler limit reached ({MAX_MEP_FIRE_SPRINKLERS})")));
    }
    let next_id = cat
        .mep_fire_sprinklers
        .iter()
        .map(|s| s.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "fire sprinkler id overflow".to_string()))?;

    let before = cat.mep_fire_sprinklers.clone();
    let item = MepFireSprinkler {
        id: next_id,
        name: name.clone(),
        hazard_class,
        k_factor_metric,
        residual_pressure_bar,
        coverage_area_m2,
        design_area_m2,
        discharge_l_min,
        delivered_density_mm_min,
        required_density_mm_min,
        max_coverage_m2,
        min_design_area_m2,
        total_system_demand_l_min,
        nfpa13_compliant,
        locked: req.locked,
    };
    cat.mep_fire_sprinklers.push(item.clone());
    let after = cat.mep_fire_sprinklers.clone();
    let total = cat.mep_fire_sprinklers.len();
    hist.push_undo(StudioCommand::MepFireSprinklersChanged { before, after });
    drop(cat);
    drop(hist);
    state.emit_studio_event("mep_fire_sprinkler_created", actor, Some(next_id), Some(name));
    Ok(json!({ "fire_sprinkler": item, "total_fire_sprinklers": total }))
}

pub fn delete_fire_sprinkler_inner(state: &StudioState, actor: &str, sprinkler_id: u32) -> Result<Value, (StatusCode, String)> {
    // Canonical lock order: history -> catalog
    let mut hist = state.history.write().unwrap_or_else(|e| e.into_inner());
    let mut cat = state.catalog.write().unwrap_or_else(|e| e.into_inner());
    let Some(idx) = cat.mep_fire_sprinklers.iter().position(|s| s.id == sprinkler_id) else {
        return Err((StatusCode::NOT_FOUND, format!("fire sprinkler #{sprinkler_id} not found")));
    };
    if cat.mep_fire_sprinklers[idx].locked {
        return Err((StatusCode::CONFLICT, format!("fire sprinkler #{sprinkler_id} is locked")));
    }

    let before = cat.mep_fire_sprinklers.clone();
    let _removed = cat.mep_fire_sprinklers.remove(idx);
    let after = cat.mep_fire_sprinklers.clone();
    let total = cat.mep_fire_sprinklers.len();
    hist.push_undo(StudioCommand::MepFireSprinklersChanged { before, after });
    drop(cat);
    drop(hist);
    state.emit_studio_event("mep_fire_sprinkler_deleted", actor, Some(sprinkler_id), None);
    Ok(json!({
        "deleted_sprinkler_id": sprinkler_id,
        "total_fire_sprinklers": total,
    }))
}

pub async fn api_list_fire_sprinklers(State(state): State<StudioState>, headers: HeaderMap) -> impl IntoResponse {
    if let Err(resp) = require_studio_role(&state, &headers, Role::Viewer) {
        return resp.into_response();
    }
    (StatusCode::OK, Json(list_fire_sprinklers_inner(&state))).into_response()
}

pub async fn api_create_fire_sprinkler(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<FireSprinklerCreateRequest>,
) -> impl IntoResponse {
    let principal = match require_studio_role(&state, &headers, Role::Editor) {
        Ok(p) => p,
        Err(resp) => return resp.into_response(),
    };
    match create_fire_sprinkler_inner(&state, &principal.user, req) {
        Ok(val) => (StatusCode::CREATED, Json(val)).into_response(),
        Err((st, msg)) => (st, Json(json!({ "error": msg }))).into_response(),
    }
}

pub async fn api_delete_fire_sprinkler(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(sprinkler_id): Path<u32>,
) -> impl IntoResponse {
    let principal = match require_studio_role(&state, &headers, Role::Editor) {
        Ok(p) => p,
        Err(resp) => return resp.into_response(),
    };
    match delete_fire_sprinkler_inner(&state, &principal.user, sprinkler_id) {
        Ok(val) => (StatusCode::OK, Json(val)).into_response(),
        Err((st, msg)) => (st, Json(json!({ "error": msg }))).into_response(),
    }
}

// ---------------------------------------------------------------------------
// 4. MCP Tool Dispatchers (#235-#237)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PipeMcpRequest {
    pub action: String,
    pub pipe_id: Option<u32>,
    pub name: Option<String>,
    pub pipe_kind: Option<String>,
    pub diameter_mm: Option<f64>,
    pub length_m: Option<f64>,
    pub flow_l_s: Option<f64>,
    pub roughness_mm: Option<f64>,
    pub hazen_williams_c: Option<f64>,
    pub slope_pct: Option<f64>,
    pub operating_pressure_kpa: Option<f64>,
    pub rated_pressure_kpa: Option<f64>,
    #[serde(default)]
    pub locked: bool,
}

pub fn mcp_manage_pipes(
    state: &StudioState,
    actor: &str,
    role: Role,
    req: PipeMcpRequest,
) -> Result<(Value, String), (StatusCode, String)> {
    match normalize_action(&req.action)?.as_str() {
        "list" => {
            let val = list_pipes_inner(state);
            let n = val["total_pipes"].as_u64().unwrap_or(0);
            Ok((val, format!("Listed {n} MEP pipe run(s)")))
        }
        "create" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "editor role required".to_string()));
            }
            let create_req = PipeCreateRequest {
                name: req.name.ok_or_else(|| (StatusCode::BAD_REQUEST, "name is required".to_string()))?,
                pipe_kind: req.pipe_kind.ok_or_else(|| (StatusCode::BAD_REQUEST, "pipe_kind is required".to_string()))?,
                diameter_mm: req.diameter_mm.ok_or_else(|| (StatusCode::BAD_REQUEST, "diameter_mm is required".to_string()))?,
                length_m: req.length_m.ok_or_else(|| (StatusCode::BAD_REQUEST, "length_m is required".to_string()))?,
                flow_l_s: req.flow_l_s.ok_or_else(|| (StatusCode::BAD_REQUEST, "flow_l_s is required".to_string()))?,
                roughness_mm: req.roughness_mm.ok_or_else(|| (StatusCode::BAD_REQUEST, "roughness_mm is required".to_string()))?,
                hazen_williams_c: req
                    .hazen_williams_c
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "hazen_williams_c is required".to_string()))?,
                slope_pct: req.slope_pct.ok_or_else(|| (StatusCode::BAD_REQUEST, "slope_pct is required".to_string()))?,
                operating_pressure_kpa: req
                    .operating_pressure_kpa
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "operating_pressure_kpa is required".to_string()))?,
                rated_pressure_kpa: req
                    .rated_pressure_kpa
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "rated_pressure_kpa is required".to_string()))?,
                locked: req.locked,
            };
            let val = create_pipe_inner(state, actor, create_req)?;
            Ok((val, "Created MEP pipe run".to_string()))
        }
        "delete" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "editor role required".to_string()));
            }
            let id = req.pipe_id.ok_or_else(|| (StatusCode::BAD_REQUEST, "pipe_id is required".to_string()))?;
            let val = delete_pipe_inner(state, actor, id)?;
            Ok((val, format!("Deleted MEP pipe run #{id}")))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{other}'"))),
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlumbingFixtureMcpRequest {
    pub action: String,
    pub fixture_id: Option<u32>,
    pub name: Option<String>,
    pub fixture_kind: Option<String>,
    pub host_pipe_id: Option<u32>,
    pub wsfu: Option<f64>,
    pub dfu: Option<f64>,
    pub trap_diameter_mm: Option<f64>,
    pub vent_diameter_mm: Option<f64>,
    pub vent_distance_m: Option<f64>,
    #[serde(default)]
    pub locked: bool,
}

pub fn mcp_manage_plumbing_fixtures(
    state: &StudioState,
    actor: &str,
    role: Role,
    req: PlumbingFixtureMcpRequest,
) -> Result<(Value, String), (StatusCode, String)> {
    match normalize_action(&req.action)?.as_str() {
        "list" => {
            let val = list_plumbing_fixtures_inner(state);
            let n = val["total_plumbing_fixtures"].as_u64().unwrap_or(0);
            Ok((val, format!("Listed {n} MEP plumbing fixture(s)")))
        }
        "create" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "editor role required".to_string()));
            }
            let create_req = PlumbingFixtureCreateRequest {
                name: req.name.ok_or_else(|| (StatusCode::BAD_REQUEST, "name is required".to_string()))?,
                fixture_kind: req.fixture_kind.ok_or_else(|| (StatusCode::BAD_REQUEST, "fixture_kind is required".to_string()))?,
                host_pipe_id: req.host_pipe_id,
                wsfu: req.wsfu.ok_or_else(|| (StatusCode::BAD_REQUEST, "wsfu is required".to_string()))?,
                dfu: req.dfu.ok_or_else(|| (StatusCode::BAD_REQUEST, "dfu is required".to_string()))?,
                trap_diameter_mm: req
                    .trap_diameter_mm
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "trap_diameter_mm is required".to_string()))?,
                vent_diameter_mm: req
                    .vent_diameter_mm
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "vent_diameter_mm is required".to_string()))?,
                vent_distance_m: req.vent_distance_m.ok_or_else(|| (StatusCode::BAD_REQUEST, "vent_distance_m is required".to_string()))?,
                locked: req.locked,
            };
            let val = create_plumbing_fixture_inner(state, actor, create_req)?;
            Ok((val, "Created MEP plumbing fixture".to_string()))
        }
        "delete" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "editor role required".to_string()));
            }
            let id = req.fixture_id.ok_or_else(|| (StatusCode::BAD_REQUEST, "fixture_id is required".to_string()))?;
            let val = delete_plumbing_fixture_inner(state, actor, id)?;
            Ok((val, format!("Deleted MEP plumbing fixture #{id}")))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{other}'"))),
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FireSprinklerMcpRequest {
    pub action: String,
    pub sprinkler_id: Option<u32>,
    pub name: Option<String>,
    pub hazard_class: Option<String>,
    pub k_factor_metric: Option<f64>,
    pub residual_pressure_bar: Option<f64>,
    pub coverage_area_m2: Option<f64>,
    pub design_area_m2: Option<f64>,
    #[serde(default)]
    pub locked: bool,
}

pub fn mcp_manage_fire_sprinklers(
    state: &StudioState,
    actor: &str,
    role: Role,
    req: FireSprinklerMcpRequest,
) -> Result<(Value, String), (StatusCode, String)> {
    match normalize_action(&req.action)?.as_str() {
        "list" => {
            let val = list_fire_sprinklers_inner(state);
            let n = val["total_fire_sprinklers"].as_u64().unwrap_or(0);
            Ok((val, format!("Listed {n} MEP fire sprinkler system(s)")))
        }
        "create" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "editor role required".to_string()));
            }
            let create_req = FireSprinklerCreateRequest {
                name: req.name.ok_or_else(|| (StatusCode::BAD_REQUEST, "name is required".to_string()))?,
                hazard_class: req.hazard_class.ok_or_else(|| (StatusCode::BAD_REQUEST, "hazard_class is required".to_string()))?,
                k_factor_metric: req.k_factor_metric.ok_or_else(|| (StatusCode::BAD_REQUEST, "k_factor_metric is required".to_string()))?,
                residual_pressure_bar: req
                    .residual_pressure_bar
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "residual_pressure_bar is required".to_string()))?,
                coverage_area_m2: req
                    .coverage_area_m2
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "coverage_area_m2 is required".to_string()))?,
                design_area_m2: req.design_area_m2.ok_or_else(|| (StatusCode::BAD_REQUEST, "design_area_m2 is required".to_string()))?,
                locked: req.locked,
            };
            let val = create_fire_sprinkler_inner(state, actor, create_req)?;
            Ok((val, "Created MEP fire sprinkler system".to_string()))
        }
        "delete" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "editor role required".to_string()));
            }
            let id = req.sprinkler_id.ok_or_else(|| (StatusCode::BAD_REQUEST, "sprinkler_id is required".to_string()))?;
            let val = delete_fire_sprinkler_inner(state, actor, id)?;
            Ok((val, format!("Deleted MEP fire sprinkler system #{id}")))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{other}'"))),
    }
}
