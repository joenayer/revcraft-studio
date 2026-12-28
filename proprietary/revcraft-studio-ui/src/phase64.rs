//! Phase 64: Revit View Graphics & Selection Box Parity —
//! 1. Override Graphics in View by Element (EOD) (`GET/POST /api/studio/view/overrides`, MCP `#193 revcraft_override_element_graphics`)
//! 2. Selection Box (BX — Fit 3D Section Box to Selection) (`POST /api/studio/section-box/from-selection`, MCP `#194 revcraft_selection_box_bx`)
//! 3. Rule-Based View Graphic Filters (VV/VG) (`GET/POST /api/studio/view/filters`, `DELETE /api/studio/view/filters/{name}`, MCP `#195 revcraft_manage_view_filter`)

use std::collections::BTreeSet;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use revcraft_cloud_workshare::Role;
use serde::{Deserialize, Serialize};

use crate::{
    MAX_COORD_M, StudioCatalog, StudioCommand, StudioSectionBox, StudioState, ft_to_m, is_3d_model_category, require_studio_role,
    workset_for_category,
};

pub(crate) const MAX_OVERRIDE_BATCH: usize = 64;
pub(crate) const MAX_BX_ELEMENTS: usize = 64;
pub(crate) const MAX_BX_PADDING_M: f64 = 50.0;
pub(crate) const MAX_VIEW_FILTERS: usize = 32;
pub(crate) const MAX_FILTER_NAME_LEN: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ElementGraphicOverride {
    pub color_hex: Option<String>,
    pub transparency_pct: u8,
    pub halftone: bool,
    pub line_weight: Option<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StudioViewGraphicFilter {
    pub name: String,
    pub category: Option<String>,
    pub level_name: Option<String>,
    pub workset: Option<String>,
    pub mark_contains: Option<String>,
    pub color_hex: Option<String>,
    pub transparency_pct: u8,
    pub halftone: bool,
    pub visible: bool,
    pub enabled: bool,
}

pub(crate) fn prune_graphic_overrides(cat: &mut StudioCatalog, removed_id: u32) {
    cat.graphic_overrides.remove(&removed_id);
}

fn validate_color_hex(raw: &str) -> Result<String, (StatusCode, String)> {
    let trimmed = raw.trim();
    let bytes = trimmed.as_bytes();
    if bytes.len() != 7 || bytes[0] != b'#' || !bytes[1..].iter().all(|b| b.is_ascii_hexdigit()) {
        return Err((StatusCode::BAD_REQUEST, "color_hex must be a #RRGGBB hex string".to_string()));
    }
    Ok(trimmed.to_ascii_uppercase())
}

fn validate_filter_name(raw: &str) -> Result<String, (StatusCode, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed == "."
        || trimmed == ".."
        || trimmed.len() > MAX_FILTER_NAME_LEN
        || trimmed.chars().any(|c| c.is_control() || c == '/' || c == '\\')
    {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("view filter name must be 1..={MAX_FILTER_NAME_LEN} chars without slashes, dot-segments, or control characters"),
        ));
    }
    Ok(trimmed.to_string())
}

fn validate_opt_filter_text(raw: Option<String>, label: &str, max_len: usize) -> Result<Option<String>, (StatusCode, String)> {
    match raw {
        Some(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() || trimmed.len() > max_len || trimmed.chars().any(char::is_control) {
                return Err((StatusCode::BAD_REQUEST, format!("{label} must be 1..={max_len} non-control chars")));
            }
            Ok(Some(trimmed.to_string()))
        }
        None => Ok(None),
    }
}

