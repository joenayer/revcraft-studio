//! Phase 52 (#165–#168, 168 MCP tools):
//! - #165 `revcraft_audit_structural_foundation_geotech` (`POST /api/studio/structural/foundation-geotech-audit`)
//! - #166 `revcraft_audit_fire_life_safety_egress` (`POST /api/studio/code/fire-life-safety-audit`)
//! - #167 `revcraft_audit_plumbing_sanitary_storm` (`POST /api/studio/mep/plumbing-sanitary-storm-audit`)
//! - #168 `revcraft_audit_lighting_photometric_ashrae` (`POST /api/studio/sustainability/lighting-photometric-audit`)

use std::f64::consts::PI;

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use revcraft_cloud_workshare::Role;
use serde::{Deserialize, Serialize};

use crate::{StudioState, require_studio_role};

fn json_no_store(status: StatusCode, body: serde_json::Value) -> Response {
    let mut resp = (status, Json(body)).into_response();
    resp.headers_mut().insert(axum::http::header::CACHE_CONTROL, axum::http::HeaderValue::from_static("no-store"));
    resp
}

const MAX_NAME_CHARS: usize = 128;
const MAX_ID_CHARS: usize = 64;
const MAX_BARRIERS: usize = 128;

fn round3(v: f64) -> f64 {
    (v * 1_000.0).round() / 1_000.0
}

fn round4(v: f64) -> f64 {
    (v * 10_000.0).round() / 10_000.0
}

fn check_non_empty_str(field: &str, s: &str, max_chars: usize) -> Result<String, String> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Err(format!("{field} must not be empty"));
    }
    if trimmed.chars().count() > max_chars {
        return Err(format!("{field} exceeds {max_chars} chars"));
    }
    if trimmed.contains(['\r', '\n', '\0']) {
        return Err(format!("{field} must not contain control characters"));
    }
    Ok(trimmed.to_string())
}

fn check_finite_range(field: &str, v: f64, lo: f64, hi: f64) -> Result<f64, String> {
    if !v.is_finite() || v < lo || v > hi {
        return Err(format!("{field} must be finite within [{lo}, {hi}]"));
    }
    Ok(v)
}

fn check_finite_gt(field: &str, v: f64, lo: f64, hi: f64) -> Result<f64, String> {
    if !v.is_finite() || v <= lo || v > hi {
        return Err(format!("{field} must be finite within ({lo}, {hi}]"));
    }
    Ok(v)
}

