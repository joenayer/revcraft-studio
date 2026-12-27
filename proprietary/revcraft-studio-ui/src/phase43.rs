//! Phase 43 — IFC4 / IFC4X3 OpenBIM Authoring & Validation Suite (MCP Tools #129–#132):
//! 1. `#129` `IfcExtrudedAreaSolid` STEP Geometry Generator (`POST /api/studio/ifc/swept-solid`)
//! 2. `#130` IFC4 / IFC4X3 Spatial Structure Tree & Containment Builder (`POST /api/studio/ifc/spatial-tree`)
//! 3. `#131` `IfcOpeningElement` / `IfcRelVoidsElement` / `IfcRelFillsElement` Triad Generator (`POST /api/studio/ifc/opening-void`)
//! 4. `#132` ISO 10303-21 STEP & IFC4 / IFC4X3 Structural Fragment Auditor (`POST /api/studio/ifc/step-audit`)

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use revcraft_cloud_workshare::Role;
use revcraft_rvt_writer::deterministic_ifc_guid;
use serde::{Deserialize, Serialize};

use crate::{StudioState, require_studio_role};

const MAX_SPATIAL_NODES: usize = 64;
const MAX_CONTAINMENT_GROUPS: usize = 64;
const MAX_REFS_PER_GROUP: usize = 128;
const MAX_EXTERNAL_REFS: usize = 512;
const MAX_STEP_BYTES: usize = 262_144;
const MAX_LABEL_LEN: usize = 64;
const MAX_DESC_LEN: usize = 128;

type ApiResult<T> = Result<T, (StatusCode, String)>;

fn norm_zero(v: f64) -> f64 {
    if v == 0.0 { 0.0 } else { v }
}

fn fmt_step_f64(v: f64) -> String {
    let clean = if v.abs() < 5e-7 { 0.0 } else { v };
    format!("{clean:.6}")
}

fn fmt_step_dir(v: f64) -> String {
    let clean = if v.abs() < 5e-9 { 0.0 } else { v };
    format!("{clean:.8}")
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

fn parse_step_ref_num(field: &str, raw: &str) -> ApiResult<(String, u64)> {
    let trimmed = raw.trim();
    if raw.chars().any(|c| c.is_control()) || trimmed != raw {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must be a clean STEP entity reference like '#42'")));
    }
    let Some(digits) = trimmed.strip_prefix('#') else {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must start with '#' (e.g., '#42')")));
    };
    if digits.is_empty() || digits.len() > 10 || digits.starts_with('0') || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must be a positive integer STEP ID within #1..=#4294967295")));
    }
    let num: u64 = digits.parse().map_err(|_| (StatusCode::BAD_REQUEST, format!("{field} has invalid STEP reference number")))?;
    if num == 0 || num > u32::MAX as u64 {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must be within #1..=#4294967295")));
    }
    Ok((trimmed.to_string(), num))
}

