//! Phase 27: Custom BIM Schedules (`revit-schedule-export`), View Templates,
//! Shared Coordinates & IFC4 Georeferencing (`IFCPROJECTEDCRS` / `IFCMAPCONVERSION`),
//! and Linked `.rvt` Models.
//!
//! All mutating handlers enforce RBAC (`Editor+`), pre-lock `"Architecture"` workset
//! leases (strictly before acquiring `writer`/`history` write locks), finite bounds,
//! canonical `writer -> history` lock ordering, 1-step atomic Undo/Redo, and WS broadcast.

use std::collections::BTreeSet;

use axum::Json;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use revcraft_cloud_workshare::Role;
use revcraft_rvt_writer::{
    CategoryGraphicOverrideSpec, CategoryId, DetailLevel, GraphicOverrideSpec, LinkPositioning, ProjectCoordinatesSpec, RvtLinkSpec,
    RvtWriter, ScheduleAggregate, ScheduleFieldSpec, ScheduleFilterOp, ScheduleFilterSpec, ScheduleSortSpec, ScheduleSpec, Transform3D,
    ViewTemplateSpec, VisualStyle,
};
use serde::{Deserialize, Serialize};

use crate::{MAX_COORD_M, MAX_YAW_DEG, StudioCommand, StudioState, ensure_workset_not_locked_by_other, require_studio_role};

const MAX_SCHEDULE_FIELDS: usize = 32;
const MAX_SCHEDULE_FILTERS: usize = 16;
const MAX_SCHEDULE_SORTS: usize = 8;
const MAX_CUSTOM_SCHEDULES: usize = 256;
const MAX_HIDDEN_CATEGORIES: usize = 64;
const MAX_APPLIED_VIEWS: usize = 128;
const MAX_VIEW_TEMPLATES: usize = 512;
const MAX_RVT_LINKS: usize = 1024;
const MAX_SHARED_COORD_M: f64 = 1.0e8;

fn escape_md_cell(s: &str) -> String {
    s.replace('\\', "\\\\").replace('|', "\\|").replace(['\n', '\r'], " ")
}

fn check_clean_label(field: &str, raw: &str, max_len: usize) -> Result<String, (StatusCode, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > max_len || trimmed.chars().any(char::is_control) {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must be 1..={max_len} printable characters")));
    }
    Ok(trimmed.to_string())
}

pub(crate) fn next_phase27_id(w: &RvtWriter) -> Result<u32, (StatusCode, String)> {
    let mut max_id = 5000u32;
    for e in &w.elements {
        max_id = max_id.max(e.id);
    }
    for s in &w.schedules {
        max_id = max_id.max(s.id);
    }
    for vt in &w.view_templates {
        max_id = max_id.max(vt.id);
    }
    for l in &w.rvt_links {
        max_id = max_id.max(l.id).max(l.link_type_id);
    }
    if let Some(ref pc) = w.project_coordinates {
        max_id = max_id.max(pc.project_base_point_id).max(pc.survey_point_id);
    }
    for lv in &w.levels {
        max_id = max_id.max(lv.id);
    }
    for v in &w.views {
        max_id = max_id.max(v.id);
    }
    for sh in &w.sheets {
        max_id = max_id.max(sh.id);
    }
    for x in &w.area_schemes {
        max_id = max_id.max(x.id);
    }
    for x in &w.areas {
        max_id = max_id.max(x.id);
    }
    for x in &w.assemblies {
        max_id = max_id.max(x.id);
    }
    for x in &w.keynote_tags {
        max_id = max_id.max(x.id);
    }
    for x in &w.structural_connections {
        max_id = max_id.max(x.id);
    }
    for x in &w.materials {
        max_id = max_id.max(x.id);
    }
    for x in &w.phases {
        max_id = max_id.max(x.id);
    }
    for x in &w.rebar_bar_types {
        max_id = max_id.max(x.id);
    }
    for x in &w.rebars {
        max_id = max_id.max(x.id);
    }
    for x in &w.toposurfaces {
        max_id = max_id.max(x.id);
    }
    for x in &w.building_pads {
        max_id = max_id.max(x.id);
    }
    for x in &w.fabrication_spools {
        max_id = max_id.max(x.id);
    }
    for x in &w.point_clouds {
        max_id = max_id.max(x.id);
    }
    for x in &w.design_option_sets {
        max_id = max_id.max(x.id);
    }
    for x in &w.design_options {
        max_id = max_id.max(x.id);
    }
    for x in &w.revisions {
        max_id = max_id.max(x.id);
    }
    for x in &w.revision_clouds {
        max_id = max_id.max(x.id);
        if let Some(tag_id) = x.tag_id {
            max_id = max_id.max(tag_id);
        }
    }
    for x in &w.cost_rates {
        max_id = max_id.max(x.id);
    }
    for x in &w.schedule_tasks_4d {
        max_id = max_id.max(x.id);
    }
    for x in &w.annotation_tags {
        max_id = max_id.max(x.id);
    }
    for x in &w.dimensions {
        max_id = max_id.max(x.id);
    }
    for x in &w.family_geometry_symbols {
        max_id = max_id.max(x.symbol_id);
    }
    for x in &w.placed_family_geometries {
        max_id = max_id.max(x.id);
    }
    for x in &w.direct_geometry_elements {
        max_id = max_id.max(x.id);
    }
    for x in &w.view_filters {
        max_id = max_id.max(x.id);
    }
    for x in &w.filled_regions {
        max_id = max_id.max(x.id);
    }
    for x in &w.detail_lines {
        max_id = max_id.max(x.id);
    }
    for x in &w.analytical_nodes {
        max_id = max_id.max(x.id);
    }
    for x in &w.analytical_members {
        max_id = max_id.max(x.id);
    }
    for x in &w.load_cases {
        max_id = max_id.max(x.id);
    }
    for x in &w.structural_loads {
        max_id = max_id.max(x.id);
    }
    for x in &w.title_blocks {
        max_id = max_id.max(x.id);
    }
    for x in &w.grids {
        max_id = max_id.max(x.id);
    }
    for x in &w.ducts {
        max_id = max_id.max(x.id);
    }
    for x in &w.pipes {
        max_id = max_id.max(x.id);
    }
    for x in &w.mep_fittings {
        max_id = max_id.max(x.id);
    }
    for x in &w.symbol_names {
        max_id = max_id.max(x.symbol_id);
    }
    for x in &w.compound_types {
        max_id = max_id.max(x.type_id);
    }
    for x in &w.energy_spaces {
        max_id = max_id.max(x.id);
    }
    for x in &w.hvac_zones {
        max_id = max_id.max(x.id);
    }
    for x in &w.coordination_views {
        max_id = max_id.max(x.id);
    }
    for x in &w.color_fill_schemes {
        max_id = max_id.max(x.id);
    }
    for x in &w.model_group_types {
        max_id = max_id.max(x.id);
    }
    for x in &w.model_group_instances {
        max_id = max_id.max(x.id);
    }
    for x in &w.detail_components {
        max_id = max_id.max(x.id);
    }
    for x in &w.mep_systems {
        max_id = max_id.max(x.id);
    }
    for x in &w.mep_system_types {
        max_id = max_id.max(x.id);
    }
    for x in &w.family_constraints {
        max_id = max_id.max(x.id);
    }
    for x in &w.types {
        max_id = max_id.max(x.id);
    }
    for x in &w.sketch_lines {
        max_id = max_id.max(x.id);
    }
    for x in &w.electrical_circuit_loads {
        max_id = max_id.max(x.id);
    }
    max_id.checked_add(1).ok_or_else(|| (StatusCode::CONFLICT, "element ID space exhausted".to_string()))
}

