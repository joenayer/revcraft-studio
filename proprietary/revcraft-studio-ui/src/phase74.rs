//! Phase 74: Revit Structural Foundations & Geotechnical Retaining Suite (MCP #223-#225 -> 225 tools).
//!
//! 1. Footings (`FT`, `GET/POST/DELETE /api/studio/foundations/footings`, MCP `#223 revcraft_manage_footings`)
//! 2. Piles (`PL`, `GET/POST/DELETE /api/studio/foundations/piles`, MCP `#224 revcraft_manage_piles`)
//! 3. Retaining Walls (`RW`, `GET/POST/DELETE /api/studio/foundations/retaining-walls`, MCP `#225 revcraft_manage_retaining_walls`)
//!
//! Enforces canonical lock order (`writer -> history -> catalog`), `#[serde(deny_unknown_fields)]`,
//! `checked_add(1)` IDs, locked-item & locked-bound-pile `409 CONFLICT` guards, atomic
//! footing->pile cascade Undo/Redo snapshots, and repo-standard 512 DoS caps (`400 BAD_REQUEST`).

use std::f64::consts::PI;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use revcraft_cloud_workshare::Role;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{StudioCommand, StudioState, require_studio_role};

pub(crate) const MAX_FOOTINGS: usize = 512;
pub(crate) const MAX_PILES: usize = 512;
pub(crate) const MAX_RETAINING_WALLS: usize = 512;
const MAX_SHORT_TEXT_LEN: usize = 128;

const MIN_FOOTING_WIDTH_M: f64 = 0.2;
const MAX_FOOTING_WIDTH_M: f64 = 100.0;
const MIN_FOOTING_LENGTH_M: f64 = 0.2;
const MAX_FOOTING_LENGTH_M: f64 = 200.0;
const MIN_FOOTING_THICKNESS_M: f64 = 0.1;
const MAX_FOOTING_THICKNESS_M: f64 = 10.0;
const MAX_FOOTING_LOAD_KN: f64 = 500_000.0;
const MIN_ALLOWABLE_BEARING_KPA: f64 = 10.0;
const MAX_ALLOWABLE_BEARING_KPA: f64 = 10_000.0;
const ACI_MIN_FOOTING_THICKNESS_M: f64 = 0.30;

const MIN_PILE_DIAMETER_M: f64 = 0.05;
const MAX_PILE_DIAMETER_M: f64 = 5.0;
const MIN_PILE_LENGTH_M: f64 = 1.0;
const MAX_PILE_LENGTH_M: f64 = 120.0;
const MAX_PILE_DESIGN_LOAD_KN: f64 = 100_000.0;
const MIN_PILE_AXIAL_CAPACITY_KN: f64 = 10.0;
const MAX_PILE_AXIAL_CAPACITY_KN: f64 = 200_000.0;
const GEO_MIN_PILE_LENGTH_M: f64 = 3.0;

const MIN_RW_HEIGHT_M: f64 = 0.3;
const MAX_RW_HEIGHT_M: f64 = 30.0;
const MIN_RW_LENGTH_M: f64 = 0.5;
const MAX_RW_LENGTH_M: f64 = 500.0;
const MIN_RW_BASE_WIDTH_M: f64 = 0.2;
const MAX_RW_BASE_WIDTH_M: f64 = 20.0;
const MIN_SOIL_UNIT_WEIGHT_KN_M3: f64 = 10.0;
const MAX_SOIL_UNIT_WEIGHT_KN_M3: f64 = 26.0;
const MIN_FRICTION_ANGLE_DEG: f64 = 10.0;
const MAX_FRICTION_ANGLE_DEG: f64 = 50.0;
const MAX_RW_RESISTANCE: f64 = 100_000.0;
const IBC_MIN_FS_OVERTURNING: f64 = 1.5;
const IBC_MIN_FS_SLIDING: f64 = 1.5;

fn validate_short_text(field: &str, raw: &str, min_len: usize, max_len: usize) -> Result<String, (StatusCode, String)> {
    let trimmed = raw.trim();
    if trimmed.chars().count() < min_len || trimmed.chars().count() > max_len {
        return Err((StatusCode::BAD_REQUEST, format!("{field} length must be between {min_len} and {max_len} chars")));
    }
    if trimmed.chars().any(char::is_control) {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must not contain control characters")));
    }
    Ok(trimmed.to_string())
}

