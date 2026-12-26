//! Phase 30 — Revit Scope Boxes & 3D Datum Cropping, Shared Parameters & Project Information,
//! Linked Models (`RevitLink`) & Copy/Monitor Coordination, and IBC 2024 / ADA 2010 Building
//! Code Compliance + SARIF Audit.
//!
//! All mutating handlers enforce RBAC (`Editor+`), pre-lock discipline workset leases
//! (`"Architecture"`) strictly before acquiring `writer`/`history`/`catalog` locks,
//! canonical `writer -> history -> catalog` lock ordering, finite bounds, 1-step atomic
//! Undo/Redo, and WS broadcast.

use std::collections::BTreeSet;

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use revcraft_cloud_workshare::Role;
use revcraft_engineering::bim::analysis::{CodeComplianceReport, check_building_code, code_report_to_sarif};
use revcraft_engineering::rvt_writer_to_bim_model;
use revcraft_rvt_writer::RvtWriter;
use serde::{Deserialize, Serialize};

use crate::phase5::StudioCatalog;
use crate::{MAX_COORD_M, MAX_YAW_DEG, StudioCommand, StudioState, ensure_workset_not_locked_by_other, ft_to_m, require_studio_role};

const MAX_SCOPE_BOXES: usize = 512;
const MAX_ASSIGNED_IDS: usize = 256;
const MAX_SCOPE_BOX_SPAN_M: f64 = 2000.0;
const MAX_SHARED_PARAM_DEFS: usize = 1024;
const MAX_SHARED_PARAM_VALUES: usize = 32768;
const MAX_PARAM_CATEGORIES: usize = 32;
const MAX_LINKED_MODELS: usize = 256;
const MAX_MONITORED_LEVELS: usize = 128;
const COPY_MONITOR_DRIFT_TOL_M: f64 = 0.005;

fn check_clean_label(field: &str, raw: &str, max_len: usize) -> Result<String, (StatusCode, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > max_len || trimmed.chars().any(char::is_control) {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must be 1..={max_len} printable characters")));
    }
    Ok(trimmed.to_string())
}

fn check_optional_printable(field: &str, raw: &str, max_len: usize) -> Result<String, (StatusCode, String)> {
    let trimmed = raw.trim();
    if trimmed.len() > max_len || trimmed.chars().any(char::is_control) {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must be <= {max_len} printable characters")));
    }
    Ok(trimmed.to_string())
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

fn validate_uuid(field: &str, raw: &str) -> Result<String, (StatusCode, String)> {
    let trimmed = raw.trim().to_ascii_lowercase();
    let bytes = trimmed.as_bytes();
    if bytes.len() != 36
        || bytes[8] != b'-'
        || bytes[13] != b'-'
        || bytes[18] != b'-'
        || bytes[23] != b'-'
        || bytes.iter().enumerate().any(|(i, b)| !matches!(i, 8 | 13 | 18 | 23) && !b.is_ascii_hexdigit())
    {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must be a valid 36-character RFC-4122 UUID")));
    }
    Ok(trimmed)
}

fn synthesize_deterministic_uuid(id: u32, name: &str) -> String {
    let mut h1: u64 = 0xcbf2_9ce4_8422_2325;
    let mut h2: u64 = 0x8422_2325_cbf2_9ce4;
    for b in id.to_le_bytes().into_iter().chain(name.as_bytes().iter().copied()) {
        h1 ^= u64::from(b);
        h1 = h1.wrapping_mul(0x0100_0000_01b3);
        h2 = h2.wrapping_mul(0x0100_0000_01b3) ^ u64::from(b);
    }
    let b = [
        (h1 >> 56) as u8,
        (h1 >> 48) as u8,
        (h1 >> 40) as u8,
        (h1 >> 32) as u8,
        (h1 >> 24) as u8,
        (h1 >> 16) as u8,
        (((h1 >> 8) as u8) & 0x0f) | 0x40,
        h1 as u8,
        (((h2 >> 56) as u8) & 0x3f) | 0x80,
        (h2 >> 48) as u8,
        (h2 >> 40) as u8,
        (h2 >> 32) as u8,
        (h2 >> 24) as u8,
        (h2 >> 16) as u8,
        (h2 >> 8) as u8,
        h2 as u8,
    ];
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7], b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]
    )
}

fn validate_safe_link_path(raw: &str, expected_ext: &str) -> Result<String, (StatusCode, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 256 || trimmed.chars().any(char::is_control) {
        return Err((StatusCode::BAD_REQUEST, "source_path must be 1..=256 printable characters".to_string()));
    }
    if trimmed.starts_with('/') || trimmed.contains('\\') || trimmed.contains(':') {
        return Err((
            StatusCode::BAD_REQUEST,
            "source_path must be a safe relative POSIX path without leading '/', backslashes, or drive letters".to_string(),
        ));
    }
    for seg in trimmed.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err((StatusCode::BAD_REQUEST, "source_path must not contain empty, '.', or '..' segments".to_string()));
        }
    }
    let suffix = format!(".{expected_ext}");
    if !trimmed.to_ascii_lowercase().ends_with(&suffix) {
        return Err((StatusCode::BAD_REQUEST, format!("source_path must end with '{suffix}' to match format '{expected_ext}'")));
    }
    Ok(trimmed.to_string())
}