pub(crate) fn parse_category_name(raw: &str) -> Result<CategoryId, (StatusCode, String)> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "wall" | "walls" => Ok(CategoryId::Wall),
        "floor" | "floors" | "slab" | "slabs" => Ok(CategoryId::Floor),
        "roof" | "roofs" => Ok(CategoryId::Roof),
        "door" | "doors" => Ok(CategoryId::Door),
        "window" | "windows" => Ok(CategoryId::Window),
        "column" | "columns" | "structuralcolumn" | "structural_column" => Ok(CategoryId::StructuralColumn),
        "beam" | "beams" | "structuralframing" | "structural_framing" => Ok(CategoryId::Beam),
        "foundation" | "foundations" | "structuralfoundation" => Ok(CategoryId::StructuralFoundation),
        "pipe" | "pipes" => Ok(CategoryId::Pipe),
        "duct" | "ducts" => Ok(CategoryId::Duct),
        "stair" | "stairs" => Ok(CategoryId::Stair),
        "room" | "rooms" => Ok(CategoryId::Room),
        "furniture" => Ok(CategoryId::Furniture),
        "genericmodel" | "generic_model" | "generic" => Ok(CategoryId::GenericModel),
        other => Err((
            StatusCode::BAD_REQUEST,
            format!(
                "unsupported category '{other}' (expected Wall, Floor, Roof, Door, Window, Column, Beam, Foundation, Pipe, Duct, Stair, Room, Furniture, or GenericModel)"
            ),
        )),
    }
}

fn category_display_name(cat: CategoryId) -> &'static str {
    match cat {
        CategoryId::Wall => "Wall",
        CategoryId::Floor => "Floor",
        CategoryId::Roof => "Roof",
        CategoryId::Door => "Door",
        CategoryId::Window => "Window",
        CategoryId::StructuralColumn => "Column",
        CategoryId::Beam => "Beam",
        CategoryId::StructuralFoundation => "Foundation",
        CategoryId::Pipe => "Pipe",
        CategoryId::Duct => "Duct",
        CategoryId::Stair => "Stair",
        CategoryId::Room => "Room",
        CategoryId::Furniture => "Furniture",
        CategoryId::GenericModel => "GenericModel",
        _ => "Other",
    }
}

fn parse_aggregate(raw: Option<&str>) -> Result<ScheduleAggregate, (StatusCode, String)> {
    match raw.map(str::trim).unwrap_or("None").to_ascii_lowercase().as_str() {
        "none" | "" => Ok(ScheduleAggregate::None),
        "sum" => Ok(ScheduleAggregate::Sum),
        "count" => Ok(ScheduleAggregate::Count),
        "min" => Ok(ScheduleAggregate::Min),
        "max" => Ok(ScheduleAggregate::Max),
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported aggregate '{other}' (expected None, Sum, Count, Min, or Max)"))),
    }
}

fn parse_filter_op(raw: &str) -> Result<ScheduleFilterOp, (StatusCode, String)> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "equals" | "eq" | "==" => Ok(ScheduleFilterOp::Equals),
        "notequals" | "not_equals" | "ne" | "!=" => Ok(ScheduleFilterOp::NotEquals),
        "contains" => Ok(ScheduleFilterOp::Contains),
        "greaterthan" | "greater_than" | "gt" | ">" => Ok(ScheduleFilterOp::GreaterThan),
        "lessthan" | "less_than" | "lt" | "<" => Ok(ScheduleFilterOp::LessThan),
        "greaterorequal" | "greater_or_equal" | "ge" | ">=" => Ok(ScheduleFilterOp::GreaterOrEqual),
        "lessorequal" | "less_or_equal" | "le" | "<=" => Ok(ScheduleFilterOp::LessOrEqual),
        other => Err((
            StatusCode::BAD_REQUEST,
            format!(
                "unsupported filter op '{other}' (expected Equals, NotEquals, Contains, GreaterThan, LessThan, GreaterOrEqual, LessOrEqual)"
            ),
        )),
    }
}

