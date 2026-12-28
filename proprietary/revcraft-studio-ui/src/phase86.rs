//! Phase 86: Revit Structural Seismic, Wind-Load & Foundation Engineering Suite
//! (258 -> 261 MCP tools).
//!
//! - SM #259: Seismic Base Shear & Drift Analysis (`revcraft_manage_seismic_analysis`,
//!   `GET/POST/DELETE /api/studio/structural-loads/seismic`) — ASCE 7-22 Ch. 12 ELF
//!   ($T_a$, $C_u T_a$, $C_s$, $V = C_s W$, SDC A–F, system permissions, inelastic story drift).
//! - WL #260: MWFRS & Cladding Wind Pressure (`revcraft_manage_wind_loads`,
//!   `GET/POST/DELETE /api/studio/structural-loads/wind`) — ASCE 7-22 Ch. 26–30
//!   ($K_z$, $K_e$, $q_h$, MWFRS net & C&C corner Zone 5 log-interpolated envelope pressures).
//! - FN #261: Shallow/Deep Foundation Bearing Capacity, Settlement & Pile Group Design
//!   (`revcraft_manage_foundation_design`, `GET/POST/DELETE /api/studio/structural-loads/foundations`)
//!   — ACI 318-19 punching shear ($\phi = 0.75$, size-effect $\lambda_s$ from repo-local
//!   `structural-fea-code-design` skill) + IBC Ch. 18 Meyerhof bearing, elastic settlement,
//!   and Converse-Labarre pile group efficiency.

use axum::{
    Json,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
};
use revcraft_cloud_workshare::Role;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{StudioCommand, StudioState, require_studio_role};

pub(crate) const MAX_SEISMIC_ANALYSES: usize = 512;
pub(crate) const MAX_WIND_LOADS: usize = 512;
pub(crate) const MAX_FOUNDATION_DESIGNS: usize = 512;

fn validate_text(raw: &str, label: &str) -> Result<String, (StatusCode, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 128 {
        return Err((StatusCode::BAD_REQUEST, format!("{label} must be 1..=128 characters")));
    }
    if trimmed.bytes().any(|b| b < 0x20 || b == 0x7F) {
        return Err((StatusCode::BAD_REQUEST, format!("{label} contains invalid control characters")));
    }
    Ok(trimmed.to_string())
}

fn check_finite_range(val: f64, min: f64, max: f64, label: &str) -> Result<f64, (StatusCode, String)> {
    if !val.is_finite() || val < min || val > max {
        return Err((StatusCode::BAD_REQUEST, format!("{label} must be finite and within [{min}, {max}]")));
    }
    Ok(val)
}

fn ensure_editor(role: Role) -> Result<(), (StatusCode, String)> {
    if !role.can_edit() {
        return Err((StatusCode::FORBIDDEN, "Editor or Admin role required".into()));
    }
    Ok(())
}

// ============================================================================
// Named Engineering Parameter Structs (keeps clippy::type_complexity clean)
// ============================================================================

struct SeismicSystemParams {
    canonical: &'static str,
    r_factor: f64,
    omega_0: f64,
    cd_factor: f64,
    ct_metric: f64,
    x_exp: f64,
    permitted_in_sdc_def: bool,
}

struct RiskCategoryParams {
    canonical: &'static str,
    importance_ie: f64,
    allowable_drift_ratio: f64,
    is_risk_iv: bool,
}

struct ExposureParams {
    canonical: &'static str,
    alpha: f64,
    zg_m: f64,
    z_min_m: f64,
}

struct EnclosureParams {
    canonical: &'static str,
    gcpi: f64,
}

fn risk_category_params(raw: &str) -> Result<RiskCategoryParams, (StatusCode, String)> {
    match raw.trim().to_ascii_uppercase().as_str() {
        "I" => Ok(RiskCategoryParams { canonical: "I", importance_ie: 1.0, allowable_drift_ratio: 0.020, is_risk_iv: false }),
        "II" => Ok(RiskCategoryParams { canonical: "II", importance_ie: 1.0, allowable_drift_ratio: 0.020, is_risk_iv: false }),
        "III" => Ok(RiskCategoryParams { canonical: "III", importance_ie: 1.25, allowable_drift_ratio: 0.015, is_risk_iv: false }),
        "IV" => Ok(RiskCategoryParams { canonical: "IV", importance_ie: 1.50, allowable_drift_ratio: 0.010, is_risk_iv: true }),
        _ => Err((StatusCode::BAD_REQUEST, "risk_category must be I, II, III, or IV".into())),
    }
}

fn seismic_system_params(raw: &str) -> Result<SeismicSystemParams, (StatusCode, String)> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "special_rc_moment_frame" => Ok(SeismicSystemParams {
            canonical: "special_rc_moment_frame",
            r_factor: 8.0,
            omega_0: 3.0,
            cd_factor: 5.5,
            ct_metric: 0.0466,
            x_exp: 0.90,
            permitted_in_sdc_def: true,
        }),
        "special_steel_moment_frame" => Ok(SeismicSystemParams {
            canonical: "special_steel_moment_frame",
            r_factor: 8.0,
            omega_0: 3.0,
            cd_factor: 5.5,
            ct_metric: 0.0724,
            x_exp: 0.80,
            permitted_in_sdc_def: true,
        }),
        "special_rc_shear_wall" => Ok(SeismicSystemParams {
            canonical: "special_rc_shear_wall",
            r_factor: 5.0,
            omega_0: 2.5,
            cd_factor: 5.0,
            ct_metric: 0.0488,
            x_exp: 0.75,
            permitted_in_sdc_def: true,
        }),
        "steel_eccentrically_braced" => Ok(SeismicSystemParams {
            canonical: "steel_eccentrically_braced",
            r_factor: 8.0,
            omega_0: 2.0,
            cd_factor: 4.0,
            ct_metric: 0.0731,
            x_exp: 0.75,
            permitted_in_sdc_def: true,
        }),
        "steel_special_concentrically_braced" => Ok(SeismicSystemParams {
            canonical: "steel_special_concentrically_braced",
            r_factor: 6.0,
            omega_0: 2.0,
            cd_factor: 5.0,
            ct_metric: 0.0488,
            x_exp: 0.75,
            permitted_in_sdc_def: true,
        }),
        "ordinary_rc_shear_wall" => Ok(SeismicSystemParams {
            canonical: "ordinary_rc_shear_wall",
            r_factor: 4.0,
            omega_0: 2.5,
            cd_factor: 4.0,
            ct_metric: 0.0488,
            x_exp: 0.75,
            permitted_in_sdc_def: false,
        }),
        _ => Err((
            StatusCode::BAD_REQUEST,
            "structural_system must be special_rc_moment_frame, special_steel_moment_frame, special_rc_shear_wall, steel_eccentrically_braced, steel_special_concentrically_braced, or ordinary_rc_shear_wall".into(),
        )),
    }
}

