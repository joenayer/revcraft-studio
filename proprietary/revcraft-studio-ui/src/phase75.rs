//! Phase 75: Revit Structural Framing & Bracing Suite (MCP #226-#228 -> 228 tools).
//!
//! 1. Structural Beams & Joists (`BM`, `GET/POST/DELETE /api/studio/structure/beams`, MCP `#226 revcraft_manage_beams`)
//! 2. Lateral Bracing & Shear Connections (`BR`, `GET/POST/DELETE /api/studio/structure/bracing`, MCP `#227 revcraft_manage_bracing`)
//! 3. Structural Trusses (`TR`, `GET/POST/DELETE /api/studio/structure/trusses`, MCP `#228 revcraft_manage_trusses`)
//!
//! Enforces canonical lock order (`writer -> history -> catalog`), `#[serde(deny_unknown_fields)]`,
//! `checked_add(1)` IDs, locked-item & locked-bound-bracing `409 CONFLICT` guards, atomic
//! beam->bracing cascade Undo/Redo snapshots, and repo-standard 512 DoS caps (`400 BAD_REQUEST`).

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use revcraft_cloud_workshare::Role;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{StudioCommand, StudioState, require_studio_role};

pub(crate) const MAX_BEAMS: usize = 512;
pub(crate) const MAX_BRACING: usize = 512;
pub(crate) const MAX_TRUSSES: usize = 512;
const MAX_SHORT_TEXT_LEN: usize = 128;

const MIN_BEAM_SPAN_M: f64 = 0.5;
const MAX_BEAM_SPAN_M: f64 = 60.0;
const MIN_BEAM_DEPTH_M: f64 = 0.1;
const MAX_BEAM_DEPTH_M: f64 = 4.0;
const MIN_BEAM_WIDTH_M: f64 = 0.05;
const MAX_BEAM_WIDTH_M: f64 = 2.0;
const MAX_BEAM_MOMENT_KNM: f64 = 50_000.0;
const MIN_BEAM_MOMENT_CAP_KNM: f64 = 1.0;
const MAX_BEAM_MOMENT_CAP_KNM: f64 = 100_000.0;
const MAX_BEAM_SHEAR_KN: f64 = 20_000.0;
const MIN_BEAM_SHEAR_CAP_KN: f64 = 1.0;
const MAX_BEAM_SHEAR_CAP_KN: f64 = 50_000.0;
const MAX_BEAM_SPAN_TO_DEPTH: f64 = 24.0;

const MIN_BRACING_LEN_M: f64 = 0.5;
const MAX_BRACING_LEN_M: f64 = 30.0;
const MIN_RADIUS_GYR_MM: f64 = 5.0;
const MAX_RADIUS_GYR_MM: f64 = 500.0;
const MIN_EFF_LEN_K: f64 = 0.5;
const MAX_EFF_LEN_K: f64 = 2.1;
const MAX_BRACING_FORCE_KN: f64 = 50_000.0;
const MIN_BRACING_CAP_KN: f64 = 10.0;
const MAX_BRACING_CAP_KN: f64 = 100_000.0;
const AISC_MAX_KL_OVER_R: f64 = 200.0;

const MIN_TRUSS_SPAN_M: f64 = 2.0;
const MAX_TRUSS_SPAN_M: f64 = 120.0;
const MIN_TRUSS_DEPTH_M: f64 = 0.3;
const MAX_TRUSS_DEPTH_M: f64 = 12.0;
const MIN_TRUSS_PANELS: u32 = 2;
const MAX_TRUSS_PANELS: u32 = 64;
const MAX_TRUSS_LOAD_KN_M: f64 = 500.0;
const MIN_TRUSS_CHORD_CAP_KN: f64 = 10.0;
const MAX_TRUSS_CHORD_CAP_KN: f64 = 100_000.0;
const MAX_TRUSS_SPAN_TO_DEPTH: f64 = 16.0;

fn validate_short_text(field: &str, raw: &str, min_len: usize, max_len: usize) -> Result<String, (StatusCode, String)> {
    if raw.chars().any(char::is_control) {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must not contain control characters")));
    }
    let trimmed = raw.trim();
    if trimmed.chars().count() < min_len || trimmed.chars().count() > max_len {
        return Err((StatusCode::BAD_REQUEST, format!("{field} length must be between {min_len} and {max_len} chars")));
    }
    Ok(trimmed.to_string())
}

