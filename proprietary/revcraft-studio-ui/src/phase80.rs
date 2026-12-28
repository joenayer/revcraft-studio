//! Phase 80: Revit MEP Coordination, Systems & Controls Suite (`240 -> 243` MCP tools).
//!
//! - MEP Hangers & Seismic Supports (`HS`): `GET/POST/DELETE /api/studio/mep/supports`, MCP `#241 revcraft_manage_mep_supports`
//!   (NFPA 13 / MSS SP-58 / SMACNA gravity hanger spacing, ASCE 7-16 Eq. 13.3-1 horizontal seismic force F_p,
//!   SDC C-F lateral & longitudinal seismic bracing spacing, and ASTM A36 threaded rod tensile load checks).
//! - MEP Insulation & Acoustic Liners (`IN`): `GET/POST/DELETE /api/studio/mep/insulation`, MCP `#242 revcraft_manage_mep_insulation`
//!   (ASHRAE 90.1-2022 Table 6.8.3 minimum pipe/duct R-value, Magnus-Tetens dew-point surface condensation check,
//!   and ASHRAE duct acoustic liner insertion-loss attenuation check).
//! - BMS / Controls Points & Sequences (`BM`): `GET/POST/DELETE /api/studio/mep/bms`, MCP `#243 revcraft_manage_bms_controls`
//!   (ANSI/ASHRAE 135 BACnet device instance & object type mapping, ASHRAE 90.1 / Guideline 36 >= 2.8°C deadband,
//!   controller I/O 85% spare-capacity reserve, <= 15s polling, and sequence-specific safety interlock validation).

use std::f64::consts::PI;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use revcraft_cloud_workshare::Role;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{StudioCommand, StudioState, require_studio_role};

pub const MAX_MEP_SUPPORTS: usize = 512;
pub const MAX_MEP_INSULATION: usize = 512;
pub const MAX_MEP_BMS_CONTROLS: usize = 512;

