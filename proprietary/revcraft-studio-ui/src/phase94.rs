//! Phase 94: Highway, Interchange, Bridges & IFC 4.3 Alignment Infrastructure Suite (282 -> 285 MCP tools).
//! - HA  #283 (`revcraft_manage_highway_alignment`): AASHTO Green Book (2018) & IFC 4.3 `IfcAlignment` horizontal radius, Fresnel clothoid transition, SSD, and crest/sag vertical curve K-value.
//! - BG  #284 (`revcraft_manage_bridge_girder_deck`): AASHTO LRFD (9th Ed.) HL-93 composite bridge girder Strength I flexure & live-load deflection.
//! - PVM #285 (`revcraft_manage_pavement_subgrade`): AASHTO (1993) flexible pavement ESALs W18, subgrade resilient modulus MR, and Structural Number SN.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use revcraft_cloud_workshare::Role;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{StudioCommand, StudioState, require_studio_role, require_studio_role_with_member_role};

const MAX_PHASE94_ITEMS: usize = 512;

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

fn round4(v: f64) -> f64 {
    (v * 10_000.0).round() / 10_000.0
}

fn lock_err(name: &str) -> (StatusCode, String) {
    (StatusCode::INTERNAL_SERVER_ERROR, format!("{name} lock poisoned"))
}

fn role_rank(role: Role) -> u8 {
    match role {
        Role::Viewer => 0,
        Role::Reviewer => 1,
        Role::Editor => 2,
        Role::Admin => 3,
    }
}

fn validate_name(raw: &str, field: &str) -> Result<String, (StatusCode, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 120 {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must be 1..=120 non-whitespace characters")));
    }
    if trimmed.chars().any(|c| c.is_control()) {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must not contain control characters")));
    }
    Ok(trimmed.to_string())
}

fn validate_range(val: f64, min: f64, max: f64, field: &str) -> Result<f64, (StatusCode, String)> {
    if !val.is_finite() || val < min || val > max {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must be finite within [{min}, {max}]")));
    }
    Ok(val)
}

fn validate_u32_range(val: u32, min: u32, max: u32, field: &str) -> Result<u32, (StatusCode, String)> {
    if val < min || val > max {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must be within [{min}, {max}]")));
    }
    Ok(val)
}

fn check_mcp_role(role: Role, min_role: Role, op: &str) -> Result<(), (StatusCode, String)> {
    if role_rank(role) < role_rank(min_role) {
        return Err((StatusCode::FORBIDDEN, format!("role {role:?} cannot {op}; requires {min_role:?} or higher")));
    }
    Ok(())
}

