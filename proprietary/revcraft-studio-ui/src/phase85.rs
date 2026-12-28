//! Phase 85 — Revit Acoustic, Fire-Smoke & Life-Safety Simulation Suite (`255 -> 258` MCP tools).
//!
//! 1. **Acoustic Reverberation & STC/IIC Transmission (`AC`, #256)**:
//!    - Applies `.agents/skills/acoustic-rt60-raytrace` Sabine (`alpha < 0.25`) and Eyring-Norris
//!      (`alpha >= 0.25`) equations with ISO 9613-1 air absorption, ANSI/ASA S12.60 & ISO 3382
//!      RT60 targets, IEC 60268-16 MTF-derived STI estimate, plus first-principles ASTM E90 /
//!      ASTM E492 / IBC §1206 STC & IIC partition/floor-ceiling checks.
//! 2. **Smoke Control & Fire-Resistance Compartmentation (`FS`, #257)**:
//!    - First-principles NFPA 92 stairwell pressurization & atrium exhaust / clear-height checks,
//!      IBC Ch. 7 fire barriers / opening protectives (Table 716.1(2)), UL 555S smoke damper
//!      leakage class, and IBC §1010.1.3 door opening force (`<= 133 N` / 30 lbf).
//! 3. **Egress Capacity, Travel Distance & Occupant Evacuation (`EG`, #258)**:
//!    - First-principles IBC Ch. 10 (Table 1004.5 occupant load factors, Table 1006.3.3 exit count,
//!      §1005.3 exit width, §1010.1.1 min clear door width `813 mm`, Table 1017.2 travel distance,
//!      §1020.5 dead-end corridors) and NFPA 101 / SFPE RSET vs ASET (`1.5x` safety margin).

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use revcraft_cloud_workshare::Role;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{StudioCommand, StudioState, require_studio_role};

pub(crate) const MAX_LIFE_SAFETY_RECORDS: usize = 512;
const MAX_TEXT_LEN: usize = 160;
/// ISO 9613-1 mid-band (500–2000 Hz, 20 C, 50% RH) air absorption term `4m` (m^-1).
const ISO9613_AIR_ABSORPTION_4M: f64 = 0.004;
/// Minimum surface-area-to-volume coefficient for a sphere: `(36 * pi)^(1/3)`.
const SPHERE_SA_COEFF: f64 = 4.835975862049409;

fn validate_text(raw: &str, label: &str) -> Result<String, (StatusCode, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err((StatusCode::BAD_REQUEST, format!("{label} cannot be empty")));
    }
    if trimmed.chars().count() > MAX_TEXT_LEN {
        return Err((StatusCode::BAD_REQUEST, format!("{label} exceeds {MAX_TEXT_LEN} characters")));
    }
    if trimmed.chars().any(|c| c.is_control()) {
        return Err((StatusCode::BAD_REQUEST, format!("{label} contains disallowed control characters")));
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
    if matches!(role, Role::Viewer) {
        return Err((StatusCode::FORBIDDEN, "Editor or Admin role required for this mutation".to_string()));
    }
    Ok(())
}

// ============================================================================
// Benchmark Structs (zero clippy::type_complexity)
// ============================================================================

struct AcousticSpaceTargets {
    space_type: String,
    max_rt60_sec: f64,
    min_stc: f64,
    min_iic: f64,
    max_bg_dba: f64,
    min_sti: f64,
}

fn acoustic_targets(raw: &str, room_volume_m3: f64) -> Result<AcousticSpaceTargets, (StatusCode, String)> {
    let space_type = raw.trim().to_ascii_lowercase();
    match space_type.as_str() {
        "classroom" => {
            // ANSI/ASA S12.60: <= 0.6s (< 283 m3), <= 0.7s (283..=566 m3), <= 0.8s (> 566 m3)
            let max_rt60_sec = if room_volume_m3 < 283.0 {
                0.6
            } else if room_volume_m3 <= 566.0 {
                0.7
            } else {
                0.8
            };
            Ok(AcousticSpaceTargets { space_type, max_rt60_sec, min_stc: 50.0, min_iic: 50.0, max_bg_dba: 35.0, min_sti: 0.60 })
        }
        "conference" => {
            Ok(AcousticSpaceTargets { space_type, max_rt60_sec: 0.6, min_stc: 50.0, min_iic: 50.0, max_bg_dba: 35.0, min_sti: 0.60 })
        }
        "office_open" => {
            Ok(AcousticSpaceTargets { space_type, max_rt60_sec: 0.6, min_stc: 45.0, min_iic: 45.0, max_bg_dba: 45.0, min_sti: 0.50 })
        }
        "healthcare" => {
            Ok(AcousticSpaceTargets { space_type, max_rt60_sec: 0.6, min_stc: 50.0, min_iic: 50.0, max_bg_dba: 35.0, min_sti: 0.55 })
        }
        "residential" => {
            Ok(AcousticSpaceTargets { space_type, max_rt60_sec: 0.7, min_stc: 50.0, min_iic: 50.0, max_bg_dba: 40.0, min_sti: 0.50 })
        }
        "auditorium" => {
            Ok(AcousticSpaceTargets { space_type, max_rt60_sec: 1.5, min_stc: 55.0, min_iic: 55.0, max_bg_dba: 30.0, min_sti: 0.55 })
        }
        _ => Err((
            StatusCode::BAD_REQUEST,
            "space_type must be one of: classroom, conference, office_open, healthcare, residential, auditorium".to_string(),
        )),
    }
}

struct SmokeCompartmentTargets {
    compartment_type: String,
    max_area_m2: f64,
    min_fire_rating_hr: f64,
    opening_ratio: f64,
}

fn smoke_compartment_targets(raw: &str) -> Result<SmokeCompartmentTargets, (StatusCode, String)> {
    let compartment_type = raw.trim().to_ascii_lowercase();
    match compartment_type.as_str() {
        // IBC §407.5: max 22,500 ft2 (2,090 m2), 1-hr smoke barrier, 20-min (0.33 hr) smoke doors
        "healthcare_smoke_zone" => {
            Ok(SmokeCompartmentTargets { compartment_type, max_area_m2: 2090.0, min_fire_rating_hr: 1.0, opening_ratio: 0.33 })
        }
        // NFPA 92 / IBC §909: atrium smoke exhaust & 1-hr barrier (0.75 hr opening)
        "atrium_smoke_control" => {
            Ok(SmokeCompartmentTargets { compartment_type, max_area_m2: 5000.0, min_fire_rating_hr: 1.0, opening_ratio: 0.75 })
        }
        // NFPA 92 §4.4.2 / IBC §909.20: 2-hr shaft enclosure, 1.5-hr opening (0.75 ratio)
        "stairwell_pressurization" => {
            Ok(SmokeCompartmentTargets { compartment_type, max_area_m2: 500.0, min_fire_rating_hr: 2.0, opening_ratio: 0.75 })
        }
        // IBC §706/§707: 2-hr fire wall/barrier, 1.5-hr opening
        "fire_wall_barrier" => {
            Ok(SmokeCompartmentTargets { compartment_type, max_area_m2: 10000.0, min_fire_rating_hr: 2.0, opening_ratio: 0.75 })
        }
        // IBC §403 high-rise: 2-hr shaft/barrier, 1.5-hr opening
        "high_rise_zone" => {
            Ok(SmokeCompartmentTargets { compartment_type, max_area_m2: 5000.0, min_fire_rating_hr: 2.0, opening_ratio: 0.75 })
        }
        _ => Err((
            StatusCode::BAD_REQUEST,
            "compartment_type must be one of: healthcare_smoke_zone, atrium_smoke_control, stairwell_pressurization, fire_wall_barrier, high_rise_zone"
                .to_string(),
        )),
    }
}