// =========================================================================
// 1. Scope Boxes & 3D Datum Cropping
// =========================================================================

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ScopeBoxSpec {
    pub id: u32,
    pub name: String,
    pub min_m: [f64; 3],
    pub max_m: [f64; 3],
    pub yaw_deg: f64,
    pub assigned_view_ids: Vec<u32>,
    pub assigned_datum_ids: Vec<u32>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateScopeBoxRequest {
    pub name: String,
    pub min_m: [f64; 3],
    pub max_m: [f64; 3],
    #[serde(default)]
    pub yaw_deg: f64,
    #[serde(default)]
    pub assigned_view_ids: Vec<u32>,
    #[serde(default)]
    pub assigned_datum_ids: Vec<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScopeBoxEvaluation {
    pub id: u32,
    pub name: String,
    pub min_m: [f64; 3],
    pub max_m: [f64; 3],
    pub yaw_deg: f64,
    pub volume_m3: f64,
    pub footprint_area_m2: f64,
    pub assigned_view_ids: Vec<u32>,
    pub assigned_datum_ids: Vec<u32>,
    pub contained_element_ids: Vec<u32>,
    pub contained_element_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioScopeBoxSummary {
    pub scope_boxes: Vec<ScopeBoxEvaluation>,
    pub total_scope_boxes: usize,
    pub total_assigned_views: usize,
    pub total_assigned_datums: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioScopeBoxMutationResponse {
    pub created_id: u32,
    pub summary: StudioScopeBoxSummary,
    pub undo_depth: usize,
}

fn build_scope_box_summary(w: &RvtWriter, cat: &StudioCatalog) -> StudioScopeBoxSummary {
    let mut evaluations = Vec::with_capacity(cat.scope_boxes.len());
    let mut total_assigned_views = 0usize;
    let mut total_assigned_datums = 0usize;

    for sb in cat.scope_boxes.values() {
        let dx = sb.max_m[0] - sb.min_m[0];
        let dy = sb.max_m[1] - sb.min_m[1];
        let dz = sb.max_m[2] - sb.min_m[2];
        let cx = 0.5 * (sb.min_m[0] + sb.max_m[0]);
        let cy = 0.5 * (sb.min_m[1] + sb.max_m[1]);
        let hx = 0.5 * dx;
        let hy = 0.5 * dy;
        let yaw_rad = sb.yaw_deg.to_radians();
        let (sin_y, cos_y) = yaw_rad.sin_cos();
        // Local OBB axes in XY: u = (cos_y, sin_y), v = (-sin_y, cos_y)
        let u = (cos_y, sin_y);
        let v = (-sin_y, cos_y);
        let axes = [(1.0_f64, 0.0_f64), (0.0_f64, 1.0_f64), u, v];

        let mut contained = Vec::new();
        for el in &w.elements {
            let ex_min = ft_to_m(el.bbox.min[0]);
            let ex_max = ft_to_m(el.bbox.max[0]);
            let ey_min = ft_to_m(el.bbox.min[1]);
            let ey_max = ft_to_m(el.bbox.max[1]);
            let ez_min = ft_to_m(el.bbox.min[2]);
            let ez_max = ft_to_m(el.bbox.max[2]);
            if ez_max < sb.min_m[2] - 1e-6 || ez_min > sb.max_m[2] + 1e-6 {
                continue;
            }
            let ex_c = 0.5 * (ex_min + ex_max);
            let ey_c = 0.5 * (ey_min + ey_max);
            let ehx = 0.5 * (ex_max - ex_min).abs();
            let ehy = 0.5 * (ey_max - ey_min).abs();
            let rel_x = ex_c - cx;
            let rel_y = ey_c - cy;

            let overlaps_xy = axes.iter().all(|&(ax, ay)| {
                let dist = (rel_x * ax + rel_y * ay).abs();
                let r_el = ehx * ax.abs() + ehy * ay.abs();
                let r_sb = hx * (u.0 * ax + u.1 * ay).abs() + hy * (v.0 * ax + v.1 * ay).abs();
                dist <= r_el + r_sb + 1e-6
            });
            if overlaps_xy {
                contained.push(el.id);
            }
        }
        total_assigned_views += sb.assigned_view_ids.len();
        total_assigned_datums += sb.assigned_datum_ids.len();

        evaluations.push(ScopeBoxEvaluation {
            id: sb.id,
            name: sb.name.clone(),
            min_m: sb.min_m,
            max_m: sb.max_m,
            yaw_deg: sb.yaw_deg,
            volume_m3: dx * dy * dz,
            footprint_area_m2: dx * dy,
            assigned_view_ids: sb.assigned_view_ids.clone(),
            assigned_datum_ids: sb.assigned_datum_ids.clone(),
            contained_element_count: contained.len(),
            contained_element_ids: contained,
        });
    }

    StudioScopeBoxSummary { total_scope_boxes: evaluations.len(), scope_boxes: evaluations, total_assigned_views, total_assigned_datums }
}

pub(crate) fn get_studio_scope_boxes_inner(state: &StudioState) -> Result<StudioScopeBoxSummary, (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    Ok(build_scope_box_summary(&w, &cat))
}

pub(crate) fn create_studio_scope_box_inner(
    state: &StudioState,
    actor: &str,
    req: CreateScopeBoxRequest,
) -> Result<StudioScopeBoxMutationResponse, (StatusCode, String)> {
    let name = check_clean_label("name", &req.name, 128)?;
    check_xyz_bound("min_m", req.min_m)?;
    check_xyz_bound("max_m", req.max_m)?;
    for i in 0..3 {
        let span = req.max_m[i] - req.min_m[i];
        if span <= 1e-4 || span > MAX_SCOPE_BOX_SPAN_M {
            return Err((StatusCode::BAD_REQUEST, format!("scope box axis {i} span must be in (0.0001, {MAX_SCOPE_BOX_SPAN_M}] m")));
        }
    }
    if !req.yaw_deg.is_finite() || req.yaw_deg.abs() > MAX_YAW_DEG {
        return Err((StatusCode::BAD_REQUEST, format!("yaw_deg must be finite within +/-{MAX_YAW_DEG}")));
    }
    if req.assigned_view_ids.len() > MAX_ASSIGNED_IDS || req.assigned_datum_ids.len() > MAX_ASSIGNED_IDS {
        return Err((StatusCode::BAD_REQUEST, format!("assigned view/datum IDs capped at {MAX_ASSIGNED_IDS}")));
    }

    ensure_workset_not_locked_by_other(state, actor, "Architecture")?;

    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut history = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    if cat.scope_boxes.len() >= MAX_SCOPE_BOXES {
        return Err((StatusCode::BAD_REQUEST, format!("scope box limit ({MAX_SCOPE_BOXES}) reached")));
    }
    if cat.scope_boxes.values().any(|s| s.name.eq_ignore_ascii_case(&name)) {
        return Err((StatusCode::CONFLICT, format!("scope box '{name}' already exists")));
    }

    let valid_views: BTreeSet<u32> = w.views.iter().map(|v| v.id).collect();
    let valid_datums: BTreeSet<u32> = w.levels.iter().map(|l| l.id).chain(w.grids.iter().map(|g| g.id)).collect();

    let mut assigned_view_ids = Vec::new();
    let mut seen_v = BTreeSet::new();
    for vid in req.assigned_view_ids {
        if !valid_views.contains(&vid) {
            return Err((StatusCode::BAD_REQUEST, format!("assigned view_id {vid} does not exist")));
        }
        if seen_v.insert(vid) {
            assigned_view_ids.push(vid);
        }
    }

    let mut assigned_datum_ids = Vec::new();
    let mut seen_d = BTreeSet::new();
    for did in req.assigned_datum_ids {
        if !valid_datums.contains(&did) {
            return Err((StatusCode::BAD_REQUEST, format!("assigned datum_id {did} does not exist in levels or grids")));
        }
        if seen_d.insert(did) {
            assigned_datum_ids.push(did);
        }
    }

    let id = cat.scope_boxes.keys().copied().max().unwrap_or(900_000).saturating_add(1);
    let spec = ScopeBoxSpec {
        id,
        name: name.clone(),
        min_m: req.min_m,
        max_m: req.max_m,
        yaw_deg: req.yaw_deg,
        assigned_view_ids,
        assigned_datum_ids,
    };

    cat.scope_boxes.insert(id, spec.clone());
    history.push_undo(StudioCommand::ScopeBoxCreated { spec });
    let undo_depth = history.undo_stack.len();
    let summary = build_scope_box_summary(&w, &cat);
    drop(cat);
    drop(history);
    drop(w);

    state.emit_studio_event("scope_box_created", actor, Some(id), Some(format!("Created scope box '{name}'")));
    Ok(StudioScopeBoxMutationResponse { created_id: id, summary, undo_depth })
}

pub(crate) async fn get_studio_scope_boxes(State(state): State<StudioState>, headers: HeaderMap) -> Response {
    if let Err((st, msg)) = require_studio_role(&state, &headers, Role::Viewer) {
        return (st, msg).into_response();
    }
    match get_studio_scope_boxes_inner(&state) {
        Ok(summary) => (StatusCode::OK, Json(summary)).into_response(),
        Err((st, msg)) => (st, msg).into_response(),
    }
}

pub(crate) async fn create_studio_scope_box(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateScopeBoxRequest>,
) -> Response {
    let principal = match require_studio_role(&state, &headers, Role::Editor) {
        Ok(p) => p,
        Err((st, msg)) => return (st, msg).into_response(),
    };
    match create_studio_scope_box_inner(&state, &principal.user, req) {
        Ok(resp) => (StatusCode::CREATED, Json(resp)).into_response(),
        Err((st, msg)) => (st, msg).into_response(),
    }
}

// =========================================================================
// 2. Shared Parameters & Project Information
// =========================================================================

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SharedParameterDef {
    pub id: u32,
    pub guid: String,
    pub name: String,
    pub group_name: String,
    pub data_type: String,
    pub binding: String,
    pub categories: Vec<String>,
    pub user_modifiable: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SharedParameterValueEntry {
    pub parameter_id: u32,
    pub element_id: u32,
    pub value: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ProjectInfoSpec {
    pub organization_name: String,
    pub building_name: String,
    pub project_number: String,
    pub client_name: String,
    pub project_status: String,
    pub issue_date: String,
    pub project_address: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateSharedParameterRequest {
    pub kind: String,
    // definition fields
    pub name: Option<String>,
    pub group_name: Option<String>,
    pub data_type: Option<String>,
    pub binding: Option<String>,
    pub categories: Option<Vec<String>>,
    pub guid: Option<String>,
    pub user_modifiable: Option<bool>,
    // value fields
    pub parameter_id: Option<u32>,
    pub element_id: Option<u32>,
    pub value: Option<String>,
    // project_info fields
    pub organization_name: Option<String>,
    pub building_name: Option<String>,
    pub project_number: Option<String>,
    pub client_name: Option<String>,
    pub project_status: Option<String>,
    pub issue_date: Option<String>,
    pub project_address: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioSharedParametersSummary {
    pub definitions: Vec<SharedParameterDef>,
    pub values: Vec<SharedParameterValueEntry>,
    pub project_info: ProjectInfoSpec,
    pub definition_count: usize,
    pub value_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioSharedParametersMutationResponse {
    pub kind: String,
    pub created_id: u32,
    pub summary: StudioSharedParametersSummary,
    pub undo_depth: usize,
}

fn normalize_param_data_type(raw: &str) -> Result<String, (StatusCode, String)> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "text" => Ok("text".to_string()),
        "length" => Ok("length".to_string()),
        "area" => Ok("area".to_string()),
        "volume" => Ok("volume".to_string()),
        "number" => Ok("number".to_string()),
        "integer" => Ok("integer".to_string()),
        "yes_no" | "yesno" | "boolean" => Ok("yes_no".to_string()),
        other => Err((
            StatusCode::BAD_REQUEST,
            format!("unsupported data_type '{other}'; expected text|length|area|volume|number|integer|yes_no"),
        )),
    }
}

fn validate_param_value(data_type: &str, raw: &str) -> Result<String, (StatusCode, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 512 || trimmed.chars().any(char::is_control) {
        return Err((StatusCode::BAD_REQUEST, "value must be 1..=512 printable characters".to_string()));
    }
    match data_type {
        "text" => Ok(trimmed.to_string()),
        "length" | "area" | "volume" | "number" => {
            let v: f64 = trimmed
                .parse()
                .map_err(|_| (StatusCode::BAD_REQUEST, format!("value '{trimmed}' is not a valid finite number for {data_type}")))?;
            if !v.is_finite() {
                return Err((StatusCode::BAD_REQUEST, format!("value must be finite for {data_type}")));
            }
            Ok(trimmed.to_string())
        }
        "integer" => {
            let _: i64 = trimmed.parse().map_err(|_| (StatusCode::BAD_REQUEST, format!("value '{trimmed}' is not a valid integer")))?;
            Ok(trimmed.to_string())
        }
        "yes_no" => match trimmed.to_ascii_lowercase().as_str() {
            "true" | "yes" | "1" => Ok("true".to_string()),
            "false" | "no" | "0" => Ok("false".to_string()),
            _ => Err((StatusCode::BAD_REQUEST, format!("value '{trimmed}' must be true|false|yes|no|1|0 for yes_no"))),
        },
        _ => Ok(trimmed.to_string()),
    }
}

fn build_shared_parameters_summary(cat: &StudioCatalog) -> StudioSharedParametersSummary {
    let definitions: Vec<SharedParameterDef> = cat.shared_parameter_defs.values().cloned().collect();
    let values: Vec<SharedParameterValueEntry> = cat
        .shared_parameter_values
        .iter()
        .map(|(&(parameter_id, element_id), value)| SharedParameterValueEntry { parameter_id, element_id, value: value.clone() })
        .collect();
    StudioSharedParametersSummary {
        definition_count: definitions.len(),
        value_count: values.len(),
        definitions,
        values,
        project_info: cat.project_info.clone(),
    }
}

pub(crate) fn get_studio_shared_parameters_inner(state: &StudioState) -> Result<StudioSharedParametersSummary, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    Ok(build_shared_parameters_summary(&cat))
}

pub(crate) fn create_studio_shared_parameter_inner(
    state: &StudioState,
    actor: &str,
    req: CreateSharedParameterRequest,
) -> Result<StudioSharedParametersMutationResponse, (StatusCode, String)> {
    let kind = req.kind.trim().to_ascii_lowercase();
    if !matches!(kind.as_str(), "definition" | "value" | "project_info") {
        return Err((StatusCode::BAD_REQUEST, "kind must be 'definition', 'value', or 'project_info'".to_string()));
    }

    ensure_workset_not_locked_by_other(state, actor, "Architecture")?;

    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut history = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let (created_id, detail) = match kind.as_str() {
        "definition" => {
            if cat.shared_parameter_defs.len() >= MAX_SHARED_PARAM_DEFS {
                return Err((StatusCode::BAD_REQUEST, format!("shared parameter definition limit ({MAX_SHARED_PARAM_DEFS}) reached")));
            }
            let name = check_clean_label("name", req.name.as_deref().unwrap_or(""), 128)?;
            if cat.shared_parameter_defs.values().any(|d| d.name.eq_ignore_ascii_case(&name)) {
                return Err((StatusCode::CONFLICT, format!("shared parameter '{name}' already exists")));
            }
            let group_name = check_clean_label("group_name", req.group_name.as_deref().unwrap_or("General"), 128)?;
            let data_type = normalize_param_data_type(req.data_type.as_deref().unwrap_or("text"))?;
            let binding = match req.binding.as_deref().unwrap_or("instance").trim().to_ascii_lowercase().as_str() {
                "instance" => "instance".to_string(),
                "type" => "type".to_string(),
                other => return Err((StatusCode::BAD_REQUEST, format!("binding must be 'instance' or 'type', got '{other}'"))),
            };
            let raw_cats = req.categories.unwrap_or_default();
            if raw_cats.is_empty() || raw_cats.len() > MAX_PARAM_CATEGORIES {
                return Err((StatusCode::BAD_REQUEST, format!("categories must contain 1..={MAX_PARAM_CATEGORIES} category names")));
            }
            let mut categories = Vec::new();
            let mut seen = BTreeSet::new();
            for c in raw_cats {
                let clean = check_clean_label("category", &c, 64)?;
                if seen.insert(clean.to_ascii_lowercase()) {
                    categories.push(clean);
                }
            }
            let id = cat.shared_parameter_defs.keys().copied().max().unwrap_or(910_000).saturating_add(1);
            let guid = match req.guid.as_deref() {
                Some(g) if !g.trim().is_empty() => validate_uuid("guid", g)?,
                _ => synthesize_deterministic_uuid(id, &name),
            };
            if cat.shared_parameter_defs.values().any(|d| d.guid == guid) {
                return Err((StatusCode::CONFLICT, format!("shared parameter GUID '{guid}' already exists")));
            }
            let def = SharedParameterDef {
                id,
                guid,
                name: name.clone(),
                group_name,
                data_type,
                binding,
                categories,
                user_modifiable: req.user_modifiable.unwrap_or(true),
            };
            cat.shared_parameter_defs.insert(id, def.clone());
            history.push_undo(StudioCommand::SharedParameterDefCreated { def });
            (id, format!("Created shared parameter '{name}'"))
        }
        "value" => {
            let parameter_id =
                req.parameter_id.ok_or_else(|| (StatusCode::BAD_REQUEST, "parameter_id is required for kind='value'".to_string()))?;
            let element_id =
                req.element_id.ok_or_else(|| (StatusCode::BAD_REQUEST, "element_id is required for kind='value'".to_string()))?;
            let raw_val =
                req.value.as_deref().ok_or_else(|| (StatusCode::BAD_REQUEST, "value is required for kind='value'".to_string()))?;
            let def = cat
                .shared_parameter_defs
                .get(&parameter_id)
                .ok_or_else(|| (StatusCode::BAD_REQUEST, format!("shared parameter_id {parameter_id} does not exist")))?;
            let target_category = match def.binding.as_str() {
                "instance" => {
                    let el = w.elements.iter().find(|e| e.id == element_id).ok_or_else(|| {
                        (
                            StatusCode::BAD_REQUEST,
                            format!(
                                "instance-bound shared parameter '{}' requires an existing element_id (not found: {element_id})",
                                def.name
                            ),
                        )
                    })?;
                    format!("{:?}", el.category)
                }
                "type" => {
                    let fam = cat.families.get(&element_id).ok_or_else(|| {
                        (
                            StatusCode::BAD_REQUEST,
                            format!(
                                "type-bound shared parameter '{}' requires an existing family type id (not found: {element_id})",
                                def.name
                            ),
                        )
                    })?;
                    fam.category.clone()
                }
                other => {
                    return Err((StatusCode::BAD_REQUEST, format!("unsupported shared parameter binding '{other}'")));
                }
            };
            if !def.categories.iter().any(|c| c.eq_ignore_ascii_case(&target_category)) {
                return Err((
                    StatusCode::BAD_REQUEST,
                    format!(
                        "target #{element_id} category '{target_category}' is not bound to shared parameter '{}' (bound categories: {:?})",
                        def.name, def.categories
                    ),
                ));
            }
            let key = (parameter_id, element_id);
            if !cat.shared_parameter_values.contains_key(&key) && cat.shared_parameter_values.len() >= MAX_SHARED_PARAM_VALUES {
                return Err((StatusCode::BAD_REQUEST, format!("shared parameter value limit ({MAX_SHARED_PARAM_VALUES}) reached")));
            }
            let validated = validate_param_value(&def.data_type, raw_val)?;
            let previous = cat.shared_parameter_values.insert(key, validated.clone());
            history.push_undo(StudioCommand::SharedParameterValueSet { parameter_id, element_id, previous, new_value: validated });
            (element_id, format!("Set shared parameter #{parameter_id} on element #{element_id}"))
        }
        "project_info" => {
            let any_set = req.organization_name.is_some()
                || req.building_name.is_some()
                || req.project_number.is_some()
                || req.client_name.is_some()
                || req.project_status.is_some()
                || req.issue_date.is_some()
                || req.project_address.is_some();
            if !any_set {
                return Err((StatusCode::BAD_REQUEST, "at least one project_info field must be provided".to_string()));
            }
            let before = cat.project_info.clone();
            let mut after = before.clone();
            if let Some(v) = req.organization_name.as_deref() {
                after.organization_name = check_optional_printable("organization_name", v, 128)?;
            }
            if let Some(v) = req.building_name.as_deref() {
                after.building_name = check_optional_printable("building_name", v, 128)?;
            }
            if let Some(v) = req.project_number.as_deref() {
                after.project_number = check_optional_printable("project_number", v, 64)?;
            }
            if let Some(v) = req.client_name.as_deref() {
                after.client_name = check_optional_printable("client_name", v, 128)?;
            }
            if let Some(v) = req.project_status.as_deref() {
                after.project_status = check_optional_printable("project_status", v, 64)?;
            }
            if let Some(v) = req.issue_date.as_deref() {
                after.issue_date = check_optional_printable("issue_date", v, 64)?;
            }
            if let Some(v) = req.project_address.as_deref() {
                after.project_address = check_optional_printable("project_address", v, 256)?;
            }
            cat.project_info = after.clone();
            history.push_undo(StudioCommand::ProjectInfoUpdated { before, after });
            (0, "Updated project information".to_string())
        }
        _ => unreachable!(),
    };

    let undo_depth = history.undo_stack.len();
    let summary = build_shared_parameters_summary(&cat);
    drop(cat);
    drop(history);
    drop(w);

    state.emit_studio_event("shared_parameters_updated", actor, (created_id > 0).then_some(created_id), Some(detail));
    Ok(StudioSharedParametersMutationResponse { kind, created_id, summary, undo_depth })
}

pub(crate) async fn get_studio_shared_parameters(State(state): State<StudioState>, headers: HeaderMap) -> Response {
    if let Err((st, msg)) = require_studio_role(&state, &headers, Role::Viewer) {
        return (st, msg).into_response();
    }
    match get_studio_shared_parameters_inner(&state) {
        Ok(summary) => (StatusCode::OK, Json(summary)).into_response(),
        Err((st, msg)) => (st, msg).into_response(),
    }
}

pub(crate) async fn create_studio_shared_parameter(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateSharedParameterRequest>,
) -> Response {
    let principal = match require_studio_role(&state, &headers, Role::Editor) {
        Ok(p) => p,
        Err((st, msg)) => return (st, msg).into_response(),
    };
    match create_studio_shared_parameter_inner(&state, &principal.user, req) {
        Ok(resp) => (StatusCode::CREATED, Json(resp)).into_response(),
        Err((st, msg)) => (st, msg).into_response(),
    }
}

// =========================================================================
// 3. Linked Models (`RevitLink`) & Copy/Monitor Coordination
// =========================================================================

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct MonitoredLevelSpec {
    pub level_name: String,
    pub elevation_m: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LinkedModelSpec {
    pub id: u32,
    pub name: String,
    pub source_path: String,
    pub format: String,
    pub discipline: String,
    pub positioning: String,
    pub reference_type: String,
    pub loaded: bool,
    pub offset_m: [f64; 3],
    pub rotation_deg: f64,
    pub monitored_levels: Vec<MonitoredLevelSpec>,
}

fn default_positioning() -> String {
    "origin_to_origin".to_string()
}

fn default_reference_type() -> String {
    "overlay".to_string()
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateLinkedModelRequest {
    pub name: String,
    pub source_path: String,
    pub format: String,
    pub discipline: String,
    #[serde(default = "default_positioning")]
    pub positioning: String,
    #[serde(default = "default_reference_type")]
    pub reference_type: String,
    #[serde(default = "default_true")]
    pub loaded: bool,
    #[serde(default)]
    pub offset_m: [f64; 3],
    #[serde(default)]
    pub rotation_deg: f64,
    #[serde(default)]
    pub monitored_levels: Vec<MonitoredLevelSpec>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CopyMonitorAlert {
    pub link_id: u32,
    pub link_name: String,
    pub level_name: String,
    pub link_elevation_m: f64,
    pub host_elevation_m: Option<f64>,
    pub delta_m: Option<f64>,
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioLinkedModelsSummary {
    pub links: Vec<LinkedModelSpec>,
    pub alerts: Vec<CopyMonitorAlert>,
    pub link_count: usize,
    pub loaded_count: usize,
    pub drift_alert_count: usize,
    pub missing_level_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioLinkedModelMutationResponse {
    pub created_id: u32,
    pub summary: StudioLinkedModelsSummary,
    pub undo_depth: usize,
}

fn build_linked_models_summary(w: &RvtWriter, cat: &StudioCatalog) -> StudioLinkedModelsSummary {
    let links: Vec<LinkedModelSpec> = cat.linked_models.values().cloned().collect();
    let loaded_count = links.iter().filter(|l| l.loaded).count();
    let mut alerts = Vec::new();
    let mut drift_alert_count = 0usize;
    let mut missing_level_count = 0usize;

    for link in &links {
        if !link.loaded {
            continue;
        }
        for ml in &link.monitored_levels {
            let link_elev = ml.elevation_m + link.offset_m[2];
            if let Some(host_lvl) = w.levels.iter().find(|l| l.name.eq_ignore_ascii_case(&ml.level_name)) {
                let host_elev = ft_to_m(host_lvl.elevation_feet);
                let delta = link_elev - host_elev;
                let status = if delta.abs() <= COPY_MONITOR_DRIFT_TOL_M {
                    "aligned"
                } else {
                    drift_alert_count += 1;
                    "elevation_drift"
                };
                alerts.push(CopyMonitorAlert {
                    link_id: link.id,
                    link_name: link.name.clone(),
                    level_name: ml.level_name.clone(),
                    link_elevation_m: link_elev,
                    host_elevation_m: Some(host_elev),
                    delta_m: Some(delta),
                    status: status.to_string(),
                });
            } else {
                missing_level_count += 1;
                alerts.push(CopyMonitorAlert {
                    link_id: link.id,
                    link_name: link.name.clone(),
                    level_name: ml.level_name.clone(),
                    link_elevation_m: link_elev,
                    host_elevation_m: None,
                    delta_m: None,
                    status: "missing_in_host".to_string(),
                });
            }
        }
    }

    StudioLinkedModelsSummary { link_count: links.len(), links, alerts, loaded_count, drift_alert_count, missing_level_count }
}

pub(crate) fn get_studio_linked_models_inner(state: &StudioState) -> Result<StudioLinkedModelsSummary, (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    Ok(build_linked_models_summary(&w, &cat))
}

pub(crate) fn create_studio_linked_model_inner(
    state: &StudioState,
    actor: &str,
    req: CreateLinkedModelRequest,
) -> Result<StudioLinkedModelMutationResponse, (StatusCode, String)> {
    let name = check_clean_label("name", &req.name, 128)?;
    let format = match req.format.trim().to_ascii_lowercase().as_str() {
        "rvt" => "rvt".to_string(),
        "ifc" => "ifc".to_string(),
        "dwg" => "dwg".to_string(),
        other => return Err((StatusCode::BAD_REQUEST, format!("format must be rvt|ifc|dwg, got '{other}'"))),
    };
    let source_path = validate_safe_link_path(&req.source_path, &format)?;
    let discipline = match req.discipline.trim().to_ascii_lowercase().as_str() {
        "architecture" => "architecture".to_string(),
        "structure" => "structure".to_string(),
        "mep" => "mep".to_string(),
        "site" => "site".to_string(),
        "coordination" => "coordination".to_string(),
        other => {
            return Err((
                StatusCode::BAD_REQUEST,
                format!("discipline must be architecture|structure|mep|site|coordination, got '{other}'"),
            ));
        }
    };
    let positioning = match req.positioning.trim().to_ascii_lowercase().as_str() {
        "origin_to_origin" => "origin_to_origin".to_string(),
        "shared_coordinates" => "shared_coordinates".to_string(),
        "center_to_center" => "center_to_center".to_string(),
        other => {
            return Err((
                StatusCode::BAD_REQUEST,
                format!("positioning must be origin_to_origin|shared_coordinates|center_to_center, got '{other}'"),
            ));
        }
    };
    let reference_type = match req.reference_type.trim().to_ascii_lowercase().as_str() {
        "overlay" => "overlay".to_string(),
        "attachment" => "attachment".to_string(),
        other => return Err((StatusCode::BAD_REQUEST, format!("reference_type must be overlay|attachment, got '{other}'"))),
    };
    check_xyz_bound("offset_m", req.offset_m)?;
    if !req.rotation_deg.is_finite() || req.rotation_deg.abs() > MAX_YAW_DEG {
        return Err((StatusCode::BAD_REQUEST, format!("rotation_deg must be finite within +/-{MAX_YAW_DEG}")));
    }
    if req.monitored_levels.len() > MAX_MONITORED_LEVELS {
        return Err((StatusCode::BAD_REQUEST, format!("monitored_levels capped at {MAX_MONITORED_LEVELS}")));
    }
    let mut monitored_levels = Vec::with_capacity(req.monitored_levels.len());
    for ml in req.monitored_levels {
        let lvl_name = check_clean_label("monitored_levels.level_name", &ml.level_name, 128)?;
        if !ml.elevation_m.is_finite() || ml.elevation_m.abs() > MAX_COORD_M {
            return Err((StatusCode::BAD_REQUEST, format!("monitored level elevation_m must be finite within +/-{MAX_COORD_M} m")));
        }
        monitored_levels.push(MonitoredLevelSpec { level_name: lvl_name, elevation_m: ml.elevation_m });
    }

    ensure_workset_not_locked_by_other(state, actor, "Architecture")?;

    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut history = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    if cat.linked_models.len() >= MAX_LINKED_MODELS {
        return Err((StatusCode::BAD_REQUEST, format!("linked models limit ({MAX_LINKED_MODELS}) reached")));
    }
    if cat.linked_models.values().any(|l| l.name.eq_ignore_ascii_case(&name)) {
        return Err((StatusCode::CONFLICT, format!("linked model '{name}' already exists")));
    }

    let id = cat.linked_models.keys().copied().max().unwrap_or(920_000).saturating_add(1);
    let spec = LinkedModelSpec {
        id,
        name: name.clone(),
        source_path,
        format,
        discipline,
        positioning,
        reference_type,
        loaded: req.loaded,
        offset_m: req.offset_m,
        rotation_deg: req.rotation_deg,
        monitored_levels,
    };

    cat.linked_models.insert(id, spec.clone());
    history.push_undo(StudioCommand::LinkedModelCreated { spec });
    let undo_depth = history.undo_stack.len();
    let summary = build_linked_models_summary(&w, &cat);
    drop(cat);
    drop(history);
    drop(w);

    state.emit_studio_event("linked_model_created", actor, Some(id), Some(format!("Linked model '{name}'")));
    Ok(StudioLinkedModelMutationResponse { created_id: id, summary, undo_depth })
}

pub(crate) async fn get_studio_linked_models(State(state): State<StudioState>, headers: HeaderMap) -> Response {
    if let Err((st, msg)) = require_studio_role(&state, &headers, Role::Viewer) {
        return (st, msg).into_response();
    }
    match get_studio_linked_models_inner(&state) {
        Ok(summary) => (StatusCode::OK, Json(summary)).into_response(),
        Err((st, msg)) => (st, msg).into_response(),
    }
}

pub(crate) async fn create_studio_linked_model(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateLinkedModelRequest>,
) -> Response {
    let principal = match require_studio_role(&state, &headers, Role::Editor) {
        Ok(p) => p,
        Err((st, msg)) => return (st, msg).into_response(),
    };
    match create_studio_linked_model_inner(&state, &principal.user, req) {
        Ok(resp) => (StatusCode::CREATED, Json(resp)).into_response(),
        Err((st, msg)) => (st, msg).into_response(),
    }
}

// =========================================================================
// 4. IBC 2024 / ADA 2010 Building Code Compliance & SARIF Audit
// =========================================================================

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CodeComplianceAuditRequest {
    #[serde(default)]
    pub strict_metric_815mm: bool,
    #[serde(default)]
    pub include_sarif: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioCodeComplianceResponse {
    pub report: CodeComplianceReport,
    pub compliant: bool,
    pub strict_metric_815mm: bool,
    pub sarif: Option<serde_json::Value>,
}

pub(crate) fn run_studio_code_compliance_inner(
    state: &StudioState,
    req: CodeComplianceAuditRequest,
) -> Result<StudioCodeComplianceResponse, (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let bim = rvt_writer_to_bim_model(&w);
    drop(w);

    let report = check_building_code(&bim, req.strict_metric_815mm);
    let compliant = report.failed_errors == 0;
    let sarif = req.include_sarif.then(|| code_report_to_sarif(&report));
    Ok(StudioCodeComplianceResponse { report, compliant, strict_metric_815mm: req.strict_metric_815mm, sarif })
}

pub(crate) async fn get_studio_code_compliance(State(state): State<StudioState>, headers: HeaderMap) -> Response {
    if let Err((st, msg)) = require_studio_role(&state, &headers, Role::Viewer) {
        return (st, msg).into_response();
    }
    match run_studio_code_compliance_inner(&state, CodeComplianceAuditRequest::default()) {
        Ok(resp) => (StatusCode::OK, Json(resp)).into_response(),
        Err((st, msg)) => (st, msg).into_response(),
    }
}

pub(crate) async fn post_studio_code_compliance(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CodeComplianceAuditRequest>,
) -> Response {
    if let Err((st, msg)) = require_studio_role(&state, &headers, Role::Viewer) {
        return (st, msg).into_response();
    }
    match run_studio_code_compliance_inner(&state, req) {
        Ok(resp) => (StatusCode::OK, Json(resp)).into_response(),
        Err((st, msg)) => (st, msg).into_response(),
    }
}
