//! Phase 40 — Deterministic IFC4/IFC4X3 GlobalId Generator & Validator, Curtain Wall / Facade
//! Parametric Grid Station Layout Calculator, MEP System Topology & Connectivity Graph Analyzer,
//! and 3D Dimension Chain Distance & Equality (EQ) Calculator (MCP Tools #117–#120):
//! 1. IFC4/IFC4X3 GlobalId Generator & Validator (`POST /api/studio/ifc/guid`)
//! 2. Parametric Grid Station Layout (`POST /api/studio/geometry/grid-stations`)
//! 3. MEP System Topology Analyzer (`POST /api/studio/mep/system-topology`)
//! 4. 3D Dimension Chain & EQ Calculator (`POST /api/studio/geometry/dimension-chain`)

use std::collections::HashSet;

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use revcraft_cloud_workshare::Role;
use revcraft_engineering::geom::curtain_stair::{GridLayout, compute_grid_stations};
use revcraft_rvt_writer::{
    DimensionReferenceSpec, DimensionSpec, MepSystemEdgeSpec, MepSystemSpec, analyze_mep_system_topology, deterministic_ifc_guid,
};
use serde::{Deserialize, Serialize};

use crate::{StudioState, require_studio_role};

const MAX_GUID_ITEMS: usize = 128;
const MAX_GRID_BAYS: usize = 512;
const MAX_MEP_MEMBERS: usize = 256;
const MAX_MEP_EDGES: usize = 512;
const MAX_DIM_POINTS: usize = 128;
const MAX_LABEL_LEN: usize = 64;
const MAX_DOC_GUID_LEN: usize = 128;

type ApiResult<T> = Result<T, (StatusCode, String)>;

fn check_finite_range(name: &str, v: f64, lo: f64, hi: f64) -> ApiResult<f64> {
    if !v.is_finite() || v < lo || v > hi {
        return Err((StatusCode::BAD_REQUEST, format!("{name} must be finite and within [{lo}, {hi}]")));
    }
    Ok(if v == 0.0 { 0.0 } else { v })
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

/// O(1) lookup for the buildingSMART IFC Base64 alphabet (`0-9A-Za-z_$`).
fn decode_ifc_b64_digit(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'A'..=b'Z' => Some(b - b'A' + 10),
        b'a'..=b'z' => Some(b - b'a' + 36),
        b'_' => Some(62),
        b'$' => Some(63),
        _ => None,
    }
}

/// Decode a 22-character buildingSMART IFC Base64 GlobalId into a hyphenated lowercase 36-character UUID string.
fn decode_ifc_guid_to_uuid(guid: &str) -> Result<String, &'static str> {
    let bytes = guid.as_bytes();
    if bytes.len() != 22 {
        return Err("IFC GlobalId must be exactly 22 ASCII characters");
    }
    let first = decode_ifc_b64_digit(bytes[0]).ok_or("character outside IFC base64 alphabet (0-9A-Za-z_$)")?;
    if first > 3 {
        return Err("leading IFC GlobalId character must be '0', '1', '2', or '3' (128-bit range)");
    }
    let mut val: u128 = first as u128;
    for &b in &bytes[1..] {
        let digit = decode_ifc_b64_digit(b).ok_or("character outside IFC base64 alphabet (0-9A-Za-z_$)")?;
        val = (val << 6) | (digit as u128);
    }
    let raw = val.to_be_bytes();
    Ok(format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        raw[0],
        raw[1],
        raw[2],
        raw[3],
        raw[4],
        raw[5],
        raw[6],
        raw[7],
        raw[8],
        raw[9],
        raw[10],
        raw[11],
        raw[12],
        raw[13],
        raw[14],
        raw[15]
    ))
}

