//! Phase 122 (366 -> 369): Multi-Category Sheet Annotations — Auto-Tag-All-Not-Tagged,
//! CSI MasterFormat Keynote Legend & Cross-Sheet Callout/Section Reference Sync,
//! plus shared ISO 128 SVG / Vector PDF 1.7 / AutoCAD DXF R12 rendering helpers.

use axum::{
    Json,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
};
use revcraft_cloud_workshare::Role;
use revcraft_rvt_writer::{CategoryId, ElementSpec};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use crate::{
    StudioCommand, StudioState, ensure_workset_not_locked_by_other,
    phase5::{
        StudioKeynoteEntryRecord, StudioSheetAnnotationRecord, StudioSheetElementTagRecord, StudioSheetKeynoteLegendRecord,
        StudioSheetRecord, StudioViewportRecord,
    },
    phase18::{drawable_area_mm, project_element_2d, round2, xml_escape},
    phase121::{
        HlrProjectionOutput, MAX_PLOT_BYTES, pdf_escape_ascii, pdf_fill_color, pdf_stroke_color, project_viewport_hlr, sanitize_dxf_text,
    },
    require_studio_role,
};

pub(crate) const MAX_ELEMENT_TAGS_PER_SHEET: usize = 128;
pub(crate) const MAX_KEYNOTE_LEGEND_ENTRIES: usize = 64;
const MAX_TAG_CATEGORIES: usize = 32;
const MAX_REF_BINDINGS: usize = 256;
const DXF_TAIL_RESERVE: usize = 1024;
const MM_TO_PT: f64 = 72.0 / 25.4;

// ---------------------------------------------------------------------------
// 1. Auto-Tag-All-Not-Tagged (POST /api/studio/sheets/{id}/tags/auto)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AutoTagSheetRequest {
    pub viewport_id: u32,
    #[serde(default)]
    pub categories: Option<Vec<String>>,
    #[serde(default = "default_true")]
    pub with_leaders: bool,
    #[serde(default = "default_leader_offset_mm")]
    pub leader_offset_mm: f64,
}

fn default_true() -> bool {
    true
}

fn default_leader_offset_mm() -> f64 {
    8.0
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AutoTagSheetResponse {
    pub sheet_id: u32,
    pub viewport_id: u32,
    pub did_change: bool,
    pub tagged_count: usize,
    pub already_tagged_count: usize,
    pub total_tags_on_sheet: usize,
    pub tags: Vec<StudioSheetElementTagRecord>,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

fn parse_taggable_category(raw: &str) -> Result<CategoryId, (StatusCode, String)> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "wall" | "walls" => Ok(CategoryId::Wall),
        "door" | "doors" => Ok(CategoryId::Door),
        "window" | "windows" => Ok(CategoryId::Window),
        "column" | "columns" | "structural_column" => Ok(CategoryId::Column),
        "room" | "rooms" => Ok(CategoryId::Room),
        "floor" | "floors" => Ok(CategoryId::Floor),
        "roof" | "roofs" => Ok(CategoryId::Roof),
        "beam" | "beams" => Ok(CategoryId::Beam),
        "duct" | "ducts" => Ok(CategoryId::Duct),
        "pipe" | "pipes" => Ok(CategoryId::Pipe),
        "equipment" | "mechanical_equipment" => Ok(CategoryId::MechanicalEquipment),
        "cabletray" | "cable_tray" => Ok(CategoryId::CableTray),
        "stair" | "stairs" => Ok(CategoryId::Stair),
        "curtainwall" | "curtain_wall" | "curtain_panel" => Ok(CategoryId::CurtainPanel),
        other => Err((
            StatusCode::BAD_REQUEST,
            format!(
                "unsupported tag category '{other}' (expected Wall, Door, Window, Column, Room, Floor, Roof, Beam, Duct, Pipe, Equipment, CableTray, Stair, or CurtainWall)"
            ),
        )),
    }
}

fn category_name(cat: CategoryId) -> &'static str {
    match cat {
        CategoryId::Wall => "Wall",
        CategoryId::Door => "Door",
        CategoryId::Window => "Window",
        CategoryId::Column => "Column",
        CategoryId::Room => "Room",
        CategoryId::Floor => "Floor",
        CategoryId::Roof => "Roof",
        CategoryId::Beam => "Beam",
        CategoryId::Duct => "Duct",
        CategoryId::Pipe => "Pipe",
        CategoryId::MechanicalEquipment => "Equipment",
        CategoryId::CableTray => "CableTray",
        CategoryId::Stair => "Stair",
        CategoryId::CurtainPanel => "CurtainWall",
        _ => "Element",
    }
}

fn tag_shape_for_category(cat: CategoryId) -> &'static str {
    match cat {
        CategoryId::Door => "circle",
        CategoryId::Window => "hexagon",
        CategoryId::Wall => "pill",
        CategoryId::Column => "diamond",
        _ => "box",
    }
}

fn short_tag_text(el: &ElementSpec) -> String {
    let prefix = match el.category {
        CategoryId::Wall => "W",
        CategoryId::Door => "D",
        CategoryId::Window => "WN",
        CategoryId::Column => "C",
        CategoryId::Room => "RM",
        CategoryId::Floor => "FL",
        CategoryId::Roof => "RF",
        CategoryId::Beam => "B",
        CategoryId::Duct => "DT",
        CategoryId::Pipe => "P",
        CategoryId::MechanicalEquipment => "EQ",
        CategoryId::CableTray => "CT",
        CategoryId::Stair => "ST",
        CategoryId::CurtainPanel => "CW",
        _ => "E",
    };
    format!("{prefix}-{}", el.id)
}

