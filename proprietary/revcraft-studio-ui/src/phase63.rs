//! Phase 63: Revit Multi-Story & Selection/View Parity — Paste Aligned to Selected Levels,
//! Select All Instances & Filtered Selection (SA), and Saved Selection Sets (Save/Load/List/Delete),
//! with canonical writer->history->catalog lock order, workset-lease enforcement, hosted-opening
//! host remapping, live delete/reset pruning, and 1-step Undo/Redo.

use std::collections::{BTreeMap, BTreeSet};

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use revcraft_cloud_workshare::Role;
use revcraft_rvt_writer::{ElementSpec, FeetBox, LevelSpec, RvtWriter};
use serde::{Deserialize, Serialize};

use super::phase5::StudioCatalog;
use super::phase10::element_belongs_to_level;
use super::{
    MAX_COORD_M, MAX_DUPLICATE_SOURCES, MAX_STUDIO_ELEMENTS, StudioCommand, StudioElementMetadata, StudioState, default_mark_for_element,
    ensure_workset_not_locked_by_other, ft_to_m, is_3d_model_category, next_unique_mark, require_studio_role, resolve_element_yaw_rad,
    workset_for_category,
};

pub(crate) const MAX_PASTE_TARGET_LEVELS: usize = 32;
pub(crate) const MAX_PASTE_OUTPUT_ELEMENTS: usize = 256;
pub(crate) const MAX_SELECTION_SETS: usize = 64;
pub(crate) const MAX_SELECTION_SET_ELEMENTS: usize = 256;
pub(crate) const MAX_SELECTION_SET_NAME_LEN: usize = 64;

/// Remove a deleted element ID from all saved selection sets (dropping sets only if user deletes them;
/// empty sets remain visible with `element_ids: []` or pruned cleanly).
pub(crate) fn prune_selection_sets(cat: &mut StudioCatalog, removed_id: u32) {
    for ids in cat.selection_sets.values_mut() {
        ids.retain(|&id| id != removed_id);
    }
}

fn resolve_element_level<'a>(w: &'a RvtWriter, e: &ElementSpec, cat: &StudioCatalog) -> Option<&'a LevelSpec> {
    if let Some(lvl) = w.levels.iter().find(|l| element_belongs_to_level(w, e, cat, l)) {
        return Some(lvl);
    }
    // Fallback: nearest level by element min_z elevation
    w.levels.iter().min_by(|a, b| (e.bbox.min[2] - a.elevation_feet).abs().total_cmp(&(e.bbox.min[2] - b.elevation_feet).abs()))
}