fn is_valid_ifc_guid(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.len() != 22 {
        return false;
    }
    if !matches!(bytes[0], b'0'..=b'3') {
        return false;
    }
    bytes.iter().all(|&b| b.is_ascii_digit() || b.is_ascii_uppercase() || b.is_ascii_lowercase() || b == b'_' || b == b'$')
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
// 1. #129 IFC4 / IFC4X3 IfcExtrudedAreaSolid STEP Geometry Generator
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GenerateIfcSweptSolidRequest {
    pub ifc_schema: String,
    pub context_step_ref: String,
    pub profile_kind: String,
    #[serde(default)]
    pub profile_name: Option<String>,
    #[serde(default)]
    pub x_dim_m: Option<f64>,
    #[serde(default)]
    pub y_dim_m: Option<f64>,
    #[serde(default)]
    pub radius_m: Option<f64>,
    #[serde(default)]
    pub overall_width_m: Option<f64>,
    #[serde(default)]
    pub overall_depth_m: Option<f64>,
    #[serde(default)]
    pub web_thickness_m: Option<f64>,
    #[serde(default)]
    pub flange_thickness_m: Option<f64>,
    pub depth_m: f64,
    #[serde(default)]
    pub origin_m: Option<[f64; 3]>,
    #[serde(default)]
    pub extrude_dir: Option<[f64; 3]>,
    #[serde(default)]
    pub base_step_id: Option<u64>,
}

#[derive(Debug, Serialize)]
pub struct GenerateIfcSweptSolidResponse {
    pub ifc_schema: String,
    pub profile_kind: String,
    pub cross_section_area_m2: f64,
    pub volume_m3: f64,
    pub extrusion_dir_unit: [f64; 3],
    pub profile_step_ref: String,
    pub solid_step_ref: String,
    pub shape_rep_step_ref: String,
    pub product_shape_step_ref: String,
    pub step_fragment: String,
}

pub(crate) fn generate_studio_ifc_swept_solid_inner(req: GenerateIfcSweptSolidRequest) -> ApiResult<GenerateIfcSweptSolidResponse> {
    let schema = validate_enum_token("ifc_schema", &req.ifc_schema, &["IFC4", "IFC4X3"], "'IFC4' or 'IFC4X3'")?;
    let (ctx_ref, ctx_num) = parse_step_ref_num("context_step_ref", &req.context_step_ref)?;
    let profile_kind =
        validate_enum_token("profile_kind", &req.profile_kind, &["rectangle", "circle", "i_shape"], "'rectangle', 'circle', or 'i_shape'")?;
    let profile_name_tok = match req.profile_name {
        Some(n) => escape_step_string(&validate_label("profile_name", &n, MAX_LABEL_LEN)?),
        None => "$".to_string(),
    };
    let depth_m = check_finite_range("depth_m", req.depth_m, 1e-4, 1000.0)?;
    let base_step_id = req.base_step_id.unwrap_or(1000);
    if base_step_id == 0 || base_step_id > 1_000_000_000 {
        return Err((StatusCode::BAD_REQUEST, "base_step_id must be within [1, 1000000000]".to_string()));
    }

    let origin = req.origin_m.unwrap_or([0.0, 0.0, 0.0]);
    let ox = check_finite_range("origin_m[0]", origin[0], -1e6, 1e6)?;
    let oy = check_finite_range("origin_m[1]", origin[1], -1e6, 1e6)?;
    let oz = check_finite_range("origin_m[2]", origin[2], -1e6, 1e6)?;

    let raw_dir = req.extrude_dir.unwrap_or([0.0, 0.0, 1.0]);
    let dx = check_finite_range("extrude_dir[0]", raw_dir[0], -1e6, 1e6)?;
    let dy = check_finite_range("extrude_dir[1]", raw_dir[1], -1e6, 1e6)?;
    let dz = check_finite_range("extrude_dir[2]", raw_dir[2], -1e6, 1e6)?;
    let norm = (dx * dx + dy * dy + dz * dz).sqrt();
    if !norm.is_finite() || norm <= 1e-9 {
        return Err((StatusCode::BAD_REQUEST, "extrude_dir must be a non-zero 3D vector".to_string()));
    }
    let ux = norm_zero(dx / norm);
    let uy = norm_zero(dy / norm);
    let uz = norm_zero(dz / norm);
    // IFC ValidExtrusionDirection WHERE rule: dot([0,0,1], ExtrudedDirection) <> 0
    if uz.abs() <= 1e-6 {
        return Err((
            StatusCode::BAD_REQUEST,
            "extrude_dir violates IFC ValidExtrusionDirection rule (must not be perpendicular to local Z axis)".to_string(),
        ));
    }

    let (profile_line, area_m2) = match profile_kind {
        "rectangle" => {
            if req.radius_m.is_some()
                || req.overall_width_m.is_some()
                || req.overall_depth_m.is_some()
                || req.web_thickness_m.is_some()
                || req.flange_thickness_m.is_some()
            {
                return Err((StatusCode::BAD_REQUEST, "rectangle profile must only specify x_dim_m and y_dim_m".to_string()));
            }
            let Some(x) = req.x_dim_m else {
                return Err((StatusCode::BAD_REQUEST, "rectangle profile requires x_dim_m".to_string()));
            };
            let Some(y) = req.y_dim_m else {
                return Err((StatusCode::BAD_REQUEST, "rectangle profile requires y_dim_m".to_string()));
            };
            let x_dim = check_finite_range("x_dim_m", x, 1e-4, 500.0)?;
            let y_dim = check_finite_range("y_dim_m", y, 1e-4, 500.0)?;
            (format!("IFCRECTANGLEPROFILEDEF(.AREA.,{profile_name_tok},$,{x_dim:.6},{y_dim:.6});"), x_dim * y_dim)
        }
        "circle" => {
            if req.x_dim_m.is_some()
                || req.y_dim_m.is_some()
                || req.overall_width_m.is_some()
                || req.overall_depth_m.is_some()
                || req.web_thickness_m.is_some()
                || req.flange_thickness_m.is_some()
            {
                return Err((StatusCode::BAD_REQUEST, "circle profile must only specify radius_m".to_string()));
            }
            let Some(r) = req.radius_m else {
                return Err((StatusCode::BAD_REQUEST, "circle profile requires radius_m".to_string()));
            };
            let rad = check_finite_range("radius_m", r, 1e-4, 250.0)?;
            (format!("IFCCIRCLEPROFILEDEF(.AREA.,{profile_name_tok},$,{rad:.6});"), std::f64::consts::PI * rad * rad)
        }
        _ => {
            if req.x_dim_m.is_some() || req.y_dim_m.is_some() || req.radius_m.is_some() {
                return Err((
                    StatusCode::BAD_REQUEST,
                    "i_shape profile must only specify overall_width_m, overall_depth_m, web_thickness_m, and flange_thickness_m"
                        .to_string(),
                ));
            }
            let Some(w) = req.overall_width_m else {
                return Err((StatusCode::BAD_REQUEST, "i_shape profile requires overall_width_m".to_string()));
            };
            let Some(d) = req.overall_depth_m else {
                return Err((StatusCode::BAD_REQUEST, "i_shape profile requires overall_depth_m".to_string()));
            };
            let Some(tw) = req.web_thickness_m else {
                return Err((StatusCode::BAD_REQUEST, "i_shape profile requires web_thickness_m".to_string()));
            };
            let Some(tf) = req.flange_thickness_m else {
                return Err((StatusCode::BAD_REQUEST, "i_shape profile requires flange_thickness_m".to_string()));
            };
            let ow = check_finite_range("overall_width_m", w, 0.01, 5.0)?;
            let od = check_finite_range("overall_depth_m", d, 0.01, 5.0)?;
            let wt = check_finite_range("web_thickness_m", tw, 0.001, 0.5)?;
            let ft = check_finite_range("flange_thickness_m", tf, 0.001, 0.5)?;
            if od <= 2.0 * ft + 1e-6 {
                return Err((StatusCode::BAD_REQUEST, "i_shape overall_depth_m must exceed 2 * flange_thickness_m".to_string()));
            }
            if ow <= wt + 1e-6 {
                return Err((StatusCode::BAD_REQUEST, "i_shape overall_width_m must exceed web_thickness_m".to_string()));
            }
            let area = 2.0 * ow * ft + (od - 2.0 * ft) * wt;
            (format!("IFCISHAPEPROFILEDEF(.AREA.,{profile_name_tok},$,{ow:.6},{od:.6},{wt:.6},{ft:.6},$,$,$);"), area)
        }
    };

    // 7 emitted entities: origin_pt, axis2_pos, extrude_dir, profile, solid, shape_rep, prod_shape
    let last_id = base_step_id + 6;
    if ctx_num >= base_step_id && ctx_num <= last_id {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("context_step_ref '{ctx_ref}' collides with generated STEP IDs #{base_step_id}..=#{last_id}"),
        ));
    }

    let id_pt = base_step_id;
    let id_pos = base_step_id + 1;
    let id_dir = base_step_id + 2;
    let id_prof = base_step_id + 3;
    let id_solid = base_step_id + 4;
    let id_rep = base_step_id + 5;
    let id_prod = base_step_id + 6;

    let mut step = String::new();
    let _ = writeln!(step, "#{id_pt}=IFCCARTESIANPOINT(({},{},{}));", fmt_step_f64(ox), fmt_step_f64(oy), fmt_step_f64(oz));
    let _ = writeln!(step, "#{id_pos}=IFCAXIS2PLACEMENT3D(#{id_pt},$,$);");
    let _ = writeln!(step, "#{id_dir}=IFCDIRECTION(({},{},{}));", fmt_step_dir(ux), fmt_step_dir(uy), fmt_step_dir(uz));
    let _ = writeln!(step, "#{id_prof}={profile_line}");
    let _ = writeln!(step, "#{id_solid}=IFCEXTRUDEDAREASOLID(#{id_prof},#{id_pos},#{id_dir},{});", fmt_step_f64(depth_m));
    let _ = writeln!(step, "#{id_rep}=IFCSHAPEREPRESENTATION({ctx_ref},'Body','SweptSolid',(#{id_solid}));");
    let _ = writeln!(step, "#{id_prod}=IFCPRODUCTDEFINITIONSHAPE($,$,(#{id_rep}));");

    let volume_m3 = norm_zero(area_m2 * depth_m * uz.abs());
    Ok(GenerateIfcSweptSolidResponse {
        ifc_schema: schema.to_string(),
        profile_kind: profile_kind.to_string(),
        cross_section_area_m2: norm_zero(area_m2),
        volume_m3,
        extrusion_dir_unit: [ux, uy, uz],
        profile_step_ref: format!("#{id_prof}"),
        solid_step_ref: format!("#{id_solid}"),
        shape_rep_step_ref: format!("#{id_rep}"),
        product_shape_step_ref: format!("#{id_prod}"),
        step_fragment: step,
    })
}