fn determine_sdc(sds_g: f64, sd1_g: f64, s1_g: f64, is_risk_iv: bool) -> &'static str {
    if s1_g >= 0.75 {
        return if is_risk_iv { "F" } else { "E" };
    }
    let sdc_sds = if sds_g < 0.167 {
        0
    } else if sds_g < 0.33 {
        if is_risk_iv { 2 } else { 1 }
    } else if sds_g < 0.50 {
        if is_risk_iv { 3 } else { 2 }
    } else {
        3
    };
    let sdc_sd1 = if sd1_g < 0.067 {
        0
    } else if sd1_g < 0.133 {
        if is_risk_iv { 2 } else { 1 }
    } else if sd1_g < 0.20 {
        if is_risk_iv { 3 } else { 2 }
    } else {
        3
    };
    match sdc_sds.max(sdc_sd1) {
        0 => "A",
        1 => "B",
        2 => "C",
        _ => "D",
    }
}

fn cu_upper_period_coeff(sd1_g: f64) -> f64 {
    // ASCE 7-22 Table 12.8-1 linear interpolation across tabulated SD1 breakpoints
    if sd1_g >= 0.30 {
        1.40
    } else if sd1_g >= 0.20 {
        1.50 - 0.10 * ((sd1_g - 0.20) / 0.10)
    } else if sd1_g >= 0.15 {
        1.60 - 0.10 * ((sd1_g - 0.15) / 0.05)
    } else if sd1_g >= 0.10 {
        1.70 - 0.10 * ((sd1_g - 0.10) / 0.05)
    } else {
        1.70
    }
}

fn exposure_params(raw: &str) -> Result<ExposureParams, (StatusCode, String)> {
    // ASCE 7-22 Table 26.11-1 / Table 26.10-1 atmospheric boundary layer constants (SI)
    match raw.trim().to_ascii_uppercase().as_str() {
        "B" => Ok(ExposureParams { canonical: "B", alpha: 7.5, zg_m: 975.36, z_min_m: 9.14 }),
        "C" => Ok(ExposureParams { canonical: "C", alpha: 9.8, zg_m: 755.90, z_min_m: 4.57 }),
        "D" => Ok(ExposureParams { canonical: "D", alpha: 11.5, zg_m: 594.36, z_min_m: 2.13 }),
        _ => Err((StatusCode::BAD_REQUEST, "exposure_category must be B, C, or D".into())),
    }
}

fn enclosure_params(raw: &str) -> Result<EnclosureParams, (StatusCode, String)> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "enclosed" => Ok(EnclosureParams { canonical: "enclosed", gcpi: 0.18 }),
        "partially_enclosed" => Ok(EnclosureParams { canonical: "partially_enclosed", gcpi: 0.55 }),
        "open" => Ok(EnclosureParams { canonical: "open", gcpi: 0.0 }),
        _ => Err((StatusCode::BAD_REQUEST, "enclosure_class must be enclosed, partially_enclosed, or open".into())),
    }
}

fn default_risk_category() -> String {
    "II".to_string()
}
fn default_structural_system() -> String {
    "special_rc_moment_frame".to_string()
}
fn default_tl_sec() -> f64 {
    8.0
}
fn default_fail_closed_drift_mm() -> f64 {
    500.0
}
fn default_exposure_category() -> String {
    "C".to_string()
}
fn default_enclosure_class() -> String {
    "enclosed".to_string()
}
fn default_k_zt() -> f64 {
    1.0
}
fn default_k_d() -> f64 {
    0.85
}
fn default_gust_g() -> f64 {
    0.85
}
fn default_cladding_area_m2() -> f64 {
    2.0
}
fn default_foundation_type() -> String {
    "spread_footing".to_string()
}
fn default_column_width_m() -> f64 {
    0.45
}
fn default_concrete_fc_mpa() -> f64 {
    28.0
}
fn default_soil_modulus_mpa() -> f64 {
    25.0
}
fn default_max_settlement_mm() -> f64 {
    25.0
}
fn default_one_u32() -> u32 {
    1
}
fn default_pile_diameter_m() -> f64 {
    0.45
}
fn default_pile_spacing_m() -> f64 {
    1.35
}

// ============================================================================
// 1. SM #259: Seismic Base Shear & Drift Analysis (ASCE 7-22 Ch. 12)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateSeismicAnalysisRequest {
    pub(crate) name: String,
    #[serde(default = "default_risk_category")]
    pub(crate) risk_category: String,
    #[serde(default = "default_structural_system")]
    pub(crate) structural_system: String,
    pub(crate) sds_g: f64,
    pub(crate) sd1_g: f64,
    #[serde(default)]
    pub(crate) s1_g: f64,
    #[serde(default = "default_tl_sec")]
    pub(crate) long_period_tl_sec: f64,
    pub(crate) building_height_m: f64,
    pub(crate) story_height_m: f64,
    pub(crate) seismic_weight_kn: f64,
    #[serde(default)]
    pub(crate) computed_period_sec: Option<f64>,
    #[serde(default = "default_fail_closed_drift_mm")]
    pub(crate) elastic_story_drift_mm: f64,
    #[serde(default)]
    pub(crate) locked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct SeismicAnalysisRecord {
    pub(crate) id: u32,
    pub(crate) name: String,
    pub(crate) risk_category: String,
    pub(crate) structural_system: String,
    pub(crate) seismic_design_category: String,
    pub(crate) importance_factor_ie: f64,
    pub(crate) r_factor: f64,
    pub(crate) omega_0: f64,
    pub(crate) cd_factor: f64,
    pub(crate) approx_period_ta_sec: f64,
    pub(crate) design_period_t_sec: f64,
    pub(crate) seismic_response_coeff_cs: f64,
    pub(crate) base_shear_kn: f64,
    pub(crate) inelastic_story_drift_mm: f64,
    pub(crate) allowable_story_drift_mm: f64,
    pub(crate) drift_ratio: f64,
    pub(crate) system_permitted_in_sdc: bool,
    pub(crate) drift_ok: bool,
    pub(crate) code_compliant: bool,
    pub(crate) locked: bool,
}

