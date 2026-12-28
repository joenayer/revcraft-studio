//! Phase 76: Revit Structural Reinforcement & Steel Connections Suite (MCP #229-#231 -> 231 tools).
//!
//! 1. Rebar Sets (`RB`, `GET/POST/DELETE /api/studio/structure/rebar`, MCP `#229 revcraft_manage_rebar`)
//! 2. Steel Baseplates & Moment Connections (`SC`, `GET/POST/DELETE /api/studio/structure/connections`, MCP `#230 revcraft_manage_connections`)
//! 3. Post-Tensioned Tendons & Cables (`PT`, `GET/POST/DELETE /api/studio/structure/tendons`, MCP `#231 revcraft_manage_tendons`)

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use revcraft_cloud_workshare::Role;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::f64::consts::PI;

use crate::{StudioCommand, StudioState, require_studio_role};

fn err_json((status, msg): (StatusCode, String)) -> (StatusCode, Json<Value>) {
    (status, Json(json!({ "error": msg })))
}

pub const MAX_REBAR_SETS: usize = 512;
pub const MAX_CONNECTIONS: usize = 512;
pub const MAX_TENDONS: usize = 512;
const MAX_SHORT_TEXT_LEN: usize = 128;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RebarSetItem {
    pub id: u32,
    pub name: String,
    pub rebar_kind: String,
    pub bar_diameter_mm: f64,
    pub bar_count: u32,
    pub section_width_mm: f64,
    pub effective_depth_mm: f64,
    pub clear_cover_mm: f64,
    pub bar_spacing_mm: f64,
    pub grade: String,
    pub steel_area_mm2: f64,
    pub reinforcement_ratio_rho: f64,
    pub aci_compliant: bool,
    pub locked: bool,
    pub created_by: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SteelConnectionItem {
    pub id: u32,
    pub name: String,
    pub connection_kind: String,
    pub bolt_count: u32,
    pub bolt_shear_demand_kn: f64,
    pub bolt_shear_capacity_kn: f64,
    pub weld_demand_kn: f64,
    pub weld_capacity_kn: f64,
    pub plate_bearing_stress_mpa: f64,
    pub allowable_bearing_mpa: f64,
    pub steel_grade: String,
    pub bolt_utilization_ratio: f64,
    pub weld_utilization_ratio: f64,
    pub bearing_utilization_ratio: f64,
    pub governing_utilization_ratio: f64,
    pub aisc_connection_compliant: bool,
    pub locked: bool,
    pub created_by: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PtTendonItem {
    pub id: u32,
    pub name: String,
    pub tendon_kind: String,
    pub host_rebar_id: Option<u32>,
    pub jacking_force_kn: f64,
    pub prestress_loss_pct: f64,
    pub span_m: f64,
    pub sag_eccentricity_m: f64,
    pub section_depth_m: f64,
    pub dead_load_kn_m: f64,
    pub strand_spec: String,
    pub effective_force_kn: f64,
    pub equivalent_uplift_kn_m: f64,
    pub balanced_load_ratio: f64,
    pub eccentricity_ratio: f64,
    pub pt_compliant: bool,
    pub locked: bool,
    pub created_by: String,
}

fn validate_short_text(raw: &str, field: &str) -> Result<String, (StatusCode, String)> {
    if raw.chars().any(char::is_control) {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must not contain control characters")));
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().count() > MAX_SHORT_TEXT_LEN {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must be 1..={MAX_SHORT_TEXT_LEN} characters")));
    }
    Ok(trimmed.to_string())
}

fn validate_finite_range(v: f64, min: f64, max: f64, field: &str) -> Result<f64, (StatusCode, String)> {
    if !v.is_finite() || v < min || v > max {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must be finite and within {min}..={max}")));
    }
    Ok(v)
}

fn normalize_rebar_kind(raw: &str) -> Result<String, (StatusCode, String)> {
    if raw.chars().any(char::is_control) {
        return Err((StatusCode::BAD_REQUEST, "rebar_kind must not contain control characters".to_string()));
    }
    match raw.trim().to_ascii_lowercase().as_str() {
        "flexural_main" | "shear_stirrup" | "column_tie" | "slab_mesh" | "temperature_shrinkage" => Ok(raw.trim().to_ascii_lowercase()),
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported rebar_kind: {other}"))),
    }
}

fn normalize_connection_kind(raw: &str) -> Result<String, (StatusCode, String)> {
    if raw.chars().any(char::is_control) {
        return Err((StatusCode::BAD_REQUEST, "connection_kind must not contain control characters".to_string()));
    }
    match raw.trim().to_ascii_lowercase().as_str() {
        "baseplate_anchor" | "bolted_moment_endplate" | "welded_flange_bolted_web" | "shear_tab" | "gusset_brace_plate" => {
            Ok(raw.trim().to_ascii_lowercase())
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported connection_kind: {other}"))),
    }
}

fn normalize_tendon_kind(raw: &str) -> Result<String, (StatusCode, String)> {
    if raw.chars().any(char::is_control) {
        return Err((StatusCode::BAD_REQUEST, "tendon_kind must not contain control characters".to_string()));
    }
    match raw.trim().to_ascii_lowercase().as_str() {
        "unbonded_monostrand" | "bonded_multistrand" | "external_cable" | "slab_banded" | "slab_distributed" => {
            Ok(raw.trim().to_ascii_lowercase())
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported tendon_kind: {other}"))),
    }
}

// ---------------------------------------------------------------------------
// 1. Rebar Sets (RB)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RebarCreateRequest {
    pub name: String,
    pub rebar_kind: String,
    pub bar_diameter_mm: f64,
    pub bar_count: u32,
    pub section_width_mm: f64,
    pub effective_depth_mm: f64,
    pub clear_cover_mm: f64,
    pub bar_spacing_mm: f64,
    #[serde(default)]
    pub grade: Option<String>,
    #[serde(default)]
    pub locked: bool,
}

pub(crate) fn list_rebar_inner(state: &StudioState) -> Value {
    let cat = state.catalog.read().unwrap_or_else(|e| e.into_inner());
    json!({
        "rebar_sets": cat.structure_rebar,
        "total_rebar_sets": cat.structure_rebar.len(),
    })
}

pub(crate) fn create_rebar_inner(state: &StudioState, actor: &str, req: RebarCreateRequest) -> Result<Value, (StatusCode, String)> {
    let name = validate_short_text(&req.name, "name")?;
    let rebar_kind = normalize_rebar_kind(&req.rebar_kind)?;
    let bar_diameter_mm = validate_finite_range(req.bar_diameter_mm, 6.0, 57.0, "bar_diameter_mm")?;
    if req.bar_count == 0 || req.bar_count > 200 {
        return Err((StatusCode::BAD_REQUEST, "bar_count must be within 1..=200".to_string()));
    }
    let section_width_mm = validate_finite_range(req.section_width_mm, 100.0, 10_000.0, "section_width_mm")?;
    let effective_depth_mm = validate_finite_range(req.effective_depth_mm, 50.0, 5_000.0, "effective_depth_mm")?;
    let clear_cover_mm = validate_finite_range(req.clear_cover_mm, 10.0, 200.0, "clear_cover_mm")?;
    let bar_spacing_mm = validate_finite_range(req.bar_spacing_mm, 25.0, 1_000.0, "bar_spacing_mm")?;
    let grade = match req.grade {
        Some(g) => validate_short_text(&g, "grade")?,
        None => "ASTM A615 Gr 60".to_string(),
    };

    let radius_mm = bar_diameter_mm / 2.0;
    let steel_area_mm2 = f64::from(req.bar_count) * PI * radius_mm * radius_mm;
    let reinforcement_ratio_rho = steel_area_mm2 / (section_width_mm * effective_depth_mm);
    let aci_compliant = (0.0018 - 1e-9..=0.025 + 1e-9).contains(&reinforcement_ratio_rho)
        && clear_cover_mm >= 20.0 - 1e-9
        && bar_spacing_mm <= 450.0 + 1e-9;

    // Canonical lock order: history -> catalog
    let mut hist = state.history.write().unwrap_or_else(|e| e.into_inner());
    let mut cat = state.catalog.write().unwrap_or_else(|e| e.into_inner());
    if cat.structure_rebar.len() >= MAX_REBAR_SETS {
        return Err((StatusCode::BAD_REQUEST, format!("rebar set limit reached ({MAX_REBAR_SETS})")));
    }
    let next_id = cat
        .structure_rebar
        .iter()
        .map(|r| r.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "rebar id overflow".to_string()))?;

    let before_rebar = cat.structure_rebar.clone();
    let item = RebarSetItem {
        id: next_id,
        name: name.clone(),
        rebar_kind,
        bar_diameter_mm,
        bar_count: req.bar_count,
        section_width_mm,
        effective_depth_mm,
        clear_cover_mm,
        bar_spacing_mm,
        grade,
        steel_area_mm2,
        reinforcement_ratio_rho,
        aci_compliant,
        locked: req.locked,
        created_by: actor.to_string(),
    };
    cat.structure_rebar.push(item.clone());
    let after_rebar = cat.structure_rebar.clone();
    let total = cat.structure_rebar.len();
    hist.push_undo(StudioCommand::RebarChanged { before: before_rebar, after: after_rebar, before_tendons: None, after_tendons: None });
    drop(cat);
    drop(hist);
    state.emit_studio_event("structure_rebar_created", actor, Some(item.id), Some("structure".to_string()));
    Ok(json!({
        "rebar_set": item,
        "total_rebar_sets": total,
    }))
}

pub(crate) fn delete_rebar_inner(state: &StudioState, actor: &str, id: u32) -> Result<Value, (StatusCode, String)> {
    // Canonical lock order: history -> catalog
    let mut hist = state.history.write().unwrap_or_else(|e| e.into_inner());
    let mut cat = state.catalog.write().unwrap_or_else(|e| e.into_inner());
    let idx =
        cat.structure_rebar.iter().position(|r| r.id == id).ok_or_else(|| (StatusCode::NOT_FOUND, format!("rebar set #{id} not found")))?;
    if cat.structure_rebar[idx].locked {
        return Err((StatusCode::CONFLICT, format!("rebar set #{id} is locked and cannot be deleted")));
    }
    if cat.structure_tendons.iter().any(|t| t.host_rebar_id == Some(id) && t.locked) {
        return Err((StatusCode::CONFLICT, format!("rebar set #{id} hosts locked PT tendon(s) and cannot be deleted")));
    }

    let before_rebar = cat.structure_rebar.clone();
    let before_tendons = cat.structure_tendons.clone();
    let removed = cat.structure_rebar.remove(idx);
    let before_pt_len = cat.structure_tendons.len();
    cat.structure_tendons.retain(|t| t.host_rebar_id != Some(id));
    let pruned_tendons = before_pt_len - cat.structure_tendons.len();
    let after_rebar = cat.structure_rebar.clone();
    let after_tendons = cat.structure_tendons.clone();
    let total = cat.structure_rebar.len();

    hist.push_undo(StudioCommand::RebarChanged {
        before: before_rebar,
        after: after_rebar,
        before_tendons: Some(before_tendons),
        after_tendons: Some(after_tendons),
    });
    drop(cat);
    drop(hist);
    state.emit_studio_event("structure_rebar_deleted", actor, Some(id), Some(removed.name));
    Ok(json!({
        "deleted_rebar_id": id,
        "pruned_tendons": pruned_tendons,
        "total_rebar_sets": total,
    }))
}

pub async fn api_structure_rebar_list(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let _user = require_studio_role(&state, &headers, Role::Viewer).map_err(err_json)?;
    Ok(Json(list_rebar_inner(&state)))
}

pub async fn api_structure_rebar_create(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<RebarCreateRequest>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, Json<Value>)> {
    let user = require_studio_role(&state, &headers, Role::Editor).map_err(err_json)?;
    let out = create_rebar_inner(&state, &user.user, req).map_err(err_json)?;
    Ok((StatusCode::CREATED, Json(out)))
}

pub async fn api_structure_rebar_delete(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let user = require_studio_role(&state, &headers, Role::Editor).map_err(err_json)?;
    let out = delete_rebar_inner(&state, &user.user, id).map_err(err_json)?;
    Ok(Json(out))
}

// ---------------------------------------------------------------------------
// 2. Steel Baseplates & Moment Connections (SC)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConnectionCreateRequest {
    pub name: String,
    pub connection_kind: String,
    pub bolt_count: u32,
    pub bolt_shear_demand_kn: f64,
    pub bolt_shear_capacity_kn: f64,
    pub weld_demand_kn: f64,
    pub weld_capacity_kn: f64,
    pub plate_bearing_stress_mpa: f64,
    pub allowable_bearing_mpa: f64,
    #[serde(default)]
    pub steel_grade: Option<String>,
    #[serde(default)]
    pub locked: bool,
}

pub(crate) fn list_connections_inner(state: &StudioState) -> Value {
    let cat = state.catalog.read().unwrap_or_else(|e| e.into_inner());
    json!({
        "connections": cat.structure_connections,
        "total_connections": cat.structure_connections.len(),
    })
}

pub(crate) fn create_connection_inner(
    state: &StudioState,
    actor: &str,
    req: ConnectionCreateRequest,
) -> Result<Value, (StatusCode, String)> {
    let name = validate_short_text(&req.name, "name")?;
    let connection_kind = normalize_connection_kind(&req.connection_kind)?;
    if req.bolt_count < 2 || req.bolt_count > 64 {
        return Err((StatusCode::BAD_REQUEST, "bolt_count must be within 2..=64".to_string()));
    }
    let bolt_shear_demand_kn = validate_finite_range(req.bolt_shear_demand_kn, 0.0, 50_000.0, "bolt_shear_demand_kn")?;
    let bolt_shear_capacity_kn = validate_finite_range(req.bolt_shear_capacity_kn, 1.0, 100_000.0, "bolt_shear_capacity_kn")?;
    let weld_demand_kn = validate_finite_range(req.weld_demand_kn, 0.0, 50_000.0, "weld_demand_kn")?;
    let weld_capacity_kn = validate_finite_range(req.weld_capacity_kn, 1.0, 100_000.0, "weld_capacity_kn")?;
    let plate_bearing_stress_mpa = validate_finite_range(req.plate_bearing_stress_mpa, 0.0, 500.0, "plate_bearing_stress_mpa")?;
    let allowable_bearing_mpa = validate_finite_range(req.allowable_bearing_mpa, 1.0, 500.0, "allowable_bearing_mpa")?;
    let steel_grade = match req.steel_grade {
        Some(g) => validate_short_text(&g, "steel_grade")?,
        None => "ASTM A36 / A325".to_string(),
    };

    let bolt_utilization_ratio = bolt_shear_demand_kn / (f64::from(req.bolt_count) * bolt_shear_capacity_kn);
    let weld_utilization_ratio = weld_demand_kn / weld_capacity_kn;
    let bearing_utilization_ratio = plate_bearing_stress_mpa / allowable_bearing_mpa;
    let governing_utilization_ratio = bolt_utilization_ratio.max(weld_utilization_ratio).max(bearing_utilization_ratio);
    let aisc_connection_compliant = governing_utilization_ratio <= 1.0 + 1e-9;

    // Canonical lock order: history -> catalog
    let mut hist = state.history.write().unwrap_or_else(|e| e.into_inner());
    let mut cat = state.catalog.write().unwrap_or_else(|e| e.into_inner());
    if cat.structure_connections.len() >= MAX_CONNECTIONS {
        return Err((StatusCode::BAD_REQUEST, format!("steel connection limit reached ({MAX_CONNECTIONS})")));
    }
    let next_id = cat
        .structure_connections
        .iter()
        .map(|c| c.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "connection id overflow".to_string()))?;

    let before_connections = cat.structure_connections.clone();
    let item = SteelConnectionItem {
        id: next_id,
        name: name.clone(),
        connection_kind,
        bolt_count: req.bolt_count,
        bolt_shear_demand_kn,
        bolt_shear_capacity_kn,
        weld_demand_kn,
        weld_capacity_kn,
        plate_bearing_stress_mpa,
        allowable_bearing_mpa,
        steel_grade,
        bolt_utilization_ratio,
        weld_utilization_ratio,
        bearing_utilization_ratio,
        governing_utilization_ratio,
        aisc_connection_compliant,
        locked: req.locked,
        created_by: actor.to_string(),
    };
    cat.structure_connections.push(item.clone());
    let after_connections = cat.structure_connections.clone();
    let total = cat.structure_connections.len();
    hist.push_undo(StudioCommand::ConnectionsChanged { before: before_connections, after: after_connections });
    drop(cat);
    drop(hist);
    state.emit_studio_event("structure_connection_created", actor, Some(item.id), Some("structure".to_string()));
    Ok(json!({
        "connection": item,
        "total_connections": total,
    }))
}

pub(crate) fn delete_connection_inner(state: &StudioState, actor: &str, id: u32) -> Result<Value, (StatusCode, String)> {
    // Canonical lock order: history -> catalog
    let mut hist = state.history.write().unwrap_or_else(|e| e.into_inner());
    let mut cat = state.catalog.write().unwrap_or_else(|e| e.into_inner());
    let idx = cat
        .structure_connections
        .iter()
        .position(|c| c.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("connection #{id} not found")))?;
    if cat.structure_connections[idx].locked {
        return Err((StatusCode::CONFLICT, format!("connection #{id} is locked and cannot be deleted")));
    }
    let before_connections = cat.structure_connections.clone();
    let removed = cat.structure_connections.remove(idx);
    let after_connections = cat.structure_connections.clone();
    let total = cat.structure_connections.len();
    hist.push_undo(StudioCommand::ConnectionsChanged { before: before_connections, after: after_connections });
    drop(cat);
    drop(hist);
    state.emit_studio_event("structure_connection_deleted", actor, Some(id), Some(removed.name));
    Ok(json!({
        "deleted_connection_id": id,
        "total_connections": total,
    }))
}

