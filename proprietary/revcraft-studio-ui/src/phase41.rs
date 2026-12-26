//! Phase 41 — BRE / CIBSE Split-Flux Average Daylight Factor Calculator,
//! 4D/5D PDM Critical Path & ANSI/EIA-748 EVM Simulator, Batch 2D Line-Line & Segment
//! Intersection Calculator, and IFC4 / IFC4X3 `IfcElementQuantity` (`Qto_*BaseQuantities`)
//! STEP Generator & Validator (MCP Tools #121–#124):
//! 1. BRE / CIBSE Split-Flux Daylight Factor (`POST /api/studio/energy/daylight-factor`)
//! 2. 4D/5D PDM Critical Path & EVM Snapshot (`POST /api/studio/schedule4d/pdm-evm`)
//! 3. 2D Line-Line & Segment Intersection (`POST /api/studio/geometry/line-intersect`)
//! 4. IFC4 / IFC4X3 `IfcElementQuantity` Generator (`POST /api/studio/ifc/quantity-set`)

use std::collections::HashSet;
use std::fmt::Write as _;

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use revcraft_cloud_workshare::Role;
use revcraft_engineering::bim::bem::{DaylightBand, DaylightRoomInput, DaylightWindow, split_flux_daylight_factor};
use revcraft_engineering::bim::schedule4d::{
    ActivityProgress, DepType, EvmSnapshot, ScheduleActivity, ScheduleDependency, ScheduledActivity, compute_evm_snapshot,
    solve_pdm_schedule,
};
use revcraft_engineering::geom::{Vec2, wave2::intersect_lines_2d};
use revcraft_rvt_writer::deterministic_ifc_guid;
use serde::{Deserialize, Serialize};

use crate::{StudioState, require_studio_role};

const MAX_ROOMS: usize = 64;
const MAX_WINDOWS_PER_ROOM: usize = 64;
const MAX_ACTIVITIES: usize = 256;
const MAX_DEPENDENCIES: usize = 1024;
const MAX_ASSIGNED_ELEMENTS: usize = 64;
const MAX_LINE_PAIRS: usize = 128;
const MAX_QUANTITIES: usize = 64;
const MAX_LABEL_LEN: usize = 64;
const MAX_DESC_LEN: usize = 128;
const COORD_BOUND: f64 = 1_000_000.0;

type ApiResult<T> = Result<T, (StatusCode, String)>;

fn norm_zero(v: f64) -> f64 {
    if v == 0.0 { 0.0 } else { v }
}

fn check_finite_range(name: &str, v: f64, lo: f64, hi: f64) -> ApiResult<f64> {
    if !v.is_finite() || v < lo || v > hi {
        return Err((StatusCode::BAD_REQUEST, format!("{name} must be finite and within [{lo}, {hi}]")));
    }
    Ok(norm_zero(v))
}

fn validate_label(name: &str, raw: &str, max_len: usize) -> ApiResult<String> {
    if raw.len() > max_len {
        return Err((StatusCode::BAD_REQUEST, format!("{name} exceeds maximum length of {max_len} bytes")));
    }
    if raw.chars().any(|c| c.is_control()) {
        return Err((StatusCode::BAD_REQUEST, format!("{name} must not contain control characters")));
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err((StatusCode::BAD_REQUEST, format!("{name} must be 1..={max_len} UTF-8 bytes of non-control text")));
    }
    Ok(trimmed.to_string())
}

fn parse_json_body<T: serde::de::DeserializeOwned>(body: &[u8]) -> ApiResult<T> {
    serde_json::from_slice(body).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid JSON request body: {e}")))
}

fn json_error_response(status: StatusCode, msg: impl Into<String>) -> Response {
    (status, Json(serde_json::json!({ "error": msg.into() }))).into_response()
}

async fn run_viewer_blocking<Req, Resp, F>(state: StudioState, headers: HeaderMap, body: axum::body::Bytes, f: F) -> Response
where
    Req: serde::de::DeserializeOwned + Send + 'static,
    Resp: Serialize + Send + 'static,
    F: FnOnce(Req) -> ApiResult<Resp> + Send + 'static,
{
    if let Err((st, msg)) = require_studio_role(&state, &headers, Role::Viewer) {
        return json_error_response(st, msg);
    }
    let req: Req = match parse_json_body(&body) {
        Ok(r) => r,
        Err((st, msg)) => return json_error_response(st, msg),
    };
    match tokio::task::spawn_blocking(move || f(req)).await {
        Ok(Ok(res)) => (StatusCode::OK, Json(res)).into_response(),
        Ok(Err((st, msg))) => json_error_response(st, msg),
        Err(_) => json_error_response(StatusCode::INTERNAL_SERVER_ERROR, "internal processing error"),
    }
}