fn validate_finite_range(field: &str, v: f64, min: f64, max: f64) -> Result<f64, (StatusCode, String)> {
    if !v.is_finite() || v < min || v > max {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must be finite and between {min} and {max}")));
    }
    Ok(v)
}

fn normalize_beam_kind(raw: &str) -> Result<String, (StatusCode, String)> {
    if raw.chars().any(char::is_control) {
        return Err((StatusCode::BAD_REQUEST, "beam_kind must not contain control characters".to_string()));
    }
    match raw.trim().to_ascii_lowercase().as_str() {
        "wide_flange_steel" | "rc_rectangular" | "open_web_joist" | "glulam_timber" | "composite_steel" => {
            Ok(raw.trim().to_ascii_lowercase())
        }
        other => Err((
            StatusCode::BAD_REQUEST,
            format!(
                "invalid beam_kind '{other}' (expected wide_flange_steel, rc_rectangular, open_web_joist, glulam_timber, or composite_steel)"
            ),
        )),
    }
}

fn normalize_bracing_kind(raw: &str) -> Result<String, (StatusCode, String)> {
    if raw.chars().any(char::is_control) {
        return Err((StatusCode::BAD_REQUEST, "bracing_kind must not contain control characters".to_string()));
    }
    match raw.trim().to_ascii_lowercase().as_str() {
        "diagonal_x_brace" | "chevron_inverted_v" | "k_brace" | "eccentric_ebf" | "buckling_restrained_brb" => {
            Ok(raw.trim().to_ascii_lowercase())
        }
        other => Err((
            StatusCode::BAD_REQUEST,
            format!(
                "invalid bracing_kind '{other}' (expected diagonal_x_brace, chevron_inverted_v, k_brace, eccentric_ebf, or buckling_restrained_brb)"
            ),
        )),
    }
}

fn normalize_truss_kind(raw: &str) -> Result<String, (StatusCode, String)> {
    if raw.chars().any(char::is_control) {
        return Err((StatusCode::BAD_REQUEST, "truss_kind must not contain control characters".to_string()));
    }
    match raw.trim().to_ascii_lowercase().as_str() {
        "pratt_steel" | "warren_steel" | "howe_timber" | "bowstring_arch" | "vierendeel_frame" => Ok(raw.trim().to_ascii_lowercase()),
        other => Err((
            StatusCode::BAD_REQUEST,
            format!("invalid truss_kind '{other}' (expected pratt_steel, warren_steel, howe_timber, bowstring_arch, or vierendeel_frame)"),
        )),
    }
}

fn default_steel_material() -> String {
    "A992 Structural Steel".to_string()
}

fn default_hss_material() -> String {
    "A500 Gr.C HSS Steel".to_string()
}

fn default_effective_length_k() -> f64 {
    1.0
}

// ---------------------------------------------------------------------------
// 1. Structural Beams & Joists (BM)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BeamRecord {
    pub id: u32,
    pub name: String,
    pub beam_kind: String,
    pub span_m: f64,
    pub depth_m: f64,
    pub width_m: f64,
    pub span_to_depth_ratio: f64,
    pub factored_moment_knm: f64,
    pub moment_capacity_knm: f64,
    pub moment_utilization_ratio: f64,
    pub factored_shear_kn: f64,
    pub shear_capacity_kn: f64,
    pub shear_utilization_ratio: f64,
    pub governing_utilization_ratio: f64,
    pub code_compliant: bool,
    pub material: String,
    pub locked: bool,
    pub created_by: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BeamCreateRequest {
    pub name: String,
    pub beam_kind: String,
    pub span_m: f64,
    pub depth_m: f64,
    pub width_m: f64,
    pub factored_moment_knm: f64,
    pub moment_capacity_knm: f64,
    pub factored_shear_kn: f64,
    pub shear_capacity_kn: f64,
    #[serde(default = "default_steel_material")]
    pub material: String,
    #[serde(default)]
    pub locked: bool,
}

fn list_beams_inner(state: &StudioState) -> Result<Value, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    Ok(json!({
        "beams": cat.structure_beams,
        "total_beams": cat.structure_beams.len(),
    }))
}