/// MSS SP-58 allowable tensile stress for ASTM A36 mild steel hanger rod (~12,000 psi = 82.7 MPa).
const ROD_ALLOWABLE_STRESS_MPA: f64 = 82.7;
const GRAVITY_M_S2: f64 = 9.80665;
/// SI to IP R-value conversion factor: 1 m²·K/W = 5.6782633411 hr·ft²·°F/Btu.
const R_SI_TO_IP: f64 = 5.6782633411;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MepSupport {
    pub id: u32,
    pub name: String,
    pub service_kind: String,
    pub nominal_size_mm: f64,
    pub hanger_spacing_m: f64,
    pub max_hanger_spacing_m: f64,
    pub seismic_design_category: String,
    pub seismic_bracing_required: bool,
    pub lateral_brace_spacing_m: f64,
    pub max_lateral_brace_spacing_m: f64,
    pub longitudinal_brace_spacing_m: f64,
    pub max_longitudinal_brace_spacing_m: f64,
    pub operating_weight_kg_per_m: f64,
    pub rod_diameter_mm: f64,
    pub sds_g: f64,
    pub importance_factor_ip: f64,
    pub height_ratio_z_over_h: f64,
    pub tributary_weight_kn: f64,
    pub rod_allowable_load_kn: f64,
    pub rod_utilization: f64,
    pub seismic_force_fp_kn: f64,
    pub hanger_spacing_compliant: bool,
    pub seismic_brace_compliant: bool,
    pub rod_load_compliant: bool,
    pub support_compliant: bool,
    pub locked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MepInsulation {
    pub id: u32,
    pub name: String,
    pub application_kind: String,
    pub material_kind: String,
    pub thickness_mm: f64,
    pub thermal_conductivity_w_mk: f64,
    pub fluid_temp_c: f64,
    pub ambient_temp_c: f64,
    pub ambient_rh_pct: f64,
    pub surface_film_r_m2k_w: f64,
    pub acoustic_liner_length_m: f64,
    pub acoustic_nrc: f64,
    pub duct_perimeter_over_area_m_inv: f64,
    pub target_insertion_loss_db: f64,
    pub r_value_si_m2k_w: f64,
    pub r_value_ip_hr_ft2_f_btu: f64,
    pub min_r_value_si_m2k_w: f64,
    pub dew_point_c: f64,
    pub surface_temp_c: f64,
    pub insertion_loss_db: f64,
    pub r_value_compliant: bool,
    pub condensation_safe: bool,
    pub acoustic_compliant: bool,
    pub insulation_compliant: bool,
    pub locked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MepBmsControl {
    pub id: u32,
    pub name: String,
    pub sequence_kind: String,
    pub bacnet_device_instance: u32,
    pub bacnet_object_type: String,
    pub point_count: u32,
    pub controller_point_capacity: u32,
    pub polling_interval_sec: f64,
    pub cooling_setpoint_c: f64,
    pub heating_setpoint_c: f64,
    pub trim_respond_max_requests: u32,
    pub has_freeze_stat_interlock: bool,
    pub has_smoke_shutdown_interlock: bool,
    pub has_high_static_interlock: bool,
    pub has_flow_proving_interlock: bool,
    pub deadband_c: f64,
    pub point_utilization: f64,
    pub deadband_compliant: bool,
    pub capacity_compliant: bool,
    pub polling_compliant: bool,
    pub interlocks_compliant: bool,
    pub bms_compliant: bool,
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

fn round_n(v: f64, decimals: i32) -> f64 {
    let factor = 10_f64.powi(decimals);
    (v * factor).round() / factor
}

// ---------------------------------------------------------------------------
// 1. MEP Hangers & Seismic Supports (HS)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateMepSupportRequest {
    pub name: String,
    pub service_kind: String,
    pub nominal_size_mm: f64,
    pub hanger_spacing_m: f64,
    pub seismic_design_category: String,
    pub lateral_brace_spacing_m: f64,
    pub longitudinal_brace_spacing_m: f64,
    pub operating_weight_kg_per_m: f64,
    pub rod_diameter_mm: f64,
    pub sds_g: f64,
    pub importance_factor_ip: f64,
    pub height_ratio_z_over_h: f64,
    #[serde(default)]
    pub locked: bool,
}

fn validate_service_kind(raw: &str) -> Result<String, (StatusCode, String)> {
    if raw.chars().any(char::is_control) {
        return Err((StatusCode::BAD_REQUEST, "service_kind contains control characters".to_string()));
    }
    let norm = raw.trim().to_ascii_lowercase();
    match norm.as_str() {
        "piping" | "ductwork" | "fire_sprinkler" | "conduit_tray" => Ok(norm),
        _ => Err((StatusCode::BAD_REQUEST, "service_kind must be one of: piping, ductwork, fire_sprinkler, conduit_tray".to_string())),
    }
}

fn validate_sdc(raw: &str) -> Result<String, (StatusCode, String)> {
    if raw.chars().any(char::is_control) {
        return Err((StatusCode::BAD_REQUEST, "seismic_design_category contains control characters".to_string()));
    }
    let norm = raw.trim().to_ascii_uppercase();
    match norm.as_str() {
        "A" | "B" | "C" | "D" | "E" | "F" => Ok(norm),
        _ => Err((StatusCode::BAD_REQUEST, "seismic_design_category must be one of: A, B, C, D, E, F".to_string())),
    }
}

fn max_hanger_spacing_for(service_kind: &str, nominal_size_mm: f64) -> f64 {
    match service_kind {
        "fire_sprinkler" => {
            if nominal_size_mm <= 32.0 {
                3.7
            } else {
                4.6
            }
        }
        "piping" => {
            if nominal_size_mm <= 25.0 {
                2.1
            } else if nominal_size_mm <= 50.0 {
                3.0
            } else if nominal_size_mm <= 100.0 {
                4.3
            } else {
                5.2
            }
        }
        "ductwork" => {
            if nominal_size_mm <= 1000.0 {
                3.0
            } else {
                2.4
            }
        }
        _ => 3.0,
    }
}

fn asce7_ap_rp(service_kind: &str) -> (f64, f64) {
    match service_kind {
        "fire_sprinkler" | "piping" => (2.5, 4.5),
        _ => (2.5, 6.0),
    }
}

fn build_mep_support(id: u32, req: CreateMepSupportRequest) -> Result<MepSupport, (StatusCode, String)> {
    let name = validate_short_text("name", &req.name, 80)?;
    let service_kind = validate_service_kind(&req.service_kind)?;
    let nominal_size_mm = validate_finite_range("nominal_size_mm", req.nominal_size_mm, 10.0, 3000.0)?;
    let hanger_spacing_m = validate_finite_range("hanger_spacing_m", req.hanger_spacing_m, 0.1, 20.0)?;
    let sdc = validate_sdc(&req.seismic_design_category)?;
    let lateral_brace_spacing_m = validate_finite_range("lateral_brace_spacing_m", req.lateral_brace_spacing_m, 0.0, 60.0)?;
    let longitudinal_brace_spacing_m = validate_finite_range("longitudinal_brace_spacing_m", req.longitudinal_brace_spacing_m, 0.0, 60.0)?;
    let operating_weight_kg_per_m = validate_finite_range("operating_weight_kg_per_m", req.operating_weight_kg_per_m, 0.5, 2000.0)?;
    let rod_diameter_mm = validate_finite_range("rod_diameter_mm", req.rod_diameter_mm, 6.0, 50.0)?;
    let sds_g = validate_finite_range("sds_g", req.sds_g, 0.0, 3.0)?;
    let importance_factor_ip = validate_finite_range("importance_factor_ip", req.importance_factor_ip, 1.0, 1.5)?;
    let height_ratio_z_over_h = validate_finite_range("height_ratio_z_over_h", req.height_ratio_z_over_h, 0.0, 1.0)?;

    let max_hanger_spacing_m = max_hanger_spacing_for(&service_kind, nominal_size_mm);
    let max_lateral_brace_spacing_m = 12.2;
    let max_longitudinal_brace_spacing_m = 24.4;
    let seismic_bracing_required = matches!(sdc.as_str(), "C" | "D" | "E" | "F");

    let hanger_spacing_compliant = hanger_spacing_m <= max_hanger_spacing_m + 1e-9;
    let seismic_brace_compliant = if seismic_bracing_required {
        lateral_brace_spacing_m > 0.0
            && lateral_brace_spacing_m <= max_lateral_brace_spacing_m + 1e-9
            && longitudinal_brace_spacing_m > 0.0
            && longitudinal_brace_spacing_m <= max_longitudinal_brace_spacing_m + 1e-9
    } else {
        true
    };

    // Gravity rod load & ASTM A36 threaded rod net tensile area capacity
    let tributary_weight_kn = operating_weight_kg_per_m * hanger_spacing_m * GRAVITY_M_S2 / 1000.0;
    let net_rod_diam_mm = 0.85 * rod_diameter_mm;
    let net_area_mm2 = 0.25 * PI * net_rod_diam_mm * net_rod_diam_mm;
    let rod_allowable_load_kn = net_area_mm2 * ROD_ALLOWABLE_STRESS_MPA / 1000.0;
    let rod_utilization = tributary_weight_kn / rod_allowable_load_kn;
    let rod_load_compliant = rod_utilization <= 1.0 + 1e-9;

    // ASCE 7-16 Eq. 13.3-1 horizontal seismic design force F_p (clamped to Eqs. 13.3-2 / 13.3-3)
    let (ap, rp) = asce7_ap_rp(&service_kind);
    let brace_span_m = if lateral_brace_spacing_m > 0.0 { lateral_brace_spacing_m } else { hanger_spacing_m };
    let wp_kn = operating_weight_kg_per_m * brace_span_m * GRAVITY_M_S2 / 1000.0;
    let fp_raw = (0.4 * ap * sds_g / (rp / importance_factor_ip)) * (1.0 + 2.0 * height_ratio_z_over_h) * wp_kn;
    let fp_min = 0.3 * sds_g * importance_factor_ip * wp_kn;
    let fp_max = 1.6 * sds_g * importance_factor_ip * wp_kn;
    let seismic_force_fp_kn = fp_raw.clamp(fp_min, fp_max);

    let support_compliant = hanger_spacing_compliant && seismic_brace_compliant && rod_load_compliant;

    Ok(MepSupport {
        id,
        name,
        service_kind,
        nominal_size_mm: round_n(nominal_size_mm, 2),
        hanger_spacing_m: round_n(hanger_spacing_m, 3),
        max_hanger_spacing_m,
        seismic_design_category: sdc,
        seismic_bracing_required,
        lateral_brace_spacing_m: round_n(lateral_brace_spacing_m, 3),
        max_lateral_brace_spacing_m,
        longitudinal_brace_spacing_m: round_n(longitudinal_brace_spacing_m, 3),
        max_longitudinal_brace_spacing_m,
        operating_weight_kg_per_m: round_n(operating_weight_kg_per_m, 2),
        rod_diameter_mm: round_n(rod_diameter_mm, 2),
        sds_g: round_n(sds_g, 3),
        importance_factor_ip: round_n(importance_factor_ip, 2),
        height_ratio_z_over_h: round_n(height_ratio_z_over_h, 3),
        tributary_weight_kn: round_n(tributary_weight_kn, 3),
        rod_allowable_load_kn: round_n(rod_allowable_load_kn, 3),
        rod_utilization: round_n(rod_utilization, 4),
        seismic_force_fp_kn: round_n(seismic_force_fp_kn, 3),
        hanger_spacing_compliant,
        seismic_brace_compliant,
        rod_load_compliant,
        support_compliant,
        locked: req.locked,
    })
}

pub(crate) fn create_mep_support_inner(state: &StudioState, req: CreateMepSupportRequest) -> Result<MepSupport, (StatusCode, String)> {
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    if cat.mep_supports.len() >= MAX_MEP_SUPPORTS {
        return Err((StatusCode::BAD_REQUEST, format!("MEP supports limit ({MAX_MEP_SUPPORTS}) reached")));
    }
    let next_id = cat
        .mep_supports
        .iter()
        .map(|s| s.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "MEP support ID overflow".to_string()))?;
    let item = build_mep_support(next_id, req)?;
    let before = cat.mep_supports.clone();
    cat.mep_supports.push(item.clone());
    let after = cat.mep_supports.clone();
    hist.push_undo(StudioCommand::SetMepSupports { before, after });
    Ok(item)
}

pub(crate) fn delete_mep_support_inner(state: &StudioState, id: u32) -> Result<MepSupport, (StatusCode, String)> {
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let pos =
        cat.mep_supports.iter().position(|s| s.id == id).ok_or_else(|| (StatusCode::NOT_FOUND, format!("MEP support {id} not found")))?;
    if cat.mep_supports[pos].locked {
        return Err((StatusCode::CONFLICT, format!("MEP support {id} is locked")));
    }
    let before = cat.mep_supports.clone();
    let removed = cat.mep_supports.remove(pos);
    let after = cat.mep_supports.clone();
    hist.push_undo(StudioCommand::SetMepSupports { before, after });
    Ok(removed)
}

pub(crate) async fn api_list_mep_supports(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let items = cat.mep_supports.clone();
    Ok((StatusCode::OK, Json(json!({ "count": items.len(), "supports": items }))))
}

pub(crate) async fn api_create_mep_support(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateMepSupportRequest>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let created = create_mep_support_inner(&state, req)?;
    Ok((StatusCode::CREATED, Json(created)))
}

pub(crate) async fn api_delete_mep_support(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let removed = delete_mep_support_inner(&state, id)?;
    Ok((StatusCode::OK, Json(json!({ "deleted": removed }))))
}

// ---------------------------------------------------------------------------
// 2. MEP Insulation & Acoustic Liners (IN)
// ---------------------------------------------------------------------------

fn default_surface_film_r() -> f64 {
    0.12
}
fn default_duct_p_over_a() -> f64 {
    10.0
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateMepInsulationRequest {
    pub name: String,
    pub application_kind: String,
    pub material_kind: String,
    pub thickness_mm: f64,
    pub thermal_conductivity_w_mk: f64,
    pub fluid_temp_c: f64,
    pub ambient_temp_c: f64,
    pub ambient_rh_pct: f64,
    #[serde(default = "default_surface_film_r")]
    pub surface_film_r_m2k_w: f64,
    #[serde(default)]
    pub acoustic_liner_length_m: f64,
    #[serde(default)]
    pub acoustic_nrc: f64,
    #[serde(default = "default_duct_p_over_a")]
    pub duct_perimeter_over_area_m_inv: f64,
    #[serde(default)]
    pub target_insertion_loss_db: f64,
    #[serde(default)]
    pub locked: bool,
}

fn validate_application_kind(raw: &str) -> Result<(String, f64), (StatusCode, String)> {
    if raw.chars().any(char::is_control) {
        return Err((StatusCode::BAD_REQUEST, "application_kind contains control characters".to_string()));
    }
    let norm = raw.trim().to_ascii_lowercase();
    let min_r_si = match norm.as_str() {
        "chilled_water_pipe" => 0.70,
        "hot_water_pipe" => 1.06,
        "steam_pipe" => 2.11,
        "supply_duct_conditioned" => 0.62,
        "supply_duct_unconditioned" => 1.06,
        "return_duct_unconditioned" => 0.62,
        _ => {
            return Err((
                StatusCode::BAD_REQUEST,
                "application_kind must be one of: chilled_water_pipe, hot_water_pipe, steam_pipe, supply_duct_conditioned, supply_duct_unconditioned, return_duct_unconditioned".to_string(),
            ));
        }
    };
    Ok((norm, min_r_si))
}

fn validate_material_kind(raw: &str) -> Result<String, (StatusCode, String)> {
    if raw.chars().any(char::is_control) {
        return Err((StatusCode::BAD_REQUEST, "material_kind contains control characters".to_string()));
    }
    let norm = raw.trim().to_ascii_lowercase();
    match norm.as_str() {
        "fiberglass" | "elastomeric_foam" | "mineral_wool" | "cellular_glass" => Ok(norm),
        _ => Err((
            StatusCode::BAD_REQUEST,
            "material_kind must be one of: fiberglass, elastomeric_foam, mineral_wool, cellular_glass".to_string(),
        )),
    }
}

fn build_mep_insulation(id: u32, req: CreateMepInsulationRequest) -> Result<MepInsulation, (StatusCode, String)> {
    let name = validate_short_text("name", &req.name, 80)?;
    let (application_kind, min_r_value_si_m2k_w) = validate_application_kind(&req.application_kind)?;
    let material_kind = validate_material_kind(&req.material_kind)?;
    let thickness_mm = validate_finite_range("thickness_mm", req.thickness_mm, 5.0, 300.0)?;
    let thermal_conductivity_w_mk = validate_finite_range("thermal_conductivity_w_mk", req.thermal_conductivity_w_mk, 0.015, 0.20)?;
    let fluid_temp_c = validate_finite_range("fluid_temp_c", req.fluid_temp_c, -40.0, 260.0)?;
    let ambient_temp_c = validate_finite_range("ambient_temp_c", req.ambient_temp_c, -20.0, 60.0)?;
    let ambient_rh_pct = validate_finite_range("ambient_rh_pct", req.ambient_rh_pct, 5.0, 100.0)?;
    let surface_film_r_m2k_w = validate_finite_range("surface_film_r_m2k_w", req.surface_film_r_m2k_w, 0.05, 0.50)?;
    let acoustic_liner_length_m = validate_finite_range("acoustic_liner_length_m", req.acoustic_liner_length_m, 0.0, 50.0)?;
    let acoustic_nrc = validate_finite_range("acoustic_nrc", req.acoustic_nrc, 0.0, 1.0)?;
    let duct_perimeter_over_area_m_inv =
        validate_finite_range("duct_perimeter_over_area_m_inv", req.duct_perimeter_over_area_m_inv, 0.5, 40.0)?;
    let target_insertion_loss_db = validate_finite_range("target_insertion_loss_db", req.target_insertion_loss_db, 0.0, 60.0)?;

    let r_value_si_m2k_w = (thickness_mm / 1000.0) / thermal_conductivity_w_mk;
    let r_value_ip_hr_ft2_f_btu = r_value_si_m2k_w * R_SI_TO_IP;
    let r_value_compliant = r_value_si_m2k_w >= min_r_value_si_m2k_w - 1e-9;

    // Magnus-Tetens dew point (Alduchov-Eskridge constants a=17.625, b=243.04°C)
    let gamma = (ambient_rh_pct / 100.0).ln() + (17.625 * ambient_temp_c) / (243.04 + ambient_temp_c);
    let dew_point_c = (243.04 * gamma) / (17.625 - gamma);
    let surface_temp_c =
        ambient_temp_c - (surface_film_r_m2k_w / (r_value_si_m2k_w + surface_film_r_m2k_w)) * (ambient_temp_c - fluid_temp_c);
    let condensation_safe = if fluid_temp_c < ambient_temp_c { surface_temp_c > dew_point_c + 0.5 } else { true };

    // ASHRAE Sabine duct acoustic liner insertion loss (capped at 45 dB breakout limit)
    let insertion_loss_db = if acoustic_liner_length_m > 0.0 && acoustic_nrc > 0.0 {
        (1.05 * acoustic_nrc.powf(1.4) * duct_perimeter_over_area_m_inv * acoustic_liner_length_m).min(45.0)
    } else {
        0.0
    };
    let acoustic_compliant = insertion_loss_db + 1e-9 >= target_insertion_loss_db;
    let insulation_compliant = r_value_compliant && condensation_safe && acoustic_compliant;

    Ok(MepInsulation {
        id,
        name,
        application_kind,
        material_kind,
        thickness_mm: round_n(thickness_mm, 2),
        thermal_conductivity_w_mk: round_n(thermal_conductivity_w_mk, 4),
        fluid_temp_c: round_n(fluid_temp_c, 2),
        ambient_temp_c: round_n(ambient_temp_c, 2),
        ambient_rh_pct: round_n(ambient_rh_pct, 2),
        surface_film_r_m2k_w: round_n(surface_film_r_m2k_w, 3),
        acoustic_liner_length_m: round_n(acoustic_liner_length_m, 2),
        acoustic_nrc: round_n(acoustic_nrc, 3),
        duct_perimeter_over_area_m_inv: round_n(duct_perimeter_over_area_m_inv, 2),
        target_insertion_loss_db: round_n(target_insertion_loss_db, 2),
        r_value_si_m2k_w: round_n(r_value_si_m2k_w, 3),
        r_value_ip_hr_ft2_f_btu: round_n(r_value_ip_hr_ft2_f_btu, 2),
        min_r_value_si_m2k_w,
        dew_point_c: round_n(dew_point_c, 2),
        surface_temp_c: round_n(surface_temp_c, 2),
        insertion_loss_db: round_n(insertion_loss_db, 2),
        r_value_compliant,
        condensation_safe,
        acoustic_compliant,
        insulation_compliant,
        locked: req.locked,
    })
}

pub(crate) fn create_mep_insulation_inner(
    state: &StudioState,
    req: CreateMepInsulationRequest,
) -> Result<MepInsulation, (StatusCode, String)> {
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    if cat.mep_insulation.len() >= MAX_MEP_INSULATION {
        return Err((StatusCode::BAD_REQUEST, format!("MEP insulation limit ({MAX_MEP_INSULATION}) reached")));
    }
    let next_id = cat
        .mep_insulation
        .iter()
        .map(|i| i.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "MEP insulation ID overflow".to_string()))?;
    let item = build_mep_insulation(next_id, req)?;
    let before = cat.mep_insulation.clone();
    cat.mep_insulation.push(item.clone());
    let after = cat.mep_insulation.clone();
    hist.push_undo(StudioCommand::SetMepInsulation { before, after });
    Ok(item)
}

pub(crate) fn delete_mep_insulation_inner(state: &StudioState, id: u32) -> Result<MepInsulation, (StatusCode, String)> {
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let pos = cat
        .mep_insulation
        .iter()
        .position(|i| i.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("MEP insulation {id} not found")))?;
    if cat.mep_insulation[pos].locked {
        return Err((StatusCode::CONFLICT, format!("MEP insulation {id} is locked")));
    }
    let before = cat.mep_insulation.clone();
    let removed = cat.mep_insulation.remove(pos);
    let after = cat.mep_insulation.clone();
    hist.push_undo(StudioCommand::SetMepInsulation { before, after });
    Ok(removed)
}

