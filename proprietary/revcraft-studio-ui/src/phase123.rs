//! Phase 123 (369 -> 372): Parametric Family Editor, Formula-Driven Solid/Void B-rep Engine,
//! Multi-Type Flexing, Live 3D Family Instance Placement & Clean-Room `.rfa` Binary Export.
//!
//! Bridges `revcraft-rvt-writer`'s clean-room formula engine (`FamilyFormulaSpec`,
//! `FamilyConstraintSpec`, `evaluate_family_formulas`) and `.rfa` MS-CFB `PartAtomSpec` /
//! `SolidPrimitive` serializer into an interactive Studio Family Editor with real closed
//! triangle-mesh B-rep tessellation, IFC4 swept-solid WHERE-rule validation, void-cut volume
//! accounting, multi-type flexing with instance propagation + Undo/Redo, and MCP tools 370-372.

use std::collections::{BTreeMap, BTreeSet};

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use revcraft_cloud_workshare::Role;
use revcraft_rvt_writer::{
    CategoryId, ElementSpec, ElementTransformRecord, FamilyConstraintKind, FamilyConstraintSpec, FamilyFormulaSpec, FamilyTypeSpec,
    FeetBox, PartAtomSpec, RvtWriter, SolidPrimitive,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::phase5::StudioElementMetadata;
use crate::{
    MAX_COORD_M, MAX_DIM_M, StudioCommand, StudioState, ensure_workset_not_locked_by_other, ft_to_m, parse_supported_category,
    require_studio_role, require_studio_role_with_member_role, validate_coord, workset_for_category,
};

pub const MAX_PARAMETRIC_FAMILIES: usize = 128;
pub const MAX_FAMILY_FORMS: usize = 32;
pub const MAX_FAMILY_FORMULAS: usize = 64;
pub const MAX_FAMILY_CONSTRAINTS: usize = 64;
pub const MAX_FAMILY_BASE_PARAMS: usize = 64;
pub const MAX_FAMILY_TYPE_PRESETS: usize = 64;
pub const MAX_PROFILE_VERTICES: usize = 64;
pub const MAX_DIRECTRIX_POINTS: usize = 64;
pub const MAX_BREP_TRIANGLES: usize = 16_384;
pub const MAX_RFA_EXPORT_BYTES: usize = 16 * 1024 * 1024;
const MIN_FORM_DIM_M: f64 = 0.001;
const MIN_PROFILE_AREA_M2: f64 = 1e-6;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ParametricFormulaInput {
    pub parameter_name: String,
    pub expression: String,
    #[serde(default)]
    pub unit_label: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ParametricConstraintInput {
    pub name: String,
    /// `"dimension_lock" | "alignment_lock" | "equality_chain" | "min_max_bound"`
    pub kind: String,
    pub parameter_name: String,
    #[serde(default)]
    pub min_value: Option<f64>,
    #[serde(default)]
    pub max_value: Option<f64>,
    #[serde(default)]
    pub locked_value: Option<f64>,
    #[serde(default = "default_true")]
    pub locked: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParametricFormKind {
    Extrusion,
    Revolve,
    Sweep,
    Blend,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ParametricFormSpec {
    pub id: String,
    pub kind: ParametricFormKind,
    #[serde(default)]
    pub is_void: bool,
    #[serde(default)]
    pub origin_m: [f64; 3],
    // Extrusion / Blend dimensions (either literal or parameter-bound)
    #[serde(default)]
    pub width_m: Option<f64>,
    #[serde(default)]
    pub depth_m: Option<f64>,
    #[serde(default)]
    pub height_m: Option<f64>,
    #[serde(default)]
    pub width_param: Option<String>,
    #[serde(default)]
    pub depth_param: Option<String>,
    #[serde(default)]
    pub height_param: Option<String>,
    /// Optional 2D closed polygon profile for Extrusion (overrides width/depth box).
    #[serde(default)]
    pub profile_m: Option<Vec<[f64; 2]>>,
    /// Optional extrusion direction (defaults to `[0, 0, 1]`; must satisfy IFC `ValidExtrusionDirection` `|z| > 1e-6`).
    #[serde(default)]
    pub extrusion_dir: Option<[f64; 3]>,
    // Revolve / Sweep parameters
    #[serde(default)]
    pub radius_m: Option<f64>,
    #[serde(default)]
    pub radius_param: Option<String>,
    #[serde(default)]
    pub inner_radius_m: Option<f64>,
    #[serde(default)]
    pub angle_deg: Option<f64>,
    #[serde(default)]
    pub axis_origin_m: Option<[f64; 3]>,
    #[serde(default)]
    pub axis_dir: Option<[f64; 3]>,
    #[serde(default)]
    pub directrix_m: Option<Vec<[f64; 3]>>,
    // Blend parameters
    #[serde(default)]
    pub bottom_width_m: Option<f64>,
    #[serde(default)]
    pub top_width_m: Option<f64>,
    #[serde(default)]
    pub bottom_width_param: Option<String>,
    #[serde(default)]
    pub top_width_param: Option<String>,
    #[serde(default)]
    pub top_depth_m: Option<f64>,
    #[serde(default)]
    pub top_depth_param: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ParametricTypePreset {
    pub name: String,
    #[serde(default)]
    pub overrides: BTreeMap<String, f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BrepMeshSummary {
    pub solid_form_count: usize,
    pub void_form_count: usize,
    pub vertex_count: usize,
    pub triangle_count: usize,
    pub is_watertight: bool,
    pub gross_solid_volume_m3: f64,
    pub void_cut_volume_m3: f64,
    pub net_solid_volume_m3: f64,
    pub surface_area_m2: f64,
    pub local_bbox_min_m: [f64; 3],
    pub local_bbox_max_m: [f64; 3],
    /// `"SweptSolid"` (Extrusion/Revolve only) or `"AdvancedSweptSolid"` (Sweep or Blend present).
    pub ifc_representation_type: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConstraintEvaluationDto {
    pub name: String,
    pub parameter_name: String,
    pub satisfied: bool,
    pub actual_value: f64,
    pub message: String,
}

#[derive(Debug, Clone)]
pub(crate) struct ParametricFamilyRecord {
    pub(crate) id: u32,
    pub(crate) name: String,
    pub(crate) category: CategoryId,
    pub(crate) parameters: BTreeMap<String, f64>,
    pub(crate) formulas: Vec<ParametricFormulaInput>,
    pub(crate) constraints: Vec<ParametricConstraintInput>,
    pub(crate) forms: Vec<ParametricFormSpec>,
    pub(crate) type_presets: BTreeMap<String, BTreeMap<String, f64>>,
    pub(crate) evaluated_parameters: BTreeMap<String, f64>,
    pub(crate) all_constraints_satisfied: bool,
    pub(crate) brep_summary: BrepMeshSummary,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParametricFamilyDto {
    pub id: u32,
    pub name: String,
    pub category: String,
    pub parameters: BTreeMap<String, f64>,
    pub evaluated_parameters: BTreeMap<String, f64>,
    pub evaluation_order: Vec<String>,
    pub all_constraints_satisfied: bool,
    pub constraint_results: Vec<ConstraintEvaluationDto>,
    pub form_count: usize,
    pub type_preset_names: Vec<String>,
    pub brep_summary: BrepMeshSummary,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuthorParametricFamilyRequest {
    #[serde(default)]
    pub id: Option<u32>,
    pub name: String,
    pub category: String,
    #[serde(default)]
    pub parameters: BTreeMap<String, f64>,
    #[serde(default)]
    pub formulas: Vec<ParametricFormulaInput>,
    #[serde(default)]
    pub constraints: Vec<ParametricConstraintInput>,
    pub forms: Vec<ParametricFormSpec>,
    #[serde(default)]
    pub types: Vec<ParametricTypePreset>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FlexFamilyTypesRequest {
    #[serde(default = "default_true")]
    pub dry_run: bool,
    #[serde(default)]
    pub propagate_to_instances: bool,
    pub types: Vec<ParametricTypePreset>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FlexTypeResultDto {
    pub name: String,
    pub passed: bool,
    pub error: Option<String>,
    pub evaluated_parameters: BTreeMap<String, f64>,
    pub constraint_results: Vec<ConstraintEvaluationDto>,
    pub brep_summary: Option<BrepMeshSummary>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FlexFamilyTypesResponse {
    pub family_id: u32,
    pub family_name: String,
    pub dry_run: bool,
    pub all_passed: bool,
    pub persisted_type_count: usize,
    pub propagated_instance_ids: Vec<u32>,
    pub results: Vec<FlexTypeResultDto>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlaceFamilyInstanceRequest {
    #[serde(default)]
    pub type_name: Option<String>,
    #[serde(default)]
    pub overrides: BTreeMap<String, f64>,
    pub origin_m: [f64; 3],
    #[serde(default)]
    pub yaw_deg: f64,
    #[serde(default)]
    pub mark: Option<String>,
    #[serde(default)]
    pub level_name: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PlaceFamilyInstanceResponse {
    pub element_id: u32,
    pub family_id: u32,
    pub family_name: String,
    pub type_name: String,
    pub category: String,
    pub mark: String,
    pub level_name: String,
    pub origin_m: [f64; 3],
    pub yaw_rad: f64,
    pub bbox_min_m: [f64; 3],
    pub bbox_max_m: [f64; 3],
    pub brep_summary: BrepMeshSummary,
}

fn check_clean_text(field: &str, raw: &str, max_chars: usize) -> Result<String, (StatusCode, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must not be empty")));
    }
    if trimmed.chars().count() > max_chars {
        return Err((StatusCode::BAD_REQUEST, format!("{field} exceeds max length {max_chars}")));
    }
    if trimmed.chars().any(|c| c.is_control()) {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must not contain control characters")));
    }
    Ok(trimmed.to_string())
}

fn parse_constraint_kind(raw: &str) -> Result<FamilyConstraintKind, (StatusCode, String)> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "dimension_lock" | "dimensionlock" => Ok(FamilyConstraintKind::DimensionLock),
        "alignment_lock" | "alignmentlock" => Ok(FamilyConstraintKind::AlignmentLock),
        "equality_chain" | "equalitychain" => Ok(FamilyConstraintKind::EqualityChain),
        "min_max_bound" | "minmaxbound" => Ok(FamilyConstraintKind::MinMaxBound),
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported constraint kind '{other}'"))),
    }
}

fn validate_base_params(params: &BTreeMap<String, f64>) -> Result<(), (StatusCode, String)> {
    if params.len() > MAX_FAMILY_BASE_PARAMS {
        return Err((StatusCode::BAD_REQUEST, format!("too many parameters (max {MAX_FAMILY_BASE_PARAMS})")));
    }
    for (k, &v) in params {
        let _ = check_clean_text("parameter name", k, 64)?;
        if !v.is_finite() || v.abs() > 1e6 {
            return Err((StatusCode::BAD_REQUEST, format!("parameter '{k}' value must be finite and within ±1e6")));
        }
    }
    Ok(())
}

struct EvaluatedFamily {
    values: BTreeMap<String, f64>,
    evaluation_order: Vec<String>,
    constraint_results: Vec<ConstraintEvaluationDto>,
    all_constraints_satisfied: bool,
}

fn evaluate_formulas_and_constraints(
    category: CategoryId,
    base_params: &BTreeMap<String, f64>,
    formulas: &[ParametricFormulaInput],
    constraints: &[ParametricConstraintInput],
) -> Result<EvaluatedFamily, (StatusCode, String)> {
    if formulas.len() > MAX_FAMILY_FORMULAS {
        return Err((StatusCode::BAD_REQUEST, format!("too many formulas (max {MAX_FAMILY_FORMULAS})")));
    }
    if constraints.len() > MAX_FAMILY_CONSTRAINTS {
        return Err((StatusCode::BAD_REQUEST, format!("too many constraints (max {MAX_FAMILY_CONSTRAINTS})")));
    }
    validate_base_params(base_params)?;

    let eval_bounds = FeetBox::from_meters([0.0, 0.0, 0.0], [1.0, 1.0, 1.0])
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("bounds error: {e}")))?;
    let mut writer = RvtWriter::new_family(2025, "parametric_eval.rfa", category, eval_bounds);
    let mut seen_formulas = BTreeSet::new();
    for f in formulas {
        let pname = check_clean_text("formula.parameter_name", &f.parameter_name, 64)?;
        let expr = check_clean_text("formula.expression", &f.expression, 256)?;
        if !seen_formulas.insert(pname.clone()) {
            return Err((StatusCode::BAD_REQUEST, format!("duplicate formula for parameter '{pname}'")));
        }
        let unit_trimmed = f.unit_label.trim();
        if unit_trimmed.chars().count() > 32 || unit_trimmed.chars().any(|c| c.is_control()) {
            return Err((StatusCode::BAD_REQUEST, "formula.unit_label must be <= 32 non-control chars".to_string()));
        }
        let spec = FamilyFormulaSpec { parameter_name: pname, expression: expr, unit_label: unit_trimmed.to_string() };
        spec.validate().map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid formula: {e}")))?;
        writer.add_family_formula(spec);
    }

    for (idx, c) in constraints.iter().enumerate() {
        let cname = check_clean_text("constraint.name", &c.name, 96)?;
        let pname = check_clean_text("constraint.parameter_name", &c.parameter_name, 64)?;
        let kind = parse_constraint_kind(&c.kind)?;
        let spec = FamilyConstraintSpec {
            id: (idx as u32) + 1,
            name: cname,
            kind,
            parameter_name: pname,
            target_element_ids: Vec::new(),
            min_value: c.min_value,
            max_value: c.max_value,
            locked_value: c.locked_value,
            locked: c.locked,
            partition_id: None,
        };
        spec.validate().map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid constraint: {e}")))?;
        writer.add_family_constraint(spec);
    }

    let eval =
        writer.evaluate_family_formulas(base_params).map_err(|e| (StatusCode::BAD_REQUEST, format!("formula evaluation failed: {e}")))?;

    let constraint_results = eval
        .constraint_results
        .into_iter()
        .map(|r| ConstraintEvaluationDto {
            name: r.name,
            parameter_name: r.parameter_name,
            satisfied: r.satisfied,
            actual_value: r.evaluated_value,
            message: r.detail,
        })
        .collect();

    Ok(EvaluatedFamily {
        values: eval.values,
        evaluation_order: eval.evaluation_order,
        constraint_results,
        all_constraints_satisfied: eval.all_constraints_satisfied,
    })
}

fn resolve_dim(
    label: &str,
    literal: Option<f64>,
    param_name: Option<&str>,
    evaluated: &BTreeMap<String, f64>,
) -> Result<f64, (StatusCode, String)> {
    let v = if let Some(pn) = param_name {
        let key = pn.trim();
        *evaluated.get(key).ok_or_else(|| (StatusCode::BAD_REQUEST, format!("{label} references unknown parameter '{key}'")))?
    } else if let Some(lit) = literal {
        lit
    } else {
        return Err((StatusCode::BAD_REQUEST, format!("{label} must be provided either directly or via *_param")));
    };
    if !v.is_finite() || !(MIN_FORM_DIM_M..=MAX_DIM_M).contains(&v) {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("{label} resolved to {v}, expected finite value in [{MIN_FORM_DIM_M}, {MAX_DIM_M}] m"),
        ));
    }
    Ok(v)
}

fn check_vec3(label: &str, v: [f64; 3]) -> Result<(), (StatusCode, String)> {
    for c in v {
        validate_coord(label, c)?;
    }
    Ok(())
}

fn sub3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn add3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn scale3(a: [f64; 3], s: f64) -> [f64; 3] {
    [a[0] * s, a[1] * s, a[2] * s]
}

fn cross3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn norm3(a: [f64; 3]) -> f64 {
    dot3(a, a).sqrt()
}

fn normalize3(a: [f64; 3]) -> Option<[f64; 3]> {
    let n = norm3(a);
    if !n.is_finite() || n <= 1e-12 { None } else { Some([a[0] / n, a[1] / n, a[2] / n]) }
}

fn polygon_signed_area_2d(pts: &[[f64; 2]]) -> f64 {
    let mut sum = 0.0;
    for i in 0..pts.len() {
        let a = pts[i];
        let b = pts[(i + 1) % pts.len()];
        sum += a[0] * b[1] - b[0] * a[1];
    }
    0.5 * sum
}

struct FormMesh {
    is_void: bool,
    vertices: Vec<[f64; 3]>,
    triangles: Vec<[u32; 3]>,
    bbox_min: [f64; 3],
    bbox_max: [f64; 3],
    volume_m3: f64,
    surface_area_m2: f64,
    watertight: bool,
    rfa_primitive: SolidPrimitive,
}

fn cross_2d(o: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
    (a[0] - o[0]) * (b[1] - o[1]) - (a[1] - o[1]) * (b[0] - o[0])
}

fn point_on_segment_2d(p: [f64; 2], a: [f64; 2], b: [f64; 2]) -> bool {
    let eps = 1e-9;
    cross_2d(a, b, p).abs() <= eps
        && p[0] >= a[0].min(b[0]) - eps
        && p[0] <= a[0].max(b[0]) + eps
        && p[1] >= a[1].min(b[1]) - eps
        && p[1] <= a[1].max(b[1]) + eps
}

fn segments_intersect_2d(a: [f64; 2], b: [f64; 2], c: [f64; 2], d: [f64; 2]) -> bool {
    let eps = 1e-9;
    let d1 = cross_2d(a, b, c);
    let d2 = cross_2d(a, b, d);
    let d3 = cross_2d(c, d, a);
    let d4 = cross_2d(c, d, b);
    if ((d1 > eps && d2 < -eps) || (d1 < -eps && d2 > eps)) && ((d3 > eps && d4 < -eps) || (d3 < -eps && d4 > eps)) {
        return true;
    }
    point_on_segment_2d(c, a, b) || point_on_segment_2d(d, a, b) || point_on_segment_2d(a, c, d) || point_on_segment_2d(b, c, d)
}

fn polygon_has_self_intersection_2d(pts: &[[f64; 2]]) -> bool {
    let n = pts.len();
    for i in 0..n {
        let a = pts[i];
        let b = pts[(i + 1) % n];
        if ((b[0] - a[0]).hypot(b[1] - a[1])) <= 1e-9 {
            return true;
        }
    }
    for i in 0..n {
        let a = pts[i];
        let b = pts[(i + 1) % n];
        for j in (i + 1)..n {
            if j == i || j == (i + 1) % n || (j + 1) % n == i {
                continue;
            }
            let c = pts[j];
            let d = pts[(j + 1) % n];
            if segments_intersect_2d(a, b, c, d) {
                return true;
            }
        }
    }
    false
}

fn point_in_triangle_2d(p: [f64; 2], a: [f64; 2], b: [f64; 2], c: [f64; 2]) -> bool {
    let eps = -1e-10;
    let c1 = cross_2d(a, b, p);
    let c2 = cross_2d(b, c, p);
    let c3 = cross_2d(c, a, p);
    c1 >= eps && c2 >= eps && c3 >= eps
}

/// Ear-clipping triangulation for arbitrary simple CCW 2D polygons (including concave L/U/T shapes).
fn ear_clip_polygon_2d(pts: &[[f64; 2]]) -> Result<Vec<[usize; 3]>, (StatusCode, String)> {
    let n = pts.len();
    if n < 3 {
        return Err((StatusCode::BAD_REQUEST, "polygon requires at least 3 vertices".to_string()));
    }
    let mut indices: Vec<usize> = (0..n).collect();
    let mut tris = Vec::with_capacity(n - 2);
    let mut guard = 0usize;
    let max_iters = n * n + 8;

    while indices.len() > 3 && guard < max_iters {
        guard += 1;
        let m = indices.len();
        let mut clipped = false;
        for i in 0..m {
            let prev = indices[(i + m - 1) % m];
            let curr = indices[i];
            let next = indices[(i + 1) % m];
            let a = pts[prev];
            let b = pts[curr];
            let c = pts[next];
            if cross_2d(a, b, c) <= 1e-12 {
                continue;
            }
            let mut contains_other = false;
            for &other in &indices {
                if other == prev || other == curr || other == next {
                    continue;
                }
                if point_in_triangle_2d(pts[other], a, b, c) {
                    contains_other = true;
                    break;
                }
            }
            if !contains_other {
                tris.push([prev, curr, next]);
                indices.remove(i);
                clipped = true;
                break;
            }
        }
        if !clipped {
            return Err((
                StatusCode::BAD_REQUEST,
                "extrusion profile_m could not be triangulated (degenerate or self-intersecting)".to_string(),
            ));
        }
    }
    if indices.len() == 3 {
        tris.push([indices[0], indices[1], indices[2]]);
    }
    Ok(tris)
}

fn compute_mesh_metrics(vertices: &[[f64; 3]], triangles: &[[u32; 3]]) -> ([f64; 3], [f64; 3], f64, f64, bool) {
    let mut bmin = [f64::INFINITY; 3];
    let mut bmax = [f64::NEG_INFINITY; 3];
    for &v in vertices {
        for k in 0..3 {
            bmin[k] = bmin[k].min(v[k]);
            bmax[k] = bmax[k].max(v[k]);
        }
    }
    let mut signed_vol6 = 0.0;
    let mut area = 0.0;
    let mut edge_counts: BTreeMap<(u32, u32), i32> = BTreeMap::new();
    for &[i0, i1, i2] in triangles {
        let v0 = vertices[i0 as usize];
        let v1 = vertices[i1 as usize];
        let v2 = vertices[i2 as usize];
        signed_vol6 += dot3(v0, cross3(v1, v2));
        area += 0.5 * norm3(cross3(sub3(v1, v0), sub3(v2, v0)));
        for (a, b) in [(i0, i1), (i1, i2), (i2, i0)] {
            if a < b {
                *edge_counts.entry((a, b)).or_insert(0) += 1;
            } else {
                *edge_counts.entry((b, a)).or_insert(0) -= 1;
            }
        }
    }
    let signed_vol = signed_vol6 / 6.0;
    let watertight = !triangles.is_empty() && signed_vol > 1e-12 && edge_counts.values().all(|&c| c == 0);
    (bmin, bmax, signed_vol.max(0.0), area, watertight)
}

fn tessellate_extrusion(form: &ParametricFormSpec, eval: &BTreeMap<String, f64>) -> Result<FormMesh, (StatusCode, String)> {
    let height = resolve_dim("extrusion.height", form.height_m, form.height_param.as_deref(), eval)?;
    let dir = form.extrusion_dir.unwrap_or([0.0, 0.0, 1.0]);
    for c in dir {
        if !c.is_finite() {
            return Err((StatusCode::BAD_REQUEST, "extrusion_dir must be finite".to_string()));
        }
    }
    let dir_unit = normalize3(dir).ok_or_else(|| (StatusCode::BAD_REQUEST, "extrusion_dir must be non-zero".to_string()))?;
    // IFC4 ValidExtrusionDirection: ExtrudedDirection dot [0,0,1] != 0
    if dir_unit[2].abs() <= 1e-6 {
        return Err((
            StatusCode::BAD_REQUEST,
            "extrusion_dir violates IFC ValidExtrusionDirection (Z component must be non-zero)".to_string(),
        ));
    }

    let (mut poly, rfa_w, rfa_d) = if let Some(ref raw_poly) = form.profile_m {
        if raw_poly.len() < 3 || raw_poly.len() > MAX_PROFILE_VERTICES {
            return Err((StatusCode::BAD_REQUEST, format!("extrusion profile_m must have 3..={MAX_PROFILE_VERTICES} vertices")));
        }
        let mut min_x = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut min_y = f64::INFINITY;
        let mut max_y = f64::NEG_INFINITY;
        for &p in raw_poly {
            validate_coord("profile.x", p[0])?;
            validate_coord("profile.y", p[1])?;
            min_x = min_x.min(p[0]);
            max_x = max_x.max(p[0]);
            min_y = min_y.min(p[1]);
            max_y = max_y.max(p[1]);
        }
        (raw_poly.clone(), (max_x - min_x).max(MIN_FORM_DIM_M), (max_y - min_y).max(MIN_FORM_DIM_M))
    } else {
        let w = resolve_dim("extrusion.width", form.width_m, form.width_param.as_deref(), eval)?;
        let d = resolve_dim("extrusion.depth", form.depth_m, form.depth_param.as_deref(), eval)?;
        (vec![[0.0, 0.0], [w, 0.0], [w, d], [0.0, d]], w, d)
    };

    // IFC4 SweptAreaType: ProfileType = AREA (strictly positive area)
    let signed_area = polygon_signed_area_2d(&poly);
    if !signed_area.is_finite() || signed_area.abs() <= MIN_PROFILE_AREA_M2 {
        return Err((StatusCode::BAD_REQUEST, "extrusion profile violates IFC SweptAreaType (degenerate zero-area polygon)".to_string()));
    }
    if signed_area < 0.0 {
        poly.reverse();
    }
    if polygon_has_self_intersection_2d(&poly) {
        return Err((StatusCode::BAD_REQUEST, "extrusion profile_m must be a simple non-self-intersecting polygon".to_string()));
    }
    let cap_tris = ear_clip_polygon_2d(&poly)?;

    let n = poly.len();
    let offset_top = scale3(dir_unit, height);
    let mut vertices = Vec::with_capacity(2 * n);
    for &p in &poly {
        vertices.push([form.origin_m[0] + p[0], form.origin_m[1] + p[1], form.origin_m[2]]);
    }
    for &p in &poly {
        vertices.push([form.origin_m[0] + p[0] + offset_top[0], form.origin_m[1] + p[1] + offset_top[1], form.origin_m[2] + offset_top[2]]);
    }
    let flip = dir_unit[2] < 0.0;
    let mut triangles = Vec::with_capacity(2 * cap_tris.len() + 2 * n);
    // Bottom cap (CCW when viewed from outside) & Top cap (CCW from outside) via ear-clipping
    for [a, b, c] in cap_tris {
        let (b0, b1, b2) = (a as u32, b as u32, c as u32);
        let (t0, t1, t2) = ((n + a) as u32, (n + b) as u32, (n + c) as u32);
        if flip {
            triangles.push([b0, b1, b2]);
            triangles.push([t0, t2, t1]);
        } else {
            triangles.push([b0, b2, b1]);
            triangles.push([t0, t1, t2]);
        }
    }
    // Side walls
    for i in 0..n {
        let next = (i + 1) % n;
        let (b0, b1, t0, t1) = (i as u32, next as u32, (n + i) as u32, (n + next) as u32);
        if flip {
            triangles.push([b0, t1, b1]);
            triangles.push([b0, t0, t1]);
        } else {
            triangles.push([b0, b1, t1]);
            triangles.push([b0, t1, t0]);
        }
    }

    let (bbox_min, bbox_max, volume_m3, surface_area_m2, watertight) = compute_mesh_metrics(&vertices, &triangles);
    Ok(FormMesh {
        is_void: form.is_void,
        vertices,
        triangles,
        bbox_min,
        bbox_max,
        volume_m3,
        surface_area_m2,
        watertight,
        rfa_primitive: SolidPrimitive::Extrusion { id: form.id.clone(), width_m: rfa_w, depth_m: rfa_d, height_m: height },
    })
}

fn tessellate_revolve(form: &ParametricFormSpec, eval: &BTreeMap<String, f64>) -> Result<FormMesh, (StatusCode, String)> {
    let radius = resolve_dim("revolve.radius", form.radius_m, form.radius_param.as_deref(), eval)?;
    let height = resolve_dim("revolve.height", form.height_m, form.height_param.as_deref(), eval)?;
    let angle_deg = form.angle_deg.unwrap_or(360.0);
    if !angle_deg.is_finite() || angle_deg <= 0.0 || angle_deg > 360.0 {
        return Err((StatusCode::BAD_REQUEST, "revolve.angle_deg must be in (0, 360]".to_string()));
    }
    // IFC4 AxisStartInXY & AxisDirectionInXY: both must have zero Z component
    let axis_origin = form.axis_origin_m.unwrap_or([0.0, 0.0, 0.0]);
    check_vec3("revolve.axis_origin_m", axis_origin)?;
    if axis_origin[2].abs() > 1e-6 {
        return Err((StatusCode::BAD_REQUEST, "revolve.axis_origin_m violates IFC AxisStartInXY (Z must be 0)".to_string()));
    }
    let axis_dir = form.axis_dir.unwrap_or([1.0, 0.0, 0.0]);
    for c in axis_dir {
        if !c.is_finite() {
            return Err((StatusCode::BAD_REQUEST, "revolve.axis_dir must be finite".to_string()));
        }
    }
    let axis_u = normalize3(axis_dir).ok_or_else(|| (StatusCode::BAD_REQUEST, "revolve.axis_dir must be non-zero".to_string()))?;
    if axis_u[2].abs() > 1e-6 {
        return Err((StatusCode::BAD_REQUEST, "revolve.axis_dir violates IFC AxisDirectionInXY (Z must be 0)".to_string()));
    }

    // Revolve profile [0..radius] x [0..height] around the validated XY-plane axis (axis_origin, axis_u)
    // Right-handed orthonormal basis: (axis_u, e1 = [-uy, ux, 0], e2 = [0, 0, 1]) where axis_u x e1 = e2.
    let e1 = [-axis_u[1], axis_u[0], 0.0];
    let e2 = [0.0, 0.0, 1.0];
    let base_center = add3(form.origin_m, axis_origin);
    let end_center = add3(base_center, scale3(axis_u, height));

    let segs: usize = ((angle_deg / 15.0).ceil() as usize).clamp(8, 24);
    let full_circle = (angle_deg - 360.0).abs() < 1e-6;
    let angle_rad = angle_deg.to_radians();
    let ring_pts = if full_circle { segs } else { segs + 1 };

    let mut vertices = Vec::with_capacity(2 * ring_pts + 2);
    let bot_center = 0u32;
    let top_center = 1u32;
    vertices.push(base_center);
    vertices.push(end_center);
    for i in 0..ring_pts {
        let theta = angle_rad * (i as f64) / (segs as f64);
        let radial = add3(scale3(e1, radius * theta.cos()), scale3(e2, radius * theta.sin()));
        vertices.push(add3(base_center, radial));
    }
    let top_ring_start = 2 + ring_pts;
    for i in 0..ring_pts {
        let theta = angle_rad * (i as f64) / (segs as f64);
        let radial = add3(scale3(e1, radius * theta.cos()), scale3(e2, radius * theta.sin()));
        vertices.push(add3(end_center, radial));
    }

    let mut triangles = Vec::new();
    for i in 0..segs {
        let next = if full_circle { (i + 1) % segs } else { i + 1 };
        let b0 = (2 + i) as u32;
        let b1 = (2 + next) as u32;
        let t0 = (top_ring_start + i) as u32;
        let t1 = (top_ring_start + next) as u32;
        // Bottom fan
        triangles.push([bot_center, b1, b0]);
        // Top fan
        triangles.push([top_center, t0, t1]);
        // Outer arc wall
        triangles.push([b0, b1, t1]);
        triangles.push([b0, t1, t0]);
    }
    if !full_circle {
        let b_first = 2u32;
        let t_first = top_ring_start as u32;
        let b_last = (2 + segs) as u32;
        let t_last = (top_ring_start + segs) as u32;
        // Start radial cut plane
        triangles.push([bot_center, b_first, t_first]);
        triangles.push([bot_center, t_first, top_center]);
        // End radial cut plane
        triangles.push([bot_center, top_center, t_last]);
        triangles.push([bot_center, t_last, b_last]);
    }

    let (bbox_min, bbox_max, volume_m3, surface_area_m2, watertight) = compute_mesh_metrics(&vertices, &triangles);
    Ok(FormMesh {
        is_void: form.is_void,
        vertices,
        triangles,
        bbox_min,
        bbox_max,
        volume_m3,
        surface_area_m2,
        watertight,
        rfa_primitive: SolidPrimitive::Revolve { id: form.id.clone(), radius_m: radius, height_m: height, angle_deg },
    })
}

fn tessellate_sweep(form: &ParametricFormSpec, eval: &BTreeMap<String, f64>) -> Result<FormMesh, (StatusCode, String)> {
    let radius = resolve_dim("sweep.radius", form.radius_m, form.radius_param.as_deref(), eval)?;
    let inner_radius = form.inner_radius_m.unwrap_or(0.0);
    if !inner_radius.is_finite() || inner_radius < 0.0 || inner_radius >= radius {
        return Err((StatusCode::BAD_REQUEST, "sweep.inner_radius_m violates IFC InnerRadiusSize (must be in [0, radius_m))".to_string()));
    }
    let pts = form
        .directrix_m
        .as_ref()
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "sweep.directrix_m is required (IFC DirectrixBounded / DirectrixDim = 3)".to_string()))?;
    if pts.len() < 2 || pts.len() > MAX_DIRECTRIX_POINTS {
        return Err((StatusCode::BAD_REQUEST, format!("sweep.directrix_m must have 2..={MAX_DIRECTRIX_POINTS} 3D points")));
    }
    for &p in pts {
        check_vec3("sweep.directrix_m", p)?;
    }

    // Compute total bounded path length & reject zero-length directrix
    let mut total_len = 0.0;
    let mut clean_pts: Vec<[f64; 3]> = Vec::with_capacity(pts.len());
    for &p in pts {
        let wp = add3(form.origin_m, p);
        if let Some(&prev) = clean_pts.last() {
            let d = norm3(sub3(wp, prev));
            if d > 1e-6 {
                total_len += d;
                clean_pts.push(wp);
            }
        } else {
            clean_pts.push(wp);
        }
    }
    if clean_pts.len() < 2 || total_len <= 1e-5 {
        return Err((StatusCode::BAD_REQUEST, "sweep.directrix_m must have positive length".to_string()));
    }

    // Sweep an 8-gon tube along directrix segments using a continuous parallel-transport (Bishop) frame.
    // When inner_radius > 0, emit inner bore walls + annular end caps for exact hollow-tube B-rep metrics.
    let sides = 8usize;
    let hollow = inner_radius > 1e-9;
    let mut vertices: Vec<[f64; 3]> = Vec::new();
    let mut triangles: Vec<[u32; 3]> = Vec::new();
    let mut outer_rings: Vec<u32> = Vec::with_capacity(clean_pts.len());
    let mut inner_rings: Vec<u32> = Vec::with_capacity(clean_pts.len());

    let mut prev_u: Option<[f64; 3]> = None;
    for (idx, &center) in clean_pts.iter().enumerate() {
        let tangent = if idx == 0 {
            normalize3(sub3(clean_pts[1], clean_pts[0])).unwrap_or([0.0, 0.0, 1.0])
        } else if idx + 1 == clean_pts.len() {
            normalize3(sub3(clean_pts[idx], clean_pts[idx - 1])).unwrap_or([0.0, 0.0, 1.0])
        } else {
            let t0 = normalize3(sub3(clean_pts[idx], clean_pts[idx - 1])).unwrap_or([0.0, 0.0, 1.0]);
            let t1 = normalize3(sub3(clean_pts[idx + 1], clean_pts[idx])).unwrap_or([0.0, 0.0, 1.0]);
            normalize3(add3(t0, t1)).unwrap_or(t0)
        };
        let u_axis = if let Some(pu) = prev_u {
            let proj = sub3(pu, scale3(tangent, dot3(pu, tangent)));
            normalize3(proj).unwrap_or_else(|| {
                let ref_up = if tangent[2].abs() < 0.9 { [0.0, 0.0, 1.0] } else { [1.0, 0.0, 0.0] };
                normalize3(cross3(ref_up, tangent)).unwrap_or([1.0, 0.0, 0.0])
            })
        } else {
            let ref_up = if tangent[2].abs() < 0.9 { [0.0, 0.0, 1.0] } else { [1.0, 0.0, 0.0] };
            normalize3(cross3(ref_up, tangent)).unwrap_or([1.0, 0.0, 0.0])
        };
        let v_axis = normalize3(cross3(tangent, u_axis)).unwrap_or([0.0, 1.0, 0.0]);
        prev_u = Some(u_axis);

        outer_rings.push(vertices.len() as u32);
        for s in 0..sides {
            let a = std::f64::consts::TAU * (s as f64) / (sides as f64);
            let offset = add3(scale3(u_axis, radius * a.cos()), scale3(v_axis, radius * a.sin()));
            vertices.push(add3(center, offset));
        }
        if hollow {
            inner_rings.push(vertices.len() as u32);
            for s in 0..sides {
                let a = std::f64::consts::TAU * (s as f64) / (sides as f64);
                let offset = add3(scale3(u_axis, inner_radius * a.cos()), scale3(v_axis, inner_radius * a.sin()));
                vertices.push(add3(center, offset));
            }
        }
    }

    // Outer side quads between adjacent rings
    for seg in 0..(clean_pts.len() - 1) {
        let r0 = outer_rings[seg];
        let r1 = outer_rings[seg + 1];
        for s in 0..sides {
            let sn = ((s + 1) % sides) as u32;
            let su = s as u32;
            triangles.push([r0 + su, r0 + sn, r1 + sn]);
            triangles.push([r0 + su, r1 + sn, r1 + su]);
        }
    }
    if hollow {
        // Inner bore walls (inward-facing normals)
        for seg in 0..(clean_pts.len() - 1) {
            let i0 = inner_rings[seg];
            let i1 = inner_rings[seg + 1];
            for s in 0..sides {
                let sn = ((s + 1) % sides) as u32;
                let su = s as u32;
                triangles.push([i0 + su, i1 + sn, i0 + sn]);
                triangles.push([i0 + su, i1 + su, i1 + sn]);
            }
        }
        // Annular start & end caps
        let (o_start, i_start) = (outer_rings[0], inner_rings[0]);
        let (o_end, i_end) = (*outer_rings.last().unwrap(), *inner_rings.last().unwrap());
        for s in 0..sides {
            let sn = ((s + 1) % sides) as u32;
            let su = s as u32;
            // Start cap (outward normal = -tangent)
            triangles.push([o_start + su, i_start + sn, o_start + sn]);
            triangles.push([o_start + su, i_start + su, i_start + sn]);
            // End cap (outward normal = +tangent)
            triangles.push([o_end + su, o_end + sn, i_end + sn]);
            triangles.push([o_end + su, i_end + sn, i_end + su]);
        }
    } else {
        // Solid start & end caps
        let start_center_idx = vertices.len() as u32;
        vertices.push(clean_pts[0]);
        let end_center_idx = vertices.len() as u32;
        vertices.push(*clean_pts.last().unwrap());
        let r_start = outer_rings[0];
        let r_end = *outer_rings.last().unwrap();
        for s in 0..sides {
            let sn = ((s + 1) % sides) as u32;
            let su = s as u32;
            triangles.push([start_center_idx, r_start + sn, r_start + su]);
            triangles.push([end_center_idx, r_end + su, r_end + sn]);
        }
    }

    let (bbox_min, bbox_max, volume_m3, surface_area_m2, watertight) = compute_mesh_metrics(&vertices, &triangles);
    Ok(FormMesh {
        is_void: form.is_void,
        vertices,
        triangles,
        bbox_min,
        bbox_max,
        volume_m3,
        surface_area_m2,
        watertight,
        rfa_primitive: SolidPrimitive::Sweep { id: form.id.clone(), radius_m: radius, length_m: total_len },
    })
}

fn tessellate_blend(form: &ParametricFormSpec, eval: &BTreeMap<String, f64>) -> Result<FormMesh, (StatusCode, String)> {
    let bw = resolve_dim("blend.bottom_width", form.bottom_width_m, form.bottom_width_param.as_deref(), eval)?;
    let tw = resolve_dim("blend.top_width", form.top_width_m, form.top_width_param.as_deref(), eval)?;
    let d = if form.depth_m.is_some() || form.depth_param.is_some() {
        resolve_dim("blend.depth", form.depth_m, form.depth_param.as_deref(), eval)?
    } else {
        bw.min(tw)
    };
    let td = if form.top_depth_m.is_some() || form.top_depth_param.is_some() {
        resolve_dim("blend.top_depth", form.top_depth_m, form.top_depth_param.as_deref(), eval)?
    } else {
        d
    };
    let h = resolve_dim("blend.height", form.height_m, form.height_param.as_deref(), eval)?;

    let ox = form.origin_m[0];
    let oy = form.origin_m[1];
    let oz = form.origin_m[2];
    let top_x_off = 0.5 * (bw - tw);
    let top_y_off = 0.5 * (d - td);
    let vertices = vec![
        [ox, oy, oz],
        [ox + bw, oy, oz],
        [ox + bw, oy + d, oz],
        [ox, oy + d, oz],
        [ox + top_x_off, oy + top_y_off, oz + h],
        [ox + top_x_off + tw, oy + top_y_off, oz + h],
        [ox + top_x_off + tw, oy + top_y_off + td, oz + h],
        [ox + top_x_off, oy + top_y_off + td, oz + h],
    ];
    let triangles = vec![
        // Bottom
        [0, 2, 1],
        [0, 3, 2],
        // Top
        [4, 5, 6],
        [4, 6, 7],
        // Sides
        [0, 1, 5],
        [0, 5, 4],
        [1, 2, 6],
        [1, 6, 5],
        [2, 3, 7],
        [2, 7, 6],
        [3, 0, 4],
        [3, 4, 7],
    ];
    let (bbox_min, bbox_max, volume_m3, surface_area_m2, watertight) = compute_mesh_metrics(&vertices, &triangles);
    Ok(FormMesh {
        is_void: form.is_void,
        vertices,
        triangles,
        bbox_min,
        bbox_max,
        volume_m3,
        surface_area_m2,
        watertight,
        rfa_primitive: SolidPrimitive::Blend { id: form.id.clone(), bottom_width_m: bw, top_width_m: tw, height_m: h },
    })
}

fn aabb_volume(bmin: [f64; 3], bmax: [f64; 3]) -> f64 {
    let mut prod = 1.0;
    for k in 0..3 {
        let d = bmax[k] - bmin[k];
        if d <= 0.0 {
            return 0.0;
        }
        prod *= d;
    }
    prod
}

fn aabb_intersection(a_min: [f64; 3], a_max: [f64; 3], b_min: [f64; 3], b_max: [f64; 3]) -> Option<([f64; 3], [f64; 3])> {
    let mut mn = [0.0; 3];
    let mut mx = [0.0; 3];
    for k in 0..3 {
        mn[k] = a_min[k].max(b_min[k]);
        mx[k] = a_max[k].min(b_max[k]);
        if mx[k] - mn[k] <= 1e-12 {
            return None;
        }
    }
    Some((mn, mx))
}

/// Exact 3D coordinate-compression union volume of a list of axis-aligned boxes.
/// Prevents double-counting when multiple voids overlap inside a solid.
fn union_aabb_volume(boxes: &[([f64; 3], [f64; 3])]) -> f64 {
    if boxes.is_empty() {
        return 0.0;
    }
    if boxes.len() == 1 {
        return aabb_volume(boxes[0].0, boxes[0].1);
    }
    let mut xs = Vec::with_capacity(boxes.len() * 2);
    let mut ys = Vec::with_capacity(boxes.len() * 2);
    let mut zs = Vec::with_capacity(boxes.len() * 2);
    for &(mn, mx) in boxes {
        xs.push(mn[0]);
        xs.push(mx[0]);
        ys.push(mn[1]);
        ys.push(mx[1]);
        zs.push(mn[2]);
        zs.push(mx[2]);
    }
    let dedup_sorted = |v: &mut Vec<f64>| {
        v.sort_by(|a, b| a.total_cmp(b));
        v.dedup_by(|a, b| (*a - *b).abs() <= 1e-12);
    };
    dedup_sorted(&mut xs);
    dedup_sorted(&mut ys);
    dedup_sorted(&mut zs);

    let mut vol = 0.0;
    for ix in 0..xs.len().saturating_sub(1) {
        let cx = 0.5 * (xs[ix] + xs[ix + 1]);
        let dx = xs[ix + 1] - xs[ix];
        for iy in 0..ys.len().saturating_sub(1) {
            let cy = 0.5 * (ys[iy] + ys[iy + 1]);
            let dy = ys[iy + 1] - ys[iy];
            for iz in 0..zs.len().saturating_sub(1) {
                let cz = 0.5 * (zs[iz] + zs[iz + 1]);
                if boxes.iter().any(|&(mn, mx)| cx >= mn[0] && cx <= mx[0] && cy >= mn[1] && cy <= mx[1] && cz >= mn[2] && cz <= mx[2]) {
                    vol += dx * dy * (zs[iz + 1] - zs[iz]);
                }
            }
        }
    }
    vol
}

fn tessellate_family_forms(
    forms: &[ParametricFormSpec],
    evaluated: &BTreeMap<String, f64>,
) -> Result<(BrepMeshSummary, Vec<SolidPrimitive>), (StatusCode, String)> {
    if forms.is_empty() || forms.len() > MAX_FAMILY_FORMS {
        return Err((StatusCode::BAD_REQUEST, format!("forms must contain 1..={MAX_FAMILY_FORMS} solid/void entries")));
    }
    let mut seen_ids = BTreeSet::new();
    let mut meshes = Vec::with_capacity(forms.len());
    let mut has_advanced = false;
    let mut total_tris = 0usize;

    for form in forms {
        let fid = check_clean_text("form.id", &form.id, 64)?;
        if !seen_ids.insert(fid) {
            return Err((StatusCode::BAD_REQUEST, format!("duplicate form id '{}'", form.id)));
        }
        check_vec3("form.origin_m", form.origin_m)?;
        let mesh = match form.kind {
            ParametricFormKind::Extrusion => tessellate_extrusion(form, evaluated)?,
            ParametricFormKind::Revolve => tessellate_revolve(form, evaluated)?,
            ParametricFormKind::Sweep => {
                has_advanced = true;
                tessellate_sweep(form, evaluated)?
            }
            ParametricFormKind::Blend => {
                has_advanced = true;
                tessellate_blend(form, evaluated)?
            }
        };
        total_tris = total_tris.saturating_add(mesh.triangles.len());
        if total_tris > MAX_BREP_TRIANGLES {
            return Err((StatusCode::BAD_REQUEST, format!("family B-rep triangle count exceeds cap {MAX_BREP_TRIANGLES}")));
        }
        meshes.push(mesh);
    }

    let solids: Vec<&FormMesh> = meshes.iter().filter(|m| !m.is_void).collect();
    let voids: Vec<&FormMesh> = meshes.iter().filter(|m| m.is_void).collect();
    if solids.is_empty() {
        return Err((StatusCode::BAD_REQUEST, "parametric family must include at least one non-void solid form".to_string()));
    }

    let mut bmin = [f64::INFINITY; 3];
    let mut bmax = [f64::NEG_INFINITY; 3];
    let mut gross_vol = 0.0;
    let mut surface_area = 0.0;
    let mut vertex_count = 0usize;
    let mut triangle_count = 0usize;
    let mut all_watertight = true;
    let mut rfa_primitives = Vec::with_capacity(solids.len());

    for s in &solids {
        for k in 0..3 {
            bmin[k] = bmin[k].min(s.bbox_min[k]);
            bmax[k] = bmax[k].max(s.bbox_max[k]);
        }
        gross_vol += s.volume_m3;
        surface_area += s.surface_area_m2;
        vertex_count += s.vertices.len();
        triangle_count += s.triangles.len();
        all_watertight &= s.watertight;
        rfa_primitives.push(s.rfa_primitive.clone());
    }

    // Compute unioned void-cut volume without double-counting overlapping voids or over-subtracting non-box solids.
    for v in &voids {
        vertex_count += v.vertices.len();
        triangle_count += v.triangles.len();
        all_watertight &= v.watertight;
    }
    let mut void_cut = 0.0;
    if !voids.is_empty() {
        for s in &solids {
            let mut clipped_voids: Vec<([f64; 3], [f64; 3])> = Vec::new();
            let mut max_void_vol = 0.0;
            for v in &voids {
                if let Some(inter) = aabb_intersection(v.bbox_min, v.bbox_max, s.bbox_min, s.bbox_max) {
                    clipped_voids.push(inter);
                    max_void_vol += v.volume_m3;
                }
            }
            if !clipped_voids.is_empty() {
                let s_aabb_vol = aabb_volume(s.bbox_min, s.bbox_max);
                let fill_ratio = if s_aabb_vol > 1e-12 { (s.volume_m3 / s_aabb_vol).min(1.0) } else { 1.0 };
                let union_vol = union_aabb_volume(&clipped_voids) * fill_ratio;
                void_cut += union_vol.min(s.volume_m3).min(max_void_vol);
            }
        }
    }
    void_cut = void_cut.min(gross_vol);
    let net_vol = (gross_vol - void_cut).max(0.0);

    let summary = BrepMeshSummary {
        solid_form_count: solids.len(),
        void_form_count: voids.len(),
        vertex_count,
        triangle_count,
        is_watertight: all_watertight,
        gross_solid_volume_m3: (gross_vol * 1e6).round() / 1e6,
        void_cut_volume_m3: (void_cut * 1e6).round() / 1e6,
        net_solid_volume_m3: (net_vol * 1e6).round() / 1e6,
        surface_area_m2: (surface_area * 1e6).round() / 1e6,
        local_bbox_min_m: bmin,
        local_bbox_max_m: bmax,
        ifc_representation_type: if has_advanced { "AdvancedSweptSolid" } else { "SweptSolid" }.to_string(),
    };
    Ok((summary, rfa_primitives))
}

fn rotated_world_aabb(local_min: [f64; 3], local_max: [f64; 3], origin_m: [f64; 3], yaw_rad: f64) -> ([f64; 3], [f64; 3]) {
    let (s, c) = yaw_rad.sin_cos();
    let xs = [local_min[0], local_max[0]];
    let ys = [local_min[1], local_max[1]];
    let mut wmin = [f64::INFINITY, f64::INFINITY, origin_m[2] + local_min[2]];
    let mut wmax = [f64::NEG_INFINITY, f64::NEG_INFINITY, origin_m[2] + local_max[2]];
    for &lx in &xs {
        for &ly in &ys {
            let wx = origin_m[0] + lx * c - ly * s;
            let wy = origin_m[1] + lx * s + ly * c;
            wmin[0] = wmin[0].min(wx);
            wmin[1] = wmin[1].min(wy);
            wmax[0] = wmax[0].max(wx);
            wmax[1] = wmax[1].max(wy);
        }
    }
    (wmin, wmax)
}

fn record_to_dto(
    rec: &ParametricFamilyRecord,
    eval_order: Vec<String>,
    constraint_results: Vec<ConstraintEvaluationDto>,
) -> ParametricFamilyDto {
    ParametricFamilyDto {
        id: rec.id,
        name: rec.name.clone(),
        category: format!("{:?}", rec.category),
        parameters: rec.parameters.clone(),
        evaluated_parameters: rec.evaluated_parameters.clone(),
        evaluation_order: eval_order,
        all_constraints_satisfied: rec.all_constraints_satisfied,
        constraint_results,
        form_count: rec.forms.len(),
        type_preset_names: rec.type_presets.keys().cloned().collect(),
        brep_summary: rec.brep_summary.clone(),
    }
}

fn revit_param_type_from_unit(unit_label: &str) -> &'static str {
    match unit_label.trim().to_ascii_lowercase().as_str() {
        "m" | "mm" | "cm" | "ft" | "in" | "length" => "Length",
        "deg" | "rad" | "angle" => "Angle",
        "m2" | "m^2" | "sqft" | "ft2" | "area" => "Area",
        "m3" | "m^3" | "cuft" | "ft3" | "volume" => "Volume",
        _ => "Number",
    }
}

pub(crate) async fn author_parametric_family_inner(
    state: &StudioState,
    actor: &str,
    req: AuthorParametricFamilyRequest,
) -> Result<ParametricFamilyDto, (StatusCode, String)> {
    let name = check_clean_text("name", &req.name, 128)?;
    let category = parse_supported_category(&req.category)?;
    let workset = workset_for_category(category);
    ensure_workset_not_locked_by_other(state, actor, workset)?;

    if req.types.len() > MAX_FAMILY_TYPE_PRESETS {
        return Err((StatusCode::BAD_REQUEST, format!("too many type presets (max {MAX_FAMILY_TYPE_PRESETS})")));
    }

    // If updating an existing family and req.types is omitted, snapshot existing presets for re-validation.
    let (existing_category_opt, presets_to_validate): (Option<CategoryId>, BTreeMap<String, BTreeMap<String, f64>>) =
        if let Some(existing_id) = req.id {
            let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
            let existing = cat
                .parametric_families
                .get(&existing_id)
                .ok_or_else(|| (StatusCode::NOT_FOUND, format!("parametric family #{existing_id} not found")))?;
            let presets = if req.types.is_empty() {
                existing.type_presets.clone()
            } else {
                let mut m = BTreeMap::new();
                for tp in &req.types {
                    let tname = check_clean_text("type.name", &tp.name, 96)?;
                    validate_base_params(&tp.overrides)?;
                    m.insert(tname, tp.overrides.clone());
                }
                m
            };
            (Some(existing.category), presets)
        } else {
            let mut m = BTreeMap::new();
            for tp in &req.types {
                let tname = check_clean_text("type.name", &tp.name, 96)?;
                validate_base_params(&tp.overrides)?;
                m.insert(tname, tp.overrides.clone());
            }
            (None, m)
        };

    if let Some(old_cat) = existing_category_opt {
        ensure_workset_not_locked_by_other(state, actor, workset_for_category(old_cat))?;
    }

    let params_clone = req.parameters.clone();
    let formulas_clone = req.formulas.clone();
    let constraints_clone = req.constraints.clone();
    let forms_clone = req.forms.clone();
    let presets_clone = presets_to_validate.clone();
    let (evaluated, brep_summary) = tokio::task::spawn_blocking(move || {
        let evaluated = evaluate_formulas_and_constraints(category, &params_clone, &formulas_clone, &constraints_clone)?;
        if !evaluated.all_constraints_satisfied {
            let failed: Vec<String> =
                evaluated.constraint_results.iter().filter(|c| !c.satisfied).map(|c| format!("{}: {}", c.name, c.message)).collect();
            return Err((StatusCode::UNPROCESSABLE_ENTITY, format!("family constraints not satisfied: {}", failed.join("; "))));
        }
        let (brep_summary, _rfa_prims) = tessellate_family_forms(&forms_clone, &evaluated.values)?;
        // Validate every incoming or retained type preset against the updated formulas, constraints & forms.
        for (tname, overrides) in &presets_clone {
            let mut merged = params_clone.clone();
            for (k, &v) in overrides {
                merged.insert(k.clone(), v);
            }
            let tev = evaluate_formulas_and_constraints(category, &merged, &formulas_clone, &constraints_clone)
                .map_err(|(st, msg)| (st, format!("type preset '{tname}' failed evaluation: {msg}")))?;
            if !tev.all_constraints_satisfied {
                return Err((StatusCode::UNPROCESSABLE_ENTITY, format!("type preset '{tname}' violates updated family constraints")));
            }
            let _ = tessellate_family_forms(&forms_clone, &tev.values)
                .map_err(|(st, msg)| (st, format!("type preset '{tname}' failed B-rep tessellation: {msg}")))?;
        }
        Ok((evaluated, brep_summary))
    })
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("author worker failed: {e}")))??;

    // Acquire canonical lock order: writer -> history -> catalog, then re-verify workset lease(s) inside locks (zero TOCTOU).
    let _w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let _h = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    ensure_workset_not_locked_by_other(state, actor, workset)?;
    let fam_id = if let Some(existing_id) = req.id {
        let Some(existing) = cat.parametric_families.get(&existing_id) else {
            return Err((StatusCode::NOT_FOUND, format!("parametric family #{existing_id} not found")));
        };
        let old_ws = workset_for_category(existing.category);
        if old_ws != workset {
            ensure_workset_not_locked_by_other(state, actor, old_ws)?;
        }
        existing_id
    } else {
        if cat.parametric_families.len() >= MAX_PARAMETRIC_FAMILIES {
            return Err((StatusCode::BAD_REQUEST, format!("parametric family cap reached ({MAX_PARAMETRIC_FAMILIES})")));
        }
        let id = cat.next_parametric_family_id.max(1);
        cat.next_parametric_family_id = id.saturating_add(1);
        id
    };

    let rec = ParametricFamilyRecord {
        id: fam_id,
        name,
        category,
        parameters: req.parameters,
        formulas: req.formulas,
        constraints: req.constraints,
        forms: req.forms,
        type_presets: presets_to_validate,
        evaluated_parameters: evaluated.values,
        all_constraints_satisfied: evaluated.all_constraints_satisfied,
        brep_summary,
    };
    let dto = record_to_dto(&rec, evaluated.evaluation_order, evaluated.constraint_results);
    cat.parametric_families.insert(fam_id, rec);
    drop(cat);
    drop(_h);
    drop(_w);

    state.emit_studio_event("parametric_family_authored", actor, Some(fam_id), Some(dto.name.clone()));
    Ok(dto)
}

pub(crate) fn list_parametric_families_inner(state: &StudioState) -> Result<Value, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let items: Vec<ParametricFamilyDto> = cat.parametric_families.values().map(|rec| record_to_dto(rec, Vec::new(), Vec::new())).collect();
    Ok(json!({ "families": items, "count": items.len() }))
}

pub(crate) async fn export_parametric_family_rfa_inner(
    state: &StudioState,
    family_id: u32,
) -> Result<(String, Vec<u8>), (StatusCode, String)> {
    let rec = {
        let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
        cat.parametric_families
            .get(&family_id)
            .cloned()
            .ok_or_else(|| (StatusCode::NOT_FOUND, format!("parametric family #{family_id} not found")))?
    };

    tokio::task::spawn_blocking(move || {
        let (summary, rfa_prims) = tessellate_family_forms(&rec.forms, &rec.evaluated_parameters)?;
        let bmin = summary.local_bbox_min_m;
        let bmax = summary.local_bbox_max_m;
        let bounds = FeetBox::from_meters(bmin, bmax).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid family bounds: {e}")))?;
        let safe_file: String =
            rec.name.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).take(64).collect();
        let filename = format!("{}.rfa", if safe_file.is_empty() { format!("family_{family_id}") } else { safe_file });

        let mut unit_by_param: BTreeMap<&str, &'static str> = BTreeMap::new();
        for f in &rec.formulas {
            unit_by_param.insert(f.parameter_name.as_str(), revit_param_type_from_unit(&f.unit_label));
        }
        let param_type = |k: &str| -> String {
            if let Some(&ty) = unit_by_param.get(k) {
                ty.to_string()
            } else {
                let kl = k.to_ascii_lowercase();
                if kl.contains("width") || kl.contains("height") || kl.contains("depth") || kl.contains("thick") || kl.contains("radius") {
                    "Length".to_string()
                } else if kl.contains("angle") || kl.contains("yaw") {
                    "Angle".to_string()
                } else if kl.contains("area") {
                    "Area".to_string()
                } else if kl.contains("vol") {
                    "Volume".to_string()
                } else {
                    "Number".to_string()
                }
            }
        };

        let mut writer = RvtWriter::new_family(2025, &filename, rec.category, bounds);
        let mut family_types = Vec::new();
        let mut default_params: Vec<(String, String, String)> =
            rec.evaluated_parameters.iter().map(|(k, v)| (k.clone(), param_type(k), format!("{v:.6}"))).collect();
        default_params.push(("VoidFormCount".to_string(), "Number".to_string(), summary.void_form_count.to_string()));
        default_params.push(("VoidCutVolume_m3".to_string(), "Volume".to_string(), format!("{:.6}", summary.void_cut_volume_m3)));
        default_params.push(("NetSolidVolume_m3".to_string(), "Volume".to_string(), format!("{:.6}", summary.net_solid_volume_m3)));
        family_types.push(FamilyTypeSpec { name: "Default".to_string(), parameters: default_params });

        for (tname, overrides) in &rec.type_presets {
            let mut merged = rec.parameters.clone();
            for (k, &v) in overrides {
                merged.insert(k.clone(), v);
            }
            let ev = evaluate_formulas_and_constraints(rec.category, &merged, &rec.formulas, &rec.constraints)
                .map_err(|(st, msg)| (st, format!("RFA export failed on type preset '{tname}': {msg}")))?;
            if !ev.all_constraints_satisfied {
                return Err((
                    StatusCode::UNPROCESSABLE_ENTITY,
                    format!("RFA export failed: type preset '{tname}' violates family constraints"),
                ));
            }
            let (tsum, _) = tessellate_family_forms(&rec.forms, &ev.values)?;
            let mut tparams: Vec<(String, String, String)> =
                ev.values.iter().map(|(k, v)| (k.clone(), param_type(k), format!("{v:.6}"))).collect();
            tparams.push(("VoidFormCount".to_string(), "Number".to_string(), tsum.void_form_count.to_string()));
            tparams.push(("VoidCutVolume_m3".to_string(), "Volume".to_string(), format!("{:.6}", tsum.void_cut_volume_m3)));
            tparams.push(("NetSolidVolume_m3".to_string(), "Volume".to_string(), format!("{:.6}", tsum.net_solid_volume_m3)));
            family_types.push(FamilyTypeSpec { name: tname.clone(), parameters: tparams });
        }

        writer.with_part_atom(PartAtomSpec {
            title: rec.name.clone(),
            category: format!("{:?}", rec.category),
            updated: None,
            product_version: Some("RevCraft Studio 2025".to_string()),
            omniclass: None,
            family_types,
            solids: rfa_prims,
        });
        for f in &rec.formulas {
            writer.add_family_formula(FamilyFormulaSpec {
                parameter_name: f.parameter_name.clone(),
                expression: f.expression.clone(),
                unit_label: f.unit_label.clone(),
            });
        }
        for (idx, c) in rec.constraints.iter().enumerate() {
            let kind = parse_constraint_kind(&c.kind)?;
            writer.add_family_constraint(FamilyConstraintSpec {
                id: (idx as u32) + 1,
                name: c.name.clone(),
                kind,
                parameter_name: c.parameter_name.clone(),
                target_element_ids: Vec::new(),
                min_value: c.min_value,
                max_value: c.max_value,
                locked_value: c.locked_value,
                locked: c.locked,
                partition_id: None,
            });
        }

        let bytes = writer.to_bytes().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "RFA binary serialization failed".to_string()))?;
        if bytes.len() > MAX_RFA_EXPORT_BYTES {
            return Err((StatusCode::PAYLOAD_TOO_LARGE, "exported .rfa exceeds size cap".to_string()));
        }
        Ok((filename, bytes))
    })
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("RFA export worker failed: {e}")))?
}