// ---------------------------------------------------------------------------
// 1. Paste Aligned to Selected Levels
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PasteAlignedLevelsRequest {
    pub element_ids: Vec<u32>,
    pub target_level_names: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PasteAlignedLevelsResponse {
    pub created_ids: Vec<u32>,
    pub created_count: usize,
    pub target_levels: Vec<String>,
    pub skipped_same_level: usize,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

pub(crate) async fn paste_aligned_levels(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<PasteAlignedLevelsRequest>,
) -> Result<(StatusCode, Json<PasteAlignedLevelsResponse>), (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    let resp = paste_aligned_levels_inner(&state, &actor.user, req)?;
    Ok((StatusCode::CREATED, Json(resp)))
}

pub(crate) fn paste_aligned_levels_inner(
    state: &StudioState,
    actor: &str,
    req: PasteAlignedLevelsRequest,
) -> Result<PasteAlignedLevelsResponse, (StatusCode, String)> {
    if req.element_ids.is_empty() || req.element_ids.len() > MAX_DUPLICATE_SOURCES {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("element_ids must contain 1..={MAX_DUPLICATE_SOURCES} unique placed 3D element IDs"),
        ));
    }
    let mut seen_el = BTreeSet::new();
    for &id in &req.element_ids {
        if !seen_el.insert(id) {
            return Err((StatusCode::BAD_REQUEST, format!("duplicate element_id {id} in element_ids")));
        }
    }
    if req.target_level_names.is_empty() || req.target_level_names.len() > MAX_PASTE_TARGET_LEVELS {
        return Err((StatusCode::BAD_REQUEST, format!("target_level_names must contain 1..={MAX_PASTE_TARGET_LEVELS} unique level names")));
    }
    let mut normalized_targets: Vec<String> = Vec::with_capacity(req.target_level_names.len());
    let mut seen_lvl_lower = BTreeSet::new();
    for raw in &req.target_level_names {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.len() > 80 || trimmed.chars().any(char::is_control) {
            return Err((StatusCode::BAD_REQUEST, "target_level_names entries must be 1..=80 non-control chars".to_string()));
        }
        let lower = trimmed.to_ascii_lowercase();
        if !seen_lvl_lower.insert(lower) {
            return Err((StatusCode::BAD_REQUEST, format!("duplicate target level '{trimmed}'")));
        }
        normalized_targets.push(trimmed.to_string());
    }

    // Acquire locks in canonical writer -> history -> catalog order.
    let mut w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    // Resolve all target levels against live RvtWriter levels.
    let mut target_levels: Vec<LevelSpec> = Vec::with_capacity(normalized_targets.len());
    for name in &normalized_targets {
        let lvl = w
            .levels
            .iter()
            .find(|l| l.name.eq_ignore_ascii_case(name))
            .ok_or_else(|| (StatusCode::NOT_FOUND, format!("level '{name}' not found")))?;
        target_levels.push(lvl.clone());
    }

    // Resolve all source elements and collect touched discipline worksets.
    let mut sources: Vec<ElementSpec> = Vec::with_capacity(req.element_ids.len());
    let mut touched_worksets: BTreeSet<&'static str> = BTreeSet::new();
    for &id in &req.element_ids {
        let el = w
            .elements
            .iter()
            .find(|e| e.id == id && e.placed && is_3d_model_category(e.category))
            .ok_or_else(|| (StatusCode::NOT_FOUND, format!("placed 3D element {id} not found")))?;
        touched_worksets.insert(workset_for_category(el.category));
        sources.push(el.clone());
    }

    // Check active workset leases across all touched disciplines BEFORE mutating.
    for ws in &touched_worksets {
        ensure_workset_not_locked_by_other(state, actor, ws)?;
    }

    // Pre-allocate monotonic element IDs and validate every output before mutating.
    let mut next_id = w
        .elements
        .iter()
        .map(|e| e.id)
        .max()
        .unwrap_or(1999)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "element id overflow".to_string()))?;
    let mut existing_marks: BTreeSet<String> = w
        .parameters
        .iter()
        .filter(|p| p.name.eq_ignore_ascii_case("Mark"))
        .filter_map(|p| match &p.value {
            revcraft_rvt_writer::ParameterValue::Text(s) => Some(s.clone()),
            _ => None,
        })
        .collect();
    for e in &w.elements {
        if let Some(m) = cat.element_meta.get(&e.id)
            && !m.mark.is_empty()
        {
            existing_marks.insert(m.mark.clone());
        }
    }

    let mut created_elements: Vec<ElementSpec> = Vec::new();
    let mut created_phases = Vec::new();
    let mut created_meta: Vec<(u32, StudioElementMetadata)> = Vec::new();
    let mut created_transforms = Vec::new();
    let mut created_params = Vec::new();
    let mut created_ids: Vec<u32> = Vec::new();
    let mut skipped_same_level: usize = 0;

    for target_lvl in &target_levels {
        // First pass: assign new IDs per source element on this level so hosted openings can remap host_wall_id.
        let mut level_id_map: BTreeMap<u32, u32> = BTreeMap::new();
        let mut level_pairs: Vec<(&ElementSpec, Option<LevelSpec>, u32)> = Vec::new();
        for src in &sources {
            let src_lvl = resolve_element_level(&w, src, &cat).cloned();
            if src_lvl.as_ref().is_some_and(|l| l.id == target_lvl.id) {
                skipped_same_level += 1;
                continue;
            }
            let new_id = next_id;
            next_id = next_id.checked_add(1).ok_or_else(|| (StatusCode::BAD_REQUEST, "element id overflow".to_string()))?;
            level_id_map.insert(src.id, new_id);
            level_pairs.push((src, src_lvl, new_id));
        }

        for (src, src_lvl, new_id) in level_pairs {
            if created_elements.len() >= MAX_PASTE_OUTPUT_ELEMENTS {
                return Err((
                    StatusCode::BAD_REQUEST,
                    format!("paste output exceeds max {MAX_PASTE_OUTPUT_ELEMENTS} elements per request"),
                ));
            }
            let src_elev_ft = src_lvl.as_ref().map_or(0.0, |l| l.elevation_feet);
            let dz_ft = target_lvl.elevation_feet - src_elev_ft;
            let new_min_z_m = ft_to_m(src.bbox.min[2] + dz_ft);
            let new_max_z_m = ft_to_m(src.bbox.max[2] + dz_ft);
            if !new_min_z_m.is_finite() || !new_max_z_m.is_finite() || new_min_z_m.abs() > MAX_COORD_M || new_max_z_m.abs() > MAX_COORD_M {
                return Err((
                    StatusCode::BAD_REQUEST,
                    format!("pasting element {} to level '{}' exceeds +/-{MAX_COORD_M} m Z bounds", src.id, target_lvl.name),
                ));
            }

            let mut new_el = src.clone();
            new_el.id = new_id;
            new_el.bbox = FeetBox::from_feet(
                [src.bbox.min[0], src.bbox.min[1], src.bbox.min[2] + dz_ft],
                [src.bbox.max[0], src.bbox.max[1], src.bbox.max[2] + dz_ft],
            )
            .map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid shifted bbox: {e}")))?;

            // Remap level ref and optional host_wall_id ref.
            let old_host_wall_id = cat.element_meta.get(&src.id).and_then(|m| m.host_wall_id);
            let remapped_host_wall_id = old_host_wall_id.and_then(|hid| level_id_map.get(&hid).copied());
            let old_level_id = src_lvl.as_ref().map(|l| u64::from(l.id));
            let mut updated_refs: Vec<u64> = Vec::with_capacity(new_el.refs.len());
            for &r in &new_el.refs {
                if old_host_wall_id.is_some_and(|hid| u64::from(hid) == r) {
                    if let Some(new_hid) = remapped_host_wall_id {
                        updated_refs.push(u64::from(new_hid));
                    }
                } else if old_level_id.is_some_and(|lid| lid == r) {
                    updated_refs.push(u64::from(target_lvl.id));
                } else {
                    updated_refs.push(r);
                }
            }
            new_el.refs = updated_refs;

            let mut meta = cat.element_meta.get(&src.id).cloned().unwrap_or_else(|| StudioElementMetadata {
                type_id: None,
                mark: default_mark_for_element(src.category, new_id),
                comments: String::new(),
                level_name: target_lvl.name.clone(),
                unit_cost_override_usd: None,
                yaw_rad: Some(resolve_element_yaw_rad(&w, &cat, src.id)),
                host_wall_id: None,
            });
            meta.level_name = target_lvl.name.clone();
            meta.host_wall_id = remapped_host_wall_id;
            let unique_mark = next_unique_mark(&meta.mark, &existing_marks);
            existing_marks.insert(unique_mark.clone());
            meta.mark = unique_mark;

            if let Some(ph) = w.element_phases.iter().rfind(|p| p.element_id == src.id) {
                let mut cp = *ph;
                cp.element_id = new_id;
                created_phases.push(cp);
            }
            let new_min_m = [ft_to_m(new_el.bbox.min[0]), ft_to_m(new_el.bbox.min[1]), new_min_z_m];
            let new_max_m = [ft_to_m(new_el.bbox.max[0]), ft_to_m(new_el.bbox.max[1]), new_max_z_m];
            if let Some(tf) = w.element_transforms.iter().rfind(|t| t.element_id == src.id) {
                let mut ctf = tf.clone();
                ctf.element_id = new_id;
                ctf.bbox_min_m = new_min_m;
                ctf.bbox_max_m = new_max_m;
                created_transforms.push(ctf);
            }
            for p in w
                .parameters
                .iter()
                .filter(|p| p.element_id == src.id && !p.name.eq_ignore_ascii_case("Mark") && !p.name.eq_ignore_ascii_case("Level"))
            {
                let mut cp = p.clone();
                cp.element_id = new_id;
                created_params.push(cp);
            }

            created_ids.push(new_id);
            created_elements.push(new_el);
            created_meta.push((new_id, meta));
        }
    }

    if created_elements.is_empty() {
        return Err((StatusCode::BAD_REQUEST, "all selected elements already belong to the requested target level(s)".to_string()));
    }
    if w.elements.len() + created_elements.len() > MAX_STUDIO_ELEMENTS {
        return Err((StatusCode::BAD_REQUEST, format!("studio element limit ({MAX_STUDIO_ELEMENTS}) exceeded")));
    }

    // Apply atomically.
    for el in &created_elements {
        cat.hidden_elements.remove(&el.id);
        w.add_element(el.clone());
    }
    w.element_phases.extend(created_phases.iter().copied());
    for tf in &created_transforms {
        w.add_element_transform(tf.clone());
    }
    w.parameters.extend(created_params.iter().cloned());
    for (id, m) in &created_meta {
        cat.element_meta.insert(*id, m.clone());
    }

    hist.push_undo(StudioCommand::ElementsDuplicated {
        elements: created_elements,
        phases: created_phases,
        meta: created_meta,
        transforms: created_transforms,
        parameters: created_params,
    });
    let undo_depth = hist.undo_stack.len();
    let redo_depth = hist.redo_stack.len();
    let resolved_level_names: Vec<String> = target_levels.into_iter().map(|l| l.name).collect();
    let created_count = created_ids.len();
    drop(cat);
    drop(hist);
    drop(w);

    state.emit_studio_event(
        "elements_pasted_aligned_levels",
        actor,
        created_ids.first().copied(),
        Some(format!("pasted {created_count} element(s) to {} level(s)", resolved_level_names.len())),
    );

    Ok(PasteAlignedLevelsResponse {
        created_ids,
        created_count,
        target_levels: resolved_level_names,
        skipped_same_level,
        undo_depth,
        redo_depth,
    })
}

