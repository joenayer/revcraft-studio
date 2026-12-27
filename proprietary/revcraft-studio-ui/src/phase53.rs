//! Phase 53 (#169-#172): ASCE 7-22 Seismic ELF & Wind MWFRS, EN 15978 Embodied Carbon WBLCA,
//! ASHRAE Psychrometrics & 62.1 Ventilation/Coil Load, and CIBSE Guide D Elevator + ADA 2010 Site Auditors.

use std::collections::BTreeMap;

use axum::Json;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use revcraft_cloud_workshare::Role;
use serde::{Deserialize, Serialize};

use crate::{StudioState, require_studio_role};

const MAX_NAME_CHARS: usize = 128;
const MAX_STORIES: usize = 128;
const MAX_MATERIALS: usize = 64;

fn json_no_store(status: StatusCode, body: serde_json::Value) -> Response {
    let mut resp = (status, Json(body)).into_response();
    resp.headers_mut().insert(axum::http::header::CACHE_CONTROL, axum::http::HeaderValue::from_static("no-store"));
    resp
}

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
    if trimmed.chars().any(char::is_control) {
        return Err(format!("{field} must not contain control characters"));
    }
    Ok(trimmed.to_string())
}

fn check_finite_range(field: &str, v: f64, min: f64, max: f64) -> Result<f64, String> {
    if !v.is_finite() || v < min || v > max {
        return Err(format!("{field} must be finite and within [{min}, {max}]"));
    }
    Ok(v)
}