fn build_seismic_analysis(id: u32, req: &CreateSeismicAnalysisRequest) -> Result<SeismicAnalysisRecord, (StatusCode, String)> {
    let name = validate_text(&req.name, "name")?;
    let risk = risk_category_params(&req.risk_category)?;
    let sys = seismic_system_params(&req.structural_system)?;
    let sds_g = check_finite_range(req.sds_g, 0.01, 4.0, "sds_g")?;
    let sd1_g = check_finite_range(req.sd1_g, 0.005, 2.5, "sd1_g")?;
    let s1_g = check_finite_range(req.s1_g, 0.0, 2.5, "s1_g")?;
    let tl_sec = check_finite_range(req.long_period_tl_sec, 4.0, 16.0, "long_period_tl_sec")?;
    let h_m = check_finite_range(req.building_height_m, 2.5, 600.0, "building_height_m")?;
    let hsx_m = check_finite_range(req.story_height_m, 2.4, 20.0, "story_height_m")?;
    if hsx_m > h_m + 1e-6 {
        return Err((StatusCode::BAD_REQUEST, "story_height_m cannot exceed building_height_m".into()));
    }
    let w_kn = check_finite_range(req.seismic_weight_kn, 10.0, 50_000_000.0, "seismic_weight_kn")?;
    let elastic_drift_mm = check_finite_range(req.elastic_story_drift_mm, 0.0, 5000.0, "elastic_story_drift_mm")?;

    let sdc = determine_sdc(sds_g, sd1_g, s1_g, risk.is_risk_iv);
    let system_permitted_in_sdc = match sdc {
        "D" | "E" | "F" => sys.permitted_in_sdc_def,
        _ => true,
    };

    let ta_sec = sys.ct_metric * h_m.powf(sys.x_exp);
    let cu = cu_upper_period_coeff(sd1_g);
    let design_t_sec = if let Some(t_comp) = req.computed_period_sec {
        let t_val = check_finite_range(t_comp, 0.05, 20.0, "computed_period_sec")?;
        t_val.min(cu * ta_sec)
    } else {
        ta_sec
    };

    let r_over_ie = sys.r_factor / risk.importance_ie;
    let cs_base = sds_g / r_over_ie;
    let cs_max = if design_t_sec <= tl_sec {
        sd1_g / (design_t_sec * r_over_ie)
    } else {
        (sd1_g * tl_sec) / (design_t_sec * design_t_sec * r_over_ie)
    };
    let mut cs_min = (0.044 * sds_g * risk.importance_ie).max(0.01);
    if s1_g >= 0.60 {
        cs_min = cs_min.max((0.5 * s1_g) / r_over_ie);
    }
    let cs = cs_base.min(cs_max).max(cs_min);
    let base_shear_kn = cs * w_kn;

    let inelastic_story_drift_mm = (sys.cd_factor * elastic_drift_mm) / risk.importance_ie;
    let allowable_story_drift_mm = risk.allowable_drift_ratio * hsx_m * 1000.0;
    let drift_ratio = inelastic_story_drift_mm / (hsx_m * 1000.0);
    let drift_ok = inelastic_story_drift_mm <= allowable_story_drift_mm + 1e-6;
    let code_compliant = system_permitted_in_sdc && drift_ok;

    Ok(SeismicAnalysisRecord {
        id,
        name,
        risk_category: risk.canonical.to_string(),
        structural_system: sys.canonical.to_string(),
        seismic_design_category: sdc.to_string(),
        importance_factor_ie: risk.importance_ie,
        r_factor: sys.r_factor,
        omega_0: sys.omega_0,
        cd_factor: sys.cd_factor,
        approx_period_ta_sec: (ta_sec * 1000.0).round() / 1000.0,
        design_period_t_sec: (design_t_sec * 1000.0).round() / 1000.0,
        seismic_response_coeff_cs: (cs * 10000.0).round() / 10000.0,
        base_shear_kn: (base_shear_kn * 100.0).round() / 100.0,
        inelastic_story_drift_mm: (inelastic_story_drift_mm * 100.0).round() / 100.0,
        allowable_story_drift_mm: (allowable_story_drift_mm * 100.0).round() / 100.0,
        drift_ratio: (drift_ratio * 100000.0).round() / 100000.0,
        system_permitted_in_sdc,
        drift_ok,
        code_compliant,
        locked: req.locked,
    })
}

pub(crate) fn create_seismic_analysis_inner(
    state: &StudioState,
    req: &CreateSeismicAnalysisRequest,
) -> Result<SeismicAnalysisRecord, (StatusCode, String)> {
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".into()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".into()))?;
    if cat.seismic_analyses.len() >= MAX_SEISMIC_ANALYSES {
        return Err((StatusCode::BAD_REQUEST, format!("Maximum {MAX_SEISMIC_ANALYSES} seismic analyses reached")));
    }
    let next_id = cat
        .seismic_analyses
        .iter()
        .map(|r| r.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "Seismic analysis ID overflow".into()))?;
    let rec = build_seismic_analysis(next_id, req)?;
    let before = cat.seismic_analyses.clone();
    cat.seismic_analyses.push(rec.clone());
    let after = cat.seismic_analyses.clone();
    hist.push_undo(StudioCommand::SetSeismicAnalyses { before, after });
    Ok(rec)
}

pub(crate) fn delete_seismic_analysis_inner(state: &StudioState, id: u32) -> Result<SeismicAnalysisRecord, (StatusCode, String)> {
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".into()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".into()))?;
    let pos = cat
        .seismic_analyses
        .iter()
        .position(|r| r.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("Seismic analysis {id} not found")))?;
    if cat.seismic_analyses[pos].locked {
        return Err((StatusCode::CONFLICT, format!("Seismic analysis {id} is locked")));
    }
    let before = cat.seismic_analyses.clone();
    let removed = cat.seismic_analyses.remove(pos);
    let after = cat.seismic_analyses.clone();
    hist.push_undo(StudioCommand::SetSeismicAnalyses { before, after });
    Ok(removed)
}

