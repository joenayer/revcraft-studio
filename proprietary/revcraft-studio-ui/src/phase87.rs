//! Phase 87: Revit Healthcare, Laboratory & Cleanroom Specialized Systems Suite
//! (261 -> 264 MCP tools).
//!
//! - MG #262: Medical Gas & Vacuum Sizing (`revcraft_manage_medical_gas`,
//!   `GET/POST/DELETE /api/studio/healthcare/medical-gas`) — NFPA 99 Ch. 4–5
//!   (risk categories 1–3, simultaneous-use diversity, Type K/L copper sizing with
//!   3-regime Darcy–Weisbach / Swamee–Jain pressure drop from repo-local
//!   `mep-network-hardy-cross` skill, velocity caps, zone valve & alarm gates).
//! - CR #263: Cleanroom Air Changes, Filtration & Differential Pressurization
//!   (`revcraft_manage_cleanroom`, `GET/POST/DELETE /api/studio/healthcare/cleanroom`)
//!   — ISO 14644-1 / 14644-4 (ISO Classes 3–8 particle limits, min ACH, EN 1822 /
//!   ISO 29463 HEPA/ULPA filter grades, ceiling filter coverage, and positive/negative
//!   cascade differential pressurization with airflow balance verification).
//! - FH #264: Laboratory Fume Hood Exhaust, Face Velocity & VAV Control
//!   (`revcraft_manage_fume_hood`, `GET/POST/DELETE /api/studio/healthcare/fume-hood`)
//!   — ANSI/ASSP Z9.5 (face velocity containment band, VAV turndown & min lab dilution
//!   ACH, CAV/perchloric non-turndown enforcement, ASHRAE Ch. 21 Altshul–Tsal duct
//!   transport friction from `mep-network-hardy-cross`, 15.24 m/s stack discharge
//!   velocity, and mandatory face-velocity alarm).

use axum::{
    Json,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
};
use revcraft_cloud_workshare::Role;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{StudioCommand, StudioState, require_studio_role};

pub(crate) const MAX_MEDICAL_GAS_SYSTEMS: usize = 512;
pub(crate) const MAX_CLEANROOM_SYSTEMS: usize = 512;
pub(crate) const MAX_FUME_HOOD_SYSTEMS: usize = 512;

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

/// 3-regime Darcy-Weisbach friction factor (laminar + cubic Hermite transition + Swamee-Jain)
/// per repo-local `mep-network-hardy-cross` skill.
fn darcy_friction_factor(re: f64, roughness_m: f64, diameter_m: f64) -> f64 {
    if re <= 1.0 {
        return 64.0;
    }
    let rel_rough = roughness_m / diameter_m;
    let swamee_jain = |r: f64| -> f64 {
        let denom = (rel_rough / 3.7 + 5.74 / r.powf(0.9)).log10();
        0.25 / (denom * denom)
    };
    if re < 2300.0 {
        64.0 / re
    } else if re > 4000.0 {
        swamee_jain(re)
    } else {
        let t = (re - 2300.0) / 1700.0;
        let f_lam = 64.0 / 2300.0;
        let f_turb = swamee_jain(4000.0);
        let h00 = 2.0 * t * t * t - 3.0 * t * t + 1.0;
        let h01 = -2.0 * t * t * t + 3.0 * t * t;
        h00 * f_lam + h01 * f_turb
    }
}

/// Altshul-Tsal HVAC duct friction factor per ASHRAE Handbook Ch. 21 (`mep-network-hardy-cross`).
fn altshul_tsal_friction(re: f64, roughness_m: f64, diameter_m: f64) -> f64 {
    if re <= 1.0 {
        return 0.064;
    }
    let f_prime = 0.11 * (roughness_m / diameter_m + 68.0 / re).powf(0.25);
    if f_prime >= 0.018 { f_prime } else { 0.85 * f_prime + 0.0028 }
}

// ============================================================================
// Named Engineering Parameter Structs
// ============================================================================

struct MedicalGasParams {
    canonical: &'static str,
    is_vacuum: bool,
    default_lpm_per_outlet: f64,
    default_source_kpa: f64,
    min_source_kpa: f64,
    max_source_kpa: f64,
    max_velocity_m_s: f64,
    max_pressure_drop_kpa: f64,
    std_density_kg_m3: f64,
    dyn_viscosity_pa_s: f64,
}

struct IsoCleanroomParams {
    iso_class: u8,
    max_particles_05um_per_m3: u64,
    min_ach: f64,
    min_filter_rank: u8,
    min_filter_grade: &'static str,
    min_ceiling_coverage_pct: f64,
}

struct FumeHoodParams {
    canonical: &'static str,
    min_face_vel_m_s: f64,
    max_face_vel_m_s: f64,
    requires_constant_volume: bool,
}