pub(crate) async fn api_list_mep_insulation(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let items = cat.mep_insulation.clone();
    Ok((StatusCode::OK, Json(json!({ "count": items.len(), "insulation": items }))))
}

pub(crate) async fn api_create_mep_insulation(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateMepInsulationRequest>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let created = create_mep_insulation_inner(&state, req)?;
    Ok((StatusCode::CREATED, Json(created)))
}

pub(crate) async fn api_delete_mep_insulation(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let removed = delete_mep_insulation_inner(&state, id)?;
    Ok((StatusCode::OK, Json(json!({ "deleted": removed }))))
}

// ---------------------------------------------------------------------------
// 3. BMS / Controls Points & Sequences (BM)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateMepBmsControlRequest {
    pub name: String,
    pub sequence_kind: String,
    pub bacnet_device_instance: u32,
    pub bacnet_object_type: String,
    pub point_count: u32,
    pub controller_point_capacity: u32,
    pub polling_interval_sec: f64,
    pub cooling_setpoint_c: f64,
    pub heating_setpoint_c: f64,
    #[serde(default)]
    pub trim_respond_max_requests: u32,
    #[serde(default)]
    pub has_freeze_stat_interlock: bool,
    #[serde(default)]
    pub has_smoke_shutdown_interlock: bool,
    #[serde(default)]
    pub has_high_static_interlock: bool,
    #[serde(default)]
    pub has_flow_proving_interlock: bool,
    #[serde(default)]
    pub locked: bool,
}