// ---------------------------------------------------------------------------
// 2. Select All Instances & Filtered Query (Revit SA)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SelectInstancesRequest {
    #[serde(default)]
    pub source_element_id: Option<u32>,
    #[serde(default)]
    pub match_type: bool,
    #[serde(default)]
    pub match_level: bool,
    #[serde(default)]
    pub match_workset: bool,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub level_name: Option<String>,
    #[serde(default)]
    pub workset: Option<String>,
    #[serde(default)]
    pub type_id: Option<u32>,
    #[serde(default)]
    pub mark_contains: Option<String>,
    #[serde(default)]
    pub include_hidden: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SelectInstancesResponse {
    pub element_ids: Vec<u32>,
    pub matched_count: usize,
    pub by_category: BTreeMap<String, usize>,
    pub by_level: BTreeMap<String, usize>,
}

pub(crate) async fn select_instances(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<SelectInstancesRequest>,
) -> Result<Json<SelectInstancesResponse>, (StatusCode, String)> {
    let _actor = require_studio_role(&state, &headers, Role::Viewer)?;
    let resp = select_instances_inner(&state, req)?;
    Ok(Json(resp))
}

pub(crate) fn select_instances_inner(
    state: &StudioState,
    req: SelectInstancesRequest,
) -> Result<SelectInstancesResponse, (StatusCode, String)> {
    if req.source_element_id.is_none()
        && req.category.is_none()
        && req.level_name.is_none()
        && req.workset.is_none()
        && req.type_id.is_none()
        && req.mark_contains.is_none()
    {
        return Err((
            StatusCode::BAD_REQUEST,
            "at least one selector (source_element_id, category, level_name, workset, type_id, or mark_contains) is required".to_string(),
        ));
    }

    let mark_filter = match &req.mark_contains {
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() || trimmed.len() > 64 || trimmed.chars().any(char::is_control) {
                return Err((StatusCode::BAD_REQUEST, "mark_contains must be 1..=64 non-control chars".to_string()));
            }
            Some(trimmed.to_ascii_lowercase())
        }
        None => None,
    };

    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let mut target_cat_lower = match &req.category {
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() || trimmed.len() > 64 || trimmed.chars().any(char::is_control) {
                return Err((StatusCode::BAD_REQUEST, "category must be 1..=64 non-control chars".to_string()));
            }
            Some(trimmed.to_ascii_lowercase())
        }
        None => None,
    };
    let mut target_type_id = req.type_id;
    let mut target_level_lower = match &req.level_name {
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() || trimmed.len() > 80 || trimmed.chars().any(char::is_control) {
                return Err((StatusCode::BAD_REQUEST, "level_name must be 1..=80 non-control chars".to_string()));
            }
            Some(trimmed.to_ascii_lowercase())
        }
        None => None,
    };
    let mut target_workset_lower = match &req.workset {
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() || trimmed.len() > 64 || trimmed.chars().any(char::is_control) {
                return Err((StatusCode::BAD_REQUEST, "workset must be 1..=64 non-control chars".to_string()));
            }
            Some(trimmed.to_ascii_lowercase())
        }
        None => None,
    };

    if let Some(src_id) = req.source_element_id {
        let src = w
            .elements
            .iter()
            .find(|e| e.id == src_id && e.placed && is_3d_model_category(e.category))
            .ok_or_else(|| (StatusCode::NOT_FOUND, format!("placed 3D element {src_id} not found")))?;
        if target_cat_lower.is_none() {
            target_cat_lower = Some(format!("{:?}", src.category).to_ascii_lowercase());
        }
        if req.match_type && target_type_id.is_none() {
            target_type_id = cat.element_meta.get(&src.id).and_then(|m| m.type_id);
        }
        if req.match_level && target_level_lower.is_none() {
            if let Some(lvl) = resolve_element_level(&w, src, &cat) {
                target_level_lower = Some(lvl.name.to_ascii_lowercase());
            } else if let Some(m) = cat.element_meta.get(&src.id) {
                target_level_lower = Some(m.level_name.to_ascii_lowercase());
            }
        }
        if req.match_workset && target_workset_lower.is_none() {
            target_workset_lower = Some(workset_for_category(src.category).to_ascii_lowercase());
        }
    }

    let mut element_ids: Vec<u32> = Vec::new();
    let mut by_category: BTreeMap<String, usize> = BTreeMap::new();
    let mut by_level: BTreeMap<String, usize> = BTreeMap::new();

    for el in &w.elements {
        if !el.placed || !is_3d_model_category(el.category) {
            continue;
        }
        if !req.include_hidden && cat.hidden_elements.contains(&el.id) {
            continue;
        }
        let cat_name = format!("{:?}", el.category);
        if let Some(ref want_cat) = target_cat_lower
            && !cat_name.eq_ignore_ascii_case(want_cat)
        {
            continue;
        }
        if let Some(want_tid) = target_type_id
            && cat.element_meta.get(&el.id).and_then(|m| m.type_id) != Some(want_tid)
        {
            continue;
        }
        let ws = workset_for_category(el.category);
        if let Some(ref want_ws) = target_workset_lower
            && !ws.eq_ignore_ascii_case(want_ws)
        {
            continue;
        }
        let lvl_name = resolve_element_level(&w, el, &cat)
            .map(|l| l.name.clone())
            .or_else(|| cat.element_meta.get(&el.id).map(|m| m.level_name.clone()))
            .unwrap_or_else(|| "Unassigned".to_string());
        if let Some(ref want_lvl) = target_level_lower
            && !lvl_name.eq_ignore_ascii_case(want_lvl)
        {
            continue;
        }
        if let Some(ref needle) = mark_filter {
            let mark = cat.element_meta.get(&el.id).map(|m| m.mark.as_str()).unwrap_or("");
            if !mark.to_ascii_lowercase().contains(needle) {
                continue;
            }
        }

        element_ids.push(el.id);
        *by_category.entry(cat_name).or_insert(0) += 1;
        *by_level.entry(lvl_name).or_insert(0) += 1;
    }

    element_ids.sort_unstable();
    let matched_count = element_ids.len();
    Ok(SelectInstancesResponse { element_ids, matched_count, by_category, by_level })
}