pub async fn api_structure_connections_list(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let _user = require_studio_role(&state, &headers, Role::Viewer).map_err(err_json)?;
    Ok(Json(list_connections_inner(&state)))
}

pub async fn api_structure_connections_create(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<ConnectionCreateRequest>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, Json<Value>)> {
    let user = require_studio_role(&state, &headers, Role::Editor).map_err(err_json)?;
    let out = create_connection_inner(&state, &user.user, req).map_err(err_json)?;
    Ok((StatusCode::CREATED, Json(out)))
}

pub async fn api_structure_connections_delete(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let user = require_studio_role(&state, &headers, Role::Editor).map_err(err_json)?;
    let out = delete_connection_inner(&state, &user.user, id).map_err(err_json)?;
    Ok(Json(out))
}

// ---------------------------------------------------------------------------
// 3. Post-Tensioned Tendons & Cables (PT)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TendonCreateRequest {
    pub name: String,
    pub tendon_kind: String,
    #[serde(default)]
    pub host_rebar_id: Option<u32>,
    pub jacking_force_kn: f64,
    pub prestress_loss_pct: f64,
    pub span_m: f64,
    pub sag_eccentricity_m: f64,
    pub section_depth_m: f64,
    pub dead_load_kn_m: f64,
    #[serde(default)]
    pub strand_spec: Option<String>,
    #[serde(default)]
    pub locked: bool,
}