// =============================================================================
// #117 — Deterministic IFC4/IFC4X3 22-Char Base64 GlobalId Generator & Validator
// =============================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct IfcGuidItemInput {
    pub tag: String,
    pub element_id: u32,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct GenerateIfcGuidRequest {
    #[serde(default)]
    pub doc_guid: Option<String>,
    #[serde(default)]
    pub items: Vec<IfcGuidItemInput>,
    #[serde(default)]
    pub validate_guids: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct GeneratedIfcGuidRow {
    pub tag: String,
    pub element_id: u32,
    pub ifc_guid: String,
    pub uuid: String,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct ValidatedIfcGuidRow {
    pub candidate: String,
    pub valid: bool,
    pub uuid: Option<String>,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct GenerateIfcGuidResponse {
    pub doc_guid: Option<String>,
    pub generated: Vec<GeneratedIfcGuidRow>,
    pub validations: Vec<ValidatedIfcGuidRow>,
}

pub(crate) fn generate_studio_ifc_guid_inner(req: GenerateIfcGuidRequest) -> ApiResult<GenerateIfcGuidResponse> {
    if req.items.is_empty() && req.validate_guids.is_empty() {
        return Err((StatusCode::BAD_REQUEST, "must provide at least one entry in 'items' or 'validate_guids'".to_string()));
    }
    if req.items.len() > MAX_GUID_ITEMS {
        return Err((StatusCode::BAD_REQUEST, format!("items exceeds maximum of {MAX_GUID_ITEMS}")));
    }
    if req.validate_guids.len() > MAX_GUID_ITEMS {
        return Err((StatusCode::BAD_REQUEST, format!("validate_guids exceeds maximum of {MAX_GUID_ITEMS}")));
    }

    let doc_guid = match req.doc_guid {
        Some(raw) => {
            if req.items.is_empty() {
                return Err((StatusCode::BAD_REQUEST, "doc_guid is only valid when 'items' is non-empty".to_string()));
            }
            Some(validate_label("doc_guid", &raw, MAX_DOC_GUID_LEN)?)
        }
        None => None,
    };
    if !req.items.is_empty() && doc_guid.is_none() {
        return Err((StatusCode::BAD_REQUEST, "doc_guid is required when 'items' is non-empty".to_string()));
    }

    let mut generated = Vec::with_capacity(req.items.len());
    if let Some(ref dg) = doc_guid {
        for (idx, item) in req.items.iter().enumerate() {
            let tag = validate_label(&format!("items[{idx}].tag"), &item.tag, MAX_LABEL_LEN)?;
            if item.element_id == 0 {
                return Err((StatusCode::BAD_REQUEST, format!("items[{idx}].element_id must be >= 1")));
            }
            let ifc_guid = deterministic_ifc_guid(dg, &tag, item.element_id);
            let uuid = decode_ifc_guid_to_uuid(&ifc_guid)
                .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("generated invalid IFC GUID: {e}")))?;
            generated.push(GeneratedIfcGuidRow { tag, element_id: item.element_id, ifc_guid, uuid });
        }
    }

    let mut validations = Vec::with_capacity(req.validate_guids.len());
    for (idx, cand) in req.validate_guids.iter().enumerate() {
        if cand.len() > MAX_LABEL_LEN {
            return Err((StatusCode::BAD_REQUEST, format!("validate_guids[{idx}] exceeds maximum length of {MAX_LABEL_LEN} bytes")));
        }
        if cand.chars().any(|c| c.is_control()) {
            return Err((StatusCode::BAD_REQUEST, format!("validate_guids[{idx}] contains control characters")));
        }
        match decode_ifc_guid_to_uuid(cand) {
            Ok(uuid) => validations.push(ValidatedIfcGuidRow { candidate: cand.clone(), valid: true, uuid: Some(uuid), reason: None }),
            Err(reason) => validations.push(ValidatedIfcGuidRow {
                candidate: cand.clone(),
                valid: false,
                uuid: None,
                reason: Some(reason.to_string()),
            }),
        }
    }

    Ok(GenerateIfcGuidResponse { doc_guid, generated, validations })
}

pub(crate) async fn post_studio_generate_ifc_guid(
    State(state): State<StudioState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    run_viewer_blocking(state, headers, body, generate_studio_ifc_guid_inner).await
}

// =============================================================================
// #118 — Curtain Wall / Facade Parametric Grid Station Layout Calculator
// =============================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ComputeGridStationsRequest {
    pub span_m: f64,
    pub layout: String,
    #[serde(default)]
    pub count: Option<usize>,
    #[serde(default)]
    pub spacing_m: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct ComputeGridStationsResponse {
    pub span_m: f64,
    pub layout: String,
    pub bay_count: usize,
    pub stations_m: Vec<f64>,
    pub bay_widths_m: Vec<f64>,
    pub min_bay_width_m: f64,
    pub max_bay_width_m: f64,
    pub is_uniform: bool,
}

pub(crate) fn compute_studio_grid_stations_inner(req: ComputeGridStationsRequest) -> ApiResult<ComputeGridStationsResponse> {
    let span_m = check_finite_range("span_m", req.span_m, 0.05, 10_000.0)?;
    let layout_norm = validate_label("layout", &req.layout, 32)?.to_ascii_lowercase();

    let (canonical_layout, grid_layout) = match layout_norm.as_str() {
        "fixed_number" => {
            if req.spacing_m.is_some() {
                return Err((StatusCode::BAD_REQUEST, "spacing_m is not valid for layout 'fixed_number'; provide 'count'".to_string()));
            }
            let n = req.count.ok_or_else(|| (StatusCode::BAD_REQUEST, "count is required for layout 'fixed_number'".to_string()))?;
            if n == 0 || n > MAX_GRID_BAYS {
                return Err((StatusCode::BAD_REQUEST, format!("count must be within [1, {MAX_GRID_BAYS}]")));
            }
            ("fixed_number".to_string(), GridLayout::FixedNumber(n))
        }
        "maximum_spacing" | "fixed_distance" => {
            if req.count.is_some() {
                return Err((StatusCode::BAD_REQUEST, format!("count is not valid for layout '{layout_norm}'; provide 'spacing_m'")));
            }
            let raw_s =
                req.spacing_m.ok_or_else(|| (StatusCode::BAD_REQUEST, format!("spacing_m is required for layout '{layout_norm}'")))?;
            let s = check_finite_range("spacing_m", raw_s, 0.05, 1_000.0)?;
            let est_bays = (span_m / s).ceil();
            if !est_bays.is_finite() || est_bays > MAX_GRID_BAYS as f64 {
                return Err((StatusCode::BAD_REQUEST, format!("span_m / spacing_m exceeds maximum of {MAX_GRID_BAYS} bays")));
            }
            if layout_norm == "maximum_spacing" {
                ("maximum_spacing".to_string(), GridLayout::MaximumSpacing(s))
            } else {
                ("fixed_distance".to_string(), GridLayout::FixedDistance(s))
            }
        }
        _ => {
            return Err((StatusCode::BAD_REQUEST, "layout must be 'fixed_number', 'maximum_spacing', or 'fixed_distance'".to_string()));
        }
    };

    let stations_m = compute_grid_stations(span_m, grid_layout);
    if stations_m.len() < 2 || stations_m.iter().any(|v| !v.is_finite()) {
        return Err((StatusCode::BAD_REQUEST, "computed grid stations are invalid or non-finite".to_string()));
    }
    if stations_m.len() - 1 > MAX_GRID_BAYS {
        return Err((StatusCode::BAD_REQUEST, format!("computed grid bay count exceeds maximum of {MAX_GRID_BAYS}")));
    }
    let mut bay_widths_m = Vec::with_capacity(stations_m.len() - 1);
    let mut min_w = f64::INFINITY;
    let mut max_w = f64::NEG_INFINITY;
    for pair in stations_m.windows(2) {
        let w = pair[1] - pair[0];
        if !w.is_finite() || w <= 0.0 {
            return Err((StatusCode::BAD_REQUEST, "computed grid bay width is invalid or degenerate".to_string()));
        }
        min_w = min_w.min(w);
        max_w = max_w.max(w);
        bay_widths_m.push(w);
    }
    let is_uniform = (max_w - min_w) <= 1e-6;

    Ok(ComputeGridStationsResponse {
        span_m,
        layout: canonical_layout,
        bay_count: bay_widths_m.len(),
        stations_m,
        bay_widths_m,
        min_bay_width_m: min_w,
        max_bay_width_m: max_w,
        is_uniform,
    })
}

pub(crate) async fn post_studio_compute_grid_stations(
    State(state): State<StudioState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    run_viewer_blocking(state, headers, body, compute_studio_grid_stations_inner).await
}

// =============================================================================
// #119 — MEP System Topology & Connectivity Graph Analyzer
// =============================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct MepTopologyEdgeInput {
    pub from_element_id: u32,
    pub to_element_id: u32,
    #[serde(default)]
    pub flow_l_s: Option<f64>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AnalyzeMepTopologyRequest {
    pub system_id: u32,
    pub name: String,
    pub member_ids: Vec<u32>,
    #[serde(default)]
    pub edges: Vec<MepTopologyEdgeInput>,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct AnalyzeMepTopologyResponse {
    pub system_id: u32,
    pub name: String,
    pub member_count: usize,
    pub edge_count: usize,
    pub connected_components: usize,
    pub orphan_member_ids: Vec<u32>,
    pub has_cycle: bool,
    pub is_fully_connected: bool,
    pub is_connected_tree: bool,
    pub total_edge_flow_l_s: f64,
}

pub(crate) fn analyze_studio_mep_topology_inner(req: AnalyzeMepTopologyRequest) -> ApiResult<AnalyzeMepTopologyResponse> {
    if req.system_id == 0 {
        return Err((StatusCode::BAD_REQUEST, "system_id must be >= 1".to_string()));
    }
    let name = validate_label("name", &req.name, MAX_LABEL_LEN)?;
    if req.member_ids.is_empty() {
        return Err((StatusCode::BAD_REQUEST, "member_ids must contain at least 1 element ID".to_string()));
    }
    if req.member_ids.len() > MAX_MEP_MEMBERS {
        return Err((StatusCode::BAD_REQUEST, format!("member_ids exceeds maximum of {MAX_MEP_MEMBERS}")));
    }
    if req.edges.len() > MAX_MEP_EDGES {
        return Err((StatusCode::BAD_REQUEST, format!("edges exceeds maximum of {MAX_MEP_EDGES}")));
    }

    let mut member_set = HashSet::with_capacity(req.member_ids.len());
    for (idx, &mid) in req.member_ids.iter().enumerate() {
        if mid == 0 {
            return Err((StatusCode::BAD_REQUEST, format!("member_ids[{idx}] must be >= 1")));
        }
        if !member_set.insert(mid) {
            return Err((StatusCode::BAD_REQUEST, format!("duplicate member_id {mid} in member_ids")));
        }
    }

    let mut seen_edges: HashSet<(u32, u32)> = HashSet::with_capacity(req.edges.len());
    let mut edges = Vec::with_capacity(req.edges.len());
    for (idx, e) in req.edges.iter().enumerate() {
        if e.from_element_id == 0 || e.to_element_id == 0 {
            return Err((StatusCode::BAD_REQUEST, format!("edges[{idx}] element IDs must be >= 1")));
        }
        if e.from_element_id == e.to_element_id {
            return Err((StatusCode::BAD_REQUEST, format!("edges[{idx}] self-loop on element {} is not allowed", e.from_element_id)));
        }
        if !member_set.contains(&e.from_element_id) || !member_set.contains(&e.to_element_id) {
            return Err((
                StatusCode::BAD_REQUEST,
                format!("edges[{idx}] connects element(s) not listed in member_ids ({} -> {})", e.from_element_id, e.to_element_id),
            ));
        }
        let undirected_pair = (e.from_element_id.min(e.to_element_id), e.from_element_id.max(e.to_element_id));
        if !seen_edges.insert(undirected_pair) {
            return Err((
                StatusCode::BAD_REQUEST,
                format!("edges[{idx}] duplicate or antiparallel edge between {} and {} is not allowed", e.from_element_id, e.to_element_id),
            ));
        }
        let flow_l_s = match e.flow_l_s {
            Some(f) => Some(check_finite_range(&format!("edges[{idx}].flow_l_s"), f, 0.0, 100_000.0)?),
            None => None,
        };
        edges.push(MepSystemEdgeSpec {
            system_id: req.system_id,
            from_element_id: e.from_element_id,
            from_port: 1,
            to_element_id: e.to_element_id,
            to_port: 2,
            flow_l_s,
        });
    }

    let system = MepSystemSpec {
        id: req.system_id,
        name: name.clone(),
        type_id: 1,
        member_ids: req.member_ids,
        design_flow_l_s: None,
        design_load_va: None,
        voltage_v: None,
    };

    let report = analyze_mep_system_topology(&system, &edges);
    if !report.total_edge_flow_l_s.is_finite() {
        return Err((StatusCode::BAD_REQUEST, "computed total_edge_flow_l_s is non-finite".to_string()));
    }
    let is_fully_connected = report.connected_components == 1;
    let is_connected_tree = is_fully_connected && !report.has_cycle;

    Ok(AnalyzeMepTopologyResponse {
        system_id: report.system_id,
        name,
        member_count: report.member_count,
        edge_count: report.edge_count,
        connected_components: report.connected_components,
        orphan_member_ids: report.orphan_member_ids,
        has_cycle: report.has_cycle,
        is_fully_connected,
        is_connected_tree,
        total_edge_flow_l_s: report.total_edge_flow_l_s,
    })
}

pub(crate) async fn post_studio_analyze_mep_topology(
    State(state): State<StudioState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    run_viewer_blocking(state, headers, body, analyze_studio_mep_topology_inner).await
}

// =============================================================================
// #120 — 3D Dimension Chain Distance & Equality (EQ) Calculator
// =============================================================================

fn default_eq_tolerance_m() -> f64 {
    0.001
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ComputeDimensionChainRequest {
    pub direction: [f64; 3],
    pub points_m: Vec<[f64; 3]>,
    #[serde(default = "default_eq_tolerance_m")]
    pub eq_tolerance_m: f64,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct ComputeDimensionChainResponse {
    pub unit_direction: [f64; 3],
    pub segment_count: usize,
    pub segment_distances_m: Vec<f64>,
    pub segment_distances_mm: Vec<f64>,
    pub cumulative_stations_m: Vec<f64>,
    pub total_length_m: f64,
    pub min_segment_m: f64,
    pub max_segment_m: f64,
    pub max_deviation_m: f64,
    pub is_equal_spacing: bool,
}

/// Compute projected 3D chain dimension segment distances and Revit EQ compliance.
/// Reference points must advance strictly monotonically along `direction` (signed consecutive
/// projection > 1e-6 m) so cumulative stations are strictly increasing and `total_length_m`
/// equals the net projected span from first to last reference.
pub(crate) fn compute_studio_dimension_chain_inner(req: ComputeDimensionChainRequest) -> ApiResult<ComputeDimensionChainResponse> {
    let dx = check_finite_range("direction[0]", req.direction[0], -1e6, 1e6)?;
    let dy = check_finite_range("direction[1]", req.direction[1], -1e6, 1e6)?;
    let dz = check_finite_range("direction[2]", req.direction[2], -1e6, 1e6)?;
    let norm = (dx * dx + dy * dy + dz * dz).sqrt();
    if !norm.is_finite() || norm < 1e-9 {
        return Err((StatusCode::BAD_REQUEST, "direction must be a non-zero finite 3D vector".to_string()));
    }
    let unit_direction = [dx / norm, dy / norm, dz / norm];

    let eq_tolerance_m = check_finite_range("eq_tolerance_m", req.eq_tolerance_m, 1e-6, 1.0)?;
    if req.points_m.len() < 2 {
        return Err((StatusCode::BAD_REQUEST, "points_m must contain at least 2 3D reference points".to_string()));
    }
    if req.points_m.len() > MAX_DIM_POINTS {
        return Err((StatusCode::BAD_REQUEST, format!("points_m exceeds maximum of {MAX_DIM_POINTS}")));
    }

    let mut refs = Vec::with_capacity(req.points_m.len());
    for (idx, p) in req.points_m.iter().enumerate() {
        let px = check_finite_range(&format!("points_m[{idx}][0]"), p[0], -1e6, 1e6)?;
        let py = check_finite_range(&format!("points_m[{idx}][1]"), p[1], -1e6, 1e6)?;
        let pz = check_finite_range(&format!("points_m[{idx}][2]"), p[2], -1e6, 1e6)?;
        refs.push(DimensionReferenceSpec { element_id: (idx + 1) as u32, point_m: [px, py, pz] });
    }

    for (idx, pair) in refs.windows(2).enumerate() {
        let a = pair[0].point_m;
        let b = pair[1].point_m;
        let signed_proj = (b[0] - a[0]) * unit_direction[0] + (b[1] - a[1]) * unit_direction[1] + (b[2] - a[2]) * unit_direction[2];
        if !signed_proj.is_finite() || signed_proj <= 1e-6 {
            return Err((
                StatusCode::BAD_REQUEST,
                format!(
                    "points_m[{idx}] -> points_m[{}] must advance strictly monotonically along direction (signed projection > 1e-6 m)",
                    idx + 1
                ),
            ));
        }
    }

    let segment_distances_m = DimensionSpec::compute_chain_distances_m(&refs, unit_direction)
        .map_err(|e| (StatusCode::BAD_REQUEST, format!("dimension chain error: {e}")))?;

    let mut segment_distances_mm = Vec::with_capacity(segment_distances_m.len());
    let mut cumulative_stations_m = Vec::with_capacity(segment_distances_m.len() + 1);
    cumulative_stations_m.push(0.0);
    let mut total_length_m = 0.0;
    let mut min_segment_m = f64::INFINITY;
    let mut max_segment_m = f64::NEG_INFINITY;

    for &d in &segment_distances_m {
        if !d.is_finite() || d <= 1e-9 {
            return Err((StatusCode::BAD_REQUEST, "computed segment distance must be finite and > 1e-9 m".to_string()));
        }
        total_length_m += d;
        min_segment_m = min_segment_m.min(d);
        max_segment_m = max_segment_m.max(d);
        segment_distances_mm.push(d * 1_000.0);
        cumulative_stations_m.push(total_length_m);
    }

    let max_deviation_m = max_segment_m - min_segment_m;
    let is_equal_spacing = max_deviation_m <= eq_tolerance_m;
    if !(total_length_m.is_finite() && min_segment_m.is_finite() && max_segment_m.is_finite() && max_deviation_m.is_finite()) {
        return Err((StatusCode::BAD_REQUEST, "computed dimension chain aggregates are non-finite".to_string()));
    }

    Ok(ComputeDimensionChainResponse {
        unit_direction,
        segment_count: segment_distances_m.len(),
        segment_distances_m,
        segment_distances_mm,
        cumulative_stations_m,
        total_length_m,
        min_segment_m,
        max_segment_m,
        max_deviation_m,
        is_equal_spacing,
    })
}

pub(crate) async fn post_studio_compute_dimension_chain(
    State(state): State<StudioState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    run_viewer_blocking(state, headers, body, compute_studio_dimension_chain_inner).await
}