fn medical_gas_params(raw: &str) -> Result<MedicalGasParams, (StatusCode, String)> {
    // NFPA 99 Table 5.1.11 / §5.1.10 standard operating pressures & pressure drop limits
    match raw.trim().to_ascii_lowercase().as_str() {
        "oxygen" => Ok(MedicalGasParams {
            canonical: "oxygen",
            is_vacuum: false,
            default_lpm_per_outlet: 20.0,
            default_source_kpa: 345.0,
            min_source_kpa: 345.0,
            max_source_kpa: 380.0,
            max_velocity_m_s: 20.0,
            max_pressure_drop_kpa: 34.5,
            std_density_kg_m3: 1.331,
            dyn_viscosity_pa_s: 2.04e-5,
        }),
        "medical_air" => Ok(MedicalGasParams {
            canonical: "medical_air",
            is_vacuum: false,
            default_lpm_per_outlet: 20.0,
            default_source_kpa: 345.0,
            min_source_kpa: 345.0,
            max_source_kpa: 380.0,
            max_velocity_m_s: 20.0,
            max_pressure_drop_kpa: 34.5,
            std_density_kg_m3: 1.204,
            dyn_viscosity_pa_s: 1.825e-5,
        }),
        "nitrous_oxide" => Ok(MedicalGasParams {
            canonical: "nitrous_oxide",
            is_vacuum: false,
            default_lpm_per_outlet: 15.0,
            default_source_kpa: 345.0,
            min_source_kpa: 345.0,
            max_source_kpa: 380.0,
            max_velocity_m_s: 20.0,
            max_pressure_drop_kpa: 34.5,
            std_density_kg_m3: 1.836,
            dyn_viscosity_pa_s: 1.46e-5,
        }),
        "nitrogen" => Ok(MedicalGasParams {
            canonical: "nitrogen",
            is_vacuum: false,
            default_lpm_per_outlet: 140.0,
            default_source_kpa: 1100.0,
            min_source_kpa: 1100.0,
            max_source_kpa: 1275.0,
            max_velocity_m_s: 20.0,
            max_pressure_drop_kpa: 138.0,
            std_density_kg_m3: 1.165,
            dyn_viscosity_pa_s: 1.76e-5,
        }),
        "medical_vacuum" => Ok(MedicalGasParams {
            canonical: "medical_vacuum",
            is_vacuum: true,
            default_lpm_per_outlet: 28.3,
            default_source_kpa: 54.0,
            min_source_kpa: 40.0,
            max_source_kpa: 75.0,
            max_velocity_m_s: 25.0,
            max_pressure_drop_kpa: 10.1,
            std_density_kg_m3: 1.204,
            dyn_viscosity_pa_s: 1.825e-5,
        }),
        "wagd" => Ok(MedicalGasParams {
            canonical: "wagd",
            is_vacuum: true,
            default_lpm_per_outlet: 28.3,
            default_source_kpa: 45.0,
            min_source_kpa: 30.0,
            max_source_kpa: 68.0,
            max_velocity_m_s: 25.0,
            max_pressure_drop_kpa: 10.1,
            std_density_kg_m3: 1.204,
            dyn_viscosity_pa_s: 1.825e-5,
        }),
        _ => Err((
            StatusCode::BAD_REQUEST,
            "gas_service must be oxygen, medical_air, nitrous_oxide, nitrogen, medical_vacuum, or wagd".into(),
        )),
    }
}

fn nfpa99_diversity_factor(outlets: u32) -> f64 {
    match outlets {
        0 | 1 => 1.0,
        2..=3 => 0.85,
        4..=10 => 0.65,
        11..=25 => 0.50,
        26..=50 => 0.35,
        _ => 0.25,
    }
}

fn iso_cleanroom_params(iso_class: u8) -> Result<IsoCleanroomParams, (StatusCode, String)> {
    // ISO 14644-1 Table 1 (>= 0.5 um) & ISO 14644-4 design ACH / filter / coverage baselines
    match iso_class {
        3 => Ok(IsoCleanroomParams {
            iso_class: 3,
            max_particles_05um_per_m3: 35,
            min_ach: 500.0,
            min_filter_rank: 3,
            min_filter_grade: "U15",
            min_ceiling_coverage_pct: 80.0,
        }),
        4 => Ok(IsoCleanroomParams {
            iso_class: 4,
            max_particles_05um_per_m3: 352,
            min_ach: 300.0,
            min_filter_rank: 3,
            min_filter_grade: "U15",
            min_ceiling_coverage_pct: 70.0,
        }),
        5 => Ok(IsoCleanroomParams {
            iso_class: 5,
            max_particles_05um_per_m3: 3_520,
            min_ach: 240.0,
            min_filter_rank: 2,
            min_filter_grade: "H14",
            min_ceiling_coverage_pct: 60.0,
        }),
        6 => Ok(IsoCleanroomParams {
            iso_class: 6,
            max_particles_05um_per_m3: 35_200,
            min_ach: 70.0,
            min_filter_rank: 2,
            min_filter_grade: "H14",
            min_ceiling_coverage_pct: 25.0,
        }),
        7 => Ok(IsoCleanroomParams {
            iso_class: 7,
            max_particles_05um_per_m3: 352_000,
            min_ach: 30.0,
            min_filter_rank: 1,
            min_filter_grade: "H13",
            min_ceiling_coverage_pct: 15.0,
        }),
        8 => Ok(IsoCleanroomParams {
            iso_class: 8,
            max_particles_05um_per_m3: 3_520_000,
            min_ach: 15.0,
            min_filter_rank: 1,
            min_filter_grade: "H13",
            min_ceiling_coverage_pct: 4.0,
        }),
        _ => Err((StatusCode::BAD_REQUEST, "iso_class must be 3..=8 per ISO 14644-1".into())),
    }
}

fn filter_grade_rank(raw: &str) -> Result<(&'static str, u8, f64), (StatusCode, String)> {
    // EN 1822 / ISO 29463 MPPS efficiency
    match raw.trim().to_ascii_uppercase().as_str() {
        "MERV14" => Ok(("MERV14", 0, 95.0)),
        "H13" => Ok(("H13", 1, 99.95)),
        "H14" => Ok(("H14", 2, 99.995)),
        "U15" => Ok(("U15", 3, 99.9995)),
        "U16" => Ok(("U16", 4, 99.99995)),
        "U17" => Ok(("U17", 5, 99.999995)),
        _ => Err((StatusCode::BAD_REQUEST, "filter_grade must be MERV14, H13, H14, U15, U16, or U17".into())),
    }
}

fn fume_hood_params(raw: &str) -> Result<FumeHoodParams, (StatusCode, String)> {
    // ANSI/ASSP Z9.5 face velocity containment bands & constant-volume requirements
    match raw.trim().to_ascii_lowercase().as_str() {
        "vav_bench" => {
            Ok(FumeHoodParams { canonical: "vav_bench", min_face_vel_m_s: 0.40, max_face_vel_m_s: 0.60, requires_constant_volume: false })
        }
        "cav_bench" => {
            Ok(FumeHoodParams { canonical: "cav_bench", min_face_vel_m_s: 0.40, max_face_vel_m_s: 0.60, requires_constant_volume: true })
        }
        "walk_in" => {
            Ok(FumeHoodParams { canonical: "walk_in", min_face_vel_m_s: 0.40, max_face_vel_m_s: 0.60, requires_constant_volume: false })
        }
        "radioisotope" => Ok(FumeHoodParams {
            canonical: "radioisotope",
            min_face_vel_m_s: 0.50,
            max_face_vel_m_s: 0.65,
            requires_constant_volume: false,
        }),
        "perchloric" => {
            Ok(FumeHoodParams { canonical: "perchloric", min_face_vel_m_s: 0.50, max_face_vel_m_s: 0.65, requires_constant_volume: true })
        }
        _ => Err((StatusCode::BAD_REQUEST, "hood_type must be vav_bench, cav_bench, walk_in, radioisotope, or perchloric".into())),
    }
}