pub(crate) async fn api_list_seismic_analyses(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".into()))?;
    Ok(Json(json!({ "seismic_analyses": cat.seismic_analyses, "count": cat.seismic_analyses.len() })))
}

pub(crate) async fn api_create_seismic_analysis(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateSeismicAnalysisRequest>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let rec = create_seismic_analysis_inner(&state, &req)?;
    Ok((StatusCode::CREATED, Json(json!({ "seismic_analysis": rec }))))
}

pub(crate) async fn api_delete_seismic_analysis(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let removed = delete_seismic_analysis_inner(&state, id)?;
    Ok(Json(json!({ "deleted": removed })))
}

// ============================================================================
// 2. WL #260: MWFRS & Cladding Wind Pressure (ASCE 7-22 Ch. 26-30)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateWindLoadRequest {
    pub(crate) name: String,
    #[serde(default = "default_exposure_category")]
    pub(crate) exposure_category: String,
    #[serde(default = "default_enclosure_class")]
    pub(crate) enclosure_class: String,
    pub(crate) basic_wind_speed_m_s: f64,
    pub(crate) mean_roof_height_m: f64,
    #[serde(default)]
    pub(crate) elevation_m: f64,
    #[serde(default = "default_k_zt")]
    pub(crate) k_zt: f64,
    #[serde(default = "default_k_d")]
    pub(crate) k_d: f64,
    #[serde(default = "default_gust_g")]
    pub(crate) gust_effect_g: f64,
    #[serde(default = "default_cladding_area_m2")]
    pub(crate) cladding_effective_area_m2: f64,
    #[serde(default)]
    pub(crate) mwfrs_design_capacity_kpa: f64,
    #[serde(default)]
    pub(crate) cladding_design_capacity_kpa: f64,
    #[serde(default)]
    pub(crate) locked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct WindLoadRecord {
    pub(crate) id: u32,
    pub(crate) name: String,
    pub(crate) exposure_category: String,
    pub(crate) enclosure_class: String,
    pub(crate) basic_wind_speed_m_s: f64,
    pub(crate) mean_roof_height_m: f64,
    pub(crate) kz_exposure_coeff: f64,
    pub(crate) ke_elevation_factor: f64,
    pub(crate) velocity_pressure_qh_kpa: f64,
    pub(crate) mwfrs_net_pressure_kpa: f64,
    pub(crate) cladding_envelope_pressure_kpa: f64,
    pub(crate) mwfrs_design_capacity_kpa: f64,
    pub(crate) cladding_design_capacity_kpa: f64,
    pub(crate) mwfrs_ok: bool,
    pub(crate) cladding_ok: bool,
    pub(crate) code_compliant: bool,
    pub(crate) locked: bool,
}

fn build_wind_load(id: u32, req: &CreateWindLoadRequest) -> Result<WindLoadRecord, (StatusCode, String)> {
    let name = validate_text(&req.name, "name")?;
    let exp = exposure_params(&req.exposure_category)?;
    let enc = enclosure_params(&req.enclosure_class)?;
    let v_m_s = check_finite_range(req.basic_wind_speed_m_s, 20.0, 110.0, "basic_wind_speed_m_s")?;
    let h_m = check_finite_range(req.mean_roof_height_m, 3.0, 500.0, "mean_roof_height_m")?;
    let elev_m = check_finite_range(req.elevation_m, -100.0, 4500.0, "elevation_m")?;
    let k_zt = check_finite_range(req.k_zt, 1.0, 3.0, "k_zt")?;
    let k_d = check_finite_range(req.k_d, 0.75, 1.0, "k_d")?;
    let g_factor = check_finite_range(req.gust_effect_g, 0.80, 1.50, "gust_effect_g")?;
    let area_m2 = check_finite_range(req.cladding_effective_area_m2, 0.1, 200.0, "cladding_effective_area_m2")?;
    let mwfrs_cap = check_finite_range(req.mwfrs_design_capacity_kpa, 0.0, 50.0, "mwfrs_design_capacity_kpa")?;
    let cc_cap = check_finite_range(req.cladding_design_capacity_kpa, 0.0, 50.0, "cladding_design_capacity_kpa")?;

    let z_eff = h_m.clamp(exp.z_min_m, exp.zg_m);
    let kz = 2.41 * (z_eff / exp.zg_m).powf(2.0 / exp.alpha);
    let ke = (-0.000119 * elev_m.max(0.0)).exp();
    let qh_kpa = 0.613 * kz * k_zt * k_d * ke * v_m_s * v_m_s / 1000.0;

    let mwfrs_net = (qh_kpa * g_factor * (0.8 + 0.5)).max(0.77);

    let a_clamped = area_m2.clamp(0.93, 46.5);
    let frac = (a_clamped.log10() - 0.93_f64.log10()) / (46.5_f64.log10() - 0.93_f64.log10());
    let gcp_abs = 1.4 - 0.6 * frac;
    let cc_env = (qh_kpa * (gcp_abs + enc.gcpi)).max(0.77);

    let mwfrs_ok = mwfrs_cap >= mwfrs_net - 1e-6;
    let cladding_ok = cc_cap >= cc_env - 1e-6;
    let code_compliant = mwfrs_ok && cladding_ok;

    Ok(WindLoadRecord {
        id,
        name,
        exposure_category: exp.canonical.to_string(),
        enclosure_class: enc.canonical.to_string(),
        basic_wind_speed_m_s: v_m_s,
        mean_roof_height_m: h_m,
        kz_exposure_coeff: (kz * 1000.0).round() / 1000.0,
        ke_elevation_factor: (ke * 1000.0).round() / 1000.0,
        velocity_pressure_qh_kpa: (qh_kpa * 1000.0).round() / 1000.0,
        mwfrs_net_pressure_kpa: (mwfrs_net * 1000.0).round() / 1000.0,
        cladding_envelope_pressure_kpa: (cc_env * 1000.0).round() / 1000.0,
        mwfrs_design_capacity_kpa: mwfrs_cap,
        cladding_design_capacity_kpa: cc_cap,
        mwfrs_ok,
        cladding_ok,
        code_compliant,
        locked: req.locked,
    })
}

