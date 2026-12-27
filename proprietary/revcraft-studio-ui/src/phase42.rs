//! Phase 42 — AISC / EC3 W-Shape Steel Section Properties, ASHRAE Equal-Friction
//! Duct Tree Sizer, Todini-Pilati GGA Looped Pipe & Pump Network Solver, and
//! IFC4 / IFC4X3 `IfcPropertySet` (`Pset_*Common`) STEP Generator & Validator
//! (MCP Tools #125–#128):
//! 1. W-Shape Steel Section Properties (`POST /api/studio/structural/w-shape-section`)
//! 2. ASHRAE Equal-Friction Duct Tree Sizer (`POST /api/studio/mep/duct-tree`)
//! 3. Looped Pipe & Pump Network GGA Solver (`POST /api/studio/mep/pipe-network`)
//! 4. IFC4 / IFC4X3 `IfcPropertySet` Generator (`POST /api/studio/ifc/property-set`)

use std::collections::HashSet;
use std::fmt::Write as _;

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use revcraft_cloud_workshare::Role;
use revcraft_engineering::bim::mep_network::{
    DuctPathSummary, DuctSegmentInput, DuctSegmentResult, DuctSizingOptions, HydraulicLink, HydraulicLinkKind, HydraulicNode,
    HydraulicNodeKind, LinkFlowResult, MepNetworkError, NodeHeadResult, PipeNetwork, PipeSolveOptions, size_ashrae_duct_tree,
    solve_pipe_network,
};
use revcraft_engineering::geom::wave2::WShapeSpec;
use revcraft_rvt_writer::deterministic_ifc_guid;
use serde::{Deserialize, Serialize};

use crate::{StudioState, require_studio_role};

const MAX_SECTIONS: usize = 64;
const MAX_DUCT_SEGMENTS: usize = 64;
const MAX_HYD_NODES: usize = 64;
const MAX_HYD_LINKS: usize = 128;
const MAX_PROPERTIES: usize = 64;
const MAX_LABEL_LEN: usize = 64;
const MAX_DESC_LEN: usize = 128;
const MAX_PROP_STR_LEN: usize = 256;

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

fn validate_enum_token<'a>(field: &str, raw: &'a str, allowed: &[&str], expected_desc: &str) -> ApiResult<&'a str> {
    if raw.len() > 32 || raw.chars().any(|c| c.is_control()) || !allowed.contains(&raw) {
        return Err((StatusCode::BAD_REQUEST, format!("{field} is invalid (expected {expected_desc})")));
    }
    Ok(raw)
}