fn default_gas_service() -> String {
    "oxygen".to_string()
}
fn default_risk_category() -> String {
    "category_1".to_string()
}
fn default_pipe_length_m() -> f64 {
    50.0
}
fn default_iso_class() -> u8 {
    7
}
fn default_ceiling_height_m() -> f64 {
    3.0
}
fn default_filter_grade() -> String {
    "H13".to_string()
}
fn default_pressurization_mode() -> String {
    "positive".to_string()
}
fn default_hood_type() -> String {
    "vav_bench".to_string()
}
fn default_sash_width_m() -> f64 {
    1.5
}
fn default_sash_height_m() -> f64 {
    0.45
}
fn default_vav_turndown() -> f64 {
    0.35
}
fn default_duct_diameter_mm() -> f64 {
    250.0
}
fn default_lab_volume_m3() -> f64 {
    100.0
}

// ============================================================================
// 1. MG #262: Medical Gas & Vacuum Sizing (NFPA 99)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateMedicalGasRequest {
    pub(crate) name: String,
    #[serde(default = "default_gas_service")]
    pub(crate) gas_service: String,
    #[serde(default = "default_risk_category")]
    pub(crate) risk_category: String,
    pub(crate) outlet_count: u32,
    #[serde(default)]
    pub(crate) per_outlet_flow_lpm: Option<f64>,
    #[serde(default)]
    pub(crate) diversity_factor: Option<f64>,
    pub(crate) pipe_nominal_diameter_mm: f64,
    #[serde(default = "default_pipe_length_m")]
    pub(crate) equivalent_pipe_length_m: f64,
    #[serde(default)]
    pub(crate) source_pressure_kpa: Option<f64>,
    #[serde(default)]
    pub(crate) zone_valve_box_installed: bool,
    #[serde(default)]
    pub(crate) master_area_alarms_installed: bool,
    #[serde(default)]
    pub(crate) locked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct MedicalGasRecord {
    pub(crate) id: u32,
    pub(crate) name: String,
    pub(crate) gas_service: String,
    pub(crate) risk_category: String,
    pub(crate) outlet_count: u32,
    pub(crate) diversity_factor: f64,
    pub(crate) design_flow_slpm: f64,
    pub(crate) pipe_nominal_diameter_mm: f64,
    pub(crate) source_pressure_kpa: f64,
    pub(crate) gas_velocity_m_s: f64,
    pub(crate) pressure_drop_kpa: f64,
    pub(crate) max_pressure_drop_kpa: f64,
    pub(crate) source_pressure_ok: bool,
    pub(crate) velocity_ok: bool,
    pub(crate) pressure_drop_ok: bool,
    pub(crate) safety_controls_ok: bool,
    pub(crate) code_compliant: bool,
    pub(crate) locked: bool,
}

fn build_medical_gas(id: u32, req: &CreateMedicalGasRequest) -> Result<MedicalGasRecord, (StatusCode, String)> {
    let name = validate_text(&req.name, "name")?;
    let gas = medical_gas_params(&req.gas_service)?;
    let risk_cat = match req.risk_category.trim().to_ascii_lowercase().as_str() {
        "category_1" => "category_1",
        "category_2" => "category_2",
        "category_3" => "category_3",
        _ => return Err((StatusCode::BAD_REQUEST, "risk_category must be category_1, category_2, or category_3".into())),
    };
    if req.outlet_count == 0 || req.outlet_count > 2000 {
        return Err((StatusCode::BAD_REQUEST, "outlet_count must be 1..=2000".into()));
    }
    let lpm_each = match req.per_outlet_flow_lpm {
        Some(v) => check_finite_range(v, 1.0, 500.0, "per_outlet_flow_lpm")?,
        None => gas.default_lpm_per_outlet,
    };
    let diversity = match req.diversity_factor {
        Some(v) => check_finite_range(v, 0.05, 1.0, "diversity_factor")?,
        None => nfpa99_diversity_factor(req.outlet_count),
    };
    let d_mm = check_finite_range(req.pipe_nominal_diameter_mm, 10.0, 200.0, "pipe_nominal_diameter_mm")?;
    let length_m = check_finite_range(req.equivalent_pipe_length_m, 1.0, 2000.0, "equivalent_pipe_length_m")?;
    let src_p_kpa = match req.source_pressure_kpa {
        Some(v) => check_finite_range(v, 5.0, 2500.0, "source_pressure_kpa")?,
        None => gas.default_source_kpa,
    };

    let design_flow_slpm = (req.outlet_count as f64) * lpm_each * diversity;
    let p_abs_kpa = if gas.is_vacuum { (101.325 - src_p_kpa).max(20.0) } else { 101.325 + src_p_kpa };
    let q_actual_m3_s = (design_flow_slpm / 60_000.0) * (101.325 / p_abs_kpa);
    let d_m = d_mm / 1000.0;
    let area_m2 = std::f64::consts::FRAC_PI_4 * d_m * d_m;
    let velocity_m_s = q_actual_m3_s / area_m2;
    let rho_op = gas.std_density_kg_m3 * (p_abs_kpa / 101.325);
    let re = (rho_op * velocity_m_s * d_m) / gas.dyn_viscosity_pa_s;
    // Drawn Type K/L medical copper roughness = 0.0015 mm
    let f_darcy = darcy_friction_factor(re, 1.5e-6, d_m);
    let dp_kpa = f_darcy * (length_m / d_m) * (0.5 * rho_op * velocity_m_s * velocity_m_s) / 1000.0;

    let source_pressure_ok = src_p_kpa >= gas.min_source_kpa - 1e-6 && src_p_kpa <= gas.max_source_kpa + 1e-6;
    let velocity_ok = velocity_m_s <= gas.max_velocity_m_s + 1e-6;
    let pressure_drop_ok = dp_kpa <= gas.max_pressure_drop_kpa + 1e-6;
    let safety_controls_ok = match risk_cat {
        "category_1" | "category_2" => req.zone_valve_box_installed && req.master_area_alarms_installed,
        _ => req.zone_valve_box_installed,
    };
    let code_compliant = source_pressure_ok && velocity_ok && pressure_drop_ok && safety_controls_ok;

    Ok(MedicalGasRecord {
        id,
        name,
        gas_service: gas.canonical.to_string(),
        risk_category: risk_cat.to_string(),
        outlet_count: req.outlet_count,
        diversity_factor: (diversity * 1000.0).round() / 1000.0,
        design_flow_slpm: (design_flow_slpm * 100.0).round() / 100.0,
        pipe_nominal_diameter_mm: d_mm,
        source_pressure_kpa: src_p_kpa,
        gas_velocity_m_s: (velocity_m_s * 1000.0).round() / 1000.0,
        pressure_drop_kpa: (dp_kpa * 1000.0).round() / 1000.0,
        max_pressure_drop_kpa: gas.max_pressure_drop_kpa,
        source_pressure_ok,
        velocity_ok,
        pressure_drop_ok,
        safety_controls_ok,
        code_compliant,
        locked: req.locked,
    })
}