pub(crate) fn create_wind_load_inner(state: &StudioState, req: &CreateWindLoadRequest) -> Result<WindLoadRecord, (StatusCode, String)> {
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".into()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".into()))?;
    if cat.wind_loads.len() >= MAX_WIND_LOADS {
        return Err((StatusCode::BAD_REQUEST, format!("Maximum {MAX_WIND_LOADS} wind load analyses reached")));
    }
    let next_id = cat
        .wind_loads
        .iter()
        .map(|r| r.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "Wind load ID overflow".into()))?;
    let rec = build_wind_load(next_id, req)?;
    let before = cat.wind_loads.clone();
    cat.wind_loads.push(rec.clone());
    let after = cat.wind_loads.clone();
    hist.push_undo(StudioCommand::SetWindLoads { before, after });
    Ok(rec)
}

pub(crate) fn delete_wind_load_inner(state: &StudioState, id: u32) -> Result<WindLoadRecord, (StatusCode, String)> {
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".into()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".into()))?;
    let pos = cat.wind_loads.iter().position(|r| r.id == id).ok_or_else(|| (StatusCode::NOT_FOUND, format!("Wind load {id} not found")))?;
    if cat.wind_loads[pos].locked {
        return Err((StatusCode::CONFLICT, format!("Wind load {id} is locked")));
    }
    let before = cat.wind_loads.clone();
    let removed = cat.wind_loads.remove(pos);
    let after = cat.wind_loads.clone();
    hist.push_undo(StudioCommand::SetWindLoads { before, after });
    Ok(removed)
}

pub(crate) async fn api_list_wind_loads(State(state): State<StudioState>, headers: HeaderMap) -> Result<Json<Value>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".into()))?;
    Ok(Json(json!({ "wind_loads": cat.wind_loads, "count": cat.wind_loads.len() })))
}

pub(crate) async fn api_create_wind_load(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateWindLoadRequest>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let rec = create_wind_load_inner(&state, &req)?;
    Ok((StatusCode::CREATED, Json(json!({ "wind_load": rec }))))
}

pub(crate) async fn api_delete_wind_load(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let removed = delete_wind_load_inner(&state, id)?;
    Ok(Json(json!({ "deleted": removed })))
}

// ============================================================================
// 3. FN #261: Shallow/Deep Foundation Bearing, Settlement & Pile Group Design
//    (ACI 318-19 / IBC Ch. 18)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateFoundationDesignRequest {
    pub(crate) name: String,
    #[serde(default = "default_foundation_type")]
    pub(crate) foundation_type: String,
    pub(crate) service_axial_load_kn: f64,
    pub(crate) factored_axial_load_kn: f64,
    #[serde(default)]
    pub(crate) service_moment_kn_m: f64,
    pub(crate) footing_width_m: f64,
    pub(crate) footing_length_m: f64,
    pub(crate) footing_thickness_m: f64,
    #[serde(default = "default_column_width_m")]
    pub(crate) column_width_m: f64,
    #[serde(default = "default_concrete_fc_mpa")]
    pub(crate) concrete_fc_mpa: f64,
    #[serde(default)]
    pub(crate) allowable_bearing_kpa: f64,
    #[serde(default = "default_soil_modulus_mpa")]
    pub(crate) soil_modulus_mpa: f64,
    #[serde(default = "default_max_settlement_mm")]
    pub(crate) max_settlement_mm: f64,
    #[serde(default)]
    pub(crate) pile_count: u32,
    #[serde(default = "default_one_u32")]
    pub(crate) pile_rows: u32,
    #[serde(default = "default_one_u32")]
    pub(crate) pile_cols: u32,
    #[serde(default = "default_pile_diameter_m")]
    pub(crate) pile_diameter_m: f64,
    #[serde(default = "default_pile_spacing_m")]
    pub(crate) pile_spacing_m: f64,
    #[serde(default)]
    pub(crate) single_pile_allowable_kn: f64,
    #[serde(default)]
    pub(crate) locked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct FoundationDesignRecord {
    pub(crate) id: u32,
    pub(crate) name: String,
    pub(crate) foundation_type: String,
    pub(crate) service_axial_load_kn: f64,
    pub(crate) factored_axial_load_kn: f64,
    pub(crate) max_bearing_pressure_kpa: f64,
    pub(crate) pile_group_efficiency: f64,
    pub(crate) pile_group_allowable_kn: f64,
    pub(crate) estimated_settlement_mm: f64,
    pub(crate) punching_shear_demand_kn: f64,
    pub(crate) punching_shear_capacity_kn: f64,
    pub(crate) bearing_ok: bool,
    pub(crate) settlement_ok: bool,
    pub(crate) punching_shear_ok: bool,
    pub(crate) code_compliant: bool,
    pub(crate) locked: bool,
}