fn create_beam_inner(state: &StudioState, actor: &str, req: BeamCreateRequest) -> Result<Value, (StatusCode, String)> {
    let name = validate_short_text("name", &req.name, 1, MAX_SHORT_TEXT_LEN)?;
    let beam_kind = normalize_beam_kind(&req.beam_kind)?;
    let span_m = validate_finite_range("span_m", req.span_m, MIN_BEAM_SPAN_M, MAX_BEAM_SPAN_M)?;
    let depth_m = validate_finite_range("depth_m", req.depth_m, MIN_BEAM_DEPTH_M, MAX_BEAM_DEPTH_M)?;
    let width_m = validate_finite_range("width_m", req.width_m, MIN_BEAM_WIDTH_M, MAX_BEAM_WIDTH_M)?;
    let factored_moment_knm = validate_finite_range("factored_moment_knm", req.factored_moment_knm, 0.0, MAX_BEAM_MOMENT_KNM)?;
    let moment_capacity_knm =
        validate_finite_range("moment_capacity_knm", req.moment_capacity_knm, MIN_BEAM_MOMENT_CAP_KNM, MAX_BEAM_MOMENT_CAP_KNM)?;
    let factored_shear_kn = validate_finite_range("factored_shear_kn", req.factored_shear_kn, 0.0, MAX_BEAM_SHEAR_KN)?;
    let shear_capacity_kn =
        validate_finite_range("shear_capacity_kn", req.shear_capacity_kn, MIN_BEAM_SHEAR_CAP_KN, MAX_BEAM_SHEAR_CAP_KN)?;
    let material = validate_short_text("material", &req.material, 1, MAX_SHORT_TEXT_LEN)?;

    let span_to_depth_ratio = span_m / depth_m;
    let moment_utilization_ratio = factored_moment_knm / moment_capacity_knm;
    let shear_utilization_ratio = factored_shear_kn / shear_capacity_kn;
    let governing_utilization_ratio = moment_utilization_ratio.max(shear_utilization_ratio);
    let code_compliant = governing_utilization_ratio <= 1.0 + 1e-9 && span_to_depth_ratio <= MAX_BEAM_SPAN_TO_DEPTH + 1e-9;

    // Canonical lock order: history -> catalog
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    if cat.structure_beams.len() >= MAX_BEAMS {
        return Err((StatusCode::BAD_REQUEST, format!("maximum beam limit ({MAX_BEAMS}) reached")));
    }
    let next_id = cat
        .structure_beams
        .iter()
        .map(|b| b.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or((StatusCode::BAD_REQUEST, "beam ID space exhausted".to_string()))?;

    let before = cat.structure_beams.clone();
    let rec = BeamRecord {
        id: next_id,
        name,
        beam_kind,
        span_m,
        depth_m,
        width_m,
        span_to_depth_ratio,
        factored_moment_knm,
        moment_capacity_knm,
        moment_utilization_ratio,
        factored_shear_kn,
        shear_capacity_kn,
        shear_utilization_ratio,
        governing_utilization_ratio,
        code_compliant,
        material,
        locked: req.locked,
        created_by: actor.to_string(),
    };
    cat.structure_beams.push(rec.clone());
    let after = cat.structure_beams.clone();
    let total = cat.structure_beams.len();
    hist.push_undo(StudioCommand::BeamsChanged { before, after, before_bracing: None, after_bracing: None });
    drop(cat);
    drop(hist);
    state.emit_studio_event("structure_beam_created", actor, Some(rec.id), Some("structure".to_string()));
    Ok(json!({ "beam": rec, "total_beams": total }))
}

fn delete_beam_inner(state: &StudioState, actor: &str, id: u32) -> Result<Value, (StatusCode, String)> {
    // Canonical lock order: history -> catalog
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let idx = cat.structure_beams.iter().position(|b| b.id == id).ok_or((StatusCode::NOT_FOUND, format!("beam #{id} not found")))?;
    if cat.structure_beams[idx].locked {
        return Err((StatusCode::CONFLICT, format!("beam #{id} is locked and cannot be deleted")));
    }
    if cat.structure_bracing.iter().any(|br| br.host_beam_id == Some(id) && br.locked) {
        return Err((StatusCode::CONFLICT, format!("beam #{id} hosts one or more locked bracing members and cannot be deleted")));
    }

    let before = cat.structure_beams.clone();
    let before_bracing = cat.structure_bracing.clone();
    cat.structure_beams.remove(idx);
    let bracing_before_len = cat.structure_bracing.len();
    cat.structure_bracing.retain(|br| br.host_beam_id != Some(id));
    let pruned_bracing = bracing_before_len - cat.structure_bracing.len();
    let after = cat.structure_beams.clone();
    let after_bracing = cat.structure_bracing.clone();
    let total = cat.structure_beams.len();
    hist.push_undo(StudioCommand::BeamsChanged { before, after, before_bracing: Some(before_bracing), after_bracing: Some(after_bracing) });
    drop(cat);
    drop(hist);
    state.emit_studio_event("structure_beam_deleted", actor, Some(id), Some("structure".to_string()));
    Ok(json!({
        "deleted_beam_id": id,
        "pruned_bracing": pruned_bracing,
        "total_beams": total,
    }))
}

pub async fn get_studio_beams(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let _actor = require_studio_role(&state, &headers, Role::Viewer)?;
    let v = list_beams_inner(&state)?;
    Ok((StatusCode::OK, Json(v)))
}

pub async fn post_studio_beam(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<BeamCreateRequest>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    let v = create_beam_inner(&state, &actor.user, req)?;
    Ok((StatusCode::CREATED, Json(v)))
}

pub async fn delete_studio_beam(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    let v = delete_beam_inner(&state, &actor.user, id)?;
    Ok((StatusCode::OK, Json(v)))
}

// ---------------------------------------------------------------------------
// 2. Lateral Bracing & Shear Connections (BR)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BracingRecord {
    pub id: u32,
    pub name: String,
    pub host_beam_id: Option<u32>,
    pub bracing_kind: String,
    pub unbraced_length_m: f64,
    pub radius_of_gyration_mm: f64,
    pub effective_length_k: f64,
    pub slenderness_kl_over_r: f64,
    pub axial_force_kn: f64,
    pub axial_capacity_kn: f64,
    pub axial_utilization_ratio: f64,
    pub aisc_buckling_compliant: bool,
    pub material: String,
    pub locked: bool,
    pub created_by: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BracingCreateRequest {
    pub name: String,
    #[serde(default)]
    pub host_beam_id: Option<u32>,
    pub bracing_kind: String,
    pub unbraced_length_m: f64,
    pub radius_of_gyration_mm: f64,
    #[serde(default = "default_effective_length_k")]
    pub effective_length_k: f64,
    pub axial_force_kn: f64,
    pub axial_capacity_kn: f64,
    #[serde(default = "default_hss_material")]
    pub material: String,
    #[serde(default)]
    pub locked: bool,
}

fn list_bracing_inner(state: &StudioState) -> Result<Value, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    Ok(json!({
        "bracing": cat.structure_bracing,
        "total_bracing": cat.structure_bracing.len(),
    }))
}