pub(crate) fn auto_tag_sheet_inner(
    state: &StudioState,
    actor: &str,
    sheet_id: u32,
    req: AutoTagSheetRequest,
) -> Result<(StatusCode, AutoTagSheetResponse), (StatusCode, String)> {
    if !req.leader_offset_mm.is_finite() || !(0.0..=40.0).contains(&req.leader_offset_mm) {
        return Err((StatusCode::BAD_REQUEST, "leader_offset_mm must be within [0.0, 40.0]".to_string()));
    }
    let allowed_cats: Option<Vec<CategoryId>> = match &req.categories {
        Some(list) if list.len() > MAX_TAG_CATEGORIES => {
            return Err((StatusCode::BAD_REQUEST, format!("categories array exceeds maximum of {MAX_TAG_CATEGORIES}")));
        }
        Some(list) if !list.is_empty() => {
            let mut set = Vec::with_capacity(list.len());
            for raw in list {
                let c = parse_taggable_category(raw)?;
                if !set.contains(&c) {
                    set.push(c);
                }
            }
            Some(set)
        }
        Some(_) => {
            return Err((StatusCode::BAD_REQUEST, "categories array must not be empty when provided".to_string()));
        }
        None => None,
    };

    // Lock order: writer -> history -> catalog (per studio-3d-ui SKILL.md)
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let rec = cat.sheets.get_mut(&sheet_id).ok_or_else(|| (StatusCode::NOT_FOUND, format!("sheet {sheet_id} not found")))?;
    let active_ids: BTreeSet<u32> = w.elements.iter().map(|e| e.id).collect();
    if !active_ids.contains(&rec.sheet_element_id) {
        return Err((StatusCode::NOT_FOUND, format!("sheet {sheet_id} is no longer active")));
    }
    ensure_workset_not_locked_by_other(state, actor, &rec.workset)?;

    let vp = rec
        .viewports
        .iter()
        .find(|v| v.viewport_id == req.viewport_id && active_ids.contains(&v.viewport_id))
        .cloned()
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("viewport {} not found on sheet {sheet_id}", req.viewport_id)))?;

    let model_elems: Vec<&ElementSpec> = w.elements.iter().filter(|e| crate::phase121::is_plottable_model_element(e)).collect();
    let hlr = project_viewport_hlr(&model_elems, &vp);
    let visible_ids: BTreeSet<u32> = hlr.items.iter().map(|i| i.element_id).collect();

    let existing_tagged: BTreeSet<u32> =
        rec.element_tags.iter().filter(|t| t.viewport_id == vp.viewport_id).map(|t| t.element_id).collect();

    let mut next_tag_id = rec.element_tags.iter().map(|t| t.id).max().unwrap_or(0);
    let before_tags = rec.element_tags.clone();
    let mut added_tags = Vec::new();
    let mut already_tagged_count = 0usize;

    let spiral_dirs: [(f64, f64); 8] =
        [(1.0, -1.0), (1.0, 1.0), (-1.0, -1.0), (-1.0, 1.0), (1.4, 0.0), (-1.4, 0.0), (0.0, -1.4), (0.0, 1.4)];

    for el in &model_elems {
        if !visible_ids.contains(&el.id) {
            continue;
        }
        if let Some(filter) = &allowed_cats
            && !filter.contains(&el.category)
        {
            continue;
        }
        if existing_tagged.contains(&el.id) {
            already_tagged_count += 1;
            continue;
        }
        if rec.element_tags.len() + added_tags.len() >= MAX_ELEMENT_TAGS_PER_SHEET {
            break;
        }
        next_tag_id = next_tag_id.checked_add(1).ok_or_else(|| (StatusCode::CONFLICT, "element tag ID overflow".to_string()))?;
        let slot = (existing_tagged.len() + added_tags.len()) % spiral_dirs.len();
        let ring = 1.0 + ((existing_tagged.len() + added_tags.len()) / spiral_dirs.len()) as f64 * 0.35;
        let (dx, dy) = if req.with_leaders && req.leader_offset_mm > 0.0 {
            let (sx, sy) = spiral_dirs[slot];
            (round2(sx * req.leader_offset_mm * ring), round2(sy * req.leader_offset_mm * ring))
        } else {
            (0.0, 0.0)
        };
        added_tags.push(StudioSheetElementTagRecord {
            id: next_tag_id,
            viewport_id: vp.viewport_id,
            element_id: el.id,
            category: category_name(el.category).to_string(),
            shape: tag_shape_for_category(el.category).to_string(),
            tag_text: short_tag_text(el),
            leader: req.with_leaders && req.leader_offset_mm > 0.0,
            offset_mm: [dx, dy],
        });
    }

    let did_change = !added_tags.is_empty();
    if did_change {
        rec.element_tags.extend(added_tags.iter().cloned());
        let after_tags = rec.element_tags.clone();
        hist.push_undo(StudioCommand::SheetElementTagsUpdated {
            sheet_id,
            sheet_element_id: rec.sheet_element_id,
            workset: rec.workset.clone(),
            before: before_tags,
            after: after_tags,
        });
    }

    let all_vp_tags: Vec<StudioSheetElementTagRecord> =
        rec.element_tags.iter().filter(|t| t.viewport_id == vp.viewport_id).cloned().collect();

    Ok((
        StatusCode::OK,
        AutoTagSheetResponse {
            sheet_id,
            viewport_id: vp.viewport_id,
            did_change,
            tagged_count: added_tags.len(),
            already_tagged_count,
            total_tags_on_sheet: rec.element_tags.len(),
            tags: all_vp_tags,
            undo_depth: hist.undo_stack.len(),
            redo_depth: hist.redo_stack.len(),
        },
    ))
}

pub(crate) async fn api_sheet_tag_all_not_tagged(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(sheet_id): Path<u32>,
    Json(req): Json<AutoTagSheetRequest>,
) -> Result<(StatusCode, Json<AutoTagSheetResponse>), (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    let (st, resp) = auto_tag_sheet_inner(&state, &actor.user, sheet_id, req)?;
    Ok((st, Json(resp)))
}

// ---------------------------------------------------------------------------
// 2. CSI MasterFormat Keynote Legend (POST /api/studio/sheets/{id}/keynotes/legend)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct SheetKeynoteLegendRequest {
    #[serde(default = "default_legend_scope")]
    pub scope: String,
    #[serde(default = "default_legend_title")]
    pub title: String,
    #[serde(default)]
    pub box_mm: Option<[f64; 4]>,
}

fn default_legend_scope() -> String {
    "sheet".to_string()
}

