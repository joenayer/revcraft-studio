//! Phase 37 — Parametric Family Formula Dependency Solver, SAF v2.1.0 Structural Analytical
//! Frame Extractor, 2D/3D Polygon & Extrusion Analyzer, and IFC4 Geodetic Map Conversion
//! (MCP Tools #105–#108):
//! 1. Parametric Family Formula Dependency Solver (`POST /api/studio/formulas/solve`)
//! 2. SAF v2.1.0 Structural Analytical Frame Extractor (`POST /api/studio/structural/saf-model`)
//! 3. 2D/3D Architectural Polygon & Extrusion Analyzer (`POST /api/studio/geometry/polygon-analysis`)
//! 4. IFC4 / Revit Geodetic Map Conversion Engine (`POST /api/studio/coordination/map-conversion`)

use std::collections::BTreeMap;

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use revcraft_cloud_workshare::Role;
use revcraft_engineering::bim::formula::{eval_formula, solve_formulas};
use revcraft_engineering::bridge::rvt_writer_to_bim_model;
use revcraft_engineering::geom::{PolyMesh, Vec2, point_in_polygon_2d, polygon_area_2d, polygon_perimeter_2d, polygon_signed_area_2d};
use revcraft_engineering::saf::{extract_saf_model, saf_to_csv_bundle, saf_to_markdown};
use serde::{Deserialize, Serialize};

use crate::{StudioState, require_studio_role};

const MAX_COORD_M: f64 = 10_000.0;
const MAX_MAP_COORD_M: f64 = 25_000_000.0;
const MAX_FORMULA_ENTRIES: usize = 128;
const MAX_FORMULA_LEN: usize = 512;
const MAX_PARAM_NAME_LEN: usize = 64;
const MAX_POLY_VERTICES: usize = 256;
const MAX_QUERY_POINTS: usize = 256;
const MAX_MAP_POINTS: usize = 256;

fn default_snap_tol_m() -> f64 {
    0.05
}

fn default_support_type() -> String {
    "Pinned".to_string()
}

fn default_crs_name() -> String {
    "EPSG:32618".to_string()
}

fn default_one() -> f64 {
    1.0
}

fn check_finite_range(name: &str, v: f64, lo: f64, hi: f64) -> Result<f64, (StatusCode, String)> {
    if !v.is_finite() || v < lo || v > hi {
        return Err((StatusCode::BAD_REQUEST, format!("{name} must be finite and within [{lo}, {hi}]")));
    }
    Ok(v)
}

fn parse_json_body<T: serde::de::DeserializeOwned>(body: &[u8]) -> Result<T, (StatusCode, String)> {
    serde_json::from_slice(body).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid JSON request body: {e}")))
}

// =============================================================================
// #105 — Parametric Family Formula Dependency Solver
// =============================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SolveFormulasRequest {
    #[serde(default)]
    pub values: BTreeMap<String, f64>,
    #[serde(default)]
    pub formulas: BTreeMap<String, String>,
    #[serde(default)]
    pub eval_expr: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct SolveFormulasResponse {
    pub formula_count: usize,
    pub resolved_count: usize,
    pub resolved_values: BTreeMap<String, f64>,
    pub eval_result: Option<f64>,
}