pub(crate) fn create_medical_gas_inner(
    state: &StudioState,
    req: &CreateMedicalGasRequest,
) -> Result<MedicalGasRecord, (StatusCode, String)> {
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".into()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".into()))?;
    if cat.medical_gas_systems.len() >= MAX_MEDICAL_GAS_SYSTEMS {
        return Err((StatusCode::BAD_REQUEST, format!("Maximum {MAX_MEDICAL_GAS_SYSTEMS} medical gas systems reached")));
    }
    let next_id = cat
        .medical_gas_systems
        .iter()
        .map(|r| r.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "Medical gas ID overflow".into()))?;
    let rec = build_medical_gas(next_id, req)?;
    let before = cat.medical_gas_systems.clone();
    cat.medical_gas_systems.push(rec.clone());
    let after = cat.medical_gas_systems.clone();
    hist.push_undo(StudioCommand::SetMedicalGasSystems { before, after });
    Ok(rec)
}

pub(crate) fn delete_medical_gas_inner(state: &StudioState, id: u32) -> Result<MedicalGasRecord, (StatusCode, String)> {
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".into()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".into()))?;
    let pos = cat
        .medical_gas_systems
        .iter()
        .position(|r| r.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("Medical gas system {id} not found")))?;
    if cat.medical_gas_systems[pos].locked {
        return Err((StatusCode::CONFLICT, format!("Medical gas system {id} is locked")));
    }
    let before = cat.medical_gas_systems.clone();
    let removed = cat.medical_gas_systems.remove(pos);
    let after = cat.medical_gas_systems.clone();
    hist.push_undo(StudioCommand::SetMedicalGasSystems { before, after });
    Ok(removed)
}

pub(crate) async fn api_list_medical_gas(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".into()))?;
    Ok(Json(json!({ "medical_gas_systems": cat.medical_gas_systems, "count": cat.medical_gas_systems.len() })))
}

pub(crate) async fn api_create_medical_gas(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateMedicalGasRequest>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let rec = create_medical_gas_inner(&state, &req)?;
    Ok((StatusCode::CREATED, Json(json!({ "medical_gas": rec }))))
}

pub(crate) async fn api_delete_medical_gas(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let removed = delete_medical_gas_inner(&state, id)?;
    Ok(Json(json!({ "deleted": removed })))
}

// ============================================================================
// 2. CR #263: Cleanroom Air Changes, Filtration & Pressurization (ISO 14644)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateCleanroomRequest {
    pub(crate) name: String,
    #[serde(default = "default_iso_class")]
    pub(crate) iso_class: u8,
    pub(crate) room_area_m2: f64,
    #[serde(default = "default_ceiling_height_m")]
    pub(crate) ceiling_height_m: f64,
    pub(crate) supply_airflow_m3_h: f64,
    pub(crate) exhaust_return_airflow_m3_h: f64,
    #[serde(default = "default_filter_grade")]
    pub(crate) filter_grade: String,
    #[serde(default)]
    pub(crate) ceiling_filter_coverage_pct: f64,
    #[serde(default)]
    pub(crate) design_diff_pressure_pa: f64,
    #[serde(default = "default_pressurization_mode")]
    pub(crate) pressurization_mode: String,
    #[serde(default)]
    pub(crate) locked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct CleanroomRecord {
    pub(crate) id: u32,
    pub(crate) name: String,
    pub(crate) iso_class: u8,
    pub(crate) max_particles_05um_per_m3: u64,
    pub(crate) room_volume_m3: f64,
    pub(crate) achieved_ach: f64,
    pub(crate) min_required_ach: f64,
    pub(crate) filter_grade: String,
    pub(crate) min_required_filter_grade: String,
    pub(crate) filter_mpps_efficiency_pct: f64,
    pub(crate) ceiling_filter_coverage_pct: f64,
    pub(crate) net_airflow_m3_h: f64,
    pub(crate) design_diff_pressure_pa: f64,
    pub(crate) pressurization_mode: String,
    pub(crate) ach_ok: bool,
    pub(crate) filtration_ok: bool,
    pub(crate) pressurization_ok: bool,
    pub(crate) code_compliant: bool,
    pub(crate) locked: bool,
}

