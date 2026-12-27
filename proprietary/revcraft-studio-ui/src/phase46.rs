use axum::{
    body::Bytes,
    extract::State,
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use revcraft_cloud_workshare::Role;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

use crate::{StudioState, require_studio_role};

const MAX_AUDIT_LEVELS: usize = 256;
const MAX_AUDIT_VIEWS: usize = 2_000;
const MAX_AUDIT_SHEETS: usize = 1_000;
const MAX_AUDIT_ELEMENTS: usize = 5_000;
const MAX_AUDIT_FAMILIES: usize = 2_000;
const MAX_AUDIT_LINKS: usize = 256;
const MAX_AUDIT_WARNINGS: usize = 2_000;
const MAX_REQUIRED_PARAMS: usize = 64;
const MAX_EXAMPLE_IDS: usize = 10;
const MAX_LEVEL_ELEVATION_M: f64 = 100_000.0;
const MAX_ID_CHARS: usize = 128;
const MAX_NAME_CHARS: usize = 256;
const MAX_DESC_CHARS: usize = 1_024;
const MAX_ELEMENT_PARAMS: usize = 64;
const MAX_WARNING_ELEMENT_IDS: usize = 256;
const MAX_PARAM_VAL_CHARS: usize = 512;

const MAX_BULK_ELEMENTS: usize = 5_000;
const BULK_PREVIEW_CAP: usize = 10;
const BULK_CHUNK_THRESHOLD: usize = 500;
const BULK_CHUNK_SIZE: usize = 200;

const MAX_SCHEDULE_HEADERS: usize = 64;
const MAX_SCHEDULE_ROWS: usize = 5_000;
const SCHEDULE_MD_ROW_CAP: usize = 40;
const MAX_SCHEDULE_CELL_CHARS: usize = 1_024;
const MAX_MODEL_ELEMENT_COUNT: usize = 10_000_000;

const MAX_WALL_SEGMENTS: usize = 256;
const MIN_WALL_LENGTH_M: f64 = 0.01;
const MIN_WALL_HEIGHT_M: f64 = 0.1;
const MAX_WALL_HEIGHT_M: f64 = 100.0;
const MIN_WALL_THICKNESS_M: f64 = 0.02;
const MAX_WALL_THICKNESS_M: f64 = 5.0;
const MAX_WALL_COORD_M: f64 = 10_000.0;

fn check_str_cap(field: &str, s: &str, max_chars: usize) -> Result<(), String> {
    if s.chars().count() > max_chars {
        return Err(format!("{field} exceeds maximum length of {max_chars} chars"));
    }
    Ok(())
}

fn json_no_store<T: Serialize>(value: &T) -> Response {
    let mut res = (StatusCode::OK, axum::Json(value)).into_response();
    res.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    res.headers_mut().insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    res
}

// ============================================================================
// #141 POST /api/studio/revit/model-audit
// ============================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuditLevelInput {
    pub id: String,
    pub name: String,
    pub elevation_m: f64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuditViewInput {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub placed_on: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuditSheetInput {
    pub id: String,
    pub number: String,
    pub title: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuditElementInput {
    pub id: String,
    pub category: String,
    #[serde(default)]
    pub type_name: String,
    #[serde(default)]
    pub level: String,
    #[serde(default)]
    pub mark: String,
    #[serde(default)]
    pub area_m2: Option<f64>,
    #[serde(default)]
    pub placed: Option<bool>,
    #[serde(default)]
    pub parameters: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuditFamilyInput {
    pub name: String,
    pub instance_count: u64,
    #[serde(default)]
    pub revit_says_unused: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuditLinkInput {
    pub name: String,
    pub loaded: bool,
    pub pinned: bool,
    #[serde(default)]
    pub mirrored: bool,
    #[serde(default)]
    pub path_type: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuditWarningInput {
    pub severity: String,
    pub description: String,
    #[serde(default)]
    pub element_ids: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RevitModelAuditRequest {
    pub project_name: String,
    #[serde(default)]
    pub levels: Vec<AuditLevelInput>,
    #[serde(default)]
    pub views: Vec<AuditViewInput>,
    #[serde(default)]
    pub sheets: Vec<AuditSheetInput>,
    #[serde(default)]
    pub elements: Vec<AuditElementInput>,
    #[serde(default)]
    pub families: Vec<AuditFamilyInput>,
    #[serde(default)]
    pub links: Vec<AuditLinkInput>,
    #[serde(default)]
    pub warnings: Vec<AuditWarningInput>,
    #[serde(default)]
    pub required_parameters: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AuditFinding {
    pub category: String,
    pub severity: String,
    pub code: String,
    pub message: String,
    pub count: usize,
    pub example_ids: Vec<String>,
    pub overflow_note: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AuditSummary {
    pub errors: usize,
    pub warnings: usize,
    pub infos: usize,
    pub total_findings: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct RevitModelAuditResponse {
    pub project_name: String,
    pub summary: AuditSummary,
    pub findings: Vec<AuditFinding>,
    pub duplicate_marks: BTreeMap<String, Vec<String>>,
    pub families_without_instances: Vec<String>,
    pub families_revit_unused: Vec<String>,
    pub suggested_fixes: Vec<String>,
}

fn cap_examples(ids: &[String]) -> (Vec<String>, Option<String>) {
    if ids.len() <= MAX_EXAMPLE_IDS {
        (ids.to_vec(), None)
    } else {
        let extra = ids.len().saturating_sub(MAX_EXAMPLE_IDS);
        (ids[..MAX_EXAMPLE_IDS].to_vec(), Some(format!("+{extra} more")))
    }
}

fn push_finding(
    findings: &mut Vec<AuditFinding>,
    category: &str,
    severity: &str,
    code: &str,
    message: String,
    ids: &[String],
    count: usize,
) {
    let (example_ids, overflow_note) = cap_examples(ids);
    findings.push(AuditFinding {
        category: category.to_string(),
        severity: severity.to_string(),
        code: code.to_string(),
        message,
        count,
        example_ids,
        overflow_note,
    });
}

fn is_placeholder_type_name(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    lower.is_empty()
        || lower.contains("generic")
        || lower.contains("default")
        || lower == "type 1"
        || lower == "type 2"
        || lower.starts_with("type 1 ")
        || lower.starts_with("type 2 ")
}

fn is_default_level_name(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("level ") {
        return !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit());
    }
    false
}

pub fn run_revit_model_audit_inner(req: RevitModelAuditRequest) -> Result<RevitModelAuditResponse, String> {
    let project_name = req.project_name.trim().to_string();
    if project_name.is_empty() || project_name.chars().count() > 128 {
        return Err("project_name must be a non-empty string (<= 128 chars)".to_string());
    }
    if req.levels.len() > MAX_AUDIT_LEVELS {
        return Err(format!("levels exceeds maximum of {MAX_AUDIT_LEVELS}"));
    }
    if req.views.len() > MAX_AUDIT_VIEWS {
        return Err(format!("views exceeds maximum of {MAX_AUDIT_VIEWS}"));
    }
    if req.sheets.len() > MAX_AUDIT_SHEETS {
        return Err(format!("sheets exceeds maximum of {MAX_AUDIT_SHEETS}"));
    }
    if req.elements.len() > MAX_AUDIT_ELEMENTS {
        return Err(format!("elements exceeds maximum of {MAX_AUDIT_ELEMENTS}"));
    }
    if req.families.len() > MAX_AUDIT_FAMILIES {
        return Err(format!("families exceeds maximum of {MAX_AUDIT_FAMILIES}"));
    }
    if req.links.len() > MAX_AUDIT_LINKS {
        return Err(format!("links exceeds maximum of {MAX_AUDIT_LINKS}"));
    }
    if req.warnings.len() > MAX_AUDIT_WARNINGS {
        return Err(format!("warnings exceeds maximum of {MAX_AUDIT_WARNINGS}"));
    }
    if req.required_parameters.len() > MAX_REQUIRED_PARAMS {
        return Err(format!("required_parameters exceeds maximum of {MAX_REQUIRED_PARAMS}"));
    }

    let mut findings: Vec<AuditFinding> = Vec::new();
    let mut fixes: BTreeSet<String> = BTreeSet::new();

    // 1. Levels audit
    let mut elev_buckets: BTreeMap<i64, Vec<String>> = BTreeMap::new();
    let mut blank_level_ids: Vec<String> = Vec::new();
    let mut default_level_ids: Vec<String> = Vec::new();
    for (idx, lvl) in req.levels.iter().enumerate() {
        check_str_cap("levels[].id", &lvl.id, MAX_ID_CHARS)?;
        check_str_cap("levels[].name", &lvl.name, MAX_NAME_CHARS)?;
        if !lvl.elevation_m.is_finite() || lvl.elevation_m.abs() > MAX_LEVEL_ELEVATION_M {
            return Err(format!("level[{idx}] elevation_m must be finite and within +/-{MAX_LEVEL_ELEVATION_M} m"));
        }
        let bucket = (lvl.elevation_m * 10_000.0).round() as i64;
        elev_buckets.entry(bucket).or_default().push(lvl.id.clone());
        if lvl.name.trim().is_empty() {
            blank_level_ids.push(lvl.id.clone());
        } else if is_default_level_name(&lvl.name) {
            default_level_ids.push(lvl.id.clone());
        }
    }
    for (bucket, mut ids) in elev_buckets {
        if ids.len() > 1 {
            ids.sort();
            let elev = (bucket as f64) / 10_000.0;
            let count = ids.len();
            push_finding(
                &mut findings,
                "levels",
                "warning",
                "DUPLICATE_LEVEL_ELEVATION",
                format!("{count} levels share elevation {elev:.4} m"),
                &ids,
                count,
            );
            fixes.insert("Consolidate or verify duplicate datum level elevations before hosting elements.".to_string());
        }
    }
    if !blank_level_ids.is_empty() {
        blank_level_ids.sort();
        let count = blank_level_ids.len();
        push_finding(
            &mut findings,
            "levels",
            "error",
            "BLANK_LEVEL_NAME",
            format!("{count} level(s) have blank names"),
            &blank_level_ids,
            count,
        );
        fixes.insert("Assign descriptive datum names to unnamed levels.".to_string());
    }
    if !default_level_ids.is_empty() {
        default_level_ids.sort();
        let count = default_level_ids.len();
        push_finding(
            &mut findings,
            "levels",
            "info",
            "DEFAULT_LEVEL_NAME",
            format!("{count} level(s) still use default names (e.g. Level 1)"),
            &default_level_ids,
            count,
        );
    }

    // 2. Views audit
    let mut unplaced_views: Vec<String> = Vec::new();
    let mut blank_view_names: Vec<String> = Vec::new();
    for v in &req.views {
        check_str_cap("views[].id", &v.id, MAX_ID_CHARS)?;
        check_str_cap("views[].name", &v.name, MAX_NAME_CHARS)?;
        if let Some(ref po) = v.placed_on {
            check_str_cap("views[].placed_on", po, MAX_NAME_CHARS)?;
        }
        if v.name.trim().is_empty() {
            blank_view_names.push(v.id.clone());
        }
        let placed = v.placed_on.as_deref().map(str::trim).unwrap_or("");
        if placed.is_empty() {
            unplaced_views.push(v.id.clone());
        }
    }
    if !blank_view_names.is_empty() {
        blank_view_names.sort();
        let count = blank_view_names.len();
        push_finding(
            &mut findings,
            "views",
            "warning",
            "BLANK_VIEW_NAME",
            format!("{count} view(s) have blank names"),
            &blank_view_names,
            count,
        );
        fixes.insert("Assign descriptive names to unnamed views.".to_string());
    }
    if !unplaced_views.is_empty() {
        unplaced_views.sort();
        let count = unplaced_views.len();
        push_finding(
            &mut findings,
            "views",
            "info",
            "UNPLACED_VIEWS",
            format!("{count} view(s) are not placed on any sheet"),
            &unplaced_views,
            count,
        );
        fixes.insert("Review unplaced working views and archive or delete unneeded scratch views.".to_string());
    }

    // 3. Sheets audit
    let mut invalid_sheets: Vec<String> = Vec::new();
    for s in &req.sheets {
        check_str_cap("sheets[].id", &s.id, MAX_ID_CHARS)?;
        check_str_cap("sheets[].number", &s.number, MAX_ID_CHARS)?;
        check_str_cap("sheets[].title", &s.title, MAX_NAME_CHARS)?;
        if s.number.trim().is_empty() || s.title.trim().is_empty() {
            invalid_sheets.push(s.id.clone());
        }
    }
    if !invalid_sheets.is_empty() {
        invalid_sheets.sort();
        let count = invalid_sheets.len();
        push_finding(
            &mut findings,
            "sheets",
            "error",
            "SHEET_MISSING_METADATA",
            format!("{count} sheet(s) are missing a sheet number or title"),
            &invalid_sheets,
            count,
        );
        fixes.insert("Populate missing sheet numbers and titles in the Sheet List.".to_string());
    }

    // 4. Elements audit
    let mut missing_level_ids: Vec<String> = Vec::new();
    let mut placeholder_type_ids: Vec<String> = Vec::new();
    let mut bad_room_ids: Vec<String> = Vec::new();
    let mut mark_map: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut missing_param_map: BTreeMap<String, Vec<String>> = BTreeMap::new();

    for rp in &req.required_parameters {
        check_str_cap("required_parameters[]", rp, MAX_NAME_CHARS)?;
    }
    let req_params: Vec<String> = req.required_parameters.iter().map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect();

    for (idx, el) in req.elements.iter().enumerate() {
        check_str_cap("elements[].id", &el.id, MAX_ID_CHARS)?;
        check_str_cap("elements[].category", &el.category, MAX_NAME_CHARS)?;
        check_str_cap("elements[].type_name", &el.type_name, MAX_NAME_CHARS)?;
        check_str_cap("elements[].level", &el.level, MAX_NAME_CHARS)?;
        check_str_cap("elements[].mark", &el.mark, MAX_ID_CHARS)?;
        if el.parameters.len() > MAX_ELEMENT_PARAMS {
            return Err(format!("element[{idx}] parameters exceeds maximum of {MAX_ELEMENT_PARAMS}"));
        }
        for (pk, pv) in &el.parameters {
            check_str_cap("elements[].parameters key", pk, MAX_NAME_CHARS)?;
            check_str_cap("elements[].parameters value", pv, MAX_PARAM_VAL_CHARS)?;
        }
        if let Some(area) = el.area_m2
            && !area.is_finite()
        {
            return Err(format!("element[{idx}] has non-finite area_m2"));
        }
        if el.level.trim().is_empty() {
            missing_level_ids.push(el.id.clone());
        }
        if is_placeholder_type_name(&el.type_name) {
            placeholder_type_ids.push(el.id.clone());
        }
        let is_room = el.category.trim().eq_ignore_ascii_case("rooms") || el.category.trim().eq_ignore_ascii_case("room");
        if is_room && (el.placed == Some(false) || el.area_m2.is_some_and(|a| a <= 0.0)) {
            bad_room_ids.push(el.id.clone());
        }
        let mark_trimmed = el.mark.trim();
        if !mark_trimmed.is_empty() {
            mark_map.entry(mark_trimmed.to_string()).or_default().push(el.id.clone());
        }

        for rp in &req_params {
            let present = if rp.eq_ignore_ascii_case("mark") {
                !mark_trimmed.is_empty()
            } else if rp.eq_ignore_ascii_case("level") {
                !el.level.trim().is_empty()
            } else {
                el.parameters.iter().any(|(k, v)| k.trim().eq_ignore_ascii_case(rp) && !v.trim().is_empty())
            };
            if !present {
                missing_param_map.entry(rp.clone()).or_default().push(el.id.clone());
            }
        }
    }

    if !missing_level_ids.is_empty() {
        missing_level_ids.sort();
        let count = missing_level_ids.len();
        push_finding(
            &mut findings,
            "elements",
            "warning",
            "MISSING_LEVEL",
            format!("{count} element(s) are missing a Level assignment"),
            &missing_level_ids,
            count,
        );
        fixes.insert("Assign valid host levels to unhosted elements.".to_string());
    }
    if !placeholder_type_ids.is_empty() {
        placeholder_type_ids.sort();
        let count = placeholder_type_ids.len();
        push_finding(
            &mut findings,
            "elements",
            "warning",
            "PLACEHOLDER_TYPE_NAME",
            format!("{count} element(s) use generic/default placeholder type names"),
            &placeholder_type_ids,
            count,
        );
        fixes.insert("Replace Generic/Default placeholder family types with project-standard assemblies.".to_string());
    }
    if !bad_room_ids.is_empty() {
        bad_room_ids.sort();
        let count = bad_room_ids.len();
        push_finding(
            &mut findings,
            "rooms",
            "warning",
            "UNPLACED_OR_ZERO_AREA_ROOMS",
            format!("{count} room(s) are unplaced or have zero/non-positive area"),
            &bad_room_ids,
            count,
        );
        fixes.insert("Place or remove unplaced/zero-area rooms and check room-bounding walls.".to_string());
    }

    let mut duplicate_marks: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut dup_mark_ids: Vec<String> = Vec::new();
    for (m, mut ids) in mark_map {
        if ids.len() > 1 {
            ids.sort();
            dup_mark_ids.extend(ids.iter().cloned());
            duplicate_marks.insert(m, ids);
        }
    }
    if !duplicate_marks.is_empty() {
        dup_mark_ids.sort();
        dup_mark_ids.dedup();
        let count = dup_mark_ids.len();
        push_finding(
            &mut findings,
            "parameters",
            "warning",
            "DUPLICATE_MARK",
            format!("{} duplicate Mark value(s) detected across elements", duplicate_marks.len()),
            &dup_mark_ids,
            count,
        );
        fixes.insert("Renumber duplicate Mark values via Parameter Bulk Edit before issuing schedules.".to_string());
    }

    for (param, mut ids) in missing_param_map {
        ids.sort();
        let count = ids.len();
        push_finding(
            &mut findings,
            "parameters",
            "warning",
            "MISSING_REQUIRED_PARAMETER",
            format!("{count} element(s) are missing required parameter '{param}'"),
            &ids,
            count,
        );
        fixes.insert(format!("Populate missing '{param}' values across tagged elements."));
    }

    // 5. Families audit (explicitly distinguish "without instances" from "unused")
    let mut families_without_instances: Vec<String> = Vec::new();
    let mut families_revit_unused: Vec<String> = Vec::new();
    for fam in &req.families {
        check_str_cap("families[].name", &fam.name, MAX_NAME_CHARS)?;
        let fname = fam.name.trim().to_string();
        if fname.is_empty() {
            continue;
        }
        if fam.instance_count == 0 {
            if fam.revit_says_unused {
                families_revit_unused.push(fname);
            } else {
                families_without_instances.push(fname);
            }
        }
    }
    families_without_instances.sort();
    families_revit_unused.sort();
    if !families_without_instances.is_empty() {
        let count = families_without_instances.len();
        push_finding(
            &mut findings,
            "families",
            "info",
            "FAMILIES_WITHOUT_INSTANCES",
            format!("{count} loaded famil(y/ies) are without instances (not confirmed unused by Revit)"),
            &families_without_instances,
            count,
        );
    }
    if !families_revit_unused.is_empty() {
        let count = families_revit_unused.len();
        push_finding(
            &mut findings,
            "families",
            "info",
            "FAMILIES_REVIT_UNUSED",
            format!("{count} famil(y/ies) reported unused by Revit Purge Unused"),
            &families_revit_unused,
            count,
        );
        fixes.insert("Review Purge Unused candidates in Revit after confirming nested/schedule references.".to_string());
    }

    // 6. Links audit
    let mut unloaded_links: Vec<String> = Vec::new();
    let mut unpinned_links: Vec<String> = Vec::new();
    let mut mirrored_links: Vec<String> = Vec::new();
    let mut abs_path_links: Vec<String> = Vec::new();
    for link in &req.links {
        check_str_cap("links[].name", &link.name, MAX_NAME_CHARS)?;
        check_str_cap("links[].path_type", &link.path_type, MAX_ID_CHARS)?;
        if !link.loaded {
            unloaded_links.push(link.name.clone());
        }
        if !link.pinned {
            unpinned_links.push(link.name.clone());
        }
        if link.mirrored {
            mirrored_links.push(link.name.clone());
        }
        if link.path_type.trim().eq_ignore_ascii_case("absolute") {
            abs_path_links.push(link.name.clone());
        }
    }
    if !unloaded_links.is_empty() {
        unloaded_links.sort();
        let count = unloaded_links.len();
        push_finding(&mut findings, "links", "warning", "UNLOADED_LINKS", format!("{count} link(s) are unloaded"), &unloaded_links, count);
    }
    if !unpinned_links.is_empty() {
        unpinned_links.sort();
        let count = unpinned_links.len();
        push_finding(
            &mut findings,
            "links",
            "warning",
            "UNPINNED_LINKS",
            format!("{count} link(s) are not pinned"),
            &unpinned_links,
            count,
        );
        fixes.insert("Pin all linked RVT/IFC/CAD models to prevent accidental coordinate drift.".to_string());
    }
    if !mirrored_links.is_empty() {
        mirrored_links.sort();
        let count = mirrored_links.len();
        push_finding(&mut findings, "links", "error", "MIRRORED_LINKS", format!("{count} link(s) are mirrored"), &mirrored_links, count);
        fixes.insert("Unmirror linked models to avoid inverted geometry and broken annotations.".to_string());
    }
    if !abs_path_links.is_empty() {
        abs_path_links.sort();
        let count = abs_path_links.len();
        push_finding(
            &mut findings,
            "links",
            "warning",
            "ABSOLUTE_LINK_PATHS",
            format!("{count} link(s) use absolute file paths"),
            &abs_path_links,
            count,
        );
        fixes.insert("Switch linked model path types from Absolute to Relative for portable worksharing.".to_string());
    }

    // 7. Native Revit warnings
    for (idx, w) in req.warnings.iter().enumerate() {
        check_str_cap("warnings[].severity", &w.severity, MAX_ID_CHARS)?;
        check_str_cap("warnings[].description", &w.description, MAX_DESC_CHARS)?;
        if w.element_ids.len() > MAX_WARNING_ELEMENT_IDS {
            return Err(format!("warning[{idx}] element_ids exceeds maximum of {MAX_WARNING_ELEMENT_IDS}"));
        }
        for eid in &w.element_ids {
            check_str_cap("warnings[].element_ids[]", eid, MAX_ID_CHARS)?;
        }
        let sev = w.severity.trim().to_ascii_lowercase();
        if !matches!(sev.as_str(), "error" | "warning" | "info") {
            return Err(format!("warning[{idx}] has invalid severity (expected error|warning|info)"));
        }
        let mut eids = w.element_ids.clone();
        eids.sort();
        let count = eids.len();
        push_finding(&mut findings, "warnings", &sev, "MODEL_WARNING", w.description.trim().to_string(), &eids, count);
    }

    let errors = findings.iter().filter(|f| f.severity == "error").count();
    let warnings = findings.iter().filter(|f| f.severity == "warning").count();
    let infos = findings.iter().filter(|f| f.severity == "info").count();
    let total_findings = findings.len();

    Ok(RevitModelAuditResponse {
        project_name,
        summary: AuditSummary { errors, warnings, infos, total_findings },
        findings,
        duplicate_marks,
        families_without_instances,
        families_revit_unused,
        suggested_fixes: fixes.into_iter().collect(),
    })
}

pub(crate) async fn handle_studio_revit_model_audit(
    State(state): State<StudioState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, (StatusCode, String)> {
    let _principal = require_studio_role(&state, &headers, Role::Viewer)?;
    let req: RevitModelAuditRequest =
        serde_json::from_slice(&body).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid audit payload: {e}")))?;
    let resp = tokio::task::spawn_blocking(move || run_revit_model_audit_inner(req))
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("task join error: {e}")))?
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    Ok(json_no_store(&resp))
}

// ============================================================================
// #142 POST /api/studio/revit/parameter-bulk-edit
// ============================================================================

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BulkEditFilter {
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub level: Option<String>,
    #[serde(default)]
    pub type_name: Option<String>,
    #[serde(default)]
    pub current_value: Option<String>,
    #[serde(default)]
    pub name_contains: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BulkEditElementInput {
    pub id: String,
    pub category: String,
    #[serde(default)]
    pub level: String,
    #[serde(default)]
    pub type_id: String,
    #[serde(default)]
    pub type_name: String,
    #[serde(default)]
    pub current_value: String,
    #[serde(default)]
    pub read_only: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ParameterBulkEditRequest {
    pub parameter_name: String,
    pub storage_type: String,
    #[serde(default)]
    pub is_type_parameter: bool,
    #[serde(default)]
    pub filter: BulkEditFilter,
    pub mode: String,
    #[serde(default)]
    pub value: Option<String>,
    #[serde(default)]
    pub prefix: Option<String>,
    #[serde(default)]
    pub start: Option<i64>,
    #[serde(default)]
    pub step: Option<i64>,
    pub elements: Vec<BulkEditElementInput>,
}

#[derive(Debug, Clone, Serialize)]
pub struct BulkEditPreviewRow {
    pub element_id: String,
    pub target_id: String,
    pub current_value: String,
    pub proposed_value: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct BulkEditChunkPlan {
    pub chunking_required: bool,
    pub chunk_size: usize,
    pub chunk_count: usize,
    pub undo_warning: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ParameterBulkEditResponse {
    pub parameter_name: String,
    pub storage_type: String,
    pub target_scope: String,
    pub matched_count: usize,
    pub will_modify_count: usize,
    pub skipped_already_matching: usize,
    pub skipped_read_only: usize,
    pub skipped_duplicate_type_targets: usize,
    pub preview_rows: Vec<BulkEditPreviewRow>,
    pub preview_truncated: bool,
    pub preview_overflow_note: Option<String>,
    pub mark_collisions: Vec<String>,
    pub warnings: Vec<String>,
    pub chunk_plan: BulkEditChunkPlan,
}

fn record_mark(counts: &mut BTreeMap<String, usize>, is_mark: bool, raw: &str) {
    if is_mark {
        let t = raw.trim();
        if !t.is_empty() {
            *counts.entry(t.to_string()).or_insert(0) += 1;
        }
    }
}

fn validate_storage_value(storage_type: &str, val: &str) -> Result<(), String> {
    match storage_type {
        "text" => {
            if val.chars().count() > 512 {
                return Err("text value exceeds 512 chars".to_string());
            }
            Ok(())
        }
        "number" => {
            let parsed: f64 = val.trim().parse().map_err(|_| "value is not a valid number for storage_type 'number'".to_string())?;
            if !parsed.is_finite() {
                return Err("numeric value must be finite".to_string());
            }
            Ok(())
        }
        "yes_no" => {
            let lower = val.trim().to_ascii_lowercase();
            if matches!(lower.as_str(), "true" | "false" | "yes" | "no" | "1" | "0") {
                Ok(())
            } else {
                Err("value is not valid for storage_type 'yes_no'".to_string())
            }
        }
        "element_id" => {
            let t = val.trim();
            if t.is_empty() || t.chars().count() > 64 {
                return Err("element_id value must be non-empty (<= 64 chars)".to_string());
            }
            Ok(())
        }
        _ => Err("unsupported storage_type (expected text|number|yes_no|element_id)".to_string()),
    }
}

fn matches_filter(el: &BulkEditElementInput, f: &BulkEditFilter) -> bool {
    if let Some(ref cat) = f.category
        && !cat.trim().is_empty()
        && !el.category.trim().eq_ignore_ascii_case(cat.trim())
    {
        return false;
    }
    if let Some(ref lvl) = f.level
        && !lvl.trim().is_empty()
        && !el.level.trim().eq_ignore_ascii_case(lvl.trim())
    {
        return false;
    }
    if let Some(ref tn) = f.type_name
        && !tn.trim().is_empty()
        && !el.type_name.trim().eq_ignore_ascii_case(tn.trim())
    {
        return false;
    }
    if let Some(ref cv) = f.current_value
        && el.current_value != *cv
    {
        return false;
    }
    if let Some(ref sub) = f.name_contains
        && !sub.trim().is_empty()
    {
        let needle = sub.trim().to_ascii_lowercase();
        let hay = format!("{} {}", el.id, el.type_name).to_ascii_lowercase();
        if !hay.contains(&needle) {
            return false;
        }
    }
    true
}

pub fn preview_parameter_bulk_edit_inner(req: ParameterBulkEditRequest) -> Result<ParameterBulkEditResponse, String> {
    let param_name = req.parameter_name.trim().to_string();
    if param_name.is_empty() || param_name.chars().count() > 128 {
        return Err("parameter_name must be a non-empty string (<= 128 chars)".to_string());
    }
    let storage_type = req.storage_type.trim().to_ascii_lowercase();
    if !matches!(storage_type.as_str(), "text" | "number" | "yes_no" | "element_id") {
        return Err("unsupported storage_type (expected text|number|yes_no|element_id)".to_string());
    }
    let mode = req.mode.trim().to_ascii_lowercase();
    if !matches!(mode.as_str(), "constant" | "sequential") {
        return Err("unsupported mode (expected constant|sequential)".to_string());
    }
    if req.elements.len() > MAX_BULK_ELEMENTS {
        return Err(format!("elements exceeds maximum of {MAX_BULK_ELEMENTS}"));
    }
    if let Some(ref c) = req.filter.category {
        check_str_cap("filter.category", c, MAX_NAME_CHARS)?;
    }
    if let Some(ref l) = req.filter.level {
        check_str_cap("filter.level", l, MAX_NAME_CHARS)?;
    }
    if let Some(ref tn) = req.filter.type_name {
        check_str_cap("filter.type_name", tn, MAX_NAME_CHARS)?;
    }
    if let Some(ref cv) = req.filter.current_value {
        check_str_cap("filter.current_value", cv, MAX_PARAM_VAL_CHARS)?;
    }
    if let Some(ref nc) = req.filter.name_contains {
        check_str_cap("filter.name_contains", nc, MAX_NAME_CHARS)?;
    }
    if let Some(ref p) = req.prefix {
        check_str_cap("prefix", p, MAX_ID_CHARS)?;
    }

    if mode == "constant" {
        let v = req.value.as_deref().ok_or_else(|| "mode 'constant' requires 'value'".to_string())?;
        validate_storage_value(&storage_type, v)?;
    } else {
        if !matches!(storage_type.as_str(), "text" | "number") {
            return Err("mode 'sequential' is only valid for storage_type 'text' or 'number'".to_string());
        }
        let step = req.step.unwrap_or(1);
        if step == 0 {
            return Err("sequential 'step' must be non-zero".to_string());
        }
        if storage_type == "number" && req.prefix.as_deref().is_some_and(|p| !p.is_empty()) {
            return Err("sequential 'prefix' must be empty when storage_type is 'number'".to_string());
        }
    }

    let mut warnings: Vec<String> = Vec::new();
    let target_scope = if req.is_type_parameter {
        warnings.push(format!(
            "'{param_name}' is a type-level parameter: editing targets type_id and affects ALL instances of each modified type."
        ));
        "type_id".to_string()
    } else {
        "element_id".to_string()
    };

    let mut matched_count: usize = 0;
    let mut will_modify_count: usize = 0;
    let mut skipped_already_matching: usize = 0;
    let mut skipped_read_only: usize = 0;
    let mut skipped_duplicate_type_targets: usize = 0;
    let mut next_seq_idx: i64 = 0;
    let mut preview_rows: Vec<BulkEditPreviewRow> = Vec::new();
    let mut seen_type_targets: BTreeSet<String> = BTreeSet::new();
    let mut final_mark_counts: BTreeMap<String, usize> = BTreeMap::new();

    let start_num = req.start.unwrap_or(1);
    let step_num = req.step.unwrap_or(1);
    let prefix = req.prefix.as_deref().unwrap_or("");
    let is_mark = param_name.eq_ignore_ascii_case("mark");

    for (idx, el) in req.elements.iter().enumerate() {
        check_str_cap("elements[].id", &el.id, MAX_ID_CHARS)?;
        check_str_cap("elements[].category", &el.category, MAX_NAME_CHARS)?;
        check_str_cap("elements[].level", &el.level, MAX_NAME_CHARS)?;
        check_str_cap("elements[].type_id", &el.type_id, MAX_ID_CHARS)?;
        check_str_cap("elements[].type_name", &el.type_name, MAX_NAME_CHARS)?;
        check_str_cap("elements[].current_value", &el.current_value, MAX_PARAM_VAL_CHARS)?;

        if !matches_filter(el, &req.filter) {
            record_mark(&mut final_mark_counts, is_mark, &el.current_value);
            continue;
        }
        matched_count = matched_count.saturating_add(1);

        if el.read_only {
            skipped_read_only = skipped_read_only.saturating_add(1);
            record_mark(&mut final_mark_counts, is_mark, &el.current_value);
            continue;
        }

        let target_id = if req.is_type_parameter {
            let tid = if el.type_id.trim().is_empty() { el.type_name.trim() } else { el.type_id.trim() };
            if tid.is_empty() {
                return Err(format!("element[{idx}] is missing type_id/type_name for type-level parameter edit"));
            }
            if !seen_type_targets.insert(tid.to_string()) {
                skipped_duplicate_type_targets = skipped_duplicate_type_targets.saturating_add(1);
                record_mark(&mut final_mark_counts, is_mark, &el.current_value);
                continue;
            }
            tid.to_string()
        } else {
            el.id.clone()
        };

        let proposed = if mode == "constant" {
            req.value.clone().unwrap_or_default()
        } else {
            let offset = next_seq_idx
                .checked_mul(step_num)
                .and_then(|d| start_num.checked_add(d))
                .ok_or_else(|| "sequential counter overflow".to_string())?;
            format!("{prefix}{offset}")
        };

        if el.current_value == proposed {
            skipped_already_matching = skipped_already_matching.saturating_add(1);
            record_mark(&mut final_mark_counts, is_mark, &el.current_value);
            continue;
        }

        next_seq_idx = next_seq_idx.checked_add(1).ok_or_else(|| "sequential counter overflow".to_string())?;
        will_modify_count = will_modify_count.saturating_add(1);
        record_mark(&mut final_mark_counts, is_mark, &proposed);

        if preview_rows.len() < BULK_PREVIEW_CAP {
            preview_rows.push(BulkEditPreviewRow {
                element_id: el.id.clone(),
                target_id,
                current_value: el.current_value.clone(),
                proposed_value: proposed,
            });
        }
    }

    let preview_truncated = will_modify_count > BULK_PREVIEW_CAP;
    let preview_overflow_note =
        if preview_truncated { Some(format!("+{} more", will_modify_count.saturating_sub(BULK_PREVIEW_CAP))) } else { None };

    let mark_collisions: Vec<String> =
        if is_mark { final_mark_counts.into_iter().filter_map(|(k, c)| if c > 1 { Some(k) } else { None }).collect() } else { Vec::new() };
    if !mark_collisions.is_empty() {
        warnings.push(format!("Proposed edit results in {} duplicate Mark value(s).", mark_collisions.len()));
    }

    let chunking_required = will_modify_count > BULK_CHUNK_THRESHOLD;
    let chunk_count = if will_modify_count == 0 {
        0
    } else if chunking_required {
        will_modify_count.div_ceil(BULK_CHUNK_SIZE)
    } else {
        1
    };
    let undo_warning = if chunking_required {
        Some(format!(
            "Editing {will_modify_count} targets exceeds {BULK_CHUNK_THRESHOLD}: split into {chunk_count} chunks of {BULK_CHUNK_SIZE} (requires {chunk_count} Undo steps)."
        ))
    } else {
        None
    };

    Ok(ParameterBulkEditResponse {
        parameter_name: param_name,
        storage_type,
        target_scope,
        matched_count,
        will_modify_count,
        skipped_already_matching,
        skipped_read_only,
        skipped_duplicate_type_targets,
        preview_rows,
        preview_truncated,
        preview_overflow_note,
        mark_collisions,
        warnings,
        chunk_plan: BulkEditChunkPlan { chunking_required, chunk_size: BULK_CHUNK_SIZE, chunk_count, undo_warning },
    })
}

pub(crate) async fn handle_studio_revit_parameter_bulk_edit(
    State(state): State<StudioState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, (StatusCode, String)> {
    let _principal = require_studio_role(&state, &headers, Role::Viewer)?;
    let req: ParameterBulkEditRequest =
        serde_json::from_slice(&body).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid bulk-edit payload: {e}")))?;
    let resp = tokio::task::spawn_blocking(move || preview_parameter_bulk_edit_inner(req))
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("task join error: {e}")))?
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    Ok(json_no_store(&resp))
}

// ============================================================================
// #143 POST /api/studio/revit/schedule-export
// ============================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RevitScheduleExportRequest {
    pub schedule_name: String,
    pub headers: Vec<String>,
    pub rows: Vec<Vec<String>>,
    #[serde(default)]
    pub mark_column: Option<String>,
    #[serde(default)]
    pub model_element_count: Option<usize>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ScheduleColumnTotal {
    pub sum: f64,
    pub count: usize,
    pub unit: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ScheduleQualityAudit {
    pub blank_cell_count: usize,
    pub zero_or_negative_count: usize,
    pub duplicate_marks: Vec<String>,
    pub duplicate_row_count: usize,
    pub unit_mixed_columns: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ScheduleModelCrossCheck {
    pub schedule_row_count: usize,
    pub model_element_count: usize,
    pub delta: i64,
    pub explanation: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct RevitScheduleExportResponse {
    pub schedule_name: String,
    pub row_count: usize,
    pub column_count: usize,
    pub markdown_table: String,
    pub markdown_truncated: bool,
    pub csv_text: String,
    pub column_totals: BTreeMap<String, ScheduleColumnTotal>,
    pub quality_audit: ScheduleQualityAudit,
    pub model_cross_check: Option<ScheduleModelCrossCheck>,
}

fn escape_md_cell(s: &str) -> String {
    s.replace('\\', "\\\\").replace('|', "\\|").replace('\r', "").replace('\n', " ")
}

fn escape_csv_cell(s: &str) -> String {
    let ts = s.trim_start();
    let needs_formula_guard = s.starts_with(['=', '+', '@', '\t', '\r', '\n'])
        || ts.starts_with(['=', '+', '@'])
        || (ts.starts_with('-') && ts.trim().parse::<f64>().is_err());
    let guarded = if needs_formula_guard { format!("'{s}") } else { s.to_string() };
    if guarded.contains([',', '"', '\n', '\r']) { format!("\"{}\"", guarded.replace('"', "\"\"")) } else { guarded }
}

fn parse_numeric_with_unit(raw: &str) -> Option<(f64, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let bytes = trimmed.as_bytes();
    let mut i = 0usize;
    if i < bytes.len() && matches!(bytes[i], b'+' | b'-') {
        i += 1;
    }
    let mut has_digit = false;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        has_digit = true;
        i += 1;
    }
    if i < bytes.len() && bytes[i] == b'.' {
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            has_digit = true;
            i += 1;
        }
    }
    if !has_digit {
        return None;
    }
    // Optional scientific exponent only if followed by digit(s)
    if i < bytes.len() && matches!(bytes[i], b'e' | b'E') {
        let mut j = i + 1;
        if j < bytes.len() && matches!(bytes[j], b'+' | b'-') {
            j += 1;
        }
        let exp_start = j;
        while j < bytes.len() && bytes[j].is_ascii_digit() {
            j += 1;
        }
        if j > exp_start {
            i = j;
        }
    }
    let num_str = &trimmed[..i];
    let val: f64 = num_str.parse().ok()?;
    if !val.is_finite() {
        return None;
    }
    let unit = trimmed[i..].trim().to_string();
    Some((val, unit))
}

pub fn export_revit_schedule_inner(req: RevitScheduleExportRequest) -> Result<RevitScheduleExportResponse, String> {
    let schedule_name = req.schedule_name.trim().to_string();
    if schedule_name.is_empty() || schedule_name.chars().count() > 128 {
        return Err("schedule_name must be a non-empty string (<= 128 chars)".to_string());
    }
    if req.headers.is_empty() || req.headers.len() > MAX_SCHEDULE_HEADERS {
        return Err(format!("headers must contain 1..={MAX_SCHEDULE_HEADERS} column names"));
    }
    if req.rows.len() > MAX_SCHEDULE_ROWS {
        return Err(format!("rows exceeds maximum of {MAX_SCHEDULE_ROWS}"));
    }
    if let Some(cnt) = req.model_element_count
        && cnt > MAX_MODEL_ELEMENT_COUNT
    {
        return Err(format!("model_element_count exceeds maximum of {MAX_MODEL_ELEMENT_COUNT}"));
    }
    for h in &req.headers {
        check_str_cap("headers[]", h, MAX_NAME_CHARS)?;
    }
    if let Some(ref mc) = req.mark_column {
        check_str_cap("mark_column", mc, MAX_NAME_CHARS)?;
    }

    let col_count = req.headers.len();
    for (idx, row) in req.rows.iter().enumerate() {
        if row.len() != col_count {
            return Err(format!("row {} has {} cells, expected {} to match headers", idx, row.len(), col_count));
        }
        for cell in row {
            check_str_cap("rows[][]", cell, MAX_SCHEDULE_CELL_CHARS)?;
        }
    }

    let mark_col_idx = if let Some(ref mc) = req.mark_column {
        let mc_t = mc.trim();
        if mc_t.is_empty() {
            None
        } else {
            let pos = req
                .headers
                .iter()
                .position(|h| h.trim().eq_ignore_ascii_case(mc_t))
                .ok_or_else(|| "mark_column not found in headers".to_string())?;
            Some(pos)
        }
    } else {
        None
    };

    // 1. Markdown table (capped at 40 rows)
    let mut md_lines: Vec<String> = Vec::new();
    md_lines.push(format!("| {} |", req.headers.iter().map(|h| escape_md_cell(h)).collect::<Vec<_>>().join(" | ")));
    md_lines.push(format!("| {} |", vec!["---"; col_count].join(" | ")));
    let md_cap = req.rows.len().min(SCHEDULE_MD_ROW_CAP);
    for row in &req.rows[..md_cap] {
        md_lines.push(format!("| {} |", row.iter().map(|c| escape_md_cell(c)).collect::<Vec<_>>().join(" | ")));
    }
    let markdown_truncated = req.rows.len() > SCHEDULE_MD_ROW_CAP;
    if markdown_truncated {
        md_lines.push(format!("\n_Showing first {SCHEDULE_MD_ROW_CAP} of {} rows (truncated; full data in csv_text)._", req.rows.len()));
    }
    let markdown_table = md_lines.join("\n");

    // 2. RFC 4180 CSV
    let mut csv_lines: Vec<String> = Vec::with_capacity(req.rows.len().saturating_add(1));
    csv_lines.push(req.headers.iter().map(|h| escape_csv_cell(h)).collect::<Vec<_>>().join(","));
    for row in &req.rows {
        csv_lines.push(row.iter().map(|c| escape_csv_cell(c)).collect::<Vec<_>>().join(","));
    }
    let csv_text = csv_lines.join("\r\n");

    // 3. Column totals (only when ALL rows parse cleanly AND share a single unit) + quality audit
    let mut column_totals: BTreeMap<String, ScheduleColumnTotal> = BTreeMap::new();
    let mut unit_mixed_columns: Vec<String> = Vec::new();
    let mut blank_cell_count: usize = 0;
    let mut zero_or_negative_count: usize = 0;
    let mut seen_rows: BTreeSet<&[String]> = BTreeSet::new();
    let mut duplicate_row_count: usize = 0;
    let mut mark_counts: BTreeMap<String, usize> = BTreeMap::new();

    for row in &req.rows {
        if !seen_rows.insert(row.as_slice()) {
            duplicate_row_count = duplicate_row_count.saturating_add(1);
        }
        for cell in row {
            if cell.trim().is_empty() {
                blank_cell_count = blank_cell_count.saturating_add(1);
            } else if let Some((v, _)) = parse_numeric_with_unit(cell)
                && v <= 0.0
            {
                zero_or_negative_count = zero_or_negative_count.saturating_add(1);
            }
        }
        if let Some(m_idx) = mark_col_idx {
            let mv = row[m_idx].trim();
            if !mv.is_empty() {
                *mark_counts.entry(mv.to_string()).or_insert(0) += 1;
            }
        }
    }

    if !req.rows.is_empty() {
        for (c_idx, header) in req.headers.iter().enumerate() {
            let mut all_numeric = true;
            let mut units: BTreeSet<String> = BTreeSet::new();
            let mut sum = 0.0_f64;
            for row in &req.rows {
                if let Some((v, u)) = parse_numeric_with_unit(&row[c_idx]) {
                    sum += v;
                    units.insert(u);
                } else {
                    all_numeric = false;
                    break;
                }
            }
            if all_numeric {
                if units.len() == 1 {
                    if sum.is_finite() {
                        let unit = units.into_iter().next().unwrap_or_default();
                        let scaled = sum * 1_000_000.0;
                        let rounded = if scaled.is_finite() { scaled.round() / 1_000_000.0 } else { sum };
                        column_totals.insert(header.clone(), ScheduleColumnTotal { sum: rounded, count: req.rows.len(), unit });
                    }
                } else if units.len() > 1 {
                    unit_mixed_columns.push(header.clone());
                }
            }
        }
    }

    let duplicate_marks: Vec<String> = mark_counts.into_iter().filter_map(|(k, c)| if c > 1 { Some(k) } else { None }).collect();

    let model_cross_check = req.model_element_count.map(|model_cnt| {
        let sched_cnt = req.rows.len();
        let delta = (sched_cnt as i64).saturating_sub(model_cnt as i64);
        let explanation = if delta == 0 {
            "Schedule row count matches model element count exactly.".to_string()
        } else if delta < 0 {
            format!(
                "Schedule has {} fewer row(s) than model elements: likely due to schedule filters, phase filters, or grouped rows with 'Itemize every instance' disabled.",
                delta.unsigned_abs()
            )
        } else {
            format!(
                "Schedule has {delta} more row(s) than local model elements: likely includes linked-model elements or nested shared families."
            )
        };
        ScheduleModelCrossCheck {
            schedule_row_count: sched_cnt,
            model_element_count: model_cnt,
            delta,
            explanation,
        }
    });

    Ok(RevitScheduleExportResponse {
        schedule_name,
        row_count: req.rows.len(),
        column_count: col_count,
        markdown_table,
        markdown_truncated,
        csv_text,
        column_totals,
        quality_audit: ScheduleQualityAudit {
            blank_cell_count,
            zero_or_negative_count,
            duplicate_marks,
            duplicate_row_count,
            unit_mixed_columns,
        },
        model_cross_check,
    })
}

pub(crate) async fn handle_studio_revit_schedule_export(
    State(state): State<StudioState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, (StatusCode, String)> {
    let _principal = require_studio_role(&state, &headers, Role::Viewer)?;
    let req: RevitScheduleExportRequest =
        serde_json::from_slice(&body).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid schedule-export payload: {e}")))?;
    let resp = tokio::task::spawn_blocking(move || export_revit_schedule_inner(req))
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("task join error: {e}")))?
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    Ok(json_no_store(&resp))
}

// ============================================================================
// #144 POST /api/studio/revit/walls-from-description
// ============================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WallSegmentInput {
    pub start: [f64; 2],
    pub end: [f64; 2],
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WallsFromDescriptionRequest {
    pub shape: String,
    pub unit: String,
    #[serde(default)]
    pub width: Option<f64>,
    #[serde(default)]
    pub depth: Option<f64>,
    #[serde(default)]
    pub wing_width: Option<f64>,
    #[serde(default)]
    pub wing_depth: Option<f64>,
    pub height: f64,
    #[serde(default)]
    pub thickness: Option<f64>,
    #[serde(default)]
    pub origin_x: Option<f64>,
    #[serde(default)]
    pub origin_y: Option<f64>,
    #[serde(default)]
    pub level: Option<String>,
    #[serde(default)]
    pub wall_type: Option<String>,
    #[serde(default)]
    pub segments: Vec<WallSegmentInput>,
    #[serde(default)]
    pub has_curved_walls: bool,
    #[serde(default)]
    pub has_openings: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct PlannedWallSegment {
    pub index: usize,
    pub start_m: [f64; 2],
    pub end_m: [f64; 2],
    pub length_m: f64,
    pub height_m: f64,
    pub thickness_m: f64,
    pub level: String,
    pub wall_type: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct WallsFromDescriptionResponse {
    pub shape: String,
    pub unit: String,
    pub unit_to_meters: f64,
    pub wall_count: usize,
    pub is_closed_loop: bool,
    pub total_length_m: f64,
    pub enclosed_area_m2: Option<f64>,
    pub self_intersection_count: usize,
    pub open_gap_count: usize,
    pub walls: Vec<PlannedWallSegment>,
    pub notes: Vec<String>,
}

fn unit_scale_to_m(unit: &str) -> Result<f64, String> {
    match unit.trim().to_ascii_lowercase().as_str() {
        "mm" => Ok(0.001),
        "cm" => Ok(0.01),
        "m" => Ok(1.0),
        "ft" => Ok(0.3048),
        "in" => Ok(0.0254),
        _ => Err("unsupported unit (expected mm|cm|m|ft|in)".to_string()),
    }
}

fn dist2d(a: [f64; 2], b: [f64; 2]) -> f64 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

fn orient2d(a: [f64; 2], b: [f64; 2], c: [f64; 2]) -> f64 {
    (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
}

fn on_segment(a: [f64; 2], b: [f64; 2], p: [f64; 2], eps: f64) -> bool {
    p[0] >= a[0].min(b[0]) - eps && p[0] <= a[0].max(b[0]) + eps && p[1] >= a[1].min(b[1]) - eps && p[1] <= a[1].max(b[1]) + eps
}

fn segments_intersect(a: [f64; 2], b: [f64; 2], c: [f64; 2], d: [f64; 2]) -> bool {
    let eps = 1e-6;
    let o1 = orient2d(a, b, c);
    let o2 = orient2d(a, b, d);
    let o3 = orient2d(c, d, a);
    let o4 = orient2d(c, d, b);
    if ((o1 > eps && o2 < -eps) || (o1 < -eps && o2 > eps)) && ((o3 > eps && o4 < -eps) || (o3 < -eps && o4 > eps)) {
        return true;
    }
    (o1.abs() <= eps && on_segment(a, b, c, eps))
        || (o2.abs() <= eps && on_segment(a, b, d, eps))
        || (o3.abs() <= eps && on_segment(c, d, a, eps))
        || (o4.abs() <= eps && on_segment(c, d, b, eps))
}

fn round6(v: f64) -> f64 {
    (v * 1_000_000.0).round() / 1_000_000.0
}

pub fn plan_walls_from_description_inner(req: WallsFromDescriptionRequest) -> Result<WallsFromDescriptionResponse, String> {
    let shape = req.shape.trim().to_ascii_lowercase();
    if !matches!(shape.as_str(), "rectangle" | "l_shape" | "u_shape" | "segments") {
        return Err("unsupported shape (expected rectangle|l_shape|u_shape|segments)".to_string());
    }
    let unit_norm = req.unit.trim().to_ascii_lowercase();
    let scale = unit_scale_to_m(&unit_norm)?;

    if !req.height.is_finite() {
        return Err("height must be finite".to_string());
    }
    let height_m = req.height * scale;
    if !(MIN_WALL_HEIGHT_M..=MAX_WALL_HEIGHT_M).contains(&height_m) {
        return Err(format!("height ({height_m:.4} m) must be within {MIN_WALL_HEIGHT_M}..={MAX_WALL_HEIGHT_M} m"));
    }

    let thickness_m = match req.thickness {
        Some(t) => {
            if !t.is_finite() {
                return Err("thickness must be finite".to_string());
            }
            let tm = t * scale;
            if !(MIN_WALL_THICKNESS_M..=MAX_WALL_THICKNESS_M).contains(&tm) {
                return Err(format!("thickness ({tm:.4} m) must be within {MIN_WALL_THICKNESS_M}..={MAX_WALL_THICKNESS_M} m"));
            }
            tm
        }
        None => 0.2,
    };

    let ox = req.origin_x.unwrap_or(0.0) * scale;
    let oy = req.origin_y.unwrap_or(0.0) * scale;
    if !ox.is_finite() || !oy.is_finite() || ox.abs() > MAX_WALL_COORD_M || oy.abs() > MAX_WALL_COORD_M {
        return Err(format!("origin coordinates must be finite and within +/-{MAX_WALL_COORD_M} m"));
    }

    if let Some(ref lvl) = req.level {
        check_str_cap("level", lvl, MAX_NAME_CHARS)?;
    }
    if let Some(ref wt) = req.wall_type {
        check_str_cap("wall_type", wt, MAX_NAME_CHARS)?;
    }
    let level = req.level.as_deref().map(str::trim).filter(|s| !s.is_empty()).unwrap_or("Level 1").to_string();
    let wall_type = req.wall_type.as_deref().map(str::trim).filter(|s| !s.is_empty()).unwrap_or("Generic - 200mm").to_string();

    let raw_pairs: Vec<([f64; 2], [f64; 2])> = match shape.as_str() {
        "rectangle" => {
            let w = req.width.ok_or_else(|| "rectangle requires 'width'".to_string())? * scale;
            let d = req.depth.ok_or_else(|| "rectangle requires 'depth'".to_string())? * scale;
            if !w.is_finite() || !d.is_finite() || w < MIN_WALL_LENGTH_M || d < MIN_WALL_LENGTH_M {
                return Err("rectangle width and depth must be finite and >= 0.01 m".to_string());
            }
            let pts = [[ox, oy], [ox + w, oy], [ox + w, oy + d], [ox, oy + d]];
            vec![(pts[0], pts[1]), (pts[1], pts[2]), (pts[2], pts[3]), (pts[3], pts[0])]
        }
        "l_shape" => {
            let w = req.width.ok_or_else(|| "l_shape requires 'width'".to_string())? * scale;
            let d = req.depth.ok_or_else(|| "l_shape requires 'depth'".to_string())? * scale;
            let ww = req.wing_width.ok_or_else(|| "l_shape requires 'wing_width'".to_string())? * scale;
            let wd = req.wing_depth.ok_or_else(|| "l_shape requires 'wing_depth'".to_string())? * scale;
            if !w.is_finite()
                || !d.is_finite()
                || !ww.is_finite()
                || !wd.is_finite()
                || ww < MIN_WALL_LENGTH_M
                || wd < MIN_WALL_LENGTH_M
                || ww >= w - MIN_WALL_LENGTH_M
                || wd >= d - MIN_WALL_LENGTH_M
            {
                return Err("l_shape requires 0.01m <= wing_width < width and 0.01m <= wing_depth < depth".to_string());
            }
            let pts = [[ox, oy], [ox + w, oy], [ox + w, oy + wd], [ox + ww, oy + wd], [ox + ww, oy + d], [ox, oy + d]];
            vec![(pts[0], pts[1]), (pts[1], pts[2]), (pts[2], pts[3]), (pts[3], pts[4]), (pts[4], pts[5]), (pts[5], pts[0])]
        }
        "u_shape" => {
            let w = req.width.ok_or_else(|| "u_shape requires 'width'".to_string())? * scale;
            let d = req.depth.ok_or_else(|| "u_shape requires 'depth'".to_string())? * scale;
            let ww = req.wing_width.ok_or_else(|| "u_shape requires 'wing_width'".to_string())? * scale;
            let wd = req.wing_depth.ok_or_else(|| "u_shape requires 'wing_depth'".to_string())? * scale;
            if !w.is_finite()
                || !d.is_finite()
                || !ww.is_finite()
                || !wd.is_finite()
                || ww < MIN_WALL_LENGTH_M
                || wd < MIN_WALL_LENGTH_M
                || 2.0 * ww >= w - MIN_WALL_LENGTH_M
                || wd >= d - MIN_WALL_LENGTH_M
            {
                return Err("u_shape requires 2*wing_width < width and wing_depth < depth".to_string());
            }
            let pts = [
                [ox, oy],
                [ox + w, oy],
                [ox + w, oy + d],
                [ox + w - ww, oy + d],
                [ox + w - ww, oy + wd],
                [ox + ww, oy + wd],
                [ox + ww, oy + d],
                [ox, oy + d],
            ];
            vec![
                (pts[0], pts[1]),
                (pts[1], pts[2]),
                (pts[2], pts[3]),
                (pts[3], pts[4]),
                (pts[4], pts[5]),
                (pts[5], pts[6]),
                (pts[6], pts[7]),
                (pts[7], pts[0]),
            ]
        }
        "segments" => {
            if req.segments.is_empty() || req.segments.len() > MAX_WALL_SEGMENTS {
                return Err(format!("segments shape requires 1..={MAX_WALL_SEGMENTS} segments"));
            }
            let mut out = Vec::with_capacity(req.segments.len());
            for (idx, seg) in req.segments.iter().enumerate() {
                let s = [ox + seg.start[0] * scale, oy + seg.start[1] * scale];
                let e = [ox + seg.end[0] * scale, oy + seg.end[1] * scale];
                if !s[0].is_finite() || !s[1].is_finite() || !e[0].is_finite() || !e[1].is_finite() {
                    return Err(format!("segment {idx} contains non-finite coordinates"));
                }
                if s[0].abs() > MAX_WALL_COORD_M
                    || s[1].abs() > MAX_WALL_COORD_M
                    || e[0].abs() > MAX_WALL_COORD_M
                    || e[1].abs() > MAX_WALL_COORD_M
                {
                    return Err(format!("segment {idx} exceeds +/-{MAX_WALL_COORD_M} m coordinate bound"));
                }
                if dist2d(s, e) < MIN_WALL_LENGTH_M {
                    return Err(format!("segment {idx} length is below {MIN_WALL_LENGTH_M} m"));
                }
                out.push((s, e));
            }
            out
        }
        _ => unreachable!(),
    };

    for (idx, (s, e)) in raw_pairs.iter().enumerate() {
        if !s[0].is_finite()
            || !s[1].is_finite()
            || !e[0].is_finite()
            || !e[1].is_finite()
            || s[0].abs() > MAX_WALL_COORD_M
            || s[1].abs() > MAX_WALL_COORD_M
            || e[0].abs() > MAX_WALL_COORD_M
            || e[1].abs() > MAX_WALL_COORD_M
        {
            return Err(format!("wall {idx} exceeds +/-{MAX_WALL_COORD_M} m coordinate bound"));
        }
    }

    let mut open_gap_count: usize = 0;
    for i in 0..raw_pairs.len() {
        let next = (i + 1) % raw_pairs.len();
        if dist2d(raw_pairs[i].1, raw_pairs[next].0) > 1e-4 {
            open_gap_count = open_gap_count.saturating_add(1);
        }
    }
    let is_closed_loop = raw_pairs.len() >= 3 && open_gap_count == 0;

    let mut self_intersection_count: usize = 0;
    for i in 0..raw_pairs.len() {
        for j in (i + 2)..raw_pairs.len() {
            if is_closed_loop && i == 0 && j + 1 == raw_pairs.len() {
                continue;
            }
            if segments_intersect(raw_pairs[i].0, raw_pairs[i].1, raw_pairs[j].0, raw_pairs[j].1) {
                self_intersection_count = self_intersection_count.saturating_add(1);
            }
        }
    }

    let mut total_length_m = 0.0_f64;
    let mut walls = Vec::with_capacity(raw_pairs.len());
    for (idx, (s, e)) in raw_pairs.iter().enumerate() {
        let len = dist2d(*s, *e);
        total_length_m += len;
        walls.push(PlannedWallSegment {
            index: idx,
            start_m: [round6(s[0]), round6(s[1])],
            end_m: [round6(e[0]), round6(e[1])],
            length_m: round6(len),
            height_m: round6(height_m),
            thickness_m: round6(thickness_m),
            level: level.clone(),
            wall_type: wall_type.clone(),
        });
    }

    let enclosed_area_m2 = if is_closed_loop && self_intersection_count == 0 {
        let mut shoelace = 0.0_f64;
        for (s, e) in &raw_pairs {
            shoelace += s[0] * e[1] - e[0] * s[1];
        }
        Some(round6(0.5 * shoelace.abs()))
    } else {
        None
    };

    let mut notes: Vec<String> = Vec::new();
    if req.has_curved_walls {
        notes.push("Curved walls requested: straight-wall planner only emits linear segments; author arcs via /api/studio/geometry/arc-3pt or curved-wall tools.".to_string());
    }
    if req.has_openings {
        notes.push("Openings requested: place hosted doors/windows after creating the straight wall segments.".to_string());
    }
    if self_intersection_count > 0 {
        notes.push(format!("{self_intersection_count} self-intersecting wall pair(s) detected; enclosed area omitted."));
    }

    Ok(WallsFromDescriptionResponse {
        shape,
        unit: unit_norm,
        unit_to_meters: scale,
        wall_count: walls.len(),
        is_closed_loop,
        total_length_m: round6(total_length_m),
        enclosed_area_m2,
        self_intersection_count,
        open_gap_count,
        walls,
        notes,
    })
}

pub(crate) async fn handle_studio_revit_walls_from_description(
    State(state): State<StudioState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, (StatusCode, String)> {
    let _principal = require_studio_role(&state, &headers, Role::Viewer)?;
    let req: WallsFromDescriptionRequest =
        serde_json::from_slice(&body).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid walls payload: {e}")))?;
    let resp = tokio::task::spawn_blocking(move || plan_walls_from_description_inner(req))
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("task join error: {e}")))?
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    Ok(json_no_store(&resp))
}