fn normalize_damper_class(raw: &str) -> Result<String, (StatusCode, String)> {
    let s = raw.trim().to_ascii_lowercase();
    match s.as_str() {
        "class_i" | "class_ii" | "class_iii" | "none" => Ok(s),
        _ => Err((StatusCode::BAD_REQUEST, "smoke_damper_leakage_class must be one of: class_i, class_ii, class_iii, none".to_string())),
    }
}

struct EgressOccupancyTargets {
    occupancy_group: String,
    load_factor_m2_per_person: f64,
    max_travel_sprinklered_m: f64,
    max_travel_unsprinklered_m: f64,
    max_dead_end_sprinklered_m: f64,
    max_dead_end_unsprinklered_m: f64,
    max_common_path_sprinklered_m: f64,
    max_common_path_unsprinklered_m: f64,
}

fn egress_occupancy_targets(raw: &str) -> Result<EgressOccupancyTargets, (StatusCode, String)> {
    let occupancy_group = raw.trim().to_ascii_lowercase();
    match occupancy_group.as_str() {
        "business_b" => Ok(EgressOccupancyTargets {
            occupancy_group,
            load_factor_m2_per_person: 13.9, // IBC Table 1004.5: 150 gross ft2
            max_travel_sprinklered_m: 91.4,  // 300 ft
            max_travel_unsprinklered_m: 61.0, // 200 ft
            max_dead_end_sprinklered_m: 15.2, // 50 ft
            max_dead_end_unsprinklered_m: 6.1, // 20 ft
            max_common_path_sprinklered_m: 30.5, // 100 ft
            max_common_path_unsprinklered_m: 22.9, // 75 ft
        }),
        "assembly_a" => Ok(EgressOccupancyTargets {
            occupancy_group,
            load_factor_m2_per_person: 1.4, // 15 net ft2
            max_travel_sprinklered_m: 76.2, // 250 ft
            max_travel_unsprinklered_m: 61.0,
            max_dead_end_sprinklered_m: 6.1, // 20 ft
            max_dead_end_unsprinklered_m: 6.1,
            max_common_path_sprinklered_m: 22.9,
            max_common_path_unsprinklered_m: 22.9,
        }),
        "mercantile_m" => Ok(EgressOccupancyTargets {
            occupancy_group,
            load_factor_m2_per_person: 5.6, // 60 gross ft2
            max_travel_sprinklered_m: 76.2,
            max_travel_unsprinklered_m: 61.0,
            max_dead_end_sprinklered_m: 15.2,
            max_dead_end_unsprinklered_m: 6.1,
            max_common_path_sprinklered_m: 30.5,
            max_common_path_unsprinklered_m: 22.9,
        }),
        "institutional_i2" => Ok(EgressOccupancyTargets {
            occupancy_group,
            load_factor_m2_per_person: 11.1, // 120 gross ft2
            max_travel_sprinklered_m: 61.0,  // 200 ft
            max_travel_unsprinklered_m: 45.7, // 150 ft
            max_dead_end_sprinklered_m: 6.1,
            max_dead_end_unsprinklered_m: 6.1,
            max_common_path_sprinklered_m: 22.9,
            max_common_path_unsprinklered_m: 15.2,
        }),
        "educational_e" => Ok(EgressOccupancyTargets {
            occupancy_group,
            load_factor_m2_per_person: 1.9, // 20 net ft2
            max_travel_sprinklered_m: 76.2,
            max_travel_unsprinklered_m: 61.0,
            max_dead_end_sprinklered_m: 6.1,
            max_dead_end_unsprinklered_m: 6.1,
            max_common_path_sprinklered_m: 22.9,
            max_common_path_unsprinklered_m: 22.9,
        }),
        "residential_r" => Ok(EgressOccupancyTargets {
            occupancy_group,
            load_factor_m2_per_person: 18.6, // 200 gross ft2
            max_travel_sprinklered_m: 76.2,
            max_travel_unsprinklered_m: 61.0,
            max_dead_end_sprinklered_m: 6.1,
            max_dead_end_unsprinklered_m: 6.1,
            max_common_path_sprinklered_m: 38.1, // 125 ft
            max_common_path_unsprinklered_m: 22.9,
        }),
        "storage_s" => Ok(EgressOccupancyTargets {
            occupancy_group,
            load_factor_m2_per_person: 27.9, // 300 gross ft2
            max_travel_sprinklered_m: 76.2,
            max_travel_unsprinklered_m: 61.0,
            max_dead_end_sprinklered_m: 15.2,
            max_dead_end_unsprinklered_m: 6.1,
            max_common_path_sprinklered_m: 30.5,
            max_common_path_unsprinklered_m: 22.9,
        }),
        _ => Err((
            StatusCode::BAD_REQUEST,
            "occupancy_group must be one of: business_b, assembly_a, mercantile_m, institutional_i2, educational_e, residential_r, storage_s"
                .to_string(),
        )),
    }
}

fn default_space_type() -> String {
    "classroom".to_string()
}

/// Fail-closed default background noise (45 dBA) exceeding ANSI S12.60 (35 dBA) when omitted.
fn default_bg_noise_dba() -> f64 {
    45.0
}

fn default_speech_level_dba() -> f64 {
    60.0
}

fn default_compartment_type() -> String {
    "stairwell_pressurization".to_string()
}

/// Fail-closed default damper leakage class (`none`).
fn default_damper_class() -> String {
    "none".to_string()
}

/// Fail-closed default door opening force (`150 N` > 133 N IBC §1010.1.3 max).
fn default_door_force_n() -> f64 {
    150.0
}

fn default_occupancy_group() -> String {
    "business_b".to_string()
}

fn default_stair_egress() -> bool {
    true
}

fn default_aset_sec() -> f64 {
    300.0
}

fn default_pre_movement_sec() -> f64 {
    60.0
}