fn validate_sequence_kind(raw: &str) -> Result<String, (StatusCode, String)> {
    if raw.chars().any(char::is_control) {
        return Err((StatusCode::BAD_REQUEST, "sequence_kind contains control characters".to_string()));
    }
    let norm = raw.trim().to_ascii_lowercase();
    match norm.as_str() {
        "vav_cooling_reheat"
        | "ahu_sat_reset"
        | "chiller_plant_lead_lag"
        | "boiler_hw_reset"
        | "exhaust_demand_control" => Ok(norm),
        _ => Err((
            StatusCode::BAD_REQUEST,
            "sequence_kind must be one of: vav_cooling_reheat, ahu_sat_reset, chiller_plant_lead_lag, boiler_hw_reset, exhaust_demand_control".to_string(),
        )),
    }
}

fn validate_bacnet_object_type(raw: &str) -> Result<String, (StatusCode, String)> {
    if raw.chars().any(char::is_control) {
        return Err((StatusCode::BAD_REQUEST, "bacnet_object_type contains control characters".to_string()));
    }
    let norm = raw.trim().to_ascii_uppercase();
    match norm.as_str() {
        "AI" | "AO" | "AV" | "BI" | "BO" | "BV" | "MSI" | "MSO" | "MSV" => Ok(norm),
        _ => Err((StatusCode::BAD_REQUEST, "bacnet_object_type must be one of: AI, AO, AV, BI, BO, BV, MSI, MSO, MSV".to_string())),
    }
}