// ============================================================================
// 1. HA #283: Highway Geometric Alignment & IFC 4.3 Clothoid / Vertical Curve
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HighwayAlignmentRecord {
    pub id: u32,
    pub name: String,
    pub facility_class: String,
    pub design_speed_kmh: f64,
    pub curve_radius_m: f64,
    pub superelevation_pct: f64,
    pub side_friction_factor: f64,
    pub spiral_length_m: f64,
    pub grade_in_pct: f64,
    pub grade_out_pct: f64,
    pub vertical_curve_length_m: f64,
    pub perception_reaction_s: f64,
    pub deceleration_ms2: f64,
    pub min_curve_radius_m: f64,
    pub clothoid_parameter_a_m: f64,
    pub min_spiral_length_m: f64,
    pub stopping_sight_distance_m: f64,
    pub vertical_curve_type: String,
    pub k_provided: f64,
    pub k_min_required: f64,
    pub aashto_compliant: bool,
    pub locked: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateHighwayAlignmentRequest {
    pub name: String,
    pub facility_class: String,
    pub design_speed_kmh: f64,
    pub curve_radius_m: f64,
    pub superelevation_pct: f64,
    pub side_friction_factor: f64,
    pub spiral_length_m: f64,
    pub grade_in_pct: f64,
    pub grade_out_pct: f64,
    pub vertical_curve_length_m: f64,
    pub perception_reaction_s: f64,
    pub deceleration_ms2: f64,
    #[serde(default)]
    pub locked: bool,
}

/// Returns (max_grade_pct, max_superelevation_pct, lateral_jerk_c_ms3) per AASHTO Green Book.
fn facility_class_limits(facility_class: &str) -> Result<(f64, f64, f64), (StatusCode, String)> {
    match facility_class {
        "freeway_interstate" => Ok((5.0, 8.0, 0.6)),
        "arterial_highway" => Ok((6.0, 8.0, 0.6)),
        "collector_road" => Ok((8.0, 6.0, 0.9)),
        "interchange_ramp" => Ok((7.0, 8.0, 0.9)),
        _ => Err((StatusCode::BAD_REQUEST, format!("unsupported facility_class '{facility_class}'"))),
    }
}

fn build_highway_alignment(id: u32, req: &CreateHighwayAlignmentRequest) -> Result<HighwayAlignmentRecord, (StatusCode, String)> {
    let name = validate_name(&req.name, "name")?;
    let (max_grade_pct, max_super_pct, jerk_c) = facility_class_limits(&req.facility_class)?;
    let v_kmh = validate_range(req.design_speed_kmh, 30.0, 140.0, "design_speed_kmh")?;
    let radius_m = validate_range(req.curve_radius_m, 25.0, 10_000.0, "curve_radius_m")?;
    let super_pct = validate_range(req.superelevation_pct, 0.0, 12.0, "superelevation_pct")?;
    let fs = validate_range(req.side_friction_factor, 0.06, 0.25, "side_friction_factor")?;
    let ls_m = validate_range(req.spiral_length_m, 0.0, 500.0, "spiral_length_m")?;
    let g1 = validate_range(req.grade_in_pct, -12.0, 12.0, "grade_in_pct")?;
    let g2 = validate_range(req.grade_out_pct, -12.0, 12.0, "grade_out_pct")?;
    let lv_m = validate_range(req.vertical_curve_length_m, 10.0, 1200.0, "vertical_curve_length_m")?;
    let tr_s = validate_range(req.perception_reaction_s, 1.0, 4.0, "perception_reaction_s")?;
    let decel = validate_range(req.deceleration_ms2, 2.0, 5.0, "deceleration_ms2")?;

    // AASHTO Green Book Eq. 3-8: R_min = V^2 / (127 * (e + f_s))
    let e_dec = super_pct / 100.0;
    let r_min = (v_kmh * v_kmh) / (127.0 * (e_dec + fs));

    // IFC 4.3 IfcClothoid parameter A = sqrt(R * L_s)
    let clothoid_a = (radius_m * ls_m).sqrt();

    // Shortt / AASHTO Eq. 3-25 minimum spiral transition length: L_s_min = v^3 / (R * C)
    let v_ms = v_kmh / 3.6;
    let ls_min = (v_ms * v_ms * v_ms) / (radius_m * jerk_c);

    // AASHTO Green Book Eq. 3-2 / 3-3 Stopping Sight Distance on governing worst-case grade
    let g_gov = g1.min(g2) / 100.0;
    let denom = (decel / 9.81) + g_gov;
    let ssd = 0.278 * v_kmh * tr_s + (v_kmh * v_kmh) / (254.0 * denom);

    // Parabolic vertical curve rate of curvature K = L_v / |g2 - g1|
    // Note: K_min uses the conservative AASHTO Green Book (2018) S <= L envelope (Eqs. 3-44 & 3-51).
    let alg_diff = (g2 - g1).abs();
    let (vcurve_type, k_prov, k_min) = if alg_diff < 1e-6 {
        ("tangent".to_string(), lv_m.min(999.0), 0.0)
    } else if g2 < g1 {
        // Crest vertical curve (AASHTO Eq. 3-44, S <= L envelope, h1 = 1.08 m, h2 = 0.60 m -> 658)
        ("crest".to_string(), lv_m / alg_diff, (ssd * ssd) / 658.0)
    } else {
        // Sag vertical curve (AASHTO Eq. 3-51, S <= L envelope, headlight H = 0.60 m, 1 deg beam)
        ("sag".to_string(), lv_m / alg_diff, (ssd * ssd) / (120.0 + 3.5 * ssd))
    };

    let spiral_ok = ls_m >= ls_min || radius_m >= 1500.0;
    let grade_ok = g1.abs() <= max_grade_pct && g2.abs() <= max_grade_pct;
    let super_ok = super_pct <= max_super_pct;
    let compliant = radius_m >= r_min && super_ok && grade_ok && spiral_ok && k_prov >= k_min;

    Ok(HighwayAlignmentRecord {
        id,
        name,
        facility_class: req.facility_class.clone(),
        design_speed_kmh: round2(v_kmh),
        curve_radius_m: round2(radius_m),
        superelevation_pct: round2(super_pct),
        side_friction_factor: round3(fs),
        spiral_length_m: round2(ls_m),
        grade_in_pct: round2(g1),
        grade_out_pct: round2(g2),
        vertical_curve_length_m: round2(lv_m),
        perception_reaction_s: round2(tr_s),
        deceleration_ms2: round2(decel),
        min_curve_radius_m: round2(r_min),
        clothoid_parameter_a_m: round2(clothoid_a),
        min_spiral_length_m: round2(ls_min),
        stopping_sight_distance_m: round2(ssd),
        vertical_curve_type: vcurve_type,
        k_provided: round2(k_prov),
        k_min_required: round2(k_min),
        aashto_compliant: compliant,
        locked: req.locked,
    })
}

pub(crate) async fn api_list_highway_alignments(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let cat = state.catalog.read().map_err(|_| lock_err("catalog"))?;
    Ok(Json(json!({ "items": cat.highway_alignments })))
}

pub(crate) async fn api_create_highway_alignment(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateHighwayAlignmentRequest>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let mut item = build_highway_alignment(0, &req)?;
    let mut hist = state.history.write().map_err(|_| lock_err("history"))?;
    let mut cat = state.catalog.write().map_err(|_| lock_err("catalog"))?;
    if cat.highway_alignments.len() >= MAX_PHASE94_ITEMS {
        return Err((StatusCode::BAD_REQUEST, format!("highway alignment cap ({MAX_PHASE94_ITEMS}) reached")));
    }
    let next_id = cat
        .highway_alignments
        .iter()
        .map(|x| x.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "highway alignment id overflow".to_string()))?;
    item.id = next_id;
    let before = cat.highway_alignments.clone();
    cat.highway_alignments.push(item.clone());
    let after = cat.highway_alignments.clone();
    hist.push_undo(StudioCommand::HighwayAlignmentsReplaced { before, after });
    Ok((StatusCode::CREATED, Json(json!({ "item": item }))))
}

pub(crate) async fn api_delete_highway_alignment(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let (_, role) = require_studio_role_with_member_role(&state, &headers, Role::Editor)?;
    if id == 0 {
        return Err((StatusCode::BAD_REQUEST, "highway alignment id must be >= 1".to_string()));
    }
    let mut hist = state.history.write().map_err(|_| lock_err("history"))?;
    let mut cat = state.catalog.write().map_err(|_| lock_err("catalog"))?;
    let pos = cat
        .highway_alignments
        .iter()
        .position(|x| x.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("highway alignment {id} not found")))?;
    if cat.highway_alignments[pos].locked && role_rank(role) < role_rank(Role::Admin) {
        return Err((StatusCode::CONFLICT, format!("highway alignment {id} is locked")));
    }
    let before = cat.highway_alignments.clone();
    let removed = cat.highway_alignments.remove(pos);
    let after = cat.highway_alignments.clone();
    hist.push_undo(StudioCommand::HighwayAlignmentsReplaced { before, after });
    Ok(Json(json!({ "deleted": removed })))
}