fn map_mep_error(context: &str, err: MepNetworkError) -> (StatusCode, String) {
    let msg = match err {
        MepNetworkError::EmptyNetwork => format!("{context}: network has no nodes or links"),
        MepNetworkError::NoFixedHeadNode => format!("{context}: pipe network requires at least one reservoir (fixed-head) node"),
        MepNetworkError::DisconnectedComponent(_) => format!("{context}: network contains a disconnected component"),
        MepNetworkError::InvalidInput(_) => format!("{context}: invalid topology or hydraulic parameters"),
        MepNetworkError::SingularMatrix => format!("{context}: hydraulic system matrix is singular"),
        MepNetworkError::DidNotConverge { iterations } => {
            format!("{context}: solver did not converge within {iterations} iterations")
        }
    };
    (StatusCode::BAD_REQUEST, msg)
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
// 1. #125 AISC / Eurocode 3 W-Shape Steel Section Properties Calculator
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WShapeSectionItemReq {
    pub name: String,
    pub depth_d_m: f64,
    pub flange_width_bf_m: f64,
    pub flange_thickness_tf_m: f64,
    pub web_thickness_tw_m: f64,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WShapeSectionRequest {
    pub sections: Vec<WShapeSectionItemReq>,
}

#[derive(Debug, Serialize)]
pub struct WShapeSectionSummary {
    pub name: String,
    pub area_m2: f64,
    pub ix_m4: f64,
    pub iy_m4: f64,
    pub sx_m3: f64,
    pub sy_m3: f64,
    pub zx_m3: f64,
    pub rx_m: f64,
    pub ry_m: f64,
    pub flange_slenderness: f64,
    pub web_slenderness: f64,
    pub mass_kg_per_m: f64,
}

#[derive(Debug, Serialize)]
pub struct WShapeSectionResponse {
    pub section_count: usize,
    pub total_mass_kg_per_m: f64,
    pub sections: Vec<WShapeSectionSummary>,
}

pub(crate) fn compute_studio_w_shape_section_inner(req: WShapeSectionRequest) -> ApiResult<WShapeSectionResponse> {
    if req.sections.is_empty() || req.sections.len() > MAX_SECTIONS {
        return Err((StatusCode::BAD_REQUEST, format!("sections must contain 1..={MAX_SECTIONS} entries")));
    }

    let mut out = Vec::with_capacity(req.sections.len());
    let mut total_mass = 0.0_f64;

    for (idx, s) in req.sections.into_iter().enumerate() {
        let name = validate_label(&format!("sections[{idx}].name"), &s.name, MAX_LABEL_LEN)?;
        let depth_d = check_finite_range(&format!("sections[{idx}].depth_d_m"), s.depth_d_m, 0.01, 5.0)?;
        let flange_width_bf = check_finite_range(&format!("sections[{idx}].flange_width_bf_m"), s.flange_width_bf_m, 0.01, 3.0)?;
        let flange_thickness_tf =
            check_finite_range(&format!("sections[{idx}].flange_thickness_tf_m"), s.flange_thickness_tf_m, 0.001, 0.5)?;
        let web_thickness_tw = check_finite_range(&format!("sections[{idx}].web_thickness_tw_m"), s.web_thickness_tw_m, 0.001, 0.5)?;

        if depth_d <= 2.0 * flange_thickness_tf + 1e-6 {
            return Err((
                StatusCode::BAD_REQUEST,
                format!("sections[{idx}] ('{name}') depth_d_m ({depth_d}) must exceed 2 * flange_thickness_tf_m"),
            ));
        }
        if flange_width_bf <= web_thickness_tw + 1e-6 {
            return Err((
                StatusCode::BAD_REQUEST,
                format!("sections[{idx}] ('{name}') flange_width_bf_m ({flange_width_bf}) must exceed web_thickness_tw_m"),
            ));
        }

        let spec = WShapeSpec { depth_d, flange_width_bf, flange_thickness_tf, web_thickness_tw };
        if spec.profile_2d().is_none() {
            return Err((StatusCode::BAD_REQUEST, format!("sections[{idx}] ('{name}') has invalid W-shape geometry")));
        }
        let props = spec.section_properties();
        let web_h = depth_d - 2.0 * flange_thickness_tf;
        let sx_m3 = props.ix_m4 / (depth_d * 0.5);
        let sy_m3 = props.iy_m4 / (flange_width_bf * 0.5);
        let zx_m3 = flange_width_bf * flange_thickness_tf * (depth_d - flange_thickness_tf) + web_thickness_tw * web_h * web_h * 0.25;
        let rx_m = (props.ix_m4 / props.area_m2).sqrt();
        let ry_m = (props.iy_m4 / props.area_m2).sqrt();
        let flange_slenderness = flange_width_bf / (2.0 * flange_thickness_tf);
        let web_slenderness = web_h / web_thickness_tw;
        total_mass += props.mass_kg_per_m;

        out.push(WShapeSectionSummary {
            name,
            area_m2: norm_zero(props.area_m2),
            ix_m4: norm_zero(props.ix_m4),
            iy_m4: norm_zero(props.iy_m4),
            sx_m3: norm_zero(sx_m3),
            sy_m3: norm_zero(sy_m3),
            zx_m3: norm_zero(zx_m3),
            rx_m: norm_zero(rx_m),
            ry_m: norm_zero(ry_m),
            flange_slenderness: norm_zero(flange_slenderness),
            web_slenderness: norm_zero(web_slenderness),
            mass_kg_per_m: norm_zero(props.mass_kg_per_m),
        });
    }

    Ok(WShapeSectionResponse { section_count: out.len(), total_mass_kg_per_m: norm_zero(total_mass), sections: out })
}

pub(crate) async fn post_studio_w_shape_section(State(state): State<StudioState>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    run_viewer_blocking(state, headers, body, compute_studio_w_shape_section_inner).await
}

// ---------------------------------------------------------------------------
// 2. #126 ASHRAE Equal-Friction Multi-Branch HVAC Duct Tree Sizer
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DuctTreeSegmentReq {
    pub id: String,
    #[serde(default)]
    pub parent: Option<String>,
    pub is_main: bool,
    pub airflow_m3_s: f64,
    pub length_m: f64,
    #[serde(default)]
    pub sum_c: Option<f64>,
    #[serde(default)]
    pub aspect_ratio: Option<f64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DuctTreeSizingRequest {
    pub segments: Vec<DuctTreeSegmentReq>,
    #[serde(default)]
    pub target_friction_pa_m: Option<f64>,
    #[serde(default)]
    pub terminal_static_pa: Option<f64>,
    #[serde(default)]
    pub max_main_velocity_m_s: Option<f64>,
    #[serde(default)]
    pub max_branch_velocity_m_s: Option<f64>,
    #[serde(default)]
    pub roughness_m: Option<f64>,
    #[serde(default)]
    pub increment_mm: Option<f64>,
}

#[derive(Debug, Serialize)]
pub struct DuctTreeSizingResponse {
    pub segment_count: usize,
    pub target_friction_pa_m: f64,
    pub terminal_static_pa: f64,
    pub critical_index_run: Vec<String>,
    pub fan_total_pressure_pa: f64,
    pub fan_discharge_velocity_pressure_pa: f64,
    pub fan_static_pressure_pa: f64,
    pub segments: Vec<DuctSegmentResult>,
    pub paths: Vec<DuctPathSummary>,
}

pub(crate) fn size_studio_ashrae_duct_tree_inner(req: DuctTreeSizingRequest) -> ApiResult<DuctTreeSizingResponse> {
    if req.segments.is_empty() || req.segments.len() > MAX_DUCT_SEGMENTS {
        return Err((StatusCode::BAD_REQUEST, format!("segments must contain 1..={MAX_DUCT_SEGMENTS} entries")));
    }

    let defaults = DuctSizingOptions::default();
    let opts = DuctSizingOptions {
        target_friction_pa_m: check_finite_range(
            "target_friction_pa_m",
            req.target_friction_pa_m.unwrap_or(defaults.target_friction_pa_m),
            0.05,
            50.0,
        )?,
        terminal_static_pa: check_finite_range(
            "terminal_static_pa",
            req.terminal_static_pa.unwrap_or(defaults.terminal_static_pa),
            0.0,
            2000.0,
        )?,
        max_main_velocity_m_s: check_finite_range(
            "max_main_velocity_m_s",
            req.max_main_velocity_m_s.unwrap_or(defaults.max_main_velocity_m_s),
            0.5,
            40.0,
        )?,
        max_branch_velocity_m_s: check_finite_range(
            "max_branch_velocity_m_s",
            req.max_branch_velocity_m_s.unwrap_or(defaults.max_branch_velocity_m_s),
            0.5,
            30.0,
        )?,
        roughness_m: check_finite_range("roughness_m", req.roughness_m.unwrap_or(defaults.roughness_m), 1e-6, 0.05)?,
        increment_mm: check_finite_range("increment_mm", req.increment_mm.unwrap_or(defaults.increment_mm), 1.0, 200.0)?,
    };

    let mut seen_ids: HashSet<String> = HashSet::with_capacity(req.segments.len());
    let mut inputs = Vec::with_capacity(req.segments.len());
    for (idx, seg) in req.segments.into_iter().enumerate() {
        let id = validate_label(&format!("segments[{idx}].id"), &seg.id, MAX_LABEL_LEN)?;
        if !seen_ids.insert(id.clone()) {
            return Err((StatusCode::BAD_REQUEST, format!("duplicate duct segment id '{id}'")));
        }
        let parent = match seg.parent {
            Some(p) => {
                let p_clean = validate_label(&format!("segments[{idx}].parent"), &p, MAX_LABEL_LEN)?;
                if p_clean == id {
                    return Err((StatusCode::BAD_REQUEST, format!("segments[{idx}] ('{id}') cannot be its own parent")));
                }
                Some(p_clean)
            }
            None => None,
        };
        let airflow_m3_s = check_finite_range(&format!("segments[{idx}].airflow_m3_s"), seg.airflow_m3_s, 1e-4, 500.0)?;
        let length_m = check_finite_range(&format!("segments[{idx}].length_m"), seg.length_m, 0.01, 5000.0)?;
        let sum_c = check_finite_range(&format!("segments[{idx}].sum_c"), seg.sum_c.unwrap_or(0.0), 0.0, 100.0)?;
        let aspect_ratio = check_finite_range(&format!("segments[{idx}].aspect_ratio"), seg.aspect_ratio.unwrap_or(1.5), 1.0, 4.0)?;
        inputs.push(DuctSegmentInput { id, parent, is_main: seg.is_main, airflow_m3_s, length_m, sum_c, aspect_ratio });
    }

    for (idx, seg) in inputs.iter().enumerate() {
        if let Some(ref p) = seg.parent
            && !seen_ids.contains(p)
        {
            return Err((StatusCode::BAD_REQUEST, format!("segments[{idx}] references unknown parent '{p}'")));
        }
    }

    let rep = size_ashrae_duct_tree(&inputs, &opts).map_err(|e| map_mep_error("ASHRAE duct tree sizing", e))?;
    Ok(DuctTreeSizingResponse {
        segment_count: rep.segments.len(),
        target_friction_pa_m: norm_zero(rep.target_friction_pa_m),
        terminal_static_pa: norm_zero(rep.terminal_static_pa),
        critical_index_run: rep.critical_index_run,
        fan_total_pressure_pa: norm_zero(rep.fan_total_pressure_pa),
        fan_discharge_velocity_pressure_pa: norm_zero(rep.fan_discharge_velocity_pressure_pa),
        fan_static_pressure_pa: norm_zero(rep.fan_static_pressure_pa),
        segments: rep.segments,
        paths: rep.paths,
    })
}

pub(crate) async fn post_studio_duct_tree(State(state): State<StudioState>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    run_viewer_blocking(state, headers, body, size_studio_ashrae_duct_tree_inner).await
}

// ---------------------------------------------------------------------------
// 3. #127 Todini-Pilati Global Gradient Algorithm (GGA) Pipe Network Solver
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HydraulicNodeReq {
    pub id: String,
    pub kind: String,
    #[serde(default)]
    pub fixed_head_m: Option<f64>,
    #[serde(default)]
    pub demand_m3_s: Option<f64>,
    #[serde(default)]
    pub elevation_m: Option<f64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HydraulicLinkReq {
    pub id: String,
    pub from: String,
    pub to: String,
    pub kind: String,
    #[serde(default)]
    pub length_m: Option<f64>,
    #[serde(default)]
    pub diameter_m: Option<f64>,
    #[serde(default)]
    pub roughness_m: Option<f64>,
    #[serde(default)]
    pub minor_loss_k: Option<f64>,
    #[serde(default)]
    pub shutoff_head_m: Option<f64>,
    #[serde(default)]
    pub resistance_r: Option<f64>,
    #[serde(default)]
    pub exponent_n: Option<f64>,
    #[serde(default)]
    pub speed_ratio: Option<f64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PipeNetworkSolveRequest {
    pub nodes: Vec<HydraulicNodeReq>,
    pub links: Vec<HydraulicLinkReq>,
    #[serde(default)]
    pub max_iterations: Option<usize>,
    #[serde(default)]
    pub head_tol_m: Option<f64>,
}

#[derive(Debug, Serialize)]
pub struct PipeNetworkSolveResponse {
    pub converged: bool,
    pub iterations: usize,
    pub node_count: usize,
    pub link_count: usize,
    pub max_head_delta_m: f64,
    pub max_flow_delta_m3_s: f64,
    pub max_mass_residual_m3_s: f64,
    pub nodes: Vec<NodeHeadResult>,
    pub links: Vec<LinkFlowResult>,
}

pub(crate) fn solve_studio_pipe_network_inner(req: PipeNetworkSolveRequest) -> ApiResult<PipeNetworkSolveResponse> {
    if req.nodes.is_empty() || req.nodes.len() > MAX_HYD_NODES {
        return Err((StatusCode::BAD_REQUEST, format!("nodes must contain 1..={MAX_HYD_NODES} entries")));
    }
    if req.links.is_empty() || req.links.len() > MAX_HYD_LINKS {
        return Err((StatusCode::BAD_REQUEST, format!("links must contain 1..={MAX_HYD_LINKS} entries")));
    }

    let mut opts = PipeSolveOptions::default();
    if let Some(mi) = req.max_iterations {
        if mi == 0 || mi > 500 {
            return Err((StatusCode::BAD_REQUEST, "max_iterations must be within [1, 500]".to_string()));
        }
        opts.max_iterations = mi;
    }
    if let Some(ht) = req.head_tol_m {
        opts.head_tol_m = check_finite_range("head_tol_m", ht, 1e-8, 1e-1)?;
    }

    let mut seen_nodes: HashSet<String> = HashSet::with_capacity(req.nodes.len());
    let mut nodes = Vec::with_capacity(req.nodes.len());
    for (idx, n) in req.nodes.into_iter().enumerate() {
        let id = validate_label(&format!("nodes[{idx}].id"), &n.id, MAX_LABEL_LEN)?;
        if !seen_nodes.insert(id.clone()) {
            return Err((StatusCode::BAD_REQUEST, format!("duplicate hydraulic node id '{id}'")));
        }
        let kind_tok =
            validate_enum_token(&format!("nodes[{idx}].kind"), &n.kind, &["reservoir", "junction"], "'reservoir' or 'junction'")?;
        let kind = match kind_tok {
            "reservoir" => {
                if n.demand_m3_s.is_some() || n.elevation_m.is_some() {
                    return Err((
                        StatusCode::BAD_REQUEST,
                        format!("nodes[{idx}] ('{id}') reservoir must not specify demand_m3_s or elevation_m"),
                    ));
                }
                let Some(fh) = n.fixed_head_m else {
                    return Err((StatusCode::BAD_REQUEST, format!("nodes[{idx}] ('{id}') reservoir requires fixed_head_m")));
                };
                HydraulicNodeKind::Reservoir {
                    fixed_head_m: check_finite_range(&format!("nodes[{idx}].fixed_head_m"), fh, -1000.0, 5000.0)?,
                }
            }
            _ => {
                if n.fixed_head_m.is_some() {
                    return Err((StatusCode::BAD_REQUEST, format!("nodes[{idx}] ('{id}') junction must not specify fixed_head_m")));
                }
                let demand_m3_s = check_finite_range(&format!("nodes[{idx}].demand_m3_s"), n.demand_m3_s.unwrap_or(0.0), -10.0, 10.0)?;
                let elevation_m = check_finite_range(&format!("nodes[{idx}].elevation_m"), n.elevation_m.unwrap_or(0.0), -1000.0, 5000.0)?;
                HydraulicNodeKind::Junction { demand_m3_s, elevation_m }
            }
        };
        nodes.push(HydraulicNode { id, kind });
    }

    let mut seen_links: HashSet<String> = HashSet::with_capacity(req.links.len());
    let mut links = Vec::with_capacity(req.links.len());
    for (idx, l) in req.links.into_iter().enumerate() {
        let id = validate_label(&format!("links[{idx}].id"), &l.id, MAX_LABEL_LEN)?;
        if !seen_links.insert(id.clone()) {
            return Err((StatusCode::BAD_REQUEST, format!("duplicate hydraulic link id '{id}'")));
        }
        let from = validate_label(&format!("links[{idx}].from"), &l.from, MAX_LABEL_LEN)?;
        let to = validate_label(&format!("links[{idx}].to"), &l.to, MAX_LABEL_LEN)?;
        if from == to {
            return Err((StatusCode::BAD_REQUEST, format!("links[{idx}] ('{id}') self-loop on '{from}' is not allowed")));
        }
        if !seen_nodes.contains(&from) {
            return Err((StatusCode::BAD_REQUEST, format!("links[{idx}] references unknown 'from' node '{from}'")));
        }
        if !seen_nodes.contains(&to) {
            return Err((StatusCode::BAD_REQUEST, format!("links[{idx}] references unknown 'to' node '{to}'")));
        }
        let link_kind_tok = validate_enum_token(&format!("links[{idx}].kind"), &l.kind, &["pipe", "pump"], "'pipe' or 'pump'")?;
        let kind = match link_kind_tok {
            "pipe" => {
                if l.shutoff_head_m.is_some() || l.resistance_r.is_some() || l.exponent_n.is_some() || l.speed_ratio.is_some() {
                    return Err((StatusCode::BAD_REQUEST, format!("links[{idx}] ('{id}') pipe must not specify pump parameters")));
                }
                let Some(len) = l.length_m else {
                    return Err((StatusCode::BAD_REQUEST, format!("links[{idx}] ('{id}') pipe requires length_m")));
                };
                let Some(dia) = l.diameter_m else {
                    return Err((StatusCode::BAD_REQUEST, format!("links[{idx}] ('{id}') pipe requires diameter_m")));
                };
                let length_m = check_finite_range(&format!("links[{idx}].length_m"), len, 0.01, 50_000.0)?;
                let diameter_m = check_finite_range(&format!("links[{idx}].diameter_m"), dia, 0.005, 5.0)?;
                let roughness_m = check_finite_range(&format!("links[{idx}].roughness_m"), l.roughness_m.unwrap_or(0.00015), 1e-7, 0.05)?;
                if roughness_m / diameter_m > 0.05 {
                    return Err((
                        StatusCode::BAD_REQUEST,
                        format!("links[{idx}] ('{id}') relative roughness (roughness_m / diameter_m) exceeds maximum 0.05"),
                    ));
                }
                let minor_loss_k = check_finite_range(&format!("links[{idx}].minor_loss_k"), l.minor_loss_k.unwrap_or(0.0), 0.0, 500.0)?;
                HydraulicLinkKind::Pipe { length_m, diameter_m, roughness_m, minor_loss_k }
            }
            _ => {
                if l.length_m.is_some() || l.diameter_m.is_some() || l.roughness_m.is_some() || l.minor_loss_k.is_some() {
                    return Err((StatusCode::BAD_REQUEST, format!("links[{idx}] ('{id}') pump must not specify pipe parameters")));
                }
                let Some(h0) = l.shutoff_head_m else {
                    return Err((StatusCode::BAD_REQUEST, format!("links[{idx}] ('{id}') pump requires shutoff_head_m")));
                };
                let Some(r) = l.resistance_r else {
                    return Err((StatusCode::BAD_REQUEST, format!("links[{idx}] ('{id}') pump requires resistance_r")));
                };
                HydraulicLinkKind::Pump {
                    shutoff_head_m: check_finite_range(&format!("links[{idx}].shutoff_head_m"), h0, 0.1, 1000.0)?,
                    resistance_r: check_finite_range(&format!("links[{idx}].resistance_r"), r, 1e-6, 1e9)?,
                    exponent_n: check_finite_range(&format!("links[{idx}].exponent_n"), l.exponent_n.unwrap_or(2.0), 1.0, 4.0)?,
                    speed_ratio: check_finite_range(&format!("links[{idx}].speed_ratio"), l.speed_ratio.unwrap_or(1.0), 0.1, 2.0)?,
                }
            }
        };
        links.push(HydraulicLink { id, from, to, kind });
    }

    let net = PipeNetwork { nodes, links };
    let rep = solve_pipe_network(&net, &opts).map_err(|e| map_mep_error("pipe network solver", e))?;
    Ok(PipeNetworkSolveResponse {
        converged: rep.converged,
        iterations: rep.iterations,
        node_count: rep.nodes.len(),
        link_count: rep.links.len(),
        max_head_delta_m: norm_zero(rep.max_head_delta_m),
        max_flow_delta_m3_s: norm_zero(rep.max_flow_delta_m3_s),
        max_mass_residual_m3_s: norm_zero(rep.max_mass_residual_m3_s),
        nodes: rep.nodes,
        links: rep.links,
    })
}

pub(crate) async fn post_studio_pipe_network(State(state): State<StudioState>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    run_viewer_blocking(state, headers, body, solve_studio_pipe_network_inner).await
}

// ---------------------------------------------------------------------------
// 4. #128 IFC4 / IFC4X3 IfcPropertySet (Pset_*Common) STEP Generator
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IfcPropertyItemReq {
    pub name: String,
    pub value_type: String,
    #[serde(default)]
    pub string_value: Option<String>,
    #[serde(default)]
    pub bool_value: Option<bool>,
    #[serde(default)]
    pub integer_value: Option<i64>,
    #[serde(default)]
    pub number_value: Option<f64>,
    #[serde(default)]
    pub description: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GenerateIfcPropertySetRequest {
    pub ifc_schema: String,
    pub doc_guid: String,
    pub element_id: u32,
    pub element_step_ref: String,
    pub pset_name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub base_step_id: Option<u64>,
    pub properties: Vec<IfcPropertyItemReq>,
}

#[derive(Debug, Serialize)]
pub struct GenerateIfcPropertySetResponse {
    pub ifc_schema: String,
    pub pset_name: String,
    pub is_standard_pset_prefix: bool,
    pub pset_global_id: String,
    pub rel_global_id: String,
    pub element_step_ref: String,
    pub pset_step_ref: String,
    pub rel_step_ref: String,
    pub property_count: usize,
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

pub(crate) fn generate_studio_ifc_property_set_inner(req: GenerateIfcPropertySetRequest) -> ApiResult<GenerateIfcPropertySetResponse> {
    let schema = validate_enum_token("ifc_schema", &req.ifc_schema, &["IFC4", "IFC4X3"], "'IFC4' or 'IFC4X3'")?;
    let doc_guid = validate_label("doc_guid", &req.doc_guid, MAX_DESC_LEN)?;
    if req.element_id == 0 {
        return Err((StatusCode::BAD_REQUEST, "element_id must be within [1, 4294967295]".to_string()));
    }
    let (element_step_ref, elem_step_num) = parse_step_ref_num(&req.element_step_ref)?;
    let pset_name = validate_label("pset_name", &req.pset_name, MAX_LABEL_LEN)?;
    let pset_desc_tok = match req.description {
        Some(d) => escape_step_string(&validate_label("description", &d, MAX_DESC_LEN)?),
        None => "$".to_string(),
    };
    let base_step_id = req.base_step_id.unwrap_or(1000);
    if base_step_id == 0 || base_step_id > 1_000_000_000 {
        return Err((StatusCode::BAD_REQUEST, "base_step_id must be within [1, 1000000000]".to_string()));
    }
    if req.properties.is_empty() || req.properties.len() > MAX_PROPERTIES {
        return Err((StatusCode::BAD_REQUEST, format!("properties must contain 1..={MAX_PROPERTIES} entries")));
    }

    let total_new_ids = (req.properties.len() as u64) + 2;
    let last_new_id = base_step_id + total_new_ids - 1;
    if elem_step_num >= base_step_id && elem_step_num <= last_new_id {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("element_step_ref '{element_step_ref}' collides with generated STEP IDs #{base_step_id}..=#{last_new_id}"),
        ));
    }

    let mut seen_names: HashSet<String> = HashSet::with_capacity(req.properties.len());
    let mut step = String::new();
    let mut p_refs: Vec<String> = Vec::with_capacity(req.properties.len());
    let mut next_id = base_step_id;

    for (idx, p) in req.properties.into_iter().enumerate() {
        let name = validate_label(&format!("properties[{idx}].name"), &p.name, MAX_LABEL_LEN)?;
        if !seen_names.insert(name.clone()) {
            return Err((StatusCode::BAD_REQUEST, format!("duplicate property name '{name}' violates IFC UniquePropertyNames rule")));
        }
        let value_type_tok = validate_enum_token(
            &format!("properties[{idx}].value_type"),
            &p.value_type,
            &["label", "text", "identifier", "boolean", "integer", "real", "length", "area", "volume", "thermal_transmittance"],
            "label, text, identifier, boolean, integer, real, length, area, volume, or thermal_transmittance",
        )?;

        let provided_count = usize::from(p.string_value.is_some())
            + usize::from(p.bool_value.is_some())
            + usize::from(p.integer_value.is_some())
            + usize::from(p.number_value.is_some());
        if provided_count != 1 {
            return Err((
                StatusCode::BAD_REQUEST,
                format!("properties[{idx}] ('{name}') must provide exactly one typed value field matching value_type"),
            ));
        }

        let nominal_tok = match value_type_tok {
            "label" | "text" | "identifier" => {
                let Some(s) = p.string_value else {
                    return Err((
                        StatusCode::BAD_REQUEST,
                        format!("properties[{idx}] ('{name}') value_type '{value_type_tok}' requires string_value"),
                    ));
                };
                let clean = validate_label(&format!("properties[{idx}].string_value"), &s, MAX_PROP_STR_LEN)?;
                let ifc_type = match value_type_tok {
                    "label" => "IFCLABEL",
                    "text" => "IFCTEXT",
                    _ => "IFCIDENTIFIER",
                };
                format!("{ifc_type}({})", escape_step_string(&clean))
            }
            "boolean" => {
                let Some(b) = p.bool_value else {
                    return Err((
                        StatusCode::BAD_REQUEST,
                        format!("properties[{idx}] ('{name}') value_type 'boolean' requires bool_value"),
                    ));
                };
                format!("IFCBOOLEAN({})", if b { ".T." } else { ".F." })
            }
            "integer" => {
                let Some(v) = p.integer_value else {
                    return Err((
                        StatusCode::BAD_REQUEST,
                        format!("properties[{idx}] ('{name}') value_type 'integer' requires integer_value"),
                    ));
                };
                format!("IFCINTEGER({v})")
            }
            _ => {
                let Some(v) = p.number_value else {
                    return Err((
                        StatusCode::BAD_REQUEST,
                        format!("properties[{idx}] ('{name}') value_type '{value_type_tok}' requires number_value"),
                    ));
                };
                let lo = if value_type_tok == "real" { -1e12 } else { 0.0 };
                let clean_v = check_finite_range(&format!("properties[{idx}].number_value"), v, lo, 1e12)?;
                let ifc_type = match value_type_tok {
                    "real" => "IFCREAL",
                    "length" => "IFCLENGTHMEASURE",
                    "area" => "IFCAREAMEASURE",
                    "volume" => "IFCVOLUMEMEASURE",
                    _ => "IFCTHERMALTRANSMITTANCEMEASURE",
                };
                format!("{ifc_type}({clean_v:.6})")
            }
        };

        let prop_desc_tok = match p.description {
            Some(d) => escape_step_string(&validate_label(&format!("properties[{idx}].description"), &d, MAX_DESC_LEN)?),
            None => "$".to_string(),
        };
        let id = next_id;
        next_id += 1;
        p_refs.push(format!("#{id}"));
        let _ = writeln!(step, "#{id}=IFCPROPERTYSINGLEVALUE({},{prop_desc_tok},{nominal_tok},$);", escape_step_string(&name));
    }

    let pset_step_id = next_id;
    let rel_step_id = next_id + 1;
    let pset_global_id = deterministic_ifc_guid(&doc_guid, &format!("PSET:{pset_name}"), req.element_id);
    let rel_global_id = deterministic_ifc_guid(&doc_guid, &format!("REL_PSET:{pset_name}"), req.element_id);
    let _ = writeln!(
        step,
        "#{pset_step_id}=IFCPROPERTYSET({},$,{},{pset_desc_tok},({}));",
        escape_step_string(&pset_global_id),
        escape_step_string(&pset_name),
        p_refs.join(",")
    );
    let _ = writeln!(
        step,
        "#{rel_step_id}=IFCRELDEFINESBYPROPERTIES({},$,$,$,({element_step_ref}),#{pset_step_id});",
        escape_step_string(&rel_global_id)
    );

    Ok(GenerateIfcPropertySetResponse {
        ifc_schema: schema.to_string(),
        is_standard_pset_prefix: pset_name.starts_with("Pset_"),
        pset_name,
        pset_global_id,
        rel_global_id,
        element_step_ref,
        pset_step_ref: format!("#{pset_step_id}"),
        rel_step_ref: format!("#{rel_step_id}"),
        property_count: p_refs.len(),
        step_fragment: step,
    })
}

pub(crate) async fn post_studio_ifc_property_set(
    State(state): State<StudioState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    run_viewer_blocking(state, headers, body, generate_studio_ifc_property_set_inner).await
}
