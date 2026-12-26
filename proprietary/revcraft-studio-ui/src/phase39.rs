//! Phase 39 — Deterministic Voxel Point-Cloud Downsampler, EN ISO 52016 Monthly Building Energy
//! Simulator, ASHRAE Huebscher Rectangular-to-Round Duct Equivalence Calculator, and 3-Point
//! Circular Arc & Curved Wall Face Sampler (MCP Tools #113–#116):
//! 1. Voxel Point-Cloud Downsampler (`POST /api/studio/pointcloud/downsample`)
//! 2. EN ISO 52016 Monthly Energy Simulation (`POST /api/studio/energy/monthly-simulation`)
//! 3. ASHRAE Huebscher Duct Equivalence (`POST /api/studio/mep/duct-equivalence`)
//! 4. 3-Point Circular Arc & Wall Face Sampler (`POST /api/studio/geometry/arc-3pt`)

use std::collections::HashSet;

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use revcraft_cloud_workshare::Role;
use revcraft_engineering::bim::bem::{
    DEFAULT_CM_PER_M2_MEDIUM, EnvelopeComponent, MonthlyClimate, MonthlyEnergyResult, ThermalBridge, ThermalZoneInput, eval_month,
    nyc_zone4a_climate, time_constant_hours, transmission_h_tr, ventilation_h_ve,
};
use revcraft_engineering::bim::mep_network::huebscher_equiv_diameter;
use revcraft_engineering::geom::Vec2;
use revcraft_engineering::geom::curve::{WallCurve, resolve_arc_3pt};
use revcraft_engineering::pointcloud::{Point3d, parse_ascii_xyz_pts, voxel_downsample};
use serde::{Deserialize, Serialize};

use crate::{StudioState, require_studio_role};

const MAX_INPUT_POINTS: usize = 50_000;
const MAX_ASCII_XYZ_BYTES: usize = 384 * 1024;
const MAX_THERMAL_BRIDGES: usize = 128;
const MAX_DUCT_ITEMS: usize = 64;
const MAX_ID_LEN: usize = 64;
const KWH_M2_TO_KBTU_FT2: f64 = 0.316_998;

fn check_finite_range(name: &str, v: f64, lo: f64, hi: f64) -> Result<f64, (StatusCode, String)> {
    if !v.is_finite() || v < lo || v > hi {
        return Err((StatusCode::BAD_REQUEST, format!("{name} must be finite and within [{lo}, {hi}]")));
    }
    Ok(v)
}