pub(crate) async fn flex_family_types_inner(
    state: &StudioState,
    actor: &str,
    role: Role,
    family_id: u32,
    req: FlexFamilyTypesRequest,
) -> Result<FlexFamilyTypesResponse, (StatusCode, String)> {
    if !req.dry_run && role < Role::Editor {
        return Err((StatusCode::FORBIDDEN, "Editor role required to persist flexed types".to_string()));
    }
    if req.types.is_empty() || req.types.len() > MAX_FAMILY_TYPE_PRESETS {
        return Err((StatusCode::BAD_REQUEST, format!("types must contain 1..={MAX_FAMILY_TYPE_PRESETS} entries")));
    }

    let snapshot = {
        let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
        cat.parametric_families
            .get(&family_id)
            .cloned()
            .ok_or_else(|| (StatusCode::NOT_FOUND, format!("parametric family #{family_id} not found")))?
    };

    if !req.dry_run {
        ensure_workset_not_locked_by_other(state, actor, workset_for_category(snapshot.category))?;
    }

    let req_types = req.types.clone();
    let snap_eval = snapshot.clone();
    let results: Vec<(String, BTreeMap<String, f64>, FlexTypeResultDto)> = tokio::task::spawn_blocking(move || {
        let mut out = Vec::with_capacity(req_types.len());
        for tp in req_types {
            let tname = match check_clean_text("type.name", &tp.name, 96) {
                Ok(n) => n,
                Err((_, msg)) => {
                    out.push((
                        tp.name.clone(),
                        tp.overrides,
                        FlexTypeResultDto {
                            name: tp.name,
                            passed: false,
                            error: Some(msg),
                            evaluated_parameters: BTreeMap::new(),
                            constraint_results: Vec::new(),
                            brep_summary: None,
                        },
                    ));
                    continue;
                }
            };
            if let Err((_, msg)) = validate_base_params(&tp.overrides) {
                out.push((
                    tname.clone(),
                    tp.overrides,
                    FlexTypeResultDto {
                        name: tname,
                        passed: false,
                        error: Some(msg),
                        evaluated_parameters: BTreeMap::new(),
                        constraint_results: Vec::new(),
                        brep_summary: None,
                    },
                ));
                continue;
            }
            let mut merged = snap_eval.parameters.clone();
            for (k, &v) in &tp.overrides {
                merged.insert(k.clone(), v);
            }
            match evaluate_formulas_and_constraints(snap_eval.category, &merged, &snap_eval.formulas, &snap_eval.constraints) {
                Err((_, msg)) => {
                    out.push((
                        tname.clone(),
                        tp.overrides,
                        FlexTypeResultDto {
                            name: tname,
                            passed: false,
                            error: Some(msg),
                            evaluated_parameters: BTreeMap::new(),
                            constraint_results: Vec::new(),
                            brep_summary: None,
                        },
                    ));
                }
                Ok(ev) => match tessellate_family_forms(&snap_eval.forms, &ev.values) {
                    Err((_, msg)) => {
                        out.push((
                            tname.clone(),
                            tp.overrides,
                            FlexTypeResultDto {
                                name: tname,
                                passed: false,
                                error: Some(msg),
                                evaluated_parameters: ev.values,
                                constraint_results: ev.constraint_results,
                                brep_summary: None,
                            },
                        ));
                    }
                    Ok((summary, _)) => {
                        let passed = ev.all_constraints_satisfied;
                        let err = if passed { None } else { Some("one or more family constraints violated".to_string()) };
                        out.push((
                            tname.clone(),
                            tp.overrides,
                            FlexTypeResultDto {
                                name: tname,
                                passed,
                                error: err,
                                evaluated_parameters: ev.values,
                                constraint_results: ev.constraint_results,
                                brep_summary: Some(summary),
                            },
                        ));
                    }
                },
            }
        }
        out
    })
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("flex worker failed: {e}")))?;

    let all_passed = results.iter().all(|(_, _, r)| r.passed);
    let mut persisted_type_count = 0usize;
    let mut propagated_instance_ids = Vec::new();

    if !req.dry_run {
        if !all_passed {
            return Err((
                StatusCode::UNPROCESSABLE_ENTITY,
                "cannot persist flexed types: one or more presets failed validation".to_string(),
            ));
        }
        // Acquire canonical lock order: writer -> history -> catalog, then re-verify workset lease inside locks (zero TOCTOU).
        let mut w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
        let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
        let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

        let Some(rec) = cat.parametric_families.get_mut(&family_id) else {
            return Err((StatusCode::NOT_FOUND, format!("parametric family #{family_id} not found")));
        };
        ensure_workset_not_locked_by_other(state, actor, workset_for_category(rec.category))?;
        let mut brep_by_type: BTreeMap<String, BrepMeshSummary> = BTreeMap::new();
        for (tname, overrides, dto) in &results {
            if rec.type_presets.len() >= MAX_FAMILY_TYPE_PRESETS && !rec.type_presets.contains_key(tname) {
                return Err((StatusCode::BAD_REQUEST, format!("type preset cap reached ({MAX_FAMILY_TYPE_PRESETS})")));
            }
            rec.type_presets.insert(tname.clone(), overrides.clone());
            persisted_type_count += 1;
            if let Some(ref b) = dto.brep_summary {
                brep_by_type.insert(tname.clone(), b.clone());
            }
        }

        if req.propagate_to_instances {
            let mut changes: Vec<(ElementSpec, ElementSpec)> = Vec::new();
            let mut transform_changes: Vec<(u32, Option<ElementTransformRecord>, Option<ElementTransformRecord>)> = Vec::new();
            let matching_ids: Vec<(u32, String, f64)> = cat
                .parametric_family_instances
                .iter()
                .filter_map(|(&eid, (fid, tn))| {
                    if *fid == family_id && brep_by_type.contains_key(tn) {
                        let yaw_rad = cat.element_meta.get(&eid).and_then(|m| m.yaw_rad).unwrap_or(0.0);
                        return Some((eid, tn.clone(), yaw_rad));
                    }
                    None
                })
                .collect();

            for (eid, tname, yaw_rad) in matching_ids {
                let Some(brep) = brep_by_type.get(&tname) else { continue };
                let Some(el_idx) = w.elements.iter().position(|e| e.id == eid) else { continue };
                let before = w.elements[el_idx].clone();
                let bb = &before.bbox;
                let old_center =
                    [0.5 * (ft_to_m(bb.min[0]) + ft_to_m(bb.max[0])), 0.5 * (ft_to_m(bb.min[1]) + ft_to_m(bb.max[1])), ft_to_m(bb.min[2])];
                let local_cx = 0.5 * (brep.local_bbox_min_m[0] + brep.local_bbox_max_m[0]);
                let local_cy = 0.5 * (brep.local_bbox_min_m[1] + brep.local_bbox_max_m[1]);
                let (s, c) = yaw_rad.sin_cos();
                let origin_m = [
                    old_center[0] - (local_cx * c - local_cy * s),
                    old_center[1] - (local_cx * s + local_cy * c),
                    old_center[2] - brep.local_bbox_min_m[2],
                ];
                let (wmin, wmax) = rotated_world_aabb(brep.local_bbox_min_m, brep.local_bbox_max_m, origin_m, yaw_rad);
                for k in 0..3 {
                    validate_coord("propagated.min", wmin[k])?;
                    validate_coord("propagated.max", wmax[k])?;
                }
                let mut after = before.clone();
                after.bbox =
                    FeetBox::from_meters(wmin, wmax).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid propagated bounds: {e}")))?;
                w.elements[el_idx] = after.clone();
                changes.push((before, after));

                let prev_tf = w.element_transforms.iter().find(|t| t.element_id == eid).cloned();
                if let Some(mut tf) = prev_tf.clone() {
                    tf.bbox_min_m = wmin;
                    tf.bbox_max_m = wmax;
                    if let Some(pos) = w.element_transforms.iter().position(|t| t.element_id == eid) {
                        w.element_transforms[pos] = tf.clone();
                    }
                    transform_changes.push((eid, prev_tf, Some(tf)));
                }
                propagated_instance_ids.push(eid);
            }
            if !changes.is_empty() {
                hist.push_undo(StudioCommand::BatchUpdated { changes, transform_changes });
            }
        }
        drop(cat);
        drop(hist);
        drop(w);
        if !propagated_instance_ids.is_empty() {
            state.emit_studio_event("model_updated", actor, Some(family_id), Some("parametric_family_flex_propagated".to_string()));
        }
    }

    Ok(FlexFamilyTypesResponse {
        family_id,
        family_name: snapshot.name,
        dry_run: req.dry_run,
        all_passed,
        persisted_type_count,
        propagated_instance_ids,
        results: results.into_iter().map(|(_, _, r)| r).collect(),
    })
}