fn validate_finite_range(field: &str, v: f64, min: f64, max: f64) -> Result<f64, (StatusCode, String)> {
    if !v.is_finite() || v < min || v > max {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must be finite and between {min} and {max}")));
    }
    Ok(v)
}

fn normalize_footing_kind(raw: &str) -> Result<String, (StatusCode, String)> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "isolated_pad" | "strip_wall" | "combined_footing" | "mat_raft" => Ok(raw.trim().to_ascii_lowercase()),
        other => Err((
            StatusCode::BAD_REQUEST,
            format!("invalid footing_kind '{other}' (expected isolated_pad, strip_wall, combined_footing, or mat_raft)"),
        )),
    }
}

fn normalize_pile_kind(raw: &str) -> Result<String, (StatusCode, String)> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "driven_steel_h" | "bored_cast_in_place" | "precast_concrete" | "micropile" | "helical_pier" => Ok(raw.trim().to_ascii_lowercase()),
        other => Err((
            StatusCode::BAD_REQUEST,
            format!(
                "invalid pile_kind '{other}' (expected driven_steel_h, bored_cast_in_place, precast_concrete, micropile, or helical_pier)"
            ),
        )),
    }
}

fn normalize_wall_kind(raw: &str) -> Result<String, (StatusCode, String)> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "cantilever_concrete" | "gravity_masonry" | "soldier_pile_lagging" | "mse_segmental" | "sheet_pile" => {
            Ok(raw.trim().to_ascii_lowercase())
        }
        other => Err((
            StatusCode::BAD_REQUEST,
            format!(
                "invalid wall_kind '{other}' (expected cantilever_concrete, gravity_masonry, soldier_pile_lagging, mse_segmental, or sheet_pile)"
            ),
        )),
    }
}

fn default_concrete_material() -> String {
    "Reinforced Concrete".to_string()
}

fn default_retaining_wall_material() -> String {
    "Cast-in-Place Concrete".to_string()
}

fn default_soil_unit_weight() -> f64 {
    18.0
}

fn default_friction_angle() -> f64 {
    30.0
}

fn default_resisting_moment() -> f64 {
    80.0
}

fn default_sliding_resistance() -> f64 {
    60.0
}

// ---------------------------------------------------------------------------
// 1. Structural Footings (FT)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FootingRecord {
    pub id: u32,
    pub name: String,
    pub footing_kind: String,
    pub width_m: f64,
    pub length_m: f64,
    pub thickness_m: f64,
    pub bearing_area_m2: f64,
    pub concrete_volume_m3: f64,
    pub factored_load_kn: f64,
    pub allowable_bearing_kpa: f64,
    pub applied_bearing_kpa: f64,
    pub bearing_utilization_ratio: f64,
    pub aci_bearing_compliant: bool,
    pub material: String,
    pub locked: bool,
    pub created_by: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FootingCreateRequest {
    pub name: String,
    pub footing_kind: String,
    pub width_m: f64,
    pub length_m: f64,
    pub thickness_m: f64,
    pub factored_load_kn: f64,
    pub allowable_bearing_kpa: f64,
    #[serde(default = "default_concrete_material")]
    pub material: String,
    #[serde(default)]
    pub locked: bool,
}

fn list_footings_inner(state: &StudioState) -> Result<Value, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    Ok(json!({
        "footings": cat.foundation_footings,
        "total_footings": cat.foundation_footings.len(),
    }))
}