fn build_cleanroom(id: u32, req: &CreateCleanroomRequest) -> Result<CleanroomRecord, (StatusCode, String)> {
    let name = validate_text(&req.name, "name")?;
    let iso = iso_cleanroom_params(req.iso_class)?;
    let (filter_canon, filter_rank, filter_eff) = filter_grade_rank(&req.filter_grade)?;
    let mode = match req.pressurization_mode.trim().to_ascii_lowercase().as_str() {
        "positive" => "positive",
        "negative" => "negative",
        _ => return Err((StatusCode::BAD_REQUEST, "pressurization_mode must be positive or negative".into())),
    };
    let area_m2 = check_finite_range(req.room_area_m2, 4.0, 50_000.0, "room_area_m2")?;
    let height_m = check_finite_range(req.ceiling_height_m, 2.4, 12.0, "ceiling_height_m")?;
    let supply_m3_h = check_finite_range(req.supply_airflow_m3_h, 100.0, 5_000_000.0, "supply_airflow_m3_h")?;
    let exhaust_m3_h = check_finite_range(req.exhaust_return_airflow_m3_h, 0.0, 5_000_000.0, "exhaust_return_airflow_m3_h")?;
    let coverage_pct = check_finite_range(req.ceiling_filter_coverage_pct, 0.0, 100.0, "ceiling_filter_coverage_pct")?;
    let diff_p_pa = check_finite_range(req.design_diff_pressure_pa, -100.0, 150.0, "design_diff_pressure_pa")?;

    let volume_m3 = area_m2 * height_m;
    let achieved_ach = supply_m3_h / volume_m3;
    let net_airflow_m3_h = supply_m3_h - exhaust_m3_h;

    let ach_ok = achieved_ach >= iso.min_ach - 1e-6;
    let filtration_ok = filter_rank >= iso.min_filter_rank && coverage_pct >= iso.min_ceiling_coverage_pct - 1e-6;
    let pressurization_ok = match mode {
        "positive" => (12.5 - 1e-6..=60.0 + 1e-6).contains(&diff_p_pa) && net_airflow_m3_h > 0.0,
        _ => (-60.0 - 1e-6..=-12.5 + 1e-6).contains(&diff_p_pa) && net_airflow_m3_h < 0.0,
    };
    let code_compliant = ach_ok && filtration_ok && pressurization_ok;

    Ok(CleanroomRecord {
        id,
        name,
        iso_class: iso.iso_class,
        max_particles_05um_per_m3: iso.max_particles_05um_per_m3,
        room_volume_m3: (volume_m3 * 100.0).round() / 100.0,
        achieved_ach: (achieved_ach * 100.0).round() / 100.0,
        min_required_ach: iso.min_ach,
        filter_grade: filter_canon.to_string(),
        min_required_filter_grade: iso.min_filter_grade.to_string(),
        filter_mpps_efficiency_pct: filter_eff,
        ceiling_filter_coverage_pct: coverage_pct,
        net_airflow_m3_h: (net_airflow_m3_h * 100.0).round() / 100.0,
        design_diff_pressure_pa: diff_p_pa,
        pressurization_mode: mode.to_string(),
        ach_ok,
        filtration_ok,
        pressurization_ok,
        code_compliant,
        locked: req.locked,
    })
}

pub(crate) fn create_cleanroom_inner(state: &StudioState, req: &CreateCleanroomRequest) -> Result<CleanroomRecord, (StatusCode, String)> {
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".into()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".into()))?;
    if cat.cleanroom_systems.len() >= MAX_CLEANROOM_SYSTEMS {
        return Err((StatusCode::BAD_REQUEST, format!("Maximum {MAX_CLEANROOM_SYSTEMS} cleanroom systems reached")));
    }
    let next_id = cat
        .cleanroom_systems
        .iter()
        .map(|r| r.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "Cleanroom ID overflow".into()))?;
    let rec = build_cleanroom(next_id, req)?;
    let before = cat.cleanroom_systems.clone();
    cat.cleanroom_systems.push(rec.clone());
    let after = cat.cleanroom_systems.clone();
    hist.push_undo(StudioCommand::SetCleanroomSystems { before, after });
    Ok(rec)
}

pub(crate) fn delete_cleanroom_inner(state: &StudioState, id: u32) -> Result<CleanroomRecord, (StatusCode, String)> {
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".into()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".into()))?;
    let pos = cat
        .cleanroom_systems
        .iter()
        .position(|r| r.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("Cleanroom {id} not found")))?;
    if cat.cleanroom_systems[pos].locked {
        return Err((StatusCode::CONFLICT, format!("Cleanroom {id} is locked")));
    }
    let before = cat.cleanroom_systems.clone();
    let removed = cat.cleanroom_systems.remove(pos);
    let after = cat.cleanroom_systems.clone();
    hist.push_undo(StudioCommand::SetCleanroomSystems { before, after });
    Ok(removed)
}

pub(crate) async fn api_list_cleanrooms(State(state): State<StudioState>, headers: HeaderMap) -> Result<Json<Value>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".into()))?;
    Ok(Json(json!({ "cleanrooms": cat.cleanroom_systems, "count": cat.cleanroom_systems.len() })))
}

pub(crate) async fn api_create_cleanroom(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateCleanroomRequest>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let rec = create_cleanroom_inner(&state, &req)?;
    Ok((StatusCode::CREATED, Json(json!({ "cleanroom": rec }))))
}

pub(crate) async fn api_delete_cleanroom(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let removed = delete_cleanroom_inner(&state, id)?;
    Ok(Json(json!({ "deleted": removed })))
}

