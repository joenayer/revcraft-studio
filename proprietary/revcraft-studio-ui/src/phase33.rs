//! Phase 33 — Point Cloud Scan-to-BIM, Room Acoustics RT60/STI, BS 8666:2020 Rebar BBS & SAF v2.1.0 XLSX Export:
//! 1. Point Cloud Scan-to-BIM RANSAC & USIBD LOA 10-50 Audit (`POST /api/studio/pointcloud/analyze`)
//! 2. Room Acoustics RT60 (Sabine & Eyring-Norris) + ISO 3382 / ANSI S12.60 / IEC 60268-16 STI (`POST /api/studio/acoustics/rt60`)
//! 3. BS 8666:2020 Bar Bending Schedule (BBS) & Mandrel/Mass Steel Takeoff (`POST /api/studio/structural/bbs`)
//! 4. SAF v2.1.0 Structural Analytical Format 8-Sheet `.xlsx` Export (`POST /api/studio/structural/saf-export`)

use std::collections::HashSet;
use std::fmt::Write as _;

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use revcraft_cloud_workshare::Role;
use revcraft_engineering::bim::bbs::{BbsSchedule, RoundingMode, bbs_to_csv, bbs_to_markdown, generate_bbs_for_model};
use revcraft_engineering::bridge::rvt_writer_to_bim_model;
use revcraft_engineering::pointcloud::{
    RansacOptions, ScanToBimReport, analyze_point_cloud, parse_ascii_xyz_pts, parse_las, scan_report_to_markdown,
};
use revcraft_engineering::saf::{SafModel, extract_saf_model, saf_to_markdown};
use revcraft_engineering::saf_xlsx::export_saf_xlsx;
use serde::{Deserialize, Serialize};

use crate::{StudioState, require_studio_role};

const MAX_POINTCLOUD_PAYLOAD_BYTES: usize = 2 * 1024 * 1024;
const MAX_ACOUSTIC_ROOMS: usize = 128;
const MAX_ACOUSTIC_SURFACES_PER_ROOM: usize = 64;
const MAX_ELEMENT_ID_FILTER: usize = 2_000;

/// Six standard building-acoustics octave band center frequencies (Hz).
const OCTAVE_BANDS_HZ: [u32; 6] = [125, 250, 500, 1000, 2000, 4000];
/// ISO 9613-1 air absorption `4*m(f)` at 20 °C, 50% RH (m^-1).
const AIR_ABSORPTION_4M: [f64; 6] = [0.0, 0.0, 0.0, 0.003, 0.010, 0.028];
/// IEC 60268-16 14 standard modulation frequencies (Hz).
const STI_MOD_FREQS_HZ: [f64; 14] = [0.63, 0.80, 1.0, 1.25, 1.6, 2.0, 2.5, 3.15, 4.0, 5.0, 6.3, 8.0, 10.0, 12.5];

fn check_finite_range(field: &str, v: f64, min: f64, max: f64) -> Result<f64, (StatusCode, String)> {
    if !v.is_finite() || !(min..=max).contains(&v) {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must be finite in [{min}, {max}]")));
    }
    Ok(v)
}

fn check_finite_gt(field: &str, v: f64, min_exclusive: f64, max: f64) -> Result<f64, (StatusCode, String)> {
    if !v.is_finite() || !(v > min_exclusive && v <= max) {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must be finite in ({min_exclusive}, {max}]")));
    }
    Ok(v)
}

fn default_true() -> bool {
    true
}