pub(crate) async fn post_studio_ifc_swept_solid(State(state): State<StudioState>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    run_viewer_blocking(state, headers, body, generate_studio_ifc_swept_solid_inner).await
}

// ---------------------------------------------------------------------------
// 2. #130 IFC4 / IFC4X3 Spatial Structure Hierarchy & Containment Builder
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpatialNodeReq {
    pub id: String,
    pub kind: String,
    #[serde(default)]
    pub parent: Option<String>,
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub elevation_m: Option<f64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpatialGroupReq {
    pub spatial_node_id: String,
    pub element_step_refs: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuildIfcSpatialTreeRequest {
    pub ifc_schema: String,
    pub doc_guid: String,
    #[serde(default)]
    pub base_step_id: Option<u64>,
    pub nodes: Vec<SpatialNodeReq>,
    #[serde(default)]
    pub containments: Vec<SpatialGroupReq>,
    #[serde(default)]
    pub references: Vec<SpatialGroupReq>,
}

#[derive(Debug, Serialize)]
pub struct SpatialNodeStepSummary {
    pub id: String,
    pub kind: String,
    pub step_ref: String,
    pub global_id: String,
}

#[derive(Debug, Serialize)]
pub struct BuildIfcSpatialTreeResponse {
    pub ifc_schema: String,
    pub node_count: usize,
    pub aggregate_rel_count: usize,
    pub containment_rel_count: usize,
    pub reference_rel_count: usize,
    pub contained_element_count: usize,
    pub nodes: Vec<SpatialNodeStepSummary>,
    pub step_fragment: String,
}

pub(crate) fn build_studio_ifc_spatial_tree_inner(req: BuildIfcSpatialTreeRequest) -> ApiResult<BuildIfcSpatialTreeResponse> {
    let schema = validate_enum_token("ifc_schema", &req.ifc_schema, &["IFC4", "IFC4X3"], "'IFC4' or 'IFC4X3'")?;
    let doc_guid = validate_label("doc_guid", &req.doc_guid, MAX_DESC_LEN)?;
    let base_step_id = req.base_step_id.unwrap_or(1000);
    if base_step_id == 0 || base_step_id > 1_000_000_000 {
        return Err((StatusCode::BAD_REQUEST, "base_step_id must be within [1, 1000000000]".to_string()));
    }
    if req.nodes.is_empty() || req.nodes.len() > MAX_SPATIAL_NODES {
        return Err((StatusCode::BAD_REQUEST, format!("nodes must contain 1..={MAX_SPATIAL_NODES} entries")));
    }
    if req.containments.len() > MAX_CONTAINMENT_GROUPS {
        return Err((StatusCode::BAD_REQUEST, format!("containments must contain at most {MAX_CONTAINMENT_GROUPS} entries")));
    }
    if req.references.len() > MAX_CONTAINMENT_GROUPS {
        return Err((StatusCode::BAD_REQUEST, format!("references must contain at most {MAX_CONTAINMENT_GROUPS} entries")));
    }

    struct CleanNode {
        id: String,
        kind: String,
        parent: Option<String>,
        name: String,
        desc_tok: String,
        elevation_m: Option<f64>,
    }

    let mut clean_nodes = Vec::with_capacity(req.nodes.len());
    let mut node_index: HashMap<String, usize> = HashMap::with_capacity(req.nodes.len());
    let mut project_count = 0usize;

    for (idx, n) in req.nodes.into_iter().enumerate() {
        let id = validate_label(&format!("nodes[{idx}].id"), &n.id, MAX_LABEL_LEN)?;
        if node_index.contains_key(&id) {
            return Err((StatusCode::BAD_REQUEST, format!("duplicate spatial node id '{id}'")));
        }
        let kind = validate_enum_token(
            &format!("nodes[{idx}].kind"),
            &n.kind,
            &["project", "site", "building", "facility", "storey", "facility_part", "space"],
            "project, site, building, facility, storey, facility_part, or space",
        )?;
        if schema == "IFC4" && matches!(kind, "facility" | "facility_part") {
            return Err((StatusCode::BAD_REQUEST, format!("nodes[{idx}] ('{id}') kind '{kind}' is only valid in IFC4X3, not IFC4")));
        }
        let parent = match n.parent {
            Some(p) => Some(validate_label(&format!("nodes[{idx}].parent"), &p, MAX_LABEL_LEN)?),
            None => None,
        };
        if kind == "project" {
            project_count += 1;
            if parent.is_some() {
                return Err((
                    StatusCode::BAD_REQUEST,
                    format!("nodes[{idx}] ('{id}') project violates IfcProject.NoDecomposition (cannot have parent)"),
                ));
            }
        } else if parent.is_none() {
            return Err((
                StatusCode::BAD_REQUEST,
                format!("nodes[{idx}] ('{id}') violates IFC WR41 (every spatial node must specify a parent)"),
            ));
        }
        let name = validate_label(&format!("nodes[{idx}].name"), &n.name, MAX_LABEL_LEN)?;
        let desc_tok = match n.description {
            Some(d) => escape_step_string(&validate_label(&format!("nodes[{idx}].description"), &d, MAX_DESC_LEN)?),
            None => "$".to_string(),
        };
        let elevation_m = match n.elevation_m {
            Some(e) => {
                if kind != "storey" {
                    return Err((StatusCode::BAD_REQUEST, format!("nodes[{idx}] ('{id}') elevation_m is only valid on storey nodes")));
                }
                Some(check_finite_range(&format!("nodes[{idx}].elevation_m"), e, -1000.0, 5000.0)?)
            }
            None => None,
        };
        node_index.insert(id.clone(), clean_nodes.len());
        clean_nodes.push(CleanNode { id, kind: kind.to_string(), parent, name, desc_tok, elevation_m });
    }

    if project_count != 1 {
        return Err((StatusCode::BAD_REQUEST, format!("spatial tree requires exactly 1 'project' root node (found {project_count})")));
    }

    // Validate parent references and acyclicity (WR41)
    let mut parent_indices: Vec<Option<usize>> = vec![None; clean_nodes.len()];
    let mut children_by_parent: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for (idx, n) in clean_nodes.iter().enumerate() {
        if let Some(ref p_id) = n.parent {
            let Some(&p_idx) = node_index.get(p_id) else {
                return Err((StatusCode::BAD_REQUEST, format!("nodes[{idx}] ('{}') references unknown parent '{p_id}'", n.id)));
            };
            parent_indices[idx] = Some(p_idx);
            children_by_parent.entry(p_idx).or_default().push(idx);
        }
    }
    for start in 0..clean_nodes.len() {
        let mut cur = start;
        let mut steps = 0usize;
        while let Some(p_idx) = parent_indices[cur] {
            cur = p_idx;
            steps += 1;
            if steps > clean_nodes.len() {
                return Err((
                    StatusCode::BAD_REQUEST,
                    "spatial tree contains a cycle (violates IFC acyclic spatial hierarchy)".to_string(),
                ));
            }
        }
    }

    // Validate containments (WR31 + SET [0:1] no double containment)
    let mut contained_global: HashSet<u64> = HashSet::new();
    let mut external_nums: BTreeSet<u64> = BTreeSet::new();
    let mut clean_containments: Vec<(usize, Vec<String>)> = Vec::with_capacity(req.containments.len());
    for (g_idx, grp) in req.containments.into_iter().enumerate() {
        let target_id = validate_label(&format!("containments[{g_idx}].spatial_node_id"), &grp.spatial_node_id, MAX_LABEL_LEN)?;
        let Some(&node_idx) = node_index.get(&target_id) else {
            return Err((StatusCode::BAD_REQUEST, format!("containments[{g_idx}] references unknown spatial_node_id '{target_id}'")));
        };
        if clean_nodes[node_idx].kind == "project" {
            return Err((
                StatusCode::BAD_REQUEST,
                format!("containments[{g_idx}] violates IFC WR31 (physical elements cannot be contained directly in IfcProject)"),
            ));
        }
        if grp.element_step_refs.is_empty() || grp.element_step_refs.len() > MAX_REFS_PER_GROUP {
            return Err((
                StatusCode::BAD_REQUEST,
                format!("containments[{g_idx}].element_step_refs must contain 1..={MAX_REFS_PER_GROUP} entries"),
            ));
        }
        let mut refs = Vec::with_capacity(grp.element_step_refs.len());
        for (r_idx, r) in grp.element_step_refs.into_iter().enumerate() {
            let (clean_ref, num) = parse_step_ref_num(&format!("containments[{g_idx}].element_step_refs[{r_idx}]"), &r)?;
            if !contained_global.insert(num) {
                return Err((
                    StatusCode::BAD_REQUEST,
                    format!("element '{clean_ref}' is contained in multiple spatial nodes (violates IFC SET [0:1] single containment)"),
                ));
            }
            external_nums.insert(num);
            refs.push(clean_ref);
        }
        clean_containments.push((node_idx, refs));
    }

    // Validate optional references (IfcRelReferencedInSpatialStructure)
    let mut seen_ref_pairs: HashSet<(usize, u64)> = HashSet::new();
    let mut clean_references: Vec<(usize, Vec<String>)> = Vec::with_capacity(req.references.len());
    for (g_idx, grp) in req.references.into_iter().enumerate() {
        let target_id = validate_label(&format!("references[{g_idx}].spatial_node_id"), &grp.spatial_node_id, MAX_LABEL_LEN)?;
        let Some(&node_idx) = node_index.get(&target_id) else {
            return Err((StatusCode::BAD_REQUEST, format!("references[{g_idx}] references unknown spatial_node_id '{target_id}'")));
        };
        if clean_nodes[node_idx].kind == "project" {
            return Err((
                StatusCode::BAD_REQUEST,
                format!("references[{g_idx}] cannot target IfcProject (must target a spatial structure element)"),
            ));
        }
        if grp.element_step_refs.is_empty() || grp.element_step_refs.len() > MAX_REFS_PER_GROUP {
            return Err((
                StatusCode::BAD_REQUEST,
                format!("references[{g_idx}].element_step_refs must contain 1..={MAX_REFS_PER_GROUP} entries"),
            ));
        }
        let mut refs = Vec::with_capacity(grp.element_step_refs.len());
        for (r_idx, r) in grp.element_step_refs.into_iter().enumerate() {
            let (clean_ref, num) = parse_step_ref_num(&format!("references[{g_idx}].element_step_refs[{r_idx}]"), &r)?;
            if !seen_ref_pairs.insert((node_idx, num)) {
                return Err((
                    StatusCode::BAD_REQUEST,
                    format!("duplicate spatial reference for element '{clean_ref}' in node '{target_id}'"),
                ));
            }
            external_nums.insert(num);
            refs.push(clean_ref);
        }
        clean_references.push((node_idx, refs));
    }

    let total_generated = (clean_nodes.len() + children_by_parent.len() + clean_containments.len() + clean_references.len()) as u64;
    let last_id = base_step_id + total_generated - 1;
    for &ext in &external_nums {
        if ext >= base_step_id && ext <= last_id {
            return Err((
                StatusCode::BAD_REQUEST,
                format!("external element reference '#{ext}' collides with generated STEP IDs #{base_step_id}..=#{last_id}"),
            ));
        }
    }

    let mut step = String::new();
    let mut next_id = base_step_id;
    let mut node_step_ids: Vec<u64> = Vec::with_capacity(clean_nodes.len());
    let mut node_summaries: Vec<SpatialNodeStepSummary> = Vec::with_capacity(clean_nodes.len());

    for (idx, n) in clean_nodes.iter().enumerate() {
        let sid = next_id;
        next_id += 1;
        node_step_ids.push(sid);
        let guid = deterministic_ifc_guid(&doc_guid, &format!("SPATIAL:{}:{}", n.kind, n.id), (idx + 1) as u32);
        let guid_tok = escape_step_string(&guid);
        let name_tok = escape_step_string(&n.name);
        match n.kind.as_str() {
            "project" => {
                let _ = writeln!(step, "#{sid}=IFCPROJECT({guid_tok},$,{name_tok},{},$,$,$,$,$);", n.desc_tok);
            }
            "site" => {
                let _ = writeln!(step, "#{sid}=IFCSITE({guid_tok},$,{name_tok},{},$,$,$,$,.ELEMENT.,$,$,$,$,$);", n.desc_tok);
            }
            "building" => {
                let _ = writeln!(step, "#{sid}=IFCBUILDING({guid_tok},$,{name_tok},{},$,$,$,$,.ELEMENT.,$,$,$);", n.desc_tok);
            }
            "facility" => {
                let _ = writeln!(step, "#{sid}=IFCFACILITY({guid_tok},$,{name_tok},{},$,$,$,$,.ELEMENT.);", n.desc_tok);
            }
            "storey" => {
                let elev_tok = match n.elevation_m {
                    Some(e) => fmt_step_f64(e),
                    None => "$".to_string(),
                };
                let _ = writeln!(step, "#{sid}=IFCBUILDINGSTOREY({guid_tok},$,{name_tok},{},$,$,$,$,.ELEMENT.,{elev_tok});", n.desc_tok);
            }
            "facility_part" => {
                // IFC4X3 IfcFacilityPart is ABSTRACT; emit concrete IfcFacilityPartCommon (11 attrs: attr 10 UsageType, attr 11 PredefinedType)
                let _ = writeln!(
                    step,
                    "#{sid}=IFCFACILITYPARTCOMMON({guid_tok},$,{name_tok},{},$,$,$,$,.ELEMENT.,.NOTDEFINED.,.NOTDEFINED.);",
                    n.desc_tok
                );
            }
            _ => {
                let _ = writeln!(step, "#{sid}=IFCSPACE({guid_tok},$,{name_tok},{},$,$,$,$,.ELEMENT.,.NOTDEFINED.,$);", n.desc_tok);
            }
        }
        node_summaries.push(SpatialNodeStepSummary {
            id: n.id.clone(),
            kind: n.kind.clone(),
            step_ref: format!("#{sid}"),
            global_id: guid,
        });
    }

    for (p_idx, child_indices) in &children_by_parent {
        let sid = next_id;
        next_id += 1;
        let guid = deterministic_ifc_guid(&doc_guid, &format!("REL_AGG:{}", clean_nodes[*p_idx].id), (*p_idx + 1) as u32);
        let child_refs: Vec<String> = child_indices.iter().map(|&c| format!("#{}", node_step_ids[c])).collect();
        let _ = writeln!(
            step,
            "#{sid}=IFCRELAGGREGATES({},$,$,$,#{},({}));",
            escape_step_string(&guid),
            node_step_ids[*p_idx],
            child_refs.join(",")
        );
    }

    for (g_idx, (node_idx, refs)) in clean_containments.iter().enumerate() {
        let sid = next_id;
        next_id += 1;
        let guid = deterministic_ifc_guid(&doc_guid, &format!("REL_CONTAIN:{}", clean_nodes[*node_idx].id), (g_idx + 1) as u32);
        let _ = writeln!(
            step,
            "#{sid}=IFCRELCONTAINEDINSPATIALSTRUCTURE({},$,$,$,({}),#{});",
            escape_step_string(&guid),
            refs.join(","),
            node_step_ids[*node_idx]
        );
    }

    for (g_idx, (node_idx, refs)) in clean_references.iter().enumerate() {
        let sid = next_id;
        next_id += 1;
        let guid = deterministic_ifc_guid(&doc_guid, &format!("REL_REF:{}", clean_nodes[*node_idx].id), (g_idx + 1) as u32);
        let _ = writeln!(
            step,
            "#{sid}=IFCRELREFERENCEDINSPATIALSTRUCTURE({},$,$,$,({}),#{});",
            escape_step_string(&guid),
            refs.join(","),
            node_step_ids[*node_idx]
        );
    }

    Ok(BuildIfcSpatialTreeResponse {
        ifc_schema: schema.to_string(),
        node_count: node_summaries.len(),
        aggregate_rel_count: children_by_parent.len(),
        containment_rel_count: clean_containments.len(),
        reference_rel_count: clean_references.len(),
        contained_element_count: contained_global.len(),
        nodes: node_summaries,
        step_fragment: step,
    })
}

pub(crate) async fn post_studio_ifc_spatial_tree(
    State(state): State<StudioState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    run_viewer_blocking(state, headers, body, build_studio_ifc_spatial_tree_inner).await
}

// ---------------------------------------------------------------------------
// 3. #131 IFC4 / IFC4X3 Opening / Void / Fill Triad Generator
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GenerateIfcOpeningVoidRequest {
    pub ifc_schema: String,
    pub doc_guid: String,
    pub element_id: u32,
    pub host_step_ref: String,
    #[serde(default)]
    pub filling_step_ref: Option<String>,
    pub opening_name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub tag: Option<String>,
    #[serde(default)]
    pub predefined_type: Option<String>,
    #[serde(default)]
    pub context_step_ref: Option<String>,
    #[serde(default)]
    pub width_m: Option<f64>,
    #[serde(default)]
    pub height_m: Option<f64>,
    #[serde(default)]
    pub depth_m: Option<f64>,
    #[serde(default)]
    pub base_step_id: Option<u64>,
}

#[derive(Debug, Serialize)]
pub struct GenerateIfcOpeningVoidResponse {
    pub ifc_schema: String,
    pub opening_name: String,
    pub predefined_type: String,
    pub has_filling: bool,
    pub has_geometry: bool,
    pub opening_global_id: String,
    pub voids_rel_global_id: String,
    pub fills_rel_global_id: Option<String>,
    pub opening_step_ref: String,
    pub voids_rel_step_ref: String,
    pub fills_rel_step_ref: Option<String>,
    pub step_fragment: String,
}

pub(crate) fn generate_studio_ifc_opening_void_inner(req: GenerateIfcOpeningVoidRequest) -> ApiResult<GenerateIfcOpeningVoidResponse> {
    let schema = validate_enum_token("ifc_schema", &req.ifc_schema, &["IFC4", "IFC4X3"], "'IFC4' or 'IFC4X3'")?;
    let doc_guid = validate_label("doc_guid", &req.doc_guid, MAX_DESC_LEN)?;
    if req.element_id == 0 {
        return Err((StatusCode::BAD_REQUEST, "element_id must be within [1, 4294967295]".to_string()));
    }
    let (host_ref, host_num) = parse_step_ref_num("host_step_ref", &req.host_step_ref)?;
    let filling_parsed = match req.filling_step_ref {
        Some(ref f) => {
            let (f_ref, f_num) = parse_step_ref_num("filling_step_ref", f)?;
            if f_num == host_num {
                return Err((StatusCode::BAD_REQUEST, "filling_step_ref must not equal host_step_ref".to_string()));
            }
            Some((f_ref, f_num))
        }
        None => None,
    };
    let opening_name = validate_label("opening_name", &req.opening_name, MAX_LABEL_LEN)?;
    let desc_tok = match req.description {
        Some(d) => escape_step_string(&validate_label("description", &d, MAX_DESC_LEN)?),
        None => "$".to_string(),
    };
    let tag_tok = match req.tag {
        Some(t) => escape_step_string(&validate_label("tag", &t, MAX_LABEL_LEN)?),
        None => "$".to_string(),
    };
    let predef_raw = req.predefined_type.as_deref().unwrap_or("opening");
    let predef = validate_enum_token("predefined_type", predef_raw, &["opening", "recess"], "'opening' or 'recess'")?;
    let predef_step = if predef == "opening" { ".OPENING." } else { ".RECESS." };

    let base_step_id = req.base_step_id.unwrap_or(1000);
    if base_step_id == 0 || base_step_id > 1_000_000_000 {
        return Err((StatusCode::BAD_REQUEST, "base_step_id must be within [1, 1000000000]".to_string()));
    }

    let geom_flags = usize::from(req.context_step_ref.is_some())
        + usize::from(req.width_m.is_some())
        + usize::from(req.height_m.is_some())
        + usize::from(req.depth_m.is_some());
    if geom_flags != 0 && geom_flags != 4 {
        return Err((
            StatusCode::BAD_REQUEST,
            "opening geometry requires all four of context_step_ref, width_m, height_m, and depth_m (or omit all four)".to_string(),
        ));
    }
    let geom_spec = if geom_flags == 4 {
        let (ctx_ref, ctx_num) = parse_step_ref_num("context_step_ref", req.context_step_ref.as_deref().unwrap_or(""))?;
        let w = check_finite_range("width_m", req.width_m.unwrap_or(0.0), 0.05, 100.0)?;
        let h = check_finite_range("height_m", req.height_m.unwrap_or(0.0), 0.05, 100.0)?;
        let d = check_finite_range("depth_m", req.depth_m.unwrap_or(0.0), 0.01, 20.0)?;
        Some((ctx_ref, ctx_num, w, h, d))
    } else {
        None
    };

    let geom_count: u64 = if geom_spec.is_some() { 7 } else { 0 };
    let fills_count: u64 = if filling_parsed.is_some() { 1 } else { 0 };
    let total_ids = geom_count + 2 + fills_count;
    let last_id = base_step_id + total_ids - 1;

    let mut ext_refs = vec![("host_step_ref", host_num)];
    if let Some((_, f_num)) = &filling_parsed {
        ext_refs.push(("filling_step_ref", *f_num));
    }
    if let Some((_, c_num, _, _, _)) = &geom_spec {
        ext_refs.push(("context_step_ref", *c_num));
    }
    for (label, num) in ext_refs {
        if num >= base_step_id && num <= last_id {
            return Err((
                StatusCode::BAD_REQUEST,
                format!("{label} '#{num}' collides with generated STEP IDs #{base_step_id}..=#{last_id}"),
            ));
        }
    }

    let mut step = String::new();
    let mut next_id = base_step_id;

    let prod_shape_tok = if let Some((ctx_ref, _, w, h, d)) = &geom_spec {
        let id_pt = next_id;
        let id_pos = next_id + 1;
        let id_dir = next_id + 2;
        let id_prof = next_id + 3;
        let id_solid = next_id + 4;
        let id_rep = next_id + 5;
        let id_prod = next_id + 6;
        next_id += 7;
        let _ = writeln!(step, "#{id_pt}=IFCCARTESIANPOINT((0.000000,0.000000,0.000000));");
        let _ = writeln!(step, "#{id_pos}=IFCAXIS2PLACEMENT3D(#{id_pt},$,$);");
        let _ = writeln!(step, "#{id_dir}=IFCDIRECTION((0.00000000,0.00000000,1.00000000));");
        let _ = writeln!(step, "#{id_prof}=IFCRECTANGLEPROFILEDEF(.AREA.,$,$,{w:.6},{d:.6});");
        let _ = writeln!(step, "#{id_solid}=IFCEXTRUDEDAREASOLID(#{id_prof},#{id_pos},#{id_dir},{h:.6});");
        let _ = writeln!(step, "#{id_rep}=IFCSHAPEREPRESENTATION({ctx_ref},'Body','SweptSolid',(#{id_solid}));");
        let _ = writeln!(step, "#{id_prod}=IFCPRODUCTDEFINITIONSHAPE($,$,(#{id_rep}));");
        format!("#{id_prod}")
    } else {
        "$".to_string()
    };

    let opening_id = next_id;
    let voids_id = next_id + 1;
    next_id += 2;

    let opening_guid = deterministic_ifc_guid(&doc_guid, &format!("OPENING:{opening_name}"), req.element_id);
    let voids_guid = deterministic_ifc_guid(&doc_guid, &format!("REL_VOIDS:{opening_name}"), req.element_id);
    let _ = writeln!(
        step,
        "#{opening_id}=IFCOPENINGELEMENT({},$,{},{desc_tok},$,$,{prod_shape_tok},{tag_tok},{predef_step});",
        escape_step_string(&opening_guid),
        escape_step_string(&opening_name)
    );
    // In IfcRelVoidsElement, host is RelatingBuildingElement, opening is RelatedOpeningElement
    let _ = writeln!(step, "#{voids_id}=IFCRELVOIDSELEMENT({},$,$,$,{host_ref},#{opening_id});", escape_step_string(&voids_guid));

    let (fills_guid, fills_ref) = if let Some((f_ref, _)) = filling_parsed {
        let fills_id = next_id;
        let fg = deterministic_ifc_guid(&doc_guid, &format!("REL_FILLS:{opening_name}"), req.element_id);
        // In IfcRelFillsElement, anchor reverses: opening is RelatingOpeningElement, filling is RelatedBuildingElement
        let _ = writeln!(step, "#{fills_id}=IFCRELFILLSELEMENT({},$,$,$,#{opening_id},{f_ref});", escape_step_string(&fg));
        (Some(fg), Some(format!("#{fills_id}")))
    } else {
        (None, None)
    };

    Ok(GenerateIfcOpeningVoidResponse {
        ifc_schema: schema.to_string(),
        opening_name,
        predefined_type: predef.to_string(),
        has_filling: fills_ref.is_some(),
        has_geometry: geom_spec.is_some(),
        opening_global_id: opening_guid,
        voids_rel_global_id: voids_guid,
        fills_rel_global_id: fills_guid,
        opening_step_ref: format!("#{opening_id}"),
        voids_rel_step_ref: format!("#{voids_id}"),
        fills_rel_step_ref: fills_ref,
        step_fragment: step,
    })
}

pub(crate) async fn post_studio_ifc_opening_void(
    State(state): State<StudioState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    run_viewer_blocking(state, headers, body, generate_studio_ifc_opening_void_inner).await
}

// ---------------------------------------------------------------------------
// 4. #132 ISO 10303-21 STEP & IFC4 / IFC4X3 Structural Fragment Auditor
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuditIfcStepRequest {
    pub step_text: String,
    #[serde(default)]
    pub external_refs: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct AuditIfcStepResponse {
    pub valid: bool,
    pub entity_count: usize,
    pub unique_id_count: usize,
    pub duplicate_ids: Vec<String>,
    pub dangling_refs: Vec<String>,
    pub error_count: usize,
    pub warning_count: usize,
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
    pub entity_histogram: BTreeMap<String, usize>,
}

fn is_rooted_ifc_entity(ent: &str) -> bool {
    ent.starts_with("IFCREL")
        || matches!(
            ent,
            "IFCPROJECT"
                | "IFCSITE"
                | "IFCBUILDING"
                | "IFCFACILITY"
                | "IFCBUILDINGSTOREY"
                | "IFCFACILITYPART"
                | "IFCFACILITYPARTCOMMON"
                | "IFCSPACE"
                | "IFCOPENINGELEMENT"
                | "IFCPROPERTYSET"
                | "IFCELEMENTQUANTITY"
                | "IFCWALL"
                | "IFCSLAB"
                | "IFCBEAM"
                | "IFCCOLUMN"
                | "IFCDOOR"
                | "IFCWINDOW"
        )
}

fn is_spatial_entity(ent: &str) -> bool {
    matches!(
        ent,
        "IFCPROJECT"
            | "IFCSITE"
            | "IFCBUILDING"
            | "IFCFACILITY"
            | "IFCBUILDINGSTOREY"
            | "IFCFACILITYPART"
            | "IFCFACILITYPARTCOMMON"
            | "IFCSPACE"
    )
}

fn extract_first_string_arg(args: &str) -> Option<String> {
    let trimmed = args.trim_start();
    let rest = trimmed.strip_prefix('\'')?;
    let mut out = String::new();
    let mut chars = rest.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\'' {
            if chars.peek() == Some(&'\'') {
                chars.next();
                out.push('\'');
            } else {
                // Verify no trailing garbage follows the closing quote before ',' or end-of-args
                let tail: String = chars.collect();
                let tail_trim = tail.trim_start();
                if tail_trim.is_empty() || tail_trim.starts_with(',') {
                    return Some(out);
                }
                return None;
            }
        } else {
            out.push(c);
        }
    }
    None
}

fn strip_step_block_comments(raw: &str) -> (String, bool) {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    let mut in_str = false;
    let mut in_comment = false;

    while let Some(c) = chars.next() {
        if in_comment {
            if c == '*' && chars.peek() == Some(&'/') {
                chars.next();
                in_comment = false;
                continue;
            }
            if c == '\n' {
                out.push('\n');
            }
            continue;
        }
        if in_str {
            out.push(c);
            if c == '\'' {
                if chars.peek() == Some(&'\'') {
                    out.push('\'');
                    chars.next();
                } else {
                    in_str = false;
                }
            }
            continue;
        }
        if c == '\'' {
            in_str = true;
            out.push('\'');
        } else if c == '/' && chars.peek() == Some(&'*') {
            chars.next();
            in_comment = true;
        } else {
            out.push(c);
        }
    }
    (out, in_comment)
}

fn extract_nth_top_level_arg(args: &str, target_idx: usize) -> Option<&str> {
    let bytes = args.as_bytes();
    let mut in_str = false;
    let mut depth: i32 = 0;
    let mut arg_idx = 0usize;
    let mut start = 0usize;
    let mut i = 0usize;

    while i < bytes.len() {
        let b = bytes[i];
        if in_str {
            if b == b'\'' {
                if i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                    i += 2;
                    continue;
                }
                in_str = false;
            }
            i += 1;
            continue;
        }
        match b {
            b'\'' => in_str = true,
            b'(' => depth += 1,
            b')' => depth -= 1,
            b',' if depth == 0 => {
                if arg_idx == target_idx {
                    return Some(args[start..i].trim());
                }
                arg_idx += 1;
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    if arg_idx == target_idx && !in_str && depth == 0 { Some(args[start..].trim()) } else { None }
}

fn extract_step_refs_outside_strings(args: &str) -> (Vec<u64>, bool, bool, bool) {
    let mut refs = Vec::new();
    let bytes = args.as_bytes();
    let mut i = 0usize;
    let mut in_str = false;
    let mut depth: i32 = 0;
    let mut unbalanced_parens = false;
    let mut bad_ref = false;

    while i < bytes.len() {
        let b = bytes[i];
        if in_str {
            if b == b'\'' {
                if i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                    i += 2;
                    continue;
                }
                in_str = false;
            }
            i += 1;
            continue;
        }
        match b {
            b'\'' => {
                in_str = true;
                i += 1;
            }
            b'(' => {
                depth += 1;
                i += 1;
            }
            b')' => {
                depth -= 1;
                if depth < 0 {
                    unbalanced_parens = true;
                }
                i += 1;
            }
            b'#' => {
                let start = i + 1;
                let mut end = start;
                while end < bytes.len() && bytes[end].is_ascii_digit() {
                    end += 1;
                }
                let digits = &args[start..end];
                if digits.is_empty() || digits.len() > 10 || digits.starts_with('0') {
                    bad_ref = true;
                } else if let Ok(num) = digits.parse::<u64>()
                    && num >= 1
                    && num <= u32::MAX as u64
                {
                    refs.push(num);
                } else {
                    bad_ref = true;
                }
                i = end;
            }
            _ => {
                i += 1;
            }
        }
    }
    if depth != 0 {
        unbalanced_parens = true;
    }
    (refs, in_str, unbalanced_parens, bad_ref)
}

pub(crate) fn audit_studio_ifc_step_inner(req: AuditIfcStepRequest) -> ApiResult<AuditIfcStepResponse> {
    if req.step_text.trim().is_empty() || req.step_text.len() > MAX_STEP_BYTES {
        return Err((StatusCode::BAD_REQUEST, format!("step_text must be 1..={MAX_STEP_BYTES} bytes of STEP text")));
    }
    if req.external_refs.len() > MAX_EXTERNAL_REFS {
        return Err((StatusCode::BAD_REQUEST, format!("external_refs must contain at most {MAX_EXTERNAL_REFS} entries")));
    }
    let mut allowed_ext: HashSet<u64> = HashSet::with_capacity(req.external_refs.len());
    for (idx, r) in req.external_refs.iter().enumerate() {
        let (_, num) = parse_step_ref_num(&format!("external_refs[{idx}]"), r)?;
        allowed_ext.insert(num);
    }

    let mut errors: Vec<String> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();

    if req.step_text.bytes().any(|b| b > 0x7E || (b < 0x20 && !matches!(b, b'\n' | b'\r' | b'\t'))) {
        errors.push(
            "STEP fragment contains raw non-ASCII or disallowed control bytes (ISO 10303-21 requires \\X2\\/\\X4\\ escapes)".to_string(),
        );
    }

    let (cleaned_step, unclosed_comment) = strip_step_block_comments(&req.step_text);
    if unclosed_comment {
        errors.push("unclosed ISO 10303-21 block comment ('/*' without matching '*/')".to_string());
    }

    let mut defined_entities: HashMap<u64, String> = HashMap::new();
    let mut duplicate_id_set: BTreeMap<u64, usize> = BTreeMap::new();
    let mut all_refs: Vec<(usize, u64)> = Vec::new();
    let mut containment_checks: Vec<(usize, Vec<u64>)> = Vec::new();
    let mut histogram: BTreeMap<String, usize> = BTreeMap::new();
    let mut entity_count = 0usize;

    for (line_idx, raw_line) in cleaned_step.lines().enumerate() {
        let line_no = line_idx + 1;
        let line = raw_line.trim();
        if line.is_empty()
            || matches!(line, "ISO-10303-21;" | "HEADER;" | "ENDSEC;" | "DATA;" | "END-ISO-10303-21;")
            || line.starts_with("FILE_DESCRIPTION(")
            || line.starts_with("FILE_NAME(")
            || line.starts_with("FILE_SCHEMA(")
        {
            continue;
        }

        if !line.starts_with('#') || !line.ends_with(';') {
            errors.push(format!("line {line_no}: expected '#<id>=<ENTITY>(...);' STEP statement"));
            continue;
        }
        let body = &line[..line.len() - 1];
        let Some((lhs, rhs)) = body.split_once('=') else {
            errors.push(format!("line {line_no}: missing '=' separator in STEP statement"));
            continue;
        };
        let Ok((_, id_num)) = parse_step_ref_num("entity_id", lhs.trim()) else {
            errors.push(format!("line {line_no}: invalid STEP entity ID"));
            continue;
        };
        let rhs_trim = rhs.trim();
        let Some((ent_raw, args_with_close)) = rhs_trim.split_once('(') else {
            errors.push(format!("line {line_no}: missing '(' parameter list"));
            continue;
        };
        let Some(args) = args_with_close.strip_suffix(')') else {
            errors.push(format!("line {line_no}: missing closing ')' on parameter list"));
            continue;
        };
        let ent_name = ent_raw.trim().to_ascii_uppercase();
        if ent_name.is_empty() || !ent_name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
            errors.push(format!("line {line_no}: invalid STEP entity name"));
            continue;
        }

        entity_count += 1;
        *histogram.entry(ent_name.clone()).or_insert(0) += 1;

        if let std::collections::hash_map::Entry::Vacant(e) = defined_entities.entry(id_num) {
            e.insert(ent_name.clone());
        } else {
            *duplicate_id_set.entry(id_num).or_insert(1) += 1;
            errors.push(format!("line {line_no}: duplicate STEP entity ID #{id_num}"));
        }

        let (refs, unclosed_str, unbalanced, bad_ref) = extract_step_refs_outside_strings(args);
        if unclosed_str {
            errors.push(format!("line {line_no}: unclosed STEP string literal"));
        }
        if unbalanced {
            errors.push(format!("line {line_no}: unbalanced parentheses in parameter list"));
        }
        if bad_ref {
            errors.push(format!("line {line_no}: malformed STEP entity reference (expected #1..=#4294967295)"));
        }
        for r in &refs {
            all_refs.push((line_no, *r));
        }

        if is_rooted_ifc_entity(&ent_name) {
            match extract_first_string_arg(args) {
                Some(guid) if is_valid_ifc_guid(&guid) => {}
                _ => {
                    errors.push(format!("line {line_no}: {ent_name} (#{id_num}) has invalid 22-char IFC Base64 GlobalId"));
                }
            }
        }

        if ent_name == "IFCRELCONTAINEDINSPATIALSTRUCTURE" {
            // 5th top-level argument (0-indexed arg 4) is RelatedElements: (#e1,#e2,...)
            if let Some(arg4) = extract_nth_top_level_arg(args, 4)
                && let Some(inner) = arg4.strip_prefix('(').and_then(|s| s.strip_suffix(')'))
            {
                let (related_refs, _, _, _) = extract_step_refs_outside_strings(inner);
                containment_checks.push((line_no, related_refs));
            }
        }
    }

    if entity_count == 0 {
        warnings.push("STEP text contained no entity definitions".to_string());
    }

    let mut dangling_set: BTreeMap<u64, ()> = BTreeMap::new();
    for (line_no, r) in all_refs {
        if !defined_entities.contains_key(&r) && !allowed_ext.contains(&r) && dangling_set.insert(r, ()).is_none() {
            errors.push(format!("line {line_no}: dangling STEP reference #{r} (not defined and not in external_refs)"));
        }
    }

    for (line_no, related_refs) in containment_checks {
        for r in related_refs {
            if let Some(ent) = defined_entities.get(&r)
                && is_spatial_entity(ent)
            {
                errors.push(format!(
                    "line {line_no}: WR31 violation — spatial structure entity {ent} (#{r}) inside IFCRELCONTAINEDINSPATIALSTRUCTURE.RelatedElements"
                ));
            }
        }
    }

    let duplicate_ids: Vec<String> = duplicate_id_set.keys().map(|id| format!("#{id}")).collect();
    let dangling_refs: Vec<String> = dangling_set.keys().map(|id| format!("#{id}")).collect();
    let error_count = errors.len();
    let warning_count = warnings.len();

    Ok(AuditIfcStepResponse {
        valid: error_count == 0,
        entity_count,
        unique_id_count: defined_entities.len(),
        duplicate_ids,
        dangling_refs,
        error_count,
        warning_count,
        errors,
        warnings,
        entity_histogram: histogram,
    })
}

pub(crate) async fn post_studio_ifc_step_audit(State(state): State<StudioState>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    run_viewer_blocking(state, headers, body, audit_studio_ifc_step_inner).await
}