pub(crate) fn solve_studio_family_formulas_inner(req: SolveFormulasRequest) -> Result<SolveFormulasResponse, (StatusCode, String)> {
    if req.values.len() > MAX_FORMULA_ENTRIES {
        return Err((StatusCode::BAD_REQUEST, format!("values exceeds maximum of {MAX_FORMULA_ENTRIES} entries")));
    }
    if req.formulas.len() > MAX_FORMULA_ENTRIES {
        return Err((StatusCode::BAD_REQUEST, format!("formulas exceeds maximum of {MAX_FORMULA_ENTRIES} entries")));
    }
    let mut values = BTreeMap::new();
    for (k, v) in req.values {
        let name = k.trim();
        if name.is_empty() || name.len() > MAX_PARAM_NAME_LEN {
            return Err((StatusCode::BAD_REQUEST, format!("parameter name must be 1..={MAX_PARAM_NAME_LEN} bytes")));
        }
        if !v.is_finite() {
            return Err((StatusCode::BAD_REQUEST, format!("value for '{name}' must be finite")));
        }
        if values.contains_key(name) {
            return Err((StatusCode::BAD_REQUEST, format!("duplicate parameter name '{name}' after trimming")));
        }
        values.insert(name.to_string(), v);
    }
    let mut formulas = BTreeMap::new();
    for (k, expr) in req.formulas {
        let name = k.trim();
        if name.is_empty() || name.len() > MAX_PARAM_NAME_LEN {
            return Err((StatusCode::BAD_REQUEST, format!("formula name must be 1..={MAX_PARAM_NAME_LEN} bytes")));
        }
        let expr_trimmed = expr.trim();
        if expr_trimmed.is_empty() || expr_trimmed.len() > MAX_FORMULA_LEN {
            return Err((StatusCode::BAD_REQUEST, format!("formula '{name}' must be 1..={MAX_FORMULA_LEN} bytes")));
        }
        if formulas.contains_key(name) {
            return Err((StatusCode::BAD_REQUEST, format!("duplicate formula name '{name}' after trimming")));
        }
        formulas.insert(name.to_string(), expr_trimmed.to_string());
    }
    let eval_expr = match req.eval_expr {
        Some(e) => {
            let trimmed = e.trim();
            if trimmed.is_empty() || trimmed.len() > MAX_FORMULA_LEN {
                return Err((StatusCode::BAD_REQUEST, format!("eval_expr must be 1..={MAX_FORMULA_LEN} bytes")));
            }
            Some(trimmed.to_string())
        }
        None => None,
    };

    if formulas.is_empty() && eval_expr.is_none() {
        return Err((StatusCode::BAD_REQUEST, "provide at least one formula or eval_expr".to_string()));
    }

    solve_formulas(&formulas, &mut values).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
    for (name, v) in &values {
        if !v.is_finite() {
            return Err((StatusCode::BAD_REQUEST, format!("resolved value for '{name}' is non-finite")));
        }
    }
    let eval_result = match eval_expr {
        Some(expr) => {
            let res = eval_formula(&expr, &values).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            if !res.is_finite() {
                return Err((StatusCode::BAD_REQUEST, "eval_expr produced a non-finite result".to_string()));
            }
            Some(res)
        }
        None => None,
    };

    Ok(SolveFormulasResponse { formula_count: formulas.len(), resolved_count: values.len(), resolved_values: values, eval_result })
}

pub(crate) async fn post_studio_solve_formulas(State(state): State<StudioState>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    if let Err((st, msg)) = require_studio_role(&state, &headers, Role::Viewer) {
        return (st, Json(serde_json::json!({ "error": msg }))).into_response();
    }
    let req: SolveFormulasRequest = match parse_json_body(&body) {
        Ok(r) => r,
        Err((st, msg)) => return (st, Json(serde_json::json!({ "error": msg }))).into_response(),
    };
    match tokio::task::spawn_blocking(move || solve_studio_family_formulas_inner(req)).await {
        Ok(Ok(res)) => (StatusCode::OK, Json(res)).into_response(),
        Ok(Err((st, msg))) => (st, Json(serde_json::json!({ "error": msg }))).into_response(),
        Err(e) => {
            (StatusCode::INTERNAL_SERVER_ERROR, Json(serde_json::json!({ "error": format!("worker panicked: {e}") }))).into_response()
        }
    }
}

