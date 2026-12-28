//! Phase 90 — Sports, Stadium & Large-Assembly Venue Systems Suite (270 -> 273 MCP tools):
//!
//! 1. **Stadium Bowl Sightlines, C-Value & Vomitory Egress Sizing (SB, #271)**:
//!    - `GET/POST /api/studio/assembly-venue/stadium-sightlines`
//!    - `DELETE /api/studio/assembly-venue/stadium-sightlines/{id}`
//!    - MCP tool: `revcraft_manage_stadium_sightlines`
//!    - Physics/Standards: FIFA Football Stadiums Technical Recommendations / SGSA Green Guide (6th Ed.)
//!      C-Value sightline geometry `C = D*(N + R)/(D + T) - R` (uniform row `N`/`T` assumption;
//!      60 mm minimum / 90 mm recommended / 120 mm premium), max rake angle `<= 34 deg` seated
//!      (`<= 25 deg` standing terrace), 8-minute bowl clearance (66 pax/m/min stepped, 82 pax/m/min
//!      level/ramped), and IBC §1030.6 vomitory egress width (stepped: 5.1 mm/occ smoke-protected,
//!      7.6 mm/occ enclosed; level/ramped: 3.8 mm/occ smoke-protected, 5.1 mm/occ enclosed).
//! 2. **Long-Span Arena Roof Truss, Snow Drift & Cable-Net Deflection Sizing (LR, #272)**:
//!    - `GET/POST /api/studio/assembly-venue/arena-roof`
//!    - `DELETE /api/studio/assembly-venue/arena-roof/{id}`
//!    - MCP tool: `revcraft_manage_arena_roof`
//!    - Physics/Standards: True ASCE 7-22 Ch. 7 flat-roof snow load `pf = 0.7 * Ce * Ct * pg`
//!      (strength-level `pg`, no `Is`), separate low-slope minimum `pm = min(pg, 1.44 kPa)` for
//!      slopes `< 15 deg` (`26.8%`, not combined with drifts), Eq. 7.7-1 SI snow density
//!      `gamma = min(0.426*pg + 2.20, 4.71) kN/m^3`, Eq. 7.6-1 leeward drift height `hd` with winter
//!      wind parameter `W2` capped by step height `hc` and applied as a localized triangular surcharge
//!      over width `4*hd`, governing ASCE 7-22 §2.3.1 LRFD combos (`1.2D + 1.6L + 0.5S` vs
//!      `1.2D + 1.0S + 0.5L`), AISC 360-22 §E3 compression top-chord flexural buckling (`phi_c*Fcr*Ag`),
//!      IBC Table 1604.3 `L/240` live deflection, and `>= 2%` ponding slope.
//! 3. **Broadcast Sports Lighting, Glare (GR) & Acoustic Speech Intelligibility (STI/RT60) (BL, #273)**:
//!    - `GET/POST /api/studio/assembly-venue/broadcast-acoustics`
//!    - `DELETE /api/studio/assembly-venue/broadcast-acoustics/{id}`
//!    - MCP tool: `revcraft_manage_venue_broadcast_acoustics`
//!    - Physics/Standards: EN 12193 Sports Lighting (4K UHD Broadcast & indoor/outdoor Classes I–III),
//!      CIE 112 Glare Rating (`GR <= 50/55`), lumen-method luminaire count accounting for governing
//!      `Eh` and vertical `Ev` broadcast illuminance & LPD, plus repo-local `acoustic-rt60-raytrace`
//!      Sabine (`alpha < 0.25`) vs Eyring-Norris (`alpha >= 0.25`) RT60 with ISO 9613-1 7-octave-band
//!      air absorption (`4m = 0.010 m^-1` at 2 kHz) and full 7-octave-band × 14-frequency IEC 60268-16
//!      MTF/STI speech intelligibility (`STI >= 0.50` per NFPA 72 / IEC 60268-16).

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use revcraft_cloud_workshare::Role;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{StudioCommand, StudioState, require_studio_role};

const MAX_STADIUM_SIGHTLINES: usize = 512;
const MAX_ARENA_ROOFS: usize = 512;
const MAX_VENUE_BROADCAST_ACOUSTICS: usize = 512;

/// ISO 9613-1 air absorption `4m(f)` (m^-1) at 20 C, 50% RH across the 7 IEC 60268-16 octave bands
/// (125, 250, 500, 1000, 2000, 4000, 8000 Hz); 2 kHz = 0.010 m^-1 per `acoustic-rt60-raytrace`.
const ISO_9613_4M_OCTAVE_BANDS: [f64; 7] = [0.0004, 0.0012, 0.0028, 0.0050, 0.0100, 0.0290, 0.0950];

/// IEC 60268-16 speech octave-band weighting factors `alpha_k` (125 Hz – 8 kHz, male/general).
const IEC_60268_16_ALPHA_K: [f64; 7] = [0.085, 0.127, 0.230, 0.233, 0.309, 0.224, 0.173];

/// IEC 60268-16 adjacent-band redundancy factors `beta_k` (6 adjacent pairs, 125 Hz – 8 kHz).
const IEC_60268_16_BETA_K: [f64; 6] = [0.085, 0.078, 0.065, 0.011, 0.047, 0.095];

/// IEC 60268-16 14 modulation frequencies (Hz) from repo-local `acoustic-rt60-raytrace`.
const IEC_60268_16_MOD_FREQS_HZ: [f64; 14] = [0.63, 0.80, 1.00, 1.25, 1.60, 2.00, 2.50, 3.15, 4.00, 5.00, 6.30, 8.00, 10.00, 12.50];

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

fn validate_text(raw: &str, field: &str) -> Result<String, (StatusCode, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must not be empty")));
    }
    if trimmed.len() > 128 {
        return Err((StatusCode::BAD_REQUEST, format!("{field} exceeds 128 bytes")));
    }
    if trimmed.bytes().any(|b| b < 0x20 || b == 0x7F) {
        return Err((StatusCode::BAD_REQUEST, format!("{field} contains control characters")));
    }
    Ok(trimmed.to_string())
}

fn check_finite_range(v: f64, min: f64, max: f64, field: &str) -> Result<f64, (StatusCode, String)> {
    if !v.is_finite() || v < min || v > max {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must be finite within [{min}, {max}]")));
    }
    Ok(v)
}

// ============================================================================
// 1. Stadium Bowl Sightlines, C-Value & Vomitory Egress Sizing (SB, #271)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StadiumSightlineRecord {
    pub id: u32,
    pub name: String,
    pub tier_type: String,
    pub vomitory_type: String,
    pub focal_distance_m: f64,
    pub eye_height_above_focal_m: f64,
    pub riser_height_mm: f64,
    pub tread_depth_mm: f64,
    pub tier_occupants: u32,
    pub vomitory_clear_width_m: f64,
    pub smoke_protected_seating: bool,
    pub locked: bool,
    pub c_value_mm: f64,
    pub min_c_value_mm: f64,
    pub sightline_grade: String,
    pub rake_angle_deg: f64,
    pub max_rake_angle_deg: f64,
    pub egress_clearance_min: f64,
    pub required_vomitory_width_m: f64,
    pub compliant: bool,
    pub summary: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateStadiumSightlineRequest {
    pub name: String,
    pub tier_type: String,
    #[serde(default = "default_stepped")]
    pub vomitory_type: String,
    pub focal_distance_m: f64,
    pub eye_height_above_focal_m: f64,
    pub riser_height_mm: f64,
    pub tread_depth_mm: f64,
    pub tier_occupants: u32,
    pub vomitory_clear_width_m: f64,
    #[serde(default = "default_true")]
    pub smoke_protected_seating: bool,
    #[serde(default)]
    pub locked: bool,
}