pub(crate) async fn place_family_instance_inner(
    state: &StudioState,
    actor: &str,
    family_id: u32,
    req: PlaceFamilyInstanceRequest,
) -> Result<PlaceFamilyInstanceResponse, (StatusCode, String)> {
    check_vec3("origin_m", req.origin_m)?;
    if !req.yaw_deg.is_finite() || !(-360.0..=360.0).contains(&req.yaw_deg) {
        return Err((StatusCode::BAD_REQUEST, "yaw_deg must be finite and in [-360, 360]".to_string()));
    }
    validate_base_params(&req.overrides)?;

    let rec = {
        let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
        cat.parametric_families
            .get(&family_id)
            .cloned()
            .ok_or_else(|| (StatusCode::NOT_FOUND, format!("parametric family #{family_id} not found")))?
    };

    ensure_workset_not_locked_by_other(state, actor, workset_for_category(rec.category))?;

    let type_name = match req.type_name.as_deref() {
        Some(t) if !t.trim().is_empty() => check_clean_text("type_name", t, 96)?,
        _ => "Default".to_string(),
    };
    let mut merged = rec.parameters.clone();
    if type_name != "Default" {
        let Some(preset) = rec.type_presets.get(&type_name) else {
            return Err((StatusCode::NOT_FOUND, format!("type preset '{type_name}' not found on parametric family #{family_id}")));
        };
        for (k, &v) in preset {
            merged.insert(k.clone(), v);
        }
    }
    for (k, &v) in &req.overrides {
        merged.insert(k.clone(), v);
    }

    let mark = match req.mark.as_deref() {
        Some(m) if !m.trim().is_empty() => check_clean_text("mark", m, 64)?,
        _ => format!("PF-{family_id}"),
    };
    let level_name = match req.level_name.as_deref() {
        Some(l) if !l.trim().is_empty() => check_clean_text("level_name", l, 64)?,
        _ => "Level 1".to_string(),
    };

    let origin_m = req.origin_m;
    let yaw_rad = req.yaw_deg.to_radians();
    let rec_eval = rec.clone();
    let (brep_summary, wmin, wmax) = tokio::task::spawn_blocking(move || {
        let ev = evaluate_formulas_and_constraints(rec_eval.category, &merged, &rec_eval.formulas, &rec_eval.constraints)?;
        if !ev.all_constraints_satisfied {
            return Err((StatusCode::UNPROCESSABLE_ENTITY, "instance parameters violate family constraints".to_string()));
        }
        let (brep_summary, _) = tessellate_family_forms(&rec_eval.forms, &ev.values)?;
        let (wmin, wmax) = rotated_world_aabb(brep_summary.local_bbox_min_m, brep_summary.local_bbox_max_m, origin_m, yaw_rad);
        for k in 0..3 {
            validate_coord("placed.bbox_min_m", wmin[k])?;
            validate_coord("placed.bbox_max_m", wmax[k])?;
            if wmin[k] < -MAX_COORD_M || wmax[k] > MAX_COORD_M {
                return Err((StatusCode::BAD_REQUEST, format!("placed instance exceeds ±{MAX_COORD_M} m world bounds")));
            }
        }
        Ok((brep_summary, wmin, wmax))
    })
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("place worker failed: {e}")))??;

    // Acquire canonical lock order: writer -> history -> catalog, then re-verify workset lease inside locks (zero TOCTOU).
    let mut w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let Some(live_rec) = cat.parametric_families.get(&family_id) else {
        return Err((StatusCode::NOT_FOUND, format!("parametric family #{family_id} not found")));
    };
    let live_category = live_rec.category;
    let live_name = live_rec.name.clone();
    ensure_workset_not_locked_by_other(state, actor, workset_for_category(live_category))?;

    let new_id = crate::allocate_next_id(&w, 2000);
    let bounds = FeetBox::from_meters(wmin, wmax).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid instance bounds: {e}")))?;
    let spec = ElementSpec { id: new_id, category: live_category, placed: true, bbox: bounds, refs: Vec::new() };
    w.elements.push(spec.clone());

    let meta = StudioElementMetadata {
        type_id: None,
        mark: mark.clone(),
        level_name: level_name.clone(),
        comments: format!(
            "ParametricFamily#{} ({}) netVol={:.4}m3 tris={}",
            family_id, type_name, brep_summary.net_solid_volume_m3, brep_summary.triangle_count
        ),
        unit_cost_override_usd: None,
        yaw_rad: Some(yaw_rad),
        host_wall_id: None,
    };
    cat.element_meta.insert(new_id, meta.clone());
    cat.parametric_family_instances.insert(new_id, (family_id, type_name.clone()));

    let created_transform = if yaw_rad.abs() > 1e-6 {
        let tf = ElementTransformRecord {
            element_id: new_id,
            category: live_category,
            partition_id: 21,
            bbox_min_m: wmin,
            bbox_max_m: wmax,
            yaw_rad,
            slope_deg: 0.0,
            arc_sagitta_m: 0.0,
            cantilever_m: 0.0,
            material_id: None,
            material_name: String::new(),
        };
        w.add_element_transform(tf.clone());
        Some(tf)
    } else {
        None
    };

    hist.push_undo(StudioCommand::Created {
        element: spec,
        phase: None,
        meta: Some(meta),
        transform: created_transform,
        parametric_instance: Some((family_id, type_name.clone())),
    });
    drop(cat);
    drop(hist);
    drop(w);

    state.emit_studio_event("element_created", actor, Some(new_id), Some(format!("{:?}", live_category)));

    Ok(PlaceFamilyInstanceResponse {
        element_id: new_id,
        family_id,
        family_name: live_name,
        type_name,
        category: format!("{:?}", live_category),
        mark,
        level_name,
        origin_m,
        yaw_rad,
        bbox_min_m: wmin,
        bbox_max_m: wmax,
        brep_summary,
    })
}