// =============================================================================
// #106 — SAF v2.1.0 Structural Analytical Frame Extractor
// =============================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ExtractSafModelRequest {
    #[serde(default = "default_snap_tol_m")]
    pub snap_tol_m: f64,
    #[serde(default = "default_support_type")]
    pub support_type: String,
    #[serde(default)]
    pub include_csv_bundle: bool,
    #[serde(default)]
    pub include_markdown: bool,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct ExtractSafModelResponse {
    pub project: String,
    pub saf_version: String,
    pub units: String,
    pub snap_tol_m: f64,
    pub snapped_merges: usize,
    pub support_type: String,
    pub node_count: usize,
    pub material_count: usize,
    pub cross_section_count: usize,
    pub curve_member_count: usize,
    pub surface_member_count: usize,
    pub point_support_count: usize,
    pub load_case_count: usize,
    pub csv_bundle: Option<BTreeMap<String, String>>,
    pub markdown: Option<String>,
}

pub(crate) fn extract_studio_saf_model_inner(
    writer: revcraft_rvt_writer::RvtWriter,
    req: ExtractSafModelRequest,
) -> Result<ExtractSafModelResponse, (StatusCode, String)> {
    let snap_tol_m = check_finite_range("snap_tol_m", req.snap_tol_m, 0.001, 0.50)?;
    if req.support_type.len() > 32 {
        return Err((StatusCode::BAD_REQUEST, "support_type exceeds maximum length of 32 bytes".to_string()));
    }
    let support_norm = match req.support_type.trim().to_ascii_lowercase().as_str() {
        "pinned" => "Pinned",
        "rigid" => "Rigid",
        "roller" => "Roller",
        other => {
            return Err((StatusCode::BAD_REQUEST, format!("unsupported support_type '{other}' (expected 'Pinned', 'Rigid', or 'Roller')")));
        }
    };
    let bim = rvt_writer_to_bim_model(&writer);
    let project = bim.project_name.clone();
    let saf = extract_saf_model(&bim, snap_tol_m, support_norm);
    let csv_bundle = if req.include_csv_bundle { Some(saf_to_csv_bundle(&saf)) } else { None };
    let markdown = if req.include_markdown { Some(saf_to_markdown(&saf)) } else { None };

    Ok(ExtractSafModelResponse {
        project,
        saf_version: saf.schema_version,
        units: saf.units,
        snap_tol_m: saf.snap_tolerance_m,
        snapped_merges: saf.snapped_merges,
        support_type: support_norm.to_string(),
        node_count: saf.point_connections.len(),
        material_count: saf.materials.len(),
        cross_section_count: saf.cross_sections.len(),
        curve_member_count: saf.curve_members.len(),
        surface_member_count: saf.surface_members.len(),
        point_support_count: saf.point_supports.len(),
        load_case_count: saf.load_cases.len(),
        csv_bundle,
        markdown,
    })
}

pub(crate) async fn post_studio_saf_model(State(state): State<StudioState>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    if let Err((st, msg)) = require_studio_role(&state, &headers, Role::Viewer) {
        return (st, Json(serde_json::json!({ "error": msg }))).into_response();
    }
    let req: ExtractSafModelRequest = match parse_json_body(&body) {
        Ok(r) => r,
        Err((st, msg)) => return (st, Json(serde_json::json!({ "error": msg }))).into_response(),
    };
    let writer_snapshot = match state.writer.read() {
        Ok(g) => g.clone(),
        Err(e) => {
            return (StatusCode::INTERNAL_SERVER_ERROR, Json(serde_json::json!({ "error": format!("model lock poisoned: {e}") })))
                .into_response();
        }
    };
    match tokio::task::spawn_blocking(move || extract_studio_saf_model_inner(writer_snapshot, req)).await {
        Ok(Ok(res)) => (StatusCode::OK, Json(res)).into_response(),
        Ok(Err((st, msg))) => (st, Json(serde_json::json!({ "error": msg }))).into_response(),
        Err(e) => {
            (StatusCode::INTERNAL_SERVER_ERROR, Json(serde_json::json!({ "error": format!("worker panicked: {e}") }))).into_response()
        }
    }
}