fn default_true() -> bool {
    true
}

fn default_stepped() -> String {
    "stepped".to_string()
}

fn default_outdoor() -> String {
    "outdoor".to_string()
}

fn default_w2() -> f64 {
    0.45
}

fn default_hc() -> f64 {
    2.5
}

fn default_unbraced_len() -> f64 {
    6.0
}

fn default_chord_ry() -> f64 {
    120.0
}

fn validate_tier_type(raw: &str) -> Result<String, (StatusCode, String)> {
    let s = raw.trim().to_ascii_lowercase();
    match s.as_str() {
        "lower_bowl" | "club_tier" | "upper_bowl" | "standing_terrace" => Ok(s),
        _ => Err((StatusCode::BAD_REQUEST, "tier_type must be one of: lower_bowl, club_tier, upper_bowl, standing_terrace".to_string())),
    }
}

fn validate_vomitory_type(raw: &str) -> Result<String, (StatusCode, String)> {
    let s = raw.trim().to_ascii_lowercase();
    match s.as_str() {
        "stepped" | "level_or_ramp" => Ok(s),
        _ => Err((StatusCode::BAD_REQUEST, "vomitory_type must be one of: stepped, level_or_ramp".to_string())),
    }
}

pub fn build_stadium_sightline_item(id: u32, req: &CreateStadiumSightlineRequest) -> Result<StadiumSightlineRecord, (StatusCode, String)> {
    let name = validate_text(&req.name, "name")?;
    let tier_type = validate_tier_type(&req.tier_type)?;
    let vomitory_type = validate_vomitory_type(&req.vomitory_type)?;
    let focal_distance_m = check_finite_range(req.focal_distance_m, 5.0, 150.0, "focal_distance_m")?;
    let eye_height_above_focal_m = check_finite_range(req.eye_height_above_focal_m, 1.0, 80.0, "eye_height_above_focal_m")?;
    let riser_height_mm = check_finite_range(req.riser_height_mm, 100.0, 750.0, "riser_height_mm")?;
    let tread_depth_mm = check_finite_range(req.tread_depth_mm, 600.0, 1200.0, "tread_depth_mm")?;
    if req.tier_occupants < 50 || req.tier_occupants > 50_000 {
        return Err((StatusCode::BAD_REQUEST, "tier_occupants must be within [50, 50000]".to_string()));
    }
    let vomitory_clear_width_m = check_finite_range(req.vomitory_clear_width_m, 1.2, 40.0, "vomitory_clear_width_m")?;

    // FIFA / SGSA Green Guide (6th Ed.) C-Value geometry (uniform row N/T assumption, all in mm).
    // 60 mm minimum acceptable, 90 mm recommended general-bowl baseline (mandatory for club_tier), 120 mm premium.
    let d_mm = focal_distance_m * 1000.0;
    let r_mm = eye_height_above_focal_m * 1000.0;
    let c_value_mm = d_mm * (riser_height_mm + r_mm) / (d_mm + tread_depth_mm) - r_mm;

    let min_c_value_mm = if tier_type == "club_tier" { 90.0 } else { 60.0 };
    let sightline_grade = if c_value_mm >= 120.0 {
        "premium"
    } else if c_value_mm >= 90.0 {
        "recommended"
    } else if c_value_mm >= 60.0 {
        "minimum"
    } else {
        "obstructed"
    }
    .to_string();

    // Rake angle (Green Guide maximum 34.0 deg seated, 25.0 deg standing terrace)
    let rake_angle_deg = (riser_height_mm / tread_depth_mm).atan().to_degrees();
    let max_rake_angle_deg = if tier_type == "standing_terrace" { 25.0 } else { 34.0 };

    // Green Guide 6th Ed. 8-min bowl clearance: 66 pax/m/min stepped (or standing terrace), 82 pax/m/min level/ramp
    let flow_rate_pax_m_min = if vomitory_type == "level_or_ramp" && tier_type != "standing_terrace" { 82.0 } else { 66.0 };
    let egress_clearance_min = f64::from(req.tier_occupants) / (vomitory_clear_width_m * flow_rate_pax_m_min);

    // IBC §1030.6 vomitory egress width factor (m/occ):
    // Stepped aisles: 5.1 mm/occ (0.20 in) smoke-protected, 7.6 mm/occ (0.30 in) enclosed.
    // Level/ramped vomitories: 3.8 mm/occ (0.15 in) smoke-protected, 5.1 mm/occ (0.20 in) enclosed.
    let ibc_width_factor_m_per_occ = match (vomitory_type.as_str(), req.smoke_protected_seating) {
        ("level_or_ramp", true) => 0.0038,
        ("level_or_ramp", false) => 0.0051,
        (_, true) => 0.0051,
        (_, false) => 0.0076,
    };
    let required_vomitory_width_m = (f64::from(req.tier_occupants) * ibc_width_factor_m_per_occ).max(1.2);

    let compliant = c_value_mm >= min_c_value_mm
        && rake_angle_deg <= max_rake_angle_deg
        && egress_clearance_min <= 8.0
        && vomitory_clear_width_m >= required_vomitory_width_m;

    let summary = format!(
        "SB {name} ({tier_type}/{vomitory_type}): C={:.1} mm ({sightline_grade}, min {:.0}), rake={:.1} deg (<={:.0}), egress={:.2} min (<=8), vomitory={:.2}/{:.2} m, {}",
        c_value_mm,
        min_c_value_mm,
        rake_angle_deg,
        max_rake_angle_deg,
        egress_clearance_min,
        vomitory_clear_width_m,
        required_vomitory_width_m,
        if compliant { "OK" } else { "NON-COMPLIANT" }
    );

    Ok(StadiumSightlineRecord {
        id,
        name,
        tier_type,
        vomitory_type,
        focal_distance_m: round2(focal_distance_m),
        eye_height_above_focal_m: round2(eye_height_above_focal_m),
        riser_height_mm: round2(riser_height_mm),
        tread_depth_mm: round2(tread_depth_mm),
        tier_occupants: req.tier_occupants,
        vomitory_clear_width_m: round2(vomitory_clear_width_m),
        smoke_protected_seating: req.smoke_protected_seating,
        locked: req.locked,
        c_value_mm: round3(c_value_mm),
        min_c_value_mm,
        sightline_grade,
        rake_angle_deg: round3(rake_angle_deg),
        max_rake_angle_deg,
        egress_clearance_min: round3(egress_clearance_min),
        required_vomitory_width_m: round3(required_vomitory_width_m),
        compliant,
        summary,
    })
}

pub async fn api_list_stadium_sightlines(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, String)> {
    let _user = require_studio_role(&state, &headers, Role::Viewer)?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog poisoned".to_string()))?;
    Ok(Json(json!({ "stadium_sightlines": cat.stadium_sightlines })))
}

