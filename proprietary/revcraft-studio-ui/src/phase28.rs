//! Phase 28: Rule-Based View Filters, Color Fill Schemes, Reusable Model Groups
//! (with native IFC4 `IFCGROUP` + `Pset_RevCraftModelGroup` export), and 2D Detailing
//! (`OST_FilledRegion`, `OST_MaskingRegion`, `OST_Lines`).
//!
//! All mutating handlers enforce RBAC (`Editor+`), pre-lock `"Architecture"` workset
//! leases (strictly before acquiring `writer`/`history` write locks), finite bounds,
//! canonical `writer -> history` lock ordering, 1-step atomic Undo/Redo, and WS broadcast.

use std::collections::BTreeSet;

use axum::Json;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use revcraft_cloud_workshare::Role;
use revcraft_rvt_writer::{
    CategoryId, ColorFillSchemeSpec, ColorFillSwatchSpec, DetailLineSpec, DetailLineStyle, FillPatternKind, FilledRegionSpec,
    GraphicOverrideSpec, ModelGroupInstanceSpec, ModelGroupTypeSpec, RvtWriter, Transform3D, ViewFilterRuleOp, ViewFilterRuleSpec,
    ViewFilterSpec,
};
use serde::{Deserialize, Serialize};

use crate::phase27::{next_phase27_id, parse_category_name};
use crate::{
    MAX_COORD_M, MAX_STUDIO_ELEMENTS, MAX_YAW_DEG, StudioCommand, StudioState, ensure_workset_not_locked_by_other, require_studio_role,
};

const MAX_VIEW_FILTERS: usize = 1024;
const MAX_FILTER_CATEGORIES: usize = 64;
const MAX_FILTER_RULES: usize = 64;
const MAX_COLOR_FILL_SCHEMES: usize = 512;
const MAX_COLOR_SWATCHES: usize = 512;
const MAX_MODEL_GROUP_TYPES: usize = 4096;
const MAX_MODEL_GROUP_INSTANCES: usize = 16384;
const MAX_GROUP_MEMBERS: usize = 4096;
const MAX_INSTANCES_PER_CALL: usize = 64;
const MAX_FILLED_REGIONS: usize = 16384;
const MAX_DETAIL_LINES: usize = 65536;
const MAX_LOOP_PTS: usize = 4096;
const MAX_VOID_LOOPS: usize = 64;

fn check_clean_label(field: &str, raw: &str, max_len: usize) -> Result<String, (StatusCode, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > max_len || trimmed.chars().any(char::is_control) {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must be 1..={max_len} printable characters")));
    }
    Ok(trimmed.to_string())
}

fn check_optional_clean_label(field: &str, raw: Option<&str>, max_len: usize) -> Result<Option<String>, (StatusCode, String)> {
    match raw {
        None => Ok(None),
        Some(s) => check_clean_label(field, s, max_len).map(Some),
    }
}

fn check_xy_bound(field: &str, p: [f64; 2]) -> Result<(), (StatusCode, String)> {
    if !p[0].is_finite() || !p[1].is_finite() || p[0].abs() > MAX_COORD_M || p[1].abs() > MAX_COORD_M {
        return Err((StatusCode::BAD_REQUEST, format!("{field} coordinates must be finite within +/-{MAX_COORD_M} m")));
    }
    Ok(())
}

fn check_xyz_bound(field: &str, p: [f64; 3]) -> Result<(), (StatusCode, String)> {
    if !p[0].is_finite()
        || !p[1].is_finite()
        || !p[2].is_finite()
        || p[0].abs() > MAX_COORD_M
        || p[1].abs() > MAX_COORD_M
        || p[2].abs() > MAX_COORD_M
    {
        return Err((StatusCode::BAD_REQUEST, format!("{field} coordinates must be finite within +/-{MAX_COORD_M} m")));
    }
    Ok(())
}

fn total_detail_and_group_elements(w: &RvtWriter) -> usize {
    w.elements
        .len()
        .saturating_add(w.filled_regions.len())
        .saturating_add(w.detail_lines.len())
        .saturating_add(w.model_group_instances.len())
}

fn parse_filter_op(raw: &str) -> Result<ViewFilterRuleOp, (StatusCode, String)> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "equals" | "eq" | "=" | "==" => Ok(ViewFilterRuleOp::Equals),
        "notequals" | "not_equals" | "ne" | "!=" => Ok(ViewFilterRuleOp::NotEquals),
        "contains" => Ok(ViewFilterRuleOp::Contains),
        "greaterthan" | "greater_than" | "gt" | ">" => Ok(ViewFilterRuleOp::GreaterThan),
        "lessthan" | "less_than" | "lt" | "<" => Ok(ViewFilterRuleOp::LessThan),
        other => Err((
            StatusCode::BAD_REQUEST,
            format!("unsupported filter op '{other}' (expected Equals, NotEquals, Contains, GreaterThan, or LessThan)"),
        )),
    }
}

fn parse_color_fill_category(raw: &str) -> Result<CategoryId, (StatusCode, String)> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "room" | "rooms" => Ok(CategoryId::Room),
        "area" | "areas" => Ok(CategoryId::Area),
        "mepspace" | "mep_space" | "space" | "spaces" => Ok(CategoryId::MepSpace),
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported color fill category '{other}' (expected Room, Area, or MepSpace)"))),
    }
}