fn create_bracing_inner(state: &StudioState, actor: &str, req: BracingCreateRequest) -> Result<Value, (StatusCode, String)> {
    let name = validate_short_text("name", &req.name, 1, MAX_SHORT_TEXT_LEN)?;
    let bracing_kind = normalize_bracing_kind(&req.bracing_kind)?;
    let unbraced_length_m = validate_finite_range("unbraced_length_m", req.unbraced_length_m, MIN_BRACING_LEN_M, MAX_BRACING_LEN_M)?;
    let radius_of_gyration_mm =
        validate_finite_range("radius_of_gyration_mm", req.radius_of_gyration_mm, MIN_RADIUS_GYR_MM, MAX_RADIUS_GYR_MM)?;
    let effective_length_k = validate_finite_range("effective_length_k", req.effective_length_k, MIN_EFF_LEN_K, MAX_EFF_LEN_K)?;
    let axial_force_kn = validate_finite_range("axial_force_kn", req.axial_force_kn, 0.0, MAX_BRACING_FORCE_KN)?;
    let axial_capacity_kn = validate_finite_range("axial_capacity_kn", req.axial_capacity_kn, MIN_BRACING_CAP_KN, MAX_BRACING_CAP_KN)?;
    let material = validate_short_text("material", &req.material, 1, MAX_SHORT_TEXT_LEN)?;

    let slenderness_kl_over_r = (effective_length_k * unbraced_length_m * 1000.0) / radius_of_gyration_mm;
    let axial_utilization_ratio = axial_force_kn / axial_capacity_kn;
    let aisc_buckling_compliant = axial_utilization_ratio <= 1.0 + 1e-9 && slenderness_kl_over_r <= AISC_MAX_KL_OVER_R + 1e-9;

    // Canonical lock order: history -> catalog
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    if let Some(bid) = req.host_beam_id
        && !cat.structure_beams.iter().any(|b| b.id == bid)
    {
        return Err((StatusCode::NOT_FOUND, format!("host beam #{bid} not found")));
    }
    if cat.structure_bracing.len() >= MAX_BRACING {
        return Err((StatusCode::BAD_REQUEST, format!("maximum bracing limit ({MAX_BRACING}) reached")));
    }
    let next_id = cat
        .structure_bracing
        .iter()
        .map(|br| br.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or((StatusCode::BAD_REQUEST, "bracing ID space exhausted".to_string()))?;

    let before = cat.structure_bracing.clone();
    let rec = BracingRecord {
        id: next_id,
        name,
        host_beam_id: req.host_beam_id,
        bracing_kind,
        unbraced_length_m,
        radius_of_gyration_mm,
        effective_length_k,
        slenderness_kl_over_r,
        axial_force_kn,
        axial_capacity_kn,
        axial_utilization_ratio,
        aisc_buckling_compliant,
        material,
        locked: req.locked,
        created_by: actor.to_string(),
    };
    cat.structure_bracing.push(rec.clone());
    let after = cat.structure_bracing.clone();
    let total = cat.structure_bracing.len();
    hist.push_undo(StudioCommand::BracingChanged { before, after });
    drop(cat);
    drop(hist);
    state.emit_studio_event("structure_bracing_created", actor, Some(rec.id), Some("structure".to_string()));
    Ok(json!({ "brace": rec, "total_bracing": total }))
}

fn delete_bracing_inner(state: &StudioState, actor: &str, id: u32) -> Result<Value, (StatusCode, String)> {
    // Canonical lock order: history -> catalog
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let idx = cat.structure_bracing.iter().position(|br| br.id == id).ok_or((StatusCode::NOT_FOUND, format!("bracing #{id} not found")))?;
    if cat.structure_bracing[idx].locked {
        return Err((StatusCode::CONFLICT, format!("bracing #{id} is locked and cannot be deleted")));
    }

    let before = cat.structure_bracing.clone();
    cat.structure_bracing.remove(idx);
    let after = cat.structure_bracing.clone();
    let total = cat.structure_bracing.len();
    hist.push_undo(StudioCommand::BracingChanged { before, after });
    drop(cat);
    drop(hist);
    state.emit_studio_event("structure_bracing_deleted", actor, Some(id), Some("structure".to_string()));
    Ok(json!({
        "deleted_bracing_id": id,
        "total_bracing": total,
    }))
}

pub async fn get_studio_bracing(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let _actor = require_studio_role(&state, &headers, Role::Viewer)?;
    let v = list_bracing_inner(&state)?;
    Ok((StatusCode::OK, Json(v)))
}

pub async fn post_studio_bracing(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<BracingCreateRequest>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    let v = create_bracing_inner(&state, &actor.user, req)?;
    Ok((StatusCode::CREATED, Json(v)))
}

pub async fn delete_studio_bracing(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    let v = delete_bracing_inner(&state, &actor.user, id)?;
    Ok((StatusCode::OK, Json(v)))
}

// ---------------------------------------------------------------------------
// 3. Structural Trusses (TR)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TrussRecord {
    pub id: u32,
    pub name: String,
    pub truss_kind: String,
    pub span_m: f64,
    pub depth_m: f64,
    pub panel_count: u32,
    pub panel_length_m: f64,
    pub span_to_depth_ratio: f64,
    pub uniform_load_kn_m: f64,
    pub midspan_moment_knm: f64,
    pub max_chord_force_kn: f64,
    pub chord_capacity_kn: f64,
    pub chord_utilization_ratio: f64,
    pub truss_compliant: bool,
    pub material: String,
    pub locked: bool,
    pub created_by: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrussCreateRequest {
    pub name: String,
    pub truss_kind: String,
    pub span_m: f64,
    pub depth_m: f64,
    pub panel_count: u32,
    pub uniform_load_kn_m: f64,
    pub chord_capacity_kn: f64,
    #[serde(default = "default_steel_material")]
    pub material: String,
    #[serde(default)]
    pub locked: bool,
}

fn list_trusses_inner(state: &StudioState) -> Result<Value, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    Ok(json!({
        "trusses": cat.structure_trusses,
        "total_trusses": cat.structure_trusses.len(),
    }))
}