// ============================================================================
// 2. BG #284: Bridge Girder & Composite Deck (AASHTO LRFD HL-93)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BridgeGirderDeckRecord {
    pub id: u32,
    pub name: String,
    pub girder_type: String,
    pub span_length_m: f64,
    pub girder_spacing_m: f64,
    pub dc_dead_load_kn_m: f64,
    pub dw_wearing_load_kn_m: f64,
    pub ll_distribution_factor: f64,
    pub nominal_moment_capacity_knm: f64,
    pub composite_ei_knm2: f64,
    pub dead_moment_dc_knm: f64,
    pub wearing_moment_dw_knm: f64,
    pub live_moment_ll_im_knm: f64,
    pub factored_moment_mu_knm: f64,
    pub flexural_phi_mn_knm: f64,
    pub flexural_dc_ratio: f64,
    pub live_deflection_mm: f64,
    pub allowable_deflection_mm: f64,
    pub lrfd_compliant: bool,
    pub locked: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateBridgeGirderDeckRequest {
    pub name: String,
    pub girder_type: String,
    pub span_length_m: f64,
    pub girder_spacing_m: f64,
    pub dc_dead_load_kn_m: f64,
    pub dw_wearing_load_kn_m: f64,
    pub ll_distribution_factor: f64,
    pub nominal_moment_capacity_knm: f64,
    pub composite_ei_knm2: f64,
    #[serde(default)]
    pub locked: bool,
}

/// Returns (phi_f_flexure, deflection_divisor) per AASHTO LRFD 5.5.4.2 / 6.5.4.2 / 2.5.2.6.2.
fn girder_type_factors(girder_type: &str) -> Result<(f64, f64), (StatusCode, String)> {
    match girder_type {
        "prestressed_i_girder" => Ok((1.00, 800.0)),
        "steel_plate_girder" => Ok((1.00, 800.0)),
        "concrete_box_girder" => Ok((0.90, 800.0)),
        "pedestrian_truss" => Ok((0.90, 1000.0)),
        _ => Err((StatusCode::BAD_REQUEST, format!("unsupported girder_type '{girder_type}'"))),
    }
}

/// Maximum simply-supported bending moment (kN*m) for AASHTO LRFD HL-93 design truck or tandem.
fn hl93_max_vehicle_moment_knm(span_m: f64) -> f64 {
    // Design tandem: two 110 kN axles spaced 1.2 m apart
    let m_tandem = if span_m >= 1.2 { (220.0 / (4.0 * span_m)) * (span_m - 0.6).powi(2) } else { 110.0 * span_m / 4.0 };
    // Design truck (2 rear 145 kN axles spaced 4.3 m)
    let m_truck_2 = if span_m >= 4.3 { (290.0 / (4.0 * span_m)) * (span_m - 2.15).powi(2) } else { 145.0 * span_m / 4.0 };
    // Design truck (all 3 axles: 35, 145, 145 kN at 4.3 m, 4.3 m; total W = 325 kN, e_r = 1.455385 m)
    let m_truck_3 = if span_m >= 10.0 {
        let e_r = (145.0 * 4.3 - 35.0 * 4.3) / 325.0;
        (325.0 / (4.0 * span_m)) * (span_m - e_r).powi(2) - 35.0 * 4.3
    } else {
        0.0
    };
    m_tandem.max(m_truck_2).max(m_truck_3)
}

/// Exact simply-supported midspan elastic deflection (m) for a point load `p_kn` at position `a_m` on span `span_m`.
fn midspan_point_load_deflection_m(span_m: f64, a_m: f64, p_kn: f64, ei_knm2: f64) -> f64 {
    if a_m <= 0.0 || a_m >= span_m {
        return 0.0;
    }
    let a_sym = a_m.min(span_m - a_m);
    (p_kn * a_sym * (3.0 * span_m * span_m - 4.0 * a_sym * a_sym)) / (48.0 * ei_knm2)
}

/// Exact simply-supported midspan elastic deflection (m) for the 3-axle AASHTO LRFD HL-93 design truck
/// (35 kN, 145 kN, 145 kN at 4.3 m spacing) centered with the middle 145 kN axle at `L/2`.
fn hl93_truck_midspan_deflection_m(span_m: f64, ei_knm2: f64) -> f64 {
    let mid = span_m * 0.5;
    midspan_point_load_deflection_m(span_m, mid - 4.3, 35.0, ei_knm2)
        + midspan_point_load_deflection_m(span_m, mid, 145.0, ei_knm2)
        + midspan_point_load_deflection_m(span_m, mid + 4.3, 145.0, ei_knm2)
}

/// Build and validate a Bridge Girder & Composite Deck record (AASHTO LRFD 9th Ed. HL-93).
/// Note: caller-supplied `ll_distribution_factor` (`g_m`) explicitly overrides spacing-based
/// AASHTO Table 4.6.2.2 distribution factor formulas while `girder_spacing_m` is validated and recorded.
fn build_bridge_girder_deck(id: u32, req: &CreateBridgeGirderDeckRequest) -> Result<BridgeGirderDeckRecord, (StatusCode, String)> {
    let name = validate_name(&req.name, "name")?;
    let (phi_f, defl_div) = girder_type_factors(&req.girder_type)?;
    let span_m = validate_range(req.span_length_m, 8.0, 120.0, "span_length_m")?;
    let spacing_m = validate_range(req.girder_spacing_m, 1.2, 6.0, "girder_spacing_m")?;
    let w_dc = validate_range(req.dc_dead_load_kn_m, 5.0, 200.0, "dc_dead_load_kn_m")?;
    let w_dw = validate_range(req.dw_wearing_load_kn_m, 0.0, 60.0, "dw_wearing_load_kn_m")?;
    let g_m = validate_range(req.ll_distribution_factor, 0.20, 1.50, "ll_distribution_factor")?;
    let mn_knm = validate_range(req.nominal_moment_capacity_knm, 500.0, 150_000.0, "nominal_moment_capacity_knm")?;
    let ei_knm2 = validate_range(req.composite_ei_knm2, 1.0e5, 5.0e9, "composite_ei_knm2")?;

    let m_dc = w_dc * span_m * span_m / 8.0;
    let m_dw = w_dw * span_m * span_m / 8.0;
    let m_lane = 9.3 * span_m * span_m / 8.0;
    let m_veh = hl93_max_vehicle_moment_knm(span_m);

    // Dynamic Load Allowance IM = 0.33 applied to vehicle only (AASHTO LRFD 3.6.2.1)
    let m_ll_im = g_m * (1.33 * m_veh + m_lane);

    // Strength I factored moment: 1.25 DC + 1.50 DW + 1.75 (LL+IM)
    let m_u = 1.25 * m_dc + 1.50 * m_dw + 1.75 * m_ll_im;
    let phi_mn = phi_f * mn_knm;
    let dc_ratio = m_u / phi_mn;

    // AASHTO LRFD 2.5.2.6.2 live-load deflection: max(3-axle HL-93 design truck alone, 25% truck + lane), with 33% IM on truck
    let delta_truck_m = g_m * 1.33 * hl93_truck_midspan_deflection_m(span_m, ei_knm2);
    let delta_lane_m = g_m * (5.0 * 9.3 * span_m.powi(4)) / (384.0 * ei_knm2);
    let delta_ll_mm = delta_truck_m.max(0.25 * delta_truck_m + delta_lane_m) * 1000.0;
    let allow_defl_mm = (span_m * 1000.0) / defl_div;

    let compliant = dc_ratio <= 1.0 && delta_ll_mm <= allow_defl_mm;

    Ok(BridgeGirderDeckRecord {
        id,
        name,
        girder_type: req.girder_type.clone(),
        span_length_m: round2(span_m),
        girder_spacing_m: round2(spacing_m),
        dc_dead_load_kn_m: round2(w_dc),
        dw_wearing_load_kn_m: round2(w_dw),
        ll_distribution_factor: round3(g_m),
        nominal_moment_capacity_knm: round2(mn_knm),
        composite_ei_knm2: round2(ei_knm2),
        dead_moment_dc_knm: round2(m_dc),
        wearing_moment_dw_knm: round2(m_dw),
        live_moment_ll_im_knm: round2(m_ll_im),
        factored_moment_mu_knm: round2(m_u),
        flexural_phi_mn_knm: round2(phi_mn),
        flexural_dc_ratio: round4(dc_ratio),
        live_deflection_mm: round2(delta_ll_mm),
        allowable_deflection_mm: round2(allow_defl_mm),
        lrfd_compliant: compliant,
        locked: req.locked,
    })
}