fn create_footing_inner(state: &StudioState, actor: &str, req: FootingCreateRequest) -> Result<Value, (StatusCode, String)> {
    let name = validate_short_text("name", &req.name, 1, MAX_SHORT_TEXT_LEN)?;
    let footing_kind = normalize_footing_kind(&req.footing_kind)?;
    let width_m = validate_finite_range("width_m", req.width_m, MIN_FOOTING_WIDTH_M, MAX_FOOTING_WIDTH_M)?;
    let length_m = validate_finite_range("length_m", req.length_m, MIN_FOOTING_LENGTH_M, MAX_FOOTING_LENGTH_M)?;
    let thickness_m = validate_finite_range("thickness_m", req.thickness_m, MIN_FOOTING_THICKNESS_M, MAX_FOOTING_THICKNESS_M)?;
    let factored_load_kn = validate_finite_range("factored_load_kn", req.factored_load_kn, 0.0, MAX_FOOTING_LOAD_KN)?;
    let allowable_bearing_kpa =
        validate_finite_range("allowable_bearing_kpa", req.allowable_bearing_kpa, MIN_ALLOWABLE_BEARING_KPA, MAX_ALLOWABLE_BEARING_KPA)?;
    let material = validate_short_text("material", &req.material, 1, MAX_SHORT_TEXT_LEN)?;

    let bearing_area_m2 = width_m * length_m;
    let concrete_volume_m3 = bearing_area_m2 * thickness_m;
    let applied_bearing_kpa = factored_load_kn / bearing_area_m2;
    let bearing_utilization_ratio = applied_bearing_kpa / allowable_bearing_kpa;
    let aci_bearing_compliant = bearing_utilization_ratio <= 1.0 + 1e-9 && thickness_m >= ACI_MIN_FOOTING_THICKNESS_M - 1e-9;

    // Canonical lock order: history -> catalog
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    if cat.foundation_footings.len() >= MAX_FOOTINGS {
        return Err((StatusCode::BAD_REQUEST, format!("maximum footing limit ({MAX_FOOTINGS}) reached")));
    }
    let next_id = cat
        .foundation_footings
        .iter()
        .map(|f| f.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or((StatusCode::BAD_REQUEST, "footing ID space exhausted".to_string()))?;

    let before = cat.foundation_footings.clone();
    let rec = FootingRecord {
        id: next_id,
        name,
        footing_kind,
        width_m,
        length_m,
        thickness_m,
        bearing_area_m2,
        concrete_volume_m3,
        factored_load_kn,
        allowable_bearing_kpa,
        applied_bearing_kpa,
        bearing_utilization_ratio,
        aci_bearing_compliant,
        material,
        locked: req.locked,
        created_by: actor.to_string(),
    };
    cat.foundation_footings.push(rec.clone());
    let after = cat.foundation_footings.clone();
    let total = cat.foundation_footings.len();
    hist.push_undo(StudioCommand::FootingsChanged { before, after, before_piles: None, after_piles: None });
    drop(cat);
    drop(hist);
    state.emit_studio_event("foundation_footing_created", actor, Some(rec.id), Some("foundations".to_string()));
    Ok(json!({ "footing": rec, "total_footings": total }))
}

fn delete_footing_inner(state: &StudioState, actor: &str, id: u32) -> Result<Value, (StatusCode, String)> {
    // Canonical lock order: history -> catalog
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let idx = cat.foundation_footings.iter().position(|f| f.id == id).ok_or((StatusCode::NOT_FOUND, format!("footing #{id} not found")))?;
    if cat.foundation_footings[idx].locked {
        return Err((StatusCode::CONFLICT, format!("footing #{id} is locked and cannot be deleted")));
    }
    if cat.foundation_piles.iter().any(|p| p.host_footing_id == Some(id) && p.locked) {
        return Err((StatusCode::CONFLICT, format!("footing #{id} hosts one or more locked piles and cannot be deleted")));
    }

    let before = cat.foundation_footings.clone();
    let before_piles = cat.foundation_piles.clone();
    cat.foundation_footings.remove(idx);
    let piles_before_len = cat.foundation_piles.len();
    cat.foundation_piles.retain(|p| p.host_footing_id != Some(id));
    let pruned_piles = piles_before_len - cat.foundation_piles.len();
    let after = cat.foundation_footings.clone();
    let after_piles = cat.foundation_piles.clone();
    let total = cat.foundation_footings.len();
    hist.push_undo(StudioCommand::FootingsChanged { before, after, before_piles: Some(before_piles), after_piles: Some(after_piles) });
    drop(cat);
    drop(hist);
    state.emit_studio_event("foundation_footing_deleted", actor, Some(id), Some("foundations".to_string()));
    Ok(json!({
        "deleted_footing_id": id,
        "pruned_piles": pruned_piles,
        "total_footings": total,
    }))
}

pub async fn get_studio_footings(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let _actor = require_studio_role(&state, &headers, Role::Viewer)?;
    let v = list_footings_inner(&state)?;
    Ok((StatusCode::OK, Json(v)))
}

pub async fn post_studio_footing(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<FootingCreateRequest>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    let v = create_footing_inner(&state, &actor.user, req)?;
    Ok((StatusCode::CREATED, Json(v)))
}

pub async fn delete_studio_footing(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    let v = delete_footing_inner(&state, &actor.user, id)?;
    Ok((StatusCode::OK, Json(v)))
}

// ---------------------------------------------------------------------------
// 2. Deep Foundation Piles (PL)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PileRecord {
    pub id: u32,
    pub name: String,
    pub host_footing_id: Option<u32>,
    pub pile_kind: String,
    pub diameter_m: f64,
    pub length_m: f64,
    pub cross_section_area_m2: f64,
    pub slenderness_l_over_d: f64,
    pub concrete_volume_m3: f64,
    pub design_load_kn: f64,
    pub axial_capacity_kn: f64,
    pub axial_utilization_ratio: f64,
    pub geo_capacity_compliant: bool,
    pub material: String,
    pub locked: bool,
    pub created_by: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PileCreateRequest {
    pub name: String,
    #[serde(default)]
    pub host_footing_id: Option<u32>,
    pub pile_kind: String,
    pub diameter_m: f64,
    pub length_m: f64,
    pub design_load_kn: f64,
    pub axial_capacity_kn: f64,
    #[serde(default = "default_concrete_material")]
    pub material: String,
    #[serde(default)]
    pub locked: bool,
}

fn list_piles_inner(state: &StudioState) -> Result<Value, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    Ok(json!({
        "piles": cat.foundation_piles,
        "total_piles": cat.foundation_piles.len(),
    }))
}