pub(crate) fn list_tendons_inner(state: &StudioState) -> Value {
    let cat = state.catalog.read().unwrap_or_else(|e| e.into_inner());
    json!({
        "tendons": cat.structure_tendons,
        "total_tendons": cat.structure_tendons.len(),
    })
}

pub(crate) fn create_tendon_inner(state: &StudioState, actor: &str, req: TendonCreateRequest) -> Result<Value, (StatusCode, String)> {
    let name = validate_short_text(&req.name, "name")?;
    let tendon_kind = normalize_tendon_kind(&req.tendon_kind)?;
    let jacking_force_kn = validate_finite_range(req.jacking_force_kn, 10.0, 50_000.0, "jacking_force_kn")?;
    let prestress_loss_pct = validate_finite_range(req.prestress_loss_pct, 0.0, 50.0, "prestress_loss_pct")?;
    let span_m = validate_finite_range(req.span_m, 1.0, 150.0, "span_m")?;
    let sag_eccentricity_m = validate_finite_range(req.sag_eccentricity_m, 0.01, 5.0, "sag_eccentricity_m")?;
    let section_depth_m = validate_finite_range(req.section_depth_m, 0.1, 10.0, "section_depth_m")?;
    let dead_load_kn_m = validate_finite_range(req.dead_load_kn_m, 0.1, 1_000.0, "dead_load_kn_m")?;
    let strand_spec = match req.strand_spec {
        Some(s) => validate_short_text(&s, "strand_spec")?,
        None => "ASTM A416 1860 MPa".to_string(),
    };

    let effective_force_kn = jacking_force_kn * (1.0 - prestress_loss_pct / 100.0);
    let equivalent_uplift_kn_m = (8.0 * effective_force_kn * sag_eccentricity_m) / span_m.powi(2);
    let balanced_load_ratio = equivalent_uplift_kn_m / dead_load_kn_m;
    let eccentricity_ratio = sag_eccentricity_m / section_depth_m;
    let pt_compliant = (0.50 - 1e-9..=1.05 + 1e-9).contains(&balanced_load_ratio) && eccentricity_ratio <= 0.45 + 1e-9;

    // Canonical lock order: history -> catalog
    let mut hist = state.history.write().unwrap_or_else(|e| e.into_inner());
    let mut cat = state.catalog.write().unwrap_or_else(|e| e.into_inner());
    if let Some(host_id) = req.host_rebar_id
        && !cat.structure_rebar.iter().any(|r| r.id == host_id)
    {
        return Err((StatusCode::NOT_FOUND, format!("host rebar set #{host_id} not found")));
    }
    if cat.structure_tendons.len() >= MAX_TENDONS {
        return Err((StatusCode::BAD_REQUEST, format!("PT tendon limit reached ({MAX_TENDONS})")));
    }
    let next_id = cat
        .structure_tendons
        .iter()
        .map(|t| t.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "tendon id overflow".to_string()))?;

    let before_tendons = cat.structure_tendons.clone();
    let item = PtTendonItem {
        id: next_id,
        name: name.clone(),
        tendon_kind,
        host_rebar_id: req.host_rebar_id,
        jacking_force_kn,
        prestress_loss_pct,
        span_m,
        sag_eccentricity_m,
        section_depth_m,
        dead_load_kn_m,
        strand_spec,
        effective_force_kn,
        equivalent_uplift_kn_m,
        balanced_load_ratio,
        eccentricity_ratio,
        pt_compliant,
        locked: req.locked,
        created_by: actor.to_string(),
    };
    cat.structure_tendons.push(item.clone());
    let after_tendons = cat.structure_tendons.clone();
    let total = cat.structure_tendons.len();
    hist.push_undo(StudioCommand::TendonsChanged { before: before_tendons, after: after_tendons });
    drop(cat);
    drop(hist);
    state.emit_studio_event("structure_tendon_created", actor, Some(item.id), Some("structure".to_string()));
    Ok(json!({
        "tendon": item,
        "total_tendons": total,
    }))
}