pub(crate) async fn api_list_bridge_girders(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let cat = state.catalog.read().map_err(|_| lock_err("catalog"))?;
    Ok(Json(json!({ "items": cat.bridge_girder_decks })))
}

pub(crate) async fn api_create_bridge_girder(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateBridgeGirderDeckRequest>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let mut item = build_bridge_girder_deck(0, &req)?;
    let mut hist = state.history.write().map_err(|_| lock_err("history"))?;
    let mut cat = state.catalog.write().map_err(|_| lock_err("catalog"))?;
    if cat.bridge_girder_decks.len() >= MAX_PHASE94_ITEMS {
        return Err((StatusCode::BAD_REQUEST, format!("bridge girder cap ({MAX_PHASE94_ITEMS}) reached")));
    }
    let next_id = cat
        .bridge_girder_decks
        .iter()
        .map(|x| x.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "bridge girder id overflow".to_string()))?;
    item.id = next_id;
    let before = cat.bridge_girder_decks.clone();
    cat.bridge_girder_decks.push(item.clone());
    let after = cat.bridge_girder_decks.clone();
    hist.push_undo(StudioCommand::BridgeGirderDecksReplaced { before, after });
    Ok((StatusCode::CREATED, Json(json!({ "item": item }))))
}

pub(crate) async fn api_delete_bridge_girder(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let (_, role) = require_studio_role_with_member_role(&state, &headers, Role::Editor)?;
    if id == 0 {
        return Err((StatusCode::BAD_REQUEST, "bridge girder id must be >= 1".to_string()));
    }
    let mut hist = state.history.write().map_err(|_| lock_err("history"))?;
    let mut cat = state.catalog.write().map_err(|_| lock_err("catalog"))?;
    let pos = cat
        .bridge_girder_decks
        .iter()
        .position(|x| x.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("bridge girder {id} not found")))?;
    if cat.bridge_girder_decks[pos].locked && role_rank(role) < role_rank(Role::Admin) {
        return Err((StatusCode::CONFLICT, format!("bridge girder {id} is locked")));
    }
    let before = cat.bridge_girder_decks.clone();
    let removed = cat.bridge_girder_decks.remove(pos);
    let after = cat.bridge_girder_decks.clone();
    hist.push_undo(StudioCommand::BridgeGirderDecksReplaced { before, after });
    Ok(Json(json!({ "deleted": removed })))
}

// ============================================================================
// 3. PVM #285: Flexible Pavement Structural Number & Subgrade (AASHTO 1993)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PavementSubgradeRecord {
    pub id: u32,
    pub name: String,
    pub pavement_class: String,
    pub initial_daily_esals: f64,
    pub annual_growth_rate_pct: f64,
    pub design_life_years: u32,
    pub subgrade_cbr_pct: f64,
    pub hma_surface_in: f64,
    pub base_course_in: f64,
    pub subbase_in: f64,
    pub drainage_coeff: f64,
    pub design_esals_w18: f64,
    pub subgrade_mr_psi: f64,
    pub sn_provided: f64,
    pub sn_required: f64,
    pub sn_utilization_ratio: f64,
    pub min_hma_surface_in: f64,
    pub aashto_pavement_compliant: bool,
    pub locked: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreatePavementSubgradeRequest {
    pub name: String,
    pub pavement_class: String,
    pub initial_daily_esals: f64,
    pub annual_growth_rate_pct: f64,
    pub design_life_years: u32,
    pub subgrade_cbr_pct: f64,
    pub hma_surface_in: f64,
    pub base_course_in: f64,
    pub subbase_in: f64,
    pub drainage_coeff: f64,
    #[serde(default)]
    pub locked: bool,
}

/// Returns (z_r, s_0, delta_psi) per AASHTO 1993 reliability & serviceability loss.
fn pavement_class_params(pavement_class: &str) -> Result<(f64, f64, f64), (StatusCode, String)> {
    match pavement_class {
        "interstate_heavy" => Ok((-1.645, 0.45, 1.7)),
        "primary_arterial" => Ok((-1.282, 0.45, 1.7)),
        "urban_collector" => Ok((-1.037, 0.45, 2.2)),
        "local_industrial" => Ok((-0.841, 0.45, 2.2)),
        _ => Err((StatusCode::BAD_REQUEST, format!("unsupported pavement_class '{pavement_class}'"))),
    }
}