fn default_legend_title() -> String {
    "KEYNOTE LEGEND".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SheetKeynoteLegendResponse {
    pub sheet_id: u32,
    pub did_change: bool,
    pub legend: StudioSheetKeynoteLegendRecord,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

fn csi_division_name(div: &str) -> &'static str {
    match div {
        "01" => "Div 01 - General Requirements",
        "02" => "Div 02 - Existing Conditions",
        "03" => "Div 03 - Concrete",
        "04" => "Div 04 - Masonry",
        "05" => "Div 05 - Metals",
        "06" => "Div 06 - Wood, Plastics & Composites",
        "07" => "Div 07 - Thermal & Moisture Protection",
        "08" => "Div 08 - Openings",
        "09" => "Div 09 - Finishes",
        "10" => "Div 10 - Specialties",
        "21" => "Div 21 - Fire Suppression",
        "22" => "Div 22 - Plumbing",
        "23" => "Div 23 - HVAC",
        "26" => "Div 26 - Electrical",
        "27" => "Div 27 - Communications",
        "31" => "Div 31 - Earthwork",
        "32" => "Div 32 - Exterior Improvements",
        "33" => "Div 33 - Utilities",
        _ => "Project Keynote",
    }
}

fn default_csi_description(code: &str) -> &'static str {
    match code {
        "03 30 00" => "Cast-in-Place Concrete",
        "04 22 00" => "Concrete Unit Masonry (CMU)",
        "05 12 00" => "Structural Steel Framing",
        "07 21 00" => "Thermal Insulation",
        "07 54 00" => "Thermoplastic Membrane Roofing",
        "08 11 13" => "Hollow Metal Doors and Frames",
        "08 44 13" => "Glazed Aluminum Curtain Walls",
        "08 51 13" => "Aluminum Windows",
        "09 29 00" => "Gypsum Board Partition Assembly",
        "09 51 00" => "Acoustical Ceilings",
        "21 13 13" => "Wet-Pipe Sprinkler Systems",
        "22 11 16" => "Domestic Water Piping",
        "23 31 13" => "Metal Ducts",
        "26 05 33" => "Raceway and Boxes for Electrical Systems",
        _ => "See Project Specifications",
    }
}

fn normalize_csi_code(raw: &str) -> String {
    let trimmed = raw.trim();
    let compact: String = trimmed.chars().filter(|c| !matches!(c, ' ' | '\t' | '-' | '.')).collect();
    if compact.len() == 6 && compact.bytes().all(|b| b.is_ascii_digit()) {
        return format!("{} {} {}", &compact[0..2], &compact[2..4], &compact[4..6]);
    }
    trimmed.split_whitespace().collect::<Vec<_>>().join(" ").to_ascii_uppercase()
}

fn parse_keynote_label(raw: &str) -> (String, String, Option<String>) {
    let clean = raw.trim();
    if clean.is_empty() {
        return ("00 00 00".to_string(), "Project Keynote".to_string(), None);
    }
    let (code_part, custom_desc) = if let Some((left, right)) = clean.split_once(" — ") {
        (left.trim(), Some(right.trim().to_string()))
    } else if let Some((left, right)) = clean.split_once(" - ") {
        (left.trim(), Some(right.trim().to_string()))
    } else if let Some((left, right)) = clean.split_once(':') {
        (left.trim(), Some(right.trim().to_string()))
    } else {
        (clean, None)
    };
    let code = normalize_csi_code(code_part);
    let div_prefix: String = code.chars().take(2).collect();
    let division = csi_division_name(&div_prefix).to_string();
    let desc = custom_desc.filter(|d| !d.is_empty());
    (code, division, desc)
}

pub(crate) fn keynote_legend_inner(
    state: &StudioState,
    actor: &str,
    sheet_id: u32,
    req: SheetKeynoteLegendRequest,
) -> Result<(StatusCode, SheetKeynoteLegendResponse), (StatusCode, String)> {
    let scope = req.scope.trim().to_ascii_lowercase();
    if scope != "sheet" && scope != "project" {
        return Err((StatusCode::BAD_REQUEST, "scope must be 'sheet' or 'project'".to_string()));
    }
    let title = req.title.trim();
    if title.is_empty() || title.chars().count() > 80 {
        return Err((StatusCode::BAD_REQUEST, "title must be 1..=80 characters".to_string()));
    }
    if title.chars().any(|c| c.is_control()) {
        return Err((StatusCode::BAD_REQUEST, "title must not contain control characters".to_string()));
    }

    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let active_ids: BTreeSet<u32> = w.elements.iter().map(|e| e.id).collect();
    let target_meta = {
        let rec = cat.sheets.get(&sheet_id).ok_or_else(|| (StatusCode::NOT_FOUND, format!("sheet {sheet_id} not found")))?;
        if !active_ids.contains(&rec.sheet_element_id) {
            return Err((StatusCode::NOT_FOUND, format!("sheet {sheet_id} is no longer active")));
        }
        (rec.workset.clone(), rec.width_mm, rec.height_mm, rec.sheet_element_id)
    };
    ensure_workset_not_locked_by_other(state, actor, &target_meta.0)?;

    // Gather keynote_tag annotations from target sheet or entire active project
    let mut agg: BTreeMap<String, (String, String, usize)> = BTreeMap::new();
    for (sid, srec) in &cat.sheets {
        if !active_ids.contains(&srec.sheet_element_id) {
            continue;
        }
        if scope == "sheet" && *sid != sheet_id {
            continue;
        }
        for ann in &srec.annotations {
            if ann.kind != "keynote_tag" {
                continue;
            }
            let (code, division, custom_desc) = parse_keynote_label(&ann.label);
            let entry = agg.entry(code.clone()).or_insert_with(|| {
                let desc = custom_desc.clone().unwrap_or_else(|| default_csi_description(&code).to_string());
                (division, desc, 0)
            });
            if let Some(cd) = custom_desc
                && entry.1 == default_csi_description(&code)
            {
                entry.1 = cd;
            }
            entry.2 += 1;
        }
    }

    let entries: Vec<StudioKeynoteEntryRecord> = agg
        .into_iter()
        .take(MAX_KEYNOTE_LEGEND_ENTRIES)
        .map(|(code, (division, description, count))| StudioKeynoteEntryRecord { code, division, description, count })
        .collect();

    let (dx0, dy0, dx1, dy1) = drawable_area_mm(target_meta.1, target_meta.2);
    let max_w = (dx1 - dx0).max(120.0);
    let max_h = (dy1 - dy0).max(45.0);
    let raw_box = req.box_mm.unwrap_or([
        (dx1 - 210.0).max(dx0),
        dy0 + 10.0,
        200.0_f64.min(max_w),
        (32.0 + (entries.len().max(1) as f64) * 9.0).clamp(45.0, max_h),
    ]);
    for v in raw_box {
        if !v.is_finite() {
            return Err((StatusCode::BAD_REQUEST, "box_mm coordinates must be finite".to_string()));
        }
    }
    let bw = raw_box[2].clamp(120.0_f64.min(max_w), max_w);
    let bh = raw_box[3].clamp(45.0_f64.min(max_h), max_h);
    let bx = raw_box[0].clamp(dx0, (dx1 - bw).max(dx0));
    let by = raw_box[1].clamp(dy0, (dy1 - bh).max(dy0));

    let legend = StudioSheetKeynoteLegendRecord {
        title: title.to_string(),
        scope,
        box_mm: [round2(bx), round2(by), round2(bw), round2(bh)],
        entries,
    };

    let rec = cat.sheets.get_mut(&sheet_id).ok_or_else(|| (StatusCode::NOT_FOUND, format!("sheet {sheet_id} not found")))?;
    let before = rec.keynote_legend.clone();
    let did_change = serde_json::to_string(&before).ok() != serde_json::to_string(&Some(&legend)).ok();
    if did_change {
        rec.keynote_legend = Some(legend.clone());
        hist.push_undo(StudioCommand::SheetKeynoteLegendUpdated {
            sheet_id,
            sheet_element_id: target_meta.3,
            workset: target_meta.0,
            before,
            after: Some(legend.clone()),
        });
    }

    Ok((
        StatusCode::OK,
        SheetKeynoteLegendResponse { sheet_id, did_change, legend, undo_depth: hist.undo_stack.len(), redo_depth: hist.redo_stack.len() },
    ))
}