pub(crate) fn delete_tendon_inner(state: &StudioState, actor: &str, id: u32) -> Result<Value, (StatusCode, String)> {
    // Canonical lock order: history -> catalog
    let mut hist = state.history.write().unwrap_or_else(|e| e.into_inner());
    let mut cat = state.catalog.write().unwrap_or_else(|e| e.into_inner());
    let idx =
        cat.structure_tendons.iter().position(|t| t.id == id).ok_or_else(|| (StatusCode::NOT_FOUND, format!("tendon #{id} not found")))?;
    if cat.structure_tendons[idx].locked {
        return Err((StatusCode::CONFLICT, format!("tendon #{id} is locked and cannot be deleted")));
    }
    let before_tendons = cat.structure_tendons.clone();
    let removed = cat.structure_tendons.remove(idx);
    let after_tendons = cat.structure_tendons.clone();
    let total = cat.structure_tendons.len();
    hist.push_undo(StudioCommand::TendonsChanged { before: before_tendons, after: after_tendons });
    drop(cat);
    drop(hist);
    state.emit_studio_event("structure_tendon_deleted", actor, Some(id), Some(removed.name));
    Ok(json!({
        "deleted_tendon_id": id,
        "total_tendons": total,
    }))
}

pub async fn api_structure_tendons_list(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let _user = require_studio_role(&state, &headers, Role::Viewer).map_err(err_json)?;
    Ok(Json(list_tendons_inner(&state)))
}