fn create_truss_inner(state: &StudioState, actor: &str, req: TrussCreateRequest) -> Result<Value, (StatusCode, String)> {
    let name = validate_short_text("name", &req.name, 1, MAX_SHORT_TEXT_LEN)?;
    let truss_kind = normalize_truss_kind(&req.truss_kind)?;
    let span_m = validate_finite_range("span_m", req.span_m, MIN_TRUSS_SPAN_M, MAX_TRUSS_SPAN_M)?;
    let depth_m = validate_finite_range("depth_m", req.depth_m, MIN_TRUSS_DEPTH_M, MAX_TRUSS_DEPTH_M)?;
    if req.panel_count < MIN_TRUSS_PANELS || req.panel_count > MAX_TRUSS_PANELS {
        return Err((StatusCode::BAD_REQUEST, format!("panel_count must be between {MIN_TRUSS_PANELS} and {MAX_TRUSS_PANELS}")));
    }
    let uniform_load_kn_m = validate_finite_range("uniform_load_kn_m", req.uniform_load_kn_m, 0.0, MAX_TRUSS_LOAD_KN_M)?;
    let chord_capacity_kn =
        validate_finite_range("chord_capacity_kn", req.chord_capacity_kn, MIN_TRUSS_CHORD_CAP_KN, MAX_TRUSS_CHORD_CAP_KN)?;
    let material = validate_short_text("material", &req.material, 1, MAX_SHORT_TEXT_LEN)?;

    let panel_length_m = span_m / f64::from(req.panel_count);
    let span_to_depth_ratio = span_m / depth_m;
    let midspan_moment_knm = uniform_load_kn_m * span_m.powi(2) / 8.0;
    let max_chord_force_kn = midspan_moment_knm / depth_m;
    let chord_utilization_ratio = max_chord_force_kn / chord_capacity_kn;
    let truss_compliant = chord_utilization_ratio <= 1.0 + 1e-9 && span_to_depth_ratio <= MAX_TRUSS_SPAN_TO_DEPTH + 1e-9;

    // Canonical lock order: history -> catalog
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    if cat.structure_trusses.len() >= MAX_TRUSSES {
        return Err((StatusCode::BAD_REQUEST, format!("maximum truss limit ({MAX_TRUSSES}) reached")));
    }
    let next_id = cat
        .structure_trusses
        .iter()
        .map(|t| t.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or((StatusCode::BAD_REQUEST, "truss ID space exhausted".to_string()))?;

    let before = cat.structure_trusses.clone();
    let rec = TrussRecord {
        id: next_id,
        name,
        truss_kind,
        span_m,
        depth_m,
        panel_count: req.panel_count,
        panel_length_m,
        span_to_depth_ratio,
        uniform_load_kn_m,
        midspan_moment_knm,
        max_chord_force_kn,
        chord_capacity_kn,
        chord_utilization_ratio,
        truss_compliant,
        material,
        locked: req.locked,
        created_by: actor.to_string(),
    };
    cat.structure_trusses.push(rec.clone());
    let after = cat.structure_trusses.clone();
    let total = cat.structure_trusses.len();
    hist.push_undo(StudioCommand::TrussesChanged { before, after });
    drop(cat);
    drop(hist);
    state.emit_studio_event("structure_truss_created", actor, Some(rec.id), Some("structure".to_string()));
    Ok(json!({ "truss": rec, "total_trusses": total }))
}

fn delete_truss_inner(state: &StudioState, actor: &str, id: u32) -> Result<Value, (StatusCode, String)> {
    // Canonical lock order: history -> catalog
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let idx = cat.structure_trusses.iter().position(|t| t.id == id).ok_or((StatusCode::NOT_FOUND, format!("truss #{id} not found")))?;
    if cat.structure_trusses[idx].locked {
        return Err((StatusCode::CONFLICT, format!("truss #{id} is locked and cannot be deleted")));
    }

    let before = cat.structure_trusses.clone();
    cat.structure_trusses.remove(idx);
    let after = cat.structure_trusses.clone();
    let total = cat.structure_trusses.len();
    hist.push_undo(StudioCommand::TrussesChanged { before, after });
    drop(cat);
    drop(hist);
    state.emit_studio_event("structure_truss_deleted", actor, Some(id), Some("structure".to_string()));
    Ok(json!({
        "deleted_truss_id": id,
        "total_trusses": total,
    }))
}

pub async fn get_studio_trusses(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let _actor = require_studio_role(&state, &headers, Role::Viewer)?;
    let v = list_trusses_inner(&state)?;
    Ok((StatusCode::OK, Json(v)))
}

pub async fn post_studio_truss(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<TrussCreateRequest>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    let v = create_truss_inner(&state, &actor.user, req)?;
    Ok((StatusCode::CREATED, Json(v)))
}

pub async fn delete_studio_truss(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    let v = delete_truss_inner(&state, &actor.user, id)?;
    Ok((StatusCode::OK, Json(v)))
}

// ---------------------------------------------------------------------------
// MCP #226-#228 Adapters
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct BeamMcpRequest {
    pub action: String,
    pub beam_id: Option<u32>,
    pub name: Option<String>,
    pub beam_kind: Option<String>,
    pub span_m: Option<f64>,
    pub depth_m: Option<f64>,
    pub width_m: Option<f64>,
    pub factored_moment_knm: Option<f64>,
    pub moment_capacity_knm: Option<f64>,
    pub factored_shear_kn: Option<f64>,
    pub shear_capacity_kn: Option<f64>,
    pub material: Option<String>,
    pub locked: Option<bool>,
}

pub(crate) fn mcp_manage_beams(
    state: &StudioState,
    actor: &str,
    role: Role,
    req: BeamMcpRequest,
) -> Result<(Value, String), (StatusCode, String)> {
    match req.action.trim().to_ascii_lowercase().as_str() {
        "list" => {
            let v = list_beams_inner(state)?;
            let n = v["total_beams"].as_u64().unwrap_or(0);
            Ok((v, format!("Listed {n} structural beam(s).")))
        }
        "create" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "editor role required to create beams".to_string()));
            }
            let v = create_beam_inner(
                state,
                actor,
                BeamCreateRequest {
                    name: req.name.ok_or((StatusCode::BAD_REQUEST, "name is required for create".to_string()))?,
                    beam_kind: req.beam_kind.unwrap_or_else(|| "wide_flange_steel".to_string()),
                    span_m: req.span_m.unwrap_or(8.0),
                    depth_m: req.depth_m.unwrap_or(0.5),
                    width_m: req.width_m.unwrap_or(0.2),
                    factored_moment_knm: req.factored_moment_knm.unwrap_or(180.0),
                    moment_capacity_knm: req.moment_capacity_knm.unwrap_or(250.0),
                    factored_shear_kn: req.factored_shear_kn.unwrap_or(90.0),
                    shear_capacity_kn: req.shear_capacity_kn.unwrap_or(180.0),
                    material: req.material.unwrap_or_else(default_steel_material),
                    locked: req.locked.unwrap_or(false),
                },
            )?;
            let id = v["beam"]["id"].as_u64().unwrap_or(0);
            Ok((v, format!("Created beam #{id}.")))
        }
        "delete" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "editor role required to delete beams".to_string()));
            }
            let id = req.beam_id.ok_or((StatusCode::BAD_REQUEST, "beam_id is required for delete".to_string()))?;
            let v = delete_beam_inner(state, actor, id)?;
            Ok((v, format!("Deleted beam #{id}.")))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{other}' (expected list, create, or delete)"))),
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct BracingMcpRequest {
    pub action: String,
    pub bracing_id: Option<u32>,
    pub name: Option<String>,
    pub host_beam_id: Option<u32>,
    pub bracing_kind: Option<String>,
    pub unbraced_length_m: Option<f64>,
    pub radius_of_gyration_mm: Option<f64>,
    pub effective_length_k: Option<f64>,
    pub axial_force_kn: Option<f64>,
    pub axial_capacity_kn: Option<f64>,
    pub material: Option<String>,
    pub locked: Option<bool>,
}