// --- HTTP Handlers ---

pub(crate) async fn api_list_parametric_families(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(list_parametric_families_inner(&state)?))
}

pub(crate) async fn api_author_parametric_family(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<AuthorParametricFamilyRequest>,
) -> Result<Json<ParametricFamilyDto>, (StatusCode, String)> {
    let principal = require_studio_role(&state, &headers, Role::Editor)?;
    Ok(Json(author_parametric_family_inner(&state, &principal.user, req).await?))
}

pub(crate) async fn api_export_parametric_family_rfa(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(family_id): Path<u32>,
) -> Result<Response, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let (filename, bytes) = export_parametric_family_rfa_inner(&state, family_id).await?;
    let mut resp = (StatusCode::OK, bytes).into_response();
    resp.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("application/octet-stream"));
    if let Ok(cd) = HeaderValue::from_str(&format!("attachment; filename=\"{filename}\"")) {
        resp.headers_mut().insert(header::CONTENT_DISPOSITION, cd);
    }
    resp.headers_mut().insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    Ok(resp)
}

pub(crate) async fn api_flex_family_types(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(family_id): Path<u32>,
    Json(req): Json<FlexFamilyTypesRequest>,
) -> Result<Json<FlexFamilyTypesResponse>, (StatusCode, String)> {
    let (principal, role) = require_studio_role_with_member_role(&state, &headers, Role::Viewer)?;
    Ok(Json(flex_family_types_inner(&state, &principal.user, role, family_id, req).await?))
}