fn create_pile_inner(state: &StudioState, actor: &str, req: PileCreateRequest) -> Result<Value, (StatusCode, String)> {
    let name = validate_short_text("name", &req.name, 1, MAX_SHORT_TEXT_LEN)?;
    let pile_kind = normalize_pile_kind(&req.pile_kind)?;
    let diameter_m = validate_finite_range("diameter_m", req.diameter_m, MIN_PILE_DIAMETER_M, MAX_PILE_DIAMETER_M)?;
    let length_m = validate_finite_range("length_m", req.length_m, MIN_PILE_LENGTH_M, MAX_PILE_LENGTH_M)?;
    let design_load_kn = validate_finite_range("design_load_kn", req.design_load_kn, 0.0, MAX_PILE_DESIGN_LOAD_KN)?;
    let axial_capacity_kn =
        validate_finite_range("axial_capacity_kn", req.axial_capacity_kn, MIN_PILE_AXIAL_CAPACITY_KN, MAX_PILE_AXIAL_CAPACITY_KN)?;
    let material = validate_short_text("material", &req.material, 1, MAX_SHORT_TEXT_LEN)?;

    let cross_section_area_m2 = PI * (diameter_m / 2.0).powi(2);
    let slenderness_l_over_d = length_m / diameter_m;
    let concrete_volume_m3 = cross_section_area_m2 * length_m;
    let axial_utilization_ratio = design_load_kn / axial_capacity_kn;
    let geo_capacity_compliant = axial_utilization_ratio <= 1.0 + 1e-9 && length_m >= GEO_MIN_PILE_LENGTH_M - 1e-9;

    // Canonical lock order: history -> catalog
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    if let Some(fid) = req.host_footing_id
        && !cat.foundation_footings.iter().any(|f| f.id == fid)
    {
        return Err((StatusCode::NOT_FOUND, format!("host footing #{fid} not found")));
    }
    if cat.foundation_piles.len() >= MAX_PILES {
        return Err((StatusCode::BAD_REQUEST, format!("maximum pile limit ({MAX_PILES}) reached")));
    }
    let next_id = cat
        .foundation_piles
        .iter()
        .map(|p| p.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or((StatusCode::BAD_REQUEST, "pile ID space exhausted".to_string()))?;

    let before = cat.foundation_piles.clone();
    let rec = PileRecord {
        id: next_id,
        name,
        host_footing_id: req.host_footing_id,
        pile_kind,
        diameter_m,
        length_m,
        cross_section_area_m2,
        slenderness_l_over_d,
        concrete_volume_m3,
        design_load_kn,
        axial_capacity_kn,
        axial_utilization_ratio,
        geo_capacity_compliant,
        material,
        locked: req.locked,
        created_by: actor.to_string(),
    };
    cat.foundation_piles.push(rec.clone());
    let after = cat.foundation_piles.clone();
    let total = cat.foundation_piles.len();
    hist.push_undo(StudioCommand::PilesChanged { before, after });
    drop(cat);
    drop(hist);
    state.emit_studio_event("foundation_pile_created", actor, Some(rec.id), Some("foundations".to_string()));
    Ok(json!({ "pile": rec, "total_piles": total }))
}

fn delete_pile_inner(state: &StudioState, actor: &str, id: u32) -> Result<Value, (StatusCode, String)> {
    // Canonical lock order: history -> catalog
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let idx = cat.foundation_piles.iter().position(|p| p.id == id).ok_or((StatusCode::NOT_FOUND, format!("pile #{id} not found")))?;
    if cat.foundation_piles[idx].locked {
        return Err((StatusCode::CONFLICT, format!("pile #{id} is locked and cannot be deleted")));
    }

    let before = cat.foundation_piles.clone();
    cat.foundation_piles.remove(idx);
    let after = cat.foundation_piles.clone();
    let total = cat.foundation_piles.len();
    hist.push_undo(StudioCommand::PilesChanged { before, after });
    drop(cat);
    drop(hist);
    state.emit_studio_event("foundation_pile_deleted", actor, Some(id), Some("foundations".to_string()));
    Ok(json!({
        "deleted_pile_id": id,
        "total_piles": total,
    }))
}

pub async fn get_studio_piles(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let _actor = require_studio_role(&state, &headers, Role::Viewer)?;
    let v = list_piles_inner(&state)?;
    Ok((StatusCode::OK, Json(v)))
}

pub async fn post_studio_pile(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<PileCreateRequest>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    let v = create_pile_inner(&state, &actor.user, req)?;
    Ok((StatusCode::CREATED, Json(v)))
}

pub async fn delete_studio_pile(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    let v = delete_pile_inner(&state, &actor.user, id)?;
    Ok((StatusCode::OK, Json(v)))
}

// ---------------------------------------------------------------------------
// 3. Geotechnical Retaining Walls (RW)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RetainingWallRecord {
    pub id: u32,
    pub name: String,
    pub wall_kind: String,
    pub retained_height_m: f64,
    pub length_m: f64,
    pub base_width_m: f64,
    pub soil_unit_weight_kn_m3: f64,
    pub friction_angle_deg: f64,
    pub rankine_ka: f64,
    pub active_thrust_kn_per_m: f64,
    pub overturning_moment_knm_per_m: f64,
    pub resisting_moment_knm_per_m: f64,
    pub sliding_resistance_kn_per_m: f64,
    pub fs_overturning: f64,
    pub fs_sliding: f64,
    pub ibc_stability_compliant: bool,
    pub material: String,
    pub locked: bool,
    pub created_by: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetainingWallCreateRequest {
    pub name: String,
    pub wall_kind: String,
    pub retained_height_m: f64,
    pub length_m: f64,
    pub base_width_m: f64,
    #[serde(default = "default_soil_unit_weight")]
    pub soil_unit_weight_kn_m3: f64,
    #[serde(default = "default_friction_angle")]
    pub friction_angle_deg: f64,
    #[serde(default = "default_resisting_moment")]
    pub resisting_moment_knm_per_m: f64,
    #[serde(default = "default_sliding_resistance")]
    pub sliding_resistance_kn_per_m: f64,
    #[serde(default = "default_retaining_wall_material")]
    pub material: String,
    #[serde(default)]
    pub locked: bool,
}

fn list_retaining_walls_inner(state: &StudioState) -> Result<Value, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    Ok(json!({
        "retaining_walls": cat.foundation_retaining_walls,
        "total_retaining_walls": cat.foundation_retaining_walls.len(),
    }))
}