// =============================================================================
// #107 — 2D/3D Architectural Polygon & Extrusion Analyzer
// =============================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PolygonAnalysisRequest {
    pub vertices: Vec<[f64; 2]>,
    #[serde(default)]
    pub query_points: Vec<[f64; 2]>,
    #[serde(default)]
    pub extrude_height_m: Option<f64>,
    #[serde(default)]
    pub base_z_m: f64,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct PolygonExtrusionReport {
    pub base_z_m: f64,
    pub top_z_m: f64,
    pub vertices: usize,
    pub triangles: usize,
    pub watertight: bool,
    pub volume_m3: f64,
    pub surface_area_m2: f64,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct PolygonAnalysisResponse {
    pub vertex_count: usize,
    pub signed_area_m2: f64,
    pub area_m2: f64,
    pub perimeter_m: f64,
    pub winding: String,
    pub bbox_min: [f64; 2],
    pub bbox_max: [f64; 2],
    pub centroid: [f64; 2],
    pub query_results: Vec<bool>,
    pub extrusion: Option<PolygonExtrusionReport>,
}

pub(crate) fn analyze_studio_polygon_2d_inner(req: PolygonAnalysisRequest) -> Result<PolygonAnalysisResponse, (StatusCode, String)> {
    if req.vertices.len() < 3 {
        return Err((StatusCode::BAD_REQUEST, "vertices must contain at least 3 points".to_string()));
    }
    if req.vertices.len() > MAX_POLY_VERTICES {
        return Err((StatusCode::BAD_REQUEST, format!("vertices exceeds maximum of {MAX_POLY_VERTICES}")));
    }
    if req.query_points.len() > MAX_QUERY_POINTS {
        return Err((StatusCode::BAD_REQUEST, format!("query_points exceeds maximum of {MAX_QUERY_POINTS}")));
    }
    let base_z_m = check_finite_range("base_z_m", req.base_z_m, -500.0, 2_000.0)?;

    let mut poly = Vec::with_capacity(req.vertices.len());
    let (mut min_x, mut min_y, mut max_x, mut max_y) = (f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY);
    for (idx, pt) in req.vertices.iter().enumerate() {
        let x = check_finite_range(&format!("vertices[{idx}][0]"), pt[0], -MAX_COORD_M, MAX_COORD_M)?;
        let y = check_finite_range(&format!("vertices[{idx}][1]"), pt[1], -MAX_COORD_M, MAX_COORD_M)?;
        min_x = min_x.min(x);
        min_y = min_y.min(y);
        max_x = max_x.max(x);
        max_y = max_y.max(y);
        poly.push(Vec2::new(x, y));
    }

    let signed_area_m2 = polygon_signed_area_2d(&poly);
    let area_m2 = polygon_area_2d(&poly);
    if !area_m2.is_finite() || area_m2 <= 1e-8 {
        return Err((StatusCode::BAD_REQUEST, "polygon has degenerate (zero) area".to_string()));
    }
    let perimeter_m = polygon_perimeter_2d(&poly);
    let winding = if signed_area_m2 >= 0.0 { "CCW" } else { "CW" };

    // Exact 2D polygon shoelace centroid shifted relative to poly[0] for numerical stability
    let origin = poly[0];
    let mut cx_acc = 0.0;
    let mut cy_acc = 0.0;
    let n = poly.len();
    for i in 0..n {
        let a = poly[i];
        let b = poly[(i + 1) % n];
        let ax = a.x - origin.x;
        let ay = a.y - origin.y;
        let bx = b.x - origin.x;
        let by = b.y - origin.y;
        let cross = ax * by - bx * ay;
        cx_acc += (ax + bx) * cross;
        cy_acc += (ay + by) * cross;
    }
    let denom = 6.0 * signed_area_m2;
    let centroid = [origin.x + cx_acc / denom, origin.y + cy_acc / denom];

    let mut query_results = Vec::with_capacity(req.query_points.len());
    for (idx, qp) in req.query_points.iter().enumerate() {
        let x = check_finite_range(&format!("query_points[{idx}][0]"), qp[0], -MAX_COORD_M, MAX_COORD_M)?;
        let y = check_finite_range(&format!("query_points[{idx}][1]"), qp[1], -MAX_COORD_M, MAX_COORD_M)?;
        query_results.push(point_in_polygon_2d(Vec2::new(x, y), &poly));
    }

    let extrusion = match req.extrude_height_m {
        Some(h_raw) => {
            let h = check_finite_range("extrude_height_m", h_raw, 0.01, 500.0)?;
            let top_z_m = base_z_m + h;
            let mesh = PolyMesh::extrude_polygon_2d(&poly, base_z_m, top_z_m, "poly_extrusion");
            let inv = mesh.invariants();
            Some(PolygonExtrusionReport {
                base_z_m,
                top_z_m,
                vertices: inv.vertices,
                triangles: inv.triangles,
                watertight: inv.watertight,
                volume_m3: inv.volume,
                surface_area_m2: inv.surface_area,
            })
        }
        None => None,
    };

    Ok(PolygonAnalysisResponse {
        vertex_count: n,
        signed_area_m2,
        area_m2,
        perimeter_m,
        winding: winding.to_string(),
        bbox_min: [min_x, min_y],
        bbox_max: [max_x, max_y],
        centroid,
        query_results,
        extrusion,
    })
}

pub(crate) async fn post_studio_polygon_analysis(
    State(state): State<StudioState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    if let Err((st, msg)) = require_studio_role(&state, &headers, Role::Viewer) {
        return (st, Json(serde_json::json!({ "error": msg }))).into_response();
    }
    let req: PolygonAnalysisRequest = match parse_json_body(&body) {
        Ok(r) => r,
        Err((st, msg)) => return (st, Json(serde_json::json!({ "error": msg }))).into_response(),
    };
    match tokio::task::spawn_blocking(move || analyze_studio_polygon_2d_inner(req)).await {
        Ok(Ok(res)) => (StatusCode::OK, Json(res)).into_response(),
        Ok(Err((st, msg))) => (st, Json(serde_json::json!({ "error": msg }))).into_response(),
        Err(e) => {
            (StatusCode::INTERNAL_SERVER_ERROR, Json(serde_json::json!({ "error": format!("worker panicked: {e}") }))).into_response()
        }
    }
}

// =============================================================================
// #108 — IFC4 / Revit Shared Coordinates & Geodetic Map Conversion Engine
// =============================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct MapConversionRequest {
    pub direction: String,
    #[serde(default = "default_crs_name")]
    pub crs_name: String,
    #[serde(default)]
    pub eastings: f64,
    #[serde(default)]
    pub northings: f64,
    #[serde(default)]
    pub orthogonal_height: f64,
    #[serde(default = "default_one")]
    pub x_axis_abscissa: f64,
    #[serde(default)]
    pub x_axis_ordinate: f64,
    #[serde(default = "default_one")]
    pub scale: f64,
    pub points: Vec<[f64; 3]>,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct MapConversionResponse {
    pub direction: String,
    pub crs_name: String,
    pub scale: f64,
    pub unit_x_axis: [f64; 2],
    pub grid_rotation_deg: f64,
    pub point_count: usize,
    pub transformed_points: Vec<[f64; 3]>,
}

pub(crate) fn transform_studio_map_coordinates_inner(req: MapConversionRequest) -> Result<MapConversionResponse, (StatusCode, String)> {
    if req.direction.len() > 32 {
        return Err((StatusCode::BAD_REQUEST, "direction exceeds maximum length of 32 bytes".to_string()));
    }
    let dir_norm = req.direction.trim().to_ascii_lowercase();
    let is_forward = match dir_norm.as_str() {
        "local_to_map" => true,
        "map_to_local" => false,
        other => {
            return Err((StatusCode::BAD_REQUEST, format!("unsupported direction '{other}' (expected 'local_to_map' or 'map_to_local')")));
        }
    };
    let crs_name = req.crs_name.trim();
    if crs_name.is_empty() || crs_name.len() > 64 || crs_name.chars().any(|c| c.is_control()) {
        return Err((StatusCode::BAD_REQUEST, "crs_name must be 1..=64 printable bytes".to_string()));
    }
    if req.points.is_empty() {
        return Err((StatusCode::BAD_REQUEST, "points must contain at least 1 coordinate".to_string()));
    }
    if req.points.len() > MAX_MAP_POINTS {
        return Err((StatusCode::BAD_REQUEST, format!("points exceeds maximum of {MAX_MAP_POINTS}")));
    }

    let eastings = check_finite_range("eastings", req.eastings, -MAX_MAP_COORD_M, MAX_MAP_COORD_M)?;
    let northings = check_finite_range("northings", req.northings, -MAX_MAP_COORD_M, MAX_MAP_COORD_M)?;
    let orthogonal_height = check_finite_range("orthogonal_height", req.orthogonal_height, -10_000.0, 20_000.0)?;
    let ax = check_finite_range("x_axis_abscissa", req.x_axis_abscissa, -1_000.0, 1_000.0)?;
    let ay = check_finite_range("x_axis_ordinate", req.x_axis_ordinate, -1_000.0, 1_000.0)?;
    let norm = ax.hypot(ay);
    if !norm.is_finite() || norm <= 1e-9 {
        return Err((StatusCode::BAD_REQUEST, "x_axis_abscissa and x_axis_ordinate cannot both be zero".to_string()));
    }
    let cos_t = ax / norm;
    let sin_t = ay / norm;
    let scale = check_finite_range("scale", req.scale, 0.5, 2.0)?;

    let mut out = Vec::with_capacity(req.points.len());
    for (idx, pt) in req.points.iter().enumerate() {
        let p0 = check_finite_range(&format!("points[{idx}][0]"), pt[0], -MAX_MAP_COORD_M, MAX_MAP_COORD_M)?;
        let p1 = check_finite_range(&format!("points[{idx}][1]"), pt[1], -MAX_MAP_COORD_M, MAX_MAP_COORD_M)?;
        let p2 = check_finite_range(&format!("points[{idx}][2]"), pt[2], -50_000.0, 50_000.0)?;
        if is_forward {
            // ISO 16739-1 IfcMapConversion:
            // E = Eastings + Scale * (cos_t * x - sin_t * y)
            // N = Northings + Scale * (sin_t * x + cos_t * y)
            // H = OrthogonalHeight + z
            let e = eastings + scale * (cos_t * p0 - sin_t * p1);
            let n = northings + scale * (sin_t * p0 + cos_t * p1);
            let h = orthogonal_height + p2;
            out.push([e, n, h]);
        } else {
            let de = (p0 - eastings) / scale;
            let dn = (p1 - northings) / scale;
            let x = cos_t * de + sin_t * dn;
            let y = -sin_t * de + cos_t * dn;
            let z = p2 - orthogonal_height;
            out.push([x, y, z]);
        }
    }

    Ok(MapConversionResponse {
        direction: dir_norm,
        crs_name: crs_name.to_string(),
        scale,
        unit_x_axis: [cos_t, sin_t],
        grid_rotation_deg: sin_t.atan2(cos_t).to_degrees(),
        point_count: out.len(),
        transformed_points: out,
    })
}

pub(crate) async fn post_studio_map_conversion(State(state): State<StudioState>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    if let Err((st, msg)) = require_studio_role(&state, &headers, Role::Viewer) {
        return (st, Json(serde_json::json!({ "error": msg }))).into_response();
    }
    let req: MapConversionRequest = match parse_json_body(&body) {
        Ok(r) => r,
        Err((st, msg)) => return (st, Json(serde_json::json!({ "error": msg }))).into_response(),
    };
    match tokio::task::spawn_blocking(move || transform_studio_map_coordinates_inner(req)).await {
        Ok(Ok(res)) => (StatusCode::OK, Json(res)).into_response(),
        Ok(Err((st, msg))) => (st, Json(serde_json::json!({ "error": msg }))).into_response(),
        Err(e) => {
            (StatusCode::INTERNAL_SERVER_ERROR, Json(serde_json::json!({ "error": format!("worker panicked: {e}") }))).into_response()
        }
    }
}