fn build_mep_bms_control(id: u32, req: CreateMepBmsControlRequest) -> Result<MepBmsControl, (StatusCode, String)> {
    let name = validate_short_text("name", &req.name, 80)?;
    let sequence_kind = validate_sequence_kind(&req.sequence_kind)?;
    if req.bacnet_device_instance > 4_194_302 {
        return Err((StatusCode::BAD_REQUEST, "bacnet_device_instance must be within 0..=4194302 (ANSI/ASHRAE 135)".to_string()));
    }
    let bacnet_object_type = validate_bacnet_object_type(&req.bacnet_object_type)?;
    if req.point_count == 0 || req.point_count > 256 {
        return Err((StatusCode::BAD_REQUEST, "point_count must be within 1..=256".to_string()));
    }
    if req.controller_point_capacity == 0 || req.controller_point_capacity > 512 {
        return Err((StatusCode::BAD_REQUEST, "controller_point_capacity must be within 1..=512".to_string()));
    }
    if req.trim_respond_max_requests > 50 {
        return Err((StatusCode::BAD_REQUEST, "trim_respond_max_requests must be within 0..=50".to_string()));
    }
    let polling_interval_sec = validate_finite_range("polling_interval_sec", req.polling_interval_sec, 0.5, 300.0)?;
    let cooling_setpoint_c = validate_finite_range("cooling_setpoint_c", req.cooling_setpoint_c, 10.0, 35.0)?;
    let heating_setpoint_c = validate_finite_range("heating_setpoint_c", req.heating_setpoint_c, 5.0, 30.0)?;

    let deadband_c = cooling_setpoint_c - heating_setpoint_c;
    let deadband_compliant = deadband_c >= 2.8 - 1e-9;
    let point_utilization = f64::from(req.point_count) / f64::from(req.controller_point_capacity);
    let capacity_compliant = point_utilization <= 0.85 + 1e-9;
    let polling_compliant = polling_interval_sec <= 15.0 + 1e-9;

    let interlocks_compliant = match sequence_kind.as_str() {
        "ahu_sat_reset" => {
            req.has_freeze_stat_interlock
                && req.has_smoke_shutdown_interlock
                && req.has_high_static_interlock
                && req.trim_respond_max_requests >= 1
        }
        "vav_cooling_reheat" => req.has_smoke_shutdown_interlock && req.trim_respond_max_requests >= 1,
        "chiller_plant_lead_lag" => req.has_flow_proving_interlock && req.has_freeze_stat_interlock,
        "boiler_hw_reset" => req.has_flow_proving_interlock && req.trim_respond_max_requests >= 1,
        "exhaust_demand_control" => req.has_smoke_shutdown_interlock,
        _ => false,
    };
    let bms_compliant = deadband_compliant && capacity_compliant && polling_compliant && interlocks_compliant;

    Ok(MepBmsControl {
        id,
        name,
        sequence_kind,
        bacnet_device_instance: req.bacnet_device_instance,
        bacnet_object_type,
        point_count: req.point_count,
        controller_point_capacity: req.controller_point_capacity,
        polling_interval_sec: round_n(polling_interval_sec, 2),
        cooling_setpoint_c: round_n(cooling_setpoint_c, 2),
        heating_setpoint_c: round_n(heating_setpoint_c, 2),
        trim_respond_max_requests: req.trim_respond_max_requests,
        has_freeze_stat_interlock: req.has_freeze_stat_interlock,
        has_smoke_shutdown_interlock: req.has_smoke_shutdown_interlock,
        has_high_static_interlock: req.has_high_static_interlock,
        has_flow_proving_interlock: req.has_flow_proving_interlock,
        deadband_c: round_n(deadband_c, 2),
        point_utilization: round_n(point_utilization, 4),
        deadband_compliant,
        capacity_compliant,
        polling_compliant,
        interlocks_compliant,
        bms_compliant,
        locked: req.locked,
    })
}