fn parse_detail_level(raw: &str) -> Result<DetailLevel, (StatusCode, String)> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "coarse" => Ok(DetailLevel::Coarse),
        "medium" => Ok(DetailLevel::Medium),
        "fine" => Ok(DetailLevel::Fine),
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported detail_level '{other}' (expected Coarse, Medium, or Fine)"))),
    }
}

fn detail_level_name(dl: DetailLevel) -> &'static str {
    match dl {
        DetailLevel::Coarse => "Coarse",
        DetailLevel::Medium => "Medium",
        DetailLevel::Fine => "Fine",
    }
}

fn parse_visual_style(raw: &str) -> Result<VisualStyle, (StatusCode, String)> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "wireframe" => Ok(VisualStyle::Wireframe),
        "hiddenline" | "hidden_line" => Ok(VisualStyle::HiddenLine),
        "shaded" => Ok(VisualStyle::Shaded),
        "consistentcolors" | "consistent_colors" => Ok(VisualStyle::ConsistentColors),
        "realistic" => Ok(VisualStyle::Realistic),
        other => Err((
            StatusCode::BAD_REQUEST,
            format!("unsupported visual_style '{other}' (expected Wireframe, HiddenLine, Shaded, ConsistentColors, or Realistic)"),
        )),
    }
}

fn visual_style_name(vs: VisualStyle) -> &'static str {
    match vs {
        VisualStyle::Wireframe => "Wireframe",
        VisualStyle::HiddenLine => "HiddenLine",
        VisualStyle::Shaded => "Shaded",
        VisualStyle::ConsistentColors => "ConsistentColors",
        VisualStyle::Realistic => "Realistic",
    }
}

fn parse_link_positioning(raw: &str) -> Result<LinkPositioning, (StatusCode, String)> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "origintointernalorigin" | "origin_to_internal_origin" => Ok(LinkPositioning::OriginToInternalOrigin),
        "bysharedcoordinates" | "by_shared_coordinates" => Ok(LinkPositioning::BySharedCoordinates),
        "centertocenter" | "center_to_center" => Ok(LinkPositioning::CenterToCenter),
        "manualorigin" | "manual_origin" => Ok(LinkPositioning::ManualOrigin),
        other => Err((
            StatusCode::BAD_REQUEST,
            format!(
                "unsupported positioning '{other}' (expected OriginToInternalOrigin, BySharedCoordinates, CenterToCenter, or ManualOrigin)"
            ),
        )),
    }
}

fn link_positioning_name(pos: LinkPositioning) -> &'static str {
    match pos {
        LinkPositioning::OriginToInternalOrigin => "OriginToInternalOrigin",
        LinkPositioning::BySharedCoordinates => "BySharedCoordinates",
        LinkPositioning::CenterToCenter => "CenterToCenter",
        LinkPositioning::ManualOrigin => "ManualOrigin",
    }
}