pub(crate) async fn api_place_family_instance(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(family_id): Path<u32>,
    Json(req): Json<PlaceFamilyInstanceRequest>,
) -> Result<Json<PlaceFamilyInstanceResponse>, (StatusCode, String)> {
    let principal = require_studio_role(&state, &headers, Role::Editor)?;
    Ok(Json(place_family_instance_inner(&state, &principal.user, family_id, req).await?))
}

// --- MCP Tools 370-372 ---

pub(crate) async fn mcp_family_brep_author(
    state: &StudioState,
    actor: &str,
    role: Role,
    args: Value,
) -> Result<Value, (StatusCode, String)> {
    if role < Role::Editor {
        return Err((StatusCode::FORBIDDEN, "Editor role required for revcraft_family_brep_author".to_string()));
    }
    let req: AuthorParametricFamilyRequest =
        serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid arguments: {e}")))?;
    let dto = author_parametric_family_inner(state, actor, req).await?;
    serde_json::to_value(dto).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
}

pub(crate) async fn mcp_family_flex_types(
    state: &StudioState,
    actor: &str,
    role: Role,
    args: Value,
) -> Result<Value, (StatusCode, String)> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct McpFlexArgs {
        family_id: u32,
        #[serde(default = "default_true")]
        dry_run: bool,
        #[serde(default)]
        propagate_to_instances: bool,
        types: Vec<ParametricTypePreset>,
    }
    let parsed: McpFlexArgs = serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid arguments: {e}")))?;
    let resp = flex_family_types_inner(
        state,
        actor,
        role,
        parsed.family_id,
        FlexFamilyTypesRequest { dry_run: parsed.dry_run, propagate_to_instances: parsed.propagate_to_instances, types: parsed.types },
    )
    .await?;
    serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
}

pub(crate) async fn mcp_family_place_instance(
    state: &StudioState,
    actor: &str,
    role: Role,
    args: Value,
) -> Result<Value, (StatusCode, String)> {
    if role < Role::Editor {
        return Err((StatusCode::FORBIDDEN, "Editor role required for revcraft_family_place_instance".to_string()));
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct McpPlaceArgs {
        family_id: u32,
        #[serde(default)]
        type_name: Option<String>,
        #[serde(default)]
        overrides: BTreeMap<String, f64>,
        origin_m: [f64; 3],
        #[serde(default)]
        yaw_deg: f64,
        #[serde(default)]
        mark: Option<String>,
        #[serde(default)]
        level_name: Option<String>,
    }
    let parsed: McpPlaceArgs = serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid arguments: {e}")))?;
    let resp = place_family_instance_inner(
        state,
        actor,
        parsed.family_id,
        PlaceFamilyInstanceRequest {
            type_name: parsed.type_name,
            overrides: parsed.overrides,
            origin_m: parsed.origin_m,
            yaw_deg: parsed.yaw_deg,
            mark: parsed.mark,
            level_name: parsed.level_name,
        },
    )
    .await?;
    serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
}