/// AASHTO 1993 flexible pavement log10(W18) RHS as a strictly increasing function of SN.
fn aashto93_log10_w18(sn: f64, z_r: f64, s_0: f64, delta_psi: f64, mr_psi: f64) -> f64 {
    let sn1 = sn + 1.0;
    let psi_term = (delta_psi / (4.2 - 1.5)).log10() / (0.40 + 1094.0 / sn1.powf(5.19));
    z_r * s_0 + 9.36 * sn1.log10() - 0.20 + psi_term + 2.32 * mr_psi.log10() - 8.07
}

fn solve_aashto93_sn_required(w18: f64, z_r: f64, s_0: f64, delta_psi: f64, mr_psi: f64) -> f64 {
    let target = w18.log10();
    let mut lo = 0.5_f64;
    let mut hi = 20.0_f64;
    for _ in 0..64 {
        let mid = 0.5 * (lo + hi);
        if aashto93_log10_w18(mid, z_r, s_0, delta_psi, mr_psi) < target {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    0.5 * (lo + hi)
}

fn build_pavement_subgrade(id: u32, req: &CreatePavementSubgradeRequest) -> Result<PavementSubgradeRecord, (StatusCode, String)> {
    let name = validate_name(&req.name, "name")?;
    let (z_r, s_0, delta_psi) = pavement_class_params(&req.pavement_class)?;
    let w18_0 = validate_range(req.initial_daily_esals, 50.0, 50_000.0, "initial_daily_esals")?;
    let growth_pct = validate_range(req.annual_growth_rate_pct, 0.0, 10.0, "annual_growth_rate_pct")?;
    let life_yr = validate_u32_range(req.design_life_years, 5, 50, "design_life_years")?;
    let cbr = validate_range(req.subgrade_cbr_pct, 2.0, 40.0, "subgrade_cbr_pct")?;
    let d1 = validate_range(req.hma_surface_in, 2.0, 14.0, "hma_surface_in")?;
    let d2 = validate_range(req.base_course_in, 4.0, 24.0, "base_course_in")?;
    let d3 = validate_range(req.subbase_in, 0.0, 30.0, "subbase_in")?;
    let m_drain = validate_range(req.drainage_coeff, 0.60, 1.35, "drainage_coeff")?;

    let growth_factor = if growth_pct > 1e-6 {
        let r = growth_pct / 100.0;
        ((1.0 + r).powi(life_yr as i32) - 1.0) / r
    } else {
        f64::from(life_yr)
    };
    let w18 = 365.0 * w18_0 * growth_factor;

    // NCHRP 1-37A / AASHTO MEPDG continuous subgrade resilient modulus (psi)
    let mr_psi = 2555.0 * cbr.powf(0.64);

    // Provided Structural Number: SN = a1*D1 + a2*D2*m2 + a3*D3*m3 (0.44, 0.14, 0.11)
    let sn_prov = 0.44 * d1 + 0.14 * d2 * m_drain + 0.11 * d3 * m_drain;
    let sn_req = solve_aashto93_sn_required(w18, z_r, s_0, delta_psi, mr_psi);
    let sn_util = sn_req / sn_prov;

    // AASHTO 1993 Table 3.1 minimum asphalt concrete thickness (in)
    let min_hma = if w18 > 7_000_000.0 {
        4.0
    } else if w18 > 2_000_000.0 {
        3.5
    } else if w18 > 500_000.0 {
        3.0
    } else {
        2.5
    };

    let compliant = sn_prov >= sn_req && d1 >= min_hma;

    Ok(PavementSubgradeRecord {
        id,
        name,
        pavement_class: req.pavement_class.clone(),
        initial_daily_esals: round2(w18_0),
        annual_growth_rate_pct: round2(growth_pct),
        design_life_years: life_yr,
        subgrade_cbr_pct: round2(cbr),
        hma_surface_in: round2(d1),
        base_course_in: round2(d2),
        subbase_in: round2(d3),
        drainage_coeff: round3(m_drain),
        design_esals_w18: round2(w18),
        subgrade_mr_psi: round2(mr_psi),
        sn_provided: round3(sn_prov),
        sn_required: round3(sn_req),
        sn_utilization_ratio: round4(sn_util),
        min_hma_surface_in: round2(min_hma),
        aashto_pavement_compliant: compliant,
        locked: req.locked,
    })
}

pub(crate) async fn api_list_pavements(State(state): State<StudioState>, headers: HeaderMap) -> Result<Json<Value>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let cat = state.catalog.read().map_err(|_| lock_err("catalog"))?;
    Ok(Json(json!({ "items": cat.pavement_subgrades })))
}

pub(crate) async fn api_create_pavement(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreatePavementSubgradeRequest>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let mut item = build_pavement_subgrade(0, &req)?;
    let mut hist = state.history.write().map_err(|_| lock_err("history"))?;
    let mut cat = state.catalog.write().map_err(|_| lock_err("catalog"))?;
    if cat.pavement_subgrades.len() >= MAX_PHASE94_ITEMS {
        return Err((StatusCode::BAD_REQUEST, format!("pavement cap ({MAX_PHASE94_ITEMS}) reached")));
    }
    let next_id = cat
        .pavement_subgrades
        .iter()
        .map(|x| x.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "pavement id overflow".to_string()))?;
    item.id = next_id;
    let before = cat.pavement_subgrades.clone();
    cat.pavement_subgrades.push(item.clone());
    let after = cat.pavement_subgrades.clone();
    hist.push_undo(StudioCommand::PavementSubgradesReplaced { before, after });
    Ok((StatusCode::CREATED, Json(json!({ "item": item }))))
}

pub(crate) async fn api_delete_pavement(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let (_, role) = require_studio_role_with_member_role(&state, &headers, Role::Editor)?;
    if id == 0 {
        return Err((StatusCode::BAD_REQUEST, "pavement id must be >= 1".to_string()));
    }
    let mut hist = state.history.write().map_err(|_| lock_err("history"))?;
    let mut cat = state.catalog.write().map_err(|_| lock_err("catalog"))?;
    let pos = cat
        .pavement_subgrades
        .iter()
        .position(|x| x.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("pavement {id} not found")))?;
    if cat.pavement_subgrades[pos].locked && role_rank(role) < role_rank(Role::Admin) {
        return Err((StatusCode::CONFLICT, format!("pavement {id} is locked")));
    }
    let before = cat.pavement_subgrades.clone();
    let removed = cat.pavement_subgrades.remove(pos);
    let after = cat.pavement_subgrades.clone();
    hist.push_undo(StudioCommand::PavementSubgradesReplaced { before, after });
    Ok(Json(json!({ "deleted": removed })))
}