fn create_retaining_wall_inner(state: &StudioState, actor: &str, req: RetainingWallCreateRequest) -> Result<Value, (StatusCode, String)> {
    let name = validate_short_text("name", &req.name, 1, MAX_SHORT_TEXT_LEN)?;
    let wall_kind = normalize_wall_kind(&req.wall_kind)?;
    let retained_height_m = validate_finite_range("retained_height_m", req.retained_height_m, MIN_RW_HEIGHT_M, MAX_RW_HEIGHT_M)?;
    let length_m = validate_finite_range("length_m", req.length_m, MIN_RW_LENGTH_M, MAX_RW_LENGTH_M)?;
    let base_width_m = validate_finite_range("base_width_m", req.base_width_m, MIN_RW_BASE_WIDTH_M, MAX_RW_BASE_WIDTH_M)?;
    let soil_unit_weight_kn_m3 = validate_finite_range(
        "soil_unit_weight_kn_m3",
        req.soil_unit_weight_kn_m3,
        MIN_SOIL_UNIT_WEIGHT_KN_M3,
        MAX_SOIL_UNIT_WEIGHT_KN_M3,
    )?;
    let friction_angle_deg =
        validate_finite_range("friction_angle_deg", req.friction_angle_deg, MIN_FRICTION_ANGLE_DEG, MAX_FRICTION_ANGLE_DEG)?;
    let resisting_moment_knm_per_m =
        validate_finite_range("resisting_moment_knm_per_m", req.resisting_moment_knm_per_m, 0.0, MAX_RW_RESISTANCE)?;
    let sliding_resistance_kn_per_m =
        validate_finite_range("sliding_resistance_kn_per_m", req.sliding_resistance_kn_per_m, 0.0, MAX_RW_RESISTANCE)?;
    let material = validate_short_text("material", &req.material, 1, MAX_SHORT_TEXT_LEN)?;

    let phi_rad = friction_angle_deg.to_radians();
    let sin_phi = phi_rad.sin();
    let rankine_ka = (1.0 - sin_phi) / (1.0 + sin_phi);
    let active_thrust_kn_per_m = 0.5 * rankine_ka * soil_unit_weight_kn_m3 * retained_height_m.powi(2);
    let overturning_moment_knm_per_m = active_thrust_kn_per_m * (retained_height_m / 3.0);
    let fs_overturning = resisting_moment_knm_per_m / overturning_moment_knm_per_m;
    let fs_sliding = sliding_resistance_kn_per_m / active_thrust_kn_per_m;
    let ibc_stability_compliant = fs_overturning >= IBC_MIN_FS_OVERTURNING - 1e-9 && fs_sliding >= IBC_MIN_FS_SLIDING - 1e-9;

    // Canonical lock order: history -> catalog
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    if cat.foundation_retaining_walls.len() >= MAX_RETAINING_WALLS {
        return Err((StatusCode::BAD_REQUEST, format!("maximum retaining wall limit ({MAX_RETAINING_WALLS}) reached")));
    }
    let next_id = cat
        .foundation_retaining_walls
        .iter()
        .map(|w| w.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or((StatusCode::BAD_REQUEST, "retaining wall ID space exhausted".to_string()))?;

    let before = cat.foundation_retaining_walls.clone();
    let rec = RetainingWallRecord {
        id: next_id,
        name,
        wall_kind,
        retained_height_m,
        length_m,
        base_width_m,
        soil_unit_weight_kn_m3,
        friction_angle_deg,
        rankine_ka,
        active_thrust_kn_per_m,
        overturning_moment_knm_per_m,
        resisting_moment_knm_per_m,
        sliding_resistance_kn_per_m,
        fs_overturning,
        fs_sliding,
        ibc_stability_compliant,
        material,
        locked: req.locked,
        created_by: actor.to_string(),
    };
    cat.foundation_retaining_walls.push(rec.clone());
    let after = cat.foundation_retaining_walls.clone();
    let total = cat.foundation_retaining_walls.len();
    hist.push_undo(StudioCommand::RetainingWallsChanged { before, after });
    drop(cat);
    drop(hist);
    state.emit_studio_event("foundation_retaining_wall_created", actor, Some(rec.id), Some("foundations".to_string()));
    Ok(json!({ "retaining_wall": rec, "total_retaining_walls": total }))
}

fn delete_retaining_wall_inner(state: &StudioState, actor: &str, id: u32) -> Result<Value, (StatusCode, String)> {
    // Canonical lock order: history -> catalog
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let idx = cat
        .foundation_retaining_walls
        .iter()
        .position(|w| w.id == id)
        .ok_or((StatusCode::NOT_FOUND, format!("retaining wall #{id} not found")))?;
    if cat.foundation_retaining_walls[idx].locked {
        return Err((StatusCode::CONFLICT, format!("retaining wall #{id} is locked and cannot be deleted")));
    }

    let before = cat.foundation_retaining_walls.clone();
    cat.foundation_retaining_walls.remove(idx);
    let after = cat.foundation_retaining_walls.clone();
    let total = cat.foundation_retaining_walls.len();
    hist.push_undo(StudioCommand::RetainingWallsChanged { before, after });
    drop(cat);
    drop(hist);
    state.emit_studio_event("foundation_retaining_wall_deleted", actor, Some(id), Some("foundations".to_string()));
    Ok(json!({
        "deleted_retaining_wall_id": id,
        "total_retaining_walls": total,
    }))
}

pub async fn get_studio_retaining_walls(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let _actor = require_studio_role(&state, &headers, Role::Viewer)?;
    let v = list_retaining_walls_inner(&state)?;
    Ok((StatusCode::OK, Json(v)))
}

pub async fn post_studio_retaining_wall(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<RetainingWallCreateRequest>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    let v = create_retaining_wall_inner(&state, &actor.user, req)?;
    Ok((StatusCode::CREATED, Json(v)))
}

pub async fn delete_studio_retaining_wall(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    let v = delete_retaining_wall_inner(&state, &actor.user, id)?;
    Ok((StatusCode::OK, Json(v)))
}

// ---------------------------------------------------------------------------
// MCP #223-#225 Adapters
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct FootingMcpRequest {
    pub action: String,
    pub footing_id: Option<u32>,
    pub name: Option<String>,
    pub footing_kind: Option<String>,
    pub width_m: Option<f64>,
    pub length_m: Option<f64>,
    pub thickness_m: Option<f64>,
    pub factored_load_kn: Option<f64>,
    pub allowable_bearing_kpa: Option<f64>,
    pub material: Option<String>,
    pub locked: Option<bool>,
}

pub(crate) fn mcp_manage_footings(
    state: &StudioState,
    actor: &str,
    role: Role,
    req: FootingMcpRequest,
) -> Result<(Value, String), (StatusCode, String)> {
    match req.action.trim().to_ascii_lowercase().as_str() {
        "list" => {
            let v = list_footings_inner(state)?;
            let n = v["total_footings"].as_u64().unwrap_or(0);
            Ok((v, format!("Listed {n} structural footing(s).")))
        }
        "create" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "editor role required to create footings".to_string()));
            }
            let v = create_footing_inner(
                state,
                actor,
                FootingCreateRequest {
                    name: req.name.ok_or((StatusCode::BAD_REQUEST, "name is required for create".to_string()))?,
                    footing_kind: req.footing_kind.unwrap_or_else(|| "isolated_pad".to_string()),
                    width_m: req.width_m.unwrap_or(2.0),
                    length_m: req.length_m.unwrap_or(2.0),
                    thickness_m: req.thickness_m.unwrap_or(0.5),
                    factored_load_kn: req.factored_load_kn.unwrap_or(600.0),
                    allowable_bearing_kpa: req.allowable_bearing_kpa.unwrap_or(200.0),
                    material: req.material.unwrap_or_else(default_concrete_material),
                    locked: req.locked.unwrap_or(false),
                },
            )?;
            let id = v["footing"]["id"].as_u64().unwrap_or(0);
            Ok((v, format!("Created footing #{id}.")))
        }
        "delete" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "editor role required to delete footings".to_string()));
            }
            let id = req.footing_id.ok_or((StatusCode::BAD_REQUEST, "footing_id is required for delete".to_string()))?;
            let v = delete_footing_inner(state, actor, id)?;
            Ok((v, format!("Deleted footing #{id}.")))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{other}' (expected list, create, or delete)"))),
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PileMcpRequest {
    pub action: String,
    pub pile_id: Option<u32>,
    pub name: Option<String>,
    pub host_footing_id: Option<u32>,
    pub pile_kind: Option<String>,
    pub diameter_m: Option<f64>,
    pub length_m: Option<f64>,
    pub design_load_kn: Option<f64>,
    pub axial_capacity_kn: Option<f64>,
    pub material: Option<String>,
    pub locked: Option<bool>,
}