// ============================================================================
// 1. Acoustic Reverberation & STC/IIC Transmission (AC, #256)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AcousticAssessmentRecord {
    pub id: u32,
    pub name: String,
    pub space_type: String,
    pub room_volume_m3: f64,
    pub surface_area_m2: f64,
    pub mean_absorption_alpha: f64,
    pub equation_used: String,
    pub rt60_sec: f64,
    pub max_rt60_sec: f64,
    pub partition_stc: f64,
    pub min_stc: f64,
    pub floor_ceiling_iic: f64,
    pub min_iic: f64,
    pub background_noise_dba: f64,
    pub max_bg_dba: f64,
    pub speech_level_dba: f64,
    pub sti_score: f64,
    pub min_sti: f64,
    pub rt60_ok: bool,
    pub stc_ok: bool,
    pub iic_ok: bool,
    pub background_noise_ok: bool,
    pub sti_ok: bool,
    pub code_compliant: bool,
    pub warnings: Vec<String>,
    pub locked: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateAcousticRequest {
    pub name: String,
    #[serde(default = "default_space_type")]
    pub space_type: String,
    pub room_volume_m3: f64,
    pub surface_area_m2: f64,
    pub mean_absorption_alpha: f64,
    /// Fail-closed default (`0.0`) so omitted partition STC cannot silently pass ASTM E90 / IBC §1206.
    #[serde(default)]
    pub partition_stc: f64,
    /// Fail-closed default (`0.0`) so omitted floor-ceiling IIC cannot silently pass ASTM E492 / IBC §1206.
    #[serde(default)]
    pub floor_ceiling_iic: f64,
    /// Fail-closed default (`45.0` dBA) above quiet-space ANSI S12.60 / FGI limits.
    #[serde(default = "default_bg_noise_dba")]
    pub background_noise_dba: f64,
    #[serde(default = "default_speech_level_dba")]
    pub speech_level_dba: f64,
    #[serde(default)]
    pub locked: bool,
}

fn estimate_sti_iec60268(rt60_sec: f64, snr_db: f64) -> f64 {
    // IEC 60268-16 modulation transfer function m(F) across 4 octave-spaced speech modulation freqs.
    let mod_freqs = [1.0_f64, 2.0, 4.0, 8.0];
    let snr_term = 1.0 / (1.0 + 10.0_f64.powf(-snr_db / 10.0));
    let mut sum_ti = 0.0;
    for f in mod_freqs {
        let rev_term = 1.0 / (1.0 + (2.0 * std::f64::consts::PI * f * rt60_sec / 13.8).powi(2)).sqrt();
        let m = (rev_term * snr_term).clamp(1e-6, 0.999999);
        let apparent_snr = (10.0 * (m / (1.0 - m)).log10()).clamp(-15.0, 15.0);
        sum_ti += (apparent_snr + 15.0) / 30.0;
    }
    (sum_ti / mod_freqs.len() as f64).clamp(0.0, 1.0)
}

fn build_acoustic_assessment(id: u32, req: &CreateAcousticRequest) -> Result<AcousticAssessmentRecord, (StatusCode, String)> {
    let name = validate_text(&req.name, "Acoustic assessment name")?;
    let room_volume_m3 = check_finite_range(req.room_volume_m3, 5.0, 500_000.0, "room_volume_m3")?;
    let surface_area_m2 = check_finite_range(req.surface_area_m2, 10.0, 500_000.0, "surface_area_m2")?;
    // Isoperimetric inequality: no closed room can have less surface area than a sphere of equal volume.
    let min_possible_surface_m2 = SPHERE_SA_COEFF * room_volume_m3.powf(2.0 / 3.0);
    if surface_area_m2 < min_possible_surface_m2 * 0.99 {
        return Err((
            StatusCode::BAD_REQUEST,
            format!(
                "surface_area_m2 ({surface_area_m2:.1}) is below physical isoperimetric minimum ({min_possible_surface_m2:.1} m2) for room_volume_m3"
            ),
        ));
    }
    let mean_absorption_alpha = check_finite_range(req.mean_absorption_alpha, 0.01, 0.99, "mean_absorption_alpha")?;
    let partition_stc = check_finite_range(req.partition_stc, 0.0, 90.0, "partition_stc")?;
    let floor_ceiling_iic = check_finite_range(req.floor_ceiling_iic, 0.0, 90.0, "floor_ceiling_iic")?;
    let background_noise_dba = check_finite_range(req.background_noise_dba, 15.0, 110.0, "background_noise_dba")?;
    let speech_level_dba = check_finite_range(req.speech_level_dba, 40.0, 100.0, "speech_level_dba")?;

    let AcousticSpaceTargets { space_type, max_rt60_sec, min_stc, min_iic, max_bg_dba, min_sti } =
        acoustic_targets(&req.space_type, room_volume_m3)?;

    let air_term = ISO9613_AIR_ABSORPTION_4M * room_volume_m3;
    let (equation_used, rt60_sec) = if mean_absorption_alpha < 0.25 {
        let denom = surface_area_m2 * mean_absorption_alpha + air_term;
        ("sabine".to_string(), (0.161 * room_volume_m3) / denom)
    } else {
        let denom = -surface_area_m2 * (1.0 - mean_absorption_alpha).ln() + air_term;
        ("eyring_norris".to_string(), (0.161 * room_volume_m3) / denom)
    };

    let snr_db = speech_level_dba - background_noise_dba;
    let sti_score = estimate_sti_iec60268(rt60_sec, snr_db);

    let rt60_ok = rt60_sec <= max_rt60_sec + 1e-6;
    let stc_ok = partition_stc >= min_stc - 1e-6;
    let iic_ok = floor_ceiling_iic >= min_iic - 1e-6;
    let background_noise_ok = background_noise_dba <= max_bg_dba + 1e-6;
    let sti_ok = sti_score >= min_sti - 1e-6;
    let code_compliant = rt60_ok && stc_ok && iic_ok && background_noise_ok && sti_ok;

    let mut warnings = Vec::new();
    if !rt60_ok {
        warnings.push(format!("RT60 {rt60_sec:.2} s ({equation_used}) exceeds {space_type} limit {max_rt60_sec:.2} s"));
    }
    if !stc_ok {
        warnings.push(format!("Partition STC {partition_stc:.0} is below ASTM E90 / {space_type} minimum {min_stc:.0}"));
    }
    if !iic_ok {
        warnings.push(format!("Floor-ceiling IIC {floor_ceiling_iic:.0} is below ASTM E492 / {space_type} minimum {min_iic:.0}"));
    }
    if !background_noise_ok {
        warnings.push(format!("Background noise {background_noise_dba:.1} dBA exceeds {space_type} limit {max_bg_dba:.1} dBA"));
    }
    if !sti_ok {
        warnings.push(format!("Estimated STI {sti_score:.2} is below IEC 60268-16 / {space_type} minimum {min_sti:.2}"));
    }

    Ok(AcousticAssessmentRecord {
        id,
        name,
        space_type,
        room_volume_m3,
        surface_area_m2,
        mean_absorption_alpha,
        equation_used,
        rt60_sec,
        max_rt60_sec,
        partition_stc,
        min_stc,
        floor_ceiling_iic,
        min_iic,
        background_noise_dba,
        max_bg_dba,
        speech_level_dba,
        sti_score,
        min_sti,
        rt60_ok,
        stc_ok,
        iic_ok,
        background_noise_ok,
        sti_ok,
        code_compliant,
        warnings,
        locked: req.locked,
    })
}

