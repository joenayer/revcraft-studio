//! Phase 36 — Structural 3D Rebar Cage Generator, 3D OBB SAT Clash Solver,
//! ASHRAE/Darcy-Weisbach MEP Segment Sizer, and CSI MasterFormat QTO & Cost Index
//! (MCP Tools #101–#104):
//! 1. 3D Structural Rebar Cage Generator (`POST /api/studio/structural/rebar-cage`)
//! 2. 3D Oriented Bounding Box (OBB) 15-Axis SAT Clash Solver (`POST /api/studio/coordination/obb-clash`)
//! 3. ASHRAE / Darcy-Weisbach MEP Duct & Pipe Segment Sizer (`POST /api/studio/mep/size-segment`)
//! 4. CSI MasterFormat Quantity Takeoff & RSMeans Cost Index (`POST /api/studio/qto/csi-takeoff`)

use std::collections::HashSet;

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use revcraft_cloud_workshare::Role;
use revcraft_engineering::bim::analysis::{MepSection, QtoLineItem, compute_qto, qto_to_csv, qto_to_markdown, size_mep_segment};
use revcraft_engineering::bridge::rvt_writer_to_bim_model;
use revcraft_engineering::geom::Vec3;
use revcraft_engineering::geom::wave2::{Obb3, RebarCageSpec, generate_rebar_cage, obb_sat_distance};
use serde::{Deserialize, Serialize};

use crate::{StudioState, require_studio_role};

const MAX_COORD_M: f64 = 10_000.0;
const MAX_REBAR_STIRRUPS: usize = 400;
const MAX_OBB_ELEMENTS: usize = 64;
const MAX_ID_LEN: usize = 128;

fn default_clear_cover_m() -> f64 {
    0.04
}

fn default_long_bar_dia_m() -> f64 {
    0.020
}

fn default_stirrup_dia_m() -> f64 {
    0.010
}

fn default_nx_ny() -> usize {
    3
}

fn default_stirrup_spacing_m() -> f64 {
    0.20
}

fn default_fluid() -> String {
    "air".to_string()
}

fn default_segment_length_m() -> f64 {
    10.0
}

fn default_cci() -> f64 {
    1.0
}

fn check_finite_range(name: &str, v: f64, lo: f64, hi: f64) -> Result<f64, (StatusCode, String)> {
    if !v.is_finite() || v < lo || v > hi {
        return Err((StatusCode::BAD_REQUEST, format!("{name} must be finite and within [{lo}, {hi}]")));
    }
    Ok(v)
}

fn check_point_3d(name: &str, pt: [f64; 3]) -> Result<Vec3, (StatusCode, String)> {
    let x = check_finite_range(&format!("{name}[0]"), pt[0], -MAX_COORD_M, MAX_COORD_M)?;
    let y = check_finite_range(&format!("{name}[1]"), pt[1], -MAX_COORD_M, MAX_COORD_M)?;
    let z = check_finite_range(&format!("{name}[2]"), pt[2], -MAX_COORD_M, MAX_COORD_M)?;
    Ok(Vec3::new(x, y, z))
}

fn parse_json_body<T: serde::de::DeserializeOwned>(body: &[u8]) -> Result<T, (StatusCode, String)> {
    serde_json::from_slice(body).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid JSON request body: {e}")))
}

// =============================================================================
// #101 — 3D Structural Rebar Cage Generator
// =============================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RebarCageRequest {
    pub p0: [f64; 3],
    pub p1: [f64; 3],
    pub width_b: f64,
    pub height_h: f64,
    #[serde(default = "default_clear_cover_m")]
    pub clear_cover_c: f64,
    #[serde(default = "default_long_bar_dia_m")]
    pub long_bar_dia: f64,
    #[serde(default = "default_stirrup_dia_m")]
    pub stirrup_dia: f64,
    #[serde(default = "default_nx_ny")]
    pub nx: usize,
    #[serde(default = "default_nx_ny")]
    pub ny: usize,
    #[serde(default = "default_stirrup_spacing_m")]
    pub stirrup_spacing: f64,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct RebarCageResponse {
    pub member_length_m: f64,
    pub width_b_m: f64,
    pub height_h_m: f64,
    pub longitudinal_bar_count: usize,
    pub stirrup_count: usize,
    pub total_steel_length_m: f64,
    pub total_steel_mass_kg: f64,
    pub concrete_volume_m3: f64,
    pub steel_ratio_pct: f64,
    pub mesh_vertices: usize,
    pub mesh_triangles: usize,
    pub mesh_watertight: bool,
    pub mesh_signed_volume_m3: f64,
    pub aabb_min: [f64; 3],
    pub aabb_max: [f64; 3],
}

