//! Wave 20: Revit Model Health & Parameter Fill Audit (`s81/Autodesk--mcp`),
//! buildingSMART 5-Stage IFC Validation Pipeline (`Impertio-Studio/IFC-Claude-Skill-Package`),
//! and IDS 1.0 -> BCF 2.1/3.0 Coordination Export (MCP Tools 391-394).
//!
//! Pure-Rust, `#![forbid(unsafe_code)]`, fail-closed, bounded-resource implementation.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode},
};
use revcraft_cloud_workshare::Role;
use revcraft_rvt_writer::{CategoryId, ParameterValue};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::ids::{IdsDocument, audit_ifc4_against_ids, preset_ids_document, validate_ids_document};
use crate::{StudioState, require_studio_role};

pub const MAX_5STAGE_IFC_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_5STAGE_ENTITIES: usize = 100_000;
pub const MAX_5STAGE_FINDINGS: usize = 500;
pub const MAX_PARAM_FILL_CATEGORIES: usize = 64;
pub const MAX_PARAM_FILL_PARAMS: usize = 64;
pub const MAX_PARAM_NAME_LEN: usize = 128;
pub const MAX_MISSING_IDS_PER_PARAM: usize = 100;
pub const MAX_BCF_TOPICS: usize = 500;
pub const DEFAULT_BCF_TOPICS: usize = 200;

fn bad_req(msg: impl Into<String>) -> (StatusCode, String) {
    (StatusCode::BAD_REQUEST, msg.into())
}

fn truncate_utf8(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn utc_iso8601_now() -> String {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let days = (secs / 86_400) as i64;
    let sod = secs % 86_400;
    let hour = sod / 3_600;
    let min = (sod % 3_600) / 60;
    let sec = sod % 60;
    // Howard Hinnant civil_from_days algorithm (UTC Gregorian)
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{min:02}:{sec:02}Z")
}

fn category_display_name(cat: CategoryId) -> &'static str {
    match cat {
        CategoryId::Level => "Levels",
        CategoryId::Wall => "Walls",
        CategoryId::Door => "Doors",
        CategoryId::Window => "Windows",
        CategoryId::Floor => "Floors",
        CategoryId::Ceiling => "Ceilings",
        CategoryId::Roof => "Roofs",
        CategoryId::Column => "Columns",
        CategoryId::StructuralColumn => "Structural Columns",
        CategoryId::Room => "Rooms",
        CategoryId::Beam => "Beams",
        CategoryId::StructuralFoundation => "Structural Foundations",
        CategoryId::Duct => "Ducts",
        CategoryId::CableTray => "Cable Trays",
        CategoryId::Pipe => "Pipes",
        CategoryId::CurtainPanel => "Curtain Panels",
        CategoryId::CurtainWallMullion => "Curtain Wall Mullions",
        CategoryId::Stair => "Stairs",
        CategoryId::StairRun => "Stair Runs",
        CategoryId::StairLanding => "Stair Landings",
        CategoryId::StairSupport => "Stair Supports",
        CategoryId::Railing => "Railings",
        CategoryId::PipeFitting => "Pipe Fittings",
        CategoryId::DuctFitting => "Duct Fittings",
        CategoryId::CableTrayFitting => "Cable Tray Fittings",
        CategoryId::AirTerminal => "Air Terminals",
        CategoryId::Sprinkler => "Sprinklers",
        CategoryId::MechanicalEquipment => "Mechanical Equipment",
        CategoryId::ElectricalEquipment => "Electrical Equipment",
        CategoryId::PlumbingFixture => "Plumbing Fixtures",
        CategoryId::Grid => "Grids",
        CategoryId::View => "Views",
        CategoryId::Sheet => "Sheets",
        CategoryId::Viewport => "Viewports",
        CategoryId::Material => "Materials",
        CategoryId::GenericModel => "Generic Models",
        CategoryId::Furniture => "Furniture",
        CategoryId::Casework => "Casework",
        CategoryId::LightingFixture => "Lighting Fixtures",
        CategoryId::Schedule => "Schedules",
        CategoryId::Dimension => "Dimensions",
        CategoryId::Rebar => "Structural Rebar",
        CategoryId::Topography => "Topography",
        CategoryId::BuildingPad => "Building Pads",
        CategoryId::RvtLink => "RVT Links",
        CategoryId::MepSpace => "MEP Spaces",
        _ => "Other",
    }
}

fn category_matches_filter(cat: CategoryId, filter_lower: &str) -> bool {
    let display = category_display_name(cat).to_ascii_lowercase();
    let debug = format!("{cat:?}").to_ascii_lowercase();
    display == filter_lower || debug == filter_lower || display.trim_end_matches('s') == filter_lower.trim_end_matches('s')
}

// ============================================================================
// 1. Revit Model Health Audit (GET /api/studio/audit/revit-health)
// ============================================================================