fn parse_fill_pattern_kind(raw: &str) -> Result<FillPatternKind, (StatusCode, String)> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "drafting" => Ok(FillPatternKind::Drafting),
        "model" => Ok(FillPatternKind::Model),
        "solid" => Ok(FillPatternKind::Solid),
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported pattern_kind '{other}' (expected Drafting, Model, or Solid)"))),
    }
}

fn parse_detail_line_style(raw: &str) -> Result<DetailLineStyle, (StatusCode, String)> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "thinlines" | "thin_lines" | "thin" => Ok(DetailLineStyle::ThinLines),
        "mediumlines" | "medium_lines" | "medium" => Ok(DetailLineStyle::MediumLines),
        "widelines" | "wide_lines" | "wide" => Ok(DetailLineStyle::WideLines),
        "hiddenlines" | "hidden_lines" | "hidden" => Ok(DetailLineStyle::HiddenLines),
        "centerline" | "center_line" | "center" => Ok(DetailLineStyle::Centerline),
        "demolished" => Ok(DetailLineStyle::Demolished),
        other => Err((
            StatusCode::BAD_REQUEST,
            format!(
                "unsupported detail line style '{other}' (expected ThinLines, MediumLines, WideLines, HiddenLines, Centerline, or Demolished)"
            ),
        )),
    }
}