pub(crate) fn create_mep_bms_control_inner(
    state: &StudioState,
    req: CreateMepBmsControlRequest,
) -> Result<MepBmsControl, (StatusCode, String)> {
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    if cat.mep_bms_controls.len() >= MAX_MEP_BMS_CONTROLS {
        return Err((StatusCode::BAD_REQUEST, format!("BMS controls limit ({MAX_MEP_BMS_CONTROLS}) reached")));
    }
    let next_id = cat
        .mep_bms_controls
        .iter()
        .map(|b| b.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "BMS control ID overflow".to_string()))?;
    let item = build_mep_bms_control(next_id, req)?;
    let before = cat.mep_bms_controls.clone();
    cat.mep_bms_controls.push(item.clone());
    let after = cat.mep_bms_controls.clone();
    hist.push_undo(StudioCommand::SetMepBmsControls { before, after });
    Ok(item)
}

pub(crate) fn delete_mep_bms_control_inner(state: &StudioState, id: u32) -> Result<MepBmsControl, (StatusCode, String)> {
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let pos = cat
        .mep_bms_controls
        .iter()
        .position(|b| b.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("BMS control {id} not found")))?;
    if cat.mep_bms_controls[pos].locked {
        return Err((StatusCode::CONFLICT, format!("BMS control {id} is locked")));
    }
    let before = cat.mep_bms_controls.clone();
    let removed = cat.mep_bms_controls.remove(pos);
    let after = cat.mep_bms_controls.clone();
    hist.push_undo(StudioCommand::SetMepBmsControls { before, after });
    Ok(removed)
}

pub(crate) async fn api_list_mep_bms_controls(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let items = cat.mep_bms_controls.clone();
    Ok((StatusCode::OK, Json(json!({ "count": items.len(), "bms_controls": items }))))
}

pub(crate) async fn api_create_mep_bms_control(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateMepBmsControlRequest>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let created = create_mep_bms_control_inner(&state, req)?;
    Ok((StatusCode::CREATED, Json(created)))
}

pub(crate) async fn api_delete_mep_bms_control(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let removed = delete_mep_bms_control_inner(&state, id)?;
    Ok((StatusCode::OK, Json(json!({ "deleted": removed }))))
}

// ---------------------------------------------------------------------------
// 4. MCP Tools (#241, #242, #243)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MepSupportMcpRequest {
    pub action: String,
    pub support_id: Option<u32>,
    pub name: Option<String>,
    pub service_kind: Option<String>,
    pub nominal_size_mm: Option<f64>,
    pub hanger_spacing_m: Option<f64>,
    pub seismic_design_category: Option<String>,
    pub lateral_brace_spacing_m: Option<f64>,
    pub longitudinal_brace_spacing_m: Option<f64>,
    pub operating_weight_kg_per_m: Option<f64>,
    pub rod_diameter_mm: Option<f64>,
    pub sds_g: Option<f64>,
    pub importance_factor_ip: Option<f64>,
    pub height_ratio_z_over_h: Option<f64>,
    pub locked: Option<bool>,
}