#[derive(Debug, Clone, Serialize)]
pub struct LevelHealthSummary {
    pub id: u32,
    pub name: String,
    pub elevation_feet: f64,
    pub building_story: bool,
    pub element_count: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct ModelHealthFinding {
    pub severity: &'static str,
    pub code: &'static str,
    pub category: &'static str,
    pub count: usize,
    pub message: String,
    pub remediation: &'static str,
}

#[derive(Debug, Clone, Serialize)]
pub struct ModelHealthReport {
    pub audit_standard: &'static str,
    pub total_elements: usize,
    pub placed_elements: usize,
    pub unplaced_elements: usize,
    pub counts_by_category: BTreeMap<String, usize>,
    pub levels: Vec<LevelHealthSummary>,
    pub views_total: usize,
    pub sheets_total: usize,
    pub unplaced_views_count: usize,
    pub links_total: usize,
    pub unloaded_links_count: usize,
    pub unused_family_types_count: usize,
    pub rooms_total: usize,
    pub unbounded_rooms_count: usize,
    pub missing_mark_count: usize,
    pub missing_material_count: usize,
    pub health_score: u8,
    pub findings: Vec<ModelHealthFinding>,
}

pub fn compute_model_health(state: &StudioState) -> Result<ModelHealthReport, (StatusCode, String)> {
    // Snapshot needed fields under read locks, then drop locks immediately.
    let (
        levels_raw,
        elements_raw,
        referenced_by_placed,
        registered_symbols,
        writer_mark_ids,
        views_total,
        writer_sheets_count,
        writer_placed_view_ids,
        writer_links_count,
        writer_unpinned_links,
    ) = {
        let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "studio writer lock poisoned".to_string()))?;
        let levels_raw: Vec<(u32, String, f64, bool)> =
            w.levels.iter().map(|l| (l.id, l.name.clone(), l.elevation_feet, l.building_story)).collect();
        let elements_raw: Vec<(u32, CategoryId, bool)> = w.elements.iter().map(|e| (e.id, e.category, e.placed)).collect();
        let referenced_by_placed: BTreeSet<u32> =
            w.elements.iter().filter(|e| e.placed).flat_map(|e| e.refs.iter().filter_map(|&r| u32::try_from(r).ok())).collect();
        let registered_symbols: BTreeSet<u32> = w.symbol_names.iter().map(|s| s.symbol_id).collect();
        let mut writer_mark_ids = BTreeSet::new();
        for p in &w.parameters {
            if p.name.eq_ignore_ascii_case("Mark") {
                let non_empty = match &p.value {
                    revcraft_rvt_writer::ParameterValue::Text(s) => !s.trim().is_empty(),
                    _ => true,
                };
                if non_empty {
                    writer_mark_ids.insert(p.element_id);
                }
            }
        }
        let views_total = w.views.len();
        let writer_sheets_count = w.sheets.len();
        let mut placed_views = BTreeSet::new();
        for s in &w.sheets {
            for vp in &s.viewports {
                placed_views.insert(vp.view_id);
            }
        }
        let writer_links_count = w.rvt_links.len();
        let writer_unpinned_links = w.rvt_links.iter().filter(|l| !l.pinned).count();
        (
            levels_raw,
            elements_raw,
            referenced_by_placed,
            registered_symbols,
            writer_mark_ids,
            views_total,
            writer_sheets_count,
            placed_views,
            writer_links_count,
            writer_unpinned_links,
        )
    };

    let (
        catalog_family_ids,
        used_type_ids,
        element_level_names,
        missing_mark_ids,
        element_material_ids,
        room_areas,
        catalog_sheets_count,
        catalog_links_total,
        catalog_unloaded_links,
    ) = {
        let c = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "studio catalog lock poisoned".to_string()))?;
        let family_ids: BTreeSet<u32> = c.families.keys().copied().collect();
        let mut used_types = BTreeSet::new();
        let mut level_names: BTreeMap<u32, String> = BTreeMap::new();
        let mut has_mark: BTreeSet<u32> = BTreeSet::new();
        for (&eid, meta) in &c.element_meta {
            if let Some(tid) = meta.type_id {
                used_types.insert(tid);
            }
            if !meta.level_name.trim().is_empty() {
                level_names.insert(eid, meta.level_name.clone());
            }
            if !meta.mark.trim().is_empty() {
                has_mark.insert(eid);
            }
        }
        let mat_ids: BTreeSet<u32> = c.element_materials.keys().copied().collect();
        let room_areas: BTreeMap<u32, f64> = c.room_geometry.iter().map(|(&id, g)| (id, g.area_m2)).collect();
        let sheets_count = c.sheets.len();
        let links_total = c.linked_models.len();
        let unloaded_links = c.linked_models.values().filter(|l| !l.loaded).count();
        (family_ids, used_types, level_names, has_mark, mat_ids, room_areas, sheets_count, links_total, unloaded_links)
    };

    let total_elements = elements_raw.len();
    let placed_elements = elements_raw.iter().filter(|(_, _, p)| *p).count();
    let unplaced_elements = elements_raw
        .iter()
        .filter(|&&(eid, cat, placed)| {
            if placed {
                return false;
            }
            let is_active_shared_symbol = registered_symbols.contains(&eid)
                && (referenced_by_placed.contains(&eid) || matches!(cat, CategoryId::Stair | CategoryId::Railing));
            !is_active_shared_symbol
        })
        .count();

    let mut counts_by_category: BTreeMap<String, usize> = BTreeMap::new();
    let mut level_elem_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut rooms_total = 0usize;
    let mut unbounded_rooms_count = 0usize;
    let mut missing_mark_count = 0usize;
    let mut missing_material_count = 0usize;

    for &(eid, cat, _placed) in &elements_raw {
        let cat_name = category_display_name(cat);
        *counts_by_category.entry(cat_name.to_string()).or_insert(0) += 1;

        if let Some(lvl) = element_level_names.get(&eid) {
            *level_elem_counts.entry(lvl.clone()).or_insert(0) += 1;
        }
        if matches!(
            cat,
            CategoryId::Wall
                | CategoryId::Door
                | CategoryId::Window
                | CategoryId::Floor
                | CategoryId::Roof
                | CategoryId::Column
                | CategoryId::StructuralColumn
                | CategoryId::Beam
        ) {
            if !missing_mark_ids.contains(&eid) && !writer_mark_ids.contains(&eid) {
                missing_mark_count += 1;
            }
            if !element_material_ids.contains(&eid) {
                missing_material_count += 1;
            }
        }
        if cat == CategoryId::Room {
            rooms_total += 1;
            let area = room_areas.get(&eid).copied().unwrap_or(0.0);
            if area <= 0.0 || !area.is_finite() {
                unbounded_rooms_count += 1;
            }
        }
    }

    let levels: Vec<LevelHealthSummary> = levels_raw
        .into_iter()
        .map(|(id, name, elevation_feet, building_story)| {
            let element_count = level_elem_counts.get(&name).copied().unwrap_or(0);
            LevelHealthSummary { id, name, elevation_feet, building_story, element_count }
        })
        .collect();

    let sheets_total = writer_sheets_count.max(catalog_sheets_count);
    let unplaced_views_count = views_total.saturating_sub(writer_placed_view_ids.len());
    let links_total = writer_links_count + catalog_links_total;
    let unloaded_links_count = catalog_unloaded_links;
    let unused_family_types_count = catalog_family_ids.difference(&used_type_ids).count();

    let mut findings = Vec::new();
    let mut penalty: u32 = 0;

    if unplaced_elements > 0 {
        penalty += 10;
        findings.push(ModelHealthFinding {
            severity: "warning",
            code: "UNPLACED_ELEMENTS",
            category: "Elements",
            count: unplaced_elements,
            message: format!("{unplaced_elements} model element(s) are marked unplaced."),
            remediation: "Review unplaced elements and either place them on a valid level or purge them.",
        });
    }
    if unbounded_rooms_count > 0 {
        penalty += 15;
        findings.push(ModelHealthFinding {
            severity: "error",
            code: "UNBOUNDED_ROOMS",
            category: "Rooms",
            count: unbounded_rooms_count,
            message: format!("{unbounded_rooms_count} of {rooms_total} room(s) have zero or unbounded area."),
            remediation: "Close room-bounding wall loops or run room detection before issuing schedules.",
        });
    }
    if unused_family_types_count > 0 {
        penalty += 5;
        findings.push(ModelHealthFinding {
            severity: "info",
            code: "UNUSED_FAMILY_TYPES",
            category: "Families",
            count: unused_family_types_count,
            message: format!("{unused_family_types_count} catalog family type(s) have zero placed instances."),
            remediation: "Purge unused family types before milestone submittal to reduce model bloat.",
        });
    }
    if unplaced_views_count > 0 {
        penalty += 5;
        findings.push(ModelHealthFinding {
            severity: "info",
            code: "UNPLACED_VIEWS",
            category: "Views",
            count: unplaced_views_count,
            message: format!("{unplaced_views_count} of {views_total} view(s) are not placed on any sheet."),
            remediation: "Place working views on sheets or archive temporary coordination views.",
        });
    }
    if unloaded_links_count > 0 {
        penalty += 10;
        findings.push(ModelHealthFinding {
            severity: "warning",
            code: "UNLOADED_LINKS",
            category: "Links",
            count: unloaded_links_count,
            message: format!("{unloaded_links_count} linked model(s) are currently unloaded."),
            remediation: "Reload or repath broken RVT/IFC links before coordination clash runs.",
        });
    }
    if writer_unpinned_links > 0 {
        penalty += 5;
        findings.push(ModelHealthFinding {
            severity: "warning",
            code: "UNPINNED_LINKS",
            category: "Links",
            count: writer_unpinned_links,
            message: format!("{writer_unpinned_links} RVT link(s) are unpinned."),
            remediation: "Pin all linked discipline models to prevent accidental coordinate drift.",
        });
    }
    if missing_mark_count > 0 {
        penalty += 10;
        findings.push(ModelHealthFinding {
            severity: "warning",
            code: "MISSING_ELEMENT_MARKS",
            category: "Documentation",
            count: missing_mark_count,
            message: format!("{missing_mark_count} primary building element(s) are missing a Mark value."),
            remediation: "Populate Mark values on walls, doors, windows, slabs, and structural members.",
        });
    }
    if missing_material_count > 0 {
        penalty += 10;
        findings.push(ModelHealthFinding {
            severity: "warning",
            code: "MISSING_ELEMENT_MATERIALS",
            category: "Materials",
            count: missing_material_count,
            message: format!("{missing_material_count} primary building element(s) have no assigned material."),
            remediation: "Assign materials via Studio catalog or compound assemblies for IFC4/QTO parity.",
        });
    }

    let health_score = 100u8.saturating_sub(u8::try_from(penalty.min(100)).unwrap_or(100));

    Ok(ModelHealthReport {
        audit_standard: "revit-model-audit-v1",
        total_elements,
        placed_elements,
        unplaced_elements,
        counts_by_category,
        levels,
        views_total,
        sheets_total,
        unplaced_views_count,
        links_total,
        unloaded_links_count,
        unused_family_types_count,
        rooms_total,
        unbounded_rooms_count,
        missing_mark_count,
        missing_material_count,
        health_score,
        findings,
    })
}

pub async fn api_model_health(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<ModelHealthReport>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let report = tokio::task::spawn_blocking(move || compute_model_health(&state))
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("model-health task failed: {e}")))??;
    Ok(Json(report))
}

pub async fn mcp_model_health(state: &StudioState) -> Result<Value, (StatusCode, String)> {
    let state_owned = state.clone();
    let report = tokio::task::spawn_blocking(move || compute_model_health(&state_owned))
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("model-health task failed: {e}")))??;
    serde_json::to_value(report).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
}