pub(crate) fn create_acoustic_inner(
    state: &StudioState,
    req: &CreateAcousticRequest,
) -> Result<AcousticAssessmentRecord, (StatusCode, String)> {
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "History lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Catalog lock poisoned".to_string()))?;
    if cat.acoustic_assessments.len() >= MAX_LIFE_SAFETY_RECORDS {
        return Err((StatusCode::BAD_REQUEST, format!("Maximum {MAX_LIFE_SAFETY_RECORDS} acoustic assessments reached")));
    }
    let next_id = cat
        .acoustic_assessments
        .iter()
        .map(|a| a.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "Acoustic assessment ID overflow".to_string()))?;
    let item = build_acoustic_assessment(next_id, req)?;
    let before = cat.acoustic_assessments.clone();
    cat.acoustic_assessments.push(item.clone());
    let after = cat.acoustic_assessments.clone();
    hist.push_undo(StudioCommand::SetAcousticAssessments { before, after });
    Ok(item)
}

pub(crate) fn delete_acoustic_inner(state: &StudioState, id: u32) -> Result<AcousticAssessmentRecord, (StatusCode, String)> {
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "History lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Catalog lock poisoned".to_string()))?;
    let idx = cat
        .acoustic_assessments
        .iter()
        .position(|a| a.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("Acoustic assessment #{id} not found")))?;
    if cat.acoustic_assessments[idx].locked {
        return Err((StatusCode::CONFLICT, format!("Acoustic assessment #{id} is locked and cannot be deleted")));
    }
    let before = cat.acoustic_assessments.clone();
    let removed = cat.acoustic_assessments.remove(idx);
    let after = cat.acoustic_assessments.clone();
    hist.push_undo(StudioCommand::SetAcousticAssessments { before, after });
    Ok(removed)
}

pub(crate) async fn api_list_acoustics(State(state): State<StudioState>, headers: HeaderMap) -> Result<Json<Value>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Catalog lock poisoned".to_string()))?;
    let items = cat.acoustic_assessments.clone();
    Ok(Json(json!({ "count": items.len(), "acoustic_assessments": items })))
}

pub(crate) async fn api_create_acoustic(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateAcousticRequest>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let item = create_acoustic_inner(&state, &req)?;
    Ok((StatusCode::CREATED, Json(json!({ "acoustic_assessment": item }))))
}

pub(crate) async fn api_delete_acoustic(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let removed = delete_acoustic_inner(&state, id)?;
    Ok(Json(json!({ "deleted": removed })))
}

// ============================================================================
// 2. Smoke Control & Fire-Resistance Compartmentation (FS, #257)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SmokeCompartmentRecord {
    pub id: u32,
    pub name: String,
    pub compartment_type: String,
    pub sprinklered: bool,
    pub compartment_area_m2: f64,
    pub max_area_m2: f64,
    pub fire_rating_hr: f64,
    pub min_fire_rating_hr: f64,
    pub opening_protective_rating_hr: f64,
    pub required_opening_rating_hr: f64,
    pub smoke_damper_leakage_class: String,
    pub pressure_diff_pa: f64,
    pub min_pressure_diff_pa: f64,
    pub max_pressure_diff_pa: f64,
    pub door_opening_force_n: f64,
    pub smoke_exhaust_rate_m3_s: f64,
    pub design_plume_rate_m3_s: f64,
    pub tenable_clear_height_m: f64,
    pub area_limit_ok: bool,
    pub fire_rating_ok: bool,
    pub smoke_damper_ok: bool,
    pub pressurization_ok: bool,
    pub code_compliant: bool,
    pub warnings: Vec<String>,
    pub locked: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateSmokeCompartmentRequest {
    pub name: String,
    #[serde(default = "default_compartment_type")]
    pub compartment_type: String,
    #[serde(default)]
    pub sprinklered: bool,
    pub compartment_area_m2: f64,
    #[serde(default)]
    pub fire_rating_hr: f64,
    #[serde(default)]
    pub opening_protective_rating_hr: f64,
    #[serde(default = "default_damper_class")]
    pub smoke_damper_leakage_class: String,
    #[serde(default)]
    pub pressure_diff_pa: f64,
    #[serde(default = "default_door_force_n")]
    pub door_opening_force_n: f64,
    #[serde(default)]
    pub smoke_exhaust_rate_m3_s: f64,
    #[serde(default)]
    pub design_plume_rate_m3_s: f64,
    #[serde(default)]
    pub tenable_clear_height_m: f64,
    #[serde(default)]
    pub locked: bool,
}