fn build_foundation_design(id: u32, req: &CreateFoundationDesignRequest) -> Result<FoundationDesignRecord, (StatusCode, String)> {
    let name = validate_text(&req.name, "name")?;
    let ftype = match req.foundation_type.trim().to_ascii_lowercase().as_str() {
        "spread_footing" => "spread_footing",
        "mat_foundation" => "mat_foundation",
        "driven_pile_group" => "driven_pile_group",
        "drilled_shaft_group" => "drilled_shaft_group",
        _ => {
            return Err((
                StatusCode::BAD_REQUEST,
                "foundation_type must be spread_footing, mat_foundation, driven_pile_group, or drilled_shaft_group".into(),
            ));
        }
    };
    let ps_kn = check_finite_range(req.service_axial_load_kn, 10.0, 500_000.0, "service_axial_load_kn")?;
    let pu_kn = check_finite_range(req.factored_axial_load_kn, 10.0, 800_000.0, "factored_axial_load_kn")?;
    if pu_kn < ps_kn - 1e-6 {
        return Err((StatusCode::BAD_REQUEST, "factored_axial_load_kn must be >= service_axial_load_kn".into()));
    }
    let ms_kn_m = check_finite_range(req.service_moment_kn_m, 0.0, 200_000.0, "service_moment_kn_m")?;
    let width_m = check_finite_range(req.footing_width_m, 0.5, 100.0, "footing_width_m")?;
    let length_m = check_finite_range(req.footing_length_m, 0.5, 100.0, "footing_length_m")?;
    let thickness_m = check_finite_range(req.footing_thickness_m, 0.25, 6.0, "footing_thickness_m")?;
    let col_w_m = check_finite_range(req.column_width_m, 0.20, 5.0, "column_width_m")?;
    if col_w_m >= width_m || col_w_m >= length_m {
        return Err((StatusCode::BAD_REQUEST, "column_width_m must be strictly smaller than footing width and length".into()));
    }
    let fc_mpa = check_finite_range(req.concrete_fc_mpa, 17.0, 80.0, "concrete_fc_mpa")?;
    let allow_bearing_kpa = check_finite_range(req.allowable_bearing_kpa, 0.0, 5000.0, "allowable_bearing_kpa")?;
    let es_mpa = check_finite_range(req.soil_modulus_mpa, 2.0, 2000.0, "soil_modulus_mpa")?;
    let max_settle_mm = check_finite_range(req.max_settlement_mm, 5.0, 150.0, "max_settlement_mm")?;

    let d_m = (thickness_m - 0.075).max(0.15);
    let d_mm = d_m * 1000.0;
    let lambda_s = (2.0 / (1.0 + 0.004 * d_mm)).sqrt().min(1.0);
    let b0_m = 4.0 * (col_w_m + d_m);
    let crit_area_m2 = (col_w_m + d_m) * (col_w_m + d_m);
    let footing_area_m2 = width_m * length_m;
    let vu_punching_kn = pu_kn * (1.0 - (crit_area_m2 / footing_area_m2).min(0.95));
    // ACI 318-19 Table 22.6.5.2 (interior column alpha_s = 40): least of 0.33 and (0.17 + 0.083*alpha_s*d/b0)
    let vc_coeff = 0.33_f64.min(0.17 + 0.083 * 40.0 * (d_m / b0_m));
    let phi_vc_kn = 0.75 * (vc_coeff * lambda_s * fc_mpa.sqrt() * 1000.0) * b0_m * d_m;
    let punching_shear_ok = phi_vc_kn >= vu_punching_kn - 1e-6;

    let is_deep = matches!(ftype, "driven_pile_group" | "drilled_shaft_group");
    let (max_bearing_kpa, pile_eff, pile_group_allow_kn, settle_mm, bearing_ok) = if !is_deep {
        let ecc_m = ms_kn_m / ps_kn;
        let kern_ok = ecc_m <= length_m / 6.0 + 1e-6;
        let q_avg = ps_kn / footing_area_m2;
        let q_max = if kern_ok {
            q_avg * (1.0 + 6.0 * ecc_m / length_m)
        } else if ecc_m < length_m / 2.0 - 1e-3 {
            (2.0 * ps_kn) / (3.0 * width_m * (length_m / 2.0 - ecc_m))
        } else {
            f64::MAX
        };
        let b_ok = allow_bearing_kpa > 0.0 && kern_ok && q_max <= allow_bearing_kpa + 1e-6;
        let settle = (q_avg / (es_mpa * 1000.0)) * width_m * (1.0 - 0.09) * 0.88 * 1000.0;
        (q_max.min(1e9), 1.0, 0.0, settle, b_ok)
    } else {
        if req.pile_count == 0 || req.pile_count > 400 {
            return Err((StatusCode::BAD_REQUEST, "pile_count must be 1..=400 for deep pile/shaft groups".into()));
        }
        if req.pile_rows == 0 || req.pile_cols == 0 || req.pile_rows.saturating_mul(req.pile_cols) != req.pile_count {
            return Err((StatusCode::BAD_REQUEST, "pile_rows * pile_cols must equal pile_count".into()));
        }
        let d_pile = check_finite_range(req.pile_diameter_m, 0.15, 3.0, "pile_diameter_m")?;
        let s_pile = check_finite_range(req.pile_spacing_m, 0.30, 15.0, "pile_spacing_m")?;
        let q_single = check_finite_range(req.single_pile_allowable_kn, 0.0, 50_000.0, "single_pile_allowable_kn")?;

        let spacing_ok = s_pile >= 2.5 * d_pile - 1e-6;
        let eff = if req.pile_count == 1 {
            1.0
        } else {
            let m = req.pile_rows as f64;
            let n = req.pile_cols as f64;
            let theta_deg = (d_pile / s_pile).atan().to_degrees();
            (1.0 - (theta_deg / 90.0) * (((n - 1.0) * m + (m - 1.0) * n) / (m * n))).clamp(0.40, 1.0)
        };
        let q_group = eff * (req.pile_count as f64) * q_single;
        let b_ok = spacing_ok && q_single > 0.0 && ps_kn <= q_group + 1e-6;
        let bg = ((req.pile_rows - 1) as f64) * s_pile + d_pile;
        let lg = ((req.pile_cols - 1) as f64) * s_pile + d_pile;
        let q_eq = ps_kn / (bg * lg);
        let settle = (q_eq / (es_mpa * 1000.0)) * bg.min(lg) * (1.0 - 0.09) * 0.65 * 1000.0;
        (q_eq, eff, q_group, settle, b_ok)
    };

    let settlement_ok = settle_mm <= max_settle_mm + 1e-6;
    let code_compliant = bearing_ok && settlement_ok && punching_shear_ok;

    Ok(FoundationDesignRecord {
        id,
        name,
        foundation_type: ftype.to_string(),
        service_axial_load_kn: ps_kn,
        factored_axial_load_kn: pu_kn,
        max_bearing_pressure_kpa: (max_bearing_kpa * 100.0).round() / 100.0,
        pile_group_efficiency: (pile_eff * 1000.0).round() / 1000.0,
        pile_group_allowable_kn: (pile_group_allow_kn * 100.0).round() / 100.0,
        estimated_settlement_mm: (settle_mm * 100.0).round() / 100.0,
        punching_shear_demand_kn: (vu_punching_kn * 100.0).round() / 100.0,
        punching_shear_capacity_kn: (phi_vc_kn * 100.0).round() / 100.0,
        bearing_ok,
        settlement_ok,
        punching_shear_ok,
        code_compliant,
        locked: req.locked,
    })
}

pub(crate) fn create_foundation_design_inner(
    state: &StudioState,
    req: &CreateFoundationDesignRequest,
) -> Result<FoundationDesignRecord, (StatusCode, String)> {
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".into()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".into()))?;
    if cat.foundation_designs.len() >= MAX_FOUNDATION_DESIGNS {
        return Err((StatusCode::BAD_REQUEST, format!("Maximum {MAX_FOUNDATION_DESIGNS} foundation designs reached")));
    }
    let next_id = cat
        .foundation_designs
        .iter()
        .map(|r| r.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "Foundation design ID overflow".into()))?;
    let rec = build_foundation_design(next_id, req)?;
    let before = cat.foundation_designs.clone();
    cat.foundation_designs.push(rec.clone());
    let after = cat.foundation_designs.clone();
    hist.push_undo(StudioCommand::SetFoundationDesigns { before, after });
    Ok(rec)
}