// ============================================================================
// 2. Parameter Fill-Rate Audit (POST /api/studio/audit/parameter-fill)
// ============================================================================

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ParameterFillRequest {
    #[serde(default)]
    pub categories: Option<Vec<String>>,
    #[serde(default)]
    pub parameters: Option<Vec<String>>,
    #[serde(default)]
    pub include_missing_ids: Option<bool>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ParameterFillMetric {
    pub parameter: String,
    pub filled_count: usize,
    pub missing_count: usize,
    pub fill_rate_pct: f64,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sample_missing_element_ids: Vec<u32>,
    pub truncated_missing: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct CategoryParameterFill {
    pub category: String,
    pub element_count: usize,
    pub parameters: Vec<ParameterFillMetric>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ParameterFillReport {
    pub audit_standard: &'static str,
    pub checked_elements: usize,
    pub parameters_checked: Vec<String>,
    pub overall_fill_rate_pct: f64,
    pub categories: Vec<CategoryParameterFill>,
}

fn param_value_is_filled(val: &ParameterValue) -> bool {
    match val {
        ParameterValue::Text(s) => !s.trim().is_empty(),
        ParameterValue::Number(v)
        | ParameterValue::LengthMeters(v)
        | ParameterValue::AreaSqMeters(v)
        | ParameterValue::VolumeCuMeters(v) => v.is_finite(),
        ParameterValue::Integer(_) | ParameterValue::YesNo(_) | ParameterValue::ElementRef(_) => true,
    }
}

pub fn compute_parameter_fill(state: &StudioState, req: ParameterFillRequest) -> Result<ParameterFillReport, (StatusCode, String)> {
    let params: Vec<String> = match req.parameters {
        Some(list) => {
            if list.is_empty() || list.len() > MAX_PARAM_FILL_PARAMS {
                return Err(bad_req(format!("parameters must contain 1..={MAX_PARAM_FILL_PARAMS} entries")));
            }
            let mut out = Vec::with_capacity(list.len());
            let mut seen = BTreeSet::new();
            for p in list {
                let t = p.trim();
                if t.is_empty() || t.len() > MAX_PARAM_NAME_LEN {
                    return Err(bad_req(format!("each parameter name must be 1..={MAX_PARAM_NAME_LEN} non-whitespace chars")));
                }
                let key = t.to_ascii_lowercase();
                if seen.insert(key) {
                    out.push(t.to_string());
                }
            }
            out
        }
        None => {
            vec!["mark".to_string(), "level_name".to_string(), "fire_rating".to_string(), "material".to_string(), "comments".to_string()]
        }
    };

    let cat_filters: Option<Vec<String>> = match req.categories {
        Some(list) => {
            if list.len() > MAX_PARAM_FILL_CATEGORIES {
                return Err(bad_req(format!("categories must contain at most {MAX_PARAM_FILL_CATEGORIES} entries")));
            }
            let mut cleaned = Vec::with_capacity(list.len());
            for c in list {
                let t = c.trim();
                if t.is_empty() || t.len() > MAX_PARAM_NAME_LEN {
                    return Err(bad_req(format!("each category name must be 1..={MAX_PARAM_NAME_LEN} non-whitespace chars")));
                }
                cleaned.push(t.to_ascii_lowercase());
            }
            if cleaned.is_empty() { None } else { Some(cleaned) }
        }
        None => None,
    };

    let include_missing_ids = req.include_missing_ids.unwrap_or(true);

    // Snapshot writer elements + custom parameters, then release lock.
    let (elements_raw, elem_params_map) = {
        let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "studio writer lock poisoned".to_string()))?;
        let elems: Vec<(u32, CategoryId)> = w.elements.iter().map(|e| (e.id, e.category)).collect();
        let mut pmap: BTreeMap<u32, BTreeSet<String>> = BTreeMap::new();
        for p in &w.parameters {
            if param_value_is_filled(&p.value) {
                pmap.entry(p.element_id).or_default().insert(p.name.trim().to_ascii_lowercase());
            }
        }
        (elems, pmap)
    };

    // Snapshot catalog metadata + families + materials, then release lock.
    #[derive(Default)]
    struct CatElemFacts {
        has_mark: bool,
        has_level: bool,
        has_comments: bool,
        has_fire_rating: bool,
        has_material: bool,
        has_type: bool,
        extra_params: BTreeSet<String>,
    }

    let cat_facts: BTreeMap<u32, CatElemFacts> = {
        let c = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "studio catalog lock poisoned".to_string()))?;
        let mut facts: BTreeMap<u32, CatElemFacts> = BTreeMap::new();
        for (&eid, meta) in &c.element_meta {
            let entry = facts.entry(eid).or_default();
            entry.has_mark = !meta.mark.trim().is_empty();
            entry.has_level = !meta.level_name.trim().is_empty();
            entry.has_comments = !meta.comments.trim().is_empty();
            entry.has_type = meta.type_id.is_some();
            if let Some(tid) = meta.type_id
                && let Some(fam) = c.families.get(&tid)
            {
                if !fam.fire_rating.trim().is_empty() {
                    entry.has_fire_rating = true;
                }
                for (k, v) in &fam.parameters {
                    if !v.trim().is_empty() {
                        entry.extra_params.insert(k.trim().to_ascii_lowercase());
                    }
                }
            }
        }
        for (&eid, extra) in &c.schedule_extra_meta {
            if !extra.fire_rating.trim().is_empty() {
                facts.entry(eid).or_default().has_fire_rating = true;
            }
        }
        for &eid in c.element_materials.keys() {
            facts.entry(eid).or_default().has_material = true;
        }
        facts
    };

    let mut by_cat: BTreeMap<String, Vec<u32>> = BTreeMap::new();
    for &(id, cat) in &elements_raw {
        if let Some(filters) = &cat_filters
            && !filters.iter().any(|f| category_matches_filter(cat, f))
        {
            continue;
        }
        by_cat.entry(category_display_name(cat).to_string()).or_default().push(id);
    }

    let mut checked_elements = 0usize;
    let mut total_checks = 0usize;
    let mut total_filled = 0usize;
    let mut categories = Vec::with_capacity(by_cat.len());

    for (cat_name, elem_ids) in by_cat {
        checked_elements += elem_ids.len();
        let mut metrics = Vec::with_capacity(params.len());
        for param in &params {
            let p_lower = param.to_ascii_lowercase();
            let mut filled = 0usize;
            let mut missing = 0usize;
            let mut sample_missing = Vec::new();
            let mut truncated_missing = 0usize;

            for &eid in &elem_ids {
                let f = cat_facts.get(&eid);
                let has_builtin = match p_lower.as_str() {
                    "mark" => f.is_some_and(|x| x.has_mark),
                    "level" | "level_name" => f.is_some_and(|x| x.has_level),
                    "comments" => f.is_some_and(|x| x.has_comments),
                    "fire_rating" | "firerating" => f.is_some_and(|x| x.has_fire_rating),
                    "material" => f.is_some_and(|x| x.has_material),
                    "type" | "type_id" => f.is_some_and(|x| x.has_type),
                    _ => false,
                };
                let has_custom = elem_params_map.get(&eid).is_some_and(|set| set.contains(&p_lower))
                    || f.is_some_and(|x| x.extra_params.contains(&p_lower));

                if has_builtin || has_custom {
                    filled += 1;
                } else {
                    missing += 1;
                    if include_missing_ids {
                        if sample_missing.len() < MAX_MISSING_IDS_PER_PARAM {
                            sample_missing.push(eid);
                        } else {
                            truncated_missing += 1;
                        }
                    }
                }
            }

            total_checks += elem_ids.len();
            total_filled += filled;
            let fill_rate_pct =
                if elem_ids.is_empty() { 100.0 } else { ((filled as f64) * 10000.0 / (elem_ids.len() as f64)).round() / 100.0 };

            metrics.push(ParameterFillMetric {
                parameter: param.clone(),
                filled_count: filled,
                missing_count: missing,
                fill_rate_pct,
                sample_missing_element_ids: sample_missing,
                truncated_missing,
            });
        }
        categories.push(CategoryParameterFill { category: cat_name, element_count: elem_ids.len(), parameters: metrics });
    }

    let overall_fill_rate_pct =
        if total_checks == 0 { 100.0 } else { ((total_filled as f64) * 10000.0 / (total_checks as f64)).round() / 100.0 };

    Ok(ParameterFillReport {
        audit_standard: "revit-model-audit-v1",
        checked_elements,
        parameters_checked: params,
        overall_fill_rate_pct,
        categories,
    })
}

pub async fn api_parameter_fill(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<ParameterFillRequest>,
) -> Result<Json<ParameterFillReport>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let report = tokio::task::spawn_blocking(move || compute_parameter_fill(&state, req))
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("parameter-fill task failed: {e}")))??;
    Ok(Json(report))
}

pub async fn mcp_parameter_fill(state: &StudioState, args: Value) -> Result<Value, (StatusCode, String)> {
    let req: ParameterFillRequest = serde_json::from_value(args).map_err(|e| bad_req(format!("invalid parameter-fill arguments: {e}")))?;
    let state_owned = state.clone();
    let report = tokio::task::spawn_blocking(move || compute_parameter_fill(&state_owned, req))
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("parameter-fill task failed: {e}")))??;
    serde_json::to_value(report).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
}

// ============================================================================
// 3. buildingSMART 5-Stage IFC Validation Pipeline
//    (POST /api/studio/audit/ifc-5stage + MCP revcraft_validate_ifc_5stage)
// ============================================================================

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ifc5StageRequest {
    #[serde(default)]
    pub ifc_text: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct IfcValidationStageSummary {
    pub stage: u8,
    pub name: &'static str,
    pub status: &'static str,
    pub error_count: usize,
    pub warning_count: usize,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Ifc5StageFinding {
    pub stage: u8,
    pub severity: &'static str,
    pub anti_pattern_id: u8,
    pub code: &'static str,
    pub owning_skill: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step_id: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entity_type: Option<String>,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Ifc5StageValidationReport {
    pub validator_version: &'static str,
    pub schema: String,
    pub conformant: bool,
    pub status: &'static str,
    pub entity_count: usize,
    pub byte_size: usize,
    pub anti_patterns_checked: u8,
    pub stages: Vec<IfcValidationStageSummary>,
    pub error_count: usize,
    pub warning_count: usize,
    pub truncated_findings: usize,
    pub findings: Vec<Ifc5StageFinding>,
}

struct ParsedStepRow {
    id: usize,
    entity_type: String,
    args_raw: String,
}

fn push_finding(
    findings: &mut Vec<Ifc5StageFinding>,
    truncated: &mut usize,
    stage_errs: &mut usize,
    stage_warns: &mut usize,
    f: Ifc5StageFinding,
) {
    if f.severity == "error" {
        *stage_errs += 1;
    } else if f.severity == "warning" {
        *stage_warns += 1;
    }
    if findings.len() < MAX_5STAGE_FINDINGS {
        findings.push(f);
    } else {
        *truncated += 1;
    }
}

fn extract_first_string_arg(args_raw: &str) -> Option<String> {
    let mut chars = args_raw.trim_start().chars().peekable();
    if chars.next()? != '\'' {
        return None;
    }
    let mut out = String::new();
    while let Some(ch) = chars.next() {
        if ch == '\'' {
            if chars.peek() == Some(&'\'') {
                chars.next();
                out.push('\'');
                continue;
            }
            return Some(out);
        }
        out.push(ch);
    }
    None
}

fn extract_step_refs(args_raw: &str) -> Vec<usize> {
    let bytes = args_raw.as_bytes();
    let mut refs = Vec::new();
    let mut in_str = false;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\'' {
            if in_str && i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                i += 2;
                continue;
            }
            in_str = !in_str;
            i += 1;
            continue;
        }
        if !in_str && b == b'#' {
            i += 1;
            let start = i;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            if i > start
                && let Ok(num) = args_raw[start..i].parse::<usize>()
            {
                refs.push(num);
            }
            continue;
        }
        i += 1;
    }
    refs
}

fn split_top_level_args(args_raw: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let bytes = args_raw.as_bytes();
    let mut depth = 0usize;
    let mut in_str = false;
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\'' {
            if in_str && i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                i += 2;
                continue;
            }
            in_str = !in_str;
        } else if !in_str {
            match b {
                b'(' => depth += 1,
                b')' => depth = depth.saturating_sub(1),
                b',' if depth == 0 => {
                    out.push(args_raw[start..i].trim());
                    start = i + 1;
                }
                _ => {}
            }
        }
        i += 1;
    }
    if start <= args_raw.len() {
        out.push(args_raw[start..].trim());
    }
    out
}