// ---------------------------------------------------------------------------
// 3. Saved Selection Sets (Save / Load / List / Delete)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedSelectionSetDto {
    pub name: String,
    pub element_ids: Vec<u32>,
    pub count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ListSelectionSetsResponse {
    pub sets: Vec<SavedSelectionSetDto>,
    pub total_sets: usize,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SaveSelectionSetRequest {
    pub name: String,
    pub element_ids: Vec<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SelectionSetMutationResponse {
    pub action: String,
    pub name: String,
    pub element_ids: Vec<u32>,
    pub count: usize,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManageSelectionSetMcpRequest {
    pub action: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub element_ids: Option<Vec<u32>>,
}

fn validate_selection_set_name(raw: &str) -> Result<String, (StatusCode, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed == "."
        || trimmed == ".."
        || trimmed.len() > MAX_SELECTION_SET_NAME_LEN
        || trimmed.chars().any(|c| c.is_control() || c == '/' || c == '\\')
    {
        return Err((
            StatusCode::BAD_REQUEST,
            format!(
                "selection set name must be 1..={MAX_SELECTION_SET_NAME_LEN} chars without slashes, dot-segments, or control characters"
            ),
        ));
    }
    Ok(trimmed.to_string())
}

pub(crate) async fn list_selection_sets(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<ListSelectionSetsResponse>, (StatusCode, String)> {
    let _actor = require_studio_role(&state, &headers, Role::Viewer)?;
    let resp = list_selection_sets_inner(&state)?;
    Ok(Json(resp))
}

pub(crate) fn list_selection_sets_inner(state: &StudioState) -> Result<ListSelectionSetsResponse, (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let live: BTreeSet<u32> = w.elements.iter().filter(|e| e.placed && is_3d_model_category(e.category)).map(|e| e.id).collect();
    let sets: Vec<SavedSelectionSetDto> = cat
        .selection_sets
        .iter()
        .map(|(name, ids)| {
            let live_ids: Vec<u32> = ids.iter().copied().filter(|id| live.contains(id)).collect();
            let count = live_ids.len();
            SavedSelectionSetDto { name: name.clone(), element_ids: live_ids, count }
        })
        .collect();
    let total_sets = sets.len();
    Ok(ListSelectionSetsResponse { sets, total_sets })
}

pub(crate) async fn save_selection_set(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<SaveSelectionSetRequest>,
) -> Result<(StatusCode, Json<SelectionSetMutationResponse>), (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    let resp = save_selection_set_inner(&state, &actor.user, req)?;
    Ok((StatusCode::CREATED, Json(resp)))
}

pub(crate) fn save_selection_set_inner(
    state: &StudioState,
    actor: &str,
    req: SaveSelectionSetRequest,
) -> Result<SelectionSetMutationResponse, (StatusCode, String)> {
    let name = validate_selection_set_name(&req.name)?;
    if req.element_ids.is_empty() || req.element_ids.len() > MAX_SELECTION_SET_ELEMENTS {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("element_ids must contain 1..={MAX_SELECTION_SET_ELEMENTS} unique placed 3D element IDs"),
        ));
    }
    let mut unique_ids: Vec<u32> = Vec::with_capacity(req.element_ids.len());
    let mut seen = BTreeSet::new();
    for &id in &req.element_ids {
        if !seen.insert(id) {
            return Err((StatusCode::BAD_REQUEST, format!("duplicate element_id {id} in element_ids")));
        }
        unique_ids.push(id);
    }
    unique_ids.sort_unstable();

    // Canonical lock order: writer -> history -> catalog
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    for &id in &unique_ids {
        if !w.elements.iter().any(|e| e.id == id && e.placed && is_3d_model_category(e.category)) {
            return Err((StatusCode::NOT_FOUND, format!("placed 3D element {id} not found")));
        }
    }

    let before = cat.selection_sets.get(&name).cloned();
    if before.is_none() && cat.selection_sets.len() >= MAX_SELECTION_SETS {
        return Err((StatusCode::BAD_REQUEST, format!("selection set limit ({MAX_SELECTION_SETS}) reached")));
    }

    let changed = before.as_ref() != Some(&unique_ids);
    if changed {
        cat.selection_sets.insert(name.clone(), unique_ids.clone());
        hist.push_undo(StudioCommand::SelectionSetChanged { name: name.clone(), before, after: Some(unique_ids.clone()) });
    }
    let undo_depth = hist.undo_stack.len();
    let redo_depth = hist.redo_stack.len();
    let count = unique_ids.len();
    drop(cat);
    drop(hist);
    drop(w);

    if changed {
        state.emit_studio_event(
            "selection_sets_changed",
            actor,
            unique_ids.first().copied(),
            Some(format!("saved selection set '{name}' ({count} elements)")),
        );
    }

    Ok(SelectionSetMutationResponse { action: "save".to_string(), name, element_ids: unique_ids, count, undo_depth, redo_depth })
}

pub(crate) async fn delete_selection_set(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(raw_name): Path<String>,
) -> Result<Json<SelectionSetMutationResponse>, (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    let resp = delete_selection_set_inner(&state, &actor.user, &raw_name)?;
    Ok(Json(resp))
}

pub(crate) fn delete_selection_set_inner(
    state: &StudioState,
    actor: &str,
    raw_name: &str,
) -> Result<SelectionSetMutationResponse, (StatusCode, String)> {
    let name = validate_selection_set_name(raw_name)?;
    // Canonical lock order: writer -> history -> catalog
    let _w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let before = cat.selection_sets.remove(&name).ok_or_else(|| (StatusCode::NOT_FOUND, format!("selection set '{name}' not found")))?;
    hist.push_undo(StudioCommand::SelectionSetChanged { name: name.clone(), before: Some(before), after: None });
    let undo_depth = hist.undo_stack.len();
    let redo_depth = hist.redo_stack.len();
    drop(cat);
    drop(hist);
    drop(_w);

    state.emit_studio_event("selection_sets_changed", actor, None, Some(format!("deleted selection set '{name}'")));

    Ok(SelectionSetMutationResponse { action: "delete".to_string(), name, element_ids: Vec::new(), count: 0, undo_depth, redo_depth })
}

pub(crate) fn manage_selection_set_mcp_inner(
    state: &StudioState,
    actor: &str,
    role: Role,
    req: ManageSelectionSetMcpRequest,
) -> Result<serde_json::Value, (StatusCode, String)> {
    match req.action.trim().to_ascii_lowercase().as_str() {
        "list" => {
            let resp = list_selection_sets_inner(state)?;
            serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        }
        "load" => {
            let raw_name =
                req.name.as_deref().ok_or_else(|| (StatusCode::BAD_REQUEST, "name is required for action 'load'".to_string()))?;
            let name = validate_selection_set_name(raw_name)?;
            let listed = list_selection_sets_inner(state)?;
            let found = listed
                .sets
                .into_iter()
                .find(|s| s.name == name)
                .ok_or_else(|| (StatusCode::NOT_FOUND, format!("selection set '{name}' not found")))?;
            serde_json::to_value(found).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        }
        "save" => {
            if !matches!(role, Role::Editor | Role::Admin) {
                return Err((StatusCode::FORBIDDEN, "Editor role required to save selection sets".to_string()));
            }
            let name = req.name.ok_or_else(|| (StatusCode::BAD_REQUEST, "name is required for action 'save'".to_string()))?;
            let element_ids =
                req.element_ids.ok_or_else(|| (StatusCode::BAD_REQUEST, "element_ids is required for action 'save'".to_string()))?;
            let resp = save_selection_set_inner(state, actor, SaveSelectionSetRequest { name, element_ids })?;
            serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        }
        "delete" => {
            if !matches!(role, Role::Editor | Role::Admin) {
                return Err((StatusCode::FORBIDDEN, "Editor role required to delete selection sets".to_string()));
            }
            let name = req.name.ok_or_else(|| (StatusCode::BAD_REQUEST, "name is required for action 'delete'".to_string()))?;
            let resp = delete_selection_set_inner(state, actor, &name)?;
            serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        }
        other => {
            Err((StatusCode::BAD_REQUEST, format!("unsupported selection set action '{other}' (expected list, load, save, or delete)")))
        }
    }
}