pub async fn api_structure_tendons_create(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<TendonCreateRequest>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, Json<Value>)> {
    let user = require_studio_role(&state, &headers, Role::Editor).map_err(err_json)?;
    let out = create_tendon_inner(&state, &user.user, req).map_err(err_json)?;
    Ok((StatusCode::CREATED, Json(out)))
}

pub async fn api_structure_tendons_delete(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let user = require_studio_role(&state, &headers, Role::Editor).map_err(err_json)?;
    let out = delete_tendon_inner(&state, &user.user, id).map_err(err_json)?;
    Ok(Json(out))
}

// ---------------------------------------------------------------------------
// MCP #229-#231 Adapters
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RebarMcpRequest {
    pub action: String,
    #[serde(default)]
    pub rebar_id: Option<u32>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub rebar_kind: Option<String>,
    #[serde(default)]
    pub bar_diameter_mm: Option<f64>,
    #[serde(default)]
    pub bar_count: Option<u32>,
    #[serde(default)]
    pub section_width_mm: Option<f64>,
    #[serde(default)]
    pub effective_depth_mm: Option<f64>,
    #[serde(default)]
    pub clear_cover_mm: Option<f64>,
    #[serde(default)]
    pub bar_spacing_mm: Option<f64>,
    #[serde(default)]
    pub grade: Option<String>,
    #[serde(default)]
    pub locked: Option<bool>,
}