pub async fn api_create_stadium_sightline(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateStadiumSightlineRequest>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let _user = require_studio_role(&state, &headers, Role::Editor)?;
    // Validate and compute before taking write locks (minimizes critical section).
    let mut item = build_stadium_sightline_item(0, &req)?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog poisoned".to_string()))?;
    if cat.stadium_sightlines.len() >= MAX_STADIUM_SIGHTLINES {
        return Err((StatusCode::BAD_REQUEST, format!("stadium_sightlines cap ({MAX_STADIUM_SIGHTLINES}) reached")));
    }
    let id = cat
        .stadium_sightlines
        .iter()
        .map(|x| x.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or((StatusCode::INTERNAL_SERVER_ERROR, "stadium_sightline id overflow".to_string()))?;
    item.id = id;
    let before = cat.stadium_sightlines.clone();
    cat.stadium_sightlines.push(item.clone());
    let after = cat.stadium_sightlines.clone();
    hist.push_undo(StudioCommand::SetStadiumSightlines { before, after });
    Ok((StatusCode::CREATED, Json(json!(item))))
}

pub async fn api_delete_stadium_sightline(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let _user = require_studio_role(&state, &headers, Role::Editor)?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog poisoned".to_string()))?;
    let pos = cat
        .stadium_sightlines
        .iter()
        .position(|x| x.id == id)
        .ok_or((StatusCode::NOT_FOUND, format!("stadium sightline {id} not found")))?;
    if cat.stadium_sightlines[pos].locked {
        return Err((StatusCode::CONFLICT, format!("stadium sightline {id} is locked")));
    }
    let before = cat.stadium_sightlines.clone();
    cat.stadium_sightlines.remove(pos);
    let after = cat.stadium_sightlines.clone();
    hist.push_undo(StudioCommand::SetStadiumSightlines { before, after });
    Ok(Json(json!({ "deleted_id": id })))
}

// ============================================================================
// 2. Long-Span Arena Roof Truss, Snow Drift & Cable-Net Deflection (LR, #272)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArenaRoofRecord {
    pub id: u32,
    pub name: String,
    pub roof_system: String,
    pub span_m: f64,
    pub truss_depth_m: f64,
    pub bay_spacing_m: f64,
    pub roof_slope_pct: f64,
    pub dead_load_kpa: f64,
    pub ground_snow_pg_kpa: f64,
    pub exposure_ce: f64,
    pub thermal_ct: f64,
    pub winter_wind_w2: f64,
    pub drift_fetch_lu_m: f64,
    pub step_height_hc_m: f64,
    pub rigging_point_load_kn: f64,
    pub flexural_rigidity_ei_mn_m2: f64,
    pub chord_area_cm2: f64,
    pub steel_fy_mpa: f64,
    pub unbraced_chord_len_m: f64,
    pub chord_radius_gyration_mm: f64,
    pub locked: bool,
    pub flat_roof_snow_kpa: f64,
    pub minimum_snow_pm_kpa: f64,
    pub snow_density_kn_m3: f64,
    pub drift_height_hd_m: f64,
    pub drift_width_m: f64,
    pub drift_surcharge_kpa: f64,
    pub governing_snow_kpa: f64,
    pub governing_load_combo: String,
    pub factored_moment_kn_m: f64,
    pub chord_force_kn: f64,
    pub chord_fcr_mpa: f64,
    pub chord_capacity_kn: f64,
    pub chord_utilization: f64,
    pub span_to_depth_ratio: f64,
    pub live_deflection_mm: f64,
    pub allowable_deflection_mm: f64,
    pub compliant: bool,
    pub summary: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateArenaRoofRequest {
    pub name: String,
    pub roof_system: String,
    pub span_m: f64,
    pub truss_depth_m: f64,
    pub bay_spacing_m: f64,
    pub roof_slope_pct: f64,
    pub dead_load_kpa: f64,
    pub ground_snow_pg_kpa: f64,
    pub exposure_ce: f64,
    pub thermal_ct: f64,
    #[serde(default = "default_w2")]
    pub winter_wind_w2: f64,
    pub drift_fetch_lu_m: f64,
    #[serde(default = "default_hc")]
    pub step_height_hc_m: f64,
    pub rigging_point_load_kn: f64,
    pub flexural_rigidity_ei_mn_m2: f64,
    pub chord_area_cm2: f64,
    pub steel_fy_mpa: f64,
    #[serde(default = "default_unbraced_len")]
    pub unbraced_chord_len_m: f64,
    #[serde(default = "default_chord_ry")]
    pub chord_radius_gyration_mm: f64,
    #[serde(default)]
    pub locked: bool,
}

fn validate_roof_system(raw: &str) -> Result<String, (StatusCode, String)> {
    let s = raw.trim().to_ascii_lowercase();
    match s.as_str() {
        "long_span_truss" | "space_frame" | "tied_arch" | "cable_net" => Ok(s),
        _ => Err((StatusCode::BAD_REQUEST, "roof_system must be one of: long_span_truss, space_frame, tied_arch, cable_net".to_string())),
    }
}

pub fn build_arena_roof_item(id: u32, req: &CreateArenaRoofRequest) -> Result<ArenaRoofRecord, (StatusCode, String)> {
    let name = validate_text(&req.name, "name")?;
    let roof_system = validate_roof_system(&req.roof_system)?;
    let span_m = check_finite_range(req.span_m, 20.0, 300.0, "span_m")?;
    let truss_depth_m = check_finite_range(req.truss_depth_m, 1.0, 30.0, "truss_depth_m")?;
    let bay_spacing_m = check_finite_range(req.bay_spacing_m, 3.0, 30.0, "bay_spacing_m")?;
    let roof_slope_pct = check_finite_range(req.roof_slope_pct, 0.0, 45.0, "roof_slope_pct")?;
    let dead_load_kpa = check_finite_range(req.dead_load_kpa, 0.3, 6.0, "dead_load_kpa")?;
    let ground_snow_pg_kpa = check_finite_range(req.ground_snow_pg_kpa, 0.0, 10.0, "ground_snow_pg_kpa")?;
    let exposure_ce = check_finite_range(req.exposure_ce, 0.7, 1.2, "exposure_ce")?;
    let thermal_ct = check_finite_range(req.thermal_ct, 0.85, 1.2, "thermal_ct")?;
    let winter_wind_w2 = check_finite_range(req.winter_wind_w2, 0.25, 0.85, "winter_wind_w2")?;
    let drift_fetch_lu_m = check_finite_range(req.drift_fetch_lu_m, 0.0, 200.0, "drift_fetch_lu_m")?;
    let step_height_hc_m = check_finite_range(req.step_height_hc_m, 0.0, 15.0, "step_height_hc_m")?;
    let rigging_point_load_kn = check_finite_range(req.rigging_point_load_kn, 0.0, 2000.0, "rigging_point_load_kn")?;
    let flexural_rigidity_ei_mn_m2 = check_finite_range(req.flexural_rigidity_ei_mn_m2, 100.0, 5_000_000.0, "flexural_rigidity_ei_mn_m2")?;
    let chord_area_cm2 = check_finite_range(req.chord_area_cm2, 20.0, 5000.0, "chord_area_cm2")?;
    let steel_fy_mpa = check_finite_range(req.steel_fy_mpa, 235.0, 690.0, "steel_fy_mpa")?;
    let unbraced_chord_len_m = check_finite_range(req.unbraced_chord_len_m, 1.0, 30.0, "unbraced_chord_len_m")?;
    let chord_radius_gyration_mm = check_finite_range(req.chord_radius_gyration_mm, 20.0, 500.0, "chord_radius_gyration_mm")?;

    // ASCE 7-22 Eq. 7.3-1 flat-roof snow load (strength-level pg; Is removed in ASCE 7-22)
    let flat_roof_snow_kpa = 0.7 * exposure_ce * thermal_ct * ground_snow_pg_kpa;

    // ASCE 7-22 §7.3.3 low-slope (< 15 deg ~ 26.8%) separate uniform minimum snow load pm (<= 30 psf = 1.44 kPa Risk Cat II; NOT combined with drifts)
    let minimum_snow_pm_kpa = if ground_snow_pg_kpa > 0.0 && roof_slope_pct < 26.8 { ground_snow_pg_kpa.min(1.44) } else { 0.0 };

    // ASCE 7-22 Eq. 7.7-1 SI snow density: gamma = min(0.426*pg + 2.20, 4.71) kN/m^3
    let snow_density_kn_m3 = (0.426 * ground_snow_pg_kpa + 2.20).min(4.71);

    // ASCE 7-22 Eq. 7.6-1 leeward drift height hd (US customary conversion), capped by step height hc,
    // applied as localized triangular surcharge over width w_drift = min(4*hd, L)
    let (drift_height_hd_m, drift_width_m, drift_surcharge_kpa) =
        if drift_fetch_lu_m > 0.0 && ground_snow_pg_kpa > 0.0 && step_height_hc_m > 0.0 {
            let lu_ft = drift_fetch_lu_m / 0.3048;
            let pg_psf = ground_snow_pg_kpa / 0.04788;
            let gamma_pcf = snow_density_kn_m3 / 0.157087;
            let hd_ft = 1.5 * (pg_psf.powf(0.74) * lu_ft.powf(0.70) * winter_wind_w2.powf(1.7) / gamma_pcf).sqrt();
            let hd_m = (hd_ft * 0.3048).min(step_height_hc_m);
            let wd_m = (4.0 * hd_m).min(span_m);
            (hd_m, wd_m, hd_m * snow_density_kn_m3)
        } else {
            (0.0, 0.0, 0.0)
        };

    // Exact simply-supported midspan moment for localized triangular drift of peak qd over [0, wd]
    let q_drift = drift_surcharge_kpa * bay_spacing_m;
    let m_drift_mid = if drift_width_m <= 0.0 {
        0.0
    } else if drift_width_m <= span_m * 0.5 {
        q_drift * drift_width_m * drift_width_m / 12.0
    } else {
        let over = drift_width_m - span_m * 0.5;
        q_drift * drift_width_m * drift_width_m / 12.0 - q_drift * over.powi(3) / (6.0 * drift_width_m)
    };

    // Compare ASCE 7-22 balanced + localized drift case vs separate uniform pm case
    let m_s_balanced_drift = (flat_roof_snow_kpa * bay_spacing_m) * span_m * span_m / 8.0 + m_drift_mid;
    let m_s_min_uniform = (minimum_snow_pm_kpa * bay_spacing_m) * span_m * span_m / 8.0;
    let m_s_kn_m = m_s_balanced_drift.max(m_s_min_uniform);
    let governing_snow_kpa = (flat_roof_snow_kpa + drift_surcharge_kpa).max(minimum_snow_pm_kpa);

    // ASCE 7-22 §2.3.1 governing LRFD combinations (strength-level 1.0S vs 1.6L rigging)
    let m_d_kn_m = (dead_load_kpa * bay_spacing_m) * span_m * span_m / 8.0;
    let m_l_kn_m = rigging_point_load_kn * span_m / 4.0;
    let m_u_snow = 1.2 * m_d_kn_m + 1.0 * m_s_kn_m + 0.5 * m_l_kn_m;
    let m_u_live = 1.2 * m_d_kn_m + 1.6 * m_l_kn_m + 0.5 * m_s_kn_m;
    let (governing_load_combo, factored_moment_kn_m) =
        if m_u_snow >= m_u_live { ("1.2D+1.0S+0.5L".to_string(), m_u_snow) } else { ("1.2D+1.6L+0.5S".to_string(), m_u_live) };
    let chord_force_kn = factored_moment_kn_m / truss_depth_m;

    // AISC 360-22 §E3 compression top-chord flexural buckling (governs over §D2 tension yielding):
    // E = 200,000 MPa, Fe = pi^2 * E / (Lc/r)^2, Fcr per Eq. E3-2 / E3-3, phi_c = 0.90
    let slenderness = (unbraced_chord_len_m * 1000.0) / chord_radius_gyration_mm;
    let f_e_mpa = std::f64::consts::PI * std::f64::consts::PI * 200_000.0 / (slenderness * slenderness);
    let chord_fcr_mpa =
        if steel_fy_mpa / f_e_mpa <= 2.25 { 0.658_f64.powf(steel_fy_mpa / f_e_mpa) * steel_fy_mpa } else { 0.877 * f_e_mpa };
    let chord_capacity_kn = 0.90 * chord_fcr_mpa * chord_area_cm2 * 0.1;
    let chord_utilization = chord_force_kn / chord_capacity_kn;
    let span_to_depth_ratio = span_m / truss_depth_m;

    // Service live-load deflection (unfactored uniform snow + rigging) vs IBC Table 1604.3 L/240
    let w_s_service = flat_roof_snow_kpa.max(minimum_snow_pm_kpa) * bay_spacing_m;
    let ei_kn_m2 = flexural_rigidity_ei_mn_m2 * 1000.0;
    let delta_uniform_m = 5.0 * w_s_service * span_m.powi(4) / (384.0 * ei_kn_m2);
    let delta_point_m = rigging_point_load_kn * span_m.powi(3) / (48.0 * ei_kn_m2);
    let live_deflection_mm = (delta_uniform_m + delta_point_m) * 1000.0;
    let allowable_deflection_mm = span_m * 1000.0 / 240.0;

    // Ponding / positive drainage check (>= 2.0% slope per IBC 1507 / AISC App. 2)
    let compliant = chord_utilization <= 1.0 && live_deflection_mm <= allowable_deflection_mm && roof_slope_pct >= 2.0;

    let summary = format!(
        "LR {name} ({roof_system}): pf={:.2}, pm={:.2}, drift={:.2} kPa (hd={:.2}m), {governing_load_combo} Fcr={:.1} MPa util={:.2} (<=1.0), dL={:.1}/{:.1} mm, slope={:.1}%, {}",
        flat_roof_snow_kpa,
        minimum_snow_pm_kpa,
        drift_surcharge_kpa,
        drift_height_hd_m,
        chord_fcr_mpa,
        chord_utilization,
        live_deflection_mm,
        allowable_deflection_mm,
        roof_slope_pct,
        if compliant { "OK" } else { "NON-COMPLIANT" }
    );

    Ok(ArenaRoofRecord {
        id,
        name,
        roof_system,
        span_m: round2(span_m),
        truss_depth_m: round2(truss_depth_m),
        bay_spacing_m: round2(bay_spacing_m),
        roof_slope_pct: round2(roof_slope_pct),
        dead_load_kpa: round2(dead_load_kpa),
        ground_snow_pg_kpa: round2(ground_snow_pg_kpa),
        exposure_ce: round2(exposure_ce),
        thermal_ct: round2(thermal_ct),
        winter_wind_w2: round3(winter_wind_w2),
        drift_fetch_lu_m: round2(drift_fetch_lu_m),
        step_height_hc_m: round2(step_height_hc_m),
        rigging_point_load_kn: round2(rigging_point_load_kn),
        flexural_rigidity_ei_mn_m2: round2(flexural_rigidity_ei_mn_m2),
        chord_area_cm2: round2(chord_area_cm2),
        steel_fy_mpa: round2(steel_fy_mpa),
        unbraced_chord_len_m: round2(unbraced_chord_len_m),
        chord_radius_gyration_mm: round2(chord_radius_gyration_mm),
        locked: req.locked,
        flat_roof_snow_kpa: round3(flat_roof_snow_kpa),
        minimum_snow_pm_kpa: round3(minimum_snow_pm_kpa),
        snow_density_kn_m3: round3(snow_density_kn_m3),
        drift_height_hd_m: round3(drift_height_hd_m),
        drift_width_m: round2(drift_width_m),
        drift_surcharge_kpa: round3(drift_surcharge_kpa),
        governing_snow_kpa: round3(governing_snow_kpa),
        governing_load_combo,
        factored_moment_kn_m: round2(factored_moment_kn_m),
        chord_force_kn: round2(chord_force_kn),
        chord_fcr_mpa: round2(chord_fcr_mpa),
        chord_capacity_kn: round2(chord_capacity_kn),
        chord_utilization: round3(chord_utilization),
        span_to_depth_ratio: round2(span_to_depth_ratio),
        live_deflection_mm: round2(live_deflection_mm),
        allowable_deflection_mm: round2(allowable_deflection_mm),
        compliant,
        summary,
    })
}

pub async fn api_list_arena_roofs(State(state): State<StudioState>, headers: HeaderMap) -> Result<Json<Value>, (StatusCode, String)> {
    let _user = require_studio_role(&state, &headers, Role::Viewer)?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog poisoned".to_string()))?;
    Ok(Json(json!({ "arena_roofs": cat.arena_roofs })))
}

pub async fn api_create_arena_roof(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateArenaRoofRequest>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let _user = require_studio_role(&state, &headers, Role::Editor)?;
    let mut item = build_arena_roof_item(0, &req)?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog poisoned".to_string()))?;
    if cat.arena_roofs.len() >= MAX_ARENA_ROOFS {
        return Err((StatusCode::BAD_REQUEST, format!("arena_roofs cap ({MAX_ARENA_ROOFS}) reached")));
    }
    let id = cat
        .arena_roofs
        .iter()
        .map(|x| x.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or((StatusCode::INTERNAL_SERVER_ERROR, "arena_roof id overflow".to_string()))?;
    item.id = id;
    let before = cat.arena_roofs.clone();
    cat.arena_roofs.push(item.clone());
    let after = cat.arena_roofs.clone();
    hist.push_undo(StudioCommand::SetArenaRoofs { before, after });
    Ok((StatusCode::CREATED, Json(json!(item))))
}

pub async fn api_delete_arena_roof(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let _user = require_studio_role(&state, &headers, Role::Editor)?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog poisoned".to_string()))?;
    let pos = cat.arena_roofs.iter().position(|x| x.id == id).ok_or((StatusCode::NOT_FOUND, format!("arena roof {id} not found")))?;
    if cat.arena_roofs[pos].locked {
        return Err((StatusCode::CONFLICT, format!("arena roof {id} is locked")));
    }
    let before = cat.arena_roofs.clone();
    cat.arena_roofs.remove(pos);
    let after = cat.arena_roofs.clone();
    hist.push_undo(StudioCommand::SetArenaRoofs { before, after });
    Ok(Json(json!({ "deleted_id": id })))
}

// ============================================================================
// 3. Broadcast Sports Lighting, Glare (GR) & Acoustic STI/RT60 (BL, #273)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VenueBroadcastAcousticsRecord {
    pub id: u32,
    pub name: String,
    pub lighting_class: String,
    pub venue_environment: String,
    pub field_area_m2: f64,
    pub maintained_eh_lux: f64,
    pub maintained_ev_lux: f64,
    pub uniformity_u1: f64,
    pub glare_rating_gr: f64,
    pub cri: f64,
    pub luminaire_lumens: f64,
    pub luminaire_watts: f64,
    pub utilization_cu: f64,
    pub maintenance_mf: f64,
    pub venue_volume_m3: f64,
    pub surface_area_m2: f64,
    pub mean_absorption_alpha: f64,
    pub pa_snr_db: f64,
    pub locked: bool,
    pub luminaire_count: u32,
    pub connected_power_kw: f64,
    pub lpd_w_m2: f64,
    pub rt60_formula: String,
    pub rt60_s: f64,
    pub sti: f64,
    pub compliant: bool,
    pub summary: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateVenueBroadcastAcousticsRequest {
    pub name: String,
    pub lighting_class: String,
    #[serde(default = "default_outdoor")]
    pub venue_environment: String,
    pub field_area_m2: f64,
    pub maintained_eh_lux: f64,
    pub maintained_ev_lux: f64,
    pub uniformity_u1: f64,
    pub glare_rating_gr: f64,
    pub cri: f64,
    pub luminaire_lumens: f64,
    pub luminaire_watts: f64,
    pub utilization_cu: f64,
    pub maintenance_mf: f64,
    pub venue_volume_m3: f64,
    pub surface_area_m2: f64,
    pub mean_absorption_alpha: f64,
    pub pa_snr_db: f64,
    #[serde(default)]
    pub locked: bool,
}

fn validate_lighting_class(raw: &str) -> Result<String, (StatusCode, String)> {
    let s = raw.trim().to_ascii_lowercase();
    match s.as_str() {
        "broadcast_4k_uhd" | "class_i_international" | "class_ii_regional" | "class_iii_recreational" => Ok(s),
        _ => Err((
            StatusCode::BAD_REQUEST,
            "lighting_class must be one of: broadcast_4k_uhd, class_i_international, class_ii_regional, class_iii_recreational".to_string(),
        )),
    }
}

fn validate_venue_environment(raw: &str) -> Result<String, (StatusCode, String)> {
    let s = raw.trim().to_ascii_lowercase();
    match s.as_str() {
        "outdoor" | "indoor" => Ok(s),
        _ => Err((StatusCode::BAD_REQUEST, "venue_environment must be one of: outdoor, indoor".to_string())),
    }
}

/// EN 12193 sports lighting thresholds `(min_eh_lux, min_ev_lux, min_u1, max_gr, min_cri)`
/// separated by indoor sports halls vs outdoor pitches/stadiums.
fn en12193_thresholds(class: &str, venue_environment: &str) -> (f64, f64, f64, f64, f64) {
    match (class, venue_environment) {
        ("broadcast_4k_uhd", _) => (2000.0, 1400.0, 0.70, 50.0, 90.0),
        ("class_i_international", "indoor") => (750.0, 500.0, 0.70, 50.0, 80.0),
        ("class_i_international", _) => (500.0, 350.0, 0.70, 50.0, 80.0),
        ("class_ii_regional", "indoor") => (500.0, 300.0, 0.60, 50.0, 70.0),
        ("class_ii_regional", _) => (200.0, 120.0, 0.60, 50.0, 70.0),
        (_, "indoor") => (200.0, 100.0, 0.50, 55.0, 65.0),
        _ => (75.0, 50.0, 0.50, 55.0, 65.0),
    }
}

fn compute_band_rt60(volume_m3: f64, surface_area_m2: f64, alpha: f64, air_4m: f64) -> f64 {
    let denom = if alpha < 0.25 {
        surface_area_m2 * alpha + air_4m * volume_m3
    } else {
        -surface_area_m2 * (1.0 - alpha).ln() + air_4m * volume_m3
    };
    0.161 * volume_m3 / denom
}

/// Computes full 7-octave-band (125 Hz – 8 kHz) × 14-frequency IEC 60268-16 STI with
/// band weights `alpha_k` and adjacent-band redundancy factors `beta_k`, using ISO 9613-1
/// per-band air absorption `4m(f)` and Sabine/Eyring-Norris per-band `RT60`.
fn compute_iec_60268_16_sti_7band(volume_m3: f64, surface_area_m2: f64, mean_alpha: f64, snr_db: f64) -> f64 {
    let snr_factor = 1.0 / (1.0 + 10.0_f64.powf(-snr_db / 10.0));
    let mut mti = [0.0_f64; 7];
    for (k, &air_4m) in ISO_9613_4M_OCTAVE_BANDS.iter().enumerate() {
        let rt60_k = compute_band_rt60(volume_m3, surface_area_m2, mean_alpha, air_4m);
        let mut sum_ti = 0.0;
        for f_mod in IEC_60268_16_MOD_FREQS_HZ {
            let rev_term = 2.0 * std::f64::consts::PI * f_mod * rt60_k / 13.8;
            let m = (1.0 + rev_term * rev_term).sqrt().recip() * snr_factor;
            let m_clamped = m.clamp(1e-6, 1.0 - 1e-6);
            let snr_app = (10.0 * (m_clamped / (1.0 - m_clamped)).log10()).clamp(-15.0, 15.0);
            sum_ti += (snr_app + 15.0) / 30.0;
        }
        mti[k] = sum_ti / (IEC_60268_16_MOD_FREQS_HZ.len() as f64);
    }
    let mut sti = 0.0;
    for k in 0..7 {
        sti += IEC_60268_16_ALPHA_K[k] * mti[k];
    }
    for k in 0..6 {
        sti -= IEC_60268_16_BETA_K[k] * (mti[k] * mti[k + 1]).sqrt();
    }
    sti.clamp(0.0, 1.0)
}

pub fn build_venue_broadcast_acoustics_item(
    id: u32,
    req: &CreateVenueBroadcastAcousticsRequest,
) -> Result<VenueBroadcastAcousticsRecord, (StatusCode, String)> {
    let name = validate_text(&req.name, "name")?;
    let lighting_class = validate_lighting_class(&req.lighting_class)?;
    let venue_environment = validate_venue_environment(&req.venue_environment)?;
    let field_area_m2 = check_finite_range(req.field_area_m2, 400.0, 25_000.0, "field_area_m2")?;
    let maintained_eh_lux = check_finite_range(req.maintained_eh_lux, 50.0, 5000.0, "maintained_eh_lux")?;
    let maintained_ev_lux = check_finite_range(req.maintained_ev_lux, 25.0, 4000.0, "maintained_ev_lux")?;
    let uniformity_u1 = check_finite_range(req.uniformity_u1, 0.1, 1.0, "uniformity_u1")?;
    let glare_rating_gr = check_finite_range(req.glare_rating_gr, 10.0, 80.0, "glare_rating_gr")?;
    let cri = check_finite_range(req.cri, 50.0, 100.0, "cri")?;
    let luminaire_lumens = check_finite_range(req.luminaire_lumens, 10_000.0, 300_000.0, "luminaire_lumens")?;
    let luminaire_watts = check_finite_range(req.luminaire_watts, 100.0, 3000.0, "luminaire_watts")?;
    let utilization_cu = check_finite_range(req.utilization_cu, 0.3, 0.95, "utilization_cu")?;
    let maintenance_mf = check_finite_range(req.maintenance_mf, 0.5, 0.95, "maintenance_mf")?;
    let venue_volume_m3 = check_finite_range(req.venue_volume_m3, 5000.0, 3_000_000.0, "venue_volume_m3")?;
    let surface_area_m2 = check_finite_range(req.surface_area_m2, 1000.0, 500_000.0, "surface_area_m2")?;
    let mean_absorption_alpha = check_finite_range(req.mean_absorption_alpha, 0.05, 0.95, "mean_absorption_alpha")?;
    let pa_snr_db = check_finite_range(req.pa_snr_db, -5.0, 35.0, "pa_snr_db")?;

    // Lumen-method sports luminaire sizing driven by governing horizontal Eh or vertical camera-plane Ev (aiming factor 1.35)
    let governing_design_lux = maintained_eh_lux.max(maintained_ev_lux * 1.35);
    let n_lum_f = (governing_design_lux * field_area_m2 / (luminaire_lumens * utilization_cu * maintenance_mf)).ceil();
    let luminaire_count = n_lum_f.clamp(1.0, 100_000.0) as u32;
    let connected_power_kw = f64::from(luminaire_count) * luminaire_watts / 1000.0;
    let lpd_w_m2 = (f64::from(luminaire_count) * luminaire_watts) / field_area_m2;

    // Repo-local `acoustic-rt60-raytrace` Sabine (<0.25) vs Eyring-Norris (>=0.25) reference RT60 at 2 kHz (4m = 0.010 m^-1)
    let rt60_formula = if mean_absorption_alpha < 0.25 { "sabine".to_string() } else { "eyring_norris".to_string() };
    let rt60_s = compute_band_rt60(venue_volume_m3, surface_area_m2, mean_absorption_alpha, ISO_9613_4M_OCTAVE_BANDS[4]);
    let sti = compute_iec_60268_16_sti_7band(venue_volume_m3, surface_area_m2, mean_absorption_alpha, pa_snr_db);

    let (min_eh, min_ev, min_u1, max_gr, min_cri) = en12193_thresholds(&lighting_class, &venue_environment);
    let compliant = maintained_eh_lux >= min_eh
        && maintained_ev_lux >= min_ev
        && uniformity_u1 >= min_u1
        && glare_rating_gr <= max_gr
        && cri >= min_cri
        && sti >= 0.50;

    let summary = format!(
        "BL {name} ({lighting_class}/{venue_environment}): Eh={:.0} lx, Ev={:.0} lx, GR={:.1}, N={luminaire_count} ({:.1} kW), RT60={:.2}s ({rt60_formula}), STI={:.3}, {}",
        maintained_eh_lux,
        maintained_ev_lux,
        glare_rating_gr,
        connected_power_kw,
        rt60_s,
        sti,
        if compliant { "OK" } else { "NON-COMPLIANT" }
    );

    Ok(VenueBroadcastAcousticsRecord {
        id,
        name,
        lighting_class,
        venue_environment,
        field_area_m2: round2(field_area_m2),
        maintained_eh_lux: round2(maintained_eh_lux),
        maintained_ev_lux: round2(maintained_ev_lux),
        uniformity_u1: round3(uniformity_u1),
        glare_rating_gr: round2(glare_rating_gr),
        cri: round2(cri),
        luminaire_lumens: round2(luminaire_lumens),
        luminaire_watts: round2(luminaire_watts),
        utilization_cu: round3(utilization_cu),
        maintenance_mf: round3(maintenance_mf),
        venue_volume_m3: round2(venue_volume_m3),
        surface_area_m2: round2(surface_area_m2),
        mean_absorption_alpha: round3(mean_absorption_alpha),
        pa_snr_db: round2(pa_snr_db),
        locked: req.locked,
        luminaire_count,
        connected_power_kw: round2(connected_power_kw),
        lpd_w_m2: round2(lpd_w_m2),
        rt60_formula,
        rt60_s: round3(rt60_s),
        sti: round3(sti),
        compliant,
        summary,
    })
}

pub async fn api_list_venue_broadcast_acoustics(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, String)> {
    let _user = require_studio_role(&state, &headers, Role::Viewer)?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog poisoned".to_string()))?;
    Ok(Json(json!({ "venue_broadcast_acoustics": cat.venue_broadcast_acoustics })))
}

pub async fn api_create_venue_broadcast_acoustics(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateVenueBroadcastAcousticsRequest>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let _user = require_studio_role(&state, &headers, Role::Editor)?;
    let mut item = build_venue_broadcast_acoustics_item(0, &req)?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog poisoned".to_string()))?;
    if cat.venue_broadcast_acoustics.len() >= MAX_VENUE_BROADCAST_ACOUSTICS {
        return Err((StatusCode::BAD_REQUEST, format!("venue_broadcast_acoustics cap ({MAX_VENUE_BROADCAST_ACOUSTICS}) reached")));
    }
    let id = cat
        .venue_broadcast_acoustics
        .iter()
        .map(|x| x.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or((StatusCode::INTERNAL_SERVER_ERROR, "venue_broadcast_acoustics id overflow".to_string()))?;
    item.id = id;
    let before = cat.venue_broadcast_acoustics.clone();
    cat.venue_broadcast_acoustics.push(item.clone());
    let after = cat.venue_broadcast_acoustics.clone();
    hist.push_undo(StudioCommand::SetVenueBroadcastAcoustics { before, after });
    Ok((StatusCode::CREATED, Json(json!(item))))
}

pub async fn api_delete_venue_broadcast_acoustics(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let _user = require_studio_role(&state, &headers, Role::Editor)?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog poisoned".to_string()))?;
    let pos = cat
        .venue_broadcast_acoustics
        .iter()
        .position(|x| x.id == id)
        .ok_or((StatusCode::NOT_FOUND, format!("venue broadcast acoustics {id} not found")))?;
    if cat.venue_broadcast_acoustics[pos].locked {
        return Err((StatusCode::CONFLICT, format!("venue broadcast acoustics {id} is locked")));
    }
    let before = cat.venue_broadcast_acoustics.clone();
    cat.venue_broadcast_acoustics.remove(pos);
    let after = cat.venue_broadcast_acoustics.clone();
    hist.push_undo(StudioCommand::SetVenueBroadcastAcoustics { before, after });
    Ok(Json(json!({ "deleted_id": id })))
}

// ============================================================================
// MCP Tool Dispatchers (#271, #272, #273)
// ============================================================================

pub fn mcp_manage_stadium_sightlines(state: &StudioState, _actor: &str, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let action = args.get("action").and_then(Value::as_str).unwrap_or("list");
    match action {
        "list" => {
            let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog poisoned".to_string()))?;
            Ok(json!({ "stadium_sightlines": cat.stadium_sightlines }))
        }
        "create" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "Editor role required to create stadium sightline analysis".to_string()));
            }
            let req = CreateStadiumSightlineRequest {
                name: args.get("name").and_then(Value::as_str).unwrap_or("").to_string(),
                tier_type: args.get("tier_type").and_then(Value::as_str).unwrap_or("lower_bowl").to_string(),
                vomitory_type: args.get("vomitory_type").and_then(Value::as_str).unwrap_or("stepped").to_string(),
                focal_distance_m: args.get("focal_distance_m").and_then(Value::as_f64).unwrap_or(30.0),
                eye_height_above_focal_m: args.get("eye_height_above_focal_m").and_then(Value::as_f64).unwrap_or(6.0),
                riser_height_mm: args.get("riser_height_mm").and_then(Value::as_f64).unwrap_or(320.0),
                tread_depth_mm: args.get("tread_depth_mm").and_then(Value::as_f64).unwrap_or(850.0),
                tier_occupants: args.get("tier_occupants").and_then(Value::as_u64).and_then(|v| u32::try_from(v).ok()).unwrap_or(2400),
                vomitory_clear_width_m: args.get("vomitory_clear_width_m").and_then(Value::as_f64).unwrap_or(16.0),
                smoke_protected_seating: args.get("smoke_protected_seating").and_then(Value::as_bool).unwrap_or(true),
                locked: args.get("locked").and_then(Value::as_bool).unwrap_or(false),
            };
            let mut item = build_stadium_sightline_item(0, &req)?;
            let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history poisoned".to_string()))?;
            let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog poisoned".to_string()))?;
            if cat.stadium_sightlines.len() >= MAX_STADIUM_SIGHTLINES {
                return Err((StatusCode::BAD_REQUEST, format!("stadium_sightlines cap ({MAX_STADIUM_SIGHTLINES}) reached")));
            }
            let id = cat
                .stadium_sightlines
                .iter()
                .map(|x| x.id)
                .max()
                .unwrap_or(0)
                .checked_add(1)
                .ok_or((StatusCode::INTERNAL_SERVER_ERROR, "stadium_sightline id overflow".to_string()))?;
            item.id = id;
            let before = cat.stadium_sightlines.clone();
            cat.stadium_sightlines.push(item.clone());
            let after = cat.stadium_sightlines.clone();
            hist.push_undo(StudioCommand::SetStadiumSightlines { before, after });
            Ok(json!(item))
        }
        "delete" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "Editor role required to delete stadium sightline analysis".to_string()));
            }
            let id = args
                .get("id")
                .and_then(Value::as_u64)
                .and_then(|v| u32::try_from(v).ok())
                .ok_or((StatusCode::BAD_REQUEST, "valid u32 id is required for delete".to_string()))?;
            let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history poisoned".to_string()))?;
            let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog poisoned".to_string()))?;
            let pos = cat
                .stadium_sightlines
                .iter()
                .position(|x| x.id == id)
                .ok_or((StatusCode::NOT_FOUND, format!("stadium sightline {id} not found")))?;
            if cat.stadium_sightlines[pos].locked {
                return Err((StatusCode::CONFLICT, format!("stadium sightline {id} is locked")));
            }
            let before = cat.stadium_sightlines.clone();
            cat.stadium_sightlines.remove(pos);
            let after = cat.stadium_sightlines.clone();
            hist.push_undo(StudioCommand::SetStadiumSightlines { before, after });
            Ok(json!({ "deleted_id": id }))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{other}' (expected list, create, delete)"))),
    }
}