pub(crate) fn generate_studio_rebar_cage_inner(req: RebarCageRequest) -> Result<RebarCageResponse, (StatusCode, String)> {
    let p0 = check_point_3d("p0", req.p0)?;
    let p1 = check_point_3d("p1", req.p1)?;
    let member_len = p1.minus(p0).length();
    if !member_len.is_finite() || !(0.05..=50.0).contains(&member_len) {
        return Err((StatusCode::BAD_REQUEST, "distance between p0 and p1 must be within [0.05, 50.0] m".to_string()));
    }
    let width_b = check_finite_range("width_b", req.width_b, 0.15, 5.0)?;
    let height_h = check_finite_range("height_h", req.height_h, 0.15, 5.0)?;
    let clear_cover_c = check_finite_range("clear_cover_c", req.clear_cover_c, 0.015, 0.25)?;
    let long_bar_dia = check_finite_range("long_bar_dia", req.long_bar_dia, 0.008, 0.060)?;
    let stirrup_dia = check_finite_range("stirrup_dia", req.stirrup_dia, 0.006, 0.025)?;
    let stirrup_spacing = check_finite_range("stirrup_spacing", req.stirrup_spacing, 0.05, 1.0)?;

    if !(2..=20).contains(&req.nx) {
        return Err((StatusCode::BAD_REQUEST, "nx must be within [2, 20]".to_string()));
    }
    if !(2..=20).contains(&req.ny) {
        return Err((StatusCode::BAD_REQUEST, "ny must be within [2, 20]".to_string()));
    }
    let ec = clear_cover_c + stirrup_dia + long_bar_dia * 0.5;
    if width_b <= 2.0 * ec + 1e-4 || height_h <= 2.0 * ec + 1e-4 {
        return Err((
            StatusCode::BAD_REQUEST,
            "width_b and height_h must exceed 2 * (clear_cover_c + stirrup_dia + long_bar_dia/2)".to_string(),
        ));
    }
    let span = (member_len - 2.0 * clear_cover_c).max(0.0);
    let est_stirrups = ((span / stirrup_spacing).floor() as usize).saturating_add(1);
    if est_stirrups > MAX_REBAR_STIRRUPS {
        return Err((StatusCode::BAD_REQUEST, format!("estimated stirrup count ({est_stirrups}) exceeds DoS cap of {MAX_REBAR_STIRRUPS}")));
    }

    let spec = RebarCageSpec {
        width_b,
        height_h,
        length_l: member_len,
        clear_cover_c,
        long_bar_dia,
        stirrup_dia,
        nx: req.nx,
        ny: req.ny,
        stirrup_spacing,
    };
    let result = generate_rebar_cage(&spec, p0, p1)
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "rebar cage geometry parameters produced a degenerate cage".to_string()))?;

    let inv = result.mesh.invariants();
    let (aabb_min, aabb_max) = match inv.bbox {
        Some(bb) => ([bb.min.x, bb.min.y, bb.min.z], [bb.max.x, bb.max.y, bb.max.z]),
        None => ([0.0, 0.0, 0.0], [0.0, 0.0, 0.0]),
    };
    let concrete_volume_m3 = width_b * height_h * member_len;
    let steel_vol_m3 = result.total_steel_mass_kg / 7850.0;
    let steel_ratio_pct = if concrete_volume_m3 > 0.0 { (steel_vol_m3 / concrete_volume_m3) * 100.0 } else { 0.0 };

    Ok(RebarCageResponse {
        member_length_m: member_len,
        width_b_m: width_b,
        height_h_m: height_h,
        longitudinal_bar_count: result.longitudinal_bar_count,
        stirrup_count: result.stirrup_count,
        total_steel_length_m: result.total_steel_length_m,
        total_steel_mass_kg: result.total_steel_mass_kg,
        concrete_volume_m3,
        steel_ratio_pct,
        mesh_vertices: inv.vertices,
        mesh_triangles: inv.triangles,
        mesh_watertight: inv.watertight,
        mesh_signed_volume_m3: inv.volume,
        aabb_min,
        aabb_max,
    })
}