pub(crate) fn mcp_manage_mep_supports(
    state: &StudioState,
    _actor: &str,
    role: Role,
    req: MepSupportMcpRequest,
) -> Result<(Value, String), (StatusCode, String)> {
    let action = normalize_action(&req.action)?;
    match action.as_str() {
        "list" => {
            let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
            let items = cat.mep_supports.clone();
            let summary = format!("Listed {} MEP hanger/seismic support(s).", items.len());
            Ok((json!({ "count": items.len(), "supports": items }), summary))
        }
        "create" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "Editor role required to create MEP supports".to_string()));
            }
            let create_req = CreateMepSupportRequest {
                name: req.name.ok_or_else(|| (StatusCode::BAD_REQUEST, "name is required".to_string()))?,
                service_kind: req.service_kind.ok_or_else(|| (StatusCode::BAD_REQUEST, "service_kind is required".to_string()))?,
                nominal_size_mm: req.nominal_size_mm.ok_or_else(|| (StatusCode::BAD_REQUEST, "nominal_size_mm is required".to_string()))?,
                hanger_spacing_m: req
                    .hanger_spacing_m
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "hanger_spacing_m is required".to_string()))?,
                seismic_design_category: req
                    .seismic_design_category
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "seismic_design_category is required".to_string()))?,
                lateral_brace_spacing_m: req
                    .lateral_brace_spacing_m
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "lateral_brace_spacing_m is required".to_string()))?,
                longitudinal_brace_spacing_m: req
                    .longitudinal_brace_spacing_m
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "longitudinal_brace_spacing_m is required".to_string()))?,
                operating_weight_kg_per_m: req
                    .operating_weight_kg_per_m
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "operating_weight_kg_per_m is required".to_string()))?,
                rod_diameter_mm: req.rod_diameter_mm.ok_or_else(|| (StatusCode::BAD_REQUEST, "rod_diameter_mm is required".to_string()))?,
                sds_g: req.sds_g.ok_or_else(|| (StatusCode::BAD_REQUEST, "sds_g is required".to_string()))?,
                importance_factor_ip: req
                    .importance_factor_ip
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "importance_factor_ip is required".to_string()))?,
                height_ratio_z_over_h: req
                    .height_ratio_z_over_h
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "height_ratio_z_over_h is required".to_string()))?,
                locked: req.locked.unwrap_or(false),
            };
            let created = create_mep_support_inner(state, create_req)?;
            let summary = format!(
                "Created MEP support #{} '{}' ({}, SDC {}, Fp={:.2} kN, compliant={}).",
                created.id,
                created.name,
                created.service_kind,
                created.seismic_design_category,
                created.seismic_force_fp_kn,
                created.support_compliant
            );
            Ok((serde_json::to_value(&created).unwrap_or_else(|_| json!({})), summary))
        }
        "delete" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "Editor role required to delete MEP supports".to_string()));
            }
            let id = req.support_id.ok_or_else(|| (StatusCode::BAD_REQUEST, "support_id is required for delete".to_string()))?;
            let removed = delete_mep_support_inner(state, id)?;
            let summary = format!("Deleted MEP support #{} '{}'.", removed.id, removed.name);
            Ok((json!({ "deleted": removed }), summary))
        }
        _ => Err((StatusCode::BAD_REQUEST, "action must be one of: list, create, delete".to_string())),
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MepInsulationMcpRequest {
    pub action: String,
    pub insulation_id: Option<u32>,
    pub name: Option<String>,
    pub application_kind: Option<String>,
    pub material_kind: Option<String>,
    pub thickness_mm: Option<f64>,
    pub thermal_conductivity_w_mk: Option<f64>,
    pub fluid_temp_c: Option<f64>,
    pub ambient_temp_c: Option<f64>,
    pub ambient_rh_pct: Option<f64>,
    pub surface_film_r_m2k_w: Option<f64>,
    pub acoustic_liner_length_m: Option<f64>,
    pub acoustic_nrc: Option<f64>,
    pub duct_perimeter_over_area_m_inv: Option<f64>,
    pub target_insertion_loss_db: Option<f64>,
    pub locked: Option<bool>,
}