// ============================================================================
// MCP Tool Handlers (HA #283, BG #284, PVM #285)
// ============================================================================

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct McpListArgs {
    action: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct McpDeleteArgs {
    action: String,
    id: u32,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct McpCreateHighwayAlignmentArgs {
    action: String,
    #[serde(flatten)]
    req: CreateHighwayAlignmentRequest,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct McpCreateBridgeGirderArgs {
    action: String,
    #[serde(flatten)]
    req: CreateBridgeGirderDeckRequest,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct McpCreatePavementArgs {
    action: String,
    #[serde(flatten)]
    req: CreatePavementSubgradeRequest,
}

fn extract_action(args: &Value) -> Result<&str, (StatusCode, String)> {
    args.get("action")
        .and_then(Value::as_str)
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "missing string 'action' (expected list, create, or delete)".to_string()))
}

pub(crate) fn mcp_manage_highway_alignment(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let action = extract_action(&args)?;
    match action {
        "list" => {
            check_mcp_role(role, Role::Viewer, "list highway alignments")?;
            let parsed: McpListArgs = serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            let _ = parsed.action.as_str();
            let cat = state.catalog.read().map_err(|_| lock_err("catalog"))?;
            Ok(json!({ "items": cat.highway_alignments }))
        }
        "create" => {
            check_mcp_role(role, Role::Editor, "create highway alignment")?;
            let parsed: McpCreateHighwayAlignmentArgs =
                serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            let _ = parsed.action.as_str();
            let mut item = build_highway_alignment(0, &parsed.req)?;
            let mut hist = state.history.write().map_err(|_| lock_err("history"))?;
            let mut cat = state.catalog.write().map_err(|_| lock_err("catalog"))?;
            if cat.highway_alignments.len() >= MAX_PHASE94_ITEMS {
                return Err((StatusCode::BAD_REQUEST, format!("highway alignment cap ({MAX_PHASE94_ITEMS}) reached")));
            }
            let next_id = cat
                .highway_alignments
                .iter()
                .map(|x| x.id)
                .max()
                .unwrap_or(0)
                .checked_add(1)
                .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "highway alignment id overflow".to_string()))?;
            item.id = next_id;
            let before = cat.highway_alignments.clone();
            cat.highway_alignments.push(item.clone());
            let after = cat.highway_alignments.clone();
            hist.push_undo(StudioCommand::HighwayAlignmentsReplaced { before, after });
            Ok(json!({ "item": item }))
        }
        "delete" => {
            check_mcp_role(role, Role::Editor, "delete highway alignment")?;
            let parsed: McpDeleteArgs = serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            let _ = parsed.action.as_str();
            if parsed.id == 0 {
                return Err((StatusCode::BAD_REQUEST, "highway alignment id must be >= 1".to_string()));
            }
            let mut hist = state.history.write().map_err(|_| lock_err("history"))?;
            let mut cat = state.catalog.write().map_err(|_| lock_err("catalog"))?;
            let pos = cat
                .highway_alignments
                .iter()
                .position(|x| x.id == parsed.id)
                .ok_or_else(|| (StatusCode::NOT_FOUND, format!("highway alignment {} not found", parsed.id)))?;
            if cat.highway_alignments[pos].locked && role_rank(role) < role_rank(Role::Admin) {
                return Err((StatusCode::CONFLICT, format!("highway alignment {} is locked", parsed.id)));
            }
            let before = cat.highway_alignments.clone();
            let removed = cat.highway_alignments.remove(pos);
            let after = cat.highway_alignments.clone();
            hist.push_undo(StudioCommand::HighwayAlignmentsReplaced { before, after });
            Ok(json!({ "deleted": removed }))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{other}'; expected list, create, or delete"))),
    }
}

pub(crate) fn mcp_manage_bridge_girder_deck(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let action = extract_action(&args)?;
    match action {
        "list" => {
            check_mcp_role(role, Role::Viewer, "list bridge girders")?;
            let parsed: McpListArgs = serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            let _ = parsed.action.as_str();
            let cat = state.catalog.read().map_err(|_| lock_err("catalog"))?;
            Ok(json!({ "items": cat.bridge_girder_decks }))
        }
        "create" => {
            check_mcp_role(role, Role::Editor, "create bridge girder")?;
            let parsed: McpCreateBridgeGirderArgs = serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            let _ = parsed.action.as_str();
            let mut item = build_bridge_girder_deck(0, &parsed.req)?;
            let mut hist = state.history.write().map_err(|_| lock_err("history"))?;
            let mut cat = state.catalog.write().map_err(|_| lock_err("catalog"))?;
            if cat.bridge_girder_decks.len() >= MAX_PHASE94_ITEMS {
                return Err((StatusCode::BAD_REQUEST, format!("bridge girder cap ({MAX_PHASE94_ITEMS}) reached")));
            }
            let next_id = cat
                .bridge_girder_decks
                .iter()
                .map(|x| x.id)
                .max()
                .unwrap_or(0)
                .checked_add(1)
                .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "bridge girder id overflow".to_string()))?;
            item.id = next_id;
            let before = cat.bridge_girder_decks.clone();
            cat.bridge_girder_decks.push(item.clone());
            let after = cat.bridge_girder_decks.clone();
            hist.push_undo(StudioCommand::BridgeGirderDecksReplaced { before, after });
            Ok(json!({ "item": item }))
        }
        "delete" => {
            check_mcp_role(role, Role::Editor, "delete bridge girder")?;
            let parsed: McpDeleteArgs = serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            let _ = parsed.action.as_str();
            if parsed.id == 0 {
                return Err((StatusCode::BAD_REQUEST, "bridge girder id must be >= 1".to_string()));
            }
            let mut hist = state.history.write().map_err(|_| lock_err("history"))?;
            let mut cat = state.catalog.write().map_err(|_| lock_err("catalog"))?;
            let pos = cat
                .bridge_girder_decks
                .iter()
                .position(|x| x.id == parsed.id)
                .ok_or_else(|| (StatusCode::NOT_FOUND, format!("bridge girder {} not found", parsed.id)))?;
            if cat.bridge_girder_decks[pos].locked && role_rank(role) < role_rank(Role::Admin) {
                return Err((StatusCode::CONFLICT, format!("bridge girder {} is locked", parsed.id)));
            }
            let before = cat.bridge_girder_decks.clone();
            let removed = cat.bridge_girder_decks.remove(pos);
            let after = cat.bridge_girder_decks.clone();
            hist.push_undo(StudioCommand::BridgeGirderDecksReplaced { before, after });
            Ok(json!({ "deleted": removed }))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{other}'; expected list, create, or delete"))),
    }
}