fn validate_label(name: &str, raw: &str, max_len: usize) -> Result<String, (StatusCode, String)> {
    if raw.len() > max_len {
        return Err((StatusCode::BAD_REQUEST, format!("{name} exceeds maximum length of {max_len} bytes")));
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(|c| c.is_control()) {
        return Err((StatusCode::BAD_REQUEST, format!("{name} must be 1..={max_len} non-control characters")));
    }
    Ok(trimmed.to_string())
}

fn parse_json_body<T: serde::de::DeserializeOwned>(body: &[u8]) -> Result<T, (StatusCode, String)> {
    serde_json::from_slice(body).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid JSON request body: {e}")))
}

async fn run_viewer_blocking<Req, Resp, F>(state: StudioState, headers: HeaderMap, body: axum::body::Bytes, f: F) -> Response
where
    Req: serde::de::DeserializeOwned + Send + 'static,
    Resp: Serialize + Send + 'static,
    F: FnOnce(Req) -> Result<Resp, (StatusCode, String)> + Send + 'static,
{
    if let Err((st, msg)) = require_studio_role(&state, &headers, Role::Viewer) {
        return (st, Json(serde_json::json!({ "error": msg }))).into_response();
    }
    let req: Req = match parse_json_body(&body) {
        Ok(r) => r,
        Err((st, msg)) => return (st, Json(serde_json::json!({ "error": msg }))).into_response(),
    };
    match tokio::task::spawn_blocking(move || f(req)).await {
        Ok(Ok(res)) => (StatusCode::OK, Json(res)).into_response(),
        Ok(Err((st, msg))) => (st, Json(serde_json::json!({ "error": msg }))).into_response(),
        Err(e) => {
            (StatusCode::INTERNAL_SERVER_ERROR, Json(serde_json::json!({ "error": format!("worker panicked: {e}") }))).into_response()
        }
    }
}

// =============================================================================
// #113 — Deterministic Voxel Point-Cloud Downsampler
// =============================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DownsamplePointCloudRequest {
    pub voxel_size_m: f64,
    #[serde(default)]
    pub points: Option<Vec<[f64; 3]>>,
    #[serde(default)]
    pub ascii_xyz: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct DownsamplePointCloudResponse {
    pub source_format: String,
    pub voxel_size_m: f64,
    pub input_point_count: usize,
    pub output_point_count: usize,
    pub reduction_ratio: f64,
    pub bbox_min: [f64; 3],
    pub bbox_max: [f64; 3],
    pub points: Vec<[f64; 3]>,
}

pub(crate) fn downsample_studio_point_cloud_inner(
    req: DownsamplePointCloudRequest,
) -> Result<DownsamplePointCloudResponse, (StatusCode, String)> {
    let voxel_size_m = check_finite_range("voxel_size_m", req.voxel_size_m, 0.001, 100.0)?;
    let (source_format, raw_points): (String, Vec<Point3d>) = match (req.points, req.ascii_xyz) {
        (Some(_), Some(_)) => {
            return Err((StatusCode::BAD_REQUEST, "provide either 'points' or 'ascii_xyz', not both".to_string()));
        }
        (None, None) => {
            return Err((StatusCode::BAD_REQUEST, "must provide either 'points' or 'ascii_xyz'".to_string()));
        }
        (Some(pts), None) => {
            if pts.is_empty() {
                return Err((StatusCode::BAD_REQUEST, "points must contain at least 1 3D point".to_string()));
            }
            if pts.len() > MAX_INPUT_POINTS {
                return Err((StatusCode::BAD_REQUEST, format!("points exceeds maximum of {MAX_INPUT_POINTS}")));
            }
            let mut out = Vec::with_capacity(pts.len());
            for (idx, p) in pts.iter().enumerate() {
                let x = check_finite_range(&format!("points[{idx}][0]"), p[0], -1e6, 1e6)?;
                let y = check_finite_range(&format!("points[{idx}][1]"), p[1], -1e6, 1e6)?;
                let z = check_finite_range(&format!("points[{idx}][2]"), p[2], -1e6, 1e6)?;
                out.push(Point3d { x, y, z, intensity: 0, classification: 0 });
            }
            ("JSON Points".to_string(), out)
        }
        (None, Some(text)) => {
            if text.len() > MAX_ASCII_XYZ_BYTES {
                return Err((StatusCode::BAD_REQUEST, format!("ascii_xyz exceeds maximum of {MAX_ASCII_XYZ_BYTES} bytes")));
            }
            let mut data_lines = 0usize;
            for raw_line in text.lines() {
                let line = raw_line.trim();
                if line.is_empty() || line.starts_with('#') || line.starts_with("//") {
                    continue;
                }
                data_lines += 1;
                if data_lines > MAX_INPUT_POINTS + 1 {
                    return Err((StatusCode::BAD_REQUEST, format!("ascii_xyz point count exceeds maximum of {MAX_INPUT_POINTS}")));
                }
            }
            let cloud = parse_ascii_xyz_pts(&text).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid ASCII XYZ/PTS: {e}")))?;
            if cloud.points.is_empty() {
                return Err((StatusCode::BAD_REQUEST, "ascii_xyz contained no valid 3D points".to_string()));
            }
            if cloud.points.len() > MAX_INPUT_POINTS {
                return Err((StatusCode::BAD_REQUEST, format!("ascii_xyz point count exceeds maximum of {MAX_INPUT_POINTS}")));
            }
            for (idx, p) in cloud.points.iter().enumerate() {
                check_finite_range(&format!("ascii_xyz[{idx}].x"), p.x, -1e6, 1e6)?;
                check_finite_range(&format!("ascii_xyz[{idx}].y"), p.y, -1e6, 1e6)?;
                check_finite_range(&format!("ascii_xyz[{idx}].z"), p.z, -1e6, 1e6)?;
            }
            (cloud.source_format, cloud.points)
        }
    };

    let input_point_count = raw_points.len();
    let downsampled =
        voxel_downsample(&raw_points, voxel_size_m).map_err(|e| (StatusCode::BAD_REQUEST, format!("voxel downsample error: {e}")))?;
    if downsampled.is_empty() {
        return Err((StatusCode::BAD_REQUEST, "voxel downsampling produced zero points".to_string()));
    }

    let mut min_pt = [f64::INFINITY; 3];
    let mut max_pt = [f64::NEG_INFINITY; 3];
    let mut points = Vec::with_capacity(downsampled.len());
    for v in &downsampled {
        if !(v.x.is_finite() && v.y.is_finite() && v.z.is_finite()) {
            return Err((StatusCode::BAD_REQUEST, "computed downsampled centroid is non-finite".to_string()));
        }
        let arr = [v.x, v.y, v.z];
        for i in 0..3 {
            min_pt[i] = min_pt[i].min(arr[i]);
            max_pt[i] = max_pt[i].max(arr[i]);
        }
        points.push(arr);
    }

    let output_point_count = points.len();
    let reduction_ratio = 1.0 - (output_point_count as f64 / input_point_count as f64);
    if !reduction_ratio.is_finite() {
        return Err((StatusCode::BAD_REQUEST, "computed reduction_ratio is non-finite".to_string()));
    }

    Ok(DownsamplePointCloudResponse {
        source_format,
        voxel_size_m,
        input_point_count,
        output_point_count,
        reduction_ratio,
        bbox_min: min_pt,
        bbox_max: max_pt,
        points,
    })
}

pub(crate) async fn post_studio_downsample_point_cloud(
    State(state): State<StudioState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    run_viewer_blocking(state, headers, body, downsample_studio_point_cloud_inner).await
}

// =============================================================================
// #114 — EN ISO 52016 Monthly Building Energy Simulator
// =============================================================================

fn default_ach_mech() -> f64 {
    0.5
}
fn default_eta_hr() -> f64 {
    0.70
}
fn default_ach_inf() -> f64 {
    0.15
}
fn default_phi_int_w_m2() -> f64 {
    5.0
}
fn default_t_set_heat_c() -> f64 {
    20.0
}
fn default_t_set_cool_c() -> f64 {
    26.0
}
fn default_cop_heat() -> f64 {
    3.0
}
fn default_cop_cool() -> f64 {
    3.5
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct EnvelopeComponentInput {
    pub area_m2: f64,
    pub u_w_m2k: f64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ThermalBridgeInput {
    pub length_m: f64,
    pub psi_w_mk: f64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct MonthlyClimateInput {
    pub month: u8,
    pub hours: f64,
    pub t_ext_c: f64,
    #[serde(default)]
    pub q_sol_kwh: f64,
    #[serde(default)]
    pub q_plug_kwh: f64,
    #[serde(default)]
    pub q_light_kwh: f64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct MonthlyEnergyRequest {
    #[serde(default)]
    pub climate_preset: Option<String>,
    pub floor_area_m2: f64,
    pub volume_m3: f64,
    pub roof: EnvelopeComponentInput,
    pub ground_floor: EnvelopeComponentInput,
    pub net_walls: EnvelopeComponentInput,
    pub glazing: EnvelopeComponentInput,
    #[serde(default)]
    pub bridges: Vec<ThermalBridgeInput>,
    #[serde(default = "default_ach_mech")]
    pub ach_mech: f64,
    #[serde(default = "default_eta_hr")]
    pub eta_hr: f64,
    #[serde(default = "default_ach_inf")]
    pub ach_inf: f64,
    #[serde(default)]
    pub c_m_j_k: Option<f64>,
    #[serde(default = "default_phi_int_w_m2")]
    pub phi_int_w_m2: f64,
    #[serde(default = "default_t_set_heat_c")]
    pub t_set_heat_c: f64,
    #[serde(default = "default_t_set_cool_c")]
    pub t_set_cool_c: f64,
    #[serde(default = "default_cop_heat")]
    pub cop_heat: f64,
    #[serde(default = "default_cop_cool")]
    pub cop_cool: f64,
    #[serde(default)]
    pub months: Option<Vec<MonthlyClimateInput>>,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct MonthlyEnergyResponse {
    pub climate_source: String,
    pub is_full_year: bool,
    pub h_tr_w_k: f64,
    pub h_ve_w_k: f64,
    pub h_tot_w_k: f64,
    pub time_constant_h: f64,
    pub months: Vec<MonthlyEnergyResult>,
    pub annual_heating_need_kwh: f64,
    pub annual_cooling_need_kwh: f64,
    pub annual_heating_elec_kwh: f64,
    pub annual_cooling_elec_kwh: f64,
    pub annual_plug_kwh: f64,
    pub annual_light_kwh: f64,
    pub annual_total_site_kwh: f64,
    pub eui_kwh_m2_yr: f64,
    pub eui_kbtu_ft2_yr: f64,
    pub peak_heating_month: Option<u8>,
    pub peak_cooling_month: Option<u8>,
}

fn validate_component(name: &str, c: &EnvelopeComponentInput) -> Result<EnvelopeComponent, (StatusCode, String)> {
    Ok(EnvelopeComponent {
        area_m2: check_finite_range(&format!("{name}.area_m2"), c.area_m2, 0.0, 1_000_000.0)?,
        u_w_m2k: check_finite_range(&format!("{name}.u_w_m2k"), c.u_w_m2k, 0.01, 20.0)?,
    })
}

pub(crate) fn simulate_studio_monthly_energy_inner(req: MonthlyEnergyRequest) -> Result<MonthlyEnergyResponse, (StatusCode, String)> {
    let floor_area_m2 = check_finite_range("floor_area_m2", req.floor_area_m2, 1.0, 1_000_000.0)?;
    let volume_m3 = check_finite_range("volume_m3", req.volume_m3, 1.0, 10_000_000.0)?;
    let roof = validate_component("roof", &req.roof)?;
    let ground_floor = validate_component("ground_floor", &req.ground_floor)?;
    let net_walls = validate_component("net_walls", &req.net_walls)?;
    let glazing = validate_component("glazing", &req.glazing)?;
    let total_env_area = roof.area_m2 + ground_floor.area_m2 + net_walls.area_m2 + glazing.area_m2;
    if total_env_area <= 0.0 {
        return Err((
            StatusCode::BAD_REQUEST,
            "total envelope surface area (roof + ground_floor + net_walls + glazing) must be > 0".to_string(),
        ));
    }
    if req.bridges.len() > MAX_THERMAL_BRIDGES {
        return Err((StatusCode::BAD_REQUEST, format!("bridges exceeds maximum of {MAX_THERMAL_BRIDGES}")));
    }
    let mut bridges = Vec::with_capacity(req.bridges.len());
    for (idx, b) in req.bridges.iter().enumerate() {
        bridges.push(ThermalBridge {
            length_m: check_finite_range(&format!("bridges[{idx}].length_m"), b.length_m, 0.0, 100_000.0)?,
            psi_w_mk: check_finite_range(&format!("bridges[{idx}].psi_w_mk"), b.psi_w_mk, 0.0, 10.0)?,
        });
    }
    let ach_mech = check_finite_range("ach_mech", req.ach_mech, 0.0, 50.0)?;
    let eta_hr = check_finite_range("eta_hr", req.eta_hr, 0.0, 1.0)?;
    let ach_inf = check_finite_range("ach_inf", req.ach_inf, 0.0, 20.0)?;
    let c_m_j_k = match req.c_m_j_k {
        Some(v) => check_finite_range("c_m_j_k", v, 1_000.0, 1e13)?,
        None => floor_area_m2 * DEFAULT_CM_PER_M2_MEDIUM,
    };
    let phi_int_w_m2 = check_finite_range("phi_int_w_m2", req.phi_int_w_m2, 0.0, 500.0)?;
    let t_set_heat_c = check_finite_range("t_set_heat_c", req.t_set_heat_c, 5.0, 35.0)?;
    let t_set_cool_c = check_finite_range("t_set_cool_c", req.t_set_cool_c, 10.0, 40.0)?;
    if t_set_cool_c <= t_set_heat_c {
        return Err((StatusCode::BAD_REQUEST, "t_set_cool_c must be strictly greater than t_set_heat_c".to_string()));
    }
    let cop_heat = check_finite_range("cop_heat", req.cop_heat, 0.5, 10.0)?;
    let cop_cool = check_finite_range("cop_cool", req.cop_cool, 0.5, 10.0)?;

    let (climate_source, climates): (String, Vec<MonthlyClimate>) = match (req.climate_preset, req.months) {
        (Some(_), Some(_)) => {
            return Err((StatusCode::BAD_REQUEST, "provide either 'climate_preset' or 'months', not both".to_string()));
        }
        (None, Some(custom)) => {
            if custom.is_empty() || custom.len() > 12 {
                return Err((StatusCode::BAD_REQUEST, "months must contain between 1 and 12 entries".to_string()));
            }
            let mut seen = HashSet::with_capacity(custom.len());
            let mut out = Vec::with_capacity(custom.len());
            for (idx, m) in custom.iter().enumerate() {
                if !(1..=12).contains(&m.month) {
                    return Err((StatusCode::BAD_REQUEST, format!("months[{idx}].month must be within [1, 12]")));
                }
                if !seen.insert(m.month) {
                    return Err((StatusCode::BAD_REQUEST, format!("duplicate month {} in months", m.month)));
                }
                out.push(MonthlyClimate {
                    month: m.month,
                    hours: check_finite_range(&format!("months[{idx}].hours"), m.hours, 1.0, 744.0)?,
                    t_ext_c: check_finite_range(&format!("months[{idx}].t_ext_c"), m.t_ext_c, -60.0, 60.0)?,
                    q_sol_kwh: check_finite_range(&format!("months[{idx}].q_sol_kwh"), m.q_sol_kwh, 0.0, 1e9)?,
                    q_plug_kwh: check_finite_range(&format!("months[{idx}].q_plug_kwh"), m.q_plug_kwh, 0.0, 1e9)?,
                    q_light_kwh: check_finite_range(&format!("months[{idx}].q_light_kwh"), m.q_light_kwh, 0.0, 1e9)?,
                });
            }
            ("custom".to_string(), out)
        }
        (preset_opt, None) => {
            let preset_str = preset_opt.unwrap_or_else(|| "nyc_zone4a".to_string());
            if preset_str.len() > 32 {
                return Err((StatusCode::BAD_REQUEST, "climate_preset exceeds maximum length of 32 bytes".to_string()));
            }
            match preset_str.trim().to_ascii_lowercase().as_str() {
                "nyc_zone4a" | "nyc" => ("nyc_zone4a".to_string(), nyc_zone4a_climate(glazing.area_m2, floor_area_m2).to_vec()),
                _ => return Err((StatusCode::BAD_REQUEST, "climate_preset must be 'nyc_zone4a'".to_string())),
            }
        }
    };

    let zone = ThermalZoneInput {
        floor_area_m2,
        volume_m3,
        roof,
        ground_floor,
        net_walls,
        glazing,
        bridges,
        ach_mech,
        eta_hr,
        ach_inf,
        c_m_j_k,
        phi_int_w_m2,
        t_set_heat_c,
        t_set_cool_c,
        cop_heat,
        cop_cool,
    };

    let h_tr_w_k = transmission_h_tr(&zone);
    let h_ve_w_k = ventilation_h_ve(volume_m3, ach_mech, eta_hr, ach_inf);
    let h_tot_w_k = h_tr_w_k + h_ve_w_k;
    if !h_tot_w_k.is_finite() || h_tot_w_k <= 0.0 {
        return Err((StatusCode::BAD_REQUEST, "total heat-transfer coefficient h_tot_w_k must be finite and > 0".to_string()));
    }
    let time_constant_h = time_constant_hours(c_m_j_k, h_tot_w_k);

    let mut results = Vec::with_capacity(climates.len());
    let mut annual_heating_need_kwh = 0.0;
    let mut annual_cooling_need_kwh = 0.0;
    let mut annual_plug_kwh = 0.0;
    let mut annual_light_kwh = 0.0;
    let mut peak_heating_month: Option<u8> = None;
    let mut peak_heating_val = 0.0_f64;
    let mut peak_cooling_month: Option<u8> = None;
    let mut peak_cooling_val = 0.0_f64;

    for m in &climates {
        let r = eval_month(&zone, m);
        if !(r.q_ht_heat_kwh.is_finite()
            && r.q_ht_cool_kwh.is_finite()
            && r.q_gn_kwh.is_finite()
            && r.gamma_h.is_finite()
            && r.eta_h_gn.is_finite()
            && r.eta_c_ls.is_finite()
            && r.q_h_nd_kwh.is_finite()
            && r.q_c_nd_kwh.is_finite())
        {
            return Err((StatusCode::BAD_REQUEST, format!("non-finite monthly energy result for month {}", m.month)));
        }
        annual_heating_need_kwh += r.q_h_nd_kwh;
        annual_cooling_need_kwh += r.q_c_nd_kwh;
        annual_plug_kwh += m.q_plug_kwh;
        annual_light_kwh += m.q_light_kwh;
        if r.q_h_nd_kwh > peak_heating_val {
            peak_heating_val = r.q_h_nd_kwh;
            peak_heating_month = Some(r.month);
        }
        if r.q_c_nd_kwh > peak_cooling_val {
            peak_cooling_val = r.q_c_nd_kwh;
            peak_cooling_month = Some(r.month);
        }
        results.push(r);
    }

    let annual_heating_elec_kwh = annual_heating_need_kwh / cop_heat;
    let annual_cooling_elec_kwh = annual_cooling_need_kwh / cop_cool;
    let annual_total_site_kwh = annual_heating_elec_kwh + annual_cooling_elec_kwh + annual_plug_kwh + annual_light_kwh;
    let eui_kwh_m2_yr = annual_total_site_kwh / floor_area_m2;
    let eui_kbtu_ft2_yr = eui_kwh_m2_yr * KWH_M2_TO_KBTU_FT2;

    if !(h_tr_w_k.is_finite()
        && h_ve_w_k.is_finite()
        && h_tot_w_k.is_finite()
        && time_constant_h.is_finite()
        && annual_heating_need_kwh.is_finite()
        && annual_cooling_need_kwh.is_finite()
        && annual_heating_elec_kwh.is_finite()
        && annual_cooling_elec_kwh.is_finite()
        && annual_plug_kwh.is_finite()
        && annual_light_kwh.is_finite()
        && annual_total_site_kwh.is_finite()
        && eui_kwh_m2_yr.is_finite()
        && eui_kbtu_ft2_yr.is_finite())
    {
        return Err((StatusCode::BAD_REQUEST, "computed annual energy values are non-finite".to_string()));
    }

    let is_full_year = results.len() == 12;

    Ok(MonthlyEnergyResponse {
        climate_source,
        is_full_year,
        h_tr_w_k,
        h_ve_w_k,
        h_tot_w_k,
        time_constant_h,
        months: results,
        annual_heating_need_kwh,
        annual_cooling_need_kwh,
        annual_heating_elec_kwh,
        annual_cooling_elec_kwh,
        annual_plug_kwh,
        annual_light_kwh,
        annual_total_site_kwh,
        eui_kwh_m2_yr,
        eui_kbtu_ft2_yr,
        peak_heating_month,
        peak_cooling_month,
    })
}

pub(crate) async fn post_studio_simulate_monthly_energy(
    State(state): State<StudioState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    run_viewer_blocking(state, headers, body, simulate_studio_monthly_energy_inner).await
}

// =============================================================================
// #115 — ASHRAE Huebscher Rectangular-to-Round Duct Equivalence Calculator
// =============================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DuctEquivalenceInput {
    pub id: String,
    pub width_mm: f64,
    pub height_mm: f64,
    #[serde(default)]
    pub airflow_m3_s: Option<f64>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DuctEquivalenceRequest {
    pub ducts: Vec<DuctEquivalenceInput>,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct DuctEquivalenceResult {
    pub id: String,
    pub width_mm: f64,
    pub height_mm: f64,
    pub huebscher_equiv_diameter_mm: f64,
    pub hydraulic_diameter_mm: f64,
    pub aspect_ratio: f64,
    pub aspect_ratio_ok: bool,
    pub cross_section_area_m2: f64,
    pub perimeter_m: f64,
    pub velocity_m_s: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct DuctEquivalenceResponse {
    pub duct_count: usize,
    pub all_aspect_ratios_ok: bool,
    pub ducts: Vec<DuctEquivalenceResult>,
}

pub(crate) fn calculate_studio_duct_equivalence_inner(
    req: DuctEquivalenceRequest,
) -> Result<DuctEquivalenceResponse, (StatusCode, String)> {
    if req.ducts.is_empty() {
        return Err((StatusCode::BAD_REQUEST, "ducts must contain at least 1 rectangular duct".to_string()));
    }
    if req.ducts.len() > MAX_DUCT_ITEMS {
        return Err((StatusCode::BAD_REQUEST, format!("ducts exceeds maximum of {MAX_DUCT_ITEMS}")));
    }

    let mut seen_ids = HashSet::with_capacity(req.ducts.len());
    let mut out = Vec::with_capacity(req.ducts.len());
    let mut all_ok = true;

    for (idx, d) in req.ducts.iter().enumerate() {
        let id = validate_label(&format!("ducts[{idx}].id"), &d.id, MAX_ID_LEN)?;
        if !seen_ids.insert(id.clone()) {
            return Err((StatusCode::BAD_REQUEST, format!("duplicate duct id '{id}'")));
        }
        let width_mm = check_finite_range(&format!("ducts[{idx}].width_mm"), d.width_mm, 25.0, 5_000.0)?;
        let height_mm = check_finite_range(&format!("ducts[{idx}].height_mm"), d.height_mm, 25.0, 5_000.0)?;
        let airflow_m3_s = match d.airflow_m3_s {
            Some(q) => Some(check_finite_range(&format!("ducts[{idx}].airflow_m3_s"), q, 0.0, 500.0)?),
            None => None,
        };

        let a_m = width_mm * 1e-3;
        let b_m = height_mm * 1e-3;
        let huebscher_equiv_diameter_mm = huebscher_equiv_diameter(a_m, b_m) * 1e3;
        let hydraulic_diameter_mm = (2.0 * a_m * b_m / (a_m + b_m)) * 1e3;
        let aspect_ratio = width_mm.max(height_mm) / width_mm.min(height_mm);
        let aspect_ratio_ok = aspect_ratio <= 4.0 + 1e-9;
        let cross_section_area_m2 = a_m * b_m;
        let perimeter_m = 2.0 * (a_m + b_m);
        let velocity_m_s = airflow_m3_s.map(|q| q / cross_section_area_m2);

        if !(huebscher_equiv_diameter_mm.is_finite()
            && hydraulic_diameter_mm.is_finite()
            && aspect_ratio.is_finite()
            && cross_section_area_m2.is_finite()
            && perimeter_m.is_finite()
            && velocity_m_s.is_none_or(|v| v.is_finite()))
        {
            return Err((StatusCode::BAD_REQUEST, format!("non-finite duct equivalence result for '{id}'")));
        }
        if !aspect_ratio_ok {
            all_ok = false;
        }

        out.push(DuctEquivalenceResult {
            id,
            width_mm,
            height_mm,
            huebscher_equiv_diameter_mm,
            hydraulic_diameter_mm,
            aspect_ratio,
            aspect_ratio_ok,
            cross_section_area_m2,
            perimeter_m,
            velocity_m_s,
        });
    }

    Ok(DuctEquivalenceResponse { duct_count: out.len(), all_aspect_ratios_ok: all_ok, ducts: out })
}

pub(crate) async fn post_studio_calculate_duct_equivalence(
    State(state): State<StudioState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    run_viewer_blocking(state, headers, body, calculate_studio_duct_equivalence_inner).await
}

// =============================================================================
// #116 — 3-Point Circular Arc & Curved Wall Face Sampler
// =============================================================================

fn default_max_chord_err_m() -> f64 {
    0.02
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ResolveArc3PtRequest {
    pub start: [f64; 2],
    pub mid: [f64; 2],
    pub end: [f64; 2],
    #[serde(default)]
    pub thickness_m: Option<f64>,
    #[serde(default = "default_max_chord_err_m")]
    pub max_chord_err_m: f64,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct ResolveArc3PtResponse {
    pub center_m: [f64; 2],
    pub radius_m: f64,
    pub start_angle_deg: f64,
    pub end_angle_deg: f64,
    pub sweep_deg: f64,
    pub arc_length_m: f64,
    pub chord_length_m: f64,
    pub bulge: f64,
    pub is_ccw: bool,
    pub left_face_points: Option<Vec<[f64; 2]>>,
    pub right_face_points: Option<Vec<[f64; 2]>>,
}

pub(crate) fn resolve_studio_arc_3pt_inner(req: ResolveArc3PtRequest) -> Result<ResolveArc3PtResponse, (StatusCode, String)> {
    let sx = check_finite_range("start[0]", req.start[0], -1e6, 1e6)?;
    let sy = check_finite_range("start[1]", req.start[1], -1e6, 1e6)?;
    let mx = check_finite_range("mid[0]", req.mid[0], -1e6, 1e6)?;
    let my = check_finite_range("mid[1]", req.mid[1], -1e6, 1e6)?;
    let ex = check_finite_range("end[0]", req.end[0], -1e6, 1e6)?;
    let ey = check_finite_range("end[1]", req.end[1], -1e6, 1e6)?;
    let max_chord_err_m = check_finite_range("max_chord_err_m", req.max_chord_err_m, 0.001, 1.0)?;

    let start = Vec2::new(sx, sy);
    let mid = Vec2::new(mx, my);
    let end = Vec2::new(ex, ey);
    let arc = resolve_arc_3pt(start, mid, end)
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "start, mid, and end points are collinear or coincident".to_string()))?;
    if arc.sweep.abs() > 350.0_f64.to_radians() {
        return Err((
            StatusCode::BAD_REQUEST,
            "arc sweep exceeds maximum of 350 degrees (near-closed circle produces unbounded DXF bulge)".to_string(),
        ));
    }

    let start_angle_deg = arc.start_angle.to_degrees();
    let sweep_deg = arc.sweep.to_degrees();
    let end_angle_deg = (arc.start_angle + arc.sweep).to_degrees();
    let arc_length_m = arc.radius * arc.sweep.abs();
    let chord_length_m = start.distance(end);
    let bulge = (arc.sweep * 0.25).tan();
    let is_ccw = arc.sweep > 0.0;

    let (left_face_points, right_face_points) = match req.thickness_m {
        Some(t) => {
            let thickness_m = check_finite_range("thickness_m", t, 0.01, 5.0)?;
            if arc.radius - thickness_m * 0.5 < 1e-3 {
                return Err((
                    StatusCode::BAD_REQUEST,
                    "thickness_m must leave inner arc radius >= 0.001 m (radius_m - thickness_m/2 >= 0.001)".to_string(),
                ));
            }
            let curve = WallCurve::Arc { mid };
            let (left, right) = curve.sample_plan_faces(start, end, thickness_m, max_chord_err_m);
            let left_arr: Vec<[f64; 2]> = left.into_iter().map(|p| [p.x, p.y]).collect();
            let right_arr: Vec<[f64; 2]> = right.into_iter().map(|p| [p.x, p.y]).collect();
            if left_arr.iter().chain(right_arr.iter()).any(|p| !(p[0].is_finite() && p[1].is_finite())) {
                return Err((StatusCode::BAD_REQUEST, "computed wall face sample point is non-finite".to_string()));
            }
            (Some(left_arr), Some(right_arr))
        }
        None => (None, None),
    };

    if !(arc.center.x.is_finite()
        && arc.center.y.is_finite()
        && arc.radius.is_finite()
        && start_angle_deg.is_finite()
        && end_angle_deg.is_finite()
        && sweep_deg.is_finite()
        && arc_length_m.is_finite()
        && chord_length_m.is_finite()
        && bulge.is_finite())
    {
        return Err((StatusCode::BAD_REQUEST, "computed 3-point arc geometry values are non-finite".to_string()));
    }

    Ok(ResolveArc3PtResponse {
        center_m: [arc.center.x, arc.center.y],
        radius_m: arc.radius,
        start_angle_deg,
        end_angle_deg,
        sweep_deg,
        arc_length_m,
        chord_length_m,
        bulge,
        is_ccw,
        left_face_points,
        right_face_points,
    })
}

pub(crate) async fn post_studio_resolve_arc_3pt(State(state): State<StudioState>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    run_viewer_blocking(state, headers, body, resolve_studio_arc_3pt_inner).await
}