pub(crate) fn delete_foundation_design_inner(state: &StudioState, id: u32) -> Result<FoundationDesignRecord, (StatusCode, String)> {
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".into()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".into()))?;
    let pos = cat
        .foundation_designs
        .iter()
        .position(|r| r.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("Foundation design {id} not found")))?;
    if cat.foundation_designs[pos].locked {
        return Err((StatusCode::CONFLICT, format!("Foundation design {id} is locked")));
    }
    let before = cat.foundation_designs.clone();
    let removed = cat.foundation_designs.remove(pos);
    let after = cat.foundation_designs.clone();
    hist.push_undo(StudioCommand::SetFoundationDesigns { before, after });
    Ok(removed)
}

pub(crate) async fn api_list_foundation_designs(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".into()))?;
    Ok(Json(json!({ "foundation_designs": cat.foundation_designs, "count": cat.foundation_designs.len() })))
}

pub(crate) async fn api_create_foundation_design(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateFoundationDesignRequest>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let rec = create_foundation_design_inner(&state, &req)?;
    Ok((StatusCode::CREATED, Json(json!({ "foundation_design": rec }))))
}

pub(crate) async fn api_delete_foundation_design(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let removed = delete_foundation_design_inner(&state, id)?;
    Ok(Json(json!({ "deleted": removed })))
}

// ============================================================================
// 4. MCP Tool Request Structs & Dispatch Handlers (#259 - #261)
// ============================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeismicAnalysisMcpRequest {
    pub action: String,
    pub id: Option<u32>,
    pub name: Option<String>,
    pub risk_category: Option<String>,
    pub structural_system: Option<String>,
    pub sds_g: Option<f64>,
    pub sd1_g: Option<f64>,
    pub s1_g: Option<f64>,
    pub long_period_tl_sec: Option<f64>,
    pub building_height_m: Option<f64>,
    pub story_height_m: Option<f64>,
    pub seismic_weight_kn: Option<f64>,
    pub computed_period_sec: Option<f64>,
    pub elastic_story_drift_mm: Option<f64>,
    pub locked: Option<bool>,
}

pub(crate) fn mcp_manage_seismic_analysis(
    state: &StudioState,
    _actor: &str,
    role: Role,
    req: SeismicAnalysisMcpRequest,
) -> Result<(Value, String), (StatusCode, String)> {
    match req.action.trim().to_ascii_lowercase().as_str() {
        "list" => {
            let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".into()))?;
            let items = cat.seismic_analyses.clone();
            Ok((json!({ "count": items.len(), "seismic_analyses": items }), format!("Listed {} seismic analysis record(s).", items.len())))
        }
        "create" => {
            ensure_editor(role)?;
            let create_req = CreateSeismicAnalysisRequest {
                name: req.name.ok_or_else(|| (StatusCode::BAD_REQUEST, "name is required for create".into()))?,
                risk_category: req.risk_category.unwrap_or_else(default_risk_category),
                structural_system: req.structural_system.unwrap_or_else(default_structural_system),
                sds_g: req.sds_g.ok_or_else(|| (StatusCode::BAD_REQUEST, "sds_g is required for create".into()))?,
                sd1_g: req.sd1_g.ok_or_else(|| (StatusCode::BAD_REQUEST, "sd1_g is required for create".into()))?,
                s1_g: req.s1_g.unwrap_or(0.0),
                long_period_tl_sec: req.long_period_tl_sec.unwrap_or_else(default_tl_sec),
                building_height_m: req
                    .building_height_m
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "building_height_m is required for create".into()))?,
                story_height_m: req
                    .story_height_m
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "story_height_m is required for create".into()))?,
                seismic_weight_kn: req
                    .seismic_weight_kn
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "seismic_weight_kn is required for create".into()))?,
                computed_period_sec: req.computed_period_sec,
                elastic_story_drift_mm: req.elastic_story_drift_mm.unwrap_or_else(default_fail_closed_drift_mm),
                locked: req.locked.unwrap_or(false),
            };
            let item = create_seismic_analysis_inner(state, &create_req)?;
            let summary = format!(
                "Created seismic analysis #{} '{}' (SDC {}, V={:.1} kN, compliant={}).",
                item.id, item.name, item.seismic_design_category, item.base_shear_kn, item.code_compliant
            );
            Ok((json!({ "seismic_analysis": item }), summary))
        }
        "delete" => {
            ensure_editor(role)?;
            let id = req.id.ok_or_else(|| (StatusCode::BAD_REQUEST, "id is required for delete".into()))?;
            let removed = delete_seismic_analysis_inner(state, id)?;
            Ok((json!({ "deleted": removed }), format!("Deleted seismic analysis #{} '{}'.", removed.id, removed.name)))
        }
        _ => Err((StatusCode::BAD_REQUEST, "action must be one of: list, create, delete".into())),
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WindLoadMcpRequest {
    pub action: String,
    pub id: Option<u32>,
    pub name: Option<String>,
    pub exposure_category: Option<String>,
    pub enclosure_class: Option<String>,
    pub basic_wind_speed_m_s: Option<f64>,
    pub mean_roof_height_m: Option<f64>,
    pub elevation_m: Option<f64>,
    pub k_zt: Option<f64>,
    pub k_d: Option<f64>,
    pub gust_effect_g: Option<f64>,
    pub cladding_effective_area_m2: Option<f64>,
    pub mwfrs_design_capacity_kpa: Option<f64>,
    pub cladding_design_capacity_kpa: Option<f64>,
    pub locked: Option<bool>,
}