pub(crate) fn mcp_manage_mep_insulation(
    state: &StudioState,
    _actor: &str,
    role: Role,
    req: MepInsulationMcpRequest,
) -> Result<(Value, String), (StatusCode, String)> {
    let action = normalize_action(&req.action)?;
    match action.as_str() {
        "list" => {
            let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
            let items = cat.mep_insulation.clone();
            let summary = format!("Listed {} MEP insulation/acoustic liner(s).", items.len());
            Ok((json!({ "count": items.len(), "insulation": items }), summary))
        }
        "create" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "Editor role required to create MEP insulation".to_string()));
            }
            let create_req = CreateMepInsulationRequest {
                name: req.name.ok_or_else(|| (StatusCode::BAD_REQUEST, "name is required".to_string()))?,
                application_kind: req
                    .application_kind
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "application_kind is required".to_string()))?,
                material_kind: req.material_kind.ok_or_else(|| (StatusCode::BAD_REQUEST, "material_kind is required".to_string()))?,
                thickness_mm: req.thickness_mm.ok_or_else(|| (StatusCode::BAD_REQUEST, "thickness_mm is required".to_string()))?,
                thermal_conductivity_w_mk: req
                    .thermal_conductivity_w_mk
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "thermal_conductivity_w_mk is required".to_string()))?,
                fluid_temp_c: req.fluid_temp_c.ok_or_else(|| (StatusCode::BAD_REQUEST, "fluid_temp_c is required".to_string()))?,
                ambient_temp_c: req.ambient_temp_c.ok_or_else(|| (StatusCode::BAD_REQUEST, "ambient_temp_c is required".to_string()))?,
                ambient_rh_pct: req.ambient_rh_pct.ok_or_else(|| (StatusCode::BAD_REQUEST, "ambient_rh_pct is required".to_string()))?,
                surface_film_r_m2k_w: req.surface_film_r_m2k_w.unwrap_or_else(default_surface_film_r),
                acoustic_liner_length_m: req.acoustic_liner_length_m.unwrap_or(0.0),
                acoustic_nrc: req.acoustic_nrc.unwrap_or(0.0),
                duct_perimeter_over_area_m_inv: req.duct_perimeter_over_area_m_inv.unwrap_or_else(default_duct_p_over_a),
                target_insertion_loss_db: req.target_insertion_loss_db.unwrap_or(0.0),
                locked: req.locked.unwrap_or(false),
            };
            let created = create_mep_insulation_inner(state, create_req)?;
            let summary = format!(
                "Created MEP insulation #{} '{}' ({}, R={:.2} m2K/W, IL={:.1} dB, compliant={}).",
                created.id,
                created.name,
                created.application_kind,
                created.r_value_si_m2k_w,
                created.insertion_loss_db,
                created.insulation_compliant
            );
            Ok((serde_json::to_value(&created).unwrap_or_else(|_| json!({})), summary))
        }
        "delete" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "Editor role required to delete MEP insulation".to_string()));
            }
            let id = req.insulation_id.ok_or_else(|| (StatusCode::BAD_REQUEST, "insulation_id is required for delete".to_string()))?;
            let removed = delete_mep_insulation_inner(state, id)?;
            let summary = format!("Deleted MEP insulation #{} '{}'.", removed.id, removed.name);
            Ok((json!({ "deleted": removed }), summary))
        }
        _ => Err((StatusCode::BAD_REQUEST, "action must be one of: list, create, delete".to_string())),
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MepBmsControlMcpRequest {
    pub action: String,
    pub control_id: Option<u32>,
    pub name: Option<String>,
    pub sequence_kind: Option<String>,
    pub bacnet_device_instance: Option<u32>,
    pub bacnet_object_type: Option<String>,
    pub point_count: Option<u32>,
    pub controller_point_capacity: Option<u32>,
    pub polling_interval_sec: Option<f64>,
    pub cooling_setpoint_c: Option<f64>,
    pub heating_setpoint_c: Option<f64>,
    pub trim_respond_max_requests: Option<u32>,
    pub has_freeze_stat_interlock: Option<bool>,
    pub has_smoke_shutdown_interlock: Option<bool>,
    pub has_high_static_interlock: Option<bool>,
    pub has_flow_proving_interlock: Option<bool>,
    pub locked: Option<bool>,
}

pub(crate) fn mcp_manage_bms_controls(
    state: &StudioState,
    _actor: &str,
    role: Role,
    req: MepBmsControlMcpRequest,
) -> Result<(Value, String), (StatusCode, String)> {
    let action = normalize_action(&req.action)?;
    match action.as_str() {
        "list" => {
            let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
            let items = cat.mep_bms_controls.clone();
            let summary = format!("Listed {} BMS control sequence(s).", items.len());
            Ok((json!({ "count": items.len(), "bms_controls": items }), summary))
        }
        "create" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "Editor role required to create BMS controls".to_string()));
            }
            let create_req = CreateMepBmsControlRequest {
                name: req.name.ok_or_else(|| (StatusCode::BAD_REQUEST, "name is required".to_string()))?,
                sequence_kind: req.sequence_kind.ok_or_else(|| (StatusCode::BAD_REQUEST, "sequence_kind is required".to_string()))?,
                bacnet_device_instance: req
                    .bacnet_device_instance
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "bacnet_device_instance is required".to_string()))?,
                bacnet_object_type: req
                    .bacnet_object_type
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "bacnet_object_type is required".to_string()))?,
                point_count: req.point_count.ok_or_else(|| (StatusCode::BAD_REQUEST, "point_count is required".to_string()))?,
                controller_point_capacity: req
                    .controller_point_capacity
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "controller_point_capacity is required".to_string()))?,
                polling_interval_sec: req
                    .polling_interval_sec
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "polling_interval_sec is required".to_string()))?,
                cooling_setpoint_c: req
                    .cooling_setpoint_c
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "cooling_setpoint_c is required".to_string()))?,
                heating_setpoint_c: req
                    .heating_setpoint_c
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "heating_setpoint_c is required".to_string()))?,
                trim_respond_max_requests: req.trim_respond_max_requests.unwrap_or(0),
                has_freeze_stat_interlock: req.has_freeze_stat_interlock.unwrap_or(false),
                has_smoke_shutdown_interlock: req.has_smoke_shutdown_interlock.unwrap_or(false),
                has_high_static_interlock: req.has_high_static_interlock.unwrap_or(false),
                has_flow_proving_interlock: req.has_flow_proving_interlock.unwrap_or(false),
                locked: req.locked.unwrap_or(false),
            };
            let created = create_mep_bms_control_inner(state, create_req)?;
            let summary = format!(
                "Created BMS control #{} '{}' ({}, BACnet {}:{}, compliant={}).",
                created.id,
                created.name,
                created.sequence_kind,
                created.bacnet_object_type,
                created.bacnet_device_instance,
                created.bms_compliant
            );
            Ok((serde_json::to_value(&created).unwrap_or_else(|_| json!({})), summary))
        }
        "delete" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "Editor role required to delete BMS controls".to_string()));
            }
            let id = req.control_id.ok_or_else(|| (StatusCode::BAD_REQUEST, "control_id is required for delete".to_string()))?;
            let removed = delete_mep_bms_control_inner(state, id)?;
            let summary = format!("Deleted BMS control #{} '{}'.", removed.id, removed.name);
            Ok((json!({ "deleted": removed }), summary))
        }
        _ => Err((StatusCode::BAD_REQUEST, "action must be one of: list, create, delete".to_string())),
    }
}