pub(crate) fn mcp_manage_rebar(
    state: &StudioState,
    actor: &str,
    role: Role,
    req: RebarMcpRequest,
) -> Result<(Value, String), (StatusCode, String)> {
    match req.action.trim().to_ascii_lowercase().as_str() {
        "list" => {
            let v = list_rebar_inner(state);
            let n = v["total_rebar_sets"].as_u64().unwrap_or(0);
            Ok((v, format!("Listed {n} rebar set(s).")))
        }
        "create" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "editor or admin role required to create rebar sets".to_string()));
            }
            let name = req.name.ok_or((StatusCode::BAD_REQUEST, "name is required for create".to_string()))?;
            let create = RebarCreateRequest {
                name,
                rebar_kind: req.rebar_kind.unwrap_or_else(|| "flexural_main".to_string()),
                bar_diameter_mm: req.bar_diameter_mm.unwrap_or(25.0),
                bar_count: req.bar_count.unwrap_or(4),
                section_width_mm: req.section_width_mm.unwrap_or(400.0),
                effective_depth_mm: req.effective_depth_mm.unwrap_or(500.0),
                clear_cover_mm: req.clear_cover_mm.unwrap_or(40.0),
                bar_spacing_mm: req.bar_spacing_mm.unwrap_or(100.0),
                grade: req.grade,
                locked: req.locked.unwrap_or(false),
            };
            let v = create_rebar_inner(state, actor, create)?;
            let id = v["rebar_set"]["id"].as_u64().unwrap_or(0);
            Ok((v, format!("Created rebar set #{id}.")))
        }
        "delete" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "editor or admin role required to delete rebar sets".to_string()));
            }
            let id = req.rebar_id.ok_or((StatusCode::BAD_REQUEST, "rebar_id is required for delete".to_string()))?;
            let v = delete_rebar_inner(state, actor, id)?;
            Ok((v, format!("Deleted rebar set #{id}.")))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{other}' (expected list, create, or delete)"))),
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ConnectionMcpRequest {
    pub action: String,
    #[serde(default)]
    pub connection_id: Option<u32>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub connection_kind: Option<String>,
    #[serde(default)]
    pub bolt_count: Option<u32>,
    #[serde(default)]
    pub bolt_shear_demand_kn: Option<f64>,
    #[serde(default)]
    pub bolt_shear_capacity_kn: Option<f64>,
    #[serde(default)]
    pub weld_demand_kn: Option<f64>,
    #[serde(default)]
    pub weld_capacity_kn: Option<f64>,
    #[serde(default)]
    pub plate_bearing_stress_mpa: Option<f64>,
    #[serde(default)]
    pub allowable_bearing_mpa: Option<f64>,
    #[serde(default)]
    pub steel_grade: Option<String>,
    #[serde(default)]
    pub locked: Option<bool>,
}