pub(crate) fn mcp_manage_wind_loads(
    state: &StudioState,
    _actor: &str,
    role: Role,
    req: WindLoadMcpRequest,
) -> Result<(Value, String), (StatusCode, String)> {
    match req.action.trim().to_ascii_lowercase().as_str() {
        "list" => {
            let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".into()))?;
            let items = cat.wind_loads.clone();
            Ok((json!({ "count": items.len(), "wind_loads": items }), format!("Listed {} wind load record(s).", items.len())))
        }
        "create" => {
            ensure_editor(role)?;
            let create_req = CreateWindLoadRequest {
                name: req.name.ok_or_else(|| (StatusCode::BAD_REQUEST, "name is required for create".into()))?,
                exposure_category: req.exposure_category.unwrap_or_else(default_exposure_category),
                enclosure_class: req.enclosure_class.unwrap_or_else(default_enclosure_class),
                basic_wind_speed_m_s: req
                    .basic_wind_speed_m_s
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "basic_wind_speed_m_s is required for create".into()))?,
                mean_roof_height_m: req
                    .mean_roof_height_m
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "mean_roof_height_m is required for create".into()))?,
                elevation_m: req.elevation_m.unwrap_or(0.0),
                k_zt: req.k_zt.unwrap_or_else(default_k_zt),
                k_d: req.k_d.unwrap_or_else(default_k_d),
                gust_effect_g: req.gust_effect_g.unwrap_or_else(default_gust_g),
                cladding_effective_area_m2: req.cladding_effective_area_m2.unwrap_or_else(default_cladding_area_m2),
                mwfrs_design_capacity_kpa: req.mwfrs_design_capacity_kpa.unwrap_or(0.0),
                cladding_design_capacity_kpa: req.cladding_design_capacity_kpa.unwrap_or(0.0),
                locked: req.locked.unwrap_or(false),
            };
            let item = create_wind_load_inner(state, &create_req)?;
            let summary = format!(
                "Created wind load #{} '{}' (Exp {}, qh={:.2} kPa, compliant={}).",
                item.id, item.name, item.exposure_category, item.velocity_pressure_qh_kpa, item.code_compliant
            );
            Ok((json!({ "wind_load": item }), summary))
        }
        "delete" => {
            ensure_editor(role)?;
            let id = req.id.ok_or_else(|| (StatusCode::BAD_REQUEST, "id is required for delete".into()))?;
            let removed = delete_wind_load_inner(state, id)?;
            Ok((json!({ "deleted": removed }), format!("Deleted wind load #{} '{}'.", removed.id, removed.name)))
        }
        _ => Err((StatusCode::BAD_REQUEST, "action must be one of: list, create, delete".into())),
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FoundationDesignMcpRequest {
    pub action: String,
    pub id: Option<u32>,
    pub name: Option<String>,
    pub foundation_type: Option<String>,
    pub service_axial_load_kn: Option<f64>,
    pub factored_axial_load_kn: Option<f64>,
    pub service_moment_kn_m: Option<f64>,
    pub footing_width_m: Option<f64>,
    pub footing_length_m: Option<f64>,
    pub footing_thickness_m: Option<f64>,
    pub column_width_m: Option<f64>,
    pub concrete_fc_mpa: Option<f64>,
    pub allowable_bearing_kpa: Option<f64>,
    pub soil_modulus_mpa: Option<f64>,
    pub max_settlement_mm: Option<f64>,
    pub pile_count: Option<u32>,
    pub pile_rows: Option<u32>,
    pub pile_cols: Option<u32>,
    pub pile_diameter_m: Option<f64>,
    pub pile_spacing_m: Option<f64>,
    pub single_pile_allowable_kn: Option<f64>,
    pub locked: Option<bool>,
}

pub(crate) fn mcp_manage_foundation_design(
    state: &StudioState,
    _actor: &str,
    role: Role,
    req: FoundationDesignMcpRequest,
) -> Result<(Value, String), (StatusCode, String)> {
    match req.action.trim().to_ascii_lowercase().as_str() {
        "list" => {
            let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".into()))?;
            let items = cat.foundation_designs.clone();
            Ok((json!({ "count": items.len(), "foundation_designs": items }), format!("Listed {} foundation design(s).", items.len())))
        }
        "create" => {
            ensure_editor(role)?;
            let create_req = CreateFoundationDesignRequest {
                name: req.name.ok_or_else(|| (StatusCode::BAD_REQUEST, "name is required for create".into()))?,
                foundation_type: req.foundation_type.unwrap_or_else(default_foundation_type),
                service_axial_load_kn: req
                    .service_axial_load_kn
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "service_axial_load_kn is required for create".into()))?,
                factored_axial_load_kn: req
                    .factored_axial_load_kn
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "factored_axial_load_kn is required for create".into()))?,
                service_moment_kn_m: req.service_moment_kn_m.unwrap_or(0.0),
                footing_width_m: req
                    .footing_width_m
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "footing_width_m is required for create".into()))?,
                footing_length_m: req
                    .footing_length_m
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "footing_length_m is required for create".into()))?,
                footing_thickness_m: req
                    .footing_thickness_m
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "footing_thickness_m is required for create".into()))?,
                column_width_m: req.column_width_m.unwrap_or_else(default_column_width_m),
                concrete_fc_mpa: req.concrete_fc_mpa.unwrap_or_else(default_concrete_fc_mpa),
                allowable_bearing_kpa: req.allowable_bearing_kpa.unwrap_or(0.0),
                soil_modulus_mpa: req.soil_modulus_mpa.unwrap_or_else(default_soil_modulus_mpa),
                max_settlement_mm: req.max_settlement_mm.unwrap_or_else(default_max_settlement_mm),
                pile_count: req.pile_count.unwrap_or(0),
                pile_rows: req.pile_rows.unwrap_or_else(default_one_u32),
                pile_cols: req.pile_cols.unwrap_or_else(default_one_u32),
                pile_diameter_m: req.pile_diameter_m.unwrap_or_else(default_pile_diameter_m),
                pile_spacing_m: req.pile_spacing_m.unwrap_or_else(default_pile_spacing_m),
                single_pile_allowable_kn: req.single_pile_allowable_kn.unwrap_or(0.0),
                locked: req.locked.unwrap_or(false),
            };
            let item = create_foundation_design_inner(state, &create_req)?;
            let summary = format!(
                "Created foundation design #{} '{}' ({}, compliant={}).",
                item.id, item.name, item.foundation_type, item.code_compliant
            );
            Ok((json!({ "foundation_design": item }), summary))
        }
        "delete" => {
            ensure_editor(role)?;
            let id = req.id.ok_or_else(|| (StatusCode::BAD_REQUEST, "id is required for delete".into()))?;
            let removed = delete_foundation_design_inner(state, id)?;
            Ok((json!({ "deleted": removed }), format!("Deleted foundation design #{} '{}'.", removed.id, removed.name)))
        }
        _ => Err((StatusCode::BAD_REQUEST, "action must be one of: list, create, delete".into())),
    }
}