pub(crate) async fn post_studio_rebar_cage(State(state): State<StudioState>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    if let Err((st, msg)) = require_studio_role(&state, &headers, Role::Viewer) {
        return (st, Json(serde_json::json!({ "error": msg }))).into_response();
    }
    let req: RebarCageRequest = match parse_json_body(&body) {
        Ok(r) => r,
        Err((st, msg)) => return (st, Json(serde_json::json!({ "error": msg }))).into_response(),
    };
    match tokio::task::spawn_blocking(move || generate_studio_rebar_cage_inner(req)).await {
        Ok(Ok(res)) => (StatusCode::OK, Json(res)).into_response(),
        Ok(Err((st, msg))) => (st, Json(serde_json::json!({ "error": msg }))).into_response(),
        Err(e) => {
            (StatusCode::INTERNAL_SERVER_ERROR, Json(serde_json::json!({ "error": format!("worker panicked: {e}") }))).into_response()
        }
    }
}

// =============================================================================
// #102 — 3D Oriented Bounding Box (OBB) 15-Axis SAT Clash Solver
// =============================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ObbElementInput {
    pub id: String,
    pub kind: String,
    #[serde(default)]
    pub min: Option<[f64; 3]>,
    #[serde(default)]
    pub max: Option<[f64; 3]>,
    #[serde(default)]
    pub p0: Option<[f64; 3]>,
    #[serde(default)]
    pub p1: Option<[f64; 3]>,
    #[serde(default)]
    pub width_m: Option<f64>,
    #[serde(default)]
    pub height_m: Option<f64>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ObbClashRequest {
    pub elements: Vec<ObbElementInput>,
    #[serde(default)]
    pub clearance_m: f64,
    #[serde(default)]
    pub include_clear_pairs: bool,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct ObbClashPair {
    pub a_id: String,
    pub b_id: String,
    pub classification: String,
    pub signed_distance_m: f64,
    pub penetration_depth_m: f64,
    pub separating_axis: [f64; 3],
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct ObbClashResponse {
    pub element_count: usize,
    pub pairs_checked: usize,
    pub clearance_m: f64,
    pub hard_clash_count: usize,
    pub clearance_clash_count: usize,
    pub clear_pair_count: usize,
    pub clashes: Vec<ObbClashPair>,
}

pub(crate) fn check_studio_obb_clash_inner(req: ObbClashRequest) -> Result<ObbClashResponse, (StatusCode, String)> {
    if req.elements.len() < 2 {
        return Err((StatusCode::BAD_REQUEST, "elements must contain at least 2 items".to_string()));
    }
    if req.elements.len() > MAX_OBB_ELEMENTS {
        return Err((StatusCode::BAD_REQUEST, format!("elements exceeds maximum of {MAX_OBB_ELEMENTS}")));
    }
    let clearance_m = check_finite_range("clearance_m", req.clearance_m, 0.0, 5.0)?;

    let mut seen_ids: HashSet<String> = HashSet::with_capacity(req.elements.len());
    let mut obbs: Vec<(String, Obb3)> = Vec::with_capacity(req.elements.len());

    for (idx, el) in req.elements.iter().enumerate() {
        let id = el.id.trim().to_string();
        if id.is_empty() || id.len() > MAX_ID_LEN {
            return Err((StatusCode::BAD_REQUEST, format!("elements[{idx}].id must be 1..={MAX_ID_LEN} chars")));
        }
        if !seen_ids.insert(id.clone()) {
            return Err((StatusCode::BAD_REQUEST, format!("duplicate element id '{id}'")));
        }
        let kind_norm = el.kind.trim().to_ascii_lowercase();
        let obb = match kind_norm.as_str() {
            "aabb" => {
                let min_raw =
                    el.min.ok_or_else(|| (StatusCode::BAD_REQUEST, format!("elements[{idx}].min is required for kind='aabb'")))?;
                let max_raw =
                    el.max.ok_or_else(|| (StatusCode::BAD_REQUEST, format!("elements[{idx}].max is required for kind='aabb'")))?;
                let min = check_point_3d(&format!("elements[{idx}].min"), min_raw)?;
                let max = check_point_3d(&format!("elements[{idx}].max"), max_raw)?;
                if max.x <= min.x + 1e-6 || max.y <= min.y + 1e-6 || max.z <= min.z + 1e-6 {
                    return Err((StatusCode::BAD_REQUEST, format!("elements[{idx}] aabb max must exceed min on all 3 axes")));
                }
                Obb3::from_aabb(min, max)
            }
            "segment" => {
                let p0_raw =
                    el.p0.ok_or_else(|| (StatusCode::BAD_REQUEST, format!("elements[{idx}].p0 is required for kind='segment'")))?;
                let p1_raw =
                    el.p1.ok_or_else(|| (StatusCode::BAD_REQUEST, format!("elements[{idx}].p1 is required for kind='segment'")))?;
                let p0 = check_point_3d(&format!("elements[{idx}].p0"), p0_raw)?;
                let p1 = check_point_3d(&format!("elements[{idx}].p1"), p1_raw)?;
                if p1.minus(p0).length() <= 1e-4 {
                    return Err((StatusCode::BAD_REQUEST, format!("elements[{idx}] segment endpoints must be > 0.1 mm apart")));
                }
                let width_raw = el
                    .width_m
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, format!("elements[{idx}].width_m is required for kind='segment'")))?;
                let height_raw = el
                    .height_m
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, format!("elements[{idx}].height_m is required for kind='segment'")))?;
                let width_m = check_finite_range(&format!("elements[{idx}].width_m"), width_raw, 0.005, 50.0)?;
                let height_m = check_finite_range(&format!("elements[{idx}].height_m"), height_raw, 0.005, 50.0)?;
                Obb3::from_segment(p0, p1, width_m, height_m)
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, format!("elements[{idx}] produced a degenerate OBB segment")))?
            }
            other => {
                return Err((
                    StatusCode::BAD_REQUEST,
                    format!("elements[{idx}].kind '{other}' unsupported (expected 'aabb' or 'segment')"),
                ));
            }
        };
        obbs.push((id, obb));
    }

    let n = obbs.len();
    let mut pairs_checked = 0usize;
    let mut hard_clash_count = 0usize;
    let mut clearance_clash_count = 0usize;
    let mut clear_pair_count = 0usize;
    let mut clashes = Vec::new();

    for i in 0..n {
        for j in (i + 1)..n {
            pairs_checked += 1;
            let (signed_dist, axis) = obb_sat_distance(&obbs[i].1, &obbs[j].1);
            let (classification, penetration_depth_m, is_clear) = if signed_dist < -1e-9 {
                hard_clash_count += 1;
                ("hard_clash", -signed_dist, false)
            } else if signed_dist <= clearance_m {
                clearance_clash_count += 1;
                ("clearance_clash", 0.0, false)
            } else {
                clear_pair_count += 1;
                ("clear", 0.0, true)
            };

            if !is_clear || req.include_clear_pairs {
                clashes.push(ObbClashPair {
                    a_id: obbs[i].0.clone(),
                    b_id: obbs[j].0.clone(),
                    classification: classification.to_string(),
                    signed_distance_m: signed_dist,
                    penetration_depth_m,
                    separating_axis: [axis.x, axis.y, axis.z],
                });
            }
        }
    }

    Ok(ObbClashResponse {
        element_count: n,
        pairs_checked,
        clearance_m,
        hard_clash_count,
        clearance_clash_count,
        clear_pair_count,
        clashes,
    })
}