fn build_smoke_compartment(id: u32, req: &CreateSmokeCompartmentRequest) -> Result<SmokeCompartmentRecord, (StatusCode, String)> {
    let name = validate_text(&req.name, "Smoke compartment name")?;
    let SmokeCompartmentTargets { compartment_type, max_area_m2, min_fire_rating_hr, opening_ratio } =
        smoke_compartment_targets(&req.compartment_type)?;
    let smoke_damper_leakage_class = normalize_damper_class(&req.smoke_damper_leakage_class)?;
    let compartment_area_m2 = check_finite_range(req.compartment_area_m2, 1.0, 50_000.0, "compartment_area_m2")?;
    let fire_rating_hr = check_finite_range(req.fire_rating_hr, 0.0, 4.0, "fire_rating_hr")?;
    let opening_protective_rating_hr = check_finite_range(req.opening_protective_rating_hr, 0.0, 4.0, "opening_protective_rating_hr")?;
    let pressure_diff_pa = check_finite_range(req.pressure_diff_pa, 0.0, 200.0, "pressure_diff_pa")?;
    let door_opening_force_n = check_finite_range(req.door_opening_force_n, 0.0, 500.0, "door_opening_force_n")?;
    let smoke_exhaust_rate_m3_s = check_finite_range(req.smoke_exhaust_rate_m3_s, 0.0, 500.0, "smoke_exhaust_rate_m3_s")?;
    let design_plume_rate_m3_s = check_finite_range(req.design_plume_rate_m3_s, 0.0, 500.0, "design_plume_rate_m3_s")?;
    let tenable_clear_height_m = check_finite_range(req.tenable_clear_height_m, 0.0, 50.0, "tenable_clear_height_m")?;

    let required_opening_rating_hr = (min_fire_rating_hr * opening_ratio).min(min_fire_rating_hr);
    let min_pressure_diff_pa = if req.sprinklered { 12.5 } else { 25.0 };
    let max_pressure_diff_pa = 87.0;

    let area_limit_ok = compartment_area_m2 <= max_area_m2 + 1e-6;
    let fire_rating_ok = fire_rating_hr >= min_fire_rating_hr - 1e-6 && opening_protective_rating_hr >= required_opening_rating_hr - 1e-6;
    let smoke_damper_ok = matches!(smoke_damper_leakage_class.as_str(), "class_i" | "class_ii");
    let door_force_ok = door_opening_force_n <= 133.0 + 1e-6;

    let pressurization_ok = match compartment_type.as_str() {
        "stairwell_pressurization" => {
            pressure_diff_pa >= min_pressure_diff_pa - 1e-6 && pressure_diff_pa <= max_pressure_diff_pa + 1e-6 && door_force_ok
        }
        "high_rise_zone" => {
            req.sprinklered
                && pressure_diff_pa >= min_pressure_diff_pa - 1e-6
                && pressure_diff_pa <= max_pressure_diff_pa + 1e-6
                && door_force_ok
        }
        "atrium_smoke_control" => {
            design_plume_rate_m3_s > 1e-6
                && smoke_exhaust_rate_m3_s >= design_plume_rate_m3_s - 1e-6
                && tenable_clear_height_m >= 1.83 - 1e-6
                && door_force_ok
        }
        _ => door_force_ok,
    };

    let code_compliant = area_limit_ok && fire_rating_ok && smoke_damper_ok && pressurization_ok;

    let mut warnings = Vec::new();
    if !area_limit_ok {
        warnings.push(format!("Compartment area {compartment_area_m2:.0} m2 exceeds {compartment_type} limit {max_area_m2:.0} m2"));
    }
    if !fire_rating_ok {
        warnings.push(format!(
            "Fire rating {fire_rating_hr:.2} hr / opening {opening_protective_rating_hr:.2} hr below IBC Ch.7 minimums ({min_fire_rating_hr:.2} / {required_opening_rating_hr:.2} hr)"
        ));
    }
    if !smoke_damper_ok {
        warnings.push(format!("Smoke damper leakage class '{smoke_damper_leakage_class}' fails UL 555S Class I/II requirement"));
    }
    if !pressurization_ok {
        warnings.push(format!(
            "NFPA 92 smoke control / door-force check failed for {compartment_type} (dP={pressure_diff_pa:.1} Pa, F={door_opening_force_n:.0} N, exhaust={smoke_exhaust_rate_m3_s:.1}/{design_plume_rate_m3_s:.1} m3/s, clear={tenable_clear_height_m:.2} m)"
        ));
    }

    Ok(SmokeCompartmentRecord {
        id,
        name,
        compartment_type,
        sprinklered: req.sprinklered,
        compartment_area_m2,
        max_area_m2,
        fire_rating_hr,
        min_fire_rating_hr,
        opening_protective_rating_hr,
        required_opening_rating_hr,
        smoke_damper_leakage_class,
        pressure_diff_pa,
        min_pressure_diff_pa,
        max_pressure_diff_pa,
        door_opening_force_n,
        smoke_exhaust_rate_m3_s,
        design_plume_rate_m3_s,
        tenable_clear_height_m,
        area_limit_ok,
        fire_rating_ok,
        smoke_damper_ok,
        pressurization_ok,
        code_compliant,
        warnings,
        locked: req.locked,
    })
}

pub(crate) fn create_smoke_compartment_inner(
    state: &StudioState,
    req: &CreateSmokeCompartmentRequest,
) -> Result<SmokeCompartmentRecord, (StatusCode, String)> {
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "History lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Catalog lock poisoned".to_string()))?;
    if cat.smoke_compartments.len() >= MAX_LIFE_SAFETY_RECORDS {
        return Err((StatusCode::BAD_REQUEST, format!("Maximum {MAX_LIFE_SAFETY_RECORDS} smoke compartments reached")));
    }
    let next_id = cat
        .smoke_compartments
        .iter()
        .map(|s| s.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "Smoke compartment ID overflow".to_string()))?;
    let item = build_smoke_compartment(next_id, req)?;
    let before = cat.smoke_compartments.clone();
    cat.smoke_compartments.push(item.clone());
    let after = cat.smoke_compartments.clone();
    hist.push_undo(StudioCommand::SetSmokeCompartments { before, after });
    Ok(item)
}

pub(crate) fn delete_smoke_compartment_inner(state: &StudioState, id: u32) -> Result<SmokeCompartmentRecord, (StatusCode, String)> {
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "History lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Catalog lock poisoned".to_string()))?;
    let idx = cat
        .smoke_compartments
        .iter()
        .position(|s| s.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("Smoke compartment #{id} not found")))?;
    if cat.smoke_compartments[idx].locked {
        return Err((StatusCode::CONFLICT, format!("Smoke compartment #{id} is locked and cannot be deleted")));
    }
    let before = cat.smoke_compartments.clone();
    let removed = cat.smoke_compartments.remove(idx);
    let after = cat.smoke_compartments.clone();
    hist.push_undo(StudioCommand::SetSmokeCompartments { before, after });
    Ok(removed)
}

pub(crate) async fn api_list_smoke_compartments(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Catalog lock poisoned".to_string()))?;
    let items = cat.smoke_compartments.clone();
    Ok(Json(json!({ "count": items.len(), "smoke_compartments": items })))
}

pub(crate) async fn api_create_smoke_compartment(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateSmokeCompartmentRequest>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let item = create_smoke_compartment_inner(&state, &req)?;
    Ok((StatusCode::CREATED, Json(json!({ "smoke_compartment": item }))))
}

pub(crate) async fn api_delete_smoke_compartment(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let removed = delete_smoke_compartment_inner(&state, id)?;
    Ok(Json(json!({ "deleted": removed })))
}

// ============================================================================
// 3. Egress Capacity, Travel Distance & Occupant Evacuation (EG, #258)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EgressSimulationRecord {
    pub id: u32,
    pub name: String,
    pub occupancy_group: String,
    pub sprinklered: bool,
    pub floor_area_m2: f64,
    pub code_min_occupant_load: u32,
    pub design_occupant_load: u32,
    pub exit_count: u32,
    pub required_exits: u32,
    pub total_exit_width_mm: f64,
    pub required_exit_width_mm: f64,
    pub min_door_clear_width_mm: f64,
    pub stair_egress: bool,
    pub max_travel_distance_m: f64,
    pub allowed_travel_distance_m: f64,
    pub common_path_of_travel_m: f64,
    pub allowed_common_path_m: f64,
    pub dead_end_corridor_m: f64,
    pub allowed_dead_end_m: f64,
    pub pre_movement_time_sec: f64,
    pub rset_sec: f64,
    pub aset_sec: f64,
    pub safety_factor: f64,
    pub exit_count_ok: bool,
    pub exit_width_ok: bool,
    pub door_width_ok: bool,
    pub travel_distance_ok: bool,
    pub common_path_ok: bool,
    pub dead_end_ok: bool,
    pub rset_ok: bool,
    pub code_compliant: bool,
    pub warnings: Vec<String>,
    pub locked: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateEgressRequest {
    pub name: String,
    #[serde(default = "default_occupancy_group")]
    pub occupancy_group: String,
    #[serde(default)]
    pub sprinklered: bool,
    pub floor_area_m2: f64,
    #[serde(default)]
    pub occupant_load_override: Option<u32>,
    pub exit_count: u32,
    pub total_exit_width_mm: f64,
    /// Fail-closed default (`0.0` mm) so omitted door clear width cannot silently pass IBC §1010.1.1 (`813 mm`).
    #[serde(default)]
    pub min_door_clear_width_mm: f64,
    #[serde(default = "default_stair_egress")]
    pub stair_egress: bool,
    pub max_travel_distance_m: f64,
    #[serde(default)]
    pub common_path_of_travel_m: f64,
    #[serde(default)]
    pub dead_end_corridor_m: f64,
    #[serde(default = "default_aset_sec")]
    pub aset_sec: f64,
    #[serde(default = "default_pre_movement_sec")]
    pub pre_movement_time_sec: f64,
    #[serde(default)]
    pub locked: bool,
}