pub fn mcp_manage_arena_roof(state: &StudioState, _actor: &str, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let action = args.get("action").and_then(Value::as_str).unwrap_or("list");
    match action {
        "list" => {
            let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog poisoned".to_string()))?;
            Ok(json!({ "arena_roofs": cat.arena_roofs }))
        }
        "create" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "Editor role required to create arena roof analysis".to_string()));
            }
            let req = CreateArenaRoofRequest {
                name: args.get("name").and_then(Value::as_str).unwrap_or("").to_string(),
                roof_system: args.get("roof_system").and_then(Value::as_str).unwrap_or("long_span_truss").to_string(),
                span_m: args.get("span_m").and_then(Value::as_f64).unwrap_or(90.0),
                truss_depth_m: args.get("truss_depth_m").and_then(Value::as_f64).unwrap_or(6.5),
                bay_spacing_m: args.get("bay_spacing_m").and_then(Value::as_f64).unwrap_or(12.0),
                roof_slope_pct: args.get("roof_slope_pct").and_then(Value::as_f64).unwrap_or(3.0),
                dead_load_kpa: args.get("dead_load_kpa").and_then(Value::as_f64).unwrap_or(1.4),
                ground_snow_pg_kpa: args.get("ground_snow_pg_kpa").and_then(Value::as_f64).unwrap_or(1.8),
                exposure_ce: args.get("exposure_ce").and_then(Value::as_f64).unwrap_or(1.0),
                thermal_ct: args.get("thermal_ct").and_then(Value::as_f64).unwrap_or(1.0),
                winter_wind_w2: args.get("winter_wind_w2").and_then(Value::as_f64).unwrap_or(0.45),
                drift_fetch_lu_m: args.get("drift_fetch_lu_m").and_then(Value::as_f64).unwrap_or(30.0),
                step_height_hc_m: args.get("step_height_hc_m").and_then(Value::as_f64).unwrap_or(2.5),
                rigging_point_load_kn: args.get("rigging_point_load_kn").and_then(Value::as_f64).unwrap_or(250.0),
                flexural_rigidity_ei_mn_m2: args.get("flexural_rigidity_ei_mn_m2").and_then(Value::as_f64).unwrap_or(220_000.0),
                chord_area_cm2: args.get("chord_area_cm2").and_then(Value::as_f64).unwrap_or(450.0),
                steel_fy_mpa: args.get("steel_fy_mpa").and_then(Value::as_f64).unwrap_or(345.0),
                unbraced_chord_len_m: args.get("unbraced_chord_len_m").and_then(Value::as_f64).unwrap_or(6.0),
                chord_radius_gyration_mm: args.get("chord_radius_gyration_mm").and_then(Value::as_f64).unwrap_or(120.0),
                locked: args.get("locked").and_then(Value::as_bool).unwrap_or(false),
            };
            let mut item = build_arena_roof_item(0, &req)?;
            let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history poisoned".to_string()))?;
            let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog poisoned".to_string()))?;
            if cat.arena_roofs.len() >= MAX_ARENA_ROOFS {
                return Err((StatusCode::BAD_REQUEST, format!("arena_roofs cap ({MAX_ARENA_ROOFS}) reached")));
            }
            let id = cat
                .arena_roofs
                .iter()
                .map(|x| x.id)
                .max()
                .unwrap_or(0)
                .checked_add(1)
                .ok_or((StatusCode::INTERNAL_SERVER_ERROR, "arena_roof id overflow".to_string()))?;
            item.id = id;
            let before = cat.arena_roofs.clone();
            cat.arena_roofs.push(item.clone());
            let after = cat.arena_roofs.clone();
            hist.push_undo(StudioCommand::SetArenaRoofs { before, after });
            Ok(json!(item))
        }
        "delete" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "Editor role required to delete arena roof analysis".to_string()));
            }
            let id = args
                .get("id")
                .and_then(Value::as_u64)
                .and_then(|v| u32::try_from(v).ok())
                .ok_or((StatusCode::BAD_REQUEST, "valid u32 id is required for delete".to_string()))?;
            let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history poisoned".to_string()))?;
            let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog poisoned".to_string()))?;
            let pos =
                cat.arena_roofs.iter().position(|x| x.id == id).ok_or((StatusCode::NOT_FOUND, format!("arena roof {id} not found")))?;
            if cat.arena_roofs[pos].locked {
                return Err((StatusCode::CONFLICT, format!("arena roof {id} is locked")));
            }
            let before = cat.arena_roofs.clone();
            cat.arena_roofs.remove(pos);
            let after = cat.arena_roofs.clone();
            hist.push_undo(StudioCommand::SetArenaRoofs { before, after });
            Ok(json!({ "deleted_id": id }))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{other}' (expected list, create, delete)"))),
    }
}