pub(crate) async fn post_studio_obb_clash(State(state): State<StudioState>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    if let Err((st, msg)) = require_studio_role(&state, &headers, Role::Viewer) {
        return (st, Json(serde_json::json!({ "error": msg }))).into_response();
    }
    let req: ObbClashRequest = match parse_json_body(&body) {
        Ok(r) => r,
        Err((st, msg)) => return (st, Json(serde_json::json!({ "error": msg }))).into_response(),
    };
    match tokio::task::spawn_blocking(move || check_studio_obb_clash_inner(req)).await {
        Ok(Ok(res)) => (StatusCode::OK, Json(res)).into_response(),
        Ok(Err((st, msg))) => (st, Json(serde_json::json!({ "error": msg }))).into_response(),
        Err(e) => {
            (StatusCode::INTERNAL_SERVER_ERROR, Json(serde_json::json!({ "error": format!("worker panicked: {e}") }))).into_response()
        }
    }
}

// =============================================================================
// #103 — ASHRAE / Darcy-Weisbach MEP Duct & Pipe Segment Sizer
// =============================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct MepSizeSegmentRequest {
    pub section_kind: String,
    #[serde(default)]
    pub diameter_m: Option<f64>,
    #[serde(default)]
    pub width_m: Option<f64>,
    #[serde(default)]
    pub height_m: Option<f64>,
    pub flow_m3_s: f64,
    #[serde(default = "default_fluid")]
    pub fluid: String,
    #[serde(default)]
    pub roughness_m: Option<f64>,
    #[serde(default)]
    pub max_velocity_m_s: Option<f64>,
    #[serde(default)]
    pub max_dp_pa_per_m: Option<f64>,
    #[serde(default = "default_segment_length_m")]
    pub length_m: f64,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct MepSizeSegmentResponse {
    pub section_kind: String,
    pub fluid: String,
    pub flow_m3_s: f64,
    pub roughness_m: f64,
    pub length_m: f64,
    pub hydraulic_diameter_m: f64,
    pub equivalent_diameter_m: f64,
    pub velocity_m_s: f64,
    pub reynolds: f64,
    pub flow_regime: String,
    pub friction_factor: f64,
    pub pressure_drop_pa_per_m: f64,
    pub total_pressure_drop_pa: f64,
    pub max_velocity_m_s: f64,
    pub max_dp_pa_per_m: f64,
    pub velocity_ok: bool,
    pub friction_ok: bool,
    pub compliant: bool,
}