pub(crate) fn mcp_manage_pavement_subgrade(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let action = extract_action(&args)?;
    match action {
        "list" => {
            check_mcp_role(role, Role::Viewer, "list pavements")?;
            let parsed: McpListArgs = serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            let _ = parsed.action.as_str();
            let cat = state.catalog.read().map_err(|_| lock_err("catalog"))?;
            Ok(json!({ "items": cat.pavement_subgrades }))
        }
        "create" => {
            check_mcp_role(role, Role::Editor, "create pavement")?;
            let parsed: McpCreatePavementArgs = serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            let _ = parsed.action.as_str();
            let mut item = build_pavement_subgrade(0, &parsed.req)?;
            let mut hist = state.history.write().map_err(|_| lock_err("history"))?;
            let mut cat = state.catalog.write().map_err(|_| lock_err("catalog"))?;
            if cat.pavement_subgrades.len() >= MAX_PHASE94_ITEMS {
                return Err((StatusCode::BAD_REQUEST, format!("pavement cap ({MAX_PHASE94_ITEMS}) reached")));
            }
            let next_id = cat
                .pavement_subgrades
                .iter()
                .map(|x| x.id)
                .max()
                .unwrap_or(0)
                .checked_add(1)
                .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "pavement id overflow".to_string()))?;
            item.id = next_id;
            let before = cat.pavement_subgrades.clone();
            cat.pavement_subgrades.push(item.clone());
            let after = cat.pavement_subgrades.clone();
            hist.push_undo(StudioCommand::PavementSubgradesReplaced { before, after });
            Ok(json!({ "item": item }))
        }
        "delete" => {
            check_mcp_role(role, Role::Editor, "delete pavement")?;
            let parsed: McpDeleteArgs = serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            let _ = parsed.action.as_str();
            if parsed.id == 0 {
                return Err((StatusCode::BAD_REQUEST, "pavement id must be >= 1".to_string()));
            }
            let mut hist = state.history.write().map_err(|_| lock_err("history"))?;
            let mut cat = state.catalog.write().map_err(|_| lock_err("catalog"))?;
            let pos = cat
                .pavement_subgrades
                .iter()
                .position(|x| x.id == parsed.id)
                .ok_or_else(|| (StatusCode::NOT_FOUND, format!("pavement {} not found", parsed.id)))?;
            if cat.pavement_subgrades[pos].locked && role_rank(role) < role_rank(Role::Admin) {
                return Err((StatusCode::CONFLICT, format!("pavement {} is locked", parsed.id)));
            }
            let before = cat.pavement_subgrades.clone();
            let removed = cat.pavement_subgrades.remove(pos);
            let after = cat.pavement_subgrades.clone();
            hist.push_undo(StudioCommand::PavementSubgradesReplaced { before, after });
            Ok(json!({ "deleted": removed }))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{other}'; expected list, create, or delete"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn highway_alignment_crest_sag_tangent_spiral_and_grade_physics() {
        let req = CreateHighwayAlignmentRequest {
            name: "Freeway-Crest".into(),
            facility_class: "freeway_interstate".into(),
            design_speed_kmh: 110.0,
            curve_radius_m: 650.0,
            superelevation_pct: 6.0,
            side_friction_factor: 0.11,
            spiral_length_m: 100.0,
            grade_in_pct: 2.0,
            grade_out_pct: -2.0,
            vertical_curve_length_m: 400.0,
            perception_reaction_s: 2.5,
            deceleration_ms2: 3.4,
            locked: false,
        };
        let rec = build_highway_alignment(1, &req).expect("crest");
        assert_eq!(rec.vertical_curve_type, "crest");
        assert!((rec.min_curve_radius_m - 560.44).abs() < 0.05);
        assert!((rec.clothoid_parameter_a_m - 254.95).abs() < 0.05);
        assert!((rec.stopping_sight_distance_m - 222.32).abs() < 0.05);
        assert!((rec.k_provided - 100.0).abs() < 0.05);
        assert!((rec.k_min_required - 75.11).abs() < 0.05);
        assert!(rec.aashto_compliant);

        // Tangent vertical alignment + k_provided cap at 999.0
        let mut tang = req.clone();
        tang.grade_out_pct = 2.0;
        let trec = build_highway_alignment(2, &tang).expect("tangent");
        assert_eq!(trec.vertical_curve_type, "tangent");
        assert_eq!(trec.k_min_required, 0.0);
        assert_eq!(trec.k_provided, 400.0);
        assert!(trec.aashto_compliant);

        let mut long_tang = tang.clone();
        long_tang.vertical_curve_length_m = 1100.0;
        let ltrec = build_highway_alignment(3, &long_tang).expect("long tangent");
        assert_eq!(ltrec.k_provided, 999.0);

        // Large-radius spiral exemption (R >= 1500 m allows Ls = 0)
        let mut large_r = req.clone();
        large_r.curve_radius_m = 1600.0;
        large_r.spiral_length_m = 0.0;
        let lrec = build_highway_alignment(4, &large_r).expect("large radius");
        assert!(lrec.aashto_compliant);

        // Grade exceeds freeway max_grade_pct (4.0%) -> non-compliant
        let mut steep = req.clone();
        steep.grade_in_pct = 5.0;
        let srec = build_highway_alignment(5, &steep).expect("steep grade");
        assert!(!srec.aashto_compliant);

        // Interchange ramp enum variant
        let mut ramp = req;
        ramp.facility_class = "interchange_ramp".into();
        ramp.design_speed_kmh = 70.0;
        ramp.curve_radius_m = 250.0;
        ramp.superelevation_pct = 8.0;
        ramp.side_friction_factor = 0.14;
        ramp.spiral_length_m = 70.0;
        ramp.grade_in_pct = 4.0;
        ramp.grade_out_pct = -2.0;
        ramp.vertical_curve_length_m = 240.0;
        let rrec = build_highway_alignment(6, &ramp).expect("interchange_ramp");
        assert_eq!(rrec.facility_class, "interchange_ramp");
        assert!(rrec.aashto_compliant);
    }

    #[test]
    fn bridge_girder_hl93_envelope_superposition_and_types() {
        assert!((hl93_max_vehicle_moment_knm(30.0) - 2056.24).abs() < 0.05);
        assert!((hl93_max_vehicle_moment_knm(8.0) - 376.48).abs() < 0.05);

        let req = CreateBridgeGirderDeckRequest {
            name: "Type-VI".into(),
            girder_type: "prestressed_i_girder".into(),
            span_length_m: 30.0,
            girder_spacing_m: 2.6,
            dc_dead_load_kn_m: 35.0,
            dw_wearing_load_kn_m: 6.0,
            ll_distribution_factor: 0.72,
            nominal_moment_capacity_knm: 11000.0,
            composite_ei_knm2: 5_500_000.0,
            locked: false,
        };
        let rec = build_bridge_girder_deck(1, &req).expect("girder");
        assert!(rec.lrfd_compliant);
        assert!((rec.flexural_phi_mn_knm - 11000.0).abs() < 0.05);
        assert!((rec.flexural_dc_ratio - 0.9726).abs() < 0.0005);
        assert!((rec.live_deflection_mm - 29.86).abs() < 0.05);
        assert!((rec.allowable_deflection_mm - 37.50).abs() < 0.05);

        // Short span L = 8.0 m (tandem governs moment; only middle 145 kN axle on span for truck defl)
        let mut short_req = req.clone();
        short_req.span_length_m = 8.0;
        let srec = build_bridge_girder_deck(2, &short_req).expect("short span");
        assert!((srec.live_moment_ll_im_knm - 414.08).abs() < 0.05);
        assert!((srec.factored_moment_mu_knm - 1146.64).abs() < 0.05);
        assert!((srec.live_deflection_mm - 0.27).abs() < 0.05);
        assert!(srec.lrfd_compliant);

        // Steel plate girder enum variant (phi_f = 1.00, L/800)
        let mut steel_req = req;
        steel_req.girder_type = "steel_plate_girder".into();
        let sp = build_bridge_girder_deck(3, &steel_req).expect("steel_plate_girder");
        assert_eq!(sp.girder_type, "steel_plate_girder");
        assert!((sp.flexural_phi_mn_knm - 11000.0).abs() < 0.05);
        assert!(sp.lrfd_compliant);
    }

    #[test]
    fn pavement_aashto93_bisection_zero_growth_and_hma_tiers() {
        let w18 = 15_000_000.0_f64;
        let sn = solve_aashto93_sn_required(w18, -1.645, 0.45, 1.7, 10_000.0);
        let back = aashto93_log10_w18(sn, -1.645, 0.45, 1.7, 10_000.0);
        assert!((back - w18.log10()).abs() < 1e-6);

        // Zero growth rate branch + all Table 3.1 min_hma_surface_in tiers & remaining pavement classes
        let cases = [
            ("primary_arterial", 500.0, 20, 3.5),  // 3.65M ESALs -> 3.5 in
            ("urban_collector", 100.0, 20, 3.0),   // 730k ESALs -> 3.0 in
            ("local_industrial", 50.0, 10, 2.5),   // 182.5k ESALs -> 2.5 in
            ("interstate_heavy", 2000.0, 20, 4.0), // 14.6M ESALs -> 4.0 in
        ];
        for (pclass, daily, yrs, exp_min_hma) in cases {
            let req = CreatePavementSubgradeRequest {
                name: format!("Pvm-{pclass}"),
                pavement_class: pclass.into(),
                initial_daily_esals: daily,
                annual_growth_rate_pct: 0.0,
                design_life_years: yrs,
                subgrade_cbr_pct: 8.0,
                hma_surface_in: 6.0,
                base_course_in: 12.0,
                subbase_in: 12.0,
                drainage_coeff: 1.0,
                locked: false,
            };
            let rec = build_pavement_subgrade(1, &req).expect(pclass);
            assert!((rec.design_esals_w18 - daily * 365.0 * f64::from(yrs)).abs() < 1.0);
            assert!((rec.min_hma_surface_in - exp_min_hma).abs() < 1e-6, "pclass={pclass}");
        }
    }

    #[test]
    fn phase94_validation_control_chars_nan_inf_and_numeric_bounds() {
        // Name validation: control chars, empty, 120-char OK, 121-char rejected
        assert!(validate_name("", "name").is_err());
        assert!(validate_name("   ", "name").is_err());
        assert!(validate_name("Bad\nName", "name").is_err());
        assert!(validate_name("Bad\tName", "name").is_err());
        assert!(validate_name("Bad\0Name", "name").is_err());
        assert!(validate_name("Bad\x07Name", "name").is_err());
        assert!(validate_name(&"A".repeat(120), "name").is_ok());
        assert!(validate_name(&"A".repeat(121), "name").is_err());

        // Range validation: NaN, +Inf, -Inf, exact boundaries, low/high violations
        assert!(validate_range(f64::NAN, 0.0, 10.0, "x").is_err());
        assert!(validate_range(f64::INFINITY, 0.0, 10.0, "x").is_err());
        assert!(validate_range(f64::NEG_INFINITY, 0.0, 10.0, "x").is_err());
        assert!(validate_range(0.0, 0.0, 10.0, "x").is_ok());
        assert!(validate_range(10.0, 0.0, 10.0, "x").is_ok());
        assert!(validate_range(-0.001, 0.0, 10.0, "x").is_err());
        assert!(validate_range(10.001, 0.0, 10.0, "x").is_err());
    }
}