fn rgb_to_hex(rgb: [u8; 3]) -> String {
    format!("#{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2])
}

// ============================================================================
// 1. Rule-Based View Filters
// ============================================================================

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct GraphicOverrideInput {
    pub visible: Option<bool>,
    pub halftone: Option<bool>,
    pub transparency_pct: Option<u8>,
    pub projection_line_color: Option<[u8; 3]>,
    pub projection_line_weight: Option<u8>,
    pub cut_line_color: Option<[u8; 3]>,
    pub cut_line_weight: Option<u8>,
    pub surface_fill_pattern: Option<String>,
    pub cut_fill_pattern: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ViewFilterRuleInput {
    pub field_name: String,
    pub op: String,
    #[serde(default)]
    pub value: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateViewFilterRequest {
    pub name: String,
    pub categories: Vec<String>,
    pub rules: Vec<ViewFilterRuleInput>,
    #[serde(default = "default_true")]
    pub match_all: bool,
    #[serde(default)]
    pub overrides: GraphicOverrideInput,
    #[serde(default)]
    pub attach_template_id: Option<u32>,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize)]
pub struct ViewFilterRuleSummary {
    pub field_name: String,
    pub op: String,
    pub value: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ViewFilterSummary {
    pub id: u32,
    pub name: String,
    pub categories: Vec<String>,
    pub rules: Vec<ViewFilterRuleSummary>,
    pub match_all: bool,
    pub visible: Option<bool>,
    pub halftone: Option<bool>,
    pub transparency_pct: Option<u8>,
    pub projection_line_color: Option<[u8; 3]>,
    pub projection_line_weight: Option<u8>,
    pub cut_line_color: Option<[u8; 3]>,
    pub cut_line_weight: Option<u8>,
    pub surface_fill_pattern: Option<String>,
    pub cut_fill_pattern: Option<String>,
    pub attached_template_ids: Vec<u32>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ViewFilterListResponse {
    pub count: usize,
    pub view_filters: Vec<ViewFilterSummary>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CreateViewFilterResponse {
    pub id: u32,
    pub name: String,
    pub rule_count: usize,
    pub category_count: usize,
    pub attached_template_id: Option<u32>,
}

fn summarize_view_filter(vf: &ViewFilterSpec, w: &RvtWriter) -> ViewFilterSummary {
    let attached_template_ids = w.view_templates.iter().filter(|vt| vt.filter_ids.contains(&vf.id)).map(|vt| vt.id).collect();
    ViewFilterSummary {
        id: vf.id,
        name: vf.name.clone(),
        categories: vf.categories.iter().map(|c| format!("{c:?}")).collect(),
        rules: vf
            .rules
            .iter()
            .map(|r| ViewFilterRuleSummary { field_name: r.field_name.clone(), op: format!("{:?}", r.op), value: r.value.clone() })
            .collect(),
        match_all: vf.match_all,
        visible: vf.overrides.visible,
        halftone: vf.overrides.halftone,
        transparency_pct: vf.overrides.transparency_pct,
        projection_line_color: vf.overrides.projection_line_color,
        projection_line_weight: vf.overrides.projection_line_weight,
        cut_line_color: vf.overrides.cut_line_color,
        cut_line_weight: vf.overrides.cut_line_weight,
        surface_fill_pattern: vf.overrides.surface_fill_pattern.clone(),
        cut_fill_pattern: vf.overrides.cut_fill_pattern.clone(),
        attached_template_ids,
    }
}

pub async fn get_studio_view_filters(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<ViewFilterListResponse>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(get_studio_view_filters_inner(&state)?))
}

pub(crate) fn get_studio_view_filters_inner(state: &StudioState) -> Result<ViewFilterListResponse, (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let view_filters: Vec<ViewFilterSummary> = w.view_filters.iter().map(|vf| summarize_view_filter(vf, &w)).collect();
    Ok(ViewFilterListResponse { count: view_filters.len(), view_filters })
}

pub async fn create_studio_view_filter(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateViewFilterRequest>,
) -> Result<(StatusCode, Json<CreateViewFilterResponse>), (StatusCode, String)> {
    let principal = require_studio_role(&state, &headers, Role::Editor)?;
    let resp = create_studio_view_filter_inner(&state, &principal.user, &req)?;
    Ok((StatusCode::CREATED, Json(resp)))
}

pub(crate) fn create_studio_view_filter_inner(
    state: &StudioState,
    actor: &str,
    req: &CreateViewFilterRequest,
) -> Result<CreateViewFilterResponse, (StatusCode, String)> {
    ensure_workset_not_locked_by_other(state, actor, "Architecture")?;
    let name = check_clean_label("name", &req.name, 128)?;
    if req.categories.is_empty() || req.categories.len() > MAX_FILTER_CATEGORIES {
        return Err((StatusCode::BAD_REQUEST, format!("categories must contain 1..={MAX_FILTER_CATEGORIES} entries")));
    }
    let mut categories = Vec::with_capacity(req.categories.len());
    let mut seen_cats = BTreeSet::new();
    for raw_cat in &req.categories {
        let cat = parse_category_name(raw_cat)?;
        if !seen_cats.insert(cat.as_i64()) {
            return Err((StatusCode::BAD_REQUEST, format!("duplicate category '{raw_cat}'")));
        }
        categories.push(cat);
    }
    if req.rules.is_empty() || req.rules.len() > MAX_FILTER_RULES {
        return Err((StatusCode::BAD_REQUEST, format!("rules must contain 1..={MAX_FILTER_RULES} entries")));
    }
    let mut rules = Vec::with_capacity(req.rules.len());
    for r in &req.rules {
        let field_name = check_clean_label("rule.field_name", &r.field_name, 128)?;
        let op = parse_filter_op(&r.op)?;
        if r.value.len() > 256 || r.value.chars().any(char::is_control) {
            return Err((StatusCode::BAD_REQUEST, "rule.value must be <= 256 printable characters".to_string()));
        }
        rules.push(ViewFilterRuleSpec { field_name, op, value: r.value.clone() });
    }
    let overrides = GraphicOverrideSpec {
        visible: req.overrides.visible,
        halftone: req.overrides.halftone,
        transparency_pct: req.overrides.transparency_pct,
        projection_line_color: req.overrides.projection_line_color,
        projection_line_weight: req.overrides.projection_line_weight,
        cut_line_color: req.overrides.cut_line_color,
        cut_line_weight: req.overrides.cut_line_weight,
        surface_fill_pattern: check_optional_clean_label("surface_fill_pattern", req.overrides.surface_fill_pattern.as_deref(), 128)?,
        cut_fill_pattern: check_optional_clean_label("cut_fill_pattern", req.overrides.cut_fill_pattern.as_deref(), 128)?,
    };
    overrides.validate().map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;

    let mut w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    if w.view_filters.len() >= MAX_VIEW_FILTERS {
        return Err((StatusCode::BAD_REQUEST, format!("maximum view filter cap ({MAX_VIEW_FILTERS}) reached")));
    }
    if let Some(tid) = req.attach_template_id
        && !w.view_templates.iter().any(|vt| vt.id == tid)
    {
        return Err((StatusCode::BAD_REQUEST, format!("attach_template_id {tid} does not exist")));
    }
    let id = next_phase27_id(&w)?;
    let spec = ViewFilterSpec { id, name: name.clone(), categories, rules, match_all: req.match_all, overrides };
    spec.validate().map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;

    let rule_count = spec.rules.len();
    let category_count = spec.categories.len();
    w.view_filters.push(spec.clone());
    if let Some(tid) = req.attach_template_id
        && let Some(vt) = w.view_templates.iter_mut().find(|v| v.id == tid)
        && !vt.filter_ids.contains(&id)
    {
        vt.filter_ids.push(id);
    }

    hist.push_undo(StudioCommand::ViewFilterCreated { spec, attached_template_id: req.attach_template_id });
    drop(hist);
    drop(w);

    state.emit_studio_event("scene_changed", actor, Some(id), Some(format!("view_filter_created:{name}")));
    Ok(CreateViewFilterResponse { id, name, rule_count, category_count, attached_template_id: req.attach_template_id })
}

// ============================================================================
// 2. Color Fill Schemes
// ============================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ColorFillSwatchInput {
    pub label: String,
    pub match_value: String,
    pub color_rgb: [u8; 3],
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateColorFillSchemeRequest {
    pub name: String,
    pub category: String,
    pub parameter_name: String,
    pub swatches: Vec<ColorFillSwatchInput>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ColorFillSwatchSummary {
    pub label: String,
    pub match_value: String,
    pub color_rgb: [u8; 3],
    pub color_hex: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ColorFillSchemeSummary {
    pub id: u32,
    pub name: String,
    pub category: String,
    pub parameter_name: String,
    pub swatch_count: usize,
    pub swatches: Vec<ColorFillSwatchSummary>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ColorFillSchemeListResponse {
    pub count: usize,
    pub color_fill_schemes: Vec<ColorFillSchemeSummary>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CreateColorFillSchemeResponse {
    pub id: u32,
    pub name: String,
    pub category: String,
    pub parameter_name: String,
    pub swatch_count: usize,
}

pub async fn get_studio_color_fill_schemes(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<ColorFillSchemeListResponse>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(get_studio_color_fill_schemes_inner(&state)?))
}

pub(crate) fn get_studio_color_fill_schemes_inner(state: &StudioState) -> Result<ColorFillSchemeListResponse, (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let color_fill_schemes: Vec<ColorFillSchemeSummary> = w
        .color_fill_schemes
        .iter()
        .map(|s| ColorFillSchemeSummary {
            id: s.id,
            name: s.name.clone(),
            category: format!("{:?}", s.category),
            parameter_name: s.parameter_name.clone(),
            swatch_count: s.swatches.len(),
            swatches: s
                .swatches
                .iter()
                .map(|sw| ColorFillSwatchSummary {
                    label: sw.label.clone(),
                    match_value: sw.match_value.clone(),
                    color_rgb: sw.color_rgb,
                    color_hex: rgb_to_hex(sw.color_rgb),
                })
                .collect(),
        })
        .collect();
    Ok(ColorFillSchemeListResponse { count: color_fill_schemes.len(), color_fill_schemes })
}

pub async fn create_studio_color_fill_scheme(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateColorFillSchemeRequest>,
) -> Result<(StatusCode, Json<CreateColorFillSchemeResponse>), (StatusCode, String)> {
    let principal = require_studio_role(&state, &headers, Role::Editor)?;
    let resp = create_studio_color_fill_scheme_inner(&state, &principal.user, &req)?;
    Ok((StatusCode::CREATED, Json(resp)))
}

pub(crate) fn create_studio_color_fill_scheme_inner(
    state: &StudioState,
    actor: &str,
    req: &CreateColorFillSchemeRequest,
) -> Result<CreateColorFillSchemeResponse, (StatusCode, String)> {
    ensure_workset_not_locked_by_other(state, actor, "Architecture")?;
    let name = check_clean_label("name", &req.name, 128)?;
    let category = parse_color_fill_category(&req.category)?;
    let parameter_name = check_clean_label("parameter_name", &req.parameter_name, 128)?;
    if req.swatches.is_empty() || req.swatches.len() > MAX_COLOR_SWATCHES {
        return Err((StatusCode::BAD_REQUEST, format!("swatches must contain 1..={MAX_COLOR_SWATCHES} entries")));
    }
    let mut swatches = Vec::with_capacity(req.swatches.len());
    for sw in &req.swatches {
        swatches.push(ColorFillSwatchSpec {
            label: check_clean_label("swatch.label", &sw.label, 128)?,
            match_value: check_clean_label("swatch.match_value", &sw.match_value, 128)?,
            color_rgb: sw.color_rgb,
        });
    }

    let mut w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    if w.color_fill_schemes.len() >= MAX_COLOR_FILL_SCHEMES {
        return Err((StatusCode::BAD_REQUEST, format!("maximum color fill scheme cap ({MAX_COLOR_FILL_SCHEMES}) reached")));
    }
    let id = next_phase27_id(&w)?;
    let spec = ColorFillSchemeSpec { id, name: name.clone(), category, parameter_name: parameter_name.clone(), swatches };
    spec.validate().map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;

    let swatch_count = spec.swatches.len();
    w.color_fill_schemes.push(spec.clone());

    hist.push_undo(StudioCommand::ColorFillSchemeCreated { spec });
    drop(hist);
    drop(w);

    state.emit_studio_event("scene_changed", actor, Some(id), Some(format!("color_fill_scheme_created:{name}")));
    Ok(CreateColorFillSchemeResponse { id, name, category: format!("{category:?}"), parameter_name, swatch_count })
}

// ============================================================================
// 3. Reusable Model Groups (Types & Placed Instances + IFC4 IFCGROUP Export)
// ============================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelGroupInstanceInput {
    pub level_id: u32,
    #[serde(default)]
    pub origin_m: [f64; 3],
    #[serde(default)]
    pub yaw_deg: f64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateModelGroupRequest {
    #[serde(default)]
    pub group_type_id: Option<u32>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub member_ids: Vec<u32>,
    #[serde(default)]
    pub instances: Vec<ModelGroupInstanceInput>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ModelGroupTypeSummary {
    pub id: u32,
    pub name: String,
    pub member_ids: Vec<u32>,
    pub instance_count: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct ModelGroupInstanceSummary {
    pub id: u32,
    pub group_type_id: u32,
    pub level_id: u32,
    pub origin_m: [f64; 3],
    pub yaw_deg: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ModelGroupListResponse {
    pub type_count: usize,
    pub instance_count: usize,
    pub group_types: Vec<ModelGroupTypeSummary>,
    pub group_instances: Vec<ModelGroupInstanceSummary>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CreateModelGroupResponse {
    pub group_type_id: u32,
    pub created_type: bool,
    pub instance_ids: Vec<u32>,
}

pub async fn get_studio_model_groups(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<ModelGroupListResponse>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(get_studio_model_groups_inner(&state)?))
}

pub(crate) fn get_studio_model_groups_inner(state: &StudioState) -> Result<ModelGroupListResponse, (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let group_types: Vec<ModelGroupTypeSummary> = w
        .model_group_types
        .iter()
        .map(|gt| ModelGroupTypeSummary {
            id: gt.id,
            name: gt.name.clone(),
            member_ids: gt.member_ids.clone(),
            instance_count: w.model_group_instances.iter().filter(|gi| gi.group_type_id == gt.id).count(),
        })
        .collect();
    let group_instances: Vec<ModelGroupInstanceSummary> = w
        .model_group_instances
        .iter()
        .map(|gi| ModelGroupInstanceSummary {
            id: gi.id,
            group_type_id: gi.group_type_id,
            level_id: gi.level_id,
            origin_m: gi.transform.origin_m,
            yaw_deg: gi.transform.axes[0][1].atan2(gi.transform.axes[0][0]).to_degrees(),
        })
        .collect();
    Ok(ModelGroupListResponse { type_count: group_types.len(), instance_count: group_instances.len(), group_types, group_instances })
}

pub async fn create_studio_model_group(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateModelGroupRequest>,
) -> Result<(StatusCode, Json<CreateModelGroupResponse>), (StatusCode, String)> {
    let principal = require_studio_role(&state, &headers, Role::Editor)?;
    let resp = create_studio_model_group_inner(&state, &principal.user, &req)?;
    Ok((StatusCode::CREATED, Json(resp)))
}

pub(crate) fn create_studio_model_group_inner(
    state: &StudioState,
    actor: &str,
    req: &CreateModelGroupRequest,
) -> Result<CreateModelGroupResponse, (StatusCode, String)> {
    ensure_workset_not_locked_by_other(state, actor, "Architecture")?;
    if req.instances.len() > MAX_INSTANCES_PER_CALL {
        return Err((StatusCode::BAD_REQUEST, format!("at most {MAX_INSTANCES_PER_CALL} instances may be placed per request")));
    }
    for inst in &req.instances {
        check_xyz_bound("instance.origin_m", inst.origin_m)?;
        if !inst.yaw_deg.is_finite() || inst.yaw_deg.abs() > MAX_YAW_DEG {
            return Err((StatusCode::BAD_REQUEST, format!("instance.yaw_deg must be finite within +/-{MAX_YAW_DEG}")));
        }
    }

    let mut w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    if total_detail_and_group_elements(&w).saturating_add(req.instances.len()) > MAX_STUDIO_ELEMENTS {
        return Err((StatusCode::BAD_REQUEST, format!("studio element cap ({MAX_STUDIO_ELEMENTS}) exceeded")));
    }
    if w.model_group_instances.len().saturating_add(req.instances.len()) > MAX_MODEL_GROUP_INSTANCES {
        return Err((StatusCode::BAD_REQUEST, format!("maximum model group instance cap ({MAX_MODEL_GROUP_INSTANCES}) exceeded")));
    }

    let mut next_id = next_phase27_id(&w)?;
    let (group_type_id, created_type_spec) = if let Some(existing_tid) = req.group_type_id {
        if req.name.is_some() || !req.member_ids.is_empty() {
            return Err((
                StatusCode::BAD_REQUEST,
                "group_type_id cannot be combined with name or member_ids (pass either group_type_id+instances or name+member_ids)"
                    .to_string(),
            ));
        }
        if !w.model_group_types.iter().any(|gt| gt.id == existing_tid) {
            return Err((StatusCode::BAD_REQUEST, format!("group_type_id {existing_tid} does not exist")));
        }
        if req.instances.is_empty() {
            return Err((StatusCode::BAD_REQUEST, "placing an existing group_type_id requires at least 1 instance".to_string()));
        }
        (existing_tid, None)
    } else {
        if w.model_group_types.len() >= MAX_MODEL_GROUP_TYPES {
            return Err((StatusCode::BAD_REQUEST, format!("maximum model group type cap ({MAX_MODEL_GROUP_TYPES}) reached")));
        }
        let name = check_clean_label("name", req.name.as_deref().unwrap_or(""), 128)?;
        if w.model_group_types.iter().any(|gt| gt.name.eq_ignore_ascii_case(&name)) {
            return Err((StatusCode::CONFLICT, format!("model group type '{name}' already exists")));
        }
        if req.member_ids.is_empty() || req.member_ids.len() > MAX_GROUP_MEMBERS {
            return Err((StatusCode::BAD_REQUEST, format!("member_ids must contain 1..={MAX_GROUP_MEMBERS} existing element IDs")));
        }
        let known_el_ids: BTreeSet<u32> = w.elements.iter().map(|e| e.id).collect();
        for &mid in &req.member_ids {
            if !known_el_ids.contains(&mid) {
                return Err((StatusCode::BAD_REQUEST, format!("member_id {mid} does not exist in model elements")));
            }
        }
        let tid = next_id;
        next_id = next_id.checked_add(1).ok_or_else(|| (StatusCode::CONFLICT, "element ID space exhausted".to_string()))?;
        let spec = ModelGroupTypeSpec { id: tid, name, member_ids: req.member_ids.clone() };
        spec.validate().map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
        (tid, Some(spec))
    };

    let known_levels: BTreeSet<u32> = w.levels.iter().map(|l| l.id).collect();
    let mut created_instances = Vec::with_capacity(req.instances.len());
    for inst in &req.instances {
        if !known_levels.contains(&inst.level_id) {
            return Err((StatusCode::BAD_REQUEST, format!("instance.level_id {} does not exist", inst.level_id)));
        }
        let iid = next_id;
        next_id = next_id.checked_add(1).ok_or_else(|| (StatusCode::CONFLICT, "element ID space exhausted".to_string()))?;
        let (sin, cos) = inst.yaw_deg.to_radians().sin_cos();
        let transform = Transform3D { axes: [[cos, sin, 0.0], [-sin, cos, 0.0], [0.0, 0.0, 1.0]], origin_m: inst.origin_m };
        let ispec = ModelGroupInstanceSpec { id: iid, group_type_id, level_id: inst.level_id, transform, partition_id: None };
        ispec.validate().map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
        created_instances.push(ispec);
    }

    let instance_ids: Vec<u32> = created_instances.iter().map(|i| i.id).collect();
    if let Some(ref ts) = created_type_spec {
        w.model_group_types.push(ts.clone());
    }
    for ispec in &created_instances {
        w.model_group_instances.push(ispec.clone());
    }

    hist.push_undo(StudioCommand::ModelGroupCreated { group_type: created_type_spec.clone(), instances: created_instances });
    drop(hist);
    drop(w);

    let event_id = instance_ids.first().copied().unwrap_or(group_type_id);
    state.emit_studio_event("scene_changed", actor, Some(event_id), Some(format!("model_group_created:{group_type_id}")));
    Ok(CreateModelGroupResponse { group_type_id, created_type: created_type_spec.is_some(), instance_ids })
}

// ============================================================================
// 4. 2D Detailing: Filled / Masking Regions & Detail Lines
// ============================================================================

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct DetailingQuery {
    #[serde(default)]
    pub view_id: Option<u32>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum CreateDetailingRequest {
    FilledRegion {
        view_id: u32,
        name: String,
        #[serde(default)]
        is_masking: bool,
        #[serde(default = "default_pattern_kind")]
        pattern_kind: String,
        #[serde(default = "default_pattern_name")]
        pattern_name: String,
        #[serde(default = "default_fg_color")]
        foreground_color: [u8; 3],
        #[serde(default = "default_true")]
        background_opaque: bool,
        outer_loop_xy_m: Vec<[f64; 2]>,
        #[serde(default)]
        void_loops_xy_m: Vec<Vec<[f64; 2]>>,
    },
    DetailLine {
        view_id: u32,
        start_xy_m: [f64; 2],
        end_xy_m: [f64; 2],
        #[serde(default = "default_line_style")]
        style: String,
        #[serde(default)]
        line_weight: Option<u8>,
        #[serde(default)]
        color: Option<[u8; 3]>,
    },
}

fn default_pattern_kind() -> String {
    "Drafting".to_string()
}

fn default_pattern_name() -> String {
    "Solid fill".to_string()
}

fn default_fg_color() -> [u8; 3] {
    [128, 128, 128]
}

fn default_line_style() -> String {
    "ThinLines".to_string()
}

#[derive(Debug, Clone, Serialize)]
pub struct FilledRegionSummary {
    pub id: u32,
    pub view_id: u32,
    pub name: String,
    pub is_masking: bool,
    pub pattern_kind: String,
    pub pattern_name: String,
    pub foreground_color: [u8; 3],
    pub background_opaque: bool,
    pub net_area_m2: f64,
    pub void_count: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct DetailLineSummary {
    pub id: u32,
    pub view_id: u32,
    pub start_xy_m: [f64; 2],
    pub end_xy_m: [f64; 2],
    pub style: String,
    pub line_weight: Option<u8>,
    pub color: Option<[u8; 3]>,
    pub length_m: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct DetailingListResponse {
    pub filled_region_count: usize,
    pub detail_line_count: usize,
    pub filled_regions: Vec<FilledRegionSummary>,
    pub detail_lines: Vec<DetailLineSummary>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CreateDetailingResponse {
    pub id: u32,
    pub kind: String,
    pub view_id: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub net_area_m2: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub length_m: Option<f64>,
}

pub async fn get_studio_detailing(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Query(q): Query<DetailingQuery>,
) -> Result<Json<DetailingListResponse>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(get_studio_detailing_inner(&state, q.view_id)?))
}

pub(crate) fn get_studio_detailing_inner(state: &StudioState, view_id: Option<u32>) -> Result<DetailingListResponse, (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let filled_regions: Vec<FilledRegionSummary> = w
        .filled_regions
        .iter()
        .filter(|fr| view_id.is_none_or(|vid| fr.view_id == vid))
        .map(|fr| FilledRegionSummary {
            id: fr.id,
            view_id: fr.view_id,
            name: fr.name.clone(),
            is_masking: fr.is_masking,
            pattern_kind: format!("{:?}", fr.pattern_kind),
            pattern_name: fr.pattern_name.clone(),
            foreground_color: fr.foreground_color,
            background_opaque: fr.background_opaque,
            net_area_m2: fr.net_area_m2(),
            void_count: fr.void_loops_xy_m.len(),
        })
        .collect();
    let detail_lines: Vec<DetailLineSummary> = w
        .detail_lines
        .iter()
        .filter(|dl| view_id.is_none_or(|vid| dl.view_id == vid))
        .map(|dl| DetailLineSummary {
            id: dl.id,
            view_id: dl.view_id,
            start_xy_m: dl.start_xy_m,
            end_xy_m: dl.end_xy_m,
            style: format!("{:?}", dl.style),
            line_weight: dl.line_weight,
            color: dl.color,
            length_m: dl.length_m(),
        })
        .collect();
    Ok(DetailingListResponse {
        filled_region_count: filled_regions.len(),
        detail_line_count: detail_lines.len(),
        filled_regions,
        detail_lines,
    })
}

pub async fn create_studio_detailing(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateDetailingRequest>,
) -> Result<(StatusCode, Json<CreateDetailingResponse>), (StatusCode, String)> {
    let principal = require_studio_role(&state, &headers, Role::Editor)?;
    let resp = create_studio_detailing_inner(&state, &principal.user, &req)?;
    Ok((StatusCode::CREATED, Json(resp)))
}

pub(crate) fn create_studio_detailing_inner(
    state: &StudioState,
    actor: &str,
    req: &CreateDetailingRequest,
) -> Result<CreateDetailingResponse, (StatusCode, String)> {
    ensure_workset_not_locked_by_other(state, actor, "Architecture")?;
    match req {
        CreateDetailingRequest::FilledRegion {
            view_id,
            name,
            is_masking,
            pattern_kind,
            pattern_name,
            foreground_color,
            background_opaque,
            outer_loop_xy_m,
            void_loops_xy_m,
        } => {
            let clean_name = check_clean_label("name", name, 128)?;
            let pk = parse_fill_pattern_kind(pattern_kind)?;
            let clean_pat = check_clean_label("pattern_name", pattern_name, 128)?;
            if outer_loop_xy_m.len() > MAX_LOOP_PTS {
                return Err((StatusCode::BAD_REQUEST, format!("outer_loop_xy_m must contain at most {MAX_LOOP_PTS} points")));
            }
            if void_loops_xy_m.len() > MAX_VOID_LOOPS {
                return Err((StatusCode::BAD_REQUEST, format!("void_loops_xy_m must contain at most {MAX_VOID_LOOPS} loops")));
            }
            for &pt in outer_loop_xy_m {
                check_xy_bound("outer_loop_xy_m", pt)?;
            }
            for vl in void_loops_xy_m {
                if vl.len() > MAX_LOOP_PTS {
                    return Err((StatusCode::BAD_REQUEST, format!("void_loops_xy_m loop must contain at most {MAX_LOOP_PTS} points")));
                }
                for &pt in vl {
                    check_xy_bound("void_loops_xy_m", pt)?;
                }
            }

            let mut w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
            let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
            if total_detail_and_group_elements(&w) >= MAX_STUDIO_ELEMENTS {
                return Err((StatusCode::BAD_REQUEST, format!("studio element cap ({MAX_STUDIO_ELEMENTS}) reached")));
            }
            if w.filled_regions.len() >= MAX_FILLED_REGIONS {
                return Err((StatusCode::BAD_REQUEST, format!("maximum filled region cap ({MAX_FILLED_REGIONS}) reached")));
            }
            if !w.views.iter().any(|v| v.id == *view_id) {
                return Err((StatusCode::BAD_REQUEST, format!("view_id {view_id} does not exist")));
            }
            let id = next_phase27_id(&w)?;
            let spec = FilledRegionSpec {
                id,
                view_id: *view_id,
                name: clean_name.clone(),
                is_masking: *is_masking,
                pattern_kind: pk,
                pattern_name: clean_pat,
                foreground_color: *foreground_color,
                background_opaque: *background_opaque,
                outer_loop_xy_m: outer_loop_xy_m.clone(),
                void_loops_xy_m: void_loops_xy_m.clone(),
                partition_id: None,
            };
            spec.validate().map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            let net_area_m2 = spec.net_area_m2();
            w.filled_regions.push(spec.clone());

            hist.push_undo(StudioCommand::FilledRegionCreated { spec });
            drop(hist);
            drop(w);

            state.emit_studio_event("scene_changed", actor, Some(id), Some(format!("filled_region_created:{clean_name}")));
            Ok(CreateDetailingResponse {
                id,
                kind: "filled_region".to_string(),
                view_id: *view_id,
                net_area_m2: Some(net_area_m2),
                length_m: None,
            })
        }
        CreateDetailingRequest::DetailLine { view_id, start_xy_m, end_xy_m, style, line_weight, color } => {
            check_xy_bound("start_xy_m", *start_xy_m)?;
            check_xy_bound("end_xy_m", *end_xy_m)?;
            let parsed_style = parse_detail_line_style(style)?;

            let mut w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
            let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
            if total_detail_and_group_elements(&w) >= MAX_STUDIO_ELEMENTS {
                return Err((StatusCode::BAD_REQUEST, format!("studio element cap ({MAX_STUDIO_ELEMENTS}) reached")));
            }
            if w.detail_lines.len() >= MAX_DETAIL_LINES {
                return Err((StatusCode::BAD_REQUEST, format!("maximum detail line cap ({MAX_DETAIL_LINES}) reached")));
            }
            if !w.views.iter().any(|v| v.id == *view_id) {
                return Err((StatusCode::BAD_REQUEST, format!("view_id {view_id} does not exist")));
            }
            let id = next_phase27_id(&w)?;
            let spec = DetailLineSpec {
                id,
                view_id: *view_id,
                start_xy_m: *start_xy_m,
                end_xy_m: *end_xy_m,
                style: parsed_style,
                line_weight: *line_weight,
                color: *color,
                partition_id: None,
            };
            spec.validate().map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            let length_m = spec.length_m();
            w.detail_lines.push(spec.clone());

            hist.push_undo(StudioCommand::DetailLineCreated { spec });
            drop(hist);
            drop(w);

            state.emit_studio_event("scene_changed", actor, Some(id), Some("detail_line_created".to_string()));
            Ok(CreateDetailingResponse {
                id,
                kind: "detail_line".to_string(),
                view_id: *view_id,
                net_area_m2: None,
                length_m: Some(length_m),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phase28_label_and_bound_helpers() {
        assert_eq!(check_clean_label("name", "  Fire Wall  ", 32).unwrap(), "Fire Wall");
        assert!(check_clean_label("name", "   ", 32).is_err());
        assert!(check_clean_label("name", "bad\nline", 32).is_err());
        assert!(check_clean_label("name", &"a".repeat(33), 32).is_err());
        assert_eq!(check_optional_clean_label("opt", None, 16).unwrap(), None);
        assert_eq!(check_optional_clean_label("opt", Some(" Solid "), 16).unwrap().as_deref(), Some("Solid"));
        assert!(check_optional_clean_label("opt", Some(""), 16).is_err());

        assert!(check_xy_bound("pt", [0.0, MAX_COORD_M]).is_ok());
        assert!(check_xy_bound("pt", [MAX_COORD_M + 1.0, 0.0]).is_err());
        assert!(check_xy_bound("pt", [f64::NAN, 0.0]).is_err());
        assert!(check_xyz_bound("pt", [-MAX_COORD_M, 0.0, MAX_COORD_M]).is_ok());
        assert!(check_xyz_bound("pt", [0.0, 0.0, f64::INFINITY]).is_err());
        assert!(check_xyz_bound("pt", [0.0, MAX_COORD_M + 0.5, 0.0]).is_err());
    }

    #[test]
    fn phase28_enum_parsers_and_hex() {
        assert_eq!(parse_filter_op("eq").unwrap(), ViewFilterRuleOp::Equals);
        assert_eq!(parse_filter_op("!=").unwrap(), ViewFilterRuleOp::NotEquals);
        assert_eq!(parse_filter_op("Contains").unwrap(), ViewFilterRuleOp::Contains);
        assert_eq!(parse_filter_op(">").unwrap(), ViewFilterRuleOp::GreaterThan);
        assert_eq!(parse_filter_op("less_than").unwrap(), ViewFilterRuleOp::LessThan);
        assert!(parse_filter_op("regex").is_err());

        assert_eq!(parse_color_fill_category("Rooms").unwrap(), CategoryId::Room);
        assert_eq!(parse_color_fill_category("area").unwrap(), CategoryId::Area);
        assert_eq!(parse_color_fill_category("mep_space").unwrap(), CategoryId::MepSpace);
        assert!(parse_color_fill_category("Wall").is_err());

        assert_eq!(parse_fill_pattern_kind("drafting").unwrap(), FillPatternKind::Drafting);
        assert_eq!(parse_fill_pattern_kind("Model").unwrap(), FillPatternKind::Model);
        assert_eq!(parse_fill_pattern_kind("SOLID").unwrap(), FillPatternKind::Solid);
        assert!(parse_fill_pattern_kind("Hatch").is_err());

        assert_eq!(parse_detail_line_style("thin").unwrap(), DetailLineStyle::ThinLines);
        assert_eq!(parse_detail_line_style("medium_lines").unwrap(), DetailLineStyle::MediumLines);
        assert_eq!(parse_detail_line_style("WideLines").unwrap(), DetailLineStyle::WideLines);
        assert_eq!(parse_detail_line_style("hidden").unwrap(), DetailLineStyle::HiddenLines);
        assert_eq!(parse_detail_line_style("center_line").unwrap(), DetailLineStyle::Centerline);
        assert_eq!(parse_detail_line_style("Demolished").unwrap(), DetailLineStyle::Demolished);
        assert!(parse_detail_line_style("Dotted").is_err());

        assert_eq!(rgb_to_hex([0, 120, 215]), "#0078D7");
        assert_eq!(rgb_to_hex([255, 0, 15]), "#FF000F");
    }
}