pub(crate) fn size_studio_mep_segment_inner(req: MepSizeSegmentRequest) -> Result<MepSizeSegmentResponse, (StatusCode, String)> {
    let section_norm = req.section_kind.trim().to_ascii_lowercase();
    let section = match section_norm.as_str() {
        "round" => {
            let d_raw =
                req.diameter_m.ok_or_else(|| (StatusCode::BAD_REQUEST, "diameter_m is required for section_kind='round'".to_string()))?;
            let d = check_finite_range("diameter_m", d_raw, 0.01, 5.0)?;
            MepSection::Round { diameter_m: d }
        }
        "rectangular" => {
            let w_raw =
                req.width_m.ok_or_else(|| (StatusCode::BAD_REQUEST, "width_m is required for section_kind='rectangular'".to_string()))?;
            let h_raw =
                req.height_m.ok_or_else(|| (StatusCode::BAD_REQUEST, "height_m is required for section_kind='rectangular'".to_string()))?;
            let w = check_finite_range("width_m", w_raw, 0.02, 5.0)?;
            let h = check_finite_range("height_m", h_raw, 0.02, 5.0)?;
            MepSection::Rectangular { width_m: w, height_m: h }
        }
        other => {
            return Err((StatusCode::BAD_REQUEST, format!("unsupported section_kind '{other}' (expected 'round' or 'rectangular')")));
        }
    };

    let fluid_norm = req.fluid.trim().to_ascii_lowercase();
    let is_water = match fluid_norm.as_str() {
        "air" => false,
        "water" => true,
        other => return Err((StatusCode::BAD_REQUEST, format!("unsupported fluid '{other}' (expected 'air' or 'water')"))),
    };

    let flow_m3_s = check_finite_range("flow_m3_s", req.flow_m3_s, 0.0, 500.0)?;
    let roughness_m = match req.roughness_m {
        Some(r) => check_finite_range("roughness_m", r, 0.0, 0.05)?,
        None if is_water => 0.000045,
        None => 0.00015,
    };
    let max_velocity_m_s = match req.max_velocity_m_s {
        Some(v) => check_finite_range("max_velocity_m_s", v, 0.1, 100.0)?,
        None if is_water => 2.5,
        None => 8.0,
    };
    let max_dp_pa_per_m = match req.max_dp_pa_per_m {
        Some(dp) => check_finite_range("max_dp_pa_per_m", dp, 0.01, 50_000.0)?,
        None if is_water => 400.0,
        None => 1.0,
    };
    let length_m = check_finite_range("length_m", req.length_m, 0.1, 5_000.0)?;

    let report = size_mep_segment(section, flow_m3_s, is_water, roughness_m, max_velocity_m_s, max_dp_pa_per_m);
    let flow_regime = if flow_m3_s <= 1e-12 {
        "zero"
    } else if report.reynolds < 2300.0 {
        "laminar"
    } else if report.reynolds < 4000.0 {
        "transitional"
    } else {
        "turbulent"
    };

    Ok(MepSizeSegmentResponse {
        section_kind: section_norm,
        fluid: fluid_norm,
        flow_m3_s,
        roughness_m,
        length_m,
        hydraulic_diameter_m: report.hydraulic_diameter_m,
        equivalent_diameter_m: report.equivalent_diameter_m,
        velocity_m_s: report.velocity_m_s,
        reynolds: report.reynolds,
        flow_regime: flow_regime.to_string(),
        friction_factor: report.friction_factor,
        pressure_drop_pa_per_m: report.pressure_drop_pa_per_m,
        total_pressure_drop_pa: report.pressure_drop_pa_per_m * length_m,
        max_velocity_m_s,
        max_dp_pa_per_m,
        velocity_ok: report.velocity_ok,
        friction_ok: report.friction_ok,
        compliant: report.velocity_ok && report.friction_ok,
    })
}