fn is_abstract_ifc_entity(entity_upper: &str) -> bool {
    matches!(
        entity_upper,
        "IFCROOT"
            | "IFCOBJECTDEFINITION"
            | "IFCOBJECT"
            | "IFCPRODUCT"
            | "IFCELEMENT"
            | "IFCBUILDINGELEMENT"
            | "IFCSPATIALELEMENT"
            | "IFCSPATIALSTRUCTUREELEMENT"
            | "IFCRELATIONSHIP"
            | "IFCRELDECOMPOSES"
            | "IFCRELCONNECTS"
            | "IFCRELDEFINES"
            | "IFCDISTRIBUTIONELEMENT"
            | "IFCDISTRIBUTIONFLOWELEMENT"
            | "IFCREPRESENTATIONITEM"
            | "IFCGEOMETRICREPRESENTATIONITEM"
            | "IFCPROPERTY"
            | "IFCSIMPLEPROPERTY"
    )
}

fn is_spatial_containable_product(entity_upper: &str) -> bool {
    matches!(
        entity_upper,
        "IFCWALL"
            | "IFCWALLSTANDARDCASE"
            | "IFCDOOR"
            | "IFCDOORSTANDARDCASE"
            | "IFCWINDOW"
            | "IFCWINDOWSTANDARDCASE"
            | "IFCSLAB"
            | "IFCSLABSTANDARDCASE"
            | "IFCROOF"
            | "IFCCOLUMN"
            | "IFCCOLUMNSTANDARDCASE"
            | "IFCBEAM"
            | "IFCBEAMSTANDARDCASE"
            | "IFCSTAIR"
            | "IFCRAMP"
            | "IFCRAILING"
            | "IFCCURTAINWALL"
            | "IFCCOVERING"
            | "IFCFOOTING"
            | "IFCPILE"
            | "IFCMEMBER"
            | "IFCPLATE"
            | "IFCFURNISHINGELEMENT"
            | "IFCFURNITURE"
            | "IFCFLOWSEGMENT"
            | "IFCFLOWFITTING"
            | "IFCFLOWTERMINAL"
            | "IFCDUCTSEGMENT"
            | "IFCPIPESEGMENT"
            | "IFCAIRTERMINAL"
            | "IFCLIGHTFIXTURE"
            | "IFCBUILDINGELEMENTPROXY"
    )
}