pub(crate) fn mcp_manage_bracing(
    state: &StudioState,
    actor: &str,
    role: Role,
    req: BracingMcpRequest,
) -> Result<(Value, String), (StatusCode, String)> {
    match req.action.trim().to_ascii_lowercase().as_str() {
        "list" => {
            let v = list_bracing_inner(state)?;
            let n = v["total_bracing"].as_u64().unwrap_or(0);
            Ok((v, format!("Listed {n} lateral bracing member(s).")))
        }
        "create" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "editor role required to create bracing".to_string()));
            }
            let v = create_bracing_inner(
                state,
                actor,
                BracingCreateRequest {
                    name: req.name.ok_or((StatusCode::BAD_REQUEST, "name is required for create".to_string()))?,
                    host_beam_id: req.host_beam_id,
                    bracing_kind: req.bracing_kind.unwrap_or_else(|| "diagonal_x_brace".to_string()),
                    unbraced_length_m: req.unbraced_length_m.unwrap_or(4.5),
                    radius_of_gyration_mm: req.radius_of_gyration_mm.unwrap_or(60.0),
                    effective_length_k: req.effective_length_k.unwrap_or_else(default_effective_length_k),
                    axial_force_kn: req.axial_force_kn.unwrap_or(300.0),
                    axial_capacity_kn: req.axial_capacity_kn.unwrap_or(500.0),
                    material: req.material.unwrap_or_else(default_hss_material),
                    locked: req.locked.unwrap_or(false),
                },
            )?;
            let id = v["brace"]["id"].as_u64().unwrap_or(0);
            Ok((v, format!("Created bracing #{id}.")))
        }
        "delete" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "editor role required to delete bracing".to_string()));
            }
            let id = req.bracing_id.ok_or((StatusCode::BAD_REQUEST, "bracing_id is required for delete".to_string()))?;
            let v = delete_bracing_inner(state, actor, id)?;
            Ok((v, format!("Deleted bracing #{id}.")))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{other}' (expected list, create, or delete)"))),
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TrussMcpRequest {
    pub action: String,
    pub truss_id: Option<u32>,
    pub name: Option<String>,
    pub truss_kind: Option<String>,
    pub span_m: Option<f64>,
    pub depth_m: Option<f64>,
    pub panel_count: Option<u32>,
    pub uniform_load_kn_m: Option<f64>,
    pub chord_capacity_kn: Option<f64>,
    pub material: Option<String>,
    pub locked: Option<bool>,
}