// ---------------------------------------------------------------------------
// 1. Override Graphics in View by Element (EOD)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ElementGraphicOverrideDto {
    pub element_id: u32,
    pub color_hex: Option<String>,
    pub transparency_pct: u8,
    pub halftone: bool,
    pub line_weight: Option<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ListGraphicOverridesResponse {
    pub overrides: Vec<ElementGraphicOverrideDto>,
    pub total_overrides: usize,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApplyGraphicOverridesRequest {
    pub element_ids: Vec<u32>,
    #[serde(default)]
    pub clear: bool,
    #[serde(default)]
    pub color_hex: Option<String>,
    #[serde(default)]
    pub transparency_pct: Option<u8>,
    #[serde(default)]
    pub halftone: Option<bool>,
    #[serde(default)]
    pub line_weight: Option<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApplyGraphicOverridesResponse {
    pub updated_count: usize,
    pub total_overrides: usize,
    pub overrides: Vec<ElementGraphicOverrideDto>,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OverrideElementGraphicsMcpRequest {
    pub action: String,
    #[serde(default)]
    pub element_ids: Option<Vec<u32>>,
    #[serde(default)]
    pub color_hex: Option<String>,
    #[serde(default)]
    pub transparency_pct: Option<u8>,
    #[serde(default)]
    pub halftone: Option<bool>,
    #[serde(default)]
    pub line_weight: Option<u8>,
}

pub(crate) async fn list_graphic_overrides(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<ListGraphicOverridesResponse>, (StatusCode, String)> {
    let _actor = require_studio_role(&state, &headers, Role::Viewer)?;
    let resp = list_graphic_overrides_inner(&state)?;
    Ok(Json(resp))
}

pub(crate) fn list_graphic_overrides_inner(state: &StudioState) -> Result<ListGraphicOverridesResponse, (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let live: BTreeSet<u32> = w.elements.iter().filter(|e| e.placed && is_3d_model_category(e.category)).map(|e| e.id).collect();
    let overrides: Vec<ElementGraphicOverrideDto> = cat
        .graphic_overrides
        .iter()
        .filter(|(id, _)| live.contains(id))
        .map(|(&element_id, ov)| ElementGraphicOverrideDto {
            element_id,
            color_hex: ov.color_hex.clone(),
            transparency_pct: ov.transparency_pct,
            halftone: ov.halftone,
            line_weight: ov.line_weight,
        })
        .collect();
    let total_overrides = overrides.len();
    Ok(ListGraphicOverridesResponse { overrides, total_overrides })
}

pub(crate) async fn apply_graphic_overrides(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<ApplyGraphicOverridesRequest>,
) -> Result<Json<ApplyGraphicOverridesResponse>, (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    let resp = apply_graphic_overrides_inner(&state, &actor.user, req)?;
    Ok(Json(resp))
}

pub(crate) fn apply_graphic_overrides_inner(
    state: &StudioState,
    actor: &str,
    req: ApplyGraphicOverridesRequest,
) -> Result<ApplyGraphicOverridesResponse, (StatusCode, String)> {
    if req.element_ids.is_empty() || req.element_ids.len() > MAX_OVERRIDE_BATCH {
        return Err((StatusCode::BAD_REQUEST, format!("element_ids must contain 1..={MAX_OVERRIDE_BATCH} elements")));
    }
    let mut seen: BTreeSet<u32> = BTreeSet::new();
    for &id in &req.element_ids {
        if !seen.insert(id) {
            return Err((StatusCode::BAD_REQUEST, format!("duplicate element_id {id} in element_ids")));
        }
    }

    let target_override = if req.clear {
        None
    } else {
        let color_hex = match &req.color_hex {
            Some(c) => Some(validate_color_hex(c)?),
            None => None,
        };
        let transparency_pct = req.transparency_pct.unwrap_or(0);
        if transparency_pct > 90 {
            return Err((StatusCode::BAD_REQUEST, "transparency_pct must be in 0..=90".to_string()));
        }
        let halftone = req.halftone.unwrap_or(false);
        if let Some(lw) = req.line_weight
            && !(1..=16).contains(&lw)
        {
            return Err((StatusCode::BAD_REQUEST, "line_weight must be in 1..=16".to_string()));
        }
        if color_hex.is_none() && transparency_pct == 0 && !halftone && req.line_weight.is_none() {
            return Err((
                StatusCode::BAD_REQUEST,
                "provide at least one graphic override property (color_hex, transparency_pct > 0, halftone, or line_weight) or set clear=true".to_string(),
            ));
        }
        Some(ElementGraphicOverride { color_hex, transparency_pct, halftone, line_weight: req.line_weight })
    };

    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    for &id in &req.element_ids {
        if !w.elements.iter().any(|e| e.id == id && e.placed && is_3d_model_category(e.category)) {
            return Err((StatusCode::NOT_FOUND, format!("placed 3D element {id} not found")));
        }
    }
    let live: BTreeSet<u32> = w.elements.iter().filter(|e| e.placed && is_3d_model_category(e.category)).map(|e| e.id).collect();

    // Canonical lock order: writer -> history -> catalog (hold writer read guard across mutation to prevent TOCTOU orphan overrides)
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let mut changes: Vec<(u32, Option<ElementGraphicOverride>, Option<ElementGraphicOverride>)> = Vec::new();
    for &id in &req.element_ids {
        let before = cat.graphic_overrides.get(&id).cloned();
        if before != target_override {
            changes.push((id, before, target_override.clone()));
        }
    }

    let updated_count = changes.len();
    if !changes.is_empty() {
        for (id, _, after) in &changes {
            if let Some(ov) = after {
                cat.graphic_overrides.insert(*id, ov.clone());
            } else {
                cat.graphic_overrides.remove(id);
            }
        }
        hist.push_undo(StudioCommand::GraphicOverridesChanged { changes });
    }

    let overrides: Vec<ElementGraphicOverrideDto> = cat
        .graphic_overrides
        .iter()
        .filter(|(id, _)| live.contains(id))
        .map(|(&element_id, ov)| ElementGraphicOverrideDto {
            element_id,
            color_hex: ov.color_hex.clone(),
            transparency_pct: ov.transparency_pct,
            halftone: ov.halftone,
            line_weight: ov.line_weight,
        })
        .collect();
    let total_overrides = overrides.len();
    let undo_depth = hist.undo_stack.len();
    let redo_depth = hist.redo_stack.len();
    drop(cat);
    drop(hist);
    drop(w);

    if updated_count > 0 {
        state.emit_studio_event(
            "graphic_overrides_changed",
            actor,
            req.element_ids.first().copied(),
            Some(format!("updated {updated_count} graphic override(s)")),
        );
    }

    Ok(ApplyGraphicOverridesResponse { updated_count, total_overrides, overrides, undo_depth, redo_depth })
}

pub(crate) fn override_element_graphics_mcp_inner(
    state: &StudioState,
    actor: &str,
    role: Role,
    req: OverrideElementGraphicsMcpRequest,
) -> Result<serde_json::Value, (StatusCode, String)> {
    match req.action.trim().to_ascii_lowercase().as_str() {
        "list" => {
            let resp = list_graphic_overrides_inner(state)?;
            serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        }
        "apply" => {
            if !crate::phase8::role_satisfies(role, Role::Editor) {
                return Err((StatusCode::FORBIDDEN, "editor role required to apply graphic overrides".to_string()));
            }
            let element_ids =
                req.element_ids.ok_or_else(|| (StatusCode::BAD_REQUEST, "element_ids is required for action 'apply'".to_string()))?;
            let resp = apply_graphic_overrides_inner(
                state,
                actor,
                ApplyGraphicOverridesRequest {
                    element_ids,
                    clear: false,
                    color_hex: req.color_hex,
                    transparency_pct: req.transparency_pct,
                    halftone: req.halftone,
                    line_weight: req.line_weight,
                },
            )?;
            serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        }
        "clear" => {
            if !crate::phase8::role_satisfies(role, Role::Editor) {
                return Err((StatusCode::FORBIDDEN, "editor role required to clear graphic overrides".to_string()));
            }
            let element_ids =
                req.element_ids.ok_or_else(|| (StatusCode::BAD_REQUEST, "element_ids is required for action 'clear'".to_string()))?;
            let resp = apply_graphic_overrides_inner(
                state,
                actor,
                ApplyGraphicOverridesRequest {
                    element_ids,
                    clear: true,
                    color_hex: None,
                    transparency_pct: None,
                    halftone: None,
                    line_weight: None,
                },
            )?;
            serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        }
        _ => Err((StatusCode::BAD_REQUEST, "unknown action: expected 'apply', 'clear', or 'list'".to_string())),
    }
}

// ---------------------------------------------------------------------------
// 2. Selection Box (BX — Fit 3D Section Box to Selection)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SelectionBoxFromSelectionRequest {
    #[serde(default)]
    pub element_ids: Vec<u32>,
    #[serde(default)]
    pub padding_m: Option<f64>,
    #[serde(default)]
    pub clear: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SelectionBoxFromSelectionResponse {
    pub section_box: StudioSectionBox,
    pub fitted_count: usize,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SelectionBoxBxMcpRequest {
    pub action: String,
    #[serde(default)]
    pub element_ids: Option<Vec<u32>>,
    #[serde(default)]
    pub padding_m: Option<f64>,
}

pub(crate) async fn selection_box_from_selection(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<SelectionBoxFromSelectionRequest>,
) -> Result<Json<SelectionBoxFromSelectionResponse>, (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    let resp = selection_box_from_selection_inner(&state, &actor.user, req)?;
    Ok(Json(resp))
}

fn section_boxes_equal(a: &StudioSectionBox, b: &StudioSectionBox) -> bool {
    a.enabled == b.enabled && (0..3).all(|i| (a.min_m[i] - b.min_m[i]).abs() < 1e-6 && (a.max_m[i] - b.max_m[i]).abs() < 1e-6)
}

pub(crate) fn selection_box_from_selection_inner(
    state: &StudioState,
    actor: &str,
    req: SelectionBoxFromSelectionRequest,
) -> Result<SelectionBoxFromSelectionResponse, (StatusCode, String)> {
    let computed_fit: Option<(StudioSectionBox, usize)> = if req.clear {
        None
    } else {
        if req.element_ids.is_empty() || req.element_ids.len() > MAX_BX_ELEMENTS {
            return Err((StatusCode::BAD_REQUEST, format!("element_ids must contain 1..={MAX_BX_ELEMENTS} elements")));
        }
        let mut seen: BTreeSet<u32> = BTreeSet::new();
        for &id in &req.element_ids {
            if !seen.insert(id) {
                return Err((StatusCode::BAD_REQUEST, format!("duplicate element_id {id} in element_ids")));
            }
        }
        let padding_m = req.padding_m.unwrap_or(0.5);
        if !padding_m.is_finite() || !(0.0..=MAX_BX_PADDING_M).contains(&padding_m) {
            return Err((StatusCode::BAD_REQUEST, format!("padding_m must be finite and in 0.0..={MAX_BX_PADDING_M}")));
        }

        let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
        let mut min_m = [f64::INFINITY; 3];
        let mut max_m = [f64::NEG_INFINITY; 3];
        for &id in &req.element_ids {
            let el = w
                .elements
                .iter()
                .find(|e| e.id == id && e.placed && is_3d_model_category(e.category))
                .ok_or_else(|| (StatusCode::NOT_FOUND, format!("placed 3D element {id} not found")))?;
            for ax in 0..3 {
                let lo = ft_to_m(el.bbox.min[ax]);
                let hi = ft_to_m(el.bbox.max[ax]);
                if !lo.is_finite() || !hi.is_finite() || hi < lo {
                    return Err((StatusCode::BAD_REQUEST, format!("element {id} has invalid bounding box on axis {ax}")));
                }
                if lo < min_m[ax] {
                    min_m[ax] = lo;
                }
                if hi > max_m[ax] {
                    max_m[ax] = hi;
                }
            }
        }
        drop(w);

        for ax in 0..3 {
            min_m[ax] = (min_m[ax] - padding_m).clamp(-MAX_COORD_M, MAX_COORD_M);
            max_m[ax] = (max_m[ax] + padding_m).clamp(-MAX_COORD_M, MAX_COORD_M);
            if !min_m[ax].is_finite() || !max_m[ax].is_finite() || max_m[ax] <= min_m[ax] {
                return Err((StatusCode::BAD_REQUEST, format!("computed section box axis {ax} is degenerate")));
            }
        }
        Some((StudioSectionBox { enabled: true, min_m, max_m }, req.element_ids.len()))
    };

    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut sb = state.section_box.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "section box lock poisoned".to_string()))?;
    let before = sb.clone();
    let (after_sb, fitted_count) = match computed_fit {
        Some(fit) => fit,
        None => {
            let mut next = before.clone();
            next.enabled = false;
            (next, 0)
        }
    };
    let changed = !section_boxes_equal(&before, &after_sb);
    if changed {
        *sb = after_sb.clone();
        hist.push_undo(StudioCommand::SectionBoxChanged { before, after: after_sb.clone() });
    }
    let undo_depth = hist.undo_stack.len();
    let redo_depth = hist.redo_stack.len();
    drop(sb);
    drop(hist);

    if changed {
        state.emit_studio_event(
            "section_box_updated",
            actor,
            req.element_ids.first().copied(),
            Some(format!("BX section box enabled={} (fitted={fitted_count})", after_sb.enabled)),
        );
    }

    Ok(SelectionBoxFromSelectionResponse { section_box: after_sb, fitted_count, undo_depth, redo_depth })
}

pub(crate) fn selection_box_bx_mcp_inner(
    state: &StudioState,
    actor: &str,
    role: Role,
    req: SelectionBoxBxMcpRequest,
) -> Result<serde_json::Value, (StatusCode, String)> {
    match req.action.trim().to_ascii_lowercase().as_str() {
        "status" => {
            let sb =
                state.section_box.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "section box lock poisoned".to_string()))?.clone();
            serde_json::to_value(sb).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        }
        "fit" => {
            if !crate::phase8::role_satisfies(role, Role::Editor) {
                return Err((StatusCode::FORBIDDEN, "editor role required to fit selection box (BX)".to_string()));
            }
            let element_ids =
                req.element_ids.ok_or_else(|| (StatusCode::BAD_REQUEST, "element_ids is required for action 'fit'".to_string()))?;
            let resp = selection_box_from_selection_inner(
                state,
                actor,
                SelectionBoxFromSelectionRequest { element_ids, padding_m: req.padding_m, clear: false },
            )?;
            serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        }
        "clear" => {
            if !crate::phase8::role_satisfies(role, Role::Editor) {
                return Err((StatusCode::FORBIDDEN, "editor role required to clear selection box (BX)".to_string()));
            }
            let resp = selection_box_from_selection_inner(
                state,
                actor,
                SelectionBoxFromSelectionRequest { element_ids: Vec::new(), padding_m: None, clear: true },
            )?;
            serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        }
        _ => Err((StatusCode::BAD_REQUEST, "unknown action: expected 'fit', 'clear', or 'status'".to_string())),
    }
}

// ---------------------------------------------------------------------------
// 3. Rule-Based View Graphic Filters (VV / VG)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ViewGraphicFilterDto {
    pub name: String,
    pub category: Option<String>,
    pub level_name: Option<String>,
    pub workset: Option<String>,
    pub mark_contains: Option<String>,
    pub color_hex: Option<String>,
    pub transparency_pct: u8,
    pub halftone: bool,
    pub visible: bool,
    pub enabled: bool,
    pub matched_ids: Vec<u32>,
    pub matched_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ListViewFiltersResponse {
    pub filters: Vec<ViewGraphicFilterDto>,
    pub total_filters: usize,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpsertViewFilterRequest {
    pub name: String,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub level_name: Option<String>,
    #[serde(default)]
    pub workset: Option<String>,
    #[serde(default)]
    pub mark_contains: Option<String>,
    #[serde(default)]
    pub color_hex: Option<String>,
    #[serde(default)]
    pub transparency_pct: Option<u8>,
    #[serde(default)]
    pub halftone: Option<bool>,
    #[serde(default)]
    pub visible: Option<bool>,
    #[serde(default)]
    pub enabled: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ViewFilterMutationResponse {
    pub action: String,
    pub filter: Option<ViewGraphicFilterDto>,
    pub total_filters: usize,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManageViewFilterMcpRequest {
    pub action: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub level_name: Option<String>,
    #[serde(default)]
    pub workset: Option<String>,
    #[serde(default)]
    pub mark_contains: Option<String>,
    #[serde(default)]
    pub color_hex: Option<String>,
    #[serde(default)]
    pub transparency_pct: Option<u8>,
    #[serde(default)]
    pub halftone: Option<bool>,
    #[serde(default)]
    pub visible: Option<bool>,
    #[serde(default)]
    pub enabled: Option<bool>,
}

fn evaluate_filter(w: &revcraft_rvt_writer::RvtWriter, cat: &StudioCatalog, f: &StudioViewGraphicFilter) -> ViewGraphicFilterDto {
    let mut matched_ids = Vec::new();
    let needle = f.mark_contains.as_deref().map(str::to_ascii_lowercase);
    for el in &w.elements {
        if !el.placed || !is_3d_model_category(el.category) {
            continue;
        }
        if let Some(ref want_cat) = f.category
            && !format!("{:?}", el.category).eq_ignore_ascii_case(want_cat)
        {
            continue;
        }
        if let Some(ref want_ws) = f.workset
            && !workset_for_category(el.category).eq_ignore_ascii_case(want_ws)
        {
            continue;
        }
        if let Some(ref want_lvl) = f.level_name {
            let lvl_name = el
                .refs
                .iter()
                .find_map(|r| u32::try_from(*r).ok().and_then(|lid| w.levels.iter().find(|l| l.id == lid)))
                .map(|l| l.name.as_str())
                .or_else(|| cat.element_meta.get(&el.id).map(|m| m.level_name.as_str()))
                .unwrap_or("Unassigned");
            if !lvl_name.eq_ignore_ascii_case(want_lvl) {
                continue;
            }
        }
        if let Some(ref sub) = needle {
            let mark = cat.element_meta.get(&el.id).map(|m| m.mark.as_str()).unwrap_or("");
            if !mark.to_ascii_lowercase().contains(sub) {
                continue;
            }
        }
        matched_ids.push(el.id);
    }
    matched_ids.sort_unstable();
    let matched_count = matched_ids.len();
    ViewGraphicFilterDto {
        name: f.name.clone(),
        category: f.category.clone(),
        level_name: f.level_name.clone(),
        workset: f.workset.clone(),
        mark_contains: f.mark_contains.clone(),
        color_hex: f.color_hex.clone(),
        transparency_pct: f.transparency_pct,
        halftone: f.halftone,
        visible: f.visible,
        enabled: f.enabled,
        matched_ids,
        matched_count,
    }
}

pub(crate) async fn list_view_filters(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<ListViewFiltersResponse>, (StatusCode, String)> {
    let _actor = require_studio_role(&state, &headers, Role::Viewer)?;
    let resp = list_view_filters_inner(&state)?;
    Ok(Json(resp))
}

pub(crate) fn list_view_filters_inner(state: &StudioState) -> Result<ListViewFiltersResponse, (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let filters: Vec<ViewGraphicFilterDto> = cat.view_graphic_filters.values().map(|f| evaluate_filter(&w, &cat, f)).collect();
    let total_filters = filters.len();
    Ok(ListViewFiltersResponse { filters, total_filters })
}

pub(crate) async fn upsert_view_filter(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<UpsertViewFilterRequest>,
) -> Result<(StatusCode, Json<ViewFilterMutationResponse>), (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    let resp = upsert_view_filter_inner(&state, &actor.user, req)?;
    Ok((StatusCode::CREATED, Json(resp)))
}

pub(crate) fn upsert_view_filter_inner(
    state: &StudioState,
    actor: &str,
    req: UpsertViewFilterRequest,
) -> Result<ViewFilterMutationResponse, (StatusCode, String)> {
    let name = validate_filter_name(&req.name)?;
    let category = validate_opt_filter_text(req.category, "category", 64)?;
    let level_name = validate_opt_filter_text(req.level_name, "level_name", 80)?;
    let workset = validate_opt_filter_text(req.workset, "workset", 64)?;
    let mark_contains = validate_opt_filter_text(req.mark_contains, "mark_contains", 64)?;
    if category.is_none() && level_name.is_none() && workset.is_none() && mark_contains.is_none() {
        return Err((
            StatusCode::BAD_REQUEST,
            "at least one filter predicate (category, level_name, workset, or mark_contains) is required".to_string(),
        ));
    }
    let color_hex = match &req.color_hex {
        Some(c) => Some(validate_color_hex(c)?),
        None => None,
    };
    let transparency_pct = req.transparency_pct.unwrap_or(0);
    if transparency_pct > 90 {
        return Err((StatusCode::BAD_REQUEST, "transparency_pct must be in 0..=90".to_string()));
    }
    let filter = StudioViewGraphicFilter {
        name: name.clone(),
        category,
        level_name,
        workset,
        mark_contains,
        color_hex,
        transparency_pct,
        halftone: req.halftone.unwrap_or(false),
        visible: req.visible.unwrap_or(true),
        enabled: req.enabled.unwrap_or(true),
    };

    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let before = cat.view_graphic_filters.get(&name).cloned();
    if before.is_none() && cat.view_graphic_filters.len() >= MAX_VIEW_FILTERS {
        return Err((StatusCode::BAD_REQUEST, format!("view filter limit ({MAX_VIEW_FILTERS}) reached")));
    }

    let changed = before.as_ref() != Some(&filter);
    if changed {
        cat.view_graphic_filters.insert(name.clone(), filter.clone());
        hist.push_undo(StudioCommand::ViewFilterChanged { name: name.clone(), before, after: Some(filter.clone()) });
    }
    let dto = evaluate_filter(&w, &cat, &filter);
    let total_filters = cat.view_graphic_filters.len();
    let undo_depth = hist.undo_stack.len();
    let redo_depth = hist.redo_stack.len();
    drop(cat);
    drop(hist);
    drop(w);

    if changed {
        state.emit_studio_event("view_filters_changed", actor, None, Some(format!("upserted view filter '{name}'")));
    }

    Ok(ViewFilterMutationResponse { action: "upsert".to_string(), filter: Some(dto), total_filters, undo_depth, redo_depth })
}

pub(crate) async fn delete_view_filter(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(raw_name): Path<String>,
) -> Result<Json<ViewFilterMutationResponse>, (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    let resp = delete_view_filter_inner(&state, &actor.user, &raw_name)?;
    Ok(Json(resp))
}

pub(crate) fn delete_view_filter_inner(
    state: &StudioState,
    actor: &str,
    raw_name: &str,
) -> Result<ViewFilterMutationResponse, (StatusCode, String)> {
    let name = validate_filter_name(raw_name)?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let before =
        cat.view_graphic_filters.remove(&name).ok_or_else(|| (StatusCode::NOT_FOUND, format!("view filter '{name}' not found")))?;
    hist.push_undo(StudioCommand::ViewFilterChanged { name: name.clone(), before: Some(before), after: None });
    let total_filters = cat.view_graphic_filters.len();
    let undo_depth = hist.undo_stack.len();
    let redo_depth = hist.redo_stack.len();
    drop(cat);
    drop(hist);

    state.emit_studio_event("view_filters_changed", actor, None, Some(format!("deleted view filter '{name}'")));

    Ok(ViewFilterMutationResponse { action: "delete".to_string(), filter: None, total_filters, undo_depth, redo_depth })
}

pub(crate) fn manage_view_filter_mcp_inner(
    state: &StudioState,
    actor: &str,
    role: Role,
    req: ManageViewFilterMcpRequest,
) -> Result<serde_json::Value, (StatusCode, String)> {
    match req.action.trim().to_ascii_lowercase().as_str() {
        "list" => {
            let resp = list_view_filters_inner(state)?;
            serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        }
        "upsert" => {
            if !crate::phase8::role_satisfies(role, Role::Editor) {
                return Err((StatusCode::FORBIDDEN, "editor role required to upsert view filters".to_string()));
            }
            let name = req.name.ok_or_else(|| (StatusCode::BAD_REQUEST, "name is required for action 'upsert'".to_string()))?;
            let resp = upsert_view_filter_inner(
                state,
                actor,
                UpsertViewFilterRequest {
                    name,
                    category: req.category,
                    level_name: req.level_name,
                    workset: req.workset,
                    mark_contains: req.mark_contains,
                    color_hex: req.color_hex,
                    transparency_pct: req.transparency_pct,
                    halftone: req.halftone,
                    visible: req.visible,
                    enabled: req.enabled,
                },
            )?;
            serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        }
        "delete" => {
            if !crate::phase8::role_satisfies(role, Role::Editor) {
                return Err((StatusCode::FORBIDDEN, "editor role required to delete view filters".to_string()));
            }
            let name = req.name.ok_or_else(|| (StatusCode::BAD_REQUEST, "name is required for action 'delete'".to_string()))?;
            let resp = delete_view_filter_inner(state, actor, &name)?;
            serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        }
        _ => Err((StatusCode::BAD_REQUEST, "unknown action: expected 'upsert', 'delete', or 'list'".to_string())),
    }
}