pub(crate) fn mcp_manage_piles(
    state: &StudioState,
    actor: &str,
    role: Role,
    req: PileMcpRequest,
) -> Result<(Value, String), (StatusCode, String)> {
    match req.action.trim().to_ascii_lowercase().as_str() {
        "list" => {
            let v = list_piles_inner(state)?;
            let n = v["total_piles"].as_u64().unwrap_or(0);
            Ok((v, format!("Listed {n} deep foundation pile(s).")))
        }
        "create" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "editor role required to create piles".to_string()));
            }
            let v = create_pile_inner(
                state,
                actor,
                PileCreateRequest {
                    name: req.name.ok_or((StatusCode::BAD_REQUEST, "name is required for create".to_string()))?,
                    host_footing_id: req.host_footing_id,
                    pile_kind: req.pile_kind.unwrap_or_else(|| "bored_cast_in_place".to_string()),
                    diameter_m: req.diameter_m.unwrap_or(0.6),
                    length_m: req.length_m.unwrap_or(12.0),
                    design_load_kn: req.design_load_kn.unwrap_or(800.0),
                    axial_capacity_kn: req.axial_capacity_kn.unwrap_or(1200.0),
                    material: req.material.unwrap_or_else(default_concrete_material),
                    locked: req.locked.unwrap_or(false),
                },
            )?;
            let id = v["pile"]["id"].as_u64().unwrap_or(0);
            Ok((v, format!("Created pile #{id}.")))
        }
        "delete" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "editor role required to delete piles".to_string()));
            }
            let id = req.pile_id.ok_or((StatusCode::BAD_REQUEST, "pile_id is required for delete".to_string()))?;
            let v = delete_pile_inner(state, actor, id)?;
            Ok((v, format!("Deleted pile #{id}.")))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{other}' (expected list, create, or delete)"))),
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RetainingWallMcpRequest {
    pub action: String,
    pub retaining_wall_id: Option<u32>,
    pub name: Option<String>,
    pub wall_kind: Option<String>,
    pub retained_height_m: Option<f64>,
    pub length_m: Option<f64>,
    pub base_width_m: Option<f64>,
    pub soil_unit_weight_kn_m3: Option<f64>,
    pub friction_angle_deg: Option<f64>,
    pub resisting_moment_knm_per_m: Option<f64>,
    pub sliding_resistance_kn_per_m: Option<f64>,
    pub material: Option<String>,
    pub locked: Option<bool>,
}