pub(crate) fn mcp_manage_trusses(
    state: &StudioState,
    actor: &str,
    role: Role,
    req: TrussMcpRequest,
) -> Result<(Value, String), (StatusCode, String)> {
    match req.action.trim().to_ascii_lowercase().as_str() {
        "list" => {
            let v = list_trusses_inner(state)?;
            let n = v["total_trusses"].as_u64().unwrap_or(0);
            Ok((v, format!("Listed {n} structural truss(es).")))
        }
        "create" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "editor role required to create trusses".to_string()));
            }
            let v = create_truss_inner(
                state,
                actor,
                TrussCreateRequest {
                    name: req.name.ok_or((StatusCode::BAD_REQUEST, "name is required for create".to_string()))?,
                    truss_kind: req.truss_kind.unwrap_or_else(|| "pratt_steel".to_string()),
                    span_m: req.span_m.unwrap_or(24.0),
                    depth_m: req.depth_m.unwrap_or(2.0),
                    panel_count: req.panel_count.unwrap_or(8),
                    uniform_load_kn_m: req.uniform_load_kn_m.unwrap_or(20.0),
                    chord_capacity_kn: req.chord_capacity_kn.unwrap_or(1000.0),
                    material: req.material.unwrap_or_else(default_steel_material),
                    locked: req.locked.unwrap_or(false),
                },
            )?;
            let id = v["truss"]["id"].as_u64().unwrap_or(0);
            Ok((v, format!("Created truss #{id}.")))
        }
        "delete" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "editor role required to delete trusses".to_string()));
            }
            let id = req.truss_id.ok_or((StatusCode::BAD_REQUEST, "truss_id is required for delete".to_string()))?;
            let v = delete_truss_inner(state, actor, id)?;
            Ok((v, format!("Deleted truss #{id}.")))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{other}' (expected list, create, or delete)"))),
    }
}