fn build_egress_simulation(id: u32, req: &CreateEgressRequest) -> Result<EgressSimulationRecord, (StatusCode, String)> {
    let name = validate_text(&req.name, "Egress simulation name")?;
    let EgressOccupancyTargets {
        occupancy_group,
        load_factor_m2_per_person,
        max_travel_sprinklered_m,
        max_travel_unsprinklered_m,
        max_dead_end_sprinklered_m,
        max_dead_end_unsprinklered_m,
        max_common_path_sprinklered_m,
        max_common_path_unsprinklered_m,
    } = egress_occupancy_targets(&req.occupancy_group)?;

    let floor_area_m2 = check_finite_range(req.floor_area_m2, 1.0, 200_000.0, "floor_area_m2")?;
    if req.exit_count == 0 || req.exit_count > 64 {
        return Err((StatusCode::BAD_REQUEST, "exit_count must be within [1, 64]".to_string()));
    }
    let total_exit_width_mm = check_finite_range(req.total_exit_width_mm, 500.0, 200_000.0, "total_exit_width_mm")?;
    let min_door_clear_width_mm = check_finite_range(req.min_door_clear_width_mm, 0.0, 10_000.0, "min_door_clear_width_mm")?;
    let max_travel_distance_m = check_finite_range(req.max_travel_distance_m, 0.1, 500.0, "max_travel_distance_m")?;
    let common_path_of_travel_m = check_finite_range(req.common_path_of_travel_m, 0.0, 200.0, "common_path_of_travel_m")?;
    let dead_end_corridor_m = check_finite_range(req.dead_end_corridor_m, 0.0, 100.0, "dead_end_corridor_m")?;
    let aset_sec = check_finite_range(req.aset_sec, 30.0, 3600.0, "aset_sec")?;
    let pre_movement_time_sec = check_finite_range(req.pre_movement_time_sec, 0.0, 600.0, "pre_movement_time_sec")?;

    let code_min_occupant_load = (floor_area_m2 / load_factor_m2_per_person).ceil().max(1.0) as u32;
    let mut warnings = Vec::new();
    let design_occupant_load = match req.occupant_load_override {
        Some(0) => return Err((StatusCode::BAD_REQUEST, "occupant_load_override must be >= 1 when specified".to_string())),
        Some(ov) if ov < code_min_occupant_load => {
            warnings.push(format!(
                "occupant_load_override ({ov}) is below IBC Table 1004.5 minimum ({code_min_occupant_load}); clamped up to {code_min_occupant_load}"
            ));
            code_min_occupant_load
        }
        Some(ov) => ov.min(200_000),
        None => code_min_occupant_load,
    };

    // IBC Table 1006.3.3 minimum number of exits per story.
    let required_exits = if design_occupant_load <= 49 {
        1
    } else if design_occupant_load <= 500 {
        2
    } else if design_occupant_load <= 1000 {
        3
    } else {
        4
    };

    // IBC §1005.3.1 / §1005.3.2: 7.6 mm (0.3 in) per occupant for stairs, 5.1 mm (0.2 in) for level doors.
    let width_factor_mm = if req.stair_egress { 7.6 } else { 5.1 };
    let required_exit_width_mm = (design_occupant_load as f64) * width_factor_mm;

    let allowed_travel_distance_m = if req.sprinklered { max_travel_sprinklered_m } else { max_travel_unsprinklered_m };
    let allowed_dead_end_m = if req.sprinklered { max_dead_end_sprinklered_m } else { max_dead_end_unsprinklered_m };
    let allowed_common_path_m = if req.sprinklered { max_common_path_sprinklered_m } else { max_common_path_unsprinklered_m };

    // SFPE Handbook / NFPA 101 conservative RSET = pre_movement + travel_time + queue_flow_time.
    let walk_speed_m_s = if req.stair_egress { 0.75 } else { 1.20 };
    let specific_flow_p_m_s = if req.stair_egress { 1.09 } else { 1.30 };
    let boundary_deduction_m = 0.30 * (req.exit_count as f64);
    let effective_width_m = ((total_exit_width_mm / 1000.0) - boundary_deduction_m).max(0.50);
    let travel_time_sec = max_travel_distance_m / walk_speed_m_s;
    let queue_flow_time_sec = (design_occupant_load as f64) / (effective_width_m * specific_flow_p_m_s);
    let rset_sec = pre_movement_time_sec + travel_time_sec + queue_flow_time_sec;
    let safety_factor = aset_sec / rset_sec.max(1e-6);

    let exit_count_ok = req.exit_count >= required_exits;
    let exit_width_ok = total_exit_width_mm >= required_exit_width_mm - 1e-6;
    let door_width_ok = min_door_clear_width_mm >= 813.0 - 1e-6;
    let travel_distance_ok = max_travel_distance_m <= allowed_travel_distance_m + 1e-6;
    let common_path_ok = common_path_of_travel_m <= allowed_common_path_m + 1e-6;
    let dead_end_ok = dead_end_corridor_m <= allowed_dead_end_m + 1e-6;
    let rset_ok = rset_sec * 1.5 <= aset_sec + 1e-6;
    let code_compliant = exit_count_ok && exit_width_ok && door_width_ok && travel_distance_ok && common_path_ok && dead_end_ok && rset_ok;

    if !exit_count_ok {
        warnings.push(format!(
            "Exit count {} is below IBC Table 1006.3.3 minimum {required_exits} for {design_occupant_load} occupants",
            req.exit_count
        ));
    }
    if !exit_width_ok {
        warnings
            .push(format!("Total exit width {total_exit_width_mm:.0} mm is below IBC §1005.3 requirement {required_exit_width_mm:.0} mm"));
    }
    if !door_width_ok {
        warnings.push(format!("Min clear door width {min_door_clear_width_mm:.0} mm is below IBC §1010.1.1 minimum 813 mm (32 in)"));
    }
    if !travel_distance_ok {
        warnings
            .push(format!("Travel distance {max_travel_distance_m:.1} m exceeds IBC Table 1017.2 limit {allowed_travel_distance_m:.1} m"));
    }
    if !common_path_ok {
        warnings.push(format!("Common path of travel {common_path_of_travel_m:.1} m exceeds limit {allowed_common_path_m:.1} m"));
    }
    if !dead_end_ok {
        warnings.push(format!("Dead-end corridor {dead_end_corridor_m:.1} m exceeds IBC §1020.5 limit {allowed_dead_end_m:.1} m"));
    }
    if !rset_ok {
        warnings.push(format!("SFPE evacuation margin failed: RSET {rset_sec:.1} s x 1.5 > ASET {aset_sec:.1} s (SF={safety_factor:.2})"));
    }

    Ok(EgressSimulationRecord {
        id,
        name,
        occupancy_group,
        sprinklered: req.sprinklered,
        floor_area_m2,
        code_min_occupant_load,
        design_occupant_load,
        exit_count: req.exit_count,
        required_exits,
        total_exit_width_mm,
        required_exit_width_mm,
        min_door_clear_width_mm,
        stair_egress: req.stair_egress,
        max_travel_distance_m,
        allowed_travel_distance_m,
        common_path_of_travel_m,
        allowed_common_path_m,
        dead_end_corridor_m,
        allowed_dead_end_m,
        pre_movement_time_sec,
        rset_sec,
        aset_sec,
        safety_factor,
        exit_count_ok,
        exit_width_ok,
        door_width_ok,
        travel_distance_ok,
        common_path_ok,
        dead_end_ok,
        rset_ok,
        code_compliant,
        warnings,
        locked: req.locked,
    })
}