// ============================================================================
// 1. Custom BIM Schedules (skill: revit-schedule-export)
// ============================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScheduleFieldInput {
    pub key: String,
    pub heading: Option<String>,
    pub aggregate: Option<String>,
    pub hidden: Option<bool>,
    pub column_width_mm: Option<f64>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScheduleFilterInput {
    pub field_key: String,
    pub op: String,
    pub value: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScheduleSortInput {
    pub field_key: String,
    pub ascending: Option<bool>,
    pub show_header: Option<bool>,
    pub show_footer: Option<bool>,
    pub blank_line: Option<bool>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateCustomScheduleRequest {
    pub name: String,
    pub category: String,
    pub fields: Vec<ScheduleFieldInput>,
    #[serde(default)]
    pub filters: Vec<ScheduleFilterInput>,
    #[serde(default)]
    pub sort_by: Vec<ScheduleSortInput>,
    pub itemize_every_instance: Option<bool>,
    pub show_grand_totals: Option<bool>,
    pub phase_id: Option<u32>,
}

#[derive(Debug, Clone, Serialize)]
pub struct EvaluatedCustomScheduleDto {
    pub schedule_id: u32,
    pub name: String,
    pub category: String,
    pub headers: Vec<String>,
    pub rows: Vec<Vec<String>>,
    pub grand_totals: Option<Vec<String>>,
    pub matched_element_count: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct CustomScheduleListResponse {
    pub schedule_count: usize,
    pub schedules: Vec<EvaluatedCustomScheduleDto>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CustomScheduleQuery {
    pub schedule_id: Option<u32>,
    pub format: Option<String>,
}

pub(crate) fn create_studio_custom_schedule_inner(
    state: &StudioState,
    actor: &str,
    req: &CreateCustomScheduleRequest,
) -> Result<EvaluatedCustomScheduleDto, (StatusCode, String)> {
    let name = check_clean_label("name", &req.name, 128)?;
    let target_category = parse_category_name(&req.category)?;
    if req.fields.is_empty() || req.fields.len() > MAX_SCHEDULE_FIELDS {
        return Err((StatusCode::BAD_REQUEST, format!("fields must contain 1..={MAX_SCHEDULE_FIELDS} columns")));
    }
    if req.filters.len() > MAX_SCHEDULE_FILTERS {
        return Err((StatusCode::BAD_REQUEST, format!("filters cannot exceed {MAX_SCHEDULE_FILTERS}")));
    }
    if req.sort_by.len() > MAX_SCHEDULE_SORTS {
        return Err((StatusCode::BAD_REQUEST, format!("sort_by cannot exceed {MAX_SCHEDULE_SORTS}")));
    }

    let mut fields = Vec::with_capacity(req.fields.len());
    for (idx, f) in req.fields.iter().enumerate() {
        let key = check_clean_label(&format!("fields[{idx}].key"), &f.key, 64)?;
        let heading = match f.heading.as_deref() {
            Some(h) => check_clean_label(&format!("fields[{idx}].heading"), h, 64)?,
            None => key.clone(),
        };
        let aggregate = parse_aggregate(f.aggregate.as_deref())?;
        let col_w = f.column_width_mm.unwrap_or(35.0);
        if !col_w.is_finite() || !(5.0..=500.0).contains(&col_w) {
            return Err((StatusCode::BAD_REQUEST, format!("fields[{idx}].column_width_mm must be finite in 5.0..=500.0")));
        }
        fields.push(ScheduleFieldSpec { key, heading, aggregate, hidden: f.hidden.unwrap_or(false), column_width_mm: Some(col_w) });
    }

    let mut filters = Vec::with_capacity(req.filters.len());
    for (idx, flt) in req.filters.iter().enumerate() {
        let field_key = check_clean_label(&format!("filters[{idx}].field_key"), &flt.field_key, 64)?;
        let op = parse_filter_op(&flt.op)?;
        if flt.value.len() > 128 || flt.value.chars().any(char::is_control) {
            return Err((StatusCode::BAD_REQUEST, format!("filters[{idx}].value must be <= 128 printable characters")));
        }
        filters.push(ScheduleFilterSpec { field_key, op, value: flt.value.clone() });
    }

    let mut sort_by = Vec::with_capacity(req.sort_by.len());
    for (idx, s) in req.sort_by.iter().enumerate() {
        let field_key = check_clean_label(&format!("sort_by[{idx}].field_key"), &s.field_key, 64)?;
        sort_by.push(ScheduleSortSpec {
            field_key,
            ascending: s.ascending.unwrap_or(true),
            show_header: s.show_header.unwrap_or(false),
            show_footer: s.show_footer.unwrap_or(false),
            blank_line: s.blank_line.unwrap_or(false),
        });
    }

    // Pre-lock workset lease check (strictly outside write locks)
    ensure_workset_not_locked_by_other(state, actor, "Architecture")?;

    let mut w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;

    if w.schedules.len() >= MAX_CUSTOM_SCHEDULES {
        return Err((StatusCode::BAD_REQUEST, format!("custom schedule limit ({MAX_CUSTOM_SCHEDULES}) reached")));
    }
    if let Some(pid) = req.phase_id
        && !w.phases.iter().any(|p| p.id == pid)
    {
        return Err((StatusCode::BAD_REQUEST, format!("unknown phase_id {pid}")));
    }

    let id = next_phase27_id(&w)?;
    let spec = ScheduleSpec {
        id,
        name: name.clone(),
        target_category,
        fields,
        filters,
        sort_by,
        itemize_every_instance: req.itemize_every_instance.unwrap_or(true),
        show_grand_totals: req.show_grand_totals.unwrap_or(true),
        phase_id: req.phase_id,
        partition_id: None,
    };
    spec.validate().map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid schedule spec: {e}")))?;
    w.add_schedule(spec.clone()).map_err(|e| (StatusCode::BAD_REQUEST, format!("failed to add schedule: {e}")))?;

    let eval = match w.evaluate_schedule(id) {
        Ok(ev) => ev,
        Err(e) => {
            w.schedules.retain(|s| s.id != id);
            return Err((StatusCode::INTERNAL_SERVER_ERROR, format!("schedule evaluation failed: {e}")));
        }
    };

    hist.push_undo(StudioCommand::CustomScheduleCreated { spec });
    drop(hist);
    drop(w);

    state.emit_studio_event(
        "custom_schedule_created",
        actor,
        Some(id),
        Some(format!("Created custom schedule '{name}' ({} rows)", eval.rows.len())),
    );

    Ok(EvaluatedCustomScheduleDto {
        schedule_id: eval.schedule_id,
        name: eval.name,
        category: category_display_name(target_category).to_string(),
        headers: eval.headers,
        rows: eval.rows,
        grand_totals: eval.grand_totals,
        matched_element_count: eval.matched_element_count,
    })
}

pub(crate) fn get_studio_custom_schedules_inner(
    state: &StudioState,
    schedule_id: Option<u32>,
) -> Result<CustomScheduleListResponse, (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut out = Vec::new();
    for s in &w.schedules {
        if let Some(target_id) = schedule_id
            && s.id != target_id
        {
            continue;
        }
        let eval = w
            .evaluate_schedule(s.id)
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("schedule {} evaluation failed: {e}", s.id)))?;
        out.push(EvaluatedCustomScheduleDto {
            schedule_id: eval.schedule_id,
            name: eval.name,
            category: category_display_name(s.target_category).to_string(),
            headers: eval.headers,
            rows: eval.rows,
            grand_totals: eval.grand_totals,
            matched_element_count: eval.matched_element_count,
        });
    }
    if let Some(target_id) = schedule_id
        && out.is_empty()
    {
        return Err((StatusCode::NOT_FOUND, format!("custom schedule {target_id} not found")));
    }
    Ok(CustomScheduleListResponse { schedule_count: out.len(), schedules: out })
}

pub(crate) fn export_studio_custom_schedule_inner(
    state: &StudioState,
    schedule_id: u32,
    format: &str,
) -> Result<(String, &'static str), (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    if !w.schedules.iter().any(|s| s.id == schedule_id) {
        return Err((StatusCode::NOT_FOUND, format!("custom schedule {schedule_id} not found")));
    }
    let eval = w
        .evaluate_schedule(schedule_id)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("schedule {schedule_id} evaluation failed: {e}")))?;
    match format.trim().to_ascii_lowercase().as_str() {
        "csv" => Ok((eval.to_csv(), "text/csv; charset=utf-8")),
        "md" | "markdown" => Ok((eval.to_markdown(), "text/markdown; charset=utf-8")),
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported format '{other}' (expected json, csv, or md)"))),
    }
}

pub(crate) async fn create_studio_custom_schedule(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateCustomScheduleRequest>,
) -> Result<(StatusCode, Json<EvaluatedCustomScheduleDto>), (StatusCode, String)> {
    let principal = require_studio_role(&state, &headers, Role::Editor)?;
    let dto = create_studio_custom_schedule_inner(&state, &principal.user, &req)?;
    Ok((StatusCode::CREATED, Json(dto)))
}