// ============================================================================
// #165 Structural Foundation Geotech, ACI 318-19 Punching/One-Way Shear & Pile Cap Auditor
// ============================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpreadFootingInput {
    pub length_m: f64,
    pub width_m: f64,
    pub thickness_m: f64,
    pub cover_m: f64,
    pub col_x_m: f64,
    pub col_y_m: f64,
    pub fc_mpa: f64,
    pub service_axial_kn: f64,
    pub service_moment_x_knm: f64,
    pub service_shear_kn: f64,
    pub factored_axial_kn: f64,
    pub allowable_bearing_kpa: f64,
    pub friction_coeff: f64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PileCapInput {
    pub pile_diameter_m: f64,
    pub pile_spacing_m: f64,
    pub rows: u32,
    pub cols: u32,
    pub pile_capacity_kn: f64,
    pub axial_load_kn: f64,
    pub moment_x_knm: f64,
    pub moment_y_knm: f64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FoundationGeotechAuditRequest {
    pub foundation_name: String,
    #[serde(default)]
    pub spread_footing: Option<SpreadFootingInput>,
    #[serde(default)]
    pub pile_cap: Option<PileCapInput>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SpreadFootingOutput {
    pub pass: bool,
    pub effective_depth_m: f64,
    pub eccentricity_m: f64,
    pub kern_ok: bool,
    pub q_max_kpa: f64,
    pub q_min_kpa: f64,
    pub fs_overturning: f64,
    pub fs_sliding: f64,
    pub punching_shear_ratio: f64,
    pub one_way_shear_ratio: f64,
    pub violations: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PileCapOutput {
    pub pass: bool,
    pub pile_count: u32,
    pub spacing_ratio: f64,
    pub converse_labarre_efficiency: f64,
    pub effective_pile_capacity_kn: f64,
    pub max_pile_reaction_kn: f64,
    pub min_pile_reaction_kn: f64,
    pub violations: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FoundationGeotechAuditResponse {
    pub foundation_name: String,
    pub overall_pass: bool,
    pub spread_footing_result: Option<SpreadFootingOutput>,
    pub pile_cap_result: Option<PileCapOutput>,
    pub markdown_summary: String,
}

pub fn compute_foundation_geotech_audit(req: &FoundationGeotechAuditRequest) -> Result<FoundationGeotechAuditResponse, String> {
    let foundation_name = check_non_empty_str("foundation_name", &req.foundation_name, MAX_NAME_CHARS)?;
    if req.spread_footing.is_none() && req.pile_cap.is_none() {
        return Err("at least one of spread_footing or pile_cap must be provided".to_string());
    }

    let mut overall_pass = true;

    let spread_footing_result = if let Some(sf) = &req.spread_footing {
        let l = check_finite_gt("spread_footing.length_m", sf.length_m, 0.3, 50.0)?;
        let b = check_finite_gt("spread_footing.width_m", sf.width_m, 0.3, 50.0)?;
        let h = check_finite_gt("spread_footing.thickness_m", sf.thickness_m, 0.15, 5.0)?;
        let cov = check_finite_range("spread_footing.cover_m", sf.cover_m, 0.025, 0.25)?;
        let d = h - cov;
        if d <= 0.05 {
            return Err("spread_footing effective depth (thickness_m - cover_m) must be > 0.05m".to_string());
        }
        let cx = check_finite_gt("spread_footing.col_x_m", sf.col_x_m, 0.1, l)?;
        let cy = check_finite_gt("spread_footing.col_y_m", sf.col_y_m, 0.1, b)?;
        let fc = check_finite_range("spread_footing.fc_mpa", sf.fc_mpa, 17.0, 100.0)?;
        let ps = check_finite_gt("spread_footing.service_axial_kn", sf.service_axial_kn, 0.0, 1_000_000.0)?;
        let mx = check_finite_range("spread_footing.service_moment_x_knm", sf.service_moment_x_knm, -1_000_000.0, 1_000_000.0)?;
        let vs = check_finite_range("spread_footing.service_shear_kn", sf.service_shear_kn, 0.0, 1_000_000.0)?;
        let pu = check_finite_gt("spread_footing.factored_axial_kn", sf.factored_axial_kn, 0.0, 2_000_000.0)?;
        let q_all = check_finite_gt("spread_footing.allowable_bearing_kpa", sf.allowable_bearing_kpa, 10.0, 5_000.0)?;
        let mu = check_finite_gt("spread_footing.friction_coeff", sf.friction_coeff, 0.05, 1.5)?;

        let mut violations = Vec::new();
        let area = l * b;
        let ecc = mx.abs() / ps;
        let kern_ok = ecc <= l / 6.0;
        let (q_max, q_min) = if kern_ok {
            let avg = ps / area;
            (avg * (1.0 + 6.0 * ecc / l), avg * (1.0 - 6.0 * ecc / l))
        } else if ecc < l / 2.0 {
            let eff_len = 3.0 * (l / 2.0 - ecc);
            (2.0 * ps / (b * eff_len), 0.0)
        } else {
            violations.push(format!("Eccentricity {ecc:.3}m >= L/2 ({:.3}m): footing unstable", l / 2.0));
            (q_all * 10.0, 0.0)
        };
        if !kern_ok {
            violations.push(format!("Eccentricity {ecc:.3}m exceeds middle-third kern L/6 ({:.3}m)", l / 6.0));
        }
        if q_max > q_all {
            violations.push(format!("Max soil bearing {q_max:.2} kPa exceeds allowable {q_all:.2} kPa"));
        }

        let fs_ot = if mx.abs() > 1e-6 { (ps * (l / 2.0)) / mx.abs() } else { 999.0 };
        if fs_ot < 2.0 {
            violations.push(format!("Overturning FS {fs_ot:.2} < 2.00"));
        }
        let fs_sl = if vs > 1e-6 { (mu * ps) / vs } else { 999.0 };
        if fs_sl < 1.5 {
            violations.push(format!("Sliding FS {fs_sl:.2} < 1.50"));
        }

        // ACI 318-19 §22.6.5.2 two-way punching shear at d/2 critical perimeter with size-effect factor lambda_s
        let qu = pu / area;
        let bo = 2.0 * (cx + d) + 2.0 * (cy + d);
        let a_punch = ((cx + d) * (cy + d)).min(area);
        let vu_punch = (pu - qu * a_punch).max(0.0);
        let beta = cx.max(cy) / cx.min(cy);
        let alpha_s = 40.0_f64; // interior column
        let vc_coeff = 0.33_f64.min(0.17 * (1.0 + 2.0 / beta)).min(0.083 * (2.0 + alpha_s * d / bo));
        let lambda_s = (2.0 / (1.0 + 0.004 * d * 1_000.0)).sqrt().min(1.0);
        let phi_vc_punch = 0.75 * lambda_s * vc_coeff * fc.sqrt() * bo * d * 1_000.0;
        let punch_ratio = if phi_vc_punch > 1e-6 { vu_punch / phi_vc_punch } else { 999.0 };
        if punch_ratio > 1.0 {
            violations.push(format!("ACI 318-19 punching shear ratio {punch_ratio:.3} > 1.000"));
        }

        // ACI 318-19 §22.5.5.1 one-way beam shear at d from column face with size-effect factor lambda_s
        let x_crit = ((l - cx) / 2.0 - d).max(0.0);
        let vu_1way = qu * b * x_crit;
        let phi_vc_1way = 0.75 * lambda_s * 0.17 * fc.sqrt() * b * d * 1_000.0;
        let one_way_ratio = if phi_vc_1way > 1e-6 { vu_1way / phi_vc_1way } else { 999.0 };
        if one_way_ratio > 1.0 {
            violations.push(format!("ACI 318-19 one-way shear ratio {one_way_ratio:.3} > 1.000"));
        }

        let pass = violations.is_empty();
        if !pass {
            overall_pass = false;
        }
        Some(SpreadFootingOutput {
            pass,
            effective_depth_m: round4(d),
            eccentricity_m: round4(ecc),
            kern_ok,
            q_max_kpa: round3(q_max),
            q_min_kpa: round3(q_min),
            fs_overturning: round3(fs_ot),
            fs_sliding: round3(fs_sl),
            punching_shear_ratio: round4(punch_ratio),
            one_way_shear_ratio: round4(one_way_ratio),
            violations,
        })
    } else {
        None
    };

    let pile_cap_result = if let Some(pc) = &req.pile_cap {
        let dia = check_finite_gt("pile_cap.pile_diameter_m", pc.pile_diameter_m, 0.15, 3.0)?;
        let sp = check_finite_gt("pile_cap.pile_spacing_m", pc.pile_spacing_m, 0.3, 20.0)?;
        if !(1..=20).contains(&pc.rows) || !(1..=20).contains(&pc.cols) {
            return Err("pile_cap.rows and pile_cap.cols must be in 1..=20".to_string());
        }
        let q_pile = check_finite_gt("pile_cap.pile_capacity_kn", pc.pile_capacity_kn, 10.0, 50_000.0)?;
        let p_ax = check_finite_gt("pile_cap.axial_load_kn", pc.axial_load_kn, 0.0, 1_000_000.0)?;
        let mx = check_finite_range("pile_cap.moment_x_knm", pc.moment_x_knm, -1_000_000.0, 1_000_000.0)?;
        let my = check_finite_range("pile_cap.moment_y_knm", pc.moment_y_knm, -1_000_000.0, 1_000_000.0)?;

        let mut violations = Vec::new();
        let m = f64::from(pc.rows);
        let n = f64::from(pc.cols);
        let pile_count = pc.rows.checked_mul(pc.cols).ok_or_else(|| "pile_count overflow".to_string())?;
        let spacing_ratio = sp / dia;
        if spacing_ratio < 2.5 {
            violations.push(format!("Pile spacing ratio s/D = {spacing_ratio:.2} < 2.50 minimum"));
        }

        // Converse-Labarre group efficiency
        let theta_deg = (dia / sp).atan().to_degrees();
        let eff = (1.0 - (theta_deg / 90.0) * (((n - 1.0) * m + (m - 1.0) * n) / (m * n))).clamp(0.1, 1.0);
        let eff_cap = eff * q_pile;

        // Symmetric pile coordinates centered on cap centroid
        let mut sum_x2 = 0.0_f64;
        let mut sum_y2 = 0.0_f64;
        let mut x_max = 0.0_f64;
        let mut y_max = 0.0_f64;
        for r in 0..pc.rows {
            let y = (f64::from(r) - (m - 1.0) / 2.0) * sp;
            y_max = y_max.max(y.abs());
            for c in 0..pc.cols {
                let x = (f64::from(c) - (n - 1.0) / 2.0) * sp;
                x_max = x_max.max(x.abs());
                sum_x2 += x * x;
                sum_y2 += y * y;
            }
        }

        let avg_p = p_ax / f64::from(pile_count);
        let dm_y = if sum_y2 > 1e-9 { mx.abs() * y_max / sum_y2 } else { 0.0 };
        let dm_x = if sum_x2 > 1e-9 { my.abs() * x_max / sum_x2 } else { 0.0 };
        if sum_y2 <= 1e-9 && mx.abs() > 1e-6 {
            violations.push("Single-row pile cap cannot resist out-of-plane moment_x_knm".to_string());
        }
        if sum_x2 <= 1e-9 && my.abs() > 1e-6 {
            violations.push("Single-column pile cap cannot resist out-of-plane moment_y_knm".to_string());
        }
        let max_p = avg_p + dm_x + dm_y;
        let min_p = avg_p - dm_x - dm_y;
        if max_p > eff_cap {
            violations.push(format!("Max pile reaction {max_p:.2} kN exceeds group-adjusted capacity {eff_cap:.2} kN"));
        }
        if min_p < 0.0 {
            violations.push(format!("Minimum pile reaction {min_p:.2} kN indicates tension uplift"));
        }

        let pass = violations.is_empty();
        if !pass {
            overall_pass = false;
        }
        Some(PileCapOutput {
            pass,
            pile_count,
            spacing_ratio: round3(spacing_ratio),
            converse_labarre_efficiency: round4(eff),
            effective_pile_capacity_kn: round3(eff_cap),
            max_pile_reaction_kn: round3(max_p),
            min_pile_reaction_kn: round3(min_p),
            violations,
        })
    } else {
        None
    };

    let md = format!("### Structural Foundation & Geotech Audit — {foundation_name}\n- Overall pass: `{overall_pass}`");
    Ok(FoundationGeotechAuditResponse { foundation_name, overall_pass, spread_footing_result, pile_cap_result, markdown_summary: md })
}

pub async fn api_foundation_geotech_audit(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(raw): Json<serde_json::Value>,
) -> Response {
    if let Err((status, msg)) = require_studio_role(&state, &headers, Role::Viewer) {
        return json_no_store(status, serde_json::json!({ "error": msg }));
    }
    let req: FoundationGeotechAuditRequest = match serde_json::from_value(raw) {
        Ok(r) => r,
        Err(e) => return json_no_store(StatusCode::BAD_REQUEST, serde_json::json!({ "error": format!("invalid request: {e}") })),
    };
    match tokio::task::spawn_blocking(move || compute_foundation_geotech_audit(&req)).await {
        Ok(Ok(resp)) => json_no_store(StatusCode::OK, serde_json::to_value(&resp).unwrap_or_default()),
        Ok(Err(msg)) => json_no_store(StatusCode::BAD_REQUEST, serde_json::json!({ "error": msg })),
        Err(_) => json_no_store(StatusCode::INTERNAL_SERVER_ERROR, serde_json::json!({ "error": "foundation audit task panicked" })),
    }
}

// ============================================================================
// #166 IBC 2024 Chapter 10 Fire & Life-Safety Egress Auditor
// ============================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EgressFloorInput {
    pub occupancy: String,
    pub floor_area_m2: f64,
    pub sprinklered: bool,
    pub exit_count: u32,
    pub stair_clear_width_mm: f64,
    pub door_clear_width_mm: f64,
    pub floor_diagonal_m: f64,
    pub exit_separation_m: f64,
    pub max_travel_distance_m: f64,
    pub common_path_m: f64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FireBarrierInput {
    pub barrier_id: String,
    pub wall_rating_hr: f64,
    pub opening_rating_hr: f64,
    pub opening_kind: String, // "door" | "window" | "damper"
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FireLifeSafetyAuditRequest {
    pub floor_name: String,
    #[serde(default)]
    pub egress_floor: Option<EgressFloorInput>,
    #[serde(default)]
    pub fire_barriers: Option<Vec<FireBarrierInput>>,
}

#[derive(Debug, Clone, Serialize)]
pub struct EgressFloorOutput {
    pub compliant: bool,
    pub occupant_load: u64,
    pub min_exits_required: u32,
    pub required_stair_width_mm: f64,
    pub required_door_width_mm: f64,
    pub min_exit_separation_m: f64,
    pub max_allowed_travel_m: f64,
    pub max_allowed_common_path_m: f64,
    pub violations: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FireBarriersOutput {
    pub compliant: bool,
    pub checked_count: usize,
    pub violations: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FireLifeSafetyAuditResponse {
    pub floor_name: String,
    pub overall_compliant: bool,
    pub egress_result: Option<EgressFloorOutput>,
    pub fire_barriers_result: Option<FireBarriersOutput>,
    pub markdown_summary: String,
}

pub fn compute_fire_life_safety_audit(req: &FireLifeSafetyAuditRequest) -> Result<FireLifeSafetyAuditResponse, String> {
    let floor_name = check_non_empty_str("floor_name", &req.floor_name, MAX_NAME_CHARS)?;
    if req.egress_floor.is_none() && req.fire_barriers.is_none() {
        return Err("at least one of egress_floor or fire_barriers must be provided".to_string());
    }

    let mut overall_compliant = true;

    let egress_result = if let Some(ef) = &req.egress_floor {
        let occ = ef.occupancy.trim().to_ascii_lowercase();
        let (olf_m2, travel_ns, travel_sp, cp_ns, cp_sp) = match occ.as_str() {
            "business" => (13.94, 61.0, 91.4, 22.9, 30.5),
            "assembly_unconcentrated" => (1.39, 61.0, 76.2, 22.9, 22.9),
            "assembly_concentrated" => (0.65, 61.0, 76.2, 22.9, 22.9),
            "mercantile" => (5.57, 61.0, 76.2, 22.9, 22.9),
            "residential" => (18.58, 61.0, 76.2, 22.9, 38.1),
            "educational" => (1.86, 61.0, 76.2, 22.9, 22.9),
            "storage" => (27.87, 61.0, 76.2, 22.9, 30.5),
            "industrial" => (9.29, 61.0, 76.2, 22.9, 30.5),
            _ => {
                return Err(
                    "egress_floor.occupancy must be business, assembly_unconcentrated, assembly_concentrated, mercantile, residential, educational, storage, or industrial"
                        .to_string(),
                );
            }
        };
        let area = check_finite_gt("egress_floor.floor_area_m2", ef.floor_area_m2, 1.0, 500_000.0)?;
        if !(1..=64).contains(&ef.exit_count) {
            return Err("egress_floor.exit_count must be in 1..=64".to_string());
        }
        let stair_w = check_finite_gt("egress_floor.stair_clear_width_mm", ef.stair_clear_width_mm, 200.0, 20_000.0)?;
        let door_w = check_finite_gt("egress_floor.door_clear_width_mm", ef.door_clear_width_mm, 200.0, 20_000.0)?;
        let diag = check_finite_gt("egress_floor.floor_diagonal_m", ef.floor_diagonal_m, 1.0, 5_000.0)?;
        let sep = check_finite_range("egress_floor.exit_separation_m", ef.exit_separation_m, 0.0, 5_000.0)?;
        let trav = check_finite_range("egress_floor.max_travel_distance_m", ef.max_travel_distance_m, 0.0, 5_000.0)?;
        let cp = check_finite_range("egress_floor.common_path_m", ef.common_path_m, 0.0, 5_000.0)?;

        let mut violations = Vec::new();
        let ol = (area / olf_m2).ceil() as u64;
        // IBC 2024 Table 1006.2.1 occupancy-aware single-exit limits
        let min_exits = if ol >= 1001 {
            4u32
        } else if ol >= 501 {
            3u32
        } else if (occ == "residential" && ol >= 11) || (occ == "educational" && ol >= 30) || ol >= 50 {
            2u32
        } else {
            1u32
        };
        if ef.exit_count < min_exits {
            violations.push(format!("Exit count {} < IBC required {min_exits} for occupant load {ol}", ef.exit_count));
        }

        // IBC 2024 §1005.3.1 / §1005.3.2 egress width factors (no sprinkler reduction)
        let stair_factor = 7.6_f64;
        let door_factor = 5.1_f64;
        let req_stair = (ol as f64) * stair_factor;
        let req_door = (ol as f64) * door_factor;
        let prov_stair = f64::from(ef.exit_count) * stair_w;
        let prov_door = f64::from(ef.exit_count) * door_w;

        if prov_stair < req_stair {
            violations.push(format!("Total stair width {prov_stair:.1}mm < required {req_stair:.1}mm"));
        }
        let min_single_stair = if ol >= 50 { 1118.0 } else { 914.0 };
        if stair_w < min_single_stair {
            violations.push(format!("Single stair clear width {stair_w:.1}mm < {min_single_stair:.0}mm IBC minimum"));
        }
        if prov_door < req_door {
            violations.push(format!("Total door width {prov_door:.1}mm < required {req_door:.1}mm"));
        }
        if door_w < 815.0 {
            violations.push(format!("Door clear width {door_w:.1}mm < 815mm (32 in) ADA/IBC minimum"));
        }

        let min_sep = if min_exits >= 2 { diag * if ef.sprinklered { 1.0 / 3.0 } else { 0.5 } } else { 0.0 };
        if min_exits >= 2 && sep < min_sep {
            violations.push(format!("Exit separation {sep:.2}m < required {min_sep:.2}m"));
        }

        let max_trav = if ef.sprinklered { travel_sp } else { travel_ns };
        if trav > max_trav {
            violations.push(format!("Travel distance {trav:.2}m exceeds IBC limit {max_trav:.2}m"));
        }
        let max_cp = if ef.sprinklered { cp_sp } else { cp_ns };
        if cp > max_cp {
            violations.push(format!("Common path {cp:.2}m exceeds IBC limit {max_cp:.2}m"));
        }

        let compliant = violations.is_empty();
        if !compliant {
            overall_compliant = false;
        }
        Some(EgressFloorOutput {
            compliant,
            occupant_load: ol,
            min_exits_required: min_exits,
            required_stair_width_mm: round3(req_stair),
            required_door_width_mm: round3(req_door),
            min_exit_separation_m: round3(min_sep),
            max_allowed_travel_m: max_trav,
            max_allowed_common_path_m: max_cp,
            violations,
        })
    } else {
        None
    };

    let fire_barriers_result = if let Some(barriers) = &req.fire_barriers {
        if barriers.is_empty() || barriers.len() > MAX_BARRIERS {
            return Err(format!("fire_barriers must have 1..={MAX_BARRIERS} items"));
        }
        let mut violations = Vec::new();
        for (idx, fb) in barriers.iter().enumerate() {
            let bid = check_non_empty_str(&format!("fire_barriers[{idx}].barrier_id"), &fb.barrier_id, MAX_ID_CHARS)?;
            let wall_hr = check_finite_range(&format!("fire_barriers[{idx}].wall_rating_hr"), fb.wall_rating_hr, 0.5, 4.0)?;
            let open_hr = check_finite_range(&format!("fire_barriers[{idx}].opening_rating_hr"), fb.opening_rating_hr, 0.0, 4.0)?;
            let kind = fb.opening_kind.trim().to_ascii_lowercase();
            if !matches!(kind.as_str(), "door" | "window" | "damper") {
                return Err(format!("fire_barriers[{idx}].opening_kind must be door, window, or damper"));
            }
            let min_open_hr = if kind == "damper" {
                // IBC 2024 Table 717.3.2.1 fire damper minimum rating (1.5h for 1h–2h walls, 3.0h for >=3h walls)
                if wall_hr >= 3.0 {
                    3.0
                } else if wall_hr >= 1.0 {
                    1.5
                } else {
                    0.33
                }
            } else if wall_hr >= 3.0 {
                3.0
            } else if wall_hr >= 2.0 {
                1.5
            } else if wall_hr >= 1.0 {
                0.75
            } else {
                0.33
            };
            if open_hr + 1e-6 < min_open_hr {
                violations.push(format!(
                    "Barrier '{bid}' ({wall_hr:.2}h wall) {kind} rating {open_hr:.2}h < IBC Table 716.1(2) minimum {min_open_hr:.2}h"
                ));
            }
        }
        let compliant = violations.is_empty();
        if !compliant {
            overall_compliant = false;
        }
        Some(FireBarriersOutput { compliant, checked_count: barriers.len(), violations })
    } else {
        None
    };

    let md = format!("### IBC 2024 Fire & Life-Safety Egress Audit — {floor_name}\n- Overall compliant: `{overall_compliant}`");
    Ok(FireLifeSafetyAuditResponse { floor_name, overall_compliant, egress_result, fire_barriers_result, markdown_summary: md })
}

pub async fn api_fire_life_safety_audit(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(raw): Json<serde_json::Value>,
) -> Response {
    if let Err((status, msg)) = require_studio_role(&state, &headers, Role::Viewer) {
        return json_no_store(status, serde_json::json!({ "error": msg }));
    }
    let req: FireLifeSafetyAuditRequest = match serde_json::from_value(raw) {
        Ok(r) => r,
        Err(e) => return json_no_store(StatusCode::BAD_REQUEST, serde_json::json!({ "error": format!("invalid request: {e}") })),
    };
    match tokio::task::spawn_blocking(move || compute_fire_life_safety_audit(&req)).await {
        Ok(Ok(resp)) => json_no_store(StatusCode::OK, serde_json::to_value(&resp).unwrap_or_default()),
        Ok(Err(msg)) => json_no_store(StatusCode::BAD_REQUEST, serde_json::json!({ "error": msg })),
        Err(_) => json_no_store(StatusCode::INTERNAL_SERVER_ERROR, serde_json::json!({ "error": "fire/egress audit task panicked" })),
    }
}

// ============================================================================
// #167 IPC 2024 Plumbing Domestic Water, Sanitary DWV & Storm Drainage Auditor
// ============================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DomesticWaterInput {
    pub total_wsfu: f64,
    pub flush_valve_predominant: bool,
    pub hot_water: bool,
    pub pipe_diameter_mm: f64,
    pub supply_pressure_kpa: f64,
    pub static_elevation_m: f64,
    pub friction_loss_kpa: f64,
    pub min_fixture_pressure_kpa: f64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SanitaryDwvInput {
    pub pipe_diameter_mm: f64,
    pub slope_pct: f64,
    pub manning_n: f64,
    pub total_dfu: f64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StormDrainInput {
    pub roof_area_m2: f64,
    pub rainfall_mm_hr: f64,
    pub runoff_coeff: f64,
    pub leader_diameter_mm: f64,
    pub leader_count: u32,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlumbingSanitaryStormAuditRequest {
    pub system_name: String,
    #[serde(default)]
    pub domestic_water: Option<DomesticWaterInput>,
    #[serde(default)]
    pub sanitary_dwv: Option<SanitaryDwvInput>,
    #[serde(default)]
    pub storm_drain: Option<StormDrainInput>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DomesticWaterOutput {
    pub compliant: bool,
    pub peak_demand_l_s: f64,
    pub velocity_m_s: f64,
    pub max_velocity_m_s: f64,
    pub residual_pressure_kpa: f64,
    pub violations: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SanitaryDwvOutput {
    pub compliant: bool,
    pub velocity_m_s: f64,
    pub full_flow_l_s: f64,
    pub min_slope_pct: f64,
    pub max_dfu_capacity: f64,
    pub violations: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct StormDrainOutput {
    pub compliant: bool,
    pub peak_runoff_l_s: f64,
    pub total_leader_capacity_l_s: f64,
    pub utilization_pct: f64,
    pub violations: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PlumbingSanitaryStormAuditResponse {
    pub system_name: String,
    pub overall_compliant: bool,
    pub domestic_water_result: Option<DomesticWaterOutput>,
    pub sanitary_dwv_result: Option<SanitaryDwvOutput>,
    pub storm_drain_result: Option<StormDrainOutput>,
    pub markdown_summary: String,
}

pub fn compute_plumbing_sanitary_storm_audit(
    req: &PlumbingSanitaryStormAuditRequest,
) -> Result<PlumbingSanitaryStormAuditResponse, String> {
    let system_name = check_non_empty_str("system_name", &req.system_name, MAX_NAME_CHARS)?;
    if req.domestic_water.is_none() && req.sanitary_dwv.is_none() && req.storm_drain.is_none() {
        return Err("at least one of domestic_water, sanitary_dwv, or storm_drain must be provided".to_string());
    }

    let mut overall_compliant = true;

    let domestic_water_result = if let Some(dw) = &req.domestic_water {
        let wsfu = check_finite_gt("domestic_water.total_wsfu", dw.total_wsfu, 0.0, 100_000.0)?;
        let dia_mm = check_finite_gt("domestic_water.pipe_diameter_mm", dw.pipe_diameter_mm, 10.0, 600.0)?;
        let p_sup = check_finite_gt("domestic_water.supply_pressure_kpa", dw.supply_pressure_kpa, 10.0, 2_000.0)?;
        let elev = check_finite_range("domestic_water.static_elevation_m", dw.static_elevation_m, -50.0, 500.0)?;
        let p_fric = check_finite_range("domestic_water.friction_loss_kpa", dw.friction_loss_kpa, 0.0, 2_000.0)?;
        let p_min = check_finite_range("domestic_water.min_fixture_pressure_kpa", dw.min_fixture_pressure_kpa, 20.0, 600.0)?;

        let mut violations = Vec::new();
        let q_gpm = if dw.flush_valve_predominant { 12.0 + 3.8 * wsfu.powf(0.68) } else { 2.5 + 2.6 * wsfu.powf(0.68) };
        let q_ls = q_gpm * 0.063_090_2;
        let q_m3s = q_ls / 1_000.0;
        let d_m = dia_mm / 1_000.0;
        let area = PI * d_m * d_m / 4.0;
        let vel = q_m3s / area;
        let max_vel = if dw.hot_water { 1.5 } else { 2.4 };
        if vel > max_vel {
            violations.push(format!("Domestic water velocity {vel:.2} m/s exceeds {max_vel:.1} m/s cap"));
        }
        let p_res = p_sup - 9.81 * elev - p_fric;
        if p_res < p_min {
            violations.push(format!("Residual fixture pressure {p_res:.1} kPa < minimum {p_min:.1} kPa"));
        }

        let compliant = violations.is_empty();
        if !compliant {
            overall_compliant = false;
        }
        Some(DomesticWaterOutput {
            compliant,
            peak_demand_l_s: round3(q_ls),
            velocity_m_s: round3(vel),
            max_velocity_m_s: max_vel,
            residual_pressure_kpa: round3(p_res),
            violations,
        })
    } else {
        None
    };

    let sanitary_dwv_result = if let Some(sd) = &req.sanitary_dwv {
        let dia_mm = check_finite_gt("sanitary_dwv.pipe_diameter_mm", sd.pipe_diameter_mm, 32.0, 1_200.0)?;
        let slope_pct = check_finite_gt("sanitary_dwv.slope_pct", sd.slope_pct, 0.0, 25.0)?;
        let n = check_finite_range("sanitary_dwv.manning_n", sd.manning_n, 0.008, 0.030)?;
        let dfu = check_finite_gt("sanitary_dwv.total_dfu", sd.total_dfu, 0.0, 50_000.0)?;

        let mut violations = Vec::new();
        let d_m = dia_mm / 1_000.0;
        let rh = d_m / 4.0; // full or half-full circular pipe hydraulic radius
        let s = slope_pct / 100.0;
        let vel = (1.0 / n) * rh.powf(2.0 / 3.0) * s.sqrt();
        let full_flow_ls = vel * (PI * d_m * d_m / 4.0) * 1_000.0;

        let min_slope = if dia_mm <= 65.0 {
            2.0
        } else if dia_mm <= 150.0 {
            1.0
        } else {
            0.5
        };
        if slope_pct < min_slope {
            violations.push(format!("Sanitary slope {slope_pct:.2}% < IPC Table 704.1 minimum {min_slope:.1}%"));
        }
        if vel < 0.6 {
            violations.push(format!("Sanitary velocity {vel:.2} m/s < 0.60 m/s self-scouring minimum"));
        }
        if vel > 3.0 {
            violations.push(format!("Sanitary velocity {vel:.2} m/s > 3.00 m/s maximum"));
        }

        // IPC 2024 Table 710.1(1) slope-aware horizontal building drain DFU capacity
        let max_dfu = if dia_mm < 75.0 {
            20.0
        } else if dia_mm < 100.0 {
            42.0
        } else if dia_mm < 150.0 {
            if slope_pct >= 2.0 { 216.0 } else { 180.0 }
        } else if dia_mm < 200.0 {
            if slope_pct >= 2.0 { 840.0 } else { 700.0 }
        } else if slope_pct >= 2.0 {
            1_920.0
        } else {
            1_600.0
        };
        if dfu > max_dfu {
            violations.push(format!("Connected DFU {dfu:.1} exceeds IPC Table 710.1(1) capacity {max_dfu:.1}"));
        }

        let compliant = violations.is_empty();
        if !compliant {
            overall_compliant = false;
        }
        Some(SanitaryDwvOutput {
            compliant,
            velocity_m_s: round3(vel),
            full_flow_l_s: round3(full_flow_ls),
            min_slope_pct: min_slope,
            max_dfu_capacity: max_dfu,
            violations,
        })
    } else {
        None
    };

    let storm_drain_result = if let Some(st) = &req.storm_drain {
        let area = check_finite_gt("storm_drain.roof_area_m2", st.roof_area_m2, 1.0, 500_000.0)?;
        let rain = check_finite_gt("storm_drain.rainfall_mm_hr", st.rainfall_mm_hr, 5.0, 500.0)?;
        let c = check_finite_range("storm_drain.runoff_coeff", st.runoff_coeff, 0.1, 1.0)?;
        let dia_mm = check_finite_gt("storm_drain.leader_diameter_mm", st.leader_diameter_mm, 50.0, 600.0)?;
        if !(1..=128).contains(&st.leader_count) {
            return Err("storm_drain.leader_count must be in 1..=128".to_string());
        }

        let mut violations = Vec::new();
        // IPC 2024 Table 1106.3 / Wyly-Eaton vertical storm leader capacity (~12.1 L/s @ 100mm, ~35.5 L/s @ 150mm)
        let q_runoff_ls = (c * rain * area) / 3_600.0;
        let single_cap_ls = 0.000_056 * dia_mm.powf(8.0 / 3.0);
        let total_cap_ls = single_cap_ls * f64::from(st.leader_count);
        let util_pct = if total_cap_ls > 1e-6 { (q_runoff_ls / total_cap_ls) * 100.0 } else { 999.0 };
        if q_runoff_ls > total_cap_ls {
            violations.push(format!("Peak roof runoff {q_runoff_ls:.2} L/s exceeds total leader capacity {total_cap_ls:.2} L/s"));
        }

        let compliant = violations.is_empty();
        if !compliant {
            overall_compliant = false;
        }
        Some(StormDrainOutput {
            compliant,
            peak_runoff_l_s: round3(q_runoff_ls),
            total_leader_capacity_l_s: round3(total_cap_ls),
            utilization_pct: round3(util_pct),
            violations,
        })
    } else {
        None
    };

    let md = format!("### IPC 2024 Plumbing, Sanitary DWV & Storm Audit — {system_name}\n- Overall compliant: `{overall_compliant}`");
    Ok(PlumbingSanitaryStormAuditResponse {
        system_name,
        overall_compliant,
        domestic_water_result,
        sanitary_dwv_result,
        storm_drain_result,
        markdown_summary: md,
    })
}

pub async fn api_plumbing_sanitary_storm_audit(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(raw): Json<serde_json::Value>,
) -> Response {
    if let Err((status, msg)) = require_studio_role(&state, &headers, Role::Viewer) {
        return json_no_store(status, serde_json::json!({ "error": msg }));
    }
    let req: PlumbingSanitaryStormAuditRequest = match serde_json::from_value(raw) {
        Ok(r) => r,
        Err(e) => return json_no_store(StatusCode::BAD_REQUEST, serde_json::json!({ "error": format!("invalid request: {e}") })),
    };
    match tokio::task::spawn_blocking(move || compute_plumbing_sanitary_storm_audit(&req)).await {
        Ok(Ok(resp)) => json_no_store(StatusCode::OK, serde_json::to_value(&resp).unwrap_or_default()),
        Ok(Err(msg)) => json_no_store(StatusCode::BAD_REQUEST, serde_json::json!({ "error": msg })),
        Err(_) => json_no_store(StatusCode::INTERNAL_SERVER_ERROR, serde_json::json!({ "error": "plumbing audit task panicked" })),
    }
}

// ============================================================================
// #168 IESNA Lumen Method Photometrics & ASHRAE 90.1-2022 LPD Auditor
// ============================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PhotometricsInput {
    pub space_type: String,
    pub length_m: f64,
    pub width_m: f64,
    pub cavity_height_m: f64,
    pub luminaire_count: u32,
    pub lumens_per_luminaire: f64,
    pub watts_per_luminaire: f64,
    pub cu: f64,
    pub llf: f64,
    pub spacing_m: f64,
    pub max_spacing_ratio: f64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LpdAuditInput {
    pub space_type: String,
    pub floor_area_m2: f64,
    pub connected_watts: f64,
    pub daylight_control_credit_pct: f64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LightingPhotometricAuditRequest {
    pub space_name: String,
    #[serde(default)]
    pub photometrics: Option<PhotometricsInput>,
    #[serde(default)]
    pub lpd_audit: Option<LpdAuditInput>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PhotometricsOutput {
    pub compliant: bool,
    pub room_cavity_ratio: f64,
    pub avg_illuminance_lux: f64,
    pub target_min_lux: f64,
    pub spacing_ratio: f64,
    pub efficacy_lm_per_w: f64,
    pub violations: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct LpdAuditOutput {
    pub compliant: bool,
    pub raw_lpd_w_m2: f64,
    pub effective_lpd_w_m2: f64,
    pub effective_lpd_w_ft2: f64,
    pub ashrae_limit_w_m2: f64,
    pub violations: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct LightingPhotometricAuditResponse {
    pub space_name: String,
    pub overall_compliant: bool,
    pub photometrics_result: Option<PhotometricsOutput>,
    pub lpd_result: Option<LpdAuditOutput>,
    pub markdown_summary: String,
}

fn lighting_space_targets(space_type: &str) -> Result<(f64, f64), String> {
    match space_type.trim().to_ascii_lowercase().as_str() {
        "office" => Ok((300.0, 7.97)),
        "classroom" => Ok((300.0, 7.64)),
        "corridor" => Ok((100.0, 4.41)),
        "warehouse" => Ok((150.0, 4.84)),
        "lab" => Ok((500.0, 14.32)),
        "retail" => Ok((300.0, 11.30)),
        _ => Err("space_type must be one of office, classroom, corridor, warehouse, lab, retail".to_string()),
    }
}

pub fn compute_lighting_photometric_audit(req: &LightingPhotometricAuditRequest) -> Result<LightingPhotometricAuditResponse, String> {
    let space_name = check_non_empty_str("space_name", &req.space_name, MAX_NAME_CHARS)?;
    if req.photometrics.is_none() && req.lpd_audit.is_none() {
        return Err("at least one of photometrics or lpd_audit must be provided".to_string());
    }

    let mut overall_compliant = true;

    let photometrics_result = if let Some(ph) = &req.photometrics {
        let (target_lux, _) = lighting_space_targets(&ph.space_type)?;
        let l = check_finite_gt("photometrics.length_m", ph.length_m, 0.5, 500.0)?;
        let w = check_finite_gt("photometrics.width_m", ph.width_m, 0.5, 500.0)?;
        let h_rc = check_finite_gt("photometrics.cavity_height_m", ph.cavity_height_m, 0.5, 30.0)?;
        if !(1..=10_000).contains(&ph.luminaire_count) {
            return Err("photometrics.luminaire_count must be in 1..=10000".to_string());
        }
        let lumens = check_finite_gt("photometrics.lumens_per_luminaire", ph.lumens_per_luminaire, 50.0, 200_000.0)?;
        let watts = check_finite_gt("photometrics.watts_per_luminaire", ph.watts_per_luminaire, 1.0, 2_000.0)?;
        let cu = check_finite_range("photometrics.cu", ph.cu, 0.05, 1.0)?;
        let llf = check_finite_range("photometrics.llf", ph.llf, 0.1, 1.0)?;
        let sp = check_finite_gt("photometrics.spacing_m", ph.spacing_m, 0.1, 100.0)?;
        let max_sr = check_finite_range("photometrics.max_spacing_ratio", ph.max_spacing_ratio, 0.5, 2.5)?;

        let mut violations = Vec::new();
        let area = l * w;
        let rcr = 5.0 * h_rc * (l + w) / area;
        let e_avg = (f64::from(ph.luminaire_count) * lumens * cu * llf) / area;
        let sr = sp / h_rc;
        let eff = lumens / watts;

        if e_avg < target_lux {
            violations.push(format!("Average maintained illuminance {e_avg:.1} lux < IESNA target {target_lux:.1} lux"));
        }
        if sr > max_sr {
            violations.push(format!("Spacing-to-mounting-height ratio {sr:.2} exceeds max {max_sr:.2}"));
        }

        let compliant = violations.is_empty();
        if !compliant {
            overall_compliant = false;
        }
        Some(PhotometricsOutput {
            compliant,
            room_cavity_ratio: round3(rcr),
            avg_illuminance_lux: round3(e_avg),
            target_min_lux: target_lux,
            spacing_ratio: round3(sr),
            efficacy_lm_per_w: round3(eff),
            violations,
        })
    } else {
        None
    };

    let lpd_result = if let Some(lpd) = &req.lpd_audit {
        let (_, limit_w_m2) = lighting_space_targets(&lpd.space_type)?;
        let area = check_finite_gt("lpd_audit.floor_area_m2", lpd.floor_area_m2, 1.0, 500_000.0)?;
        let watts = check_finite_range("lpd_audit.connected_watts", lpd.connected_watts, 0.0, 10_000_000.0)?;
        let credit = check_finite_range("lpd_audit.daylight_control_credit_pct", lpd.daylight_control_credit_pct, 0.0, 30.0)?;

        let mut violations = Vec::new();
        let raw_lpd = watts / area;
        let eff_lpd = raw_lpd * (1.0 - credit / 100.0);
        let eff_w_ft2 = eff_lpd * 0.092_903_04;
        if eff_lpd > limit_w_m2 {
            violations.push(format!("Effective LPD {eff_lpd:.2} W/m2 exceeds ASHRAE 90.1-2022 limit {limit_w_m2:.2} W/m2"));
        }

        let compliant = violations.is_empty();
        if !compliant {
            overall_compliant = false;
        }
        Some(LpdAuditOutput {
            compliant,
            raw_lpd_w_m2: round3(raw_lpd),
            effective_lpd_w_m2: round3(eff_lpd),
            effective_lpd_w_ft2: round4(eff_w_ft2),
            ashrae_limit_w_m2: limit_w_m2,
            violations,
        })
    } else {
        None
    };

    let md = format!("### IESNA Photometrics & ASHRAE 90.1-2022 LPD Audit — {space_name}\n- Overall compliant: `{overall_compliant}`");
    Ok(LightingPhotometricAuditResponse { space_name, overall_compliant, photometrics_result, lpd_result, markdown_summary: md })
}

pub async fn api_lighting_photometric_audit(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(raw): Json<serde_json::Value>,
) -> Response {
    if let Err((status, msg)) = require_studio_role(&state, &headers, Role::Viewer) {
        return json_no_store(status, serde_json::json!({ "error": msg }));
    }
    let req: LightingPhotometricAuditRequest = match serde_json::from_value(raw) {
        Ok(r) => r,
        Err(e) => return json_no_store(StatusCode::BAD_REQUEST, serde_json::json!({ "error": format!("invalid request: {e}") })),
    };
    match tokio::task::spawn_blocking(move || compute_lighting_photometric_audit(&req)).await {
        Ok(Ok(resp)) => json_no_store(StatusCode::OK, serde_json::to_value(&resp).unwrap_or_default()),
        Ok(Err(msg)) => json_no_store(StatusCode::BAD_REQUEST, serde_json::json!({ "error": msg })),
        Err(_) => json_no_store(StatusCode::INTERNAL_SERVER_ERROR, serde_json::json!({ "error": "lighting audit task panicked" })),
    }
}