pub(crate) fn mcp_manage_retaining_walls(
    state: &StudioState,
    actor: &str,
    role: Role,
    req: RetainingWallMcpRequest,
) -> Result<(Value, String), (StatusCode, String)> {
    match req.action.trim().to_ascii_lowercase().as_str() {
        "list" => {
            let v = list_retaining_walls_inner(state)?;
            let n = v["total_retaining_walls"].as_u64().unwrap_or(0);
            Ok((v, format!("Listed {n} geotechnical retaining wall(s).")))
        }
        "create" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "editor role required to create retaining walls".to_string()));
            }
            let v = create_retaining_wall_inner(
                state,
                actor,
                RetainingWallCreateRequest {
                    name: req.name.ok_or((StatusCode::BAD_REQUEST, "name is required for create".to_string()))?,
                    wall_kind: req.wall_kind.unwrap_or_else(|| "cantilever_concrete".to_string()),
                    retained_height_m: req.retained_height_m.unwrap_or(3.0),
                    length_m: req.length_m.unwrap_or(20.0),
                    base_width_m: req.base_width_m.unwrap_or(2.0),
                    soil_unit_weight_kn_m3: req.soil_unit_weight_kn_m3.unwrap_or_else(default_soil_unit_weight),
                    friction_angle_deg: req.friction_angle_deg.unwrap_or_else(default_friction_angle),
                    resisting_moment_knm_per_m: req.resisting_moment_knm_per_m.unwrap_or_else(default_resisting_moment),
                    sliding_resistance_kn_per_m: req.sliding_resistance_kn_per_m.unwrap_or_else(default_sliding_resistance),
                    material: req.material.unwrap_or_else(default_retaining_wall_material),
                    locked: req.locked.unwrap_or(false),
                },
            )?;
            let id = v["retaining_wall"]["id"].as_u64().unwrap_or(0);
            Ok((v, format!("Created retaining wall #{id}.")))
        }
        "delete" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "editor role required to delete retaining walls".to_string()));
            }
            let id = req.retaining_wall_id.ok_or((StatusCode::BAD_REQUEST, "retaining_wall_id is required for delete".to_string()))?;
            let v = delete_retaining_wall_inner(state, actor, id)?;
            Ok((v, format!("Deleted retaining wall #{id}.")))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{other}' (expected list, create, or delete)"))),
    }
}