pub(crate) fn create_egress_inner(state: &StudioState, req: &CreateEgressRequest) -> Result<EgressSimulationRecord, (StatusCode, String)> {
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "History lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Catalog lock poisoned".to_string()))?;
    if cat.egress_simulations.len() >= MAX_LIFE_SAFETY_RECORDS {
        return Err((StatusCode::BAD_REQUEST, format!("Maximum {MAX_LIFE_SAFETY_RECORDS} egress simulations reached")));
    }
    let next_id = cat
        .egress_simulations
        .iter()
        .map(|e| e.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "Egress simulation ID overflow".to_string()))?;
    let item = build_egress_simulation(next_id, req)?;
    let before = cat.egress_simulations.clone();
    cat.egress_simulations.push(item.clone());
    let after = cat.egress_simulations.clone();
    hist.push_undo(StudioCommand::SetEgressSimulations { before, after });
    Ok(item)
}

pub(crate) fn delete_egress_inner(state: &StudioState, id: u32) -> Result<EgressSimulationRecord, (StatusCode, String)> {
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "History lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Catalog lock poisoned".to_string()))?;
    let idx = cat
        .egress_simulations
        .iter()
        .position(|e| e.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("Egress simulation #{id} not found")))?;
    if cat.egress_simulations[idx].locked {
        return Err((StatusCode::CONFLICT, format!("Egress simulation #{id} is locked and cannot be deleted")));
    }
    let before = cat.egress_simulations.clone();
    let removed = cat.egress_simulations.remove(idx);
    let after = cat.egress_simulations.clone();
    hist.push_undo(StudioCommand::SetEgressSimulations { before, after });
    Ok(removed)
}

pub(crate) async fn api_list_egress(State(state): State<StudioState>, headers: HeaderMap) -> Result<Json<Value>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Catalog lock poisoned".to_string()))?;
    let items = cat.egress_simulations.clone();
    Ok(Json(json!({ "count": items.len(), "egress_simulations": items })))
}

pub(crate) async fn api_create_egress(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateEgressRequest>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let item = create_egress_inner(&state, &req)?;
    Ok((StatusCode::CREATED, Json(json!({ "egress_simulation": item }))))
}

pub(crate) async fn api_delete_egress(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let removed = delete_egress_inner(&state, id)?;
    Ok(Json(json!({ "deleted": removed })))
}

// ============================================================================
// 4. MCP Adapters (#256, #257, #258)
// ============================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AcousticsMcpRequest {
    pub action: String,
    pub acoustic_id: Option<u32>,
    pub name: Option<String>,
    pub space_type: Option<String>,
    pub room_volume_m3: Option<f64>,
    pub surface_area_m2: Option<f64>,
    pub mean_absorption_alpha: Option<f64>,
    pub partition_stc: Option<f64>,
    pub floor_ceiling_iic: Option<f64>,
    pub background_noise_dba: Option<f64>,
    pub speech_level_dba: Option<f64>,
    pub locked: Option<bool>,
}

pub(crate) fn mcp_manage_acoustics(
    state: &StudioState,
    _actor: &str,
    role: Role,
    req: AcousticsMcpRequest,
) -> Result<(Value, String), (StatusCode, String)> {
    match req.action.trim().to_ascii_lowercase().as_str() {
        "list" => {
            let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Catalog lock poisoned".to_string()))?;
            let items = cat.acoustic_assessments.clone();
            let summary = format!("Listed {} acoustic assessment(s).", items.len());
            Ok((json!({ "count": items.len(), "acoustic_assessments": items }), summary))
        }
        "create" => {
            ensure_editor(role)?;
            let create_req = CreateAcousticRequest {
                name: req.name.ok_or_else(|| (StatusCode::BAD_REQUEST, "name is required for create".to_string()))?,
                space_type: req.space_type.unwrap_or_else(default_space_type),
                room_volume_m3: req
                    .room_volume_m3
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "room_volume_m3 is required for create".to_string()))?,
                surface_area_m2: req
                    .surface_area_m2
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "surface_area_m2 is required for create".to_string()))?,
                mean_absorption_alpha: req
                    .mean_absorption_alpha
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "mean_absorption_alpha is required for create".to_string()))?,
                partition_stc: req.partition_stc.unwrap_or(0.0),
                floor_ceiling_iic: req.floor_ceiling_iic.unwrap_or(0.0),
                background_noise_dba: req.background_noise_dba.unwrap_or_else(default_bg_noise_dba),
                speech_level_dba: req.speech_level_dba.unwrap_or_else(default_speech_level_dba),
                locked: req.locked.unwrap_or(false),
            };
            let item = create_acoustic_inner(state, &create_req)?;
            let summary = format!(
                "Created acoustic assessment #{} '{}' (RT60={:.2}s, STI={:.2}, compliant={}).",
                item.id, item.name, item.rt60_sec, item.sti_score, item.code_compliant
            );
            Ok((json!({ "acoustic_assessment": item }), summary))
        }
        "delete" => {
            ensure_editor(role)?;
            let id = req.acoustic_id.ok_or_else(|| (StatusCode::BAD_REQUEST, "acoustic_id is required for delete".to_string()))?;
            let removed = delete_acoustic_inner(state, id)?;
            let summary = format!("Deleted acoustic assessment #{} '{}'.", removed.id, removed.name);
            Ok((json!({ "deleted": removed }), summary))
        }
        _ => Err((StatusCode::BAD_REQUEST, "action must be one of: list, create, delete".to_string())),
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SmokeCompartmentMcpRequest {
    pub action: String,
    pub compartment_id: Option<u32>,
    pub name: Option<String>,
    pub compartment_type: Option<String>,
    pub sprinklered: Option<bool>,
    pub compartment_area_m2: Option<f64>,
    pub fire_rating_hr: Option<f64>,
    pub opening_protective_rating_hr: Option<f64>,
    pub smoke_damper_leakage_class: Option<String>,
    pub pressure_diff_pa: Option<f64>,
    pub door_opening_force_n: Option<f64>,
    pub smoke_exhaust_rate_m3_s: Option<f64>,
    pub design_plume_rate_m3_s: Option<f64>,
    pub tenable_clear_height_m: Option<f64>,
    pub locked: Option<bool>,
}