pub fn validate_ifc_5stage(ifc_text: &str) -> Result<Ifc5StageValidationReport, (StatusCode, String)> {
    if ifc_text.trim().is_empty() {
        return Err(bad_req("ifc_text must not be empty"));
    }
    if ifc_text.len() > MAX_5STAGE_IFC_BYTES {
        return Err(bad_req(format!("ifc_text exceeds maximum allowed size of {MAX_5STAGE_IFC_BYTES} bytes")));
    }

    let byte_size = ifc_text.len();
    let mut findings: Vec<Ifc5StageFinding> = Vec::new();
    let mut truncated_findings = 0usize;

    // ------------------------------------------------------------------------
    // Stage 1: STEP Physical File Syntax (ISO-10303-21) — STOP-ON-SYNTAX GATE
    // ------------------------------------------------------------------------
    let mut s1_err = 0usize;
    let mut s1_warn = 0usize;

    let trimmed = ifc_text.trim();
    if !trimmed.starts_with("ISO-10303-21;") {
        push_finding(
            &mut findings,
            &mut truncated_findings,
            &mut s1_err,
            &mut s1_warn,
            Ifc5StageFinding {
                stage: 1,
                severity: "error",
                anti_pattern_id: 13,
                code: "STEP_MISSING_PREAMBLE",
                owning_skill: "ifc-errors-schema-validation",
                step_id: None,
                entity_type: None,
                message: "File does not begin with ISO-10303-21; header.".to_string(),
            },
        );
    }
    if !trimmed.ends_with("END-ISO-10303-21;") {
        push_finding(
            &mut findings,
            &mut truncated_findings,
            &mut s1_err,
            &mut s1_warn,
            Ifc5StageFinding {
                stage: 1,
                severity: "error",
                anti_pattern_id: 13,
                code: "STEP_MISSING_TRAILER",
                owning_skill: "ifc-errors-schema-validation",
                step_id: None,
                entity_type: None,
                message: "File does not end with END-ISO-10303-21; trailer.".to_string(),
            },
        );
    }
    let has_header = ifc_text.contains("HEADER;");
    let has_data = ifc_text.contains("DATA;");
    if !has_header || !has_data {
        push_finding(
            &mut findings,
            &mut truncated_findings,
            &mut s1_err,
            &mut s1_warn,
            Ifc5StageFinding {
                stage: 1,
                severity: "error",
                anti_pattern_id: 13,
                code: "STEP_MISSING_SECTIONS",
                owning_skill: "ifc-errors-schema-validation",
                step_id: None,
                entity_type: None,
                message: "Required HEADER; and/or DATA; sections are missing.".to_string(),
            },
        );
    }

    // Check raw non-ASCII bytes (AP#10 STEP encoding)
    if ifc_text.bytes().any(|b| b >= 0x80 || (b < 0x20 && !matches!(b, b'\n' | b'\r' | b'\t'))) {
        push_finding(
            &mut findings,
            &mut truncated_findings,
            &mut s1_err,
            &mut s1_warn,
            Ifc5StageFinding {
                stage: 1,
                severity: "error",
                anti_pattern_id: 10,
                code: "STEP_UNENCODED_NON_ASCII",
                owning_skill: "ifc-errors-encoding-issues",
                step_id: None,
                entity_type: None,
                message: "Unencoded non-ASCII or control bytes detected; STEP strings must use \\X2\\...\\X0\\ escapes.".to_string(),
            },
        );
    }

    // Extract FILE_SCHEMA and parse DATA rows
    let mut schema = "UNKNOWN".to_string();
    if let Some(pos) = ifc_text.find("FILE_SCHEMA")
        && let Some(sub) = ifc_text.get(pos..)
        && let Some(q1) = sub.find('\'')
        && let Some(rest) = sub.get(q1 + 1..)
        && let Some(q2) = rest.find('\'')
    {
        schema = rest[..q2].trim().to_ascii_uppercase();
    }

    let mut rows: Vec<ParsedStepRow> = Vec::new();
    let mut seen_ids: BTreeSet<usize> = BTreeSet::new();

    if let Some(data_pos) = ifc_text.find("DATA;") {
        let after_data = &ifc_text[data_pos + "DATA;".len()..];
        let data_body = after_data.split("ENDSEC;").next().unwrap_or(after_data);
        for raw_line in data_body.lines() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with("/*") {
                continue;
            }
            if !line.starts_with('#') || !line.ends_with(';') {
                push_finding(
                    &mut findings,
                    &mut truncated_findings,
                    &mut s1_err,
                    &mut s1_warn,
                    Ifc5StageFinding {
                        stage: 1,
                        severity: "error",
                        anti_pattern_id: 13,
                        code: "STEP_MALFORMED_ENTITY_LINE",
                        owning_skill: "ifc-errors-schema-validation",
                        step_id: None,
                        entity_type: None,
                        message: format!("Malformed STEP entity line: '{}'", truncate_utf8(line, 64)),
                    },
                );
                continue;
            }
            let Some(eq_idx) = line.find('=') else {
                push_finding(
                    &mut findings,
                    &mut truncated_findings,
                    &mut s1_err,
                    &mut s1_warn,
                    Ifc5StageFinding {
                        stage: 1,
                        severity: "error",
                        anti_pattern_id: 13,
                        code: "STEP_MISSING_EQUALS",
                        owning_skill: "ifc-errors-schema-validation",
                        step_id: None,
                        entity_type: None,
                        message: "STEP entity statement missing '=' delimiter.".to_string(),
                    },
                );
                continue;
            };
            let Ok(id) = line[1..eq_idx].trim().parse::<usize>() else {
                push_finding(
                    &mut findings,
                    &mut truncated_findings,
                    &mut s1_err,
                    &mut s1_warn,
                    Ifc5StageFinding {
                        stage: 1,
                        severity: "error",
                        anti_pattern_id: 13,
                        code: "STEP_INVALID_ENTITY_ID",
                        owning_skill: "ifc-errors-schema-validation",
                        step_id: None,
                        entity_type: None,
                        message: format!("Invalid STEP entity ID '{}'.", truncate_utf8(&line[..eq_idx], 32)),
                    },
                );
                continue;
            };
            if !seen_ids.insert(id) {
                push_finding(
                    &mut findings,
                    &mut truncated_findings,
                    &mut s1_err,
                    &mut s1_warn,
                    Ifc5StageFinding {
                        stage: 1,
                        severity: "error",
                        anti_pattern_id: 13,
                        code: "STEP_DUPLICATE_ENTITY_ID",
                        owning_skill: "ifc-errors-schema-validation",
                        step_id: Some(id),
                        entity_type: None,
                        message: format!("Duplicate STEP entity instance #{id}."),
                    },
                );
            }
            let rhs = line[eq_idx + 1..line.len() - 1].trim();
            let Some(open_p) = rhs.find('(') else {
                push_finding(
                    &mut findings,
                    &mut truncated_findings,
                    &mut s1_err,
                    &mut s1_warn,
                    Ifc5StageFinding {
                        stage: 1,
                        severity: "error",
                        anti_pattern_id: 13,
                        code: "STEP_MISSING_PARENS",
                        owning_skill: "ifc-errors-schema-validation",
                        step_id: Some(id),
                        entity_type: None,
                        message: format!("Entity #{id} missing parameter list parentheses."),
                    },
                );
                continue;
            };
            if !rhs.ends_with(')') {
                push_finding(
                    &mut findings,
                    &mut truncated_findings,
                    &mut s1_err,
                    &mut s1_warn,
                    Ifc5StageFinding {
                        stage: 1,
                        severity: "error",
                        anti_pattern_id: 13,
                        code: "STEP_UNCLOSED_PARENS",
                        owning_skill: "ifc-errors-schema-validation",
                        step_id: Some(id),
                        entity_type: None,
                        message: format!("Entity #{id} has unclosed parameter list."),
                    },
                );
                continue;
            }
            let entity_type = rhs[..open_p].trim().to_ascii_uppercase();
            let args_raw = rhs[open_p + 1..rhs.len() - 1].to_string();
            rows.push(ParsedStepRow { id, entity_type, args_raw });
            if rows.len() > MAX_5STAGE_ENTITIES {
                return Err(bad_req(format!("IFC entity count exceeds maximum allowed limit of {MAX_5STAGE_ENTITIES}")));
            }
        }
    }

    // Stop-on-syntax gate: if Stage 1 failed, DO NOT execute Stages 2–4!
    if s1_err > 0 {
        let stages = vec![
            IfcValidationStageSummary {
                stage: 1,
                name: "step_syntax",
                status: "error",
                error_count: s1_err,
                warning_count: s1_warn,
                message: format!("STEP syntax check failed with {s1_err} error(s); downstream stages halted."),
            },
            IfcValidationStageSummary {
                stage: 2,
                name: "schema",
                status: "not_applicable",
                error_count: 0,
                warning_count: 0,
                message: "Skipped due to Stage 1 STEP syntax failure.".to_string(),
            },
            IfcValidationStageSummary {
                stage: 3,
                name: "normative",
                status: "not_applicable",
                error_count: 0,
                warning_count: 0,
                message: "Skipped due to Stage 1 STEP syntax failure.".to_string(),
            },
            IfcValidationStageSummary {
                stage: 4,
                name: "industry_practice",
                status: "not_applicable",
                error_count: 0,
                warning_count: 0,
                message: "Skipped due to Stage 1 STEP syntax failure.".to_string(),
            },
            IfcValidationStageSummary {
                stage: 5,
                name: "bsdd",
                status: "disabled",
                error_count: 0,
                warning_count: 0,
                message: "bSDD external validation disabled in offline pure-Rust engine.".to_string(),
            },
        ];
        return Ok(Ifc5StageValidationReport {
            validator_version: "buildingsmart-5stage-v1",
            schema,
            conformant: false,
            status: "non_conformant",
            entity_count: rows.len(),
            byte_size,
            anti_patterns_checked: 15,
            stages,
            error_count: s1_err,
            warning_count: s1_warn,
            truncated_findings,
            findings,
        });
    }

    // ------------------------------------------------------------------------
    // Stage 2: Schema Compliance (EXPRESS / IFC version, abstract types, GUIDs, refs)
    // ------------------------------------------------------------------------
    let mut s2_err = 0usize;
    let mut s2_warn = 0usize;

    let supported_schema = matches!(schema.as_str(), "IFC2X3" | "IFC4" | "IFC4X3" | "IFC4X3_ADD2");
    if !supported_schema {
        push_finding(
            &mut findings,
            &mut truncated_findings,
            &mut s2_err,
            &mut s2_warn,
            Ifc5StageFinding {
                stage: 2,
                severity: "error",
                anti_pattern_id: 2,
                code: "UNSUPPORTED_IFC_SCHEMA",
                owning_skill: "ifc-errors-version-mismatch",
                step_id: None,
                entity_type: None,
                message: format!("Unsupported or unrecognized FILE_SCHEMA '{schema}'."),
            },
        );
    }

    let mut global_ids: BTreeMap<String, usize> = BTreeMap::new();
    let mut project_ids: Vec<usize> = Vec::new();
    let mut contained_ids: BTreeSet<usize> = BTreeSet::new();
    let mut aggregated_ids: BTreeSet<usize> = BTreeSet::new();
    let mut filled_ids: BTreeSet<usize> = BTreeSet::new();
    let mut has_owner_history = false;
    let mut has_unit_assignment = false;

    for row in &rows {
        let et = row.entity_type.as_str();
        if et == "IFCOWNERHISTORY" {
            has_owner_history = true;
        }
        if et == "IFCUNITASSIGNMENT" {
            has_unit_assignment = true;
        }
        if et == "IFCPROJECT" {
            project_ids.push(row.id);
        }

        // AP#2: IFC2X3 vs IFC4 schema mismatch
        if schema == "IFC2X3"
            && matches!(et, "IFCTESSELLATEDFACESET" | "IFCPOLYGONALFACESET" | "IFCPROJECTLIBRARY" | "IFCMATERIALCONSTITUENTSET")
        {
            push_finding(
                &mut findings,
                &mut truncated_findings,
                &mut s2_err,
                &mut s2_warn,
                Ifc5StageFinding {
                    stage: 2,
                    severity: "error",
                    anti_pattern_id: 2,
                    code: "IFC4_ENTITY_IN_IFC2X3",
                    owning_skill: "ifc-errors-version-mismatch",
                    step_id: Some(row.id),
                    entity_type: Some(row.entity_type.clone()),
                    message: format!("Entity #{}: {et} is not defined in IFC2X3.", row.id),
                },
            );
        }

        // AP#5: Abstract entity instantiation
        if is_abstract_ifc_entity(et) {
            push_finding(
                &mut findings,
                &mut truncated_findings,
                &mut s2_err,
                &mut s2_warn,
                Ifc5StageFinding {
                    stage: 2,
                    severity: "error",
                    anti_pattern_id: 5,
                    code: "ABSTRACT_ENTITY_INSTANTIATION",
                    owning_skill: "ifc-errors-schema-validation",
                    step_id: Some(row.id),
                    entity_type: Some(row.entity_type.clone()),
                    message: format!("Entity #{}: abstract IFC type {et} cannot be directly instantiated.", row.id),
                },
            );
        }

        // AP#6: Broken #ref pointers
        for target in extract_step_refs(&row.args_raw) {
            if !seen_ids.contains(&target) {
                push_finding(
                    &mut findings,
                    &mut truncated_findings,
                    &mut s2_err,
                    &mut s2_warn,
                    Ifc5StageFinding {
                        stage: 2,
                        severity: "error",
                        anti_pattern_id: 6,
                        code: "BROKEN_ENTITY_REFERENCE",
                        owning_skill: "ifc-errors-broken-references",
                        step_id: Some(row.id),
                        entity_type: Some(row.entity_type.clone()),
                        message: format!("Entity #{} ({et}) references undefined instance #{target}.", row.id),
                    },
                );
            }
        }

        // AP#3 & AP#14: Duplicate or malformed GlobalId on rooted entities
        if (et == "IFCPROJECT"
            || et == "IFCSITE"
            || et == "IFCBUILDING"
            || et == "IFCBUILDINGSTOREY"
            || et == "IFCSPACE"
            || et.starts_with("IFCREL")
            || et == "IFCPROPERTYSET"
            || is_spatial_containable_product(et)
            || is_abstract_ifc_entity(et))
            && let Some(gid) = extract_first_string_arg(&row.args_raw)
        {
            let valid_gid = gid.len() == 22 && gid.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'$');
            if !valid_gid {
                push_finding(
                    &mut findings,
                    &mut truncated_findings,
                    &mut s2_err,
                    &mut s2_warn,
                    Ifc5StageFinding {
                        stage: 2,
                        severity: "error",
                        anti_pattern_id: 14,
                        code: "INVALID_GLOBAL_ID_FORMAT",
                        owning_skill: "ifc-errors-schema-validation",
                        step_id: Some(row.id),
                        entity_type: Some(row.entity_type.clone()),
                        message: format!(
                            "Entity #{} ({et}) GlobalId '{}' is invalid (must be 22 IFC-base64 chars [0-9A-Za-z_$]).",
                            row.id, gid
                        ),
                    },
                );
            }
            if let Some(&first_id) = global_ids.get(&gid) {
                push_finding(
                    &mut findings,
                    &mut truncated_findings,
                    &mut s2_err,
                    &mut s2_warn,
                    Ifc5StageFinding {
                        stage: 2,
                        severity: "error",
                        anti_pattern_id: 3,
                        code: "DUPLICATE_GLOBAL_ID",
                        owning_skill: "ifc-errors-schema-validation",
                        step_id: Some(row.id),
                        entity_type: Some(row.entity_type.clone()),
                        message: format!("Entity #{} ({et}) duplicates GlobalId '{}' from #{first_id}.", row.id, gid),
                    },
                );
            } else {
                global_ids.insert(gid, row.id);
            }
        }

        // AP#7: IfcPropertySingleValue NominalValue must be typed wrapper (not bare scalar)
        if et == "IFCPROPERTYSINGLEVALUE" {
            let parts = split_top_level_args(&row.args_raw);
            if let Some(nom) = parts.get(2)
                && *nom != "$"
                && !nom.contains('(')
            {
                push_finding(
                    &mut findings,
                    &mut truncated_findings,
                    &mut s2_err,
                    &mut s2_warn,
                    Ifc5StageFinding {
                        stage: 2,
                        severity: "error",
                        anti_pattern_id: 7,
                        code: "UNTYPED_PROPERTY_SINGLE_VALUE",
                        owning_skill: "ifc-errors-property-set-mistakes",
                        step_id: Some(row.id),
                        entity_type: Some(row.entity_type.clone()),
                        message: format!(
                            "Entity #{} IfcPropertySingleValue NominalValue '{}' must use an explicit IFC type wrapper.",
                            row.id, nom
                        ),
                    },
                );
            }
        }

        // Collect relationship memberships for Stage 3
        if et == "IFCRELCONTAINEDINSPATIALSTRUCTURE" {
            let parts = split_top_level_args(&row.args_raw);
            if let Some(related) = parts.get(4) {
                for r in extract_step_refs(related) {
                    contained_ids.insert(r);
                }
            }
        } else if et == "IFCRELAGGREGATES" {
            let parts = split_top_level_args(&row.args_raw);
            if let Some(related) = parts.get(5) {
                for r in extract_step_refs(related) {
                    aggregated_ids.insert(r);
                }
            }
        } else if et == "IFCRELFILLSELEMENT" {
            let parts = split_top_level_args(&row.args_raw);
            if let Some(related) = parts.get(5) {
                for r in extract_step_refs(related) {
                    filled_ids.insert(r);
                }
            }
        }
    }

    // ------------------------------------------------------------------------
    // Stage 3: Normative Rules (Spatial containment, IfcProject uniqueness, Geometry, Units)
    // ------------------------------------------------------------------------
    let mut s3_err = 0usize;
    let mut s3_warn = 0usize;

    // AP#4: Exactly one IfcProject
    if project_ids.len() != 1 {
        push_finding(
            &mut findings,
            &mut truncated_findings,
            &mut s3_err,
            &mut s3_warn,
            Ifc5StageFinding {
                stage: 3,
                severity: "error",
                anti_pattern_id: 4,
                code: "INVALID_PROJECT_COUNT",
                owning_skill: "ifc-errors-spatial-structure",
                step_id: project_ids.first().copied(),
                entity_type: Some("IFCPROJECT".to_string()),
                message: format!("Expected exactly 1 IfcProject instance, found {}.", project_ids.len()),
            },
        );
    }

    // AP#11: Missing IfcUnitAssignment
    if !has_unit_assignment {
        push_finding(
            &mut findings,
            &mut truncated_findings,
            &mut s3_err,
            &mut s3_warn,
            Ifc5StageFinding {
                stage: 3,
                severity: "error",
                anti_pattern_id: 11,
                code: "MISSING_UNIT_ASSIGNMENT",
                owning_skill: "ifc-errors-schema-validation",
                step_id: project_ids.first().copied(),
                entity_type: Some("IFCUNITASSIGNMENT".to_string()),
                message: "Model is missing an IfcUnitAssignment entity.".to_string(),
            },
        );
    }

    for row in &rows {
        let et = row.entity_type.as_str();

        // AP#1: Spatial containment for building/MEP products
        if is_spatial_containable_product(et)
            && !contained_ids.contains(&row.id)
            && !aggregated_ids.contains(&row.id)
            && !filled_ids.contains(&row.id)
        {
            push_finding(
                &mut findings,
                &mut truncated_findings,
                &mut s3_err,
                &mut s3_warn,
                Ifc5StageFinding {
                    stage: 3,
                    severity: "error",
                    anti_pattern_id: 1,
                    code: "UNCONTAINED_BUILDING_ELEMENT",
                    owning_skill: "ifc-errors-spatial-structure",
                    step_id: Some(row.id),
                    entity_type: Some(row.entity_type.clone()),
                    message: format!(
                        "Entity #{} ({et}) is not assigned to any spatial container via IfcRelContainedInSpatialStructure.",
                        row.id
                    ),
                },
            );
        }

        // AP#8: LocalPlacement self-cycle check
        if et == "IFCLOCALPLACEMENT" {
            let parts = split_top_level_args(&row.args_raw);
            if let Some(parent_ref) = parts.first()
                && extract_step_refs(parent_ref).contains(&row.id)
            {
                push_finding(
                    &mut findings,
                    &mut truncated_findings,
                    &mut s3_err,
                    &mut s3_warn,
                    Ifc5StageFinding {
                        stage: 3,
                        severity: "error",
                        anti_pattern_id: 8,
                        code: "CYCLIC_LOCAL_PLACEMENT",
                        owning_skill: "ifc-errors-geometry-issues",
                        step_id: Some(row.id),
                        entity_type: Some(row.entity_type.clone()),
                        message: format!("Entity #{} IfcLocalPlacement references itself.", row.id),
                    },
                );
            }
        }

        // AP#9: Empty IfcExtrudedAreaSolid depth <= 0
        if et == "IFCEXTRUDEDAREASOLID" {
            let parts = split_top_level_args(&row.args_raw);
            if let Some(depth_s) = parts.get(3)
                && let Ok(depth) = depth_s.parse::<f64>()
                && depth <= 0.0
            {
                push_finding(
                    &mut findings,
                    &mut truncated_findings,
                    &mut s3_err,
                    &mut s3_warn,
                    Ifc5StageFinding {
                        stage: 3,
                        severity: "error",
                        anti_pattern_id: 9,
                        code: "NON_POSITIVE_EXTRUSION_DEPTH",
                        owning_skill: "ifc-errors-geometry-issues",
                        step_id: Some(row.id),
                        entity_type: Some(row.entity_type.clone()),
                        message: format!("Entity #{} IfcExtrudedAreaSolid has non-positive depth {depth}.", row.id),
                    },
                );
            }
        }

        // AP#12: Empty IfcPropertySet HasProperties
        if et == "IFCPROPERTYSET" {
            let parts = split_top_level_args(&row.args_raw);
            if let Some(props) = parts.get(4)
                && extract_step_refs(props).is_empty()
            {
                push_finding(
                    &mut findings,
                    &mut truncated_findings,
                    &mut s3_err,
                    &mut s3_warn,
                    Ifc5StageFinding {
                        stage: 3,
                        severity: "error",
                        anti_pattern_id: 12,
                        code: "EMPTY_PROPERTY_SET",
                        owning_skill: "ifc-errors-property-set-mistakes",
                        step_id: Some(row.id),
                        entity_type: Some(row.entity_type.clone()),
                        message: format!("Entity #{} IfcPropertySet has no HasProperties references.", row.id),
                    },
                );
            }
        }
    }

    // ------------------------------------------------------------------------
    // Stage 4: Industry Practice (WARNINGS ONLY — NEVER invalidates conformant)
    // ------------------------------------------------------------------------
    let mut s4_err = 0usize;
    let mut s4_warn = 0usize;

    if !has_owner_history {
        push_finding(
            &mut findings,
            &mut truncated_findings,
            &mut s4_err,
            &mut s4_warn,
            Ifc5StageFinding {
                stage: 4,
                severity: "warning",
                anti_pattern_id: 15,
                code: "MISSING_OWNER_HISTORY",
                owning_skill: "ifc-agents-quality-checker",
                step_id: None,
                entity_type: Some("IFCOWNERHISTORY".to_string()),
                message: "Model omits IfcOwnerHistory; recommended for full authoring audit trail.".to_string(),
            },
        );
    }

    for row in &rows {
        let et = row.entity_type.as_str();
        if et == "IFCBUILDINGELEMENTPROXY" {
            push_finding(
                &mut findings,
                &mut truncated_findings,
                &mut s4_err,
                &mut s4_warn,
                Ifc5StageFinding {
                    stage: 4,
                    severity: "warning",
                    anti_pattern_id: 15,
                    code: "GENERIC_PROXY_ELEMENT",
                    owning_skill: "ifc-agents-quality-checker",
                    step_id: Some(row.id),
                    entity_type: Some(row.entity_type.clone()),
                    message: format!("Entity #{} uses generic IfcBuildingElementProxy instead of a semantic IFC class.", row.id),
                },
            );
        } else if is_spatial_containable_product(et) {
            let parts = split_top_level_args(&row.args_raw);
            if parts.get(2).is_some_and(|n| *n == "$" || *n == "''") {
                push_finding(
                    &mut findings,
                    &mut truncated_findings,
                    &mut s4_err,
                    &mut s4_warn,
                    Ifc5StageFinding {
                        stage: 4,
                        severity: "warning",
                        anti_pattern_id: 15,
                        code: "UNNAMED_PRODUCT_ELEMENT",
                        owning_skill: "ifc-agents-quality-checker",
                        step_id: Some(row.id),
                        entity_type: Some(row.entity_type.clone()),
                        message: format!("Entity #{} ({et}) is missing a descriptive Name attribute.", row.id),
                    },
                );
            }
        }
    }

    let stages = vec![
        IfcValidationStageSummary {
            stage: 1,
            name: "step_syntax",
            status: "pass",
            error_count: s1_err,
            warning_count: s1_warn,
            message: format!("STEP ISO-10303-21 syntax valid ({} entities).", rows.len()),
        },
        IfcValidationStageSummary {
            stage: 2,
            name: "schema",
            status: if s2_err == 0 { "pass" } else { "error" },
            error_count: s2_err,
            warning_count: s2_warn,
            message: if s2_err == 0 {
                format!("Schema {schema} compliance checks passed.")
            } else {
                format!("Schema compliance failed with {s2_err} error(s).")
            },
        },
        IfcValidationStageSummary {
            stage: 3,
            name: "normative",
            status: if s3_err == 0 { "pass" } else { "error" },
            error_count: s3_err,
            warning_count: s3_warn,
            message: if s3_err == 0 {
                "Normative spatial, geometry, and property checks passed.".to_string()
            } else {
                format!("Normative validation failed with {s3_err} error(s).")
            },
        },
        IfcValidationStageSummary {
            stage: 4,
            name: "industry_practice",
            status: if s4_warn == 0 { "pass" } else { "warning" },
            error_count: 0,
            warning_count: s4_warn,
            message: if s4_warn == 0 {
                "Industry practice recommendations satisfied.".to_string()
            } else {
                format!("{s4_warn} industry practice warning(s) noted (non-blocking).")
            },
        },
        IfcValidationStageSummary {
            stage: 5,
            name: "bsdd",
            status: "disabled",
            error_count: 0,
            warning_count: 0,
            message: "bSDD external validation disabled in offline pure-Rust engine.".to_string(),
        },
    ];

    let total_errors = s1_err + s2_err + s3_err;
    let total_warnings = s1_warn + s2_warn + s3_warn + s4_warn;
    let conformant = total_errors == 0;
    let status = if conformant { if total_warnings > 0 { "conformant_with_warnings" } else { "conformant" } } else { "non_conformant" };

    Ok(Ifc5StageValidationReport {
        validator_version: "buildingsmart-5stage-v1",
        schema,
        conformant,
        status,
        entity_count: rows.len(),
        byte_size,
        anti_patterns_checked: 15,
        stages,
        error_count: total_errors,
        warning_count: total_warnings,
        truncated_findings,
        findings,
    })
}