pub(crate) async fn post_studio_mep_size_segment(
    State(state): State<StudioState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    if let Err((st, msg)) = require_studio_role(&state, &headers, Role::Viewer) {
        return (st, Json(serde_json::json!({ "error": msg }))).into_response();
    }
    let req: MepSizeSegmentRequest = match parse_json_body(&body) {
        Ok(r) => r,
        Err((st, msg)) => return (st, Json(serde_json::json!({ "error": msg }))).into_response(),
    };
    match tokio::task::spawn_blocking(move || size_studio_mep_segment_inner(req)).await {
        Ok(Ok(res)) => (StatusCode::OK, Json(res)).into_response(),
        Ok(Err((st, msg))) => (st, Json(serde_json::json!({ "error": msg }))).into_response(),
        Err(e) => {
            (StatusCode::INTERNAL_SERVER_ERROR, Json(serde_json::json!({ "error": format!("worker panicked: {e}") }))).into_response()
        }
    }
}

// =============================================================================
// #104 — CSI MasterFormat Quantity Takeoff & RSMeans Cost Index
// =============================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CsiQtoRequest {
    #[serde(default = "default_cci")]
    pub cci: f64,
    #[serde(default)]
    pub include_csv: bool,
    #[serde(default)]
    pub include_markdown: bool,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct CsiQtoResponse {
    pub project: String,
    pub cci: f64,
    pub currency: String,
    pub rate_card_note: String,
    pub division_count: usize,
    pub items: Vec<QtoLineItem>,
    pub direct_total_usd: f64,
    pub band_low_85pct_usd: f64,
    pub band_high_125pct_usd: f64,
    pub csv: Option<String>,
    pub markdown: Option<String>,
}

pub(crate) fn compute_studio_csi_qto_inner(
    writer: revcraft_rvt_writer::RvtWriter,
    req: CsiQtoRequest,
) -> Result<CsiQtoResponse, (StatusCode, String)> {
    let cci = check_finite_range("cci", req.cci, 0.1, 10.0)?;
    let bim = rvt_writer_to_bim_model(&writer);
    let qto = compute_qto(&bim, cci);
    let csv = if req.include_csv { Some(qto_to_csv(&qto)) } else { None };
    let markdown = if req.include_markdown { Some(qto_to_markdown(&qto)) } else { None };
    let division_count = qto.items.len();

    Ok(CsiQtoResponse {
        project: qto.project,
        cci: qto.cci,
        currency: qto.currency,
        rate_card_note: qto.rate_card_note,
        division_count,
        items: qto.items,
        direct_total_usd: qto.direct_total_usd,
        band_low_85pct_usd: qto.band_low_85pct_usd,
        band_high_125pct_usd: qto.band_high_125pct_usd,
        csv,
        markdown,
    })
}

pub(crate) async fn post_studio_csi_qto(State(state): State<StudioState>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    if let Err((st, msg)) = require_studio_role(&state, &headers, Role::Viewer) {
        return (st, Json(serde_json::json!({ "error": msg }))).into_response();
    }
    let req: CsiQtoRequest = match parse_json_body(&body) {
        Ok(r) => r,
        Err((st, msg)) => return (st, Json(serde_json::json!({ "error": msg }))).into_response(),
    };
    let writer_snapshot = match state.writer.read() {
        Ok(g) => g.clone(),
        Err(e) => {
            return (StatusCode::INTERNAL_SERVER_ERROR, Json(serde_json::json!({ "error": format!("model lock poisoned: {e}") })))
                .into_response();
        }
    };
    match tokio::task::spawn_blocking(move || compute_studio_csi_qto_inner(writer_snapshot, req)).await {
        Ok(Ok(res)) => (StatusCode::OK, Json(res)).into_response(),
        Ok(Err((st, msg))) => (st, Json(serde_json::json!({ "error": msg }))).into_response(),
        Err(e) => {
            (StatusCode::INTERNAL_SERVER_ERROR, Json(serde_json::json!({ "error": format!("worker panicked: {e}") }))).into_response()
        }
    }
}