pub(crate) fn mcp_manage_smoke_compartmentation(
    state: &StudioState,
    _actor: &str,
    role: Role,
    req: SmokeCompartmentMcpRequest,
) -> Result<(Value, String), (StatusCode, String)> {
    match req.action.trim().to_ascii_lowercase().as_str() {
        "list" => {
            let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Catalog lock poisoned".to_string()))?;
            let items = cat.smoke_compartments.clone();
            let summary = format!("Listed {} smoke compartment(s).", items.len());
            Ok((json!({ "count": items.len(), "smoke_compartments": items }), summary))
        }
        "create" => {
            ensure_editor(role)?;
            let create_req = CreateSmokeCompartmentRequest {
                name: req.name.ok_or_else(|| (StatusCode::BAD_REQUEST, "name is required for create".to_string()))?,
                compartment_type: req.compartment_type.unwrap_or_else(default_compartment_type),
                sprinklered: req.sprinklered.unwrap_or(false),
                compartment_area_m2: req
                    .compartment_area_m2
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "compartment_area_m2 is required for create".to_string()))?,
                fire_rating_hr: req.fire_rating_hr.unwrap_or(0.0),
                opening_protective_rating_hr: req.opening_protective_rating_hr.unwrap_or(0.0),
                smoke_damper_leakage_class: req.smoke_damper_leakage_class.unwrap_or_else(default_damper_class),
                pressure_diff_pa: req.pressure_diff_pa.unwrap_or(0.0),
                door_opening_force_n: req.door_opening_force_n.unwrap_or_else(default_door_force_n),
                smoke_exhaust_rate_m3_s: req.smoke_exhaust_rate_m3_s.unwrap_or(0.0),
                design_plume_rate_m3_s: req.design_plume_rate_m3_s.unwrap_or(0.0),
                tenable_clear_height_m: req.tenable_clear_height_m.unwrap_or(0.0),
                locked: req.locked.unwrap_or(false),
            };
            let item = create_smoke_compartment_inner(state, &create_req)?;
            let summary = format!(
                "Created smoke compartment #{} '{}' ({}, compliant={}).",
                item.id, item.name, item.compartment_type, item.code_compliant
            );
            Ok((json!({ "smoke_compartment": item }), summary))
        }
        "delete" => {
            ensure_editor(role)?;
            let id = req.compartment_id.ok_or_else(|| (StatusCode::BAD_REQUEST, "compartment_id is required for delete".to_string()))?;
            let removed = delete_smoke_compartment_inner(state, id)?;
            let summary = format!("Deleted smoke compartment #{} '{}'.", removed.id, removed.name);
            Ok((json!({ "deleted": removed }), summary))
        }
        _ => Err((StatusCode::BAD_REQUEST, "action must be one of: list, create, delete".to_string())),
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EgressMcpRequest {
    pub action: String,
    pub egress_id: Option<u32>,
    pub name: Option<String>,
    pub occupancy_group: Option<String>,
    pub sprinklered: Option<bool>,
    pub floor_area_m2: Option<f64>,
    pub occupant_load_override: Option<u32>,
    pub exit_count: Option<u32>,
    pub total_exit_width_mm: Option<f64>,
    pub min_door_clear_width_mm: Option<f64>,
    pub stair_egress: Option<bool>,
    pub max_travel_distance_m: Option<f64>,
    pub common_path_of_travel_m: Option<f64>,
    pub dead_end_corridor_m: Option<f64>,
    pub aset_sec: Option<f64>,
    pub pre_movement_time_sec: Option<f64>,
    pub locked: Option<bool>,
}

pub(crate) fn mcp_manage_egress_simulation(
    state: &StudioState,
    _actor: &str,
    role: Role,
    req: EgressMcpRequest,
) -> Result<(Value, String), (StatusCode, String)> {
    match req.action.trim().to_ascii_lowercase().as_str() {
        "list" => {
            let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Catalog lock poisoned".to_string()))?;
            let items = cat.egress_simulations.clone();
            let summary = format!("Listed {} egress simulation(s).", items.len());
            Ok((json!({ "count": items.len(), "egress_simulations": items }), summary))
        }
        "create" => {
            ensure_editor(role)?;
            let create_req = CreateEgressRequest {
                name: req.name.ok_or_else(|| (StatusCode::BAD_REQUEST, "name is required for create".to_string()))?,
                occupancy_group: req.occupancy_group.unwrap_or_else(default_occupancy_group),
                sprinklered: req.sprinklered.unwrap_or(false),
                floor_area_m2: req
                    .floor_area_m2
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "floor_area_m2 is required for create".to_string()))?,
                occupant_load_override: req.occupant_load_override,
                exit_count: req.exit_count.ok_or_else(|| (StatusCode::BAD_REQUEST, "exit_count is required for create".to_string()))?,
                total_exit_width_mm: req
                    .total_exit_width_mm
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "total_exit_width_mm is required for create".to_string()))?,
                min_door_clear_width_mm: req.min_door_clear_width_mm.unwrap_or(0.0),
                stair_egress: req.stair_egress.unwrap_or_else(default_stair_egress),
                max_travel_distance_m: req
                    .max_travel_distance_m
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "max_travel_distance_m is required for create".to_string()))?,
                common_path_of_travel_m: req.common_path_of_travel_m.unwrap_or(0.0),
                dead_end_corridor_m: req.dead_end_corridor_m.unwrap_or(0.0),
                aset_sec: req.aset_sec.unwrap_or_else(default_aset_sec),
                pre_movement_time_sec: req.pre_movement_time_sec.unwrap_or_else(default_pre_movement_sec),
                locked: req.locked.unwrap_or(false),
            };
            let item = create_egress_inner(state, &create_req)?;
            let summary = format!(
                "Created egress simulation #{} '{}' (occ={}, RSET={:.1}s, compliant={}).",
                item.id, item.name, item.design_occupant_load, item.rset_sec, item.code_compliant
            );
            Ok((json!({ "egress_simulation": item }), summary))
        }
        "delete" => {
            ensure_editor(role)?;
            let id = req.egress_id.ok_or_else(|| (StatusCode::BAD_REQUEST, "egress_id is required for delete".to_string()))?;
            let removed = delete_egress_inner(state, id)?;
            let summary = format!("Deleted egress simulation #{} '{}'.", removed.id, removed.name);
            Ok((json!({ "deleted": removed }), summary))
        }
        _ => Err((StatusCode::BAD_REQUEST, "action must be one of: list, create, delete".to_string())),
    }
}