pub async fn api_validate_ifc_5stage(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<Ifc5StageRequest>,
) -> Result<Json<Ifc5StageValidationReport>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let writer_arc = state.writer.clone();
    let catalog_arc = state.catalog.clone();
    let ifc_opt = req.ifc_text;
    let report = tokio::task::spawn_blocking(move || {
        let ifc_text = match ifc_opt {
            Some(t) => t,
            None => {
                let w = writer_arc.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "studio writer lock poisoned".to_string()))?;
                let cat =
                    catalog_arc.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "studio catalog lock poisoned".to_string()))?;
                let base = w.export_ifc4().map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("IFC4 export failed: {e}")))?.step_text;
                crate::phase127::enrich_ifc4_with_studio_semantics(&base, &w, &cat)
            }
        };
        validate_ifc_5stage(&ifc_text)
    })
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("5-stage validation task failed: {e}")))??;
    Ok(Json(report))
}

pub async fn mcp_validate_ifc_5stage(state: &StudioState, args: Value) -> Result<Value, (StatusCode, String)> {
    let req: Ifc5StageRequest = serde_json::from_value(args).map_err(|e| bad_req(format!("invalid 5-stage IFC arguments: {e}")))?;
    let writer_arc = state.writer.clone();
    let catalog_arc = state.catalog.clone();
    let ifc_opt = req.ifc_text;
    let report = tokio::task::spawn_blocking(move || {
        let ifc_text = match ifc_opt {
            Some(t) => t,
            None => {
                let w = writer_arc.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "studio writer lock poisoned".to_string()))?;
                let cat =
                    catalog_arc.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "studio catalog lock poisoned".to_string()))?;
                let base = w.export_ifc4().map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("IFC4 export failed: {e}")))?.step_text;
                crate::phase127::enrich_ifc4_with_studio_semantics(&base, &w, &cat)
            }
        };
        validate_ifc_5stage(&ifc_text)
    })
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("5-stage validation task failed: {e}")))??;
    serde_json::to_value(report).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
}