// ============================================================================
// 3. FH #264: Laboratory Fume Hood Exhaust, Face Velocity & VAV Control
//    (ANSI/ASSP Z9.5 + ASHRAE Ch. 21 Altshul-Tsal duct friction)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateFumeHoodRequest {
    pub(crate) name: String,
    #[serde(default = "default_hood_type")]
    pub(crate) hood_type: String,
    #[serde(default = "default_sash_width_m")]
    pub(crate) sash_width_m: f64,
    #[serde(default = "default_sash_height_m")]
    pub(crate) operating_sash_height_m: f64,
    pub(crate) exhaust_airflow_m3_h: f64,
    #[serde(default = "default_vav_turndown")]
    pub(crate) vav_turndown_ratio: f64,
    #[serde(default = "default_duct_diameter_mm")]
    pub(crate) exhaust_duct_diameter_mm: f64,
    #[serde(default)]
    pub(crate) stack_discharge_velocity_m_s: f64,
    #[serde(default = "default_lab_volume_m3")]
    pub(crate) lab_volume_m3: f64,
    #[serde(default)]
    pub(crate) face_velocity_alarm_installed: bool,
    #[serde(default)]
    pub(crate) locked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct FumeHoodRecord {
    pub(crate) id: u32,
    pub(crate) name: String,
    pub(crate) hood_type: String,
    pub(crate) sash_open_area_m2: f64,
    pub(crate) exhaust_airflow_m3_h: f64,
    pub(crate) min_vav_exhaust_m3_h: f64,
    pub(crate) face_velocity_m_s: f64,
    pub(crate) lab_min_dilution_ach: f64,
    pub(crate) duct_velocity_m_s: f64,
    pub(crate) duct_friction_pa_per_m: f64,
    pub(crate) stack_discharge_velocity_m_s: f64,
    pub(crate) face_velocity_ok: bool,
    pub(crate) vav_dilution_ok: bool,
    pub(crate) duct_and_stack_ok: bool,
    pub(crate) alarm_ok: bool,
    pub(crate) code_compliant: bool,
    pub(crate) locked: bool,
}

fn build_fume_hood(id: u32, req: &CreateFumeHoodRequest) -> Result<FumeHoodRecord, (StatusCode, String)> {
    let name = validate_text(&req.name, "name")?;
    let hood = fume_hood_params(&req.hood_type)?;
    let sash_w = check_finite_range(req.sash_width_m, 0.6, 3.6, "sash_width_m")?;
    let sash_h = check_finite_range(req.operating_sash_height_m, 0.15, 1.2, "operating_sash_height_m")?;
    let exhaust_m3_h = check_finite_range(req.exhaust_airflow_m3_h, 100.0, 50_000.0, "exhaust_airflow_m3_h")?;
    let turndown = check_finite_range(req.vav_turndown_ratio, 0.10, 1.0, "vav_turndown_ratio")?;
    let duct_d_mm = check_finite_range(req.exhaust_duct_diameter_mm, 100.0, 1200.0, "exhaust_duct_diameter_mm")?;
    let stack_vel = check_finite_range(req.stack_discharge_velocity_m_s, 0.0, 40.0, "stack_discharge_velocity_m_s")?;
    let lab_vol_m3 = check_finite_range(req.lab_volume_m3, 10.0, 20_000.0, "lab_volume_m3")?;

    let sash_area_m2 = sash_w * sash_h;
    let q_m3_s = exhaust_m3_h / 3600.0;
    let face_vel_m_s = q_m3_s / sash_area_m2;
    let min_vav_m3_h = exhaust_m3_h * turndown;
    let lab_min_ach = min_vav_m3_h / lab_vol_m3;

    // ASHRAE Ch. 21 air properties (rho = 1.204 kg/m^3, nu = 1.516e-5 m^2/s, eps = 0.09 mm)
    let duct_d_m = duct_d_mm / 1000.0;
    let duct_area_m2 = std::f64::consts::FRAC_PI_4 * duct_d_m * duct_d_m;
    let duct_vel_m_s = q_m3_s / duct_area_m2;
    let re_air = (duct_vel_m_s * duct_d_m) / 1.516e-5;
    let f_duct = altshul_tsal_friction(re_air, 0.00009, duct_d_m);
    let dp_per_m = (f_duct / duct_d_m) * (0.5 * 1.204 * duct_vel_m_s * duct_vel_m_s);

    let face_velocity_ok = face_vel_m_s >= hood.min_face_vel_m_s - 1e-6 && face_vel_m_s <= hood.max_face_vel_m_s + 1e-6;
    let turndown_ok = if hood.requires_constant_volume { turndown >= 0.99 - 1e-6 } else { turndown >= 0.25 - 1e-6 };
    let vav_dilution_ok = turndown_ok && lab_min_ach >= 4.0 - 1e-6;
    // ANSI/ASSP Z9.5 §5.3.2 stack discharge >= 15.24 m/s (3000 fpm) + duct transport 5.0..=12.5 m/s
    let duct_and_stack_ok = (5.0 - 1e-6..=12.5 + 1e-6).contains(&duct_vel_m_s) && stack_vel >= 15.24 - 1e-6;
    let alarm_ok = req.face_velocity_alarm_installed;
    let code_compliant = face_velocity_ok && vav_dilution_ok && duct_and_stack_ok && alarm_ok;

    Ok(FumeHoodRecord {
        id,
        name,
        hood_type: hood.canonical.to_string(),
        sash_open_area_m2: (sash_area_m2 * 1000.0).round() / 1000.0,
        exhaust_airflow_m3_h: exhaust_m3_h,
        min_vav_exhaust_m3_h: (min_vav_m3_h * 100.0).round() / 100.0,
        face_velocity_m_s: (face_vel_m_s * 1000.0).round() / 1000.0,
        lab_min_dilution_ach: (lab_min_ach * 100.0).round() / 100.0,
        duct_velocity_m_s: (duct_vel_m_s * 1000.0).round() / 1000.0,
        duct_friction_pa_per_m: (dp_per_m * 1000.0).round() / 1000.0,
        stack_discharge_velocity_m_s: stack_vel,
        face_velocity_ok,
        vav_dilution_ok,
        duct_and_stack_ok,
        alarm_ok,
        code_compliant,
        locked: req.locked,
    })
}

pub(crate) fn create_fume_hood_inner(state: &StudioState, req: &CreateFumeHoodRequest) -> Result<FumeHoodRecord, (StatusCode, String)> {
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".into()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".into()))?;
    if cat.fume_hood_systems.len() >= MAX_FUME_HOOD_SYSTEMS {
        return Err((StatusCode::BAD_REQUEST, format!("Maximum {MAX_FUME_HOOD_SYSTEMS} fume hood systems reached")));
    }
    let next_id = cat
        .fume_hood_systems
        .iter()
        .map(|r| r.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "Fume hood ID overflow".into()))?;
    let rec = build_fume_hood(next_id, req)?;
    let before = cat.fume_hood_systems.clone();
    cat.fume_hood_systems.push(rec.clone());
    let after = cat.fume_hood_systems.clone();
    hist.push_undo(StudioCommand::SetFumeHoodSystems { before, after });
    Ok(rec)
}