/// Clean-room RFC 4648 standard Base64 encoder (zero external crate dependency).
fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 { u32::from(chunk[1]) } else { 0 };
        let b2 = if chunk.len() > 2 { u32::from(chunk[2]) } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((n >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(n & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

/// Clean-room RFC 4648 standard Base64 decoder with strict canonical validation and byte cap.
fn base64_decode(input: &str, max_decoded_bytes: usize) -> Result<Vec<u8>, (StatusCode, String)> {
    // Reject absurdly large raw strings (e.g. whitespace-stuffed payloads) before allocating.
    let max_raw_bytes = max_decoded_bytes.saturating_mul(2).saturating_add(4096);
    if input.len() > max_raw_bytes {
        return Err((StatusCode::BAD_REQUEST, format!("las_base64 exceeds maximum encoded size ({max_raw_bytes} bytes)")));
    }
    let cleaned: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if cleaned.is_empty() || !cleaned.len().is_multiple_of(4) {
        return Err((StatusCode::BAD_REQUEST, "las_base64 must be non-empty valid Base64 (length multiple of 4)".to_string()));
    }
    let estimated = (cleaned.len() / 4) * 3;
    if estimated > max_decoded_bytes + 3 {
        return Err((StatusCode::BAD_REQUEST, format!("las_base64 exceeds maximum decoded size ({max_decoded_bytes} bytes)")));
    }
    let mut out = Vec::with_capacity(estimated);
    let val = |b: u8| -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    };
    let num_chunks = cleaned.len() / 4;
    for (idx, chunk) in cleaned.as_chunks::<4>().0.iter().enumerate() {
        let is_last = idx + 1 == num_chunks;
        let a = val(chunk[0]).ok_or_else(|| (StatusCode::BAD_REQUEST, "invalid Base64 character in las_base64".to_string()))?;
        let b = val(chunk[1]).ok_or_else(|| (StatusCode::BAD_REQUEST, "invalid Base64 character in las_base64".to_string()))?;
        let pad2 = chunk[2] == b'=';
        let pad3 = chunk[3] == b'=';
        if (pad2 || pad3) && !is_last {
            return Err((StatusCode::BAD_REQUEST, "unexpected Base64 padding before end of las_base64".to_string()));
        }
        if pad2 && !pad3 {
            return Err((StatusCode::BAD_REQUEST, "malformed Base64 padding in las_base64".to_string()));
        }
        let c = if pad2 {
            if (b & 0x0F) != 0 {
                return Err((StatusCode::BAD_REQUEST, "non-canonical trailing bits in Base64 padding".to_string()));
            }
            0
        } else {
            val(chunk[2]).ok_or_else(|| (StatusCode::BAD_REQUEST, "invalid Base64 character in las_base64".to_string()))?
        };
        let d = if pad3 {
            if !pad2 && (c & 0x03) != 0 {
                return Err((StatusCode::BAD_REQUEST, "non-canonical trailing bits in Base64 padding".to_string()));
            }
            0
        } else {
            val(chunk[3]).ok_or_else(|| (StatusCode::BAD_REQUEST, "invalid Base64 character in las_base64".to_string()))?
        };
        let n = (u32::from(a) << 18) | (u32::from(b) << 12) | (u32::from(c) << 6) | u32::from(d);
        out.push(((n >> 16) & 0xFF) as u8);
        if !pad2 {
            out.push(((n >> 8) & 0xFF) as u8);
        }
        if !pad3 {
            out.push((n & 0xFF) as u8);
        }
        if out.len() > max_decoded_bytes {
            return Err((StatusCode::BAD_REQUEST, format!("las_base64 exceeds maximum decoded size ({max_decoded_bytes} bytes)")));
        }
    }
    Ok(out)
}

// =========================================================================
// 1. Point Cloud Scan-to-BIM RANSAC & USIBD LOA 10-50 Audit API
// =========================================================================

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PointCloudAnalyzeRequest {
    /// Optional explicit format: `"ascii"`/`"xyz"`/`"pts"` or `"las_base64"`.
    #[serde(default)]
    pub format: Option<String>,
    /// ASCII `.xyz` / `.pts` point cloud text (one `x y z [intensity [class]]` per line).
    #[serde(default)]
    pub ascii_xyz: Option<String>,
    /// Base64-encoded ASPRS LAS 1.2-1.4 binary buffer.
    #[serde(default)]
    pub las_base64: Option<String>,
    /// Deterministic SplitMix64 RANSAC RNG seed.
    #[serde(default)]
    pub seed: Option<u64>,
    /// Voxel-grid downsampling cell size in meters (`(0.001, 5.0]`, default `0.10`).
    #[serde(default)]
    pub voxel_size_m: Option<f64>,
    /// RANSAC plane inlier distance threshold in meters (`(0.0005, 1.0]`, default `0.015`).
    #[serde(default)]
    pub dist_threshold_m: Option<f64>,
    /// RANSAC sampling iterations per extracted plane (`[1, 2000]`, default `128`).
    #[serde(default)]
    pub iterations: Option<usize>,
    /// Minimum inlier count to accept a fitted plane (`[3, 100000]`, default `50`).
    #[serde(default)]
    pub min_inliers: Option<usize>,
    /// Maximum planes to extract (`[1, 64]`, default `16`).
    #[serde(default)]
    pub max_planes: Option<usize>,
    /// USIBD LOA deviation audit tolerance in mm (`(0.1, 500.0]`, default `15.0`).
    #[serde(default)]
    pub tolerance_mm: Option<f64>,
    /// Include formatted Markdown Scan-to-BIM report.
    #[serde(default)]
    pub include_markdown: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioPointCloudAnalyzeResponse {
    pub format: String,
    pub report: ScanToBimReport,
    pub markdown: Option<String>,
}

pub(crate) fn analyze_studio_pointcloud_inner(
    req: PointCloudAnalyzeRequest,
) -> Result<StudioPointCloudAnalyzeResponse, (StatusCode, String)> {
    let has_ascii = req.ascii_xyz.is_some();
    let has_las = req.las_base64.is_some();
    if !has_ascii && !has_las {
        return Err((StatusCode::BAD_REQUEST, "must provide exactly one of ascii_xyz or las_base64".to_string()));
    }
    if has_ascii && has_las {
        return Err((StatusCode::BAD_REQUEST, "cannot provide both ascii_xyz and las_base64 in the same request".to_string()));
    }

    let format_norm = match req.format.as_deref() {
        Some(f) => {
            let low = f.trim().to_ascii_lowercase();
            match low.as_str() {
                "ascii" | "xyz" | "pts" | "ascii_xyz" => {
                    if !has_ascii {
                        return Err((StatusCode::BAD_REQUEST, format!("format='{f}' requires ascii_xyz payload")));
                    }
                    "ascii_xyz".to_string()
                }
                "las" | "las_base64" => {
                    if !has_las {
                        return Err((StatusCode::BAD_REQUEST, format!("format='{f}' requires las_base64 payload")));
                    }
                    "las_base64".to_string()
                }
                _ => {
                    return Err((StatusCode::BAD_REQUEST, format!("unsupported format '{f}' (expected 'ascii_xyz' or 'las_base64')")));
                }
            }
        }
        None => {
            if has_ascii {
                "ascii_xyz".to_string()
            } else {
                "las_base64".to_string()
            }
        }
    };

    let defaults = RansacOptions::default();
    let voxel_size_m = check_finite_gt("voxel_size_m", req.voxel_size_m.unwrap_or(defaults.voxel_size_m), 0.001, 5.0)?;
    let dist_threshold_m = check_finite_gt("dist_threshold_m", req.dist_threshold_m.unwrap_or(defaults.dist_threshold_m), 0.0005, 1.0)?;
    let iterations = req.iterations.unwrap_or(defaults.iterations);
    if !(1..=2_000).contains(&iterations) {
        return Err((StatusCode::BAD_REQUEST, "iterations must be in [1, 2000]".to_string()));
    }
    let min_inliers = req.min_inliers.unwrap_or(defaults.min_inliers);
    if !(3..=100_000).contains(&min_inliers) {
        return Err((StatusCode::BAD_REQUEST, "min_inliers must be in [3, 100000]".to_string()));
    }
    let max_planes = req.max_planes.unwrap_or(defaults.max_planes);
    if !(1..=64).contains(&max_planes) {
        return Err((StatusCode::BAD_REQUEST, "max_planes must be in [1, 64]".to_string()));
    }
    let tolerance_mm = check_finite_gt("tolerance_mm", req.tolerance_mm.unwrap_or(defaults.tolerance_mm), 0.1, 500.0)?;

    let opts = RansacOptions {
        seed: req.seed.unwrap_or(defaults.seed),
        voxel_size_m,
        dist_threshold_m,
        iterations,
        min_inliers,
        max_planes,
        tolerance_mm,
    };

    let cloud = if let Some(ascii) = req.ascii_xyz {
        if ascii.len() > MAX_POINTCLOUD_PAYLOAD_BYTES {
            return Err((
                StatusCode::BAD_REQUEST,
                format!("ascii_xyz exceeds maximum payload size ({MAX_POINTCLOUD_PAYLOAD_BYTES} bytes)"),
            ));
        }
        if ascii.trim().is_empty() {
            return Err((StatusCode::BAD_REQUEST, "ascii_xyz cannot be empty".to_string()));
        }
        parse_ascii_xyz_pts(&ascii).map_err(|e| (StatusCode::BAD_REQUEST, format!("ASCII point cloud parse error: {e}")))?
    } else {
        let b64 = req.las_base64.unwrap_or_default();
        let bytes = base64_decode(&b64, MAX_POINTCLOUD_PAYLOAD_BYTES)?;
        parse_las(&bytes).map_err(|e| (StatusCode::BAD_REQUEST, format!("LAS binary parse error: {e}")))?
    };

    let report =
        analyze_point_cloud(&cloud, &opts).map_err(|e| (StatusCode::BAD_REQUEST, format!("point cloud RANSAC analysis error: {e}")))?;
    let markdown = req.include_markdown.then(|| scan_report_to_markdown(&report));
    Ok(StudioPointCloudAnalyzeResponse { format: format_norm, report, markdown })
}

pub(crate) async fn post_studio_pointcloud_analyze(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<PointCloudAnalyzeRequest>,
) -> Response {
    if let Err((st, msg)) = require_studio_role(&state, &headers, Role::Viewer) {
        return (st, msg).into_response();
    }
    match tokio::task::spawn_blocking(move || analyze_studio_pointcloud_inner(req)).await {
        Ok(Ok(resp)) => (StatusCode::OK, Json(resp)).into_response(),
        Ok(Err((st, msg))) => (st, msg).into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "point cloud analysis task panicked".to_string()).into_response(),
    }
}

// =========================================================================
// 2. Room Acoustics RT60 (Sabine & Eyring-Norris) + STI API
// =========================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AcousticSurfaceInput {
    pub name: String,
    pub area_m2: f64,
    /// Named material preset (`concrete`, `gypsum`, `glass`, `acoustic_tile`, `carpet`, `wood`, `acoustic_panel`).
    #[serde(default)]
    pub material: Option<String>,
    /// Explicit 6-band octave absorption coefficients `[125, 250, 500, 1000, 2000, 4000 Hz]` in `[0.0, 0.99]`.
    #[serde(default)]
    pub alpha_bands: Option<[f64; 6]>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CustomAcousticRoomInput {
    pub name: String,
    pub volume_m3: f64,
    pub surfaces: Vec<AcousticSurfaceInput>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoomAcousticsRequest {
    /// `"model"` (default when `rooms` is omitted) analyzes Studio model rooms; `"custom"` analyzes caller-supplied `rooms`.
    #[serde(default)]
    pub mode: Option<String>,
    /// Occupancy target standard: `"classroom"` (default), `"conference"`, `"open_office"`, `"auditorium"`, or `"studio"`.
    #[serde(default)]
    pub use_type: Option<String>,
    /// Ambient background noise level in dBA (`[15.0, 90.0]`, default `35.0`).
    #[serde(default)]
    pub background_noise_dba: Option<f64>,
    /// Nominal speech source level at listener in dBA (`[40.0, 100.0]`, default `65.0`).
    #[serde(default)]
    pub speech_level_dba: Option<f64>,
    /// Default ceiling finish preset for model-derived rooms (`"acoustic_tile"`).
    #[serde(default)]
    pub ceiling_material: Option<String>,
    /// Default wall finish preset for model-derived rooms (`"gypsum"`).
    #[serde(default)]
    pub wall_material: Option<String>,
    /// Default floor finish preset for model-derived rooms (`"carpet"`).
    #[serde(default)]
    pub floor_material: Option<String>,
    /// Custom rooms for `"custom"` mode.
    #[serde(default)]
    pub rooms: Option<Vec<CustomAcousticRoomInput>>,
    /// When `mode == "model"` and the Studio model has no explicit Room polygons yet,
    /// opt in (`true`) to evaluate a synthetic 64 m2 x 3.2 m baseline enclosure instead of returning an empty room list.
    #[serde(default)]
    pub allow_baseline_fallback: bool,
    /// Include formatted Markdown acoustics engineering report.
    #[serde(default)]
    pub include_markdown: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OctaveBandResult {
    pub freq_hz: u32,
    pub total_absorption_sabins: f64,
    pub mean_alpha: f64,
    pub sabine_rt60_s: f64,
    pub eyring_rt60_s: f64,
    pub recommended_rt60_s: f64,
    pub formula_used: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoomAcousticsResult {
    pub name: String,
    pub is_synthetic: bool,
    pub volume_m3: f64,
    pub total_surface_area_m2: f64,
    pub bands: Vec<OctaveBandResult>,
    pub rt60_mid_s: f64,
    pub schroeder_freq_hz: f64,
    pub snr_db: f64,
    pub sti: f64,
    pub intelligibility_rating: String,
    pub target_min_s: f64,
    pub target_max_s: f64,
    pub standard_ref: String,
    pub compliant: bool,
    pub recommendation: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioRoomAcousticsResponse {
    pub mode: String,
    pub use_type: String,
    pub rooms: Vec<RoomAcousticsResult>,
    pub compliant_count: usize,
    pub warnings: Vec<String>,
    pub markdown: Option<String>,
}

fn material_alpha_bands(name: &str) -> Result<[f64; 6], (StatusCode, String)> {
    match name.trim().to_ascii_lowercase().as_str() {
        "concrete" | "painted_concrete" => Ok([0.01, 0.01, 0.02, 0.02, 0.02, 0.03]),
        "gypsum" | "drywall" | "plasterboard" => Ok([0.29, 0.10, 0.05, 0.04, 0.07, 0.09]),
        "glass" | "glazing" => Ok([0.35, 0.25, 0.18, 0.12, 0.07, 0.04]),
        "acoustic_tile" | "act" | "mineral_fiber" => Ok([0.25, 0.45, 0.70, 0.85, 0.85, 0.80]),
        "carpet" => Ok([0.08, 0.24, 0.57, 0.69, 0.71, 0.73]),
        "wood" | "hardwood" => Ok([0.15, 0.11, 0.10, 0.07, 0.06, 0.07]),
        "acoustic_panel" | "mineral_wool" => Ok([0.15, 0.55, 0.85, 0.90, 0.90, 0.85]),
        other => Err((
            StatusCode::BAD_REQUEST,
            format!(
                "unsupported acoustic material '{other}' (expected concrete, gypsum, glass, acoustic_tile, carpet, wood, or acoustic_panel)"
            ),
        )),
    }
}

fn target_window_for_use(use_type: &str, volume_m3: f64) -> (f64, f64, &'static str) {
    match use_type {
        "classroom" | "conference" => {
            let max_t = if volume_m3 < 283.0 {
                0.60
            } else if volume_m3 <= 566.0 {
                0.70
            } else {
                0.80
            };
            (0.30, max_t, "ANSI/ASA S12.60")
        }
        "open_office" => (0.40, 0.60, "ISO 3382-3"),
        "auditorium" => (1.00, 1.50, "ISO 3382-1"),
        "studio" => (0.25, 0.50, "EBU Tech 3276"),
        _ => (0.30, 0.60, "ANSI/ASA S12.60"),
    }
}

/// Simplified single-band MTF Speech Transmission Index (STI) approximation based on
/// mid-frequency RT60 and broadband SNR at 20 C / 50% RH (full IEC 60268-16 7-band weighting
/// and auditory masking are not modeled).
fn compute_sti(rt60_mid_s: f64, snr_db: f64) -> (f64, &'static str) {
    let snr_factor = 1.0 / (1.0 + 10.0_f64.powf(-snr_db / 10.0));
    let mut ti_sum = 0.0;
    for &f_mod in &STI_MOD_FREQS_HZ {
        let rev_term = (2.0 * std::f64::consts::PI * f_mod * rt60_mid_s / 13.8).powi(2);
        let m = (1.0 / (1.0 + rev_term).sqrt()) * snr_factor;
        let m_clamped = m.clamp(1e-6, 1.0 - 1e-6);
        let apparent_snr = (10.0 * (m_clamped / (1.0 - m_clamped)).log10()).clamp(-15.0, 15.0);
        let ti = (apparent_snr + 15.0) / 30.0;
        ti_sum += ti;
    }
    let sti = (ti_sum / STI_MOD_FREQS_HZ.len() as f64).clamp(0.0, 1.0);
    let rating = if sti >= 0.75 {
        "Excellent"
    } else if sti >= 0.60 {
        "Good"
    } else if sti >= 0.45 {
        "Fair"
    } else if sti >= 0.30 {
        "Poor"
    } else {
        "Bad"
    };
    (sti, rating)
}

fn evaluate_acoustic_room(
    name: String,
    is_synthetic: bool,
    volume_m3: f64,
    surfaces: &[(f64, [f64; 6])],
    use_type: &str,
    snr_db: f64,
) -> RoomAcousticsResult {
    let total_surface_area_m2: f64 = surfaces.iter().map(|(a, _)| *a).sum();
    let mut bands = Vec::with_capacity(6);
    for (idx, &freq_hz) in OCTAVE_BANDS_HZ.iter().enumerate() {
        let total_absorption_sabins: f64 = surfaces.iter().map(|(area, alpha)| area * alpha[idx]).sum();
        let mean_alpha =
            if total_surface_area_m2 > 0.0 { (total_absorption_sabins / total_surface_area_m2).clamp(0.0, 0.999) } else { 0.0 };
        let air_term = AIR_ABSORPTION_4M[idx] * volume_m3;
        let sabine_denom = (total_absorption_sabins + air_term).max(1e-6);
        let sabine_rt60_s = 0.161 * volume_m3 / sabine_denom;
        let eyring_abs = -total_surface_area_m2 * (1.0 - mean_alpha).max(1e-6).ln();
        let eyring_denom = (eyring_abs + air_term).max(1e-6);
        let eyring_rt60_s = 0.161 * volume_m3 / eyring_denom;
        let (recommended_rt60_s, formula_used) =
            if mean_alpha >= 0.25 { (eyring_rt60_s, "Eyring-Norris".to_string()) } else { (sabine_rt60_s, "Sabine".to_string()) };
        bands.push(OctaveBandResult {
            freq_hz,
            total_absorption_sabins,
            mean_alpha,
            sabine_rt60_s,
            eyring_rt60_s,
            recommended_rt60_s,
            formula_used,
        });
    }

    // Mid-frequency RT60 = average of 500 Hz (index 2) and 1000 Hz (index 3)
    let rt60_mid_s = 0.5 * (bands[2].recommended_rt60_s + bands[3].recommended_rt60_s);
    let schroeder_freq_hz = 2000.0 * (rt60_mid_s / volume_m3.max(1e-6)).sqrt();
    let (sti, rating) = compute_sti(rt60_mid_s, snr_db);
    let (target_min_s, target_max_s, standard_ref) = target_window_for_use(use_type, volume_m3);
    let compliant = rt60_mid_s >= target_min_s && rt60_mid_s <= target_max_s;
    let recommendation = if compliant {
        format!("Meets {standard_ref} target ({target_min_s:.2}-{target_max_s:.2} s); STI {sti:.2} ({rating}).")
    } else if rt60_mid_s > target_max_s {
        let air_500 = AIR_ABSORPTION_4M[2] * volume_m3;
        let extra_sabins = ((0.161 * volume_m3 / target_max_s) - (bands[2].total_absorption_sabins + air_500)).max(0.0);
        format!(
            "Excessive reverberation ({rt60_mid_s:.2} s > {target_max_s:.2} s {standard_ref}): add ~{extra_sabins:.1} m2 Sabins of NRC >= 0.85 acoustic ceiling/wall panels."
        )
    } else {
        format!(
            "Over-damped enclosure ({rt60_mid_s:.2} s < {target_min_s:.2} s {standard_ref}): replace a portion of high-absorption panels with reflective wood/gypsum surfaces."
        )
    };

    RoomAcousticsResult {
        name,
        is_synthetic,
        volume_m3,
        total_surface_area_m2,
        bands,
        rt60_mid_s,
        schroeder_freq_hz,
        snr_db,
        sti,
        intelligibility_rating: rating.to_string(),
        target_min_s,
        target_max_s,
        standard_ref: standard_ref.to_string(),
        compliant,
        recommendation,
    }
}

fn escape_md_cell(s: &str) -> String {
    s.replace('|', "\\|").replace(['\r', '\n'], " ")
}

fn acoustics_to_markdown(resp: &StudioRoomAcousticsResponse) -> String {
    let mut md = String::new();
    let _ = writeln!(md, "# Room Acoustics RT60 & STI Report ({} — {})", resp.mode, resp.use_type);
    let _ = writeln!(md, "\nCompliant rooms: **{}/{}**\n", resp.compliant_count, resp.rooms.len());
    for w in &resp.warnings {
        let _ = writeln!(md, "> Warning: {}\n", w.replace(['\r', '\n'], " "));
    }
    let _ = writeln!(md, "| Room | Volume (m3) | RT60 Mid (s) | Target (s) | Schroeder (Hz) | STI | Rating | Status |");
    let _ = writeln!(md, "|------|-------------|--------------|------------|----------------|-----|--------|--------|");
    for r in &resp.rooms {
        let status = if r.compliant { "PASS" } else { "FAIL" };
        let _ = writeln!(
            md,
            "| {} | {:.1} | {:.2} | {:.2}-{:.2} ({}) | {:.0} | {:.2} | {} | {} |",
            escape_md_cell(&r.name),
            r.volume_m3,
            r.rt60_mid_s,
            r.target_min_s,
            r.target_max_s,
            r.standard_ref,
            r.schroeder_freq_hz,
            r.sti,
            r.intelligibility_rating,
            status
        );
    }
    md
}

pub(crate) fn analyze_studio_room_acoustics_inner(
    state: &StudioState,
    req: RoomAcousticsRequest,
) -> Result<StudioRoomAcousticsResponse, (StatusCode, String)> {
    let bg_dba = check_finite_range("background_noise_dba", req.background_noise_dba.unwrap_or(35.0), 15.0, 90.0)?;
    let speech_dba = check_finite_range("speech_level_dba", req.speech_level_dba.unwrap_or(65.0), 40.0, 100.0)?;
    let snr_db = speech_dba - bg_dba;

    let use_type = match req.use_type.as_deref().unwrap_or("classroom").trim().to_ascii_lowercase().as_str() {
        "classroom" => "classroom".to_string(),
        "conference" => "conference".to_string(),
        "open_office" => "open_office".to_string(),
        "auditorium" => "auditorium".to_string(),
        "studio" => "studio".to_string(),
        other => {
            return Err((
                StatusCode::BAD_REQUEST,
                format!("unsupported use_type '{other}' (expected classroom, conference, open_office, auditorium, or studio)"),
            ));
        }
    };

    let has_custom = req.rooms.is_some();
    let mode = match req.mode.as_deref() {
        Some(m) => {
            let low = m.trim().to_ascii_lowercase();
            match low.as_str() {
                "model" => {
                    if has_custom {
                        return Err((StatusCode::BAD_REQUEST, "mode='model' cannot be combined with custom rooms".to_string()));
                    }
                    "model".to_string()
                }
                "custom" => {
                    if !has_custom {
                        return Err((StatusCode::BAD_REQUEST, "mode='custom' requires rooms array".to_string()));
                    }
                    "custom".to_string()
                }
                _ => {
                    return Err((StatusCode::BAD_REQUEST, format!("unsupported mode '{m}' (expected 'model' or 'custom')")));
                }
            }
        }
        None => {
            if has_custom {
                "custom".to_string()
            } else {
                "model".to_string()
            }
        }
    };

    let mut results = Vec::new();
    let mut warnings = Vec::new();
    if mode == "custom" {
        let rooms = req.rooms.unwrap_or_default();
        if rooms.is_empty() || rooms.len() > MAX_ACOUSTIC_ROOMS {
            return Err((StatusCode::BAD_REQUEST, format!("rooms must contain 1..={MAX_ACOUSTIC_ROOMS} entries")));
        }
        for room in rooms {
            if room.name.trim().is_empty() {
                return Err((StatusCode::BAD_REQUEST, "room name cannot be empty".to_string()));
            }
            let vol = check_finite_gt("volume_m3", room.volume_m3, 0.0, 1_000_000.0)?;
            if room.surfaces.is_empty() || room.surfaces.len() > MAX_ACOUSTIC_SURFACES_PER_ROOM {
                return Err((
                    StatusCode::BAD_REQUEST,
                    format!("room '{}' must contain 1..={MAX_ACOUSTIC_SURFACES_PER_ROOM} surfaces", room.name),
                ));
            }
            let mut surf_vec = Vec::with_capacity(room.surfaces.len());
            for surf in room.surfaces {
                if surf.name.trim().is_empty() {
                    return Err((StatusCode::BAD_REQUEST, "surface name cannot be empty".to_string()));
                }
                let area = check_finite_gt("surface.area_m2", surf.area_m2, 0.0, 1_000_000.0)?;
                let alpha = match (surf.material.as_deref(), surf.alpha_bands) {
                    (Some(mat), None) => material_alpha_bands(mat)?,
                    (None, Some(bands)) => {
                        for (i, &a) in bands.iter().enumerate() {
                            check_finite_range(&format!("alpha_bands[{i}]"), a, 0.0, 0.99)?;
                        }
                        bands
                    }
                    (Some(_), Some(_)) => {
                        return Err((
                            StatusCode::BAD_REQUEST,
                            format!("surface '{}' cannot specify both material and alpha_bands", surf.name),
                        ));
                    }
                    (None, None) => {
                        return Err((
                            StatusCode::BAD_REQUEST,
                            format!("surface '{}' must specify either material or alpha_bands", surf.name),
                        ));
                    }
                };
                surf_vec.push((area, alpha));
            }
            results.push(evaluate_acoustic_room(room.name.trim().to_string(), false, vol, &surf_vec, &use_type, snr_db));
        }
    } else {
        let ceil_alpha = material_alpha_bands(req.ceiling_material.as_deref().unwrap_or("acoustic_tile"))?;
        let wall_alpha = material_alpha_bands(req.wall_material.as_deref().unwrap_or("gypsum"))?;
        let floor_alpha = material_alpha_bands(req.floor_material.as_deref().unwrap_or("carpet"))?;

        let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
        let bim = rvt_writer_to_bim_model(&w);
        drop(w);

        let mut model_rooms: Vec<_> = bim.rooms.values().collect();
        model_rooms.sort_by(|a, b| a.number.cmp(&b.number).then_with(|| a.name.cmp(&b.name)));
        for rm in model_rooms {
            let area = rm.area_m2();
            let perim = rm.perimeter_m();
            let height = rm.height_m;
            if !area.is_finite() || area <= 0.1 || !height.is_finite() || height <= 0.1 {
                continue;
            }
            let vol = area * height;
            let wall_area = (perim * height).max(0.1);
            let surfaces = [(area, ceil_alpha), (area, floor_alpha), (wall_area, wall_alpha)];
            let label = if rm.number.trim().is_empty() { rm.name.clone() } else { format!("{} ({})", rm.name, rm.number) };
            results.push(evaluate_acoustic_room(label, false, vol, &surfaces, &use_type, snr_db));
        }
        if results.is_empty() {
            if req.allow_baseline_fallback {
                let fallback_area = 64.0_f64;
                let fallback_h = 3.2_f64;
                let fallback_wall = 4.0 * fallback_area.sqrt() * fallback_h;
                let surfaces = [(fallback_area, ceil_alpha), (fallback_area, floor_alpha), (fallback_wall, wall_alpha)];
                results.push(evaluate_acoustic_room(
                    "Studio Baseline Enclosure".to_string(),
                    true,
                    fallback_area * fallback_h,
                    &surfaces,
                    &use_type,
                    snr_db,
                ));
                warnings.push(
                    "No Room polygons found in the live Studio model; evaluated synthetic 64 m2 x 3.2 m baseline enclosure (allow_baseline_fallback=true)."
                        .to_string(),
                );
            } else {
                warnings.push(
                    "No Room polygons found in the live Studio model; add rooms to the model or pass allow_baseline_fallback=true to evaluate a synthetic baseline enclosure."
                        .to_string(),
                );
            }
        }
    }

    let compliant_count = results.iter().filter(|r| r.compliant).count();
    let mut resp = StudioRoomAcousticsResponse { mode, use_type, rooms: results, compliant_count, warnings, markdown: None };
    if req.include_markdown {
        resp.markdown = Some(acoustics_to_markdown(&resp));
    }
    Ok(resp)
}

pub(crate) async fn post_studio_room_acoustics(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<RoomAcousticsRequest>,
) -> Response {
    if let Err((st, msg)) = require_studio_role(&state, &headers, Role::Viewer) {
        return (st, msg).into_response();
    }
    match tokio::task::spawn_blocking(move || analyze_studio_room_acoustics_inner(&state, req)).await {
        Ok(Ok(resp)) => (StatusCode::OK, Json(resp)).into_response(),
        Ok(Err((st, msg))) => (st, msg).into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "room acoustics solver task panicked".to_string()).into_response(),
    }
}

// =========================================================================
// 3. BS 8666:2020 Bar Bending Schedule (BBS) & Steel Mass Takeoff API
// =========================================================================

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RebarBbsRequest {
    /// Cut-length 25 mm rounding mode: `"ceil25"` (default) or `"nearest25"` (`"nearest"`).
    #[serde(default)]
    pub rounding_mode: Option<String>,
    /// Enforce strict BS 8666:2020 Table 3 shape codes (default `true`).
    #[serde(default = "default_true")]
    pub strict_bs8666: bool,
    /// Optional subset of Studio element IDs to include in the rebar schedule (`1..=2000`).
    #[serde(default)]
    pub element_ids: Option<Vec<u32>>,
    /// Include CSV schedule export text.
    #[serde(default)]
    pub include_csv: bool,
    /// Include Markdown schedule report text.
    #[serde(default)]
    pub include_markdown: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioRebarBbsResponse {
    pub rounding_mode: String,
    pub strict_bs8666: bool,
    pub row_count: usize,
    pub total_mass_kg: f64,
    pub schedule: BbsSchedule,
    pub csv: Option<String>,
    pub markdown: Option<String>,
}

pub(crate) fn generate_studio_rebar_bbs_inner(
    state: &StudioState,
    req: RebarBbsRequest,
) -> Result<StudioRebarBbsResponse, (StatusCode, String)> {
    let (rounding, rounding_label) = match req.rounding_mode.as_deref().unwrap_or("ceil25").trim().to_ascii_lowercase().as_str() {
        "ceil" | "ceil25" => (RoundingMode::Ceil25, "ceil25".to_string()),
        "nearest" | "nearest25" => (RoundingMode::Nearest25, "nearest25".to_string()),
        other => {
            return Err((StatusCode::BAD_REQUEST, format!("unsupported rounding_mode '{other}' (expected 'ceil25' or 'nearest25')")));
        }
    };

    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let id_filter: Option<HashSet<u64>> = if let Some(ref ids) = req.element_ids {
        if ids.is_empty() || ids.len() > MAX_ELEMENT_ID_FILTER {
            return Err((StatusCode::BAD_REQUEST, format!("element_ids must contain between 1 and {MAX_ELEMENT_ID_FILTER} IDs")));
        }
        let existing: HashSet<u32> = w.elements.iter().map(|e| e.id).collect();
        for &id in ids {
            if !existing.contains(&id) {
                return Err((StatusCode::NOT_FOUND, format!("element_id {id} not found")));
            }
        }
        Some(ids.iter().map(|&id| u64::from(id)).collect())
    } else {
        None
    };
    let mut bim = rvt_writer_to_bim_model(&w);
    drop(w);

    if let Some(ref keep) = id_filter {
        bim.columns.retain(|_, c| keep.contains(&c.id));
        bim.beams.retain(|_, b| keep.contains(&b.id));
        bim.foundations.retain(|_, f| keep.contains(&f.id));
    }

    let schedule = generate_bbs_for_model(&bim, rounding, req.strict_bs8666);
    let row_count = schedule.rows.len();
    let total_mass_kg = schedule.grand_total_mass_kg;
    let csv = req.include_csv.then(|| bbs_to_csv(&schedule));
    let markdown = req.include_markdown.then(|| bbs_to_markdown(&schedule));

    Ok(StudioRebarBbsResponse {
        rounding_mode: rounding_label,
        strict_bs8666: req.strict_bs8666,
        row_count,
        total_mass_kg,
        schedule,
        csv,
        markdown,
    })
}

pub(crate) async fn post_studio_rebar_bbs(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<RebarBbsRequest>,
) -> Response {
    if let Err((st, msg)) = require_studio_role(&state, &headers, Role::Viewer) {
        return (st, msg).into_response();
    }
    match tokio::task::spawn_blocking(move || generate_studio_rebar_bbs_inner(&state, req)).await {
        Ok(Ok(resp)) => (StatusCode::OK, Json(resp)).into_response(),
        Ok(Err((st, msg))) => (st, msg).into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "BS 8666 rebar BBS task panicked".to_string()).into_response(),
    }
}

// =========================================================================
// 4. SAF v2.1.0 Structural Analytical Format 8-Sheet .xlsx Export API
// =========================================================================

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SafExportRequest {
    /// Analytical node snap tolerance in meters (`[0.01, 2.0]`, default `0.25`).
    #[serde(default)]
    pub saf_snap_tol_m: Option<f64>,
    /// Base support condition: `"Rigid"` (default), `"Pinned"`, or `"Hinged"`.
    #[serde(default)]
    pub saf_support_type: Option<String>,
    /// Optional subset of Studio element IDs to include in SAF extraction (`1..=2000`).
    #[serde(default)]
    pub element_ids: Option<Vec<u32>>,
    /// Include floor/slab and structural-wall surface members (default `true`).
    #[serde(default = "default_true")]
    pub include_surface_members: bool,
    /// Include Base64-encoded 8-sheet `.xlsx` workbook payload (default `true`).
    #[serde(default = "default_true")]
    pub include_xlsx_base64: bool,
    /// Include formatted Markdown SAF analytical summary.
    #[serde(default)]
    pub include_markdown: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioSafExportResponse {
    pub schema_version: String,
    pub sheet_count: usize,
    pub node_count: usize,
    pub curve_member_count: usize,
    pub surface_member_count: usize,
    pub support_count: usize,
    pub xlsx_byte_len: usize,
    pub xlsx_base64: Option<String>,
    pub saf: SafModel,
    pub markdown: Option<String>,
}

pub(crate) fn export_studio_saf_xlsx_inner(
    state: &StudioState,
    req: SafExportRequest,
) -> Result<StudioSafExportResponse, (StatusCode, String)> {
    let snap_tol = check_finite_range("saf_snap_tol_m", req.saf_snap_tol_m.unwrap_or(0.25), 0.01, 2.0)?;
    let support_type = match req.saf_support_type.as_deref().unwrap_or("Rigid").trim() {
        "Rigid" | "rigid" => "Rigid",
        "Pinned" | "pinned" => "Pinned",
        "Hinged" | "hinged" => "Hinged",
        other => {
            return Err((StatusCode::BAD_REQUEST, format!("unsupported saf_support_type '{other}' (expected Rigid, Pinned, or Hinged)")));
        }
    };

    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let id_filter: Option<HashSet<u64>> = if let Some(ref ids) = req.element_ids {
        if ids.is_empty() || ids.len() > MAX_ELEMENT_ID_FILTER {
            return Err((StatusCode::BAD_REQUEST, format!("element_ids must contain between 1 and {MAX_ELEMENT_ID_FILTER} IDs")));
        }
        let existing: HashSet<u32> = w.elements.iter().map(|e| e.id).collect();
        for &id in ids {
            if !existing.contains(&id) {
                return Err((StatusCode::NOT_FOUND, format!("element_id {id} not found")));
            }
        }
        Some(ids.iter().map(|&id| u64::from(id)).collect())
    } else {
        None
    };
    let mut bim = rvt_writer_to_bim_model(&w);
    drop(w);

    if let Some(ref keep) = id_filter {
        bim.columns.retain(|_, c| keep.contains(&c.id));
        bim.beams.retain(|_, b| keep.contains(&b.id));
        bim.foundations.retain(|_, f| keep.contains(&f.id));
        bim.floors.retain(|_, fl| keep.contains(&fl.id));
        bim.walls.retain(|_, wl| keep.contains(&wl.id));
    }
    if !req.include_surface_members {
        bim.floors.clear();
        for wall in bim.walls.values_mut() {
            wall.structural = false;
        }
    }

    let saf = extract_saf_model(&bim, snap_tol, support_type);
    let xlsx_bytes = export_saf_xlsx(&saf);
    let xlsx_byte_len = xlsx_bytes.len();
    let xlsx_base64 = req.include_xlsx_base64.then(|| base64_encode(&xlsx_bytes));
    let markdown = req.include_markdown.then(|| saf_to_markdown(&saf));

    Ok(StudioSafExportResponse {
        schema_version: saf.schema_version.clone(),
        sheet_count: 8,
        node_count: saf.point_connections.len(),
        curve_member_count: saf.curve_members.len(),
        surface_member_count: saf.surface_members.len(),
        support_count: saf.point_supports.len(),
        xlsx_byte_len,
        xlsx_base64,
        saf,
        markdown,
    })
}

pub(crate) async fn post_studio_saf_export(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<SafExportRequest>,
) -> Response {
    if let Err((st, msg)) = require_studio_role(&state, &headers, Role::Viewer) {
        return (st, msg).into_response();
    }
    match tokio::task::spawn_blocking(move || export_studio_saf_xlsx_inner(&state, req)).await {
        Ok(Ok(resp)) => (StatusCode::OK, Json(resp)).into_response(),
        Ok(Err((st, msg))) => (st, msg).into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "SAF v2.1.0 XLSX export task panicked".to_string()).into_response(),
    }
}