pub(crate) async fn get_studio_custom_schedules(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Query(q): Query<CustomScheduleQuery>,
) -> Result<Response, (StatusCode, String)> {
    let _principal = require_studio_role(&state, &headers, Role::Viewer)?;
    let fmt = q.format.as_deref().unwrap_or("json").trim().to_ascii_lowercase();
    if fmt == "json" || fmt.is_empty() {
        let resp = get_studio_custom_schedules_inner(&state, q.schedule_id)?;
        return Ok(Json(resp).into_response());
    }
    let sid =
        q.schedule_id.ok_or_else(|| (StatusCode::BAD_REQUEST, "schedule_id query parameter is required for csv/md export".to_string()))?;
    let (body, ctype) = export_studio_custom_schedule_inner(&state, sid, &fmt)?;
    Ok(([(header::CONTENT_TYPE, ctype)], body).into_response())
}

// ============================================================================
// 2. View Templates (ViewTemplateSpec)
// ============================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateViewTemplateRequest {
    pub name: String,
    pub scale: u32,
    pub detail_level: String,
    pub visual_style: String,
    #[serde(default)]
    pub hidden_categories: Vec<String>,
    #[serde(default)]
    pub applied_view_ids: Vec<u32>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ViewTemplateDto {
    pub id: u32,
    pub name: String,
    pub scale: u32,
    pub detail_level: String,
    pub visual_style: String,
    pub hidden_categories: Vec<String>,
    pub applied_view_ids: Vec<u32>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CreateViewTemplateResponse {
    pub template: ViewTemplateDto,
}

#[derive(Debug, Clone, Serialize)]
pub struct ViewTemplateListResponse {
    pub template_count: usize,
    pub templates: Vec<ViewTemplateDto>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FormatQuery {
    pub format: Option<String>,
}

fn view_template_to_dto(vt: &ViewTemplateSpec) -> ViewTemplateDto {
    let hidden_categories = vt
        .category_overrides
        .iter()
        .filter(|o| o.overrides.visible == Some(false))
        .map(|o| category_display_name(o.category).to_string())
        .collect();
    ViewTemplateDto {
        id: vt.id,
        name: vt.name.clone(),
        scale: vt.scale,
        detail_level: detail_level_name(vt.detail_level).to_string(),
        visual_style: visual_style_name(vt.visual_style).to_string(),
        hidden_categories,
        applied_view_ids: vt.applied_view_ids.clone(),
    }
}

pub(crate) fn create_studio_view_template_inner(
    state: &StudioState,
    actor: &str,
    req: &CreateViewTemplateRequest,
) -> Result<CreateViewTemplateResponse, (StatusCode, String)> {
    let name = check_clean_label("name", &req.name, 128)?;
    if !(1..=10_000).contains(&req.scale) {
        return Err((StatusCode::BAD_REQUEST, "scale must be in 1..=10000".to_string()));
    }
    let detail_level = parse_detail_level(&req.detail_level)?;
    let visual_style = parse_visual_style(&req.visual_style)?;
    if req.hidden_categories.len() > MAX_HIDDEN_CATEGORIES {
        return Err((StatusCode::BAD_REQUEST, format!("hidden_categories cannot exceed {MAX_HIDDEN_CATEGORIES}")));
    }
    if req.applied_view_ids.len() > MAX_APPLIED_VIEWS {
        return Err((StatusCode::BAD_REQUEST, format!("applied_view_ids cannot exceed {MAX_APPLIED_VIEWS}")));
    }

    let mut seen_cats: Vec<CategoryId> = Vec::new();
    let mut category_overrides = Vec::new();
    for raw_cat in &req.hidden_categories {
        let cat = parse_category_name(raw_cat)?;
        if !seen_cats.contains(&cat) {
            seen_cats.push(cat);
            category_overrides.push(CategoryGraphicOverrideSpec {
                category: cat,
                overrides: GraphicOverrideSpec { visible: Some(false), ..GraphicOverrideSpec::default() },
            });
        }
    }

    ensure_workset_not_locked_by_other(state, actor, "Architecture")?;

    let mut w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;

    if w.view_templates.len() >= MAX_VIEW_TEMPLATES {
        return Err((StatusCode::BAD_REQUEST, format!("view template limit ({MAX_VIEW_TEMPLATES}) reached")));
    }

    let mut applied_view_ids = Vec::new();
    let mut seen_views = BTreeSet::new();
    for &vid in &req.applied_view_ids {
        if !w.views.iter().any(|v| v.id == vid) {
            return Err((StatusCode::BAD_REQUEST, format!("unknown view_id {vid} in applied_view_ids")));
        }
        if seen_views.insert(vid) {
            applied_view_ids.push(vid);
        }
    }

    let id = next_phase27_id(&w)?;
    let spec = ViewTemplateSpec {
        id,
        name: name.clone(),
        scale: req.scale,
        detail_level,
        visual_style,
        category_overrides,
        filter_ids: Vec::new(),
        applied_view_ids,
    };
    spec.validate().map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid view template: {e}")))?;
    w.add_view_template(spec.clone());
    hist.push_undo(StudioCommand::ViewTemplateCreated { spec: spec.clone() });
    drop(hist);
    drop(w);

    state.emit_studio_event("view_template_created", actor, Some(id), Some(format!("Created view template '{name}' (1:{})", req.scale)));

    Ok(CreateViewTemplateResponse { template: view_template_to_dto(&spec) })
}

pub(crate) fn get_studio_view_templates_inner(state: &StudioState) -> Result<ViewTemplateListResponse, (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let templates: Vec<ViewTemplateDto> = w.view_templates.iter().map(view_template_to_dto).collect();
    Ok(ViewTemplateListResponse { template_count: templates.len(), templates })
}

pub(crate) async fn create_studio_view_template(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateViewTemplateRequest>,
) -> Result<(StatusCode, Json<CreateViewTemplateResponse>), (StatusCode, String)> {
    let principal = require_studio_role(&state, &headers, Role::Editor)?;
    let resp = create_studio_view_template_inner(&state, &principal.user, &req)?;
    Ok((StatusCode::CREATED, Json(resp)))
}

pub(crate) async fn get_studio_view_templates(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Query(q): Query<FormatQuery>,
) -> Result<Response, (StatusCode, String)> {
    let _principal = require_studio_role(&state, &headers, Role::Viewer)?;
    let resp = get_studio_view_templates_inner(&state)?;
    let fmt = q.format.as_deref().unwrap_or("json").trim().to_ascii_lowercase();
    match fmt.as_str() {
        "" | "json" => Ok(Json(resp).into_response()),
        "md" | "markdown" => {
            let mut md = String::from(
                "### View Templates\n\n| ID | Name | Scale | Detail | Visual Style | Hidden Categories | Views |\n| --- | --- | --- | --- | --- | --- | --- |\n",
            );
            for t in &resp.templates {
                let hidden = if t.hidden_categories.is_empty() { "-".to_string() } else { t.hidden_categories.join(", ") };
                md.push_str(&format!(
                    "| {} | {} | 1:{} | {} | {} | {} | {} |\n",
                    t.id,
                    escape_md_cell(&t.name),
                    t.scale,
                    escape_md_cell(&t.detail_level),
                    escape_md_cell(&t.visual_style),
                    escape_md_cell(&hidden),
                    t.applied_view_ids.len()
                ));
            }
            Ok(([(header::CONTENT_TYPE, "text/markdown; charset=utf-8")], md).into_response())
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported format '{other}' (expected json or md)"))),
    }
}

// ============================================================================
// 3. Shared Coordinates & IFC4 Georeferencing (ProjectCoordinatesSpec)
// ============================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateCoordinatesRequest {
    pub site_name: String,
    pub project_base_point_m: Option<[f64; 3]>,
    pub survey_point_m: Option<[f64; 3]>,
    pub shared_origin_easting_m: Option<f64>,
    pub shared_origin_northing_m: Option<f64>,
    pub shared_origin_elevation_m: Option<f64>,
    pub angle_to_true_north_deg: Option<f64>,
    pub crs_epsg: Option<u32>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CoordinatesDto {
    pub project_base_point_id: u32,
    pub survey_point_id: u32,
    pub site_name: String,
    pub project_base_point_m: [f64; 3],
    pub survey_point_m: [f64; 3],
    pub shared_origin_easting_m: f64,
    pub shared_origin_northing_m: f64,
    pub shared_origin_elevation_m: f64,
    pub angle_to_true_north_deg: f64,
    pub crs_epsg: Option<u32>,
    pub origin_shared_m: [f64; 3],
}

#[derive(Debug, Clone, Serialize)]
pub struct CoordinatesResponse {
    pub configured: bool,
    pub coordinates: Option<CoordinatesDto>,
}

fn coords_to_dto(pc: &ProjectCoordinatesSpec) -> CoordinatesDto {
    CoordinatesDto {
        project_base_point_id: pc.project_base_point_id,
        survey_point_id: pc.survey_point_id,
        site_name: pc.site_name.clone(),
        project_base_point_m: pc.project_base_point_m,
        survey_point_m: pc.survey_point_m,
        shared_origin_easting_m: pc.shared_origin_easting_m,
        shared_origin_northing_m: pc.shared_origin_northing_m,
        shared_origin_elevation_m: pc.shared_origin_elevation_m,
        angle_to_true_north_deg: pc.angle_to_true_north_deg,
        crs_epsg: pc.crs_epsg,
        origin_shared_m: pc.internal_to_shared_m([0.0, 0.0, 0.0]),
    }
}

fn check_vec3_bounds(field: &str, v: [f64; 3], limit: f64) -> Result<(), (StatusCode, String)> {
    if v.iter().any(|x| !x.is_finite() || x.abs() > limit) {
        return Err((StatusCode::BAD_REQUEST, format!("{field} components must be finite within +/-{limit}")));
    }
    Ok(())
}

pub(crate) fn update_studio_coordinates_inner(
    state: &StudioState,
    actor: &str,
    req: &UpdateCoordinatesRequest,
) -> Result<CoordinatesResponse, (StatusCode, String)> {
    let site_name = check_clean_label("site_name", &req.site_name, 128)?;
    let pbp = req.project_base_point_m.unwrap_or([0.0, 0.0, 0.0]);
    let sp = req.survey_point_m.unwrap_or([0.0, 0.0, 0.0]);
    check_vec3_bounds("project_base_point_m", pbp, MAX_COORD_M)?;
    check_vec3_bounds("survey_point_m", sp, MAX_COORD_M)?;
    let easting = req.shared_origin_easting_m.unwrap_or(0.0);
    let northing = req.shared_origin_northing_m.unwrap_or(0.0);
    let elevation = req.shared_origin_elevation_m.unwrap_or(0.0);
    check_vec3_bounds("shared_origin", [easting, northing, elevation], MAX_SHARED_COORD_M)?;
    let angle = req.angle_to_true_north_deg.unwrap_or(0.0);
    if !angle.is_finite() || angle <= -360.0 || angle >= 360.0 {
        return Err((StatusCode::BAD_REQUEST, "angle_to_true_north_deg must be finite in (-360, 360)".to_string()));
    }
    if let Some(epsg) = req.crs_epsg
        && epsg < 1024
    {
        return Err((StatusCode::BAD_REQUEST, "crs_epsg must be >= 1024".to_string()));
    }

    ensure_workset_not_locked_by_other(state, actor, "Architecture")?;

    let mut w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;

    let before = w.project_coordinates.clone();
    let (pbp_id, sp_id) = if let Some(ref prev) = before {
        (prev.project_base_point_id, prev.survey_point_id)
    } else {
        let base = next_phase27_id(&w)?;
        let sp_next = base.checked_add(1).ok_or_else(|| (StatusCode::CONFLICT, "element ID space exhausted".to_string()))?;
        (base, sp_next)
    };

    let spec = ProjectCoordinatesSpec {
        project_base_point_id: pbp_id,
        survey_point_id: sp_id,
        project_base_point_m: pbp,
        survey_point_m: sp,
        shared_origin_easting_m: easting,
        shared_origin_northing_m: northing,
        shared_origin_elevation_m: elevation,
        angle_to_true_north_deg: angle,
        crs_epsg: req.crs_epsg,
        site_name: site_name.clone(),
    };
    spec.validate().map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid project coordinates: {e}")))?;
    w.set_project_coordinates(spec.clone());
    hist.push_undo(StudioCommand::CoordinatesUpdated { before, after: spec.clone() });
    drop(hist);
    drop(w);

    state.emit_studio_event("coordinates_updated", actor, Some(pbp_id), Some(format!("Configured shared coordinates for '{site_name}'")));

    Ok(CoordinatesResponse { configured: true, coordinates: Some(coords_to_dto(&spec)) })
}

pub(crate) fn get_studio_coordinates_inner(state: &StudioState) -> Result<CoordinatesResponse, (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    match w.project_coordinates.as_ref() {
        Some(pc) => Ok(CoordinatesResponse { configured: true, coordinates: Some(coords_to_dto(pc)) }),
        None => Ok(CoordinatesResponse { configured: false, coordinates: None }),
    }
}

pub(crate) async fn update_studio_coordinates(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<UpdateCoordinatesRequest>,
) -> Result<(StatusCode, Json<CoordinatesResponse>), (StatusCode, String)> {
    let principal = require_studio_role(&state, &headers, Role::Editor)?;
    let resp = update_studio_coordinates_inner(&state, &principal.user, &req)?;
    Ok((StatusCode::OK, Json(resp)))
}

pub(crate) async fn get_studio_coordinates(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<CoordinatesResponse>, (StatusCode, String)> {
    let _principal = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(get_studio_coordinates_inner(&state)?))
}

// ============================================================================
// 4. Linked `.rvt` Models (RvtLinkSpec)
// ============================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateRvtLinkRequest {
    pub name: String,
    pub relative_path: String,
    pub positioning: Option<String>,
    pub origin_m: Option<[f64; 3]>,
    pub yaw_deg: Option<f64>,
    pub local_bounds_m: Option<[f64; 6]>,
    pub pinned: Option<bool>,
    pub room_bounding: Option<bool>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RvtLinkDto {
    pub id: u32,
    pub link_type_id: u32,
    pub name: String,
    pub relative_path: String,
    pub positioning: String,
    pub origin_m: [f64; 3],
    pub local_bounds_m: [f64; 6],
    pub pinned: bool,
    pub room_bounding: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct CreateRvtLinkResponse {
    pub link: RvtLinkDto,
}

#[derive(Debug, Clone, Serialize)]
pub struct RvtLinkListResponse {
    pub link_count: usize,
    pub links: Vec<RvtLinkDto>,
}

fn rvt_link_to_dto(l: &RvtLinkSpec) -> RvtLinkDto {
    RvtLinkDto {
        id: l.id,
        link_type_id: l.link_type_id,
        name: l.name.clone(),
        relative_path: l.relative_path.clone(),
        positioning: link_positioning_name(l.positioning).to_string(),
        origin_m: l.transform.origin_m,
        local_bounds_m: l.local_bounds_m,
        pinned: l.pinned,
        room_bounding: l.room_bounding,
    }
}

pub(crate) fn create_studio_rvt_link_inner(
    state: &StudioState,
    actor: &str,
    req: &CreateRvtLinkRequest,
) -> Result<CreateRvtLinkResponse, (StatusCode, String)> {
    let name = check_clean_label("name", &req.name, 128)?;
    let relative_path = check_clean_label("relative_path", &req.relative_path, 256)?;
    if relative_path.starts_with('/')
        || relative_path.starts_with('\\')
        || relative_path.contains(':')
        || relative_path.split(['/', '\\']).any(|seg| seg == "." || seg == "..")
    {
        return Err((StatusCode::BAD_REQUEST, "relative_path must be a clean relative path without traversal segments".to_string()));
    }
    let positioning = parse_link_positioning(req.positioning.as_deref().unwrap_or("OriginToInternalOrigin"))?;
    let origin = req.origin_m.unwrap_or([0.0, 0.0, 0.0]);
    check_vec3_bounds("origin_m", origin, MAX_COORD_M)?;
    let yaw_deg = req.yaw_deg.unwrap_or(0.0);
    if !yaw_deg.is_finite() || yaw_deg.abs() > MAX_YAW_DEG {
        return Err((StatusCode::BAD_REQUEST, format!("yaw_deg must be finite within +/-{MAX_YAW_DEG}")));
    }
    let bounds = req.local_bounds_m.unwrap_or([0.0, 0.0, 0.0, 10.0, 10.0, 4.0]);
    if bounds.iter().any(|x| !x.is_finite() || x.abs() > MAX_COORD_M) {
        return Err((StatusCode::BAD_REQUEST, format!("local_bounds_m values must be finite within +/-{MAX_COORD_M}")));
    }
    if bounds[0] >= bounds[3] || bounds[1] >= bounds[4] || bounds[2] >= bounds[5] {
        return Err((StatusCode::BAD_REQUEST, "local_bounds_m must satisfy min < max on all axes".to_string()));
    }

    let yaw = yaw_deg.to_radians();
    let (s, c) = yaw.sin_cos();
    let transform = Transform3D { axes: [[c, s, 0.0], [-s, c, 0.0], [0.0, 0.0, 1.0]], origin_m: origin };

    ensure_workset_not_locked_by_other(state, actor, "Architecture")?;

    let mut w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;

    if w.rvt_links.len() >= MAX_RVT_LINKS {
        return Err((StatusCode::BAD_REQUEST, format!("linked model limit ({MAX_RVT_LINKS}) reached")));
    }

    let id = next_phase27_id(&w)?;
    let link_type_id = id.checked_add(1).ok_or_else(|| (StatusCode::CONFLICT, "element ID space exhausted".to_string()))?;
    let spec = RvtLinkSpec {
        id,
        link_type_id,
        name: name.clone(),
        relative_path,
        positioning,
        transform,
        local_bounds_m: bounds,
        pinned: req.pinned.unwrap_or(true),
        room_bounding: req.room_bounding.unwrap_or(true),
        partition_id: None,
    };
    spec.validate().map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid linked model: {e}")))?;
    w.add_rvt_link(spec.clone());
    hist.push_undo(StudioCommand::RvtLinkCreated { spec: spec.clone() });
    drop(hist);
    drop(w);

    state.emit_studio_event("rvt_link_created", actor, Some(id), Some(format!("Linked RVT model '{name}'")));

    Ok(CreateRvtLinkResponse { link: rvt_link_to_dto(&spec) })
}

pub(crate) fn get_studio_rvt_links_inner(state: &StudioState) -> Result<RvtLinkListResponse, (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let links: Vec<RvtLinkDto> = w.rvt_links.iter().map(rvt_link_to_dto).collect();
    Ok(RvtLinkListResponse { link_count: links.len(), links })
}

pub(crate) async fn create_studio_rvt_link(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateRvtLinkRequest>,
) -> Result<(StatusCode, Json<CreateRvtLinkResponse>), (StatusCode, String)> {
    let principal = require_studio_role(&state, &headers, Role::Editor)?;
    let resp = create_studio_rvt_link_inner(&state, &principal.user, &req)?;
    Ok((StatusCode::CREATED, Json(resp)))
}

pub(crate) async fn get_studio_rvt_links(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<RvtLinkListResponse>, (StatusCode, String)> {
    let _principal = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(get_studio_rvt_links_inner(&state)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phase27_parsers_and_escaping_cover_boundaries() {
        assert_eq!(parse_category_name("Wall").unwrap(), CategoryId::Wall);
        assert_eq!(parse_category_name("GenericModel").unwrap(), CategoryId::GenericModel);
        assert!(parse_category_name("Spaceship").is_err());

        assert_eq!(parse_aggregate(Some("Sum")).unwrap(), ScheduleAggregate::Sum);
        assert!(parse_aggregate(Some("Median")).is_err());

        assert_eq!(parse_detail_level("Fine").unwrap(), DetailLevel::Fine);
        assert!(parse_detail_level("Ultra").is_err());

        assert_eq!(parse_visual_style("HiddenLine").unwrap(), VisualStyle::HiddenLine);
        assert!(parse_visual_style("Raytraced").is_err());

        assert_eq!(parse_link_positioning("BySharedCoordinates").unwrap(), LinkPositioning::BySharedCoordinates);
        assert!(parse_link_positioning("Teleport").is_err());

        assert_eq!(escape_md_cell("A\\|B\nC"), "A\\\\\\|B C");
        assert!(check_clean_label("name", "bad\x07name", 64).is_err());

        assert_eq!(parse_filter_op("eq").unwrap(), ScheduleFilterOp::Equals);
        assert_eq!(parse_filter_op("!=").unwrap(), ScheduleFilterOp::NotEquals);
        assert_eq!(parse_filter_op("Contains").unwrap(), ScheduleFilterOp::Contains);
        assert_eq!(parse_filter_op(">").unwrap(), ScheduleFilterOp::GreaterThan);
        assert_eq!(parse_filter_op("<").unwrap(), ScheduleFilterOp::LessThan);
        assert_eq!(parse_filter_op(">=").unwrap(), ScheduleFilterOp::GreaterOrEqual);
        assert_eq!(parse_filter_op("<=").unwrap(), ScheduleFilterOp::LessOrEqual);
        assert!(parse_filter_op("Regex").is_err());

        assert!(check_vec3_bounds("origin", [0.0, 10.0, -5.0], 100.0).is_ok());
        assert!(check_vec3_bounds("origin", [f64::NAN, 0.0, 0.0], 100.0).is_err());
        assert!(check_vec3_bounds("origin", [101.0, 0.0, 0.0], 100.0).is_err());

        let mut w = RvtWriter::new_project(2024, "id_check.rvt");
        w.materials.push(revcraft_rvt_writer::MaterialSpec {
            id: 7777,
            name: "Steel".to_string(),
            rgb: Some([128, 128, 128]),
            transparency: 0.0,
        });
        assert!(next_phase27_id(&w).unwrap() > 7777);

        let eval = revcraft_rvt_writer::EvaluatedSchedule {
            schedule_id: 1,
            name: "Formula\\|Test".to_string(),
            headers: vec!["Name".to_string()],
            rows: vec![vec![" =CMD()".to_string()], vec!["-12.5".to_string()], vec![" -SUM(A1)".to_string()]],
            grand_totals: None,
            matched_element_count: 3,
        };
        let csv = eval.to_csv();
        assert!(csv.contains("' =CMD()"), "expected leading-space formula neutralization: {csv}");
        assert!(csv.contains("\r\n-12.5\r\n"), "negative finite number should remain unquoted: {csv}");
        assert!(csv.contains("' -SUM(A1)"), "leading-space non-numeric dash should be neutralized: {csv}");
        let md = eval.to_markdown();
        assert!(md.contains("Formula\\\\\\|Test"), "expected backslash+pipe escaping in markdown: {md}");
    }
}