pub(crate) fn delete_fume_hood_inner(state: &StudioState, id: u32) -> Result<FumeHoodRecord, (StatusCode, String)> {
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".into()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".into()))?;
    let pos = cat
        .fume_hood_systems
        .iter()
        .position(|r| r.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("Fume hood {id} not found")))?;
    if cat.fume_hood_systems[pos].locked {
        return Err((StatusCode::CONFLICT, format!("Fume hood {id} is locked")));
    }
    let before = cat.fume_hood_systems.clone();
    let removed = cat.fume_hood_systems.remove(pos);
    let after = cat.fume_hood_systems.clone();
    hist.push_undo(StudioCommand::SetFumeHoodSystems { before, after });
    Ok(removed)
}

pub(crate) async fn api_list_fume_hoods(State(state): State<StudioState>, headers: HeaderMap) -> Result<Json<Value>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".into()))?;
    Ok(Json(json!({ "fume_hoods": cat.fume_hood_systems, "count": cat.fume_hood_systems.len() })))
}

pub(crate) async fn api_create_fume_hood(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateFumeHoodRequest>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let rec = create_fume_hood_inner(&state, &req)?;
    Ok((StatusCode::CREATED, Json(json!({ "fume_hood": rec }))))
}

pub(crate) async fn api_delete_fume_hood(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let removed = delete_fume_hood_inner(&state, id)?;
    Ok(Json(json!({ "deleted": removed })))
}

// ============================================================================
// MCP Tool Requests & Handlers (#262 - #264)
// ============================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct MedicalGasMcpRequest {
    pub(crate) action: String,
    #[serde(default)]
    pub(crate) id: Option<u32>,
    #[serde(default)]
    pub(crate) name: Option<String>,
    #[serde(default = "default_gas_service")]
    pub(crate) gas_service: String,
    #[serde(default = "default_risk_category")]
    pub(crate) risk_category: String,
    #[serde(default)]
    pub(crate) outlet_count: Option<u32>,
    #[serde(default)]
    pub(crate) per_outlet_flow_lpm: Option<f64>,
    #[serde(default)]
    pub(crate) diversity_factor: Option<f64>,
    #[serde(default)]
    pub(crate) pipe_nominal_diameter_mm: Option<f64>,
    #[serde(default = "default_pipe_length_m")]
    pub(crate) equivalent_pipe_length_m: f64,
    #[serde(default)]
    pub(crate) source_pressure_kpa: Option<f64>,
    #[serde(default)]
    pub(crate) zone_valve_box_installed: bool,
    #[serde(default)]
    pub(crate) master_area_alarms_installed: bool,
    #[serde(default)]
    pub(crate) locked: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CleanroomMcpRequest {
    pub(crate) action: String,
    #[serde(default)]
    pub(crate) id: Option<u32>,
    #[serde(default)]
    pub(crate) name: Option<String>,
    #[serde(default = "default_iso_class")]
    pub(crate) iso_class: u8,
    #[serde(default)]
    pub(crate) room_area_m2: Option<f64>,
    #[serde(default = "default_ceiling_height_m")]
    pub(crate) ceiling_height_m: f64,
    #[serde(default)]
    pub(crate) supply_airflow_m3_h: Option<f64>,
    #[serde(default)]
    pub(crate) exhaust_return_airflow_m3_h: Option<f64>,
    #[serde(default = "default_filter_grade")]
    pub(crate) filter_grade: String,
    #[serde(default)]
    pub(crate) ceiling_filter_coverage_pct: f64,
    #[serde(default)]
    pub(crate) design_diff_pressure_pa: f64,
    #[serde(default = "default_pressurization_mode")]
    pub(crate) pressurization_mode: String,
    #[serde(default)]
    pub(crate) locked: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct FumeHoodMcpRequest {
    pub(crate) action: String,
    #[serde(default)]
    pub(crate) id: Option<u32>,
    #[serde(default)]
    pub(crate) name: Option<String>,
    #[serde(default = "default_hood_type")]
    pub(crate) hood_type: String,
    #[serde(default = "default_sash_width_m")]
    pub(crate) sash_width_m: f64,
    #[serde(default = "default_sash_height_m")]
    pub(crate) operating_sash_height_m: f64,
    #[serde(default)]
    pub(crate) exhaust_airflow_m3_h: Option<f64>,
    #[serde(default = "default_vav_turndown")]
    pub(crate) vav_turndown_ratio: f64,
    #[serde(default = "default_duct_diameter_mm")]
    pub(crate) exhaust_duct_diameter_mm: f64,
    #[serde(default)]
    pub(crate) stack_discharge_velocity_m_s: f64,
    #[serde(default = "default_lab_volume_m3")]
    pub(crate) lab_volume_m3: f64,
    #[serde(default)]
    pub(crate) face_velocity_alarm_installed: bool,
    #[serde(default)]
    pub(crate) locked: bool,
}

pub(crate) fn mcp_manage_medical_gas(
    state: &StudioState,
    _actor: &str,
    role: Role,
    req: MedicalGasMcpRequest,
) -> Result<(Value, String), (StatusCode, String)> {
    match req.action.trim().to_ascii_lowercase().as_str() {
        "list" => {
            let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".into()))?;
            let count = cat.medical_gas_systems.len();
            Ok((json!({ "medical_gas_systems": cat.medical_gas_systems, "count": count }), format!("Listed {count} medical gas systems.")))
        }
        "create" => {
            ensure_editor(role)?;
            let create_req = CreateMedicalGasRequest {
                name: req.name.ok_or_else(|| (StatusCode::BAD_REQUEST, "name is required for create".into()))?,
                gas_service: req.gas_service,
                risk_category: req.risk_category,
                outlet_count: req.outlet_count.ok_or_else(|| (StatusCode::BAD_REQUEST, "outlet_count is required".into()))?,
                per_outlet_flow_lpm: req.per_outlet_flow_lpm,
                diversity_factor: req.diversity_factor,
                pipe_nominal_diameter_mm: req
                    .pipe_nominal_diameter_mm
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "pipe_nominal_diameter_mm is required".into()))?,
                equivalent_pipe_length_m: req.equivalent_pipe_length_m,
                source_pressure_kpa: req.source_pressure_kpa,
                zone_valve_box_installed: req.zone_valve_box_installed,
                master_area_alarms_installed: req.master_area_alarms_installed,
                locked: req.locked,
            };
            let rec = create_medical_gas_inner(state, &create_req)?;
            let summary = format!(
                "Created medical gas system #{} '{}' ({}, Q={} SLPM, V={} m/s, dP={} kPa, compliant={}).",
                rec.id, rec.name, rec.gas_service, rec.design_flow_slpm, rec.gas_velocity_m_s, rec.pressure_drop_kpa, rec.code_compliant
            );
            Ok((json!({ "medical_gas": rec }), summary))
        }
        "delete" => {
            ensure_editor(role)?;
            let id = req.id.ok_or_else(|| (StatusCode::BAD_REQUEST, "id is required for delete".into()))?;
            let removed = delete_medical_gas_inner(state, id)?;
            Ok((json!({ "deleted": removed }), format!("Deleted medical gas system #{} '{}'.", removed.id, removed.name)))
        }
        _ => Err((StatusCode::BAD_REQUEST, "action must be list, create, or delete".into())),
    }
}