// ============================================================================
// 4. IDS 1.0 -> BCF 2.1 / 3.0 Coordination Export
//    (POST /api/studio/export/ids-bcf + MCP revcraft_export_ids_bcf)
// ============================================================================

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IdsBcfExportRequest {
    #[serde(default)]
    pub preset: Option<String>,
    #[serde(default)]
    pub ids: Option<IdsDocument>,
    #[serde(default)]
    pub ifc_text: Option<String>,
    #[serde(default)]
    pub bcf_version: Option<String>,
    #[serde(default)]
    pub assigned_to: Option<String>,
    #[serde(default)]
    pub include_markup_xml: Option<bool>,
    #[serde(default)]
    pub max_topics: Option<usize>,
}

#[derive(Debug, Clone, Serialize)]
pub struct BcfCoordinationTopic {
    pub guid: String,
    pub title: String,
    pub description: String,
    pub topic_type: &'static str,
    pub topic_status: &'static str,
    pub priority: &'static str,
    pub creation_date: String,
    pub creation_author: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub assigned_to: Option<String>,
    pub labels: Vec<String>,
    pub spec_name: String,
    pub step_id: usize,
    pub ifc_guid: String,
    pub entity_type: String,
    pub entity_name: String,
    pub reasons: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bcf_markup_xml: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct IdsBcfExportReport {
    pub bcf_version: String,
    pub ids_version: &'static str,
    pub ids_title: String,
    pub preset: Option<String>,
    pub ids_passed: bool,
    pub topic_count: usize,
    pub truncated_topics: usize,
    pub topics: Vec<BcfCoordinationTopic>,
}

fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        let code = ch as u32;
        // Strip illegal XML 1.0 control characters (keep TAB 0x09, LF 0x0A, CR 0x0D).
        if code < 0x20 && !matches!(code, 0x09 | 0x0A | 0x0D) {
            continue;
        }
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Deterministic RFC-4122 v5-formatted UUID derived from dual-lane 64-bit FNV-1a hashes.
fn deterministic_topic_uuid(seed: &str) -> String {
    let mut h1: u64 = 0xcbf29ce484222325;
    let mut h2: u64 = 0x84222325cbf29ce4;
    for (idx, b) in seed.as_bytes().iter().enumerate() {
        h1 ^= u64::from(*b);
        h1 = h1.wrapping_mul(0x100000001b3);
        h2 ^= u64::from(*b).wrapping_add((idx as u64).wrapping_mul(31));
        h2 = h2.wrapping_mul(0x00000100000001b3);
    }
    let mut bytes = [0u8; 16];
    bytes[..8].copy_from_slice(&h1.to_be_bytes());
    bytes[8..].copy_from_slice(&h2.to_be_bytes());
    bytes[6] = (bytes[6] & 0x0f) | 0x50; // version 5
    bytes[8] = (bytes[8] & 0x3f) | 0x80; // RFC 4122 variant
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0],
        bytes[1],
        bytes[2],
        bytes[3],
        bytes[4],
        bytes[5],
        bytes[6],
        bytes[7],
        bytes[8],
        bytes[9],
        bytes[10],
        bytes[11],
        bytes[12],
        bytes[13],
        bytes[14],
        bytes[15],
    )
}