pub(crate) async fn api_sheet_keynote_legend(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(sheet_id): Path<u32>,
    Json(req): Json<SheetKeynoteLegendRequest>,
) -> Result<(StatusCode, Json<SheetKeynoteLegendResponse>), (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    let (st, resp) = keynote_legend_inner(&state, &actor.user, sheet_id, req)?;
    Ok((st, Json(resp)))
}

// ---------------------------------------------------------------------------
// 3. Cross-Sheet Callout / Section Reference Sync (POST /api/studio/sheets/{id}/references/sync)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SheetReferenceBindingInput {
    pub annotation_id: u32,
    pub target_sheet_id: u32,
    pub target_viewport_id: u32,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct SheetReferenceSyncRequest {
    #[serde(default)]
    pub bindings: Vec<SheetReferenceBindingInput>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BrokenSheetReferenceDto {
    pub annotation_id: u32,
    pub kind: String,
    pub target_sheet_id: u32,
    pub target_viewport_id: u32,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SheetBackReferenceDto {
    pub source_sheet_id: u32,
    pub source_sheet_number: String,
    pub annotation_id: u32,
    pub kind: String,
    pub target_viewport_id: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SheetReferenceSyncResponse {
    pub sheet_id: u32,
    pub did_change: bool,
    pub synced_count: usize,
    pub broken_references: Vec<BrokenSheetReferenceDto>,
    pub back_references: Vec<SheetBackReferenceDto>,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

pub(crate) fn reference_sync_inner(
    state: &StudioState,
    actor: &str,
    sheet_id: u32,
    req: SheetReferenceSyncRequest,
) -> Result<(StatusCode, SheetReferenceSyncResponse), (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let active_ids: BTreeSet<u32> = w.elements.iter().map(|e| e.id).collect();
    let (workset, sheet_element_id) = {
        let rec = cat.sheets.get(&sheet_id).ok_or_else(|| (StatusCode::NOT_FOUND, format!("sheet {sheet_id} not found")))?;
        if !active_ids.contains(&rec.sheet_element_id) {
            return Err((StatusCode::NOT_FOUND, format!("sheet {sheet_id} is no longer active")));
        }
        (rec.workset.clone(), rec.sheet_element_id)
    };
    ensure_workset_not_locked_by_other(state, actor, &workset)?;

    // Build lookup of live (sheet_id, viewport_id) -> (sheet_number, detail_number)
    let mut vp_lookup: BTreeMap<(u32, u32), (String, String)> = BTreeMap::new();
    for (sid, srec) in &cat.sheets {
        if !active_ids.contains(&srec.sheet_element_id) {
            continue;
        }
        for vp in &srec.viewports {
            if active_ids.contains(&vp.viewport_id) {
                vp_lookup.insert((*sid, vp.viewport_id), (srec.sheet_number.clone(), vp.detail_number.clone()));
            }
        }
    }

    if req.bindings.len() > MAX_REF_BINDINGS {
        return Err((StatusCode::BAD_REQUEST, format!("bindings array exceeds maximum of {MAX_REF_BINDINGS}")));
    }

    // Build fallback lookup by (SHEET_NUMBER, DETAIL_NUMBER) and single-viewport sheet
    let mut ref_by_sheet_detail: BTreeMap<(String, String), (u32, u32, String, String)> = BTreeMap::new();
    let mut ref_by_sheet_only: BTreeMap<String, Vec<(u32, u32, String, String)>> = BTreeMap::new();
    for (&(tsid, tvp), (snum, dnum)) in &vp_lookup {
        let su = snum.trim().to_ascii_uppercase();
        let du = dnum.trim().to_ascii_uppercase();
        ref_by_sheet_detail.entry((su.clone(), du)).or_insert_with(|| (tsid, tvp, snum.clone(), dnum.clone()));
        ref_by_sheet_only.entry(su).or_default().push((tsid, tvp, snum.clone(), dnum.clone()));
    }

    // Atomic pre-validation: verify ALL explicit bindings (target + source annotation + kind) before mutating
    {
        let rec_ro = cat.sheets.get(&sheet_id).ok_or_else(|| (StatusCode::NOT_FOUND, format!("sheet {sheet_id} not found")))?;
        for b in &req.bindings {
            if !vp_lookup.contains_key(&(b.target_sheet_id, b.target_viewport_id)) {
                return Err((
                    StatusCode::NOT_FOUND,
                    format!("target viewport {} on sheet {} not found or inactive", b.target_viewport_id, b.target_sheet_id),
                ));
            }
            let ann = rec_ro
                .annotations
                .iter()
                .find(|a| a.id == b.annotation_id)
                .ok_or_else(|| (StatusCode::NOT_FOUND, format!("annotation {} not found on sheet {sheet_id}", b.annotation_id)))?;
            if ann.kind != "detail_callout" && ann.kind != "section_marker" {
                return Err((
                    StatusCode::BAD_REQUEST,
                    format!("annotation {} has kind '{}' (only detail_callout and section_marker can bind to viewports)", ann.id, ann.kind),
                ));
            }
        }
    }

    let mut did_change = false;
    let mut synced_count = 0usize;
    let mut broken_references = Vec::new();
    let before_annotations: Vec<StudioSheetAnnotationRecord>;
    let after_annotations: Vec<StudioSheetAnnotationRecord>;

    {
        let rec = cat.sheets.get_mut(&sheet_id).ok_or_else(|| (StatusCode::NOT_FOUND, format!("sheet {sheet_id} not found")))?;
        before_annotations = rec.annotations.clone();

        for b in &req.bindings {
            if let Some(ann) = rec.annotations.iter_mut().find(|a| a.id == b.annotation_id)
                && (ann.target_sheet_id != Some(b.target_sheet_id) || ann.target_viewport_id != Some(b.target_viewport_id))
            {
                ann.target_sheet_id = Some(b.target_sheet_id);
                ann.target_viewport_id = Some(b.target_viewport_id);
                did_change = true;
            }
        }

        for ann in &mut rec.annotations {
            if let (Some(tsid), Some(tvp)) = (ann.target_sheet_id, ann.target_viewport_id) {
                if let Some((live_sheet_num, live_det_num)) = vp_lookup.get(&(tsid, tvp)) {
                    if ann.reference_sheet.as_deref() != Some(live_sheet_num.as_str())
                        || ann.reference_detail.as_deref() != Some(live_det_num.as_str())
                    {
                        ann.reference_sheet = Some(live_sheet_num.clone());
                        ann.reference_detail = Some(live_det_num.clone());
                        did_change = true;
                    }
                    synced_count += 1;
                } else {
                    broken_references.push(BrokenSheetReferenceDto {
                        annotation_id: ann.id,
                        kind: ann.kind.clone(),
                        target_sheet_id: tsid,
                        target_viewport_id: tvp,
                        reason: "target sheet or viewport deleted/inactive".to_string(),
                    });
                }
            } else if (ann.kind == "detail_callout" || ann.kind == "section_marker")
                && let Some(ref_sh) = ann.reference_sheet.as_deref().map(str::trim).filter(|s| !s.is_empty())
            {
                let su = ref_sh.to_ascii_uppercase();
                let du = ann.reference_detail.as_deref().map(|s| s.trim().to_ascii_uppercase()).unwrap_or_default();
                let matched = if !du.is_empty() { ref_by_sheet_detail.get(&(su.clone(), du)).cloned() } else { None }
                    .or_else(|| ref_by_sheet_only.get(&su).filter(|v| v.len() == 1).map(|v| v[0].clone()));

                if let Some((tsid, tvp, live_sheet_num, live_det_num)) = matched {
                    ann.target_sheet_id = Some(tsid);
                    ann.target_viewport_id = Some(tvp);
                    if ann.reference_sheet.as_deref() != Some(live_sheet_num.as_str())
                        || ann.reference_detail.as_deref() != Some(live_det_num.as_str())
                    {
                        ann.reference_sheet = Some(live_sheet_num);
                        ann.reference_detail = Some(live_det_num);
                    }
                    did_change = true;
                    synced_count += 1;
                } else {
                    broken_references.push(BrokenSheetReferenceDto {
                        annotation_id: ann.id,
                        kind: ann.kind.clone(),
                        target_sheet_id: 0,
                        target_viewport_id: 0,
                        reason: format!("unresolved reference_sheet '{ref_sh}'"),
                    });
                }
            }
        }
        after_annotations = rec.annotations.clone();
    }

    // Collect back-references from other active sheets pointing to viewports on `sheet_id` (post-binding, excluding self)
    let mut back_references = Vec::new();
    for (sid, srec) in &cat.sheets {
        if *sid == sheet_id || !active_ids.contains(&srec.sheet_element_id) {
            continue;
        }
        for ann in &srec.annotations {
            if ann.target_sheet_id == Some(sheet_id)
                && let Some(tvp) = ann.target_viewport_id
                && vp_lookup.contains_key(&(sheet_id, tvp))
            {
                back_references.push(SheetBackReferenceDto {
                    source_sheet_id: *sid,
                    source_sheet_number: srec.sheet_number.clone(),
                    annotation_id: ann.id,
                    kind: ann.kind.clone(),
                    target_viewport_id: tvp,
                });
            }
        }
    }

    if did_change {
        hist.push_undo(StudioCommand::SheetReferencesSynced {
            sheet_id,
            sheet_element_id,
            workset,
            before: before_annotations,
            after: after_annotations,
        });
    }

    Ok((
        StatusCode::OK,
        SheetReferenceSyncResponse {
            sheet_id,
            did_change,
            synced_count,
            broken_references,
            back_references,
            undo_depth: hist.undo_stack.len(),
            redo_depth: hist.redo_stack.len(),
        },
    ))
}

pub(crate) async fn api_sheet_reference_sync(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(sheet_id): Path<u32>,
    Json(req): Json<SheetReferenceSyncRequest>,
) -> Result<(StatusCode, Json<SheetReferenceSyncResponse>), (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    let (st, resp) = reference_sync_inner(&state, &actor.user, sheet_id, req)?;
    Ok((st, Json(resp)))
}

// ---------------------------------------------------------------------------
// 4. Shared Live Element-Tag & Keynote-Legend Renderers (SVG, PDF 1.7, DXF R12)
// ---------------------------------------------------------------------------

pub(crate) struct LiveTagGeom {
    pub(crate) anchor_x: f64,
    pub(crate) anchor_y: f64,
    pub(crate) head_x: f64,
    pub(crate) head_y: f64,
    pub(crate) leader: bool,
    pub(crate) shape: String,
    pub(crate) label: String,
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn project_live_element_tags(
    tags: &[StudioSheetElementTagRecord],
    vp: &StudioViewportRecord,
    elements: &[ElementSpec],
    hlr: &HlrProjectionOutput,
    ox: f64,
    oy: f64,
    scale_mm_per_m: f64,
    vp_bounds: [f64; 4],
) -> Vec<LiveTagGeom> {
    let [vp_x0, vp_y0, vp_x1, vp_y1] = vp_bounds;
    let visible_ids: BTreeSet<u32> = hlr.items.iter().map(|i| i.element_id).collect();
    let mut out = Vec::new();
    for t in tags.iter().filter(|t| t.viewport_id == vp.viewport_id) {
        if !visible_ids.contains(&t.element_id) {
            continue;
        }
        let Some(el) = elements.iter().find(|e| e.id == t.element_id) else {
            continue;
        };
        let (ru0, rv0, ru1, rv1) = project_element_2d(el, &vp.kind);
        if !ru0.is_finite() || !rv0.is_finite() || !ru1.is_finite() || !rv1.is_finite() {
            continue;
        }
        let u_mid = 0.5 * (ru0.min(ru1) + ru0.max(ru1));
        let v_mid = 0.5 * (rv0.min(rv1) + rv0.max(rv1));
        let ax = ox + (u_mid - hlr.min_u) * scale_mm_per_m;
        let ay = oy + (hlr.max_v - v_mid) * scale_mm_per_m;
        if ax < vp_x0 - 2.0 || ax > vp_x1 + 2.0 || ay < vp_y0 - 2.0 || ay > vp_y1 + 2.0 {
            continue;
        }
        let hx = (ax + t.offset_mm[0]).clamp(vp_x0 + 8.0, (vp_x1 - 8.0).max(vp_x0 + 8.0));
        let hy = (ay + t.offset_mm[1]).clamp(vp_y0 + 5.0, (vp_y1 - 5.0).max(vp_y0 + 5.0));
        out.push(LiveTagGeom {
            anchor_x: ax,
            anchor_y: ay,
            head_x: hx,
            head_y: hy,
            leader: t.leader,
            shape: t.shape.clone(),
            label: t.tag_text.clone(),
        });
    }
    out
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_svg_element_tags(
    svg: &mut String,
    tags: &[StudioSheetElementTagRecord],
    vp: &StudioViewportRecord,
    elements: &[ElementSpec],
    hlr: &HlrProjectionOutput,
    ox: f64,
    oy: f64,
    scale_mm_per_m: f64,
    vp_bounds: [f64; 4],
) {
    let live = project_live_element_tags(tags, vp, elements, hlr, ox, oy, scale_mm_per_m, vp_bounds);
    if live.is_empty() {
        return;
    }
    let _ = writeln!(svg, "    <g class=\"element-tags\" clip-path=\"url(#clip-vp-{})\">", vp.viewport_id);
    for t in &live {
        if t.leader {
            let _ = writeln!(
                svg,
                "      <line x1=\"{:.2}\" y1=\"{:.2}\" x2=\"{:.2}\" y2=\"{:.2}\" stroke=\"#334155\" stroke-width=\"0.18\"/>",
                t.anchor_x, t.anchor_y, t.head_x, t.head_y
            );
        }
        let (hx, hy) = (t.head_x, t.head_y);
        match t.shape.as_str() {
            "circle" => {
                let _ = writeln!(
                    svg,
                    "      <circle cx=\"{hx:.2}\" cy=\"{hy:.2}\" r=\"4.2\" fill=\"#ffffff\" stroke=\"#0f172a\" stroke-width=\"0.30\"/>"
                );
            }
            "hexagon" => {
                let _ = writeln!(
                    svg,
                    "      <polygon points=\"{:.2},{:.2} {:.2},{:.2} {:.2},{:.2} {:.2},{:.2} {:.2},{:.2} {:.2},{:.2}\" fill=\"#ffffff\" stroke=\"#0f172a\" stroke-width=\"0.30\"/>",
                    hx - 4.8,
                    hy,
                    hx - 2.4,
                    hy - 3.6,
                    hx + 2.4,
                    hy - 3.6,
                    hx + 4.8,
                    hy,
                    hx + 2.4,
                    hy + 3.6,
                    hx - 2.4,
                    hy + 3.6
                );
            }
            "diamond" => {
                let _ = writeln!(
                    svg,
                    "      <polygon points=\"{:.2},{:.2} {:.2},{:.2} {:.2},{:.2} {:.2},{:.2}\" fill=\"#ffffff\" stroke=\"#0f172a\" stroke-width=\"0.30\"/>",
                    hx,
                    hy - 4.5,
                    hx + 5.2,
                    hy,
                    hx,
                    hy + 4.5,
                    hx - 5.2,
                    hy
                );
            }
            "box" => {
                let _ = writeln!(
                    svg,
                    "      <rect x=\"{:.2}\" y=\"{:.2}\" width=\"13.0\" height=\"6.6\" fill=\"#ffffff\" stroke=\"#0f172a\" stroke-width=\"0.30\"/>",
                    hx - 6.5,
                    hy - 3.3
                );
            }
            _ => {
                let _ = writeln!(
                    svg,
                    "      <rect x=\"{:.2}\" y=\"{:.2}\" width=\"13.0\" height=\"6.0\" rx=\"2.8\" fill=\"#ffffff\" stroke=\"#0f172a\" stroke-width=\"0.30\"/>",
                    hx - 6.5,
                    hy - 3.0
                );
            }
        }
        let _ = writeln!(
            svg,
            "      <text x=\"{hx:.2}\" y=\"{:.2}\" text-anchor=\"middle\" font-family=\"sans-serif\" font-size=\"3.6\" font-weight=\"bold\" fill=\"#0f172a\">{}</text>",
            hy + 1.2,
            xml_escape(&t.label)
        );
    }
    let _ = writeln!(svg, "    </g>");
}

pub(crate) fn render_svg_keynote_legend(svg: &mut String, rec: &StudioSheetRecord) {
    let Some(legend) = &rec.keynote_legend else {
        return;
    };
    let [bx, by, bw, bh] = legend.box_mm;
    let _ = writeln!(svg, "  <g class=\"keynote-legend\">");
    let _ = writeln!(
        svg,
        "    <rect x=\"{bx:.2}\" y=\"{by:.2}\" width=\"{bw:.2}\" height=\"{bh:.2}\" fill=\"#ffffff\" stroke=\"#0f172a\" stroke-width=\"0.40\"/>"
    );
    let _ = writeln!(
        svg,
        "    <rect x=\"{bx:.2}\" y=\"{by:.2}\" width=\"{bw:.2}\" height=\"10.0\" fill=\"#f1f5f9\" stroke=\"#0f172a\" stroke-width=\"0.35\"/>"
    );
    let _ = writeln!(
        svg,
        "    <text x=\"{:.2}\" y=\"{:.2}\" font-family=\"sans-serif\" font-size=\"5.5\" font-weight=\"bold\" fill=\"#0f172a\">{}</text>",
        bx + 4.0,
        by + 6.8,
        xml_escape(&legend.title)
    );
    let mut row_y = by + 17.5;
    for entry in &legend.entries {
        if row_y > by + bh - 3.0 {
            break;
        }
        let _ = writeln!(
            svg,
            "    <line x1=\"{bx:.2}\" y1=\"{:.2}\" x2=\"{:.2}\" y2=\"{:.2}\" stroke=\"#cbd5e1\" stroke-width=\"0.20\"/>",
            row_y + 2.0,
            bx + bw,
            row_y + 2.0
        );
        let _ = writeln!(
            svg,
            "    <text x=\"{:.2}\" y=\"{row_y:.2}\" font-family=\"sans-serif\" font-size=\"4.4\" font-weight=\"bold\" fill=\"#0f172a\">{}</text>",
            bx + 4.0,
            xml_escape(&entry.code)
        );
        let _ = writeln!(
            svg,
            "    <text x=\"{:.2}\" y=\"{row_y:.2}\" font-family=\"sans-serif\" font-size=\"4.2\" fill=\"#334155\">{} (x{})</text>",
            bx + 34.0,
            xml_escape(&entry.description),
            entry.count
        );
        row_y += 8.5;
    }
    let _ = writeln!(svg, "  </g>");
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_pdf_element_tags(
    s: &mut String,
    h_mm: f64,
    monochrome: bool,
    tags: &[StudioSheetElementTagRecord],
    vp: &StudioViewportRecord,
    elements: &[ElementSpec],
    hlr: &HlrProjectionOutput,
    ox: f64,
    oy: f64,
    scale_mm_per_m: f64,
    vp_bounds: [f64; 4],
    base_bytes: usize,
) -> Result<(), (StatusCode, String)> {
    let live = project_live_element_tags(tags, vp, elements, hlr, ox, oy, scale_mm_per_m, vp_bounds);
    if live.is_empty() {
        return Ok(());
    }
    let ink_stroke = pdf_stroke_color(monochrome, "0.06 0.09 0.16", "0.08");
    let ink_fill = pdf_fill_color(monochrome, "0.06 0.09 0.16", "0.08");
    let bg_fill = pdf_fill_color(monochrome, "1 1 1", "1");
    let pt_x = |mm: f64| mm * MM_TO_PT;
    let pt_y = |svg_mm: f64| (h_mm - svg_mm) * MM_TO_PT;

    for t in &live {
        if base_bytes.saturating_add(s.len()) > MAX_PLOT_BYTES {
            return Err((StatusCode::PAYLOAD_TOO_LARGE, format!("batch PDF exceeds {MAX_PLOT_BYTES} byte cap")));
        }
        if t.leader {
            let _ = writeln!(
                s,
                "[] 0 d {ink_stroke} {:.2} w {:.2} {:.2} m {:.2} {:.2} l S",
                0.18 * MM_TO_PT,
                pt_x(t.anchor_x),
                pt_y(t.anchor_y),
                pt_x(t.head_x),
                pt_y(t.head_y)
            );
        }
        let w = 13.0_f64;
        let h = 6.0_f64;
        let _ = writeln!(
            s,
            "{bg_fill} {ink_stroke} {:.2} w {:.2} {:.2} {:.2} {:.2} re B",
            0.30 * MM_TO_PT,
            pt_x(t.head_x - w * 0.5),
            pt_y(t.head_y + h * 0.5),
            w * MM_TO_PT,
            h * MM_TO_PT
        );
        let esc = pdf_escape_ascii(&t.label);
        let _ = writeln!(s, "BT /F1 5.0 Tf {ink_fill} {:.2} {:.2} Td ({esc}) Tj ET", pt_x(t.head_x - 4.5), pt_y(t.head_y + 1.2));
    }
    Ok(())
}

pub(crate) fn render_pdf_keynote_legend(
    s: &mut String,
    h_mm: f64,
    monochrome: bool,
    rec: &StudioSheetRecord,
    base_bytes: usize,
) -> Result<(), (StatusCode, String)> {
    let Some(legend) = &rec.keynote_legend else {
        return Ok(());
    };
    let ink_stroke = pdf_stroke_color(monochrome, "0.06 0.09 0.16", "0.08");
    let ink_fill = pdf_fill_color(monochrome, "0.06 0.09 0.16", "0.08");
    let bg_fill = pdf_fill_color(monochrome, "1 1 1", "1");
    let hdr_fill = pdf_fill_color(monochrome, "0.94 0.96 0.98", "0.94");
    let pt_x = |mm: f64| mm * MM_TO_PT;
    let pt_y = |svg_mm: f64| (h_mm - svg_mm) * MM_TO_PT;
    let [bx, by, bw, bh] = legend.box_mm;

    let _ = writeln!(
        s,
        "{bg_fill} {ink_stroke} {:.2} w {:.2} {:.2} {:.2} {:.2} re B",
        0.35 * MM_TO_PT,
        pt_x(bx),
        pt_y(by + bh),
        bw * MM_TO_PT,
        bh * MM_TO_PT
    );
    let _ = writeln!(
        s,
        "{hdr_fill} {ink_stroke} {:.2} w {:.2} {:.2} {:.2} {:.2} re B",
        0.30 * MM_TO_PT,
        pt_x(bx),
        pt_y(by + 10.0),
        bw * MM_TO_PT,
        10.0 * MM_TO_PT
    );
    let _ =
        writeln!(s, "BT /F1 7.0 Tf {ink_fill} {:.2} {:.2} Td ({}) Tj ET", pt_x(bx + 4.0), pt_y(by + 7.0), pdf_escape_ascii(&legend.title));
    let mut row_y = by + 17.5;
    for entry in &legend.entries {
        if base_bytes.saturating_add(s.len()) > MAX_PLOT_BYTES {
            return Err((StatusCode::PAYLOAD_TOO_LARGE, format!("batch PDF exceeds {MAX_PLOT_BYTES} byte cap")));
        }
        if row_y > by + bh - 3.0 {
            break;
        }
        let line_txt = format!("{} - {} (x{})", entry.code, entry.description, entry.count);
        let _ = writeln!(s, "BT /F1 5.5 Tf {ink_fill} {:.2} {:.2} Td ({}) Tj ET", pt_x(bx + 4.0), pt_y(row_y), pdf_escape_ascii(&line_txt));
        row_y += 8.5;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_dxf_element_tags(
    dxf: &mut String,
    entity_count: &mut usize,
    x_off: f64,
    h_mm: f64,
    tags: &[StudioSheetElementTagRecord],
    vp: &StudioViewportRecord,
    elements: &[ElementSpec],
    hlr: &HlrProjectionOutput,
    ox: f64,
    oy: f64,
    scale_mm_per_m: f64,
    vp_bounds: [f64; 4],
) -> Result<(), (StatusCode, String)> {
    let live = project_live_element_tags(tags, vp, elements, hlr, ox, oy, scale_mm_per_m, vp_bounds);
    for t in &live {
        if dxf.len().saturating_add(DXF_TAIL_RESERVE) > MAX_PLOT_BYTES {
            return Err((StatusCode::PAYLOAD_TOO_LARGE, format!("batch DXF exceeds {MAX_PLOT_BYTES} byte cap")));
        }
        if t.leader {
            let _ = writeln!(
                dxf,
                "0\nLINE\n8\nA-ANNO-SYMB\n6\nCONTINUOUS\n10\n{:.3}\n20\n{:.3}\n30\n0.0\n11\n{:.3}\n21\n{:.3}\n31\n0.0",
                x_off + t.anchor_x,
                h_mm - t.anchor_y,
                x_off + t.head_x,
                h_mm - t.head_y
            );
            *entity_count += 1;
        }
        let clean = sanitize_dxf_text(&t.label);
        let _ =
            writeln!(dxf, "0\nTEXT\n8\nA-ANNO-SYMB\n10\n{:.3}\n20\n{:.3}\n30\n0.0\n40\n3.5\n1\n{clean}", x_off + t.head_x, h_mm - t.head_y);
        *entity_count += 1;
    }
    Ok(())
}

pub(crate) fn render_dxf_keynote_legend(
    dxf: &mut String,
    entity_count: &mut usize,
    x_off: f64,
    h_mm: f64,
    rec: &StudioSheetRecord,
) -> Result<(), (StatusCode, String)> {
    let Some(legend) = &rec.keynote_legend else {
        return Ok(());
    };
    if dxf.len().saturating_add(DXF_TAIL_RESERVE) > MAX_PLOT_BYTES {
        return Err((StatusCode::PAYLOAD_TOO_LARGE, format!("batch DXF exceeds {MAX_PLOT_BYTES} byte cap")));
    }
    let [bx, by, bw, bh] = legend.box_mm;
    let x0 = x_off + bx;
    let y0 = h_mm - (by + bh);
    let x1 = x0 + bw;
    let y1 = h_mm - by;
    let _ = writeln!(
        dxf,
        "0\nPOLYLINE\n8\nA-ANNO-SYMB\n6\nCONTINUOUS\n66\n1\n70\n1\n0\nVERTEX\n8\nA-ANNO-SYMB\n10\n{x0:.3}\n20\n{y0:.3}\n30\n0.0\n0\nVERTEX\n8\nA-ANNO-SYMB\n10\n{x1:.3}\n20\n{y0:.3}\n30\n0.0\n0\nVERTEX\n8\nA-ANNO-SYMB\n10\n{x1:.3}\n20\n{y1:.3}\n30\n0.0\n0\nVERTEX\n8\nA-ANNO-SYMB\n10\n{x0:.3}\n20\n{y1:.3}\n30\n0.0\n0\nSEQEND\n8\nA-ANNO-SYMB"
    );
    *entity_count += 1;
    let title_clean = sanitize_dxf_text(&legend.title);
    let _ = writeln!(dxf, "0\nTEXT\n8\nA-ANNO-SYMB\n10\n{:.3}\n20\n{:.3}\n30\n0.0\n40\n5.0\n1\n{title_clean}", x0 + 4.0, h_mm - (by + 7.0));
    *entity_count += 1;
    let mut row_y = by + 17.5;
    for entry in &legend.entries {
        if dxf.len().saturating_add(DXF_TAIL_RESERVE) > MAX_PLOT_BYTES {
            return Err((StatusCode::PAYLOAD_TOO_LARGE, format!("batch DXF exceeds {MAX_PLOT_BYTES} byte cap")));
        }
        if row_y > by + bh - 3.0 {
            break;
        }
        let row_clean = sanitize_dxf_text(&format!("{} - {} (x{})", entry.code, entry.description, entry.count));
        let _ = writeln!(dxf, "0\nTEXT\n8\nA-ANNO-SYMB\n10\n{:.3}\n20\n{:.3}\n30\n0.0\n40\n3.8\n1\n{row_clean}", x0 + 4.0, h_mm - row_y);
        *entity_count += 1;
        row_y += 8.5;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// 5. MCP Dispatch Helpers (Tools #367-#369)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct McpAutoTagArgs {
    sheet_id: u32,
    viewport_id: u32,
    #[serde(default)]
    categories: Option<Vec<String>>,
    #[serde(default = "default_true")]
    with_leaders: bool,
    #[serde(default = "default_leader_offset_mm")]
    leader_offset_mm: f64,
}

pub(crate) fn mcp_sheet_tag_all_not_tagged(
    state: &StudioState,
    actor: &str,
    role: Role,
    args: Value,
) -> Result<Value, (StatusCode, String)> {
    if !matches!(role, Role::Editor | Role::Admin) {
        return Err((StatusCode::FORBIDDEN, "Editor or Admin role required for revcraft_sheet_tag_all_not_tagged".to_string()));
    }
    let parsed: McpAutoTagArgs = serde_json::from_value(args)
        .map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid revcraft_sheet_tag_all_not_tagged arguments: {e}")))?;
    let req = AutoTagSheetRequest {
        viewport_id: parsed.viewport_id,
        categories: parsed.categories,
        with_leaders: parsed.with_leaders,
        leader_offset_mm: parsed.leader_offset_mm,
    };
    let (_, resp) = auto_tag_sheet_inner(state, actor, parsed.sheet_id, req)?;
    serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("serialize tag_all failed: {e}")))
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct McpKeynoteLegendArgs {
    sheet_id: u32,
    #[serde(default = "default_legend_scope")]
    scope: String,
    #[serde(default = "default_legend_title")]
    title: String,
    #[serde(default)]
    box_mm: Option<[f64; 4]>,
}

pub(crate) fn mcp_sheet_keynote_legend(state: &StudioState, actor: &str, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    if !matches!(role, Role::Editor | Role::Admin) {
        return Err((StatusCode::FORBIDDEN, "Editor or Admin role required for revcraft_sheet_keynote_legend".to_string()));
    }
    let parsed: McpKeynoteLegendArgs = serde_json::from_value(args)
        .map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid revcraft_sheet_keynote_legend arguments: {e}")))?;
    let req = SheetKeynoteLegendRequest { scope: parsed.scope, title: parsed.title, box_mm: parsed.box_mm };
    let (_, resp) = keynote_legend_inner(state, actor, parsed.sheet_id, req)?;
    serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("serialize keynote_legend failed: {e}")))
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct McpReferenceSyncArgs {
    sheet_id: u32,
    #[serde(default)]
    bindings: Vec<SheetReferenceBindingInput>,
}

pub(crate) fn mcp_sheet_reference_sync(state: &StudioState, actor: &str, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    if !matches!(role, Role::Editor | Role::Admin) {
        return Err((StatusCode::FORBIDDEN, "Editor or Admin role required for revcraft_sheet_reference_sync".to_string()));
    }
    let parsed: McpReferenceSyncArgs = serde_json::from_value(args)
        .map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid revcraft_sheet_reference_sync arguments: {e}")))?;
    let req = SheetReferenceSyncRequest { bindings: parsed.bindings };
    let (_, resp) = reference_sync_inner(state, actor, parsed.sheet_id, req)?;
    serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("serialize reference_sync failed: {e}")))
}