pub(crate) fn mcp_manage_cleanroom(
    state: &StudioState,
    _actor: &str,
    role: Role,
    req: CleanroomMcpRequest,
) -> Result<(Value, String), (StatusCode, String)> {
    match req.action.trim().to_ascii_lowercase().as_str() {
        "list" => {
            let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".into()))?;
            let count = cat.cleanroom_systems.len();
            Ok((json!({ "cleanrooms": cat.cleanroom_systems, "count": count }), format!("Listed {count} cleanroom systems.")))
        }
        "create" => {
            ensure_editor(role)?;
            let create_req = CreateCleanroomRequest {
                name: req.name.ok_or_else(|| (StatusCode::BAD_REQUEST, "name is required for create".into()))?,
                iso_class: req.iso_class,
                room_area_m2: req.room_area_m2.ok_or_else(|| (StatusCode::BAD_REQUEST, "room_area_m2 is required".into()))?,
                ceiling_height_m: req.ceiling_height_m,
                supply_airflow_m3_h: req
                    .supply_airflow_m3_h
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "supply_airflow_m3_h is required".into()))?,
                exhaust_return_airflow_m3_h: req
                    .exhaust_return_airflow_m3_h
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "exhaust_return_airflow_m3_h is required".into()))?,
                filter_grade: req.filter_grade,
                ceiling_filter_coverage_pct: req.ceiling_filter_coverage_pct,
                design_diff_pressure_pa: req.design_diff_pressure_pa,
                pressurization_mode: req.pressurization_mode,
                locked: req.locked,
            };
            let rec = create_cleanroom_inner(state, &create_req)?;
            let summary = format!(
                "Created ISO Class {} cleanroom #{} '{}' (ACH={}, {}, dP={} Pa, compliant={}).",
                rec.iso_class, rec.id, rec.name, rec.achieved_ach, rec.filter_grade, rec.design_diff_pressure_pa, rec.code_compliant
            );
            Ok((json!({ "cleanroom": rec }), summary))
        }
        "delete" => {
            ensure_editor(role)?;
            let id = req.id.ok_or_else(|| (StatusCode::BAD_REQUEST, "id is required for delete".into()))?;
            let removed = delete_cleanroom_inner(state, id)?;
            Ok((json!({ "deleted": removed }), format!("Deleted cleanroom #{} '{}'.", removed.id, removed.name)))
        }
        _ => Err((StatusCode::BAD_REQUEST, "action must be list, create, or delete".into())),
    }
}

pub(crate) fn mcp_manage_fume_hood(
    state: &StudioState,
    _actor: &str,
    role: Role,
    req: FumeHoodMcpRequest,
) -> Result<(Value, String), (StatusCode, String)> {
    match req.action.trim().to_ascii_lowercase().as_str() {
        "list" => {
            let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".into()))?;
            let count = cat.fume_hood_systems.len();
            Ok((json!({ "fume_hoods": cat.fume_hood_systems, "count": count }), format!("Listed {count} fume hood systems.")))
        }
        "create" => {
            ensure_editor(role)?;
            let create_req = CreateFumeHoodRequest {
                name: req.name.ok_or_else(|| (StatusCode::BAD_REQUEST, "name is required for create".into()))?,
                hood_type: req.hood_type,
                sash_width_m: req.sash_width_m,
                operating_sash_height_m: req.operating_sash_height_m,
                exhaust_airflow_m3_h: req
                    .exhaust_airflow_m3_h
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "exhaust_airflow_m3_h is required".into()))?,
                vav_turndown_ratio: req.vav_turndown_ratio,
                exhaust_duct_diameter_mm: req.exhaust_duct_diameter_mm,
                stack_discharge_velocity_m_s: req.stack_discharge_velocity_m_s,
                lab_volume_m3: req.lab_volume_m3,
                face_velocity_alarm_installed: req.face_velocity_alarm_installed,
                locked: req.locked,
            };
            let rec = create_fume_hood_inner(state, &create_req)?;
            let summary = format!(
                "Created fume hood #{} '{}' ({}, Vface={} m/s, minACH={}, compliant={}).",
                rec.id, rec.name, rec.hood_type, rec.face_velocity_m_s, rec.lab_min_dilution_ach, rec.code_compliant
            );
            Ok((json!({ "fume_hood": rec }), summary))
        }
        "delete" => {
            ensure_editor(role)?;
            let id = req.id.ok_or_else(|| (StatusCode::BAD_REQUEST, "id is required for delete".into()))?;
            let removed = delete_fume_hood_inner(state, id)?;
            Ok((json!({ "deleted": removed }), format!("Deleted fume hood #{} '{}'.", removed.id, removed.name)))
        }
        _ => Err((StatusCode::BAD_REQUEST, "action must be list, create, or delete".into())),
    }
}