// ============================================================================
// #169: ASCE 7-22 Seismic ELF (Ch. 12) & Wind MWFRS (Ch. 26/27) Auditor
// ============================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeismicStoryInput {
    pub story_id: String,
    pub elevation_m: f64,
    pub story_height_m: f64,
    pub weight_kn: f64,
    pub elastic_drift_mm: f64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeismicElfInput {
    pub sds: f64,
    pub sd1: f64,
    pub s1: f64,
    pub risk_category: String,
    pub structural_system: String,
    pub r_factor: f64,
    pub cd_factor: f64,
    pub stories: Vec<SeismicStoryInput>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WindMwfrsInput {
    pub basic_wind_speed_m_s: f64,
    pub exposure: String,
    pub height_m: f64,
    pub width_b_m: f64,
    pub depth_l_m: f64,
    pub kzt: f64,
    pub ke: f64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeismicWindAuditRequest {
    pub building_name: String,
    #[serde(default)]
    pub seismic_elf: Option<SeismicElfInput>,
    #[serde(default)]
    pub wind_mwfrs: Option<WindMwfrsInput>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SeismicStoryResult {
    pub story_id: String,
    pub elevation_m: f64,
    pub lateral_force_kn: f64,
    pub inelastic_drift_mm: f64,
    pub allowable_drift_mm: f64,
    pub drift_compliant: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct SeismicElfResult {
    pub importance_factor_ie: f64,
    pub approx_period_ta_s: f64,
    pub distribution_exp_k: f64,
    pub seismic_coeff_cs: f64,
    pub total_weight_kn: f64,
    pub base_shear_kn: f64,
    pub story_forces: Vec<SeismicStoryResult>,
    pub compliant: bool,
    pub violations: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct WindMwfrsResult {
    pub kz_at_roof: f64,
    pub velocity_pressure_qh_kpa: f64,
    pub cp_windward: f64,
    pub cp_leeward: f64,
    pub net_pressure_kpa: f64,
    pub base_shear_kn: f64,
    pub overturning_moment_knm: f64,
    pub compliant: bool,
    pub violations: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SeismicWindAuditResponse {
    pub building_name: String,
    pub overall_compliant: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seismic_result: Option<SeismicElfResult>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wind_result: Option<WindMwfrsResult>,
    pub total_violations: usize,
}

pub fn compute_seismic_wind_audit(req: &SeismicWindAuditRequest) -> Result<SeismicWindAuditResponse, String> {
    let building_name = check_non_empty_str("building_name", &req.building_name, MAX_NAME_CHARS)?;
    if req.seismic_elf.is_none() && req.wind_mwfrs.is_none() {
        return Err("At least one of seismic_elf or wind_mwfrs must be provided".to_string());
    }

    let mut total_violations = 0usize;
    let mut overall_compliant = true;

    let seismic_result = if let Some(se) = &req.seismic_elf {
        let sds = check_finite_range("seismic_elf.sds", se.sds, 0.01, 4.0)?;
        let sd1 = check_finite_range("seismic_elf.sd1", se.sd1, 0.01, 3.0)?;
        let s1 = check_finite_range("seismic_elf.s1", se.s1, 0.0, 3.0)?;
        let r_fac = check_finite_range("seismic_elf.r_factor", se.r_factor, 1.0, 8.0)?;
        let cd_fac = check_finite_range("seismic_elf.cd_factor", se.cd_factor, 1.0, 6.5)?;
        if se.stories.is_empty() || se.stories.len() > MAX_STORIES {
            return Err(format!("seismic_elf.stories must contain 1..={MAX_STORIES} stories"));
        }

        let risk = se.risk_category.trim().to_ascii_uppercase();
        let (ie, drift_limit_ratio) = match risk.as_str() {
            "I" | "II" => (1.0_f64, 0.020_f64),
            "III" => (1.25_f64, 0.015_f64),
            "IV" => (1.50_f64, 0.010_f64),
            _ => return Err("seismic_elf.risk_category must be one of I, II, III, IV".to_string()),
        };

        let sys = se.structural_system.trim().to_ascii_lowercase();
        let (ct, x_exp) = match sys.as_str() {
            "steel_moment" => (0.0724_f64, 0.8_f64),
            "concrete_moment" => (0.0466_f64, 0.9_f64),
            "eccentric_braced" => (0.0731_f64, 0.75_f64),
            "other" => (0.0488_f64, 0.75_f64),
            _ => {
                return Err(
                    "seismic_elf.structural_system must be one of steel_moment, concrete_moment, eccentric_braced, other".to_string()
                );
            }
        };

        let mut parsed_stories = Vec::with_capacity(se.stories.len());
        let mut total_w = 0.0_f64;
        let mut max_elev = 0.0_f64;
        for (i, st) in se.stories.iter().enumerate() {
            let sid = check_non_empty_str(&format!("stories[{i}].story_id"), &st.story_id, 64)?;
            let elev = check_finite_range(&format!("stories[{i}].elevation_m"), st.elevation_m, 0.5, 600.0)?;
            let sh = check_finite_range(&format!("stories[{i}].story_height_m"), st.story_height_m, 1.5, 30.0)?;
            let wt = check_finite_range(&format!("stories[{i}].weight_kn"), st.weight_kn, 1.0, 10_000_000.0)?;
            let dr = check_finite_range(&format!("stories[{i}].elastic_drift_mm"), st.elastic_drift_mm, 0.0, 2_000.0)?;
            total_w += wt;
            if elev > max_elev {
                max_elev = elev;
            }
            parsed_stories.push((sid, elev, sh, wt, dr));
        }

        // ASCE 7-22 §12.8.2.1 approximate fundamental period Ta = Ct * hn^x
        let ta = ct * max_elev.powf(x_exp);
        let r_over_ie = r_fac / ie;
        let cs_base = sds / r_over_ie;
        let cs_max = sd1 / (ta * r_over_ie);
        let mut cs_min = (0.044 * sds * ie).max(0.01);
        if s1 >= 0.6 {
            cs_min = cs_min.max(0.5 * s1 / r_over_ie);
        }
        let cs = cs_base.min(cs_max).max(cs_min);
        let base_shear = cs * total_w;

        // ASCE 7-22 §12.8.3 vertical distribution exponent k
        let k_exp = if ta <= 0.5 {
            1.0
        } else if ta >= 2.5 {
            2.0
        } else {
            1.0 + 0.5 * (ta - 0.5)
        };

        let denom: f64 = parsed_stories.iter().map(|(_, elev, _, wt, _)| wt * elev.powf(k_exp)).sum();
        let mut violations = Vec::new();
        let mut story_forces = Vec::with_capacity(parsed_stories.len());
        for (sid, elev, sh, wt, dr_elastic) in parsed_stories {
            let cvx = if denom > 1e-9 { (wt * elev.powf(k_exp)) / denom } else { 0.0 };
            let fx = cvx * base_shear;
            let inelastic_drift = (cd_fac * dr_elastic) / ie;
            let allow_drift = drift_limit_ratio * sh * 1_000.0;
            let drift_ok = inelastic_drift <= allow_drift;
            if !drift_ok {
                violations.push(format!(
                    "Story {sid} inelastic drift {inelastic_drift:.2}mm exceeds ASCE 7-22 Table 12.12-1 limit {allow_drift:.2}mm"
                ));
            }
            story_forces.push(SeismicStoryResult {
                story_id: sid,
                elevation_m: round3(elev),
                lateral_force_kn: round3(fx),
                inelastic_drift_mm: round3(inelastic_drift),
                allowable_drift_mm: round3(allow_drift),
                drift_compliant: drift_ok,
            });
        }

        let compliant = violations.is_empty();
        total_violations += violations.len();
        overall_compliant &= compliant;
        Some(SeismicElfResult {
            importance_factor_ie: round3(ie),
            approx_period_ta_s: round4(ta),
            distribution_exp_k: round3(k_exp),
            seismic_coeff_cs: round4(cs),
            total_weight_kn: round3(total_w),
            base_shear_kn: round3(base_shear),
            story_forces,
            compliant,
            violations,
        })
    } else {
        None
    };

    let wind_result = if let Some(wm) = &req.wind_mwfrs {
        let v_ms = check_finite_range("wind_mwfrs.basic_wind_speed_m_s", wm.basic_wind_speed_m_s, 15.0, 120.0)?;
        let h_m = check_finite_range("wind_mwfrs.height_m", wm.height_m, 3.0, 600.0)?;
        let b_m = check_finite_range("wind_mwfrs.width_b_m", wm.width_b_m, 2.0, 500.0)?;
        let l_m = check_finite_range("wind_mwfrs.depth_l_m", wm.depth_l_m, 2.0, 500.0)?;
        let kzt = check_finite_range("wind_mwfrs.kzt", wm.kzt, 1.0, 3.0)?;
        let ke = check_finite_range("wind_mwfrs.ke", wm.ke, 0.5, 1.0)?;

        let exp = wm.exposure.trim().to_ascii_uppercase();
        // ASCE 7-22 Table 26.11-1 SI parameters (alpha, zg_m, z_min_m)
        let (alpha, zg_m, z_min_m) = match exp.as_str() {
            "B" => (7.5_f64, 750.0_f64, 9.14_f64),
            "C" => (9.8_f64, 600.0_f64, 4.57_f64),
            "D" => (11.5_f64, 450.0_f64, 4.57_f64),
            _ => return Err("wind_mwfrs.exposure must be one of B, C, D".to_string()),
        };

        let z_eff = h_m.max(z_min_m).min(zg_m);
        let kz = 2.01 * (z_eff / zg_m).powf(2.0 / alpha);
        let kd = 0.85_f64;
        // Velocity pressure q_h in kPa: 0.613 * Kz * Kzt * Kd * Ke * V^2 / 1000
        let qh_kpa = (0.613 * kz * kzt * kd * ke * v_ms * v_ms) / 1_000.0;
        let g_factor = 0.85_f64;
        let cp_w = 0.8_f64;
        let ratio_l_b = l_m / b_m;
        let cp_l = if ratio_l_b <= 1.0 {
            -0.5
        } else if ratio_l_b <= 2.0 {
            -0.5 + 0.2 * (ratio_l_b - 1.0)
        } else if ratio_l_b <= 4.0 {
            -0.3 + 0.05 * (ratio_l_b - 2.0)
        } else {
            -0.2
        };

        let net_p_kpa = (qh_kpa * g_factor * (cp_w - cp_l)).max(0.77); // ASCE 7-22 §27.1.5 16 psf (~0.77 kPa) min MWFRS
        let base_shear = net_p_kpa * b_m * h_m;
        let otm = base_shear * (h_m / 2.0);
        let mut violations = Vec::new();
        if h_m / b_m.min(l_m) > 6.0 {
            violations.push(format!(
                "Slenderness ratio H/min(B,L) = {:.2} > 6.0 requires wind-tunnel / flexible gust-effect evaluation",
                h_m / b_m.min(l_m)
            ));
        }

        let compliant = violations.is_empty();
        total_violations += violations.len();
        overall_compliant &= compliant;
        Some(WindMwfrsResult {
            kz_at_roof: round4(kz),
            velocity_pressure_qh_kpa: round4(qh_kpa),
            cp_windward: cp_w,
            cp_leeward: round3(cp_l),
            net_pressure_kpa: round4(net_p_kpa),
            base_shear_kn: round3(base_shear),
            overturning_moment_knm: round3(otm),
            compliant,
            violations,
        })
    } else {
        None
    };

    Ok(SeismicWindAuditResponse { building_name, overall_compliant, seismic_result, wind_result, total_violations })
}

pub(crate) async fn api_seismic_wind_audit(
    State(state): State<StudioState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let req: SeismicWindAuditRequest = match serde_json::from_slice(&body) {
        Ok(r) => r,
        Err(e) => {
            return Ok(json_no_store(StatusCode::BAD_REQUEST, serde_json::json!({ "error": format!("Invalid JSON: {e}") })));
        }
    };
    let res = tokio::task::spawn_blocking(move || compute_seismic_wind_audit(&req))
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("worker error: {e}")))?;
    match res {
        Ok(out) => Ok(json_no_store(StatusCode::OK, serde_json::json!(out))),
        Err(msg) => Ok(json_no_store(StatusCode::BAD_REQUEST, serde_json::json!({ "error": msg }))),
    }
}

// ============================================================================
// #170: EN 15978 / ISO 14040 Embodied Carbon WBLCA (A1-A5) & RIBA/LEED Auditor
// ============================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EmbodiedMaterialInput {
    pub name: String,
    pub category: String,
    pub mass_kg: f64,
    pub ec_factor_a1_a3_kgco2e_per_kg: f64,
    pub transport_distance_km: f64,
    pub transport_mode: String,
    pub waste_pct: f64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EmbodiedCarbonLcaRequest {
    pub project_name: String,
    pub gross_floor_area_m2: f64,
    pub target_benchmark: String,
    #[serde(default)]
    pub baseline_intensity_kgco2e_m2: Option<f64>,
    pub materials: Vec<EmbodiedMaterialInput>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MaterialCarbonBreakdown {
    pub name: String,
    pub category: String,
    pub a1_a3_kgco2e: f64,
    pub a4_transport_kgco2e: f64,
    pub a5_waste_kgco2e: f64,
    pub total_kgco2e: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct EmbodiedCarbonLcaResponse {
    pub project_name: String,
    pub gross_floor_area_m2: f64,
    pub target_benchmark: String,
    pub benchmark_scope: String,
    pub target_limit_kgco2e_m2: f64,
    pub riba_2030_whole_life_a1_c4_reference_kgco2e_m2: f64,
    pub total_a1_a3_kgco2e: f64,
    pub total_a4_kgco2e: f64,
    pub total_a5_kgco2e: f64,
    pub total_embodied_tco2e: f64,
    pub intensity_kgco2e_m2: f64,
    pub hotspot_category: String,
    pub category_totals_kgco2e: BTreeMap<String, f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub baseline_reduction_pct: Option<f64>,
    pub leed_v41_reduction_met: bool,
    pub overall_compliant: bool,
    pub items: Vec<MaterialCarbonBreakdown>,
    pub violations: Vec<String>,
}

pub fn compute_embodied_carbon_lca(req: &EmbodiedCarbonLcaRequest) -> Result<EmbodiedCarbonLcaResponse, String> {
    let project_name = check_non_empty_str("project_name", &req.project_name, MAX_NAME_CHARS)?;
    let gfa = check_finite_range("gross_floor_area_m2", req.gross_floor_area_m2, 10.0, 2_000_000.0)?;
    if req.materials.is_empty() || req.materials.len() > MAX_MATERIALS {
        return Err(format!("materials must contain 1..={MAX_MATERIALS} entries"));
    }

    let bench = req.target_benchmark.trim().to_ascii_lowercase();
    // Upfront (A1-A5) LETI 2030 embodied carbon targets paired with RIBA 2030 whole-life (A1-C4) reference
    let (target_limit, whole_life_ref) = match bench.as_str() {
        "riba_2030_domestic" => (300.0_f64, 625.0_f64),
        "riba_2030_office" => (350.0_f64, 750.0_f64),
        "riba_2030_school" => (320.0_f64, 540.0_f64),
        _ => return Err("target_benchmark must be one of riba_2030_domestic, riba_2030_office, riba_2030_school".to_string()),
    };

    let baseline_opt = match req.baseline_intensity_kgco2e_m2 {
        Some(b) => Some(check_finite_range("baseline_intensity_kgco2e_m2", b, 50.0, 5_000.0)?),
        None => None,
    };

    let mut items = Vec::with_capacity(req.materials.len());
    let mut cat_totals: BTreeMap<String, f64> = BTreeMap::new();
    let mut sum_a1_a3 = 0.0_f64;
    let mut sum_a4 = 0.0_f64;
    let mut sum_a5 = 0.0_f64;

    for (i, m) in req.materials.iter().enumerate() {
        let name = check_non_empty_str(&format!("materials[{i}].name"), &m.name, MAX_NAME_CHARS)?;
        let cat = check_non_empty_str(&format!("materials[{i}].category"), &m.category, 64)?.to_ascii_lowercase();
        let mass = check_finite_range(&format!("materials[{i}].mass_kg"), m.mass_kg, 0.1, 1_000_000_000.0)?;
        let ef = check_finite_range(&format!("materials[{i}].ec_factor_a1_a3_kgco2e_per_kg"), m.ec_factor_a1_a3_kgco2e_per_kg, -2.0, 50.0)?;
        let dist = check_finite_range(&format!("materials[{i}].transport_distance_km"), m.transport_distance_km, 0.0, 30_000.0)?;
        let waste = check_finite_range(&format!("materials[{i}].waste_pct"), m.waste_pct, 0.0, 30.0)?;

        let mode = m.transport_mode.trim().to_ascii_lowercase();
        // DEFRA / RICS WLCA freight emission factors (kgCO2e per tonne-km)
        let mode_ef = match mode.as_str() {
            "truck" => 0.062_f64,
            "rail" => 0.022_f64,
            "ship" => 0.016_f64,
            _ => return Err(format!("materials[{i}].transport_mode must be one of truck, rail, ship")),
        };

        let a1_a3 = mass * ef;
        let a4 = (mass / 1_000.0) * dist * mode_ef;
        let a5 = (a1_a3.max(0.0) + a4) * (waste / 100.0);
        let tot = a1_a3 + a4 + a5;

        sum_a1_a3 += a1_a3;
        sum_a4 += a4;
        sum_a5 += a5;
        *cat_totals.entry(cat.clone()).or_insert(0.0) += tot;

        items.push(MaterialCarbonBreakdown {
            name,
            category: cat,
            a1_a3_kgco2e: round3(a1_a3),
            a4_transport_kgco2e: round3(a4),
            a5_waste_kgco2e: round3(a5),
            total_kgco2e: round3(tot),
        });
    }

    let grand_kg = sum_a1_a3 + sum_a4 + sum_a5;
    let intensity = grand_kg / gfa;
    let mut hotspot_cat = String::new();
    let mut hotspot_val = f64::NEG_INFINITY;
    let mut rounded_cats = BTreeMap::new();
    for (k, v) in cat_totals {
        if v > hotspot_val {
            hotspot_val = v;
            hotspot_cat = k.clone();
        }
        rounded_cats.insert(k, round3(v));
    }

    let mut violations = Vec::new();
    if intensity > target_limit {
        violations.push(format!("Embodied carbon intensity {intensity:.2} kgCO2e/m2 exceeds {bench} target {target_limit:.1} kgCO2e/m2"));
    }

    let (baseline_reduction_pct, leed_v41_reduction_met) = if let Some(base) = baseline_opt {
        let red_pct = ((base - intensity) / base) * 100.0;
        let met = red_pct >= 10.0;
        if !met {
            violations
                .push(format!("Baseline reduction {red_pct:.2}% is below LEED v4.1 10.0% Building Life-Cycle Impact Reduction threshold"));
        }
        (Some(round3(red_pct)), met)
    } else {
        (None, false)
    };

    let overall_compliant = violations.is_empty();
    Ok(EmbodiedCarbonLcaResponse {
        project_name,
        gross_floor_area_m2: round3(gfa),
        target_benchmark: bench,
        benchmark_scope: "A1-A5_upfront_LETI_2030".to_string(),
        target_limit_kgco2e_m2: target_limit,
        riba_2030_whole_life_a1_c4_reference_kgco2e_m2: whole_life_ref,
        total_a1_a3_kgco2e: round3(sum_a1_a3),
        total_a4_kgco2e: round3(sum_a4),
        total_a5_kgco2e: round3(sum_a5),
        total_embodied_tco2e: round3(grand_kg / 1_000.0),
        intensity_kgco2e_m2: round3(intensity),
        hotspot_category: hotspot_cat,
        category_totals_kgco2e: rounded_cats,
        baseline_reduction_pct,
        leed_v41_reduction_met,
        overall_compliant,
        items,
        violations,
    })
}

pub(crate) async fn api_embodied_carbon_lca_audit(
    State(state): State<StudioState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let req: EmbodiedCarbonLcaRequest = match serde_json::from_slice(&body) {
        Ok(r) => r,
        Err(e) => {
            return Ok(json_no_store(StatusCode::BAD_REQUEST, serde_json::json!({ "error": format!("Invalid JSON: {e}") })));
        }
    };
    let res = tokio::task::spawn_blocking(move || compute_embodied_carbon_lca(&req))
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("worker error: {e}")))?;
    match res {
        Ok(out) => Ok(json_no_store(StatusCode::OK, serde_json::json!(out))),
        Err(msg) => Ok(json_no_store(StatusCode::BAD_REQUEST, serde_json::json!({ "error": msg }))),
    }
}

// ============================================================================
// #171: ASHRAE Psychrometrics (Ch. 1) & 62.1 Ventilation / Cooling Coil Auditor
// ============================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PsychrometricsInput {
    pub dry_bulb_c: f64,
    pub rh_pct: f64,
    pub barometric_kpa: f64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VentilationCoilInput {
    pub space_type: String,
    pub floor_area_m2: f64,
    pub occupants: u32,
    pub ez_effectiveness: f64,
    pub supplied_oa_l_s: f64,
    pub supply_airflow_l_s: f64,
    pub entering_db_c: f64,
    pub entering_rh_pct: f64,
    pub leaving_db_c: f64,
    pub leaving_rh_pct: f64,
    pub rated_coil_kw: f64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HvacPsychrometricsLoadRequest {
    pub zone_name: String,
    #[serde(default)]
    pub psychrometrics: Option<PsychrometricsInput>,
    #[serde(default)]
    pub ventilation_coil: Option<VentilationCoilInput>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PsychrometricsResult {
    pub sat_vapor_pressure_kpa: f64,
    pub vapor_pressure_kpa: f64,
    pub humidity_ratio_kg_kg: f64,
    pub enthalpy_kj_kg: f64,
    pub dew_point_c: f64,
    pub wet_bulb_c: f64,
    pub ashrae_55_comfort: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct VentilationCoilResult {
    pub required_vbz_l_s: f64,
    pub required_voz_l_s: f64,
    pub oa_compliant: bool,
    pub sensible_load_kw: f64,
    pub latent_load_kw: f64,
    pub total_load_kw: f64,
    pub sensible_heat_ratio: f64,
    pub coil_compliant: bool,
    pub compliant: bool,
    pub violations: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct HvacPsychrometricsLoadResponse {
    pub zone_name: String,
    pub overall_compliant: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub psychrometrics_result: Option<PsychrometricsResult>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ventilation_coil_result: Option<VentilationCoilResult>,
    pub total_violations: usize,
}

fn eval_psychro(t_db: f64, rh_pct: f64, p_kpa: f64) -> Result<(f64, f64, f64, f64, f64, f64), String> {
    let p_ws =
        if t_db >= 0.0 { 0.61078 * ((17.27 * t_db) / (t_db + 237.3)).exp() } else { 0.61078 * ((21.875 * t_db) / (t_db + 265.5)).exp() };
    let p_w = (rh_pct / 100.0) * p_ws;
    if p_w >= p_kpa - 0.5 {
        return Err("Vapor pressure approaches or exceeds barometric pressure".to_string());
    }
    let w = 0.621945 * p_w / (p_kpa - p_w);
    let h = 1.006 * t_db + w * (2_501.0 + 1.86 * t_db);
    let gamma = (p_w / 0.61078).max(1e-9).ln();
    let t_dp = if t_db >= 0.0 { (237.3 * gamma) / (17.27 - gamma) } else { (265.5 * gamma) / (21.875 - gamma) };
    // Stull (2011) wet-bulb empirical formula (valid -20..50 C, 5..99% RH)
    let t_wb = t_db * (0.151977 * (rh_pct + 8.313659).sqrt()).atan() + (t_db + rh_pct).atan() - (rh_pct - 1.676331).atan()
        + 0.00391838 * rh_pct.powf(1.5) * (0.023101 * rh_pct).atan()
        - 4.686035;
    Ok((p_ws, p_w, w, h, t_dp, t_wb))
}

pub fn compute_hvac_psychrometrics_load(req: &HvacPsychrometricsLoadRequest) -> Result<HvacPsychrometricsLoadResponse, String> {
    let zone_name = check_non_empty_str("zone_name", &req.zone_name, MAX_NAME_CHARS)?;
    if req.psychrometrics.is_none() && req.ventilation_coil.is_none() {
        return Err("At least one of psychrometrics or ventilation_coil must be provided".to_string());
    }

    let mut total_violations = 0usize;
    let mut overall_compliant = true;

    let psychrometrics_result = if let Some(ps) = &req.psychrometrics {
        let t_db = check_finite_range("psychrometrics.dry_bulb_c", ps.dry_bulb_c, -20.0, 60.0)?;
        let rh = check_finite_range("psychrometrics.rh_pct", ps.rh_pct, 1.0, 100.0)?;
        let p_kpa = check_finite_range("psychrometrics.barometric_kpa", ps.barometric_kpa, 70.0, 110.0)?;
        let (p_ws, p_w, w, h, t_dp, t_wb) = eval_psychro(t_db, rh, p_kpa)?;
        let comfort = (20.0..=26.0).contains(&t_db) && (30.0..=60.0).contains(&rh);
        if !comfort {
            total_violations += 1;
            overall_compliant = false;
        }
        Some(PsychrometricsResult {
            sat_vapor_pressure_kpa: round4(p_ws),
            vapor_pressure_kpa: round4(p_w),
            humidity_ratio_kg_kg: round4(w),
            enthalpy_kj_kg: round3(h),
            dew_point_c: round3(t_dp),
            wet_bulb_c: round3(t_wb),
            ashrae_55_comfort: comfort,
        })
    } else {
        None
    };

    let ventilation_coil_result = if let Some(vc) = &req.ventilation_coil {
        let area = check_finite_range("ventilation_coil.floor_area_m2", vc.floor_area_m2, 2.0, 100_000.0)?;
        if vc.occupants > 50_000 {
            return Err("ventilation_coil.occupants must be <= 50000".to_string());
        }
        let ez = check_finite_range("ventilation_coil.ez_effectiveness", vc.ez_effectiveness, 0.5, 1.2)?;
        let oa_sup = check_finite_range("ventilation_coil.supplied_oa_l_s", vc.supplied_oa_l_s, 0.0, 500_000.0)?;
        let sup_flow = check_finite_range("ventilation_coil.supply_airflow_l_s", vc.supply_airflow_l_s, 10.0, 1_000_000.0)?;
        let t_in = check_finite_range("ventilation_coil.entering_db_c", vc.entering_db_c, 10.0, 55.0)?;
        let rh_in = check_finite_range("ventilation_coil.entering_rh_pct", vc.entering_rh_pct, 5.0, 100.0)?;
        let t_out = check_finite_range("ventilation_coil.leaving_db_c", vc.leaving_db_c, 4.0, 30.0)?;
        let rh_out = check_finite_range("ventilation_coil.leaving_rh_pct", vc.leaving_rh_pct, 10.0, 100.0)?;
        if t_out >= t_in {
            return Err("ventilation_coil.leaving_db_c must be strictly less than entering_db_c for cooling".to_string());
        }
        let rated_kw = check_finite_range("ventilation_coil.rated_coil_kw", vc.rated_coil_kw, 0.5, 50_000.0)?;

        let sp = vc.space_type.trim().to_ascii_lowercase();
        // ASHRAE 62.1-2022 Table 6-1 (Rp L/s-person, Ra L/s-m2)
        let (rp, ra) = match sp.as_str() {
            "office" => (2.5_f64, 0.3_f64),
            "classroom" => (5.0_f64, 0.6_f64),
            "conference" => (2.5_f64, 0.3_f64),
            "retail" => (3.8_f64, 0.6_f64),
            "lobby" => (2.5_f64, 0.3_f64),
            "residential" => (2.5_f64, 0.3_f64),
            _ => {
                return Err(
                    "ventilation_coil.space_type must be one of office, classroom, conference, retail, lobby, residential".to_string()
                );
            }
        };

        let vbz = rp * f64::from(vc.occupants) + ra * area;
        let voz = vbz / ez;
        let oa_ok = oa_sup >= voz;

        let (_, _, w_in, h_in, _, _) = eval_psychro(t_in, rh_in, 101.325)?;
        let (_, _, _, h_out, _, _) = eval_psychro(t_out, rh_out, 101.325)?;
        let m_dot = 1.2 * (sup_flow / 1_000.0); // kg/s standard air density 1.2 kg/m3
        let q_sens = m_dot * (1.006 + 1.86 * w_in) * (t_in - t_out);
        let q_tot = (m_dot * (h_in - h_out)).max(q_sens);
        let q_lat = (q_tot - q_sens).max(0.0);
        let shr = if q_tot > 1e-6 { (q_sens / q_tot).min(1.0) } else { 1.0 };
        let coil_ok = q_tot <= rated_kw;

        let mut violations = Vec::new();
        if !oa_ok {
            violations.push(format!("Supplied outdoor air {oa_sup:.2} L/s is below ASHRAE 62.1-2022 required Voz {voz:.2} L/s"));
        }
        if !coil_ok {
            violations.push(format!("Total cooling coil load {q_tot:.2} kW exceeds rated coil capacity {rated_kw:.2} kW"));
        }
        let compliant = violations.is_empty();
        total_violations += violations.len();
        overall_compliant &= compliant;

        Some(VentilationCoilResult {
            required_vbz_l_s: round3(vbz),
            required_voz_l_s: round3(voz),
            oa_compliant: oa_ok,
            sensible_load_kw: round3(q_sens),
            latent_load_kw: round3(q_lat),
            total_load_kw: round3(q_tot),
            sensible_heat_ratio: round4(shr),
            coil_compliant: coil_ok,
            compliant,
            violations,
        })
    } else {
        None
    };

    Ok(HvacPsychrometricsLoadResponse { zone_name, overall_compliant, psychrometrics_result, ventilation_coil_result, total_violations })
}

pub(crate) async fn api_hvac_psychrometrics_load_audit(
    State(state): State<StudioState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let req: HvacPsychrometricsLoadRequest = match serde_json::from_slice(&body) {
        Ok(r) => r,
        Err(e) => {
            return Ok(json_no_store(StatusCode::BAD_REQUEST, serde_json::json!({ "error": format!("Invalid JSON: {e}") })));
        }
    };
    let res = tokio::task::spawn_blocking(move || compute_hvac_psychrometrics_load(&req))
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("worker error: {e}")))?;
    match res {
        Ok(out) => Ok(json_no_store(StatusCode::OK, serde_json::json!(out))),
        Err(msg) => Ok(json_no_store(StatusCode::BAD_REQUEST, serde_json::json!({ "error": msg }))),
    }
}

// ============================================================================
// #172: CIBSE Guide D Elevator Traffic & ADA 2010 Ramp/Parking Auditor
// ============================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ElevatorTrafficInput {
    pub building_type: String,
    pub population: u32,
    pub served_floors: u32,
    pub floor_height_m: f64,
    pub car_capacity_persons: u32,
    pub rated_speed_m_s: f64,
    pub num_cars: u32,
    pub door_open_close_s: f64,
    pub passenger_transfer_s: f64,
    #[serde(default)]
    pub acceleration_m_s2: Option<f64>,
    #[serde(default)]
    pub jerk_m_s3: Option<f64>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdaRampInput {
    pub rise_mm: f64,
    pub run_mm: f64,
    pub clear_width_mm: f64,
    pub top_landing_mm: f64,
    pub bottom_landing_mm: f64,
    pub has_handrails: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdaParkingInput {
    pub total_spaces: u32,
    pub accessible_spaces: u32,
    pub van_accessible_spaces: u32,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerticalTransportAdaRequest {
    pub site_name: String,
    #[serde(default)]
    pub elevator_traffic: Option<ElevatorTrafficInput>,
    #[serde(default)]
    pub ada_ramp: Option<AdaRampInput>,
    #[serde(default)]
    pub ada_parking: Option<AdaParkingInput>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ElevatorTrafficResult {
    pub passengers_per_trip_p: f64,
    pub highest_reversal_floor_h: f64,
    pub probable_stops_s: f64,
    pub single_floor_flight_time_s: f64,
    pub round_trip_time_s: f64,
    pub interval_s: f64,
    pub hc5_pct: f64,
    pub target_hc5_pct: f64,
    pub target_max_interval_s: f64,
    pub compliant: bool,
    pub violations: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AdaRampResult {
    pub slope_pct: f64,
    pub slope_ratio_1_in: f64,
    pub compliant: bool,
    pub violations: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AdaParkingResult {
    pub min_accessible_required: u32,
    pub min_van_required: u32,
    pub compliant: bool,
    pub violations: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct VerticalTransportAdaResponse {
    pub site_name: String,
    pub overall_compliant: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub elevator_result: Option<ElevatorTrafficResult>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ada_ramp_result: Option<AdaRampResult>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ada_parking_result: Option<AdaParkingResult>,
    pub total_violations: usize,
}

fn ada_min_accessible_spaces(total: u32) -> u32 {
    match total {
        1..=25 => 1,
        26..=50 => 2,
        51..=75 => 3,
        76..=100 => 4,
        101..=150 => 5,
        151..=200 => 6,
        201..=300 => 7,
        301..=400 => 8,
        401..=500 => 9,
        501..=1000 => (total.saturating_mul(2)).div_ceil(100),
        _ => 20u32.saturating_add((total - 1000).div_ceil(100)),
    }
}

pub fn compute_vertical_transport_ada(req: &VerticalTransportAdaRequest) -> Result<VerticalTransportAdaResponse, String> {
    let site_name = check_non_empty_str("site_name", &req.site_name, MAX_NAME_CHARS)?;
    if req.elevator_traffic.is_none() && req.ada_ramp.is_none() && req.ada_parking.is_none() {
        return Err("At least one of elevator_traffic, ada_ramp, or ada_parking must be provided".to_string());
    }

    let mut total_violations = 0usize;
    let mut overall_compliant = true;

    let elevator_result = if let Some(el) = &req.elevator_traffic {
        if el.population == 0 || el.population > 100_000 {
            return Err("elevator_traffic.population must be within 1..=100000".to_string());
        }
        if el.served_floors < 2 || el.served_floors > 120 {
            return Err("elevator_traffic.served_floors must be within 2..=120".to_string());
        }
        if el.car_capacity_persons < 4 || el.car_capacity_persons > 30 {
            return Err("elevator_traffic.car_capacity_persons must be within 4..=30".to_string());
        }
        if el.num_cars == 0 || el.num_cars > 24 {
            return Err("elevator_traffic.num_cars must be within 1..=24".to_string());
        }
        let df = check_finite_range("elevator_traffic.floor_height_m", el.floor_height_m, 2.5, 10.0)?;
        let v = check_finite_range("elevator_traffic.rated_speed_m_s", el.rated_speed_m_s, 0.5, 12.0)?;
        let t_door = check_finite_range("elevator_traffic.door_open_close_s", el.door_open_close_s, 2.0, 10.0)?;
        let t_p = check_finite_range("elevator_traffic.passenger_transfer_s", el.passenger_transfer_s, 0.8, 3.0)?;
        let accel = match el.acceleration_m_s2 {
            Some(a) => check_finite_range("elevator_traffic.acceleration_m_s2", a, 0.4, 2.0)?,
            None => 1.0_f64,
        };
        let jerk_term = match el.jerk_m_s3 {
            Some(j) => {
                let j_val = check_finite_range("elevator_traffic.jerk_m_s3", j, 0.5, 4.0)?;
                accel / j_val
            }
            None => 0.0_f64,
        };

        let btype = el.building_type.trim().to_ascii_lowercase();
        let (target_hc5, target_int) = match btype.as_str() {
            "office" => (12.0_f64, 30.0_f64),
            "residential" => (6.0_f64, 60.0_f64),
            "hotel" => (10.0_f64, 45.0_f64),
            _ => return Err("elevator_traffic.building_type must be one of office, residential, hotel".to_string()),
        };

        let n = f64::from(el.served_floors);
        let p = 0.8 * f64::from(el.car_capacity_persons);
        let mut h_sum = 0.0_f64;
        for i in 1..el.served_floors {
            h_sum += (f64::from(i) / n).powf(p);
        }
        let h_rev = n - h_sum;
        let s_stops = n * (1.0 - ((n - 1.0) / n).powf(p));
        let t_v = df / v;
        // CIBSE Guide D kinematic single-floor flight time t_f(1)
        let t_f1 = if df >= (v * v) / accel { df / v + v / accel } else { 2.0 * (df / accel).sqrt() } + jerk_term;
        let t_s = (t_door + (t_f1 - t_v)).max(t_door);
        let rtt = 2.0 * h_rev * t_v + (s_stops + 1.0) * t_s + 2.0 * p * t_p;
        let interval = rtt / f64::from(el.num_cars);
        let hc5_pct = (300.0 * p * f64::from(el.num_cars)) / (rtt * f64::from(el.population)) * 100.0;

        let mut violations = Vec::new();
        if hc5_pct < target_hc5 {
            violations.push(format!("5-minute up-peak handling capacity {hc5_pct:.2}% < {btype} target {target_hc5:.1}%"));
        }
        if interval > target_int {
            violations.push(format!("Up-peak interval {interval:.2}s exceeds {btype} maximum {target_int:.1}s"));
        }
        let compliant = violations.is_empty();
        total_violations += violations.len();
        overall_compliant &= compliant;

        Some(ElevatorTrafficResult {
            passengers_per_trip_p: round3(p),
            highest_reversal_floor_h: round3(h_rev),
            probable_stops_s: round3(s_stops),
            single_floor_flight_time_s: round3(t_f1),
            round_trip_time_s: round3(rtt),
            interval_s: round3(interval),
            hc5_pct: round3(hc5_pct),
            target_hc5_pct: target_hc5,
            target_max_interval_s: target_int,
            compliant,
            violations,
        })
    } else {
        None
    };

    let ada_ramp_result = if let Some(rm) = &req.ada_ramp {
        let rise = check_finite_range("ada_ramp.rise_mm", rm.rise_mm, 1.0, 5_000.0)?;
        let run = check_finite_range("ada_ramp.run_mm", rm.run_mm, 100.0, 100_000.0)?;
        let width = check_finite_range("ada_ramp.clear_width_mm", rm.clear_width_mm, 300.0, 10_000.0)?;
        let top_l = check_finite_range("ada_ramp.top_landing_mm", rm.top_landing_mm, 300.0, 10_000.0)?;
        let bot_l = check_finite_range("ada_ramp.bottom_landing_mm", rm.bottom_landing_mm, 300.0, 10_000.0)?;

        let slope_pct = (rise / run) * 100.0;
        let slope_ratio = run / rise;
        let mut violations = Vec::new();
        // ADA 2010 §405.2 max 1:12 (8.333%)
        if slope_ratio < 12.0 - 1e-6 {
            violations.push(format!("Ramp slope 1:{slope_ratio:.2} ({slope_pct:.2}%) exceeds ADA 2010 §405.2 1:12 max"));
        }
        if rise > 762.0 {
            violations.push(format!("Ramp run rise {rise:.1}mm exceeds ADA 2010 §405.6 762mm (30 in) maximum"));
        }
        if width < 915.0 {
            violations.push(format!("Ramp clear width {width:.1}mm < ADA 2010 §405.5 915mm (36 in) minimum"));
        }
        if top_l < 1525.0 || bot_l < 1525.0 {
            violations.push("Ramp top and bottom landings must be >= 1525mm (60 in) per ADA 2010 §405.7.3".to_string());
        }
        if rise > 152.0 && !rm.has_handrails {
            violations.push("Handrails required on both sides when ramp rise > 152mm (6 in) per ADA 2010 §405.8".to_string());
        }
        let compliant = violations.is_empty();
        total_violations += violations.len();
        overall_compliant &= compliant;

        Some(AdaRampResult { slope_pct: round3(slope_pct), slope_ratio_1_in: round3(slope_ratio), compliant, violations })
    } else {
        None
    };

    let ada_parking_result = if let Some(pk) = &req.ada_parking {
        if pk.total_spaces == 0 || pk.total_spaces > 100_000 {
            return Err("ada_parking.total_spaces must be within 1..=100000".to_string());
        }
        if pk.accessible_spaces > pk.total_spaces {
            return Err("ada_parking.accessible_spaces cannot exceed total_spaces".to_string());
        }
        if pk.van_accessible_spaces > pk.accessible_spaces {
            return Err("ada_parking.van_accessible_spaces cannot exceed accessible_spaces".to_string());
        }

        let min_acc = ada_min_accessible_spaces(pk.total_spaces);
        let min_van = min_acc.div_ceil(6);
        let mut violations = Vec::new();
        if pk.accessible_spaces < min_acc {
            violations.push(format!(
                "Accessible spaces {} < ADA 2010 Table 208.2 minimum {} for {} total spaces",
                pk.accessible_spaces, min_acc, pk.total_spaces
            ));
        }
        if pk.van_accessible_spaces < min_van {
            violations.push(format!(
                "Van-accessible spaces {} < ADA 2010 §208.2.4 minimum {} (1 per 6 accessible spaces)",
                pk.van_accessible_spaces, min_van
            ));
        }
        let compliant = violations.is_empty();
        total_violations += violations.len();
        overall_compliant &= compliant;

        Some(AdaParkingResult { min_accessible_required: min_acc, min_van_required: min_van, compliant, violations })
    } else {
        None
    };

    Ok(VerticalTransportAdaResponse {
        site_name,
        overall_compliant,
        elevator_result,
        ada_ramp_result,
        ada_parking_result,
        total_violations,
    })
}

pub(crate) async fn api_vertical_transport_ada_audit(
    State(state): State<StudioState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let req: VerticalTransportAdaRequest = match serde_json::from_slice(&body) {
        Ok(r) => r,
        Err(e) => {
            return Ok(json_no_store(StatusCode::BAD_REQUEST, serde_json::json!({ "error": format!("Invalid JSON: {e}") })));
        }
    };
    let res = tokio::task::spawn_blocking(move || compute_vertical_transport_ada(&req))
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("worker error: {e}")))?;
    match res {
        Ok(out) => Ok(json_no_store(StatusCode::OK, serde_json::json!(out))),
        Err(msg) => Ok(json_no_store(StatusCode::BAD_REQUEST, serde_json::json!({ "error": msg }))),
    }
}