pub fn mcp_manage_venue_broadcast_acoustics(
    state: &StudioState,
    _actor: &str,
    role: Role,
    args: Value,
) -> Result<Value, (StatusCode, String)> {
    let action = args.get("action").and_then(Value::as_str).unwrap_or("list");
    match action {
        "list" => {
            let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog poisoned".to_string()))?;
            Ok(json!({ "venue_broadcast_acoustics": cat.venue_broadcast_acoustics }))
        }
        "create" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "Editor role required to create broadcast acoustics analysis".to_string()));
            }
            let req = CreateVenueBroadcastAcousticsRequest {
                name: args.get("name").and_then(Value::as_str).unwrap_or("").to_string(),
                lighting_class: args.get("lighting_class").and_then(Value::as_str).unwrap_or("broadcast_4k_uhd").to_string(),
                venue_environment: args.get("venue_environment").and_then(Value::as_str).unwrap_or("outdoor").to_string(),
                field_area_m2: args.get("field_area_m2").and_then(Value::as_f64).unwrap_or(7140.0),
                maintained_eh_lux: args.get("maintained_eh_lux").and_then(Value::as_f64).unwrap_or(2200.0),
                maintained_ev_lux: args.get("maintained_ev_lux").and_then(Value::as_f64).unwrap_or(1600.0),
                uniformity_u1: args.get("uniformity_u1").and_then(Value::as_f64).unwrap_or(0.78),
                glare_rating_gr: args.get("glare_rating_gr").and_then(Value::as_f64).unwrap_or(44.0),
                cri: args.get("cri").and_then(Value::as_f64).unwrap_or(92.0),
                luminaire_lumens: args.get("luminaire_lumens").and_then(Value::as_f64).unwrap_or(180_000.0),
                luminaire_watts: args.get("luminaire_watts").and_then(Value::as_f64).unwrap_or(1500.0),
                utilization_cu: args.get("utilization_cu").and_then(Value::as_f64).unwrap_or(0.68),
                maintenance_mf: args.get("maintenance_mf").and_then(Value::as_f64).unwrap_or(0.85),
                venue_volume_m3: args.get("venue_volume_m3").and_then(Value::as_f64).unwrap_or(180_000.0),
                surface_area_m2: args.get("surface_area_m2").and_then(Value::as_f64).unwrap_or(42_000.0),
                mean_absorption_alpha: args.get("mean_absorption_alpha").and_then(Value::as_f64).unwrap_or(0.38),
                pa_snr_db: args.get("pa_snr_db").and_then(Value::as_f64).unwrap_or(18.0),
                locked: args.get("locked").and_then(Value::as_bool).unwrap_or(false),
            };
            let mut item = build_venue_broadcast_acoustics_item(0, &req)?;
            let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history poisoned".to_string()))?;
            let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog poisoned".to_string()))?;
            if cat.venue_broadcast_acoustics.len() >= MAX_VENUE_BROADCAST_ACOUSTICS {
                return Err((StatusCode::BAD_REQUEST, format!("venue_broadcast_acoustics cap ({MAX_VENUE_BROADCAST_ACOUSTICS}) reached")));
            }
            let id = cat
                .venue_broadcast_acoustics
                .iter()
                .map(|x| x.id)
                .max()
                .unwrap_or(0)
                .checked_add(1)
                .ok_or((StatusCode::INTERNAL_SERVER_ERROR, "venue_broadcast_acoustics id overflow".to_string()))?;
            item.id = id;
            let before = cat.venue_broadcast_acoustics.clone();
            cat.venue_broadcast_acoustics.push(item.clone());
            let after = cat.venue_broadcast_acoustics.clone();
            hist.push_undo(StudioCommand::SetVenueBroadcastAcoustics { before, after });
            Ok(json!(item))
        }
        "delete" => {
            if !role.can_edit() {
                return Err((StatusCode::FORBIDDEN, "Editor role required to delete broadcast acoustics analysis".to_string()));
            }
            let id = args
                .get("id")
                .and_then(Value::as_u64)
                .and_then(|v| u32::try_from(v).ok())
                .ok_or((StatusCode::BAD_REQUEST, "valid u32 id is required for delete".to_string()))?;
            let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history poisoned".to_string()))?;
            let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog poisoned".to_string()))?;
            let pos = cat
                .venue_broadcast_acoustics
                .iter()
                .position(|x| x.id == id)
                .ok_or((StatusCode::NOT_FOUND, format!("venue broadcast acoustics {id} not found")))?;
            if cat.venue_broadcast_acoustics[pos].locked {
                return Err((StatusCode::CONFLICT, format!("venue broadcast acoustics {id} is locked")));
            }
            let before = cat.venue_broadcast_acoustics.clone();
            cat.venue_broadcast_acoustics.remove(pos);
            let after = cat.venue_broadcast_acoustics.clone();
            hist.push_undo(StudioCommand::SetVenueBroadcastAcoustics { before, after });
            Ok(json!({ "deleted_id": id }))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{other}' (expected list, create, delete)"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phase90_check_finite_range_and_validate_text_reject_edge_cases() {
        assert!(check_finite_range(f64::NAN, 0.0, 10.0, "x").is_err());
        assert!(check_finite_range(f64::INFINITY, 0.0, 10.0, "x").is_err());
        assert!(check_finite_range(f64::NEG_INFINITY, 0.0, 10.0, "x").is_err());
        assert!(check_finite_range(-0.01, 0.0, 10.0, "x").is_err());
        assert!(check_finite_range(10.01, 0.0, 10.0, "x").is_err());
        assert_eq!(check_finite_range(5.0, 0.0, 10.0, "x").ok(), Some(5.0));

        assert!(validate_text("", "name").is_err());
        assert!(validate_text("   ", "name").is_err());
        assert!(validate_text(&"a".repeat(129), "name").is_err());
        assert!(validate_text("bad\x07bell", "name").is_err());
        assert_eq!(validate_text("  Valid Venue  ", "name").ok(), Some("Valid Venue".to_string()));
    }
}