pub(crate) fn mcp_manage_connections(
    state: &StudioState,
    actor: &str,
    role: Role,
    req: ConnectionMcpRequest,
) -> Result<(Value, String), (StatusCode, String)> {
    match req.action.trim().to_ascii_lowercase().as_str() {
        "list" => {
            let v = list_connections_inner(state);
            let n = v["total_connections"].as_u64().unwrap_or(0);
            Ok((v, format!("Listed {n} steel connection(s).")))
        }
        "create" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "editor or admin role required to create steel connections".to_string()));
            }
            let name = req.name.ok_or((StatusCode::BAD_REQUEST, "name is required for create".to_string()))?;
            let create = ConnectionCreateRequest {
                name,
                connection_kind: req.connection_kind.unwrap_or_else(|| "baseplate_anchor".to_string()),
                bolt_count: req.bolt_count.unwrap_or(4),
                bolt_shear_demand_kn: req.bolt_shear_demand_kn.unwrap_or(200.0),
                bolt_shear_capacity_kn: req.bolt_shear_capacity_kn.unwrap_or(100.0),
                weld_demand_kn: req.weld_demand_kn.unwrap_or(250.0),
                weld_capacity_kn: req.weld_capacity_kn.unwrap_or(400.0),
                plate_bearing_stress_mpa: req.plate_bearing_stress_mpa.unwrap_or(12.0),
                allowable_bearing_mpa: req.allowable_bearing_mpa.unwrap_or(20.0),
                steel_grade: req.steel_grade,
                locked: req.locked.unwrap_or(false),
            };
            let v = create_connection_inner(state, actor, create)?;
            let id = v["connection"]["id"].as_u64().unwrap_or(0);
            Ok((v, format!("Created steel connection #{id}.")))
        }
        "delete" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "editor or admin role required to delete steel connections".to_string()));
            }
            let id = req.connection_id.ok_or((StatusCode::BAD_REQUEST, "connection_id is required for delete".to_string()))?;
            let v = delete_connection_inner(state, actor, id)?;
            Ok((v, format!("Deleted steel connection #{id}.")))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{other}' (expected list, create, or delete)"))),
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TendonMcpRequest {
    pub action: String,
    #[serde(default)]
    pub tendon_id: Option<u32>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub tendon_kind: Option<String>,
    #[serde(default)]
    pub host_rebar_id: Option<u32>,
    #[serde(default)]
    pub jacking_force_kn: Option<f64>,
    #[serde(default)]
    pub prestress_loss_pct: Option<f64>,
    #[serde(default)]
    pub span_m: Option<f64>,
    #[serde(default)]
    pub sag_eccentricity_m: Option<f64>,
    #[serde(default)]
    pub section_depth_m: Option<f64>,
    #[serde(default)]
    pub dead_load_kn_m: Option<f64>,
    #[serde(default)]
    pub strand_spec: Option<String>,
    #[serde(default)]
    pub locked: Option<bool>,
}