// ---------------------------------------------------------------------------
// 1. #121 BRE / CIBSE Split-Flux Average Daylight Factor Calculator
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DaylightWindowReq {
    pub net_area_m2: f64,
    #[serde(default)]
    pub t_vis: Option<f64>,
    #[serde(default)]
    pub sky_angle_deg: Option<f64>,
    #[serde(default)]
    pub maintenance_factor: Option<f64>,
    #[serde(default)]
    pub reflectance: Option<f64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DaylightRoomReq {
    pub room_name: String,
    pub width_m: f64,
    pub depth_m: f64,
    pub height_m: f64,
    #[serde(default)]
    pub r_ceiling: Option<f64>,
    #[serde(default)]
    pub r_wall: Option<f64>,
    #[serde(default)]
    pub r_floor: Option<f64>,
    #[serde(default)]
    pub windows: Vec<DaylightWindowReq>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DaylightFactorRequest {
    pub rooms: Vec<DaylightRoomReq>,
}

#[derive(Debug, Serialize)]
pub struct DaylightRoomSummary {
    pub room_name: String,
    pub a_tot_m2: f64,
    pub r_mean: f64,
    pub df_avg_pct: f64,
    pub band: &'static str,
    pub passes_cibse_office_2pct: bool,
}

#[derive(Debug, Serialize)]
pub struct DaylightFactorResponse {
    pub room_count: usize,
    pub passing_office_2pct_count: usize,
    pub well_daylit_5pct_count: usize,
    pub min_df_avg_pct: f64,
    pub max_df_avg_pct: f64,
    pub mean_df_avg_pct: f64,
    pub rooms: Vec<DaylightRoomSummary>,
}

pub(crate) fn calculate_studio_daylight_factor_inner(req: DaylightFactorRequest) -> ApiResult<DaylightFactorResponse> {
    if req.rooms.is_empty() || req.rooms.len() > MAX_ROOMS {
        return Err((StatusCode::BAD_REQUEST, format!("rooms must contain 1..={MAX_ROOMS} entries")));
    }

    let mut out = Vec::with_capacity(req.rooms.len());
    let mut passing = 0usize;
    let mut well_daylit = 0usize;
    let mut min_df = f64::INFINITY;
    let mut max_df = f64::NEG_INFINITY;
    let mut sum_df = 0.0_f64;

    for (idx, r) in req.rooms.into_iter().enumerate() {
        let room_name = validate_label(&format!("rooms[{idx}].room_name"), &r.room_name, MAX_LABEL_LEN)?;
        let width_m = check_finite_range(&format!("rooms[{idx}].width_m"), r.width_m, 0.1, 500.0)?;
        let depth_m = check_finite_range(&format!("rooms[{idx}].depth_m"), r.depth_m, 0.1, 500.0)?;
        let height_m = check_finite_range(&format!("rooms[{idx}].height_m"), r.height_m, 0.1, 100.0)?;
        let r_ceiling = check_finite_range(&format!("rooms[{idx}].r_ceiling"), r.r_ceiling.unwrap_or(0.70), 0.0, 0.99)?;
        let r_wall = check_finite_range(&format!("rooms[{idx}].r_wall"), r.r_wall.unwrap_or(0.50), 0.0, 0.99)?;
        let r_floor = check_finite_range(&format!("rooms[{idx}].r_floor"), r.r_floor.unwrap_or(0.20), 0.0, 0.99)?;

        if r.windows.len() > MAX_WINDOWS_PER_ROOM {
            return Err((StatusCode::BAD_REQUEST, format!("rooms[{idx}].windows exceeds maximum of {MAX_WINDOWS_PER_ROOM} windows")));
        }

        let wall_gross_area = 2.0 * (width_m + depth_m) * height_m;
        let mut total_glaz = 0.0_f64;
        let mut windows = Vec::with_capacity(r.windows.len());
        for (w_idx, w) in r.windows.into_iter().enumerate() {
            let net_area_m2 = check_finite_range(&format!("rooms[{idx}].windows[{w_idx}].net_area_m2"), w.net_area_m2, 0.0, 5000.0)?;
            let t_vis = check_finite_range(&format!("rooms[{idx}].windows[{w_idx}].t_vis"), w.t_vis.unwrap_or(0.70), 0.0, 1.0)?;
            let sky_angle_deg =
                check_finite_range(&format!("rooms[{idx}].windows[{w_idx}].sky_angle_deg"), w.sky_angle_deg.unwrap_or(70.0), 0.0, 90.0)?;
            let maintenance_factor = check_finite_range(
                &format!("rooms[{idx}].windows[{w_idx}].maintenance_factor"),
                w.maintenance_factor.unwrap_or(0.85),
                0.0,
                1.0,
            )?;
            let reflectance =
                check_finite_range(&format!("rooms[{idx}].windows[{w_idx}].reflectance"), w.reflectance.unwrap_or(0.10), 0.0, 0.99)?;
            total_glaz += net_area_m2;
            windows.push(DaylightWindow { net_area_m2, t_vis, sky_angle_deg, maintenance_factor, reflectance });
        }

        if total_glaz > wall_gross_area + 1e-6 {
            return Err((
                StatusCode::BAD_REQUEST,
                format!("rooms[{idx}] total glazing area ({total_glaz:.3} m2) exceeds gross wall area ({wall_gross_area:.3} m2)"),
            ));
        }

        let input = DaylightRoomInput { room_name, width_m, depth_m, height_m, r_ceiling, r_wall, r_floor, windows };
        let res = split_flux_daylight_factor(&input);
        let band = match res.band {
            DaylightBand::BelowMinimum => "below_minimum",
            DaylightBand::Adequate => "adequate",
            DaylightBand::WellDaylit => "well_daylit",
        };
        if res.passes_cibse_office_2pct {
            passing += 1;
        }
        if matches!(res.band, DaylightBand::WellDaylit) {
            well_daylit += 1;
        }
        let df = norm_zero(res.df_avg_pct);
        min_df = min_df.min(df);
        max_df = max_df.max(df);
        sum_df += df;

        out.push(DaylightRoomSummary {
            room_name: res.room_name,
            a_tot_m2: norm_zero(res.a_tot_m2),
            r_mean: norm_zero(res.r_mean),
            df_avg_pct: df,
            band,
            passes_cibse_office_2pct: res.passes_cibse_office_2pct,
        });
    }

    let room_count = out.len();
    Ok(DaylightFactorResponse {
        room_count,
        passing_office_2pct_count: passing,
        well_daylit_5pct_count: well_daylit,
        min_df_avg_pct: norm_zero(min_df),
        max_df_avg_pct: norm_zero(max_df),
        mean_df_avg_pct: norm_zero(sum_df / (room_count as f64)),
        rooms: out,
    })
}

pub(crate) async fn post_studio_daylight_factor(State(state): State<StudioState>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    run_viewer_blocking(state, headers, body, calculate_studio_daylight_factor_inner).await
}

// ---------------------------------------------------------------------------
// 2. #122 4D/5D PDM Critical Path & ANSI/EIA-748 EVM Simulator
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PdmActivityReq {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub csi_code: Option<String>,
    pub duration_days: f64,
    #[serde(default)]
    pub budget_cost: Option<f64>,
    #[serde(default)]
    pub is_milestone: Option<bool>,
    #[serde(default)]
    pub assigned_element_ids: Option<Vec<String>>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PdmDependencyReq {
    pub predecessor: String,
    pub successor: String,
    pub dep_type: String,
    #[serde(default)]
    pub lag_days: Option<f64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PdmProgressReq {
    pub id: String,
    pub actual_pct: f64,
    pub actual_cost: f64,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PdmEvmRequest {
    pub project_name: String,
    pub activities: Vec<PdmActivityReq>,
    #[serde(default)]
    pub dependencies: Option<Vec<PdmDependencyReq>>,
    #[serde(default)]
    pub data_date: Option<f64>,
    #[serde(default)]
    pub progress: Option<Vec<PdmProgressReq>>,
}

#[derive(Debug, Serialize)]
pub struct PdmEvmResponse {
    pub project_name: String,
    pub activity_count: usize,
    pub dependency_count: usize,
    pub project_duration_days: f64,
    pub total_budget_cost: f64,
    pub critical_path_ids: Vec<String>,
    pub activities: Vec<ScheduledActivity>,
    pub evm: Option<EvmSnapshot>,
}

fn parse_dep_type(raw: &str) -> ApiResult<DepType> {
    if raw.len() > 32 || raw.chars().any(|c| c.is_control()) {
        return Err((StatusCode::BAD_REQUEST, "invalid dep_type (expected FS, SS, FF, or SF)".to_string()));
    }
    match raw.trim().to_ascii_uppercase().as_str() {
        "FS" | "FINISH_START" => Ok(DepType::FinishStart),
        "SS" | "START_START" => Ok(DepType::StartStart),
        "FF" | "FINISH_FINISH" => Ok(DepType::FinishFinish),
        "SF" | "START_FINISH" => Ok(DepType::StartFinish),
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported dep_type '{other}' (expected FS, SS, FF, or SF)"))),
    }
}

pub(crate) fn solve_studio_pdm_evm_inner(req: PdmEvmRequest) -> ApiResult<PdmEvmResponse> {
    let project_name = validate_label("project_name", &req.project_name, MAX_LABEL_LEN)?;
    if req.activities.is_empty() || req.activities.len() > MAX_ACTIVITIES {
        return Err((StatusCode::BAD_REQUEST, format!("activities must contain 1..={MAX_ACTIVITIES} entries")));
    }

    let mut seen_ids: HashSet<String> = HashSet::with_capacity(req.activities.len());
    let mut acts = Vec::with_capacity(req.activities.len());
    for (idx, a) in req.activities.into_iter().enumerate() {
        let id = validate_label(&format!("activities[{idx}].id"), &a.id, MAX_LABEL_LEN)?;
        if !seen_ids.insert(id.clone()) {
            return Err((StatusCode::BAD_REQUEST, format!("duplicate activity id '{id}'")));
        }
        let name = validate_label(&format!("activities[{idx}].name"), &a.name, MAX_DESC_LEN)?;
        let csi_code = match a.csi_code {
            Some(c) => validate_label(&format!("activities[{idx}].csi_code"), &c, 32)?,
            None => String::new(),
        };
        let duration_days = check_finite_range(&format!("activities[{idx}].duration_days"), a.duration_days, 0.0, 3650.0)?;
        let budget_cost = check_finite_range(&format!("activities[{idx}].budget_cost"), a.budget_cost.unwrap_or(0.0), 0.0, 1e12)?;
        let is_milestone = a.is_milestone.unwrap_or(false);
        if is_milestone && duration_days > 0.0 {
            return Err((
                StatusCode::BAD_REQUEST,
                format!("activities[{idx}] ('{id}') is marked is_milestone=true and must have duration_days == 0.0"),
            ));
        }
        let assigned_raw = a.assigned_element_ids.unwrap_or_default();
        if assigned_raw.len() > MAX_ASSIGNED_ELEMENTS {
            return Err((
                StatusCode::BAD_REQUEST,
                format!("activities[{idx}].assigned_element_ids exceeds maximum of {MAX_ASSIGNED_ELEMENTS}"),
            ));
        }
        let mut assigned_element_ids = Vec::with_capacity(assigned_raw.len());
        for (e_idx, eid) in assigned_raw.into_iter().enumerate() {
            assigned_element_ids.push(validate_label(&format!("activities[{idx}].assigned_element_ids[{e_idx}]"), &eid, MAX_LABEL_LEN)?);
        }
        acts.push(ScheduleActivity { id, name, csi_code, duration_days, budget_cost, is_milestone, assigned_element_ids });
    }

    let raw_deps = req.dependencies.unwrap_or_default();
    if raw_deps.len() > MAX_DEPENDENCIES {
        return Err((StatusCode::BAD_REQUEST, format!("dependencies exceeds maximum of {MAX_DEPENDENCIES} entries")));
    }
    let mut seen_deps: HashSet<(String, String, &'static str)> = HashSet::with_capacity(raw_deps.len());
    let mut deps = Vec::with_capacity(raw_deps.len());
    for (idx, d) in raw_deps.into_iter().enumerate() {
        let predecessor = validate_label(&format!("dependencies[{idx}].predecessor"), &d.predecessor, MAX_LABEL_LEN)?;
        let successor = validate_label(&format!("dependencies[{idx}].successor"), &d.successor, MAX_LABEL_LEN)?;
        if predecessor == successor {
            return Err((StatusCode::BAD_REQUEST, format!("dependencies[{idx}] self-dependency on '{predecessor}' is not allowed")));
        }
        if !seen_ids.contains(&predecessor) {
            return Err((StatusCode::BAD_REQUEST, format!("dependencies[{idx}] references unknown predecessor '{predecessor}'")));
        }
        if !seen_ids.contains(&successor) {
            return Err((StatusCode::BAD_REQUEST, format!("dependencies[{idx}] references unknown successor '{successor}'")));
        }
        let dep_type = parse_dep_type(&d.dep_type)?;
        let lag_days = check_finite_range(&format!("dependencies[{idx}].lag_days"), d.lag_days.unwrap_or(0.0), -365.0, 3650.0)?;
        if !seen_deps.insert((predecessor.clone(), successor.clone(), dep_type.code())) {
            return Err((StatusCode::BAD_REQUEST, format!("duplicate dependency ({predecessor} -> {successor}, {})", dep_type.code())));
        }
        deps.push(ScheduleDependency { predecessor, successor, dep_type, lag_days });
    }

    if req.data_date.is_none() && req.progress.is_some() {
        return Err((StatusCode::BAD_REQUEST, "data_date is required when progress is provided".to_string()));
    }
    let raw_progress = req.progress.unwrap_or_default();
    if raw_progress.len() > MAX_ACTIVITIES {
        return Err((StatusCode::BAD_REQUEST, format!("progress exceeds maximum of {MAX_ACTIVITIES} entries")));
    }
    let data_date = match req.data_date {
        Some(dd) => Some(check_finite_range("data_date", dd, 0.0, 36_500.0)?),
        None => None,
    };

    let mut seen_prog: HashSet<String> = HashSet::with_capacity(raw_progress.len());
    let mut progress_list = Vec::with_capacity(raw_progress.len());
    for (idx, p) in raw_progress.into_iter().enumerate() {
        let id = validate_label(&format!("progress[{idx}].id"), &p.id, MAX_LABEL_LEN)?;
        if !seen_ids.contains(&id) {
            return Err((StatusCode::BAD_REQUEST, format!("progress[{idx}] references unknown activity '{id}'")));
        }
        if !seen_prog.insert(id.clone()) {
            return Err((StatusCode::BAD_REQUEST, format!("duplicate progress entry for activity '{id}'")));
        }
        let actual_pct = check_finite_range(&format!("progress[{idx}].actual_pct"), p.actual_pct, 0.0, 1.0)?;
        let actual_cost = check_finite_range(&format!("progress[{idx}].actual_cost"), p.actual_cost, 0.0, 1e12)?;
        progress_list.push(ActivityProgress { id, actual_pct, actual_cost });
    }

    let report = solve_pdm_schedule(&project_name, &acts, &deps).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
    let evm = data_date.map(|dd| compute_evm_snapshot(&report, dd, &progress_list));

    Ok(PdmEvmResponse {
        project_name: report.project_name,
        activity_count: report.activities.len(),
        dependency_count: report.dependencies.len(),
        project_duration_days: norm_zero(report.project_duration_days),
        total_budget_cost: norm_zero(report.total_budget_usd),
        critical_path_ids: report.critical_path,
        activities: report.activities,
        evm,
    })
}

pub(crate) async fn post_studio_pdm_evm(State(state): State<StudioState>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    run_viewer_blocking(state, headers, body, solve_studio_pdm_evm_inner).await
}

// ---------------------------------------------------------------------------
// 3. #123 Batch 2D Line-Line & Segment Intersection Calculator
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LinePair2dReq {
    pub id: String,
    pub a_start: [f64; 2],
    pub a_end: [f64; 2],
    pub b_start: [f64; 2],
    pub b_end: [f64; 2],
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LineIntersect2dRequest {
    pub pairs: Vec<LinePair2dReq>,
    #[serde(default)]
    pub parallel_eps: Option<f64>,
    #[serde(default)]
    pub segment_tol: Option<f64>,
}

#[derive(Debug, Serialize)]
pub struct LinePair2dResult {
    pub id: String,
    pub status: &'static str,
    pub point: Option<[f64; 2]>,
    pub t: Option<f64>,
    pub u: Option<f64>,
    pub on_segment_a: bool,
    pub on_segment_b: bool,
}

#[derive(Debug, Serialize)]
pub struct LineIntersect2dResponse {
    pub pair_count: usize,
    pub intersecting_line_count: usize,
    pub intersecting_segment_count: usize,
    pub parallel_count: usize,
    pub results: Vec<LinePair2dResult>,
}

fn check_vec2(name: &str, p: [f64; 2]) -> ApiResult<Vec2> {
    let x = check_finite_range(&format!("{name}[0]"), p[0], -COORD_BOUND, COORD_BOUND)?;
    let y = check_finite_range(&format!("{name}[1]"), p[1], -COORD_BOUND, COORD_BOUND)?;
    Ok(Vec2::new(x, y))
}

pub(crate) fn intersect_studio_lines_2d_inner(req: LineIntersect2dRequest) -> ApiResult<LineIntersect2dResponse> {
    if req.pairs.is_empty() || req.pairs.len() > MAX_LINE_PAIRS {
        return Err((StatusCode::BAD_REQUEST, format!("pairs must contain 1..={MAX_LINE_PAIRS} entries")));
    }
    let parallel_eps = check_finite_range("parallel_eps", req.parallel_eps.unwrap_or(1e-9), 1e-12, 1e-2)?;
    let segment_tol = check_finite_range("segment_tol", req.segment_tol.unwrap_or(1e-9), 0.0, 1e-2)?;

    let mut results = Vec::with_capacity(req.pairs.len());
    let mut intersecting_line_count = 0usize;
    let mut intersecting_segment_count = 0usize;
    let mut parallel_count = 0usize;

    for (idx, pair) in req.pairs.into_iter().enumerate() {
        let id = validate_label(&format!("pairs[{idx}].id"), &pair.id, MAX_LABEL_LEN)?;
        let a = check_vec2(&format!("pairs[{idx}].a_start"), pair.a_start)?;
        let a_end = check_vec2(&format!("pairs[{idx}].a_end"), pair.a_end)?;
        let b = check_vec2(&format!("pairs[{idx}].b_start"), pair.b_start)?;
        let b_end = check_vec2(&format!("pairs[{idx}].b_end"), pair.b_end)?;

        let r = a_end.minus(a);
        let s = b_end.minus(b);
        let r_len = r.length();
        let s_len = s.length();
        if r_len <= 1e-9 {
            return Err((StatusCode::BAD_REQUEST, format!("pairs[{idx}] ('{id}') segment A has zero length")));
        }
        if s_len <= 1e-9 {
            return Err((StatusCode::BAD_REQUEST, format!("pairs[{idx}] ('{id}') segment B has zero length")));
        }

        // Scale-invariant parallel threshold: |r x s| <= parallel_eps * |r| * |s|
        let scaled_eps = parallel_eps * r_len * s_len;
        match intersect_lines_2d(a, r, b, s, scaled_eps) {
            Some((pt, t, u)) => {
                if !pt.x.is_finite() || !pt.y.is_finite() || !t.is_finite() || !u.is_finite() {
                    return Err((
                        StatusCode::BAD_REQUEST,
                        format!("pairs[{idx}] ('{id}') intersection overflowed finite coordinate bounds"),
                    ));
                }
                let on_a = t >= -segment_tol && t <= 1.0 + segment_tol;
                let on_b = u >= -segment_tol && u <= 1.0 + segment_tol;
                intersecting_line_count += 1;
                let status = if on_a && on_b {
                    intersecting_segment_count += 1;
                    "segment_intersect"
                } else {
                    "line_intersect_only"
                };
                results.push(LinePair2dResult {
                    id,
                    status,
                    point: Some([norm_zero(pt.x), norm_zero(pt.y)]),
                    t: Some(norm_zero(t)),
                    u: Some(norm_zero(u)),
                    on_segment_a: on_a,
                    on_segment_b: on_b,
                });
            }
            None => {
                parallel_count += 1;
                results.push(LinePair2dResult {
                    id,
                    status: "parallel",
                    point: None,
                    t: None,
                    u: None,
                    on_segment_a: false,
                    on_segment_b: false,
                });
            }
        }
    }

    Ok(LineIntersect2dResponse { pair_count: results.len(), intersecting_line_count, intersecting_segment_count, parallel_count, results })
}

pub(crate) async fn post_studio_line_intersect_2d(
    State(state): State<StudioState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    run_viewer_blocking(state, headers, body, intersect_studio_lines_2d_inner).await
}

// ---------------------------------------------------------------------------
// 4. #124 IFC4 / IFC4X3 IfcElementQuantity (Qto_*BaseQuantities) Generator
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IfcQuantityItemReq {
    pub name: String,
    pub kind: String,
    pub value: f64,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub formula: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GenerateIfcQuantitySetRequest {
    pub ifc_schema: String,
    pub doc_guid: String,
    pub element_id: u32,
    pub element_step_ref: String,
    pub qto_name: String,
    #[serde(default)]
    pub method_of_measurement: Option<String>,
    #[serde(default)]
    pub base_step_id: Option<u64>,
    pub quantities: Vec<IfcQuantityItemReq>,
}

#[derive(Debug, Serialize)]
pub struct GenerateIfcQuantitySetResponse {
    pub ifc_schema: String,
    pub qto_name: String,
    pub is_standard_qto_prefix: bool,
    pub qto_global_id: String,
    pub rel_global_id: String,
    pub element_step_ref: String,
    pub qto_step_ref: String,
    pub rel_step_ref: String,
    pub quantity_count: usize,
    pub step_fragment: String,
}

fn escape_step_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('\'');
    for ch in s.chars() {
        let code = ch as u32;
        if ch == '\'' {
            out.push_str("''");
        } else if ch == '\\' {
            out.push_str("\\\\");
        } else if (0x20..=0x7E).contains(&code) {
            out.push(ch);
        } else if code <= 0xFFFF {
            let _ = write!(out, "\\X2\\{code:04X}\\X0\\");
        } else {
            let _ = write!(out, "\\X4\\{code:08X}\\X0\\");
        }
    }
    out.push('\'');
    out
}

fn parse_step_ref_num(raw: &str) -> ApiResult<(String, u64)> {
    let trimmed = raw.trim();
    if raw.chars().any(|c| c.is_control()) || trimmed != raw {
        return Err((StatusCode::BAD_REQUEST, "element_step_ref must be a clean STEP entity reference like '#42'".to_string()));
    }
    let Some(digits) = trimmed.strip_prefix('#') else {
        return Err((StatusCode::BAD_REQUEST, "element_step_ref must start with '#' (e.g., '#42')".to_string()));
    };
    if digits.is_empty() || digits.len() > 10 || digits.starts_with('0') || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err((StatusCode::BAD_REQUEST, "element_step_ref must be a positive integer STEP ID within #1..=#4294967295".to_string()));
    }
    let num: u64 = digits.parse().map_err(|_| (StatusCode::BAD_REQUEST, "invalid STEP reference number".to_string()))?;
    if num == 0 || num > u32::MAX as u64 {
        return Err((StatusCode::BAD_REQUEST, "element_step_ref must be within #1..=#4294967295".to_string()));
    }
    Ok((trimmed.to_string(), num))
}

pub(crate) fn generate_studio_ifc_quantity_set_inner(req: GenerateIfcQuantitySetRequest) -> ApiResult<GenerateIfcQuantitySetResponse> {
    if req.ifc_schema.len() > 32 || req.ifc_schema.chars().any(|c| c.is_control()) {
        return Err((StatusCode::BAD_REQUEST, "invalid ifc_schema (expected 'IFC4' or 'IFC4X3')".to_string()));
    }
    let schema = match req.ifc_schema.as_str() {
        "IFC4" => "IFC4",
        "IFC4X3" => "IFC4X3",
        other => {
            return Err((StatusCode::BAD_REQUEST, format!("unsupported ifc_schema '{other}' (expected 'IFC4' or 'IFC4X3')")));
        }
    };
    let doc_guid = validate_label("doc_guid", &req.doc_guid, MAX_DESC_LEN)?;
    if req.element_id == 0 {
        return Err((StatusCode::BAD_REQUEST, "element_id must be within [1, 4294967295]".to_string()));
    }
    let (element_step_ref, elem_step_num) = parse_step_ref_num(&req.element_step_ref)?;
    let qto_name = validate_label("qto_name", &req.qto_name, MAX_LABEL_LEN)?;
    let method_of_measurement = match req.method_of_measurement {
        Some(m) => Some(validate_label("method_of_measurement", &m, MAX_LABEL_LEN)?),
        None => None,
    };
    let base_step_id = req.base_step_id.unwrap_or(1000);
    if base_step_id == 0 || base_step_id > 1_000_000_000 {
        return Err((StatusCode::BAD_REQUEST, "base_step_id must be within [1, 1000000000]".to_string()));
    }
    if req.quantities.is_empty() || req.quantities.len() > MAX_QUANTITIES {
        return Err((StatusCode::BAD_REQUEST, format!("quantities must contain 1..={MAX_QUANTITIES} entries")));
    }

    let total_new_ids = (req.quantities.len() as u64) + 2;
    let last_new_id = base_step_id + total_new_ids - 1;
    if elem_step_num >= base_step_id && elem_step_num <= last_new_id {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("element_step_ref '{element_step_ref}' collides with generated STEP IDs #{base_step_id}..=#{last_new_id}"),
        ));
    }

    let mut seen_names: HashSet<String> = HashSet::with_capacity(req.quantities.len());
    let mut step = String::new();
    let mut q_refs: Vec<String> = Vec::with_capacity(req.quantities.len());
    let mut next_id = base_step_id;

    for (idx, q) in req.quantities.into_iter().enumerate() {
        let name = validate_label(&format!("quantities[{idx}].name"), &q.name, MAX_LABEL_LEN)?;
        if !seen_names.insert(name.clone()) {
            return Err((StatusCode::BAD_REQUEST, format!("duplicate quantity name '{name}' violates IFC UniqueQuantityNames rule")));
        }
        if q.kind.len() > 32 || q.kind.chars().any(|c| c.is_control()) {
            return Err((
                StatusCode::BAD_REQUEST,
                format!("quantities[{idx}].kind is invalid (expected length, area, volume, weight, time, count, or number)"),
            ));
        }
        let step_entity = match q.kind.as_str() {
            "length" => "IFCQUANTITYLENGTH",
            "area" => "IFCQUANTITYAREA",
            "volume" => "IFCQUANTITYVOLUME",
            "weight" => "IFCQUANTITYWEIGHT",
            "time" => "IFCQUANTITYTIME",
            "count" => "IFCQUANTITYCOUNT",
            "number" => {
                if schema == "IFC4" {
                    return Err((
                        StatusCode::BAD_REQUEST,
                        "quantity kind 'number' (IFCQUANTITYNUMBER) is only valid in IFC4X3, not IFC4".to_string(),
                    ));
                }
                "IFCQUANTITYNUMBER"
            }
            other => {
                return Err((
                    StatusCode::BAD_REQUEST,
                    format!("quantities[{idx}].kind '{other}' is invalid (expected length, area, volume, weight, time, count, or number)"),
                ));
            }
        };
        let value = check_finite_range(&format!("quantities[{idx}].value"), q.value, 0.0, 1e12)?;
        let desc_tok = match q.description {
            Some(d) => escape_step_string(&validate_label(&format!("quantities[{idx}].description"), &d, MAX_DESC_LEN)?),
            None => "$".to_string(),
        };
        let formula_tok = match q.formula {
            Some(f) => escape_step_string(&validate_label(&format!("quantities[{idx}].formula"), &f, MAX_DESC_LEN)?),
            None => "$".to_string(),
        };
        let id = next_id;
        next_id += 1;
        q_refs.push(format!("#{id}"));
        let _ = writeln!(step, "#{id}={step_entity}({},{desc_tok},$,{value:.6},{formula_tok});", escape_step_string(&name));
    }

    let qto_step_id = next_id;
    let rel_step_id = next_id + 1;
    let qto_global_id = deterministic_ifc_guid(&doc_guid, &format!("QTO:{qto_name}"), req.element_id);
    let rel_global_id = deterministic_ifc_guid(&doc_guid, &format!("REL_QTO:{qto_name}"), req.element_id);
    let method_tok = match method_of_measurement {
        Some(m) => escape_step_string(&m),
        None => "$".to_string(),
    };
    let _ = writeln!(
        step,
        "#{qto_step_id}=IFCELEMENTQUANTITY({},$,{},$,{method_tok},({}));",
        escape_step_string(&qto_global_id),
        escape_step_string(&qto_name),
        q_refs.join(",")
    );
    let _ = writeln!(
        step,
        "#{rel_step_id}=IFCRELDEFINESBYPROPERTIES({},$,$,$,({element_step_ref}),#{qto_step_id});",
        escape_step_string(&rel_global_id)
    );

    Ok(GenerateIfcQuantitySetResponse {
        ifc_schema: schema.to_string(),
        is_standard_qto_prefix: qto_name.starts_with("Qto_"),
        qto_name,
        qto_global_id,
        rel_global_id,
        element_step_ref,
        qto_step_ref: format!("#{qto_step_id}"),
        rel_step_ref: format!("#{rel_step_id}"),
        quantity_count: q_refs.len(),
        step_fragment: step,
    })
}

pub(crate) async fn post_studio_ifc_quantity_set(
    State(state): State<StudioState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    run_viewer_blocking(state, headers, body, generate_studio_ifc_quantity_set_inner).await
}