fn render_bcf_markup_xml(topic: &BcfCoordinationTopic, bcf_version: &str) -> String {
    let mut xml = String::with_capacity(640);
    let _ = writeln!(xml, "<?xml version=\"1.0\" encoding=\"UTF-8\"?>");
    if bcf_version == "2.1" {
        let _ = writeln!(
            xml,
            "<Markup xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" xmlns:xsd=\"http://www.w3.org/2001/XMLSchema\">"
        );
        let _ = writeln!(
            xml,
            "  <Topic Guid=\"{}\" TopicType=\"{}\" TopicStatus=\"{}\">",
            xml_escape(&topic.guid),
            xml_escape(topic.topic_type),
            xml_escape(topic.topic_status)
        );
        // BCF 2.1 markup.xsd <xs:sequence> order: ReferenceLink, Title, Priority, Labels (repeatable), CreationDate, CreationAuthor, AssignedTo, Description
        let _ = writeln!(xml, "    <ReferenceLink>ifc://guid/{}</ReferenceLink>", xml_escape(&topic.ifc_guid));
        let _ = writeln!(xml, "    <Title>{}</Title>", xml_escape(&topic.title));
        let _ = writeln!(xml, "    <Priority>{}</Priority>", xml_escape(topic.priority));
        for lbl in &topic.labels {
            let _ = writeln!(xml, "    <Labels>{}</Labels>", xml_escape(lbl));
        }
        let _ = writeln!(xml, "    <CreationDate>{}</CreationDate>", xml_escape(&topic.creation_date));
        let _ = writeln!(xml, "    <CreationAuthor>{}</CreationAuthor>", xml_escape(topic.creation_author));
        if let Some(assignee) = &topic.assigned_to {
            let _ = writeln!(xml, "    <AssignedTo>{}</AssignedTo>", xml_escape(assignee));
        }
        let _ = writeln!(xml, "    <Description>{}</Description>", xml_escape(&topic.description));
        let _ = writeln!(xml, "  </Topic>");
        let _ = writeln!(xml, "</Markup>");
    } else {
        let _ = writeln!(xml, "<Markup xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\">");
        let _ = writeln!(
            xml,
            "  <Topic Guid=\"{}\" TopicType=\"{}\" TopicStatus=\"{}\">",
            xml_escape(&topic.guid),
            xml_escape(topic.topic_type),
            xml_escape(topic.topic_status)
        );
        // BCF 3.0 markup.xsd <xs:sequence> order: ReferenceLinks, Title, Priority, Labels/Label, CreationDate, CreationAuthor, AssignedTo, Description
        let _ = writeln!(xml, "    <ReferenceLinks>");
        let _ = writeln!(xml, "      <ReferenceLink>ifc://guid/{}</ReferenceLink>", xml_escape(&topic.ifc_guid));
        let _ = writeln!(xml, "    </ReferenceLinks>");
        let _ = writeln!(xml, "    <Title>{}</Title>", xml_escape(&topic.title));
        let _ = writeln!(xml, "    <Priority>{}</Priority>", xml_escape(topic.priority));
        if !topic.labels.is_empty() {
            let _ = writeln!(xml, "    <Labels>");
            for lbl in &topic.labels {
                let _ = writeln!(xml, "      <Label>{}</Label>", xml_escape(lbl));
            }
            let _ = writeln!(xml, "    </Labels>");
        }
        let _ = writeln!(xml, "    <CreationDate>{}</CreationDate>", xml_escape(&topic.creation_date));
        let _ = writeln!(xml, "    <CreationAuthor>{}</CreationAuthor>", xml_escape(topic.creation_author));
        if let Some(assignee) = &topic.assigned_to {
            let _ = writeln!(xml, "    <AssignedTo>{}</AssignedTo>", xml_escape(assignee));
        }
        let _ = writeln!(xml, "    <Description>{}</Description>", xml_escape(&topic.description));
        let _ = writeln!(xml, "  </Topic>");
        let _ = writeln!(xml, "</Markup>");
    }
    xml
}

fn resolve_ids_for_bcf(preset: Option<&str>, custom: Option<IdsDocument>) -> Result<(IdsDocument, Option<String>), (StatusCode, String)> {
    match (preset, custom) {
        (Some(_), Some(_)) => Err(bad_req("provide either 'preset' or 'ids', not both")),
        (Some(p), None) => Ok((preset_ids_document(p)?, Some(p.to_string()))),
        (None, Some(doc)) => {
            validate_ids_document(&doc)?;
            Ok((doc, None))
        }
        (None, None) => Ok((preset_ids_document("ifc4_design_transfer")?, Some("ifc4_design_transfer".to_string()))),
    }
}

async fn run_ids_bcf_export(state: &StudioState, req: IdsBcfExportRequest) -> Result<IdsBcfExportReport, (StatusCode, String)> {
    let bcf_version = match req.bcf_version.as_deref() {
        None | Some("3.0") => "3.0".to_string(),
        Some("2.1") => "2.1".to_string(),
        Some(other) => return Err(bad_req(format!("unsupported bcf_version '{other}'; expected '3.0' or '2.1'"))),
    };
    let assigned_to = match req.assigned_to {
        Some(s) => {
            let t = s.trim();
            if t.is_empty() || t.len() > MAX_PARAM_NAME_LEN {
                return Err(bad_req(format!("assigned_to must be 1..={MAX_PARAM_NAME_LEN} non-whitespace chars")));
            }
            Some(t.to_string())
        }
        None => None,
    };
    let max_topics = req.max_topics.unwrap_or(DEFAULT_BCF_TOPICS);
    if max_topics == 0 || max_topics > MAX_BCF_TOPICS {
        return Err(bad_req(format!("max_topics must be in 1..={MAX_BCF_TOPICS}")));
    }
    let include_markup_xml = req.include_markup_xml.unwrap_or(true);
    let (doc, preset_used) = resolve_ids_for_bcf(req.preset.as_deref(), req.ids)?;
    let writer_arc = state.writer.clone();
    let catalog_arc = state.catalog.clone();
    let ifc_opt = req.ifc_text;

    tokio::task::spawn_blocking(move || {
        let ifc_text = match ifc_opt {
            Some(t) => t,
            None => {
                let w = writer_arc.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "studio writer lock poisoned".to_string()))?;
                let cat =
                    catalog_arc.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "studio catalog lock poisoned".to_string()))?;
                let base = w.export_ifc4().map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("IFC4 export failed: {e}")))?.step_text;
                crate::phase127::enrich_ifc4_with_studio_semantics(&base, &w, &cat)
            }
        };
        let audit = audit_ifc4_against_ids(&ifc_text, &doc, preset_used.clone(), false)?;
        let mut topics = Vec::new();
        let mut truncated_topics = 0usize;

        for spec in &audit.specifications {
            for fail in &spec.failures {
                if topics.len() >= max_topics {
                    truncated_topics += 1;
                    continue;
                }
                let seed = format!("revcraft-bcf:{}:{}:{}", spec.name, fail.step_id, fail.global_id);
                let guid = deterministic_topic_uuid(&seed);
                let title = format!("[IDS] {} — {} (#{})", spec.name, fail.entity_type, fail.step_id);
                let description = format!(
                    "IDS 1.0 specification '{}' failed on {} '{}' (#{}, GlobalId={}): {}",
                    spec.name,
                    fail.entity_type,
                    fail.name,
                    fail.step_id,
                    fail.global_id,
                    fail.reasons.join("; ")
                );
                let mut topic = BcfCoordinationTopic {
                    guid,
                    title,
                    description,
                    topic_type: "Error",
                    topic_status: "Open",
                    priority: "High",
                    creation_date: utc_iso8601_now(),
                    creation_author: "RevCraft IDS Engine",
                    assigned_to: assigned_to.clone(),
                    labels: vec!["IDS-1.0".to_string(), fail.entity_type.clone()],
                    spec_name: spec.name.clone(),
                    step_id: fail.step_id,
                    ifc_guid: fail.global_id.clone(),
                    entity_type: fail.entity_type.clone(),
                    entity_name: fail.name.clone(),
                    reasons: fail.reasons.clone(),
                    bcf_markup_xml: None,
                };
                if include_markup_xml {
                    topic.bcf_markup_xml = Some(render_bcf_markup_xml(&topic, &bcf_version));
                }
                topics.push(topic);
            }
        }

        Ok(IdsBcfExportReport {
            bcf_version,
            ids_version: "1.0",
            ids_title: audit.title,
            preset: preset_used,
            ids_passed: audit.passed,
            topic_count: topics.len(),
            truncated_topics,
            topics,
        })
    })
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("IDS-to-BCF export task failed: {e}")))?
}

pub async fn api_export_ids_bcf(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<IdsBcfExportRequest>,
) -> Result<Json<IdsBcfExportReport>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let report = run_ids_bcf_export(&state, req).await?;
    Ok(Json(report))
}

pub async fn mcp_export_ids_bcf(state: &StudioState, args: Value) -> Result<Value, (StatusCode, String)> {
    let req: IdsBcfExportRequest = serde_json::from_value(args).map_err(|e| bad_req(format!("invalid IDS-to-BCF arguments: {e}")))?;
    let report = run_ids_bcf_export(state, req).await?;
    serde_json::to_value(report).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
}