pub(crate) fn mcp_manage_tendons(
    state: &StudioState,
    actor: &str,
    role: Role,
    req: TendonMcpRequest,
) -> Result<(Value, String), (StatusCode, String)> {
    match req.action.trim().to_ascii_lowercase().as_str() {
        "list" => {
            let v = list_tendons_inner(state);
            let n = v["total_tendons"].as_u64().unwrap_or(0);
            Ok((v, format!("Listed {n} PT tendon(s).")))
        }
        "create" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "editor or admin role required to create PT tendons".to_string()));
            }
            let name = req.name.ok_or((StatusCode::BAD_REQUEST, "name is required for create".to_string()))?;
            let create = TendonCreateRequest {
                name,
                tendon_kind: req.tendon_kind.unwrap_or_else(|| "unbonded_monostrand".to_string()),
                host_rebar_id: req.host_rebar_id,
                jacking_force_kn: req.jacking_force_kn.unwrap_or(200.0),
                prestress_loss_pct: req.prestress_loss_pct.unwrap_or(15.0),
                span_m: req.span_m.unwrap_or(10.0),
                sag_eccentricity_m: req.sag_eccentricity_m.unwrap_or(0.12),
                section_depth_m: req.section_depth_m.unwrap_or(0.30),
                dead_load_kn_m: req.dead_load_kn_m.unwrap_or(2.0),
                strand_spec: req.strand_spec,
                locked: req.locked.unwrap_or(false),
            };
            let v = create_tendon_inner(state, actor, create)?;
            let id = v["tendon"]["id"].as_u64().unwrap_or(0);
            Ok((v, format!("Created PT tendon #{id}.")))
        }
        "delete" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "editor or admin role required to delete PT tendons".to_string()));
            }
            let id = req.tendon_id.ok_or((StatusCode::BAD_REQUEST, "tendon_id is required for delete".to_string()))?;
            let v = delete_tendon_inner(state, actor, id)?;
            Ok((v, format!("Deleted PT tendon #{id}.")))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{other}' (expected list, create, or delete)"))),
    }
}
