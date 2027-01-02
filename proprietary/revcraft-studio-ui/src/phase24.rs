//! Phase 24 — Revit Design Options (`OST_DesignOptionSets` / `OST_DesignOptions`),
//! Project Revisions & Revision Clouds (`OST_Revisions` / `OST_RevisionClouds` + Sheet Revision Schedules),
//! Read-Only Model Health Audit (`revit-model-audit`), Atomic Bulk Parameter Edit (`revit-parameter-bulk-edit`),
//! Native IFC4 `IFCGROUP` + `Pset_RevCraftDesignOption` / `Pset_RevCraftRevision` Export, and 1-Step Undo/Redo.

use axum::{
    Json,
    extract::{Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use revcraft_cloud_workshare::Role;
use revcraft_rvt_writer::{
    CategoryId, DesignOptionSetSpec, DesignOptionSpec, ElementDesignOptionSpec, ParameterEntry, ParameterGroup, ParameterValue,
    RevisionCloudSpec, RevisionNumberType, RevisionSpec,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

use crate::{
    StudioCommand, StudioState, ensure_workset_not_locked_by_other,
    phase5::{StudioDesignOptionRecord, StudioDesignOptionSetRecord, StudioRevisionRecord},
    require_studio_role, workset_for_category,
};

pub const MAX_STUDIO_DESIGN_OPTION_SETS: usize = 64;
const MAX_TOTAL_DESIGN_OPTION_SET_RECORDS: usize = MAX_STUDIO_DESIGN_OPTION_SETS * 4;
pub const MAX_STUDIO_DESIGN_OPTIONS: usize = 256;
const MAX_TOTAL_DESIGN_OPTION_RECORDS: usize = MAX_STUDIO_DESIGN_OPTIONS * 4;
const MAX_OPTION_MEMBERS_PER_REQUEST: usize = 512;

pub const MAX_STUDIO_REVISIONS: usize = 128;
const MAX_TOTAL_REVISION_RECORDS: usize = MAX_STUDIO_REVISIONS * 4;
const MAX_CLOUDS_PER_REVISION: usize = 64;

const MAX_BULK_EDIT_ELEMENTS: usize = 512;
const MAX_NAME_LEN: usize = 128;
const MAX_DESC_LEN: usize = 256;
const MAX_REV_NUM_LEN: usize = 32;
const MAX_PARAM_VALUE_LEN: usize = 256;
const MAX_AUDIT_EXAMPLE_IDS: usize = 10;

fn validate_clean_str(field: &str, raw: &str, max_len: usize) -> Result<String, (StatusCode, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > max_len {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must be 1..={max_len} characters")));
    }
    if trimmed.chars().any(|c| c.is_control()) {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must not contain control characters")));
    }
    Ok(trimmed.to_string())
}

fn validate_optional_clean_str(field: &str, raw: Option<&str>, max_len: usize) -> Result<String, (StatusCode, String)> {
    let Some(s) = raw else {
        return Ok(String::new());
    };
    let trimmed = s.trim();
    if trimmed.len() > max_len {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must be <= {max_len} characters")));
    }
    if trimmed.chars().any(|c| c.is_control()) {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must not contain control characters")));
    }
    Ok(trimmed.to_string())
}

fn escape_csv_cell(s: &str) -> String {
    if s.contains([',', '"', '\n', '\r']) { format!("\"{}\"", s.replace('"', "\"\"")) } else { s.to_string() }
}

fn escape_md_cell(s: &str) -> String {
    s.replace('|', "\\|").replace(['\r', '\n'], " ")
}

fn parse_revision_number_type(raw: Option<&str>) -> Result<RevisionNumberType, (StatusCode, String)> {
    match raw.map(str::trim).filter(|s| !s.is_empty()).map(str::to_ascii_lowercase).as_deref() {
        None | Some("numeric") => Ok(RevisionNumberType::Numeric),
        Some("alphanumeric") => Ok(RevisionNumberType::Alphanumeric),
        Some("none") => Ok(RevisionNumberType::None),
        Some(other) => Err((StatusCode::BAD_REQUEST, format!("unsupported number_type '{other}' (use numeric, alphanumeric, or none)"))),
    }
}

fn parse_param_group(raw: Option<&str>) -> Result<ParameterGroup, (StatusCode, String)> {
    match raw.map(str::trim).filter(|s| !s.is_empty()).map(str::to_ascii_lowercase).as_deref() {
        None | Some("identity_data") | Some("identitydata") => Ok(ParameterGroup::IdentityData),
        Some("dimensions") => Ok(ParameterGroup::Dimensions),
        Some("materials_and_finishes") | Some("materialsandfinishes") => Ok(ParameterGroup::MaterialsAndFinishes),
        Some("constraints") => Ok(ParameterGroup::Constraints),
        Some("structural") => Ok(ParameterGroup::Structural),
        Some("mechanical") => Ok(ParameterGroup::Mechanical),
        Some("other") => Ok(ParameterGroup::Other),
        Some(other) => Err((StatusCode::BAD_REQUEST, format!("unsupported parameter group '{other}'"))),
    }
}

fn parse_category_filter(raw: &str) -> Result<CategoryId, (StatusCode, String)> {
    match raw.trim().to_ascii_lowercase().replace(['_', '-', ' '], "").as_str() {
        "walls" | "wall" => Ok(CategoryId::Wall),
        "doors" | "door" => Ok(CategoryId::Door),
        "windows" | "window" => Ok(CategoryId::Window),
        "floors" | "floor" => Ok(CategoryId::Floor),
        "roofs" | "roof" => Ok(CategoryId::Roof),
        "ceilings" | "ceiling" => Ok(CategoryId::Ceiling),
        "columns" | "column" => Ok(CategoryId::Column),
        "structuralcolumns" | "structuralcolumn" => Ok(CategoryId::StructuralColumn),
        "structuralframing" | "beams" | "beam" => Ok(CategoryId::Beam),
        "structuralfoundations" | "foundations" | "structuralfoundation" => Ok(CategoryId::StructuralFoundation),
        "ducts" | "duct" | "ductcurves" => Ok(CategoryId::Duct),
        "pipes" | "pipe" | "pipecurves" => Ok(CategoryId::Pipe),
        "cabletray" | "cabletrays" => Ok(CategoryId::CableTray),
        "furniture" => Ok(CategoryId::Furniture),
        "stairs" | "stair" => Ok(CategoryId::Stair),
        "railings" | "railing" => Ok(CategoryId::Railing),
        "rooms" | "room" => Ok(CategoryId::Room),
        "genericmodels" | "genericmodel" => Ok(CategoryId::GenericModel),
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported category filter '{other}'"))),
    }
}

fn allocate_phase24_id(w: &revcraft_rvt_writer::RvtWriter) -> Result<u32, (StatusCode, String)> {
    w.max_used_id().max(5_000).checked_add(1).ok_or_else(|| (StatusCode::CONFLICT, "element ID space exhausted".to_string()))
}

fn format_param_value(val: &ParameterValue) -> String {
    match val {
        ParameterValue::Text(s) => s.clone(),
        ParameterValue::Integer(i) => i.to_string(),
        ParameterValue::Number(v) => format!("{v:.4}"),
        ParameterValue::LengthMeters(v) => format!("{v:.4} m"),
        ParameterValue::AreaSqMeters(v) => format!("{v:.4} m^2"),
        ParameterValue::VolumeCuMeters(v) => format!("{v:.4} m^3"),
        ParameterValue::YesNo(b) => if *b { "Yes" } else { "No" }.to_string(),
        ParameterValue::ElementRef(id) => format!("#{id}"),
    }
}

// =========================================================================
// Request / Response DTOs (all request/query structs deny unknown fields)
// =========================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateDesignOptionRequest {
    #[serde(default)]
    pub set_id: Option<u32>,
    #[serde(default)]
    pub set_name: Option<String>,
    pub option_name: String,
    #[serde(default)]
    pub is_primary: bool,
    #[serde(default)]
    pub member_element_ids: Vec<u32>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CreateDesignOptionResponse {
    pub set_id: u32,
    pub set_name: String,
    pub option_id: u32,
    pub option_name: String,
    pub is_primary: bool,
    pub assigned_elements: usize,
    pub set_count: usize,
    pub option_count: usize,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DesignOptionsQuery {
    #[serde(default)]
    pub set_id: Option<u32>,
    #[serde(default)]
    pub option_id: Option<u32>,
    #[serde(default)]
    pub format: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DesignOptionDto {
    pub option_id: u32,
    pub set_id: u32,
    pub name: String,
    pub is_primary: bool,
    pub member_element_ids: Vec<u32>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DesignOptionSetDto {
    pub set_id: u32,
    pub name: String,
    pub options: Vec<DesignOptionDto>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DesignOptionsApiResponse {
    pub set_count: usize,
    pub option_count: usize,
    pub sets: Vec<DesignOptionSetDto>,
    pub visible_element_ids: Vec<u32>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RevisionCloudInput {
    pub view_or_sheet_id: u32,
    pub boundary_xy_m: Vec<[f64; 2]>,
    #[serde(default)]
    pub mark: Option<String>,
    #[serde(default)]
    pub comments: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateRevisionRequest {
    #[serde(default)]
    pub sequence_number: Option<u32>,
    pub revision_number: String,
    #[serde(default)]
    pub number_type: Option<String>,
    pub date: String,
    pub description: String,
    #[serde(default)]
    pub issued: bool,
    #[serde(default)]
    pub issued_to: Option<String>,
    #[serde(default)]
    pub issued_by: Option<String>,
    #[serde(default)]
    pub clouds: Vec<RevisionCloudInput>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CreateRevisionResponse {
    pub revision_id: u32,
    pub sequence_number: u32,
    pub revision_number: String,
    pub date: String,
    pub description: String,
    pub issued: bool,
    pub cloud_ids: Vec<u32>,
    pub cloud_count: usize,
    pub revision_count: usize,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RevisionScheduleQuery {
    #[serde(default)]
    pub sheet_id: Option<u32>,
    #[serde(default)]
    pub format: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RevisionRowDto {
    pub revision_id: u32,
    pub sequence_number: u32,
    pub revision_number: String,
    pub date: String,
    pub description: String,
    pub issued_to: String,
    pub issued_by: String,
    pub issued: bool,
    pub cloud_count: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct RevisionScheduleApiResponse {
    pub scope: String,
    pub sheet_id: Option<u32>,
    pub revision_count: usize,
    pub total_clouds: usize,
    pub rows: Vec<RevisionRowDto>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelHealthQuery {
    #[serde(default)]
    pub format: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ModelStatisticsDto {
    pub total_elements: usize,
    pub placed_elements: usize,
    pub unplaced_elements: usize,
    pub levels: usize,
    pub grids: usize,
    pub views: usize,
    pub unplaced_views: usize,
    pub sheets: usize,
    pub revisions: usize,
    pub revision_clouds: usize,
    pub design_option_sets: usize,
    pub design_options: usize,
    pub point_clouds: usize,
    pub fabrication_spools: usize,
    pub rvt_links: usize,
    pub by_category: BTreeMap<String, usize>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ModelAuditFindingDto {
    pub check: String,
    pub severity: String,
    pub count: usize,
    pub example_ids: Vec<u32>,
    pub more_count: usize,
    pub suggested_fix: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ModelHealthAuditResponse {
    pub health_score: u8,
    pub statistics: ModelStatisticsDto,
    pub findings: Vec<ModelAuditFindingDto>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BulkParameterEditRequest {
    pub parameter_name: String,
    #[serde(default)]
    pub group: Option<String>,
    #[serde(default)]
    pub element_ids: Option<Vec<u32>>,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub level_id: Option<u32>,
    #[serde(default)]
    pub value: Option<String>,
    #[serde(default)]
    pub sequence_prefix: Option<String>,
    #[serde(default)]
    pub start_index: Option<u32>,
    #[serde(default)]
    pub step: Option<u32>,
    #[serde(default)]
    pub pad_width: Option<u8>,
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct BulkParameterChangeDto {
    pub element_id: u32,
    pub category: String,
    pub old_value: Option<String>,
    pub new_value: String,
    pub status: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct BulkParameterEditResponse {
    pub dry_run: bool,
    pub parameter_name: String,
    pub total_targeted: usize,
    pub applied: usize,
    pub skipped: usize,
    pub changes: Vec<BulkParameterChangeDto>,
}

/// Undo/Redo change delta for a single element parameter in `StudioCommand::BulkParameterEdited`.
#[derive(Debug, Clone)]
pub(crate) struct BulkParamUndoItem {
    pub(crate) element_id: u32,
    pub(crate) parameter_name: String,
    pub(crate) workset: &'static str,
    pub(crate) previous: Option<ParameterEntry>,
    pub(crate) next: ParameterEntry,
}

// =========================================================================
// Core Inner Handlers (shared by REST and MCP)
// =========================================================================

pub(crate) fn create_studio_design_option_inner(
    state: &StudioState,
    actor: &str,
    req: CreateDesignOptionRequest,
) -> Result<CreateDesignOptionResponse, (StatusCode, String)> {
    ensure_workset_not_locked_by_other(state, actor, "Architecture")?;

    let option_name = validate_clean_str("option_name", &req.option_name, MAX_NAME_LEN)?;
    if req.member_element_ids.len() > MAX_OPTION_MEMBERS_PER_REQUEST {
        return Err((StatusCode::BAD_REQUEST, format!("member_element_ids exceeds maximum of {MAX_OPTION_MEMBERS_PER_REQUEST}")));
    }
    let mut seen_members = BTreeSet::new();
    for &eid in &req.member_element_ids {
        if !seen_members.insert(eid) {
            return Err((StatusCode::BAD_REQUEST, format!("duplicate member_element_id {eid}")));
        }
    }
    let new_set_name = match (req.set_id, req.set_name.as_deref()) {
        (Some(_), _) => None,
        (None, Some(name)) => Some(validate_clean_str("set_name", name, MAX_NAME_LEN)?),
        (None, None) => {
            return Err((StatusCode::BAD_REQUEST, "either set_id or set_name must be provided".to_string()));
        }
    };

    let mut w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    if cat.design_options.len() >= MAX_TOTAL_DESIGN_OPTION_RECORDS || w.design_options.len() >= MAX_STUDIO_DESIGN_OPTIONS {
        return Err((StatusCode::BAD_REQUEST, format!("maximum design option limit ({MAX_STUDIO_DESIGN_OPTIONS}) reached")));
    }

    let (created_set, set_id, set_name) = if let Some(sid) = req.set_id {
        let existing = w
            .design_option_sets
            .iter()
            .find(|s| s.id == sid)
            .ok_or_else(|| (StatusCode::NOT_FOUND, format!("design option set {sid} not found")))?;
        (None, sid, existing.name.clone())
    } else {
        if cat.design_option_sets.len() >= MAX_TOTAL_DESIGN_OPTION_SET_RECORDS
            || w.design_option_sets.len() >= MAX_STUDIO_DESIGN_OPTION_SETS
        {
            return Err((StatusCode::BAD_REQUEST, format!("maximum design option set limit ({MAX_STUDIO_DESIGN_OPTION_SETS}) reached")));
        }
        let sname = new_set_name.unwrap();
        if w.design_option_sets.iter().any(|s| s.name.eq_ignore_ascii_case(&sname)) {
            return Err((StatusCode::CONFLICT, format!("design option set '{sname}' already exists")));
        }
        let sid = allocate_phase24_id(&w)?;
        let spec = DesignOptionSetSpec { id: sid, name: sname.clone() };
        spec.validate().map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid design option set: {e}")))?;
        (Some(spec), sid, sname)
    };

    if w.design_options.iter().any(|o| o.set_id == set_id && o.name.eq_ignore_ascii_case(&option_name)) {
        return Err((StatusCode::CONFLICT, format!("design option '{option_name}' already exists in set {set_id}")));
    }
    if req.is_primary && w.design_options.iter().any(|o| o.set_id == set_id && o.is_primary) {
        return Err((StatusCode::CONFLICT, format!("design option set {set_id} already has a primary option")));
    }

    for &eid in &req.member_element_ids {
        if !w.elements.iter().any(|e| e.id == eid) {
            return Err((StatusCode::BAD_REQUEST, format!("member element_id {eid} does not exist")));
        }
        if w.element_design_options.iter().any(|a| a.element_id == eid) {
            return Err((StatusCode::CONFLICT, format!("element {eid} is already assigned to a design option")));
        }
    }

    let base_id = allocate_phase24_id(&w)?;
    let option_id = if created_set.is_some() {
        set_id.checked_add(1).ok_or_else(|| (StatusCode::CONFLICT, "element ID space exhausted".to_string()))?
    } else {
        base_id
    };
    let option_spec = DesignOptionSpec { id: option_id, set_id, name: option_name.clone(), is_primary: req.is_primary };
    option_spec.validate().map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid design option: {e}")))?;

    let mut assignments = Vec::with_capacity(req.member_element_ids.len());
    for &eid in &req.member_element_ids {
        let a = ElementDesignOptionSpec { element_id: eid, design_option_id: option_id };
        a.validate().map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid design option assignment: {e}")))?;
        assignments.push(a);
    }

    let set_record = if let Some(ref set_spec) = created_set {
        w.add_design_option_set(set_spec.clone());
        let rec = StudioDesignOptionSetRecord { id: set_spec.id };
        cat.design_option_sets.insert(set_spec.id, rec.clone());
        Some(rec)
    } else {
        None
    };
    w.add_design_option(option_spec.clone());
    for a in &assignments {
        w.assign_element_design_option(*a);
    }
    let opt_record = StudioDesignOptionRecord { id: option_id };
    cat.design_options.insert(option_id, opt_record.clone());

    hist.push_undo(StudioCommand::DesignOptionCreated {
        set_record,
        set_spec: created_set,
        option_record: opt_record,
        option_spec,
        assignments: assignments.clone(),
    });

    Ok(CreateDesignOptionResponse {
        set_id,
        set_name,
        option_id,
        option_name,
        is_primary: req.is_primary,
        assigned_elements: assignments.len(),
        set_count: w.design_option_sets.len(),
        option_count: w.design_options.len(),
    })
}

pub(crate) fn get_studio_design_options_inner(
    state: &StudioState,
    q: DesignOptionsQuery,
) -> Result<(DesignOptionsApiResponse, String), (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;

    let mut active_options: BTreeMap<u32, u32> = BTreeMap::new();
    for opt in &w.design_options {
        if opt.is_primary {
            active_options.insert(opt.set_id, opt.id);
        }
    }
    match (q.set_id, q.option_id) {
        (Some(sid), Some(oid)) => {
            if !w.design_options.iter().any(|o| o.set_id == sid && o.id == oid) {
                return Err((StatusCode::NOT_FOUND, format!("design option {oid} not found in set {sid}")));
            }
            active_options.insert(sid, oid);
        }
        (None, Some(oid)) => {
            let opt = w
                .design_options
                .iter()
                .find(|o| o.id == oid)
                .ok_or_else(|| (StatusCode::NOT_FOUND, format!("design option {oid} not found")))?;
            active_options.insert(opt.set_id, opt.id);
        }
        (Some(sid), None) => {
            if !w.design_option_sets.iter().any(|s| s.id == sid) {
                return Err((StatusCode::NOT_FOUND, format!("design option set {sid} not found")));
            }
        }
        (None, None) => {}
    }

    let visible_set = w
        .elements_visible_for_design_options(&active_options)
        .map_err(|e| (StatusCode::BAD_REQUEST, format!("design option visibility evaluation failed: {e}")))?;

    let mut sets = Vec::with_capacity(w.design_option_sets.len());
    let mut md = String::from(
        "### Revit Design Options\n\n| Set ID | Set Name | Option ID | Option Name | Primary | Assigned Elements |\n| --- | --- | --- | --- | --- | --- |\n",
    );
    for s in &w.design_option_sets {
        let mut opts = Vec::new();
        for o in w.design_options.iter().filter(|o| o.set_id == s.id) {
            let members: Vec<u32> = w.element_design_options.iter().filter(|a| a.design_option_id == o.id).map(|a| a.element_id).collect();
            md.push_str(&format!(
                "| {} | {} | {} | {} | {} | {} |\n",
                s.id,
                escape_md_cell(&s.name),
                o.id,
                escape_md_cell(&o.name),
                if o.is_primary { "Yes" } else { "No" },
                members.len()
            ));
            opts.push(DesignOptionDto {
                option_id: o.id,
                set_id: o.set_id,
                name: o.name.clone(),
                is_primary: o.is_primary,
                member_element_ids: members,
            });
        }
        sets.push(DesignOptionSetDto { set_id: s.id, name: s.name.clone(), options: opts });
    }

    let resp = DesignOptionsApiResponse {
        set_count: w.design_option_sets.len(),
        option_count: w.design_options.len(),
        sets,
        visible_element_ids: visible_set.into_iter().collect(),
    };
    Ok((resp, md))
}

pub(crate) fn create_studio_revision_inner(
    state: &StudioState,
    actor: &str,
    req: CreateRevisionRequest,
) -> Result<CreateRevisionResponse, (StatusCode, String)> {
    ensure_workset_not_locked_by_other(state, actor, "Architecture")?;

    let revision_number = validate_clean_str("revision_number", &req.revision_number, MAX_REV_NUM_LEN)?;
    let number_type = parse_revision_number_type(req.number_type.as_deref())?;
    let date = validate_clean_str("date", &req.date, MAX_REV_NUM_LEN)?;
    let description = validate_clean_str("description", &req.description, MAX_DESC_LEN)?;
    let issued_to = validate_optional_clean_str("issued_to", req.issued_to.as_deref(), MAX_NAME_LEN)?;
    let issued_by = validate_optional_clean_str("issued_by", req.issued_by.as_deref(), MAX_NAME_LEN)?;

    if req.clouds.len() > MAX_CLOUDS_PER_REVISION {
        return Err((StatusCode::BAD_REQUEST, format!("clouds count exceeds cap {MAX_CLOUDS_PER_REVISION}")));
    }
    let mut parsed_clouds = Vec::with_capacity(req.clouds.len());
    for (idx, c) in req.clouds.iter().enumerate() {
        if c.boundary_xy_m.len() < 3 {
            return Err((StatusCode::BAD_REQUEST, format!("clouds[{idx}].boundary_xy_m must have >= 3 points")));
        }
        for p in &c.boundary_xy_m {
            if !p[0].is_finite() || !p[1].is_finite() {
                return Err((StatusCode::BAD_REQUEST, format!("clouds[{idx}].boundary_xy_m must be finite")));
            }
        }
        let mark = match c.mark.as_deref() {
            Some(m) => Some(validate_clean_str("cloud.mark", m, MAX_REV_NUM_LEN)?),
            None => None,
        };
        let comments = match c.comments.as_deref() {
            Some(cm) => Some(validate_clean_str("cloud.comments", cm, MAX_DESC_LEN)?),
            None => None,
        };
        parsed_clouds.push((c.view_or_sheet_id, c.boundary_xy_m.clone(), mark, comments));
    }

    let mut w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    if cat.revisions.len() >= MAX_TOTAL_REVISION_RECORDS || w.revisions.len() >= MAX_STUDIO_REVISIONS {
        return Err((StatusCode::BAD_REQUEST, format!("maximum revision limit ({MAX_STUDIO_REVISIONS}) reached")));
    }

    let sequence_number = match req.sequence_number {
        Some(seq) if seq >= 1 => seq,
        Some(_) => return Err((StatusCode::BAD_REQUEST, "sequence_number must be >= 1".to_string())),
        None => w
            .revisions
            .iter()
            .map(|r| r.sequence_number)
            .max()
            .unwrap_or(0)
            .checked_add(1)
            .ok_or_else(|| (StatusCode::CONFLICT, "revision sequence space exhausted".to_string()))?,
    };
    if w.revisions.iter().any(|r| r.sequence_number == sequence_number) {
        return Err((StatusCode::CONFLICT, format!("revision sequence_number {sequence_number} already exists")));
    }
    if w.revisions.iter().any(|r| r.revision_number.eq_ignore_ascii_case(&revision_number)) {
        return Err((StatusCode::CONFLICT, format!("revision_number '{revision_number}' already exists")));
    }

    for (idx, (target_id, _, _, _)) in parsed_clouds.iter().enumerate() {
        let exists = w.views.iter().any(|v| v.id == *target_id) || w.sheets.iter().any(|s| s.id == *target_id);
        if !exists {
            return Err((StatusCode::BAD_REQUEST, format!("clouds[{idx}].view_or_sheet_id {target_id} does not match any view or sheet")));
        }
    }

    let revision_id = allocate_phase24_id(&w)?;
    let rev_spec = RevisionSpec {
        id: revision_id,
        sequence_number,
        revision_number: revision_number.clone(),
        date: date.clone(),
        description: description.clone(),
        issued_to,
        issued_by,
        issued: req.issued,
        number_type,
    };
    rev_spec.validate().map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid revision: {e}")))?;

    let mut next_id = revision_id;
    let mut cloud_specs = Vec::with_capacity(parsed_clouds.len());
    let mut cloud_ids = Vec::with_capacity(parsed_clouds.len());
    for (view_or_sheet_id, boundary_xy_m, mark, comments) in parsed_clouds {
        next_id = next_id.checked_add(1).ok_or_else(|| (StatusCode::CONFLICT, "element ID space exhausted".to_string()))?;
        let cspec = RevisionCloudSpec {
            id: next_id,
            revision_id,
            view_or_sheet_id,
            boundary_xy_m,
            mark,
            comments,
            tag_id: None,
            partition_id: None,
        };
        cspec.validate().map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid revision cloud: {e}")))?;
        cloud_ids.push(next_id);
        cloud_specs.push(cspec);
    }

    w.add_revision(rev_spec.clone());
    for c in &cloud_specs {
        w.add_revision_cloud(c.clone());
    }
    let record = StudioRevisionRecord { id: revision_id };
    cat.revisions.insert(revision_id, record.clone());
    hist.push_undo(StudioCommand::RevisionCreated { record, spec: rev_spec, clouds: cloud_specs.clone() });

    Ok(CreateRevisionResponse {
        revision_id,
        sequence_number,
        revision_number,
        date,
        description,
        issued: req.issued,
        cloud_ids,
        cloud_count: cloud_specs.len(),
        revision_count: w.revisions.len(),
    })
}

pub(crate) fn get_studio_revision_schedule_inner(
    state: &StudioState,
    q: RevisionScheduleQuery,
) -> Result<(RevisionScheduleApiResponse, String, String), (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;

    let (scope, rows, csv, md) = if let Some(sid) = q.sheet_id {
        if !w.sheets.iter().any(|s| s.id == sid) {
            return Err((StatusCode::NOT_FOUND, format!("sheet {sid} not found")));
        }
        let sched =
            w.sheet_revision_schedule(sid).map_err(|e| (StatusCode::BAD_REQUEST, format!("sheet revision schedule failed: {e}")))?;
        let rows: Vec<RevisionRowDto> = sched
            .rows
            .iter()
            .map(|r| {
                let rev_id = w.revisions.iter().find(|rev| rev.sequence_number == r.sequence_number).map_or(0, |rev| rev.id);
                RevisionRowDto {
                    revision_id: rev_id,
                    sequence_number: r.sequence_number,
                    revision_number: r.revision_number.clone(),
                    date: r.date.clone(),
                    description: r.description.clone(),
                    issued_to: r.issued_to.clone(),
                    issued_by: r.issued_by.clone(),
                    issued: r.issued,
                    cloud_count: r.cloud_count,
                }
            })
            .collect();
        (format!("Sheet {} - {}", sched.sheet_number, sched.sheet_name), rows, sched.to_csv(), sched.to_markdown())
    } else {
        let mut revs = w.revisions.clone();
        revs.sort_by_key(|r| r.sequence_number);
        let mut rows = Vec::with_capacity(revs.len());
        let mut csv = String::from("Sequence,RevisionNumber,Date,Description,IssuedTo,IssuedBy,Issued,Clouds\n");
        let mut md = String::from(
            "### Project Revision Register\n\n| Seq | Number | Date | Description | Issued To | Issued By | Issued | Clouds |\n| --- | --- | --- | --- | --- | --- | --- | --- |\n",
        );
        for r in revs {
            let clouds = w.revision_clouds.iter().filter(|c| c.revision_id == r.id).count();
            csv.push_str(&format!(
                "{},{},{},{},{},{},{},{}\n",
                r.sequence_number,
                escape_csv_cell(&r.revision_number),
                escape_csv_cell(&r.date),
                escape_csv_cell(&r.description),
                escape_csv_cell(&r.issued_to),
                escape_csv_cell(&r.issued_by),
                r.issued,
                clouds
            ));
            md.push_str(&format!(
                "| {} | {} | {} | {} | {} | {} | {} | {} |\n",
                r.sequence_number,
                escape_md_cell(&r.revision_number),
                escape_md_cell(&r.date),
                escape_md_cell(&r.description),
                escape_md_cell(&r.issued_to),
                escape_md_cell(&r.issued_by),
                if r.issued { "Yes" } else { "No" },
                clouds
            ));
            rows.push(RevisionRowDto {
                revision_id: r.id,
                sequence_number: r.sequence_number,
                revision_number: r.revision_number,
                date: r.date,
                description: r.description,
                issued_to: r.issued_to,
                issued_by: r.issued_by,
                issued: r.issued,
                cloud_count: clouds,
            });
        }
        ("Project".to_string(), rows, csv, md)
    };

    let total_clouds: usize = rows.iter().map(|r| r.cloud_count).sum();
    let resp = RevisionScheduleApiResponse { scope, sheet_id: q.sheet_id, revision_count: rows.len(), total_clouds, rows };
    Ok((resp, csv, md))
}

/// Read-only Revit Model Health Audit per `.agents/skills/revit-model-audit/SKILL.md`.
pub(crate) fn get_studio_model_health_audit_inner(state: &StudioState) -> Result<(ModelHealthAuditResponse, String), (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    // Collect element IDs referenced by placed elements (e.g. shared Stair/Railing/CurtainWall family symbols).
    let referenced_by_placed: BTreeSet<u32> =
        w.elements.iter().filter(|e| e.placed).flat_map(|e| e.refs.iter().filter_map(|&r| u32::try_from(r).ok())).collect();
    let registered_symbols: BTreeSet<u32> = w.symbol_names.iter().map(|s| s.symbol_id).collect();

    let mut by_category: BTreeMap<String, usize> = BTreeMap::new();
    let mut unplaced_ids: Vec<u32> = Vec::new();
    for el in &w.elements {
        *by_category.entry(format!("{:?}", el.category)).or_insert(0) += 1;
        if !el.placed {
            let is_active_shared_symbol = registered_symbols.contains(&el.id)
                && (referenced_by_placed.contains(&el.id) || matches!(el.category, CategoryId::Stair | CategoryId::Railing));
            if !is_active_shared_symbol {
                unplaced_ids.push(el.id);
            }
        }
    }

    let placed_view_ids: BTreeSet<u32> = w.sheets.iter().flat_map(|s| s.viewports.iter().map(|vp| vp.view_id)).collect();
    let unplaced_view_ids: Vec<u32> = w.views.iter().filter(|v| !placed_view_ids.contains(&v.id)).map(|v| v.id).collect();

    // Duplicate Mark detection + missing Mark parameter check on placed elements
    let mut mark_to_ids: BTreeMap<String, Vec<u32>> = BTreeMap::new();
    let mut elements_with_mark: BTreeSet<u32> = BTreeSet::new();
    for p in &w.parameters {
        if p.name.eq_ignore_ascii_case("Mark") {
            let val = format_param_value(&p.value).trim().to_string();
            if !val.is_empty() {
                elements_with_mark.insert(p.element_id);
                mark_to_ids.entry(val).or_default().push(p.element_id);
            }
        }
    }
    for (&eid, meta) in &cat.element_meta {
        if !meta.mark.trim().is_empty() {
            elements_with_mark.insert(eid);
        }
    }
    let mut dup_mark_ids: Vec<u32> = Vec::new();
    for ids in mark_to_ids.values() {
        if ids.len() > 1 {
            dup_mark_ids.extend(ids.iter().copied());
        }
    }
    dup_mark_ids.sort_unstable();
    dup_mark_ids.dedup();

    let missing_mark_ids: Vec<u32> = w.elements.iter().filter(|e| e.placed && !elements_with_mark.contains(&e.id)).map(|e| e.id).collect();

    // Duplicate level elevations (within 1 mm)
    let mut elev_map: BTreeMap<i64, Vec<u32>> = BTreeMap::new();
    for lvl in &w.levels {
        let mm = (lvl.elevation_feet * 304.8).round() as i64;
        elev_map.entry(mm).or_default().push(lvl.id);
    }
    let mut dup_level_ids: Vec<u32> = Vec::new();
    for ids in elev_map.values() {
        if ids.len() > 1 {
            dup_level_ids.extend(ids.iter().copied());
        }
    }

    // Sheets missing number or title
    let bad_sheet_ids: Vec<u32> =
        w.sheets.iter().filter(|s| s.sheet_number.trim().is_empty() || s.sheet_name.trim().is_empty()).map(|s| s.id).collect();

    let make_finding = |check: &str, severity: &str, ids: &[u32], fix: &str| -> ModelAuditFindingDto {
        let example_ids: Vec<u32> = ids.iter().copied().take(MAX_AUDIT_EXAMPLE_IDS).collect();
        let more_count = ids.len().saturating_sub(example_ids.len());
        ModelAuditFindingDto {
            check: check.to_string(),
            severity: severity.to_string(),
            count: ids.len(),
            example_ids,
            more_count,
            suggested_fix: fix.to_string(),
        }
    };

    let mut findings = Vec::new();
    let mut penalty: u32 = 0;
    if !dup_mark_ids.is_empty() {
        penalty = penalty.saturating_add(20);
        findings.push(make_finding(
            "duplicate_marks",
            "error",
            &dup_mark_ids,
            "Renumber duplicate Mark values with POST /api/studio/parameters/bulk-edit (sequence_prefix).",
        ));
    }
    if !dup_level_ids.is_empty() {
        penalty = penalty.saturating_add(15);
        findings.push(make_finding(
            "duplicate_level_elevations",
            "error",
            &dup_level_ids,
            "Consolidate or offset levels sharing identical elevations.",
        ));
    }
    if !bad_sheet_ids.is_empty() {
        penalty = penalty.saturating_add(10);
        findings.push(make_finding(
            "sheets_missing_metadata",
            "error",
            &bad_sheet_ids,
            "Assign non-empty sheet_number and sheet_name to every sheet.",
        ));
    }
    if !unplaced_ids.is_empty() {
        penalty = penalty.saturating_add(10);
        findings.push(make_finding(
            "unplaced_elements",
            "warning",
            &unplaced_ids,
            "Review or purge unplaced elements before issuing construction documents.",
        ));
    }
    if !unplaced_view_ids.is_empty() {
        penalty = penalty.saturating_add(5);
        findings.push(make_finding(
            "unplaced_views",
            "info",
            &unplaced_view_ids,
            "Place active documentation views onto sheets or remove temporary working views.",
        ));
    }
    if !missing_mark_ids.is_empty() {
        penalty = penalty.saturating_add(5);
        findings.push(make_finding(
            "missing_mark_parameter",
            "info",
            &missing_mark_ids,
            "Populate Mark values across placed elements via POST /api/studio/parameters/bulk-edit.",
        ));
    }

    let health_score = 100u8.saturating_sub(penalty.min(100) as u8);
    let statistics = ModelStatisticsDto {
        total_elements: w.elements.len(),
        placed_elements: w.elements.len().saturating_sub(unplaced_ids.len()),
        unplaced_elements: unplaced_ids.len(),
        levels: w.levels.len(),
        grids: w.grids.len(),
        views: w.views.len(),
        unplaced_views: unplaced_view_ids.len(),
        sheets: w.sheets.len(),
        revisions: w.revisions.len(),
        revision_clouds: w.revision_clouds.len(),
        design_option_sets: w.design_option_sets.len(),
        design_options: w.design_options.len(),
        point_clouds: w.point_clouds.len(),
        fabrication_spools: w.fabrication_spools.len(),
        rvt_links: w.rvt_links.len(),
        by_category,
    };

    let mut md = format!(
        "### Revit Model Health Audit (Score: {health_score}/100)\n\n- Placed Elements: {} / {}\n- Levels: {}, Grids: {}, Views: {} ({} unplaced), Sheets: {}\n- Revisions: {} ({} clouds), Design Option Sets: {} ({} options)\n\n| Check | Severity | Count | Examples | Suggested Fix |\n| --- | --- | --- | --- | --- |\n",
        statistics.placed_elements,
        statistics.total_elements,
        statistics.levels,
        statistics.grids,
        statistics.views,
        statistics.unplaced_views,
        statistics.sheets,
        statistics.revisions,
        statistics.revision_clouds,
        statistics.design_option_sets,
        statistics.design_options
    );
    for f in &findings {
        let ex: Vec<String> = f.example_ids.iter().map(u32::to_string).collect();
        let ex_str = if f.more_count > 0 { format!("{} (+{} more)", ex.join(", "), f.more_count) } else { ex.join(", ") };
        md.push_str(&format!(
            "| {} | {} | {} | {} | {} |\n",
            escape_md_cell(&f.check),
            escape_md_cell(&f.severity),
            f.count,
            escape_md_cell(&ex_str),
            escape_md_cell(&f.suggested_fix)
        ));
    }

    Ok((ModelHealthAuditResponse { health_score, statistics, findings }, md))
}

/// Atomic all-or-nothing Bulk Parameter Edit per `.agents/skills/revit-parameter-bulk-edit/SKILL.md`.
pub(crate) fn bulk_edit_studio_parameters_inner(
    state: &StudioState,
    actor: &str,
    req: BulkParameterEditRequest,
) -> Result<BulkParameterEditResponse, (StatusCode, String)> {
    let param_name = validate_clean_str("parameter_name", &req.parameter_name, MAX_NAME_LEN)?;
    let group = parse_param_group(req.group.as_deref())?;

    if req.element_ids.is_none() && req.category.is_none() {
        return Err((StatusCode::BAD_REQUEST, "must provide element_ids or category".to_string()));
    }
    let category_filter = match req.category.as_deref() {
        Some(raw) => Some(parse_category_filter(raw)?),
        None => None,
    };

    enum ValueRule {
        Constant(String),
        Sequence { prefix: String, start: u32, step: u32, pad_width: usize },
    }
    let rule = match (req.value.as_deref(), req.sequence_prefix.as_deref()) {
        (Some(v), None) => ValueRule::Constant(validate_clean_str("value", v, MAX_PARAM_VALUE_LEN)?),
        (None, Some(prefix)) => {
            let p = validate_clean_str("sequence_prefix", prefix, 32)?;
            let start = req.start_index.unwrap_or(1);
            let step = req.step.unwrap_or(1);
            if step == 0 || step > 10_000 {
                return Err((StatusCode::BAD_REQUEST, "step must be between 1 and 10000".to_string()));
            }
            let pad = usize::from(req.pad_width.unwrap_or(0).min(8));
            ValueRule::Sequence { prefix: p, start, step, pad_width: pad }
        }
        (Some(_), Some(_)) => {
            return Err((StatusCode::BAD_REQUEST, "provide either value or sequence_prefix, not both".to_string()));
        }
        (None, None) => {
            return Err((StatusCode::BAD_REQUEST, "must provide either value or sequence_prefix".to_string()));
        }
    };

    if let Some(ref ids) = req.element_ids {
        if ids.is_empty() || ids.len() > MAX_BULK_EDIT_ELEMENTS {
            return Err((StatusCode::BAD_REQUEST, format!("element_ids count must be in 1..={MAX_BULK_EDIT_ELEMENTS}")));
        }
        let mut seen = BTreeSet::new();
        for &id in ids {
            if !seen.insert(id) {
                return Err((StatusCode::BAD_REQUEST, format!("duplicate element_id {id}")));
            }
        }
    }

    // Resolve target worksets under a short read lock BEFORE checking workset leases so we
    // never acquire `state.workshare` while holding `state.writer.write()` / `state.history.write()`.
    let level_filter = req.level_id;
    let resolve_targets = |w: &revcraft_rvt_writer::RvtWriter| -> Result<Vec<(u32, CategoryId)>, (StatusCode, String)> {
        if let Some(lid) = level_filter
            && !w.levels.iter().any(|l| l.id == lid)
        {
            return Err((StatusCode::BAD_REQUEST, format!("level_id {lid} does not exist")));
        }
        if let Some(ref ids) = req.element_ids {
            let mut out = Vec::with_capacity(ids.len());
            for &id in ids {
                let el = w
                    .elements
                    .iter()
                    .find(|e| e.id == id)
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, format!("element_id {id} does not exist")))?;
                if let Some(cf) = category_filter
                    && el.category != cf
                {
                    return Err((StatusCode::BAD_REQUEST, format!("element_id {id} has category {:?}, expected {:?}", el.category, cf)));
                }
                if let Some(lid) = level_filter
                    && !el.refs.contains(&u64::from(lid))
                {
                    return Err((StatusCode::BAD_REQUEST, format!("element_id {id} is not associated with level_id {lid}")));
                }
                out.push((el.id, el.category));
            }
            Ok(out)
        } else {
            let cf = category_filter.unwrap();
            let mut out: Vec<(u32, CategoryId)> = w
                .elements
                .iter()
                .filter(|e| e.placed && e.category == cf && level_filter.is_none_or(|lid| e.refs.contains(&u64::from(lid))))
                .map(|e| (e.id, e.category))
                .collect();
            out.sort_by_key(|(id, _)| *id);
            if out.is_empty() {
                return Err((StatusCode::NOT_FOUND, format!("no placed elements found in category {:?}", cf)));
            }
            if out.len() > MAX_BULK_EDIT_ELEMENTS {
                return Err((
                    StatusCode::BAD_REQUEST,
                    format!("category {:?} matches {} elements (cap {MAX_BULK_EDIT_ELEMENTS}); narrow with element_ids", cf, out.len()),
                ));
            }
            Ok(out)
        }
    };

    let checked_ws: BTreeSet<&'static str> = {
        let w_read = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
        let preview_targets = resolve_targets(&w_read)?;
        preview_targets.iter().map(|&(_, cat)| workset_for_category(cat)).collect()
    };

    // Check discipline worksets for EVERY affected element OUTSIDE write locks (no AB-BA inversion)
    if !req.dry_run {
        for ws in &checked_ws {
            ensure_workset_not_locked_by_other(state, actor, ws)?;
        }
    }

    let mut w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;

    let targets = resolve_targets(&w)?;
    if !req.dry_run {
        let actual_ws: BTreeSet<&'static str> = targets.iter().map(|&(_, cat)| workset_for_category(cat)).collect();
        if !actual_ws.is_subset(&checked_ws) {
            return Err((StatusCode::CONFLICT, "target element worksets changed concurrently before bulk edit; please retry".to_string()));
        }
    }

    // Enforce Mark uniqueness rule per revit-parameter-bulk-edit skill Step 4
    let is_mark = param_name.eq_ignore_ascii_case("Mark");
    if is_mark && matches!(rule, ValueRule::Constant(_)) && targets.len() > 1 {
        return Err((
            StatusCode::CONFLICT,
            "cannot assign identical constant Mark value to multiple elements; use sequence_prefix".to_string(),
        ));
    }

    let mut planned: Vec<BulkParamUndoItem> = Vec::new();
    let mut changes: Vec<BulkParameterChangeDto> = Vec::with_capacity(targets.len());
    let mut applied = 0usize;
    let mut skipped = 0usize;
    let target_id_set: BTreeSet<u32> = targets.iter().map(|(id, _)| *id).collect();
    let mut proposed_marks: BTreeSet<String> = BTreeSet::new();

    for (idx, &(eid, cat)) in targets.iter().enumerate() {
        let new_val = match &rule {
            ValueRule::Constant(v) => v.clone(),
            ValueRule::Sequence { prefix, start, step, pad_width } => {
                let idx_u32 = u32::try_from(idx).map_err(|_| (StatusCode::BAD_REQUEST, "sequence index overflow".to_string()))?;
                let offset = idx_u32.checked_mul(*step).ok_or_else(|| (StatusCode::BAD_REQUEST, "sequence step overflow".to_string()))?;
                let n = start.checked_add(offset).ok_or_else(|| (StatusCode::BAD_REQUEST, "sequence index overflow".to_string()))?;
                if *pad_width > 0 { format!("{prefix}{n:0pad_width$}") } else { format!("{prefix}{n}") }
            }
        };
        if new_val.len() > MAX_PARAM_VALUE_LEN {
            return Err((StatusCode::BAD_REQUEST, format!("computed parameter value exceeds {MAX_PARAM_VALUE_LEN} chars")));
        }

        if is_mark {
            if !proposed_marks.insert(new_val.to_ascii_lowercase()) {
                return Err((StatusCode::CONFLICT, format!("duplicate Mark '{new_val}' in bulk batch")));
            }
            let collides_external = w.parameters.iter().any(|p| {
                !target_id_set.contains(&p.element_id)
                    && p.name.eq_ignore_ascii_case("Mark")
                    && format_param_value(&p.value).eq_ignore_ascii_case(&new_val)
            });
            if collides_external {
                return Err((StatusCode::CONFLICT, format!("Mark '{new_val}' is already used by another element")));
            }
        }

        let prev = w.parameters.iter().find(|p| p.element_id == eid && p.name.eq_ignore_ascii_case(&param_name)).cloned();
        let old_str = prev.as_ref().map(|p| format_param_value(&p.value));
        if old_str.as_deref() == Some(new_val.as_str()) {
            skipped += 1;
            changes.push(BulkParameterChangeDto {
                element_id: eid,
                category: format!("{cat:?}"),
                old_value: old_str,
                new_value: new_val,
                status: "skipped".to_string(),
            });
            continue;
        }

        let next_entry = ParameterEntry {
            element_id: eid,
            name: param_name.clone(),
            group,
            value: ParameterValue::Text(new_val.clone()),
            is_shared: false,
            shared_guid: None,
        };
        next_entry.validate().map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid parameter entry: {e}")))?;

        applied += 1;
        changes.push(BulkParameterChangeDto {
            element_id: eid,
            category: format!("{cat:?}"),
            old_value: old_str,
            new_value: new_val,
            status: if req.dry_run { "preview" } else { "applied" }.to_string(),
        });
        planned.push(BulkParamUndoItem {
            element_id: eid,
            parameter_name: param_name.clone(),
            workset: workset_for_category(cat),
            previous: prev,
            next: next_entry,
        });
    }

    if !req.dry_run && !planned.is_empty() {
        for item in &planned {
            if let Some(slot) =
                w.parameters.iter_mut().find(|p| p.element_id == item.element_id && p.name.eq_ignore_ascii_case(&item.parameter_name))
            {
                *slot = item.next.clone();
            } else {
                w.add_parameter(item.next.clone());
            }
        }
        hist.push_undo(StudioCommand::BulkParameterEdited { items: planned });
    }

    Ok(BulkParameterEditResponse {
        dry_run: req.dry_run,
        parameter_name: param_name,
        total_targeted: targets.len(),
        applied,
        skipped,
        changes,
    })
}

// =========================================================================
// Axum HTTP Route Handlers
// =========================================================================

pub(crate) async fn create_studio_design_option(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateDesignOptionRequest>,
) -> Response {
    let actor = match require_studio_role(&state, &headers, Role::Editor) {
        Ok(a) => a,
        Err((st, msg)) => return (st, msg).into_response(),
    };
    match create_studio_design_option_inner(&state, &actor.user, req) {
        Ok(resp) => (StatusCode::CREATED, Json(resp)).into_response(),
        Err((st, msg)) => (st, msg).into_response(),
    }
}

pub(crate) async fn get_studio_design_options(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Query(q): Query<DesignOptionsQuery>,
) -> Response {
    if let Err((st, msg)) = require_studio_role(&state, &headers, Role::Viewer) {
        return (st, msg).into_response();
    }
    let fmt = q.format.clone().unwrap_or_else(|| "json".to_string()).trim().to_ascii_lowercase();
    match get_studio_design_options_inner(&state, q) {
        Ok((resp, md)) => match fmt.as_str() {
            "json" | "" => (StatusCode::OK, Json(resp)).into_response(),
            "md" | "markdown" => (StatusCode::OK, [(header::CONTENT_TYPE, "text/markdown; charset=utf-8")], md).into_response(),
            other => (StatusCode::BAD_REQUEST, format!("unsupported format '{other}' (use json or md)")).into_response(),
        },
        Err((st, msg)) => (st, msg).into_response(),
    }
}

pub(crate) async fn create_studio_revision(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateRevisionRequest>,
) -> Response {
    let actor = match require_studio_role(&state, &headers, Role::Editor) {
        Ok(a) => a,
        Err((st, msg)) => return (st, msg).into_response(),
    };
    match create_studio_revision_inner(&state, &actor.user, req) {
        Ok(resp) => (StatusCode::CREATED, Json(resp)).into_response(),
        Err((st, msg)) => (st, msg).into_response(),
    }
}

pub(crate) async fn get_studio_revision_schedule(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Query(q): Query<RevisionScheduleQuery>,
) -> Response {
    if let Err((st, msg)) = require_studio_role(&state, &headers, Role::Viewer) {
        return (st, msg).into_response();
    }
    let fmt = q.format.clone().unwrap_or_else(|| "json".to_string()).trim().to_ascii_lowercase();
    match get_studio_revision_schedule_inner(&state, q) {
        Ok((resp, csv, md)) => match fmt.as_str() {
            "json" | "" => (StatusCode::OK, Json(resp)).into_response(),
            "csv" => (StatusCode::OK, [(header::CONTENT_TYPE, "text/csv; charset=utf-8")], csv).into_response(),
            "md" | "markdown" => (StatusCode::OK, [(header::CONTENT_TYPE, "text/markdown; charset=utf-8")], md).into_response(),
            other => (StatusCode::BAD_REQUEST, format!("unsupported format '{other}' (use json, csv, or md)")).into_response(),
        },
        Err((st, msg)) => (st, msg).into_response(),
    }
}

pub(crate) async fn get_studio_model_health_audit(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Query(q): Query<ModelHealthQuery>,
) -> Response {
    if let Err((st, msg)) = require_studio_role(&state, &headers, Role::Viewer) {
        return (st, msg).into_response();
    }
    let fmt = q.format.clone().unwrap_or_else(|| "json".to_string()).trim().to_ascii_lowercase();
    match get_studio_model_health_audit_inner(&state) {
        Ok((resp, md)) => match fmt.as_str() {
            "json" | "" => (StatusCode::OK, Json(resp)).into_response(),
            "md" | "markdown" => (StatusCode::OK, [(header::CONTENT_TYPE, "text/markdown; charset=utf-8")], md).into_response(),
            other => (StatusCode::BAD_REQUEST, format!("unsupported format '{other}' (use json or md)")).into_response(),
        },
        Err((st, msg)) => (st, msg).into_response(),
    }
}

pub(crate) async fn bulk_edit_studio_parameters(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<BulkParameterEditRequest>,
) -> Response {
    let actor = match require_studio_role(&state, &headers, Role::Editor) {
        Ok(a) => a,
        Err((st, msg)) => return (st, msg).into_response(),
    };
    match bulk_edit_studio_parameters_inner(&state, &actor.user, req) {
        Ok(resp) => (StatusCode::OK, Json(resp)).into_response(),
        Err((st, msg)) => (st, msg).into_response(),
    }
}
