//! Phase 65: Revit Linear Array, Tag All Not Tagged & Measure Parity —
//! 1. Linear Array (AR — Move To 2nd / Move To Last) (`POST /api/studio/elements/linear-array`, MCP `#196 revcraft_linear_array`)
//! 2. Tag All Not Tagged (TG) (`GET /api/studio/tags`, `POST /api/studio/tags/tag-all`, `DELETE /api/studio/tags/{element_id}`, MCP `#197 revcraft_tag_all_elements`)
//! 3. Measure Between Two References / Chain Distance (DI) (`POST /api/studio/measure`, MCP `#198 revcraft_measure_references`)

use std::collections::BTreeSet;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use revcraft_cloud_workshare::Role;
use revcraft_rvt_writer::FeetBox;
use serde::{Deserialize, Serialize};

use crate::{
    MAX_COORD_M, MAX_DUPLICATE_SOURCES, MAX_STUDIO_ELEMENTS, StudioCatalog, StudioCommand, StudioElementMetadata, StudioState,
    default_mark_for_element, ensure_workset_not_locked_by_other, ft_to_m, is_3d_model_category, m_to_ft, next_unique_mark,
    require_studio_role, resolve_element_yaw_rad, workset_for_category,
};

pub(crate) const MAX_LINEAR_ARRAY_COUNT: u32 = 32;
pub(crate) const MAX_LINEAR_ARRAY_CREATED: usize = 128;
pub(crate) const MIN_LINEAR_ARRAY_STEP_M: f64 = 0.01;
pub(crate) const MAX_ELEMENT_TAGS: usize = 256;
pub(crate) const MAX_TAG_BATCH: usize = 64;
pub(crate) const MAX_TAG_PREFIX_LEN: usize = 24;
pub(crate) const MAX_TAG_LABEL_LEN: usize = 64;
pub(crate) const MAX_TAG_LEADER_OFFSET_M: f64 = 10.0;
pub(crate) const MAX_MEASURE_REFS: usize = 32;

fn default_true() -> bool {
    true
}

fn default_linear_array_mode() -> String {
    "move_to_second".to_string()
}

fn default_leader_offset_m() -> [f64; 2] {
    [0.35, 0.35]
}

fn validate_element_bbox_m(el_id: u32, bbox: &FeetBox) -> Result<([f64; 3], [f64; 3]), (StatusCode, String)> {
    let mut min_m = [0.0; 3];
    let mut max_m = [0.0; 3];
    for ax in 0..3 {
        let lo = ft_to_m(bbox.min[ax]);
        let hi = ft_to_m(bbox.max[ax]);
        if !lo.is_finite() || !hi.is_finite() || hi < lo {
            return Err((StatusCode::BAD_REQUEST, format!("element {el_id} has invalid non-finite or inverted bounds")));
        }
        min_m[ax] = lo;
        max_m[ax] = hi;
    }
    Ok((min_m, max_m))
}

// ---------------------------------------------------------------------------
// 1. Linear Array (AR — Move To 2nd / Move To Last)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LinearArrayRequest {
    pub element_ids: Vec<u32>,
    pub count: u32,
    pub offset_m: [f64; 3],
    #[serde(default = "default_linear_array_mode")]
    pub mode: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LinearArrayResponse {
    pub created_element_ids: Vec<u32>,
    pub created_count: usize,
    pub step_m: [f64; 3],
    pub total_span_m: [f64; 3],
    pub mode: String,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

pub(crate) async fn linear_array_elements(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<LinearArrayRequest>,
) -> Result<(StatusCode, Json<LinearArrayResponse>), (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    let resp = linear_array_elements_inner(&state, &actor.user, req)?;
    Ok((StatusCode::CREATED, Json(resp)))
}

pub(crate) fn linear_array_elements_inner(
    state: &StudioState,
    actor: &str,
    req: LinearArrayRequest,
) -> Result<LinearArrayResponse, (StatusCode, String)> {
    if req.element_ids.is_empty() || req.element_ids.len() > MAX_DUPLICATE_SOURCES {
        return Err((StatusCode::BAD_REQUEST, format!("element_ids count must be within 1..={MAX_DUPLICATE_SOURCES} limit")));
    }
    if !(2..=MAX_LINEAR_ARRAY_COUNT).contains(&req.count) {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("count must be within 2..={MAX_LINEAR_ARRAY_COUNT} limit (total instances including original)"),
        ));
    }
    for v in req.offset_m {
        if !v.is_finite() || v.abs() > MAX_COORD_M {
            return Err((StatusCode::BAD_REQUEST, format!("offset_m components must be finite within +/-{MAX_COORD_M} m")));
        }
    }
    let mode_norm = req.mode.trim().to_ascii_lowercase();
    let step_m = match mode_norm.as_str() {
        "move_to_second" => req.offset_m,
        "move_to_last" => {
            let denom = f64::from(req.count - 1);
            [req.offset_m[0] / denom, req.offset_m[1] / denom, req.offset_m[2] / denom]
        }
        _ => {
            return Err((StatusCode::BAD_REQUEST, "mode must be 'move_to_second' or 'move_to_last'".to_string()));
        }
    };
    let step_len = (step_m[0] * step_m[0] + step_m[1] * step_m[1] + step_m[2] * step_m[2]).sqrt();
    if !step_len.is_finite() || step_len < MIN_LINEAR_ARRAY_STEP_M {
        return Err((StatusCode::BAD_REQUEST, format!("step vector length must be >= {MIN_LINEAR_ARRAY_STEP_M} m")));
    }
    let mut seen = BTreeSet::new();
    for &id in &req.element_ids {
        if !seen.insert(id) {
            return Err((StatusCode::BAD_REQUEST, format!("duplicate element_id {id}")));
        }
    }
    let copies_per_source = (req.count - 1) as usize;
    let total_created = req.element_ids.len().saturating_mul(copies_per_source);
    if total_created > MAX_LINEAR_ARRAY_CREATED {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("linear array would create {total_created} elements, which exceeds limit ({MAX_LINEAR_ARRAY_CREATED})"),
        ));
    }

    let checked_ws: BTreeSet<&'static str> = {
        let w_ro = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
        let mut ws = BTreeSet::new();
        for &id in &req.element_ids {
            let el = w_ro
                .elements
                .iter()
                .find(|e| e.id == id && e.placed && is_3d_model_category(e.category))
                .ok_or_else(|| (StatusCode::BAD_REQUEST, format!("placed 3D element {id} not found")))?;
            ws.insert(workset_for_category(el.category));
        }
        ws
    };
    for ws in &checked_ws {
        ensure_workset_not_locked_by_other(state, actor, ws)?;
    }

    let mut w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let mut sources = Vec::with_capacity(req.element_ids.len());
    let mut actual_ws = BTreeSet::new();
    for &id in &req.element_ids {
        let el = w
            .elements
            .iter()
            .find(|e| e.id == id && e.placed && is_3d_model_category(e.category))
            .ok_or_else(|| (StatusCode::BAD_REQUEST, format!("placed 3D element {id} not found")))?
            .clone();
        actual_ws.insert(workset_for_category(el.category));
        sources.push(el);
    }
    if !actual_ws.is_subset(&checked_ws) {
        return Err((StatusCode::CONFLICT, "target element worksets changed concurrently; retry linear-array".to_string()));
    }
    if w.elements.len().saturating_add(total_created) > MAX_STUDIO_ELEMENTS {
        return Err((StatusCode::BAD_REQUEST, format!("linear array would exceed element limit ({MAX_STUDIO_ELEMENTS})")));
    }

    let mut next_id = w.elements.iter().map(|e| e.id).max().unwrap_or(1999);
    let mut used_marks: BTreeSet<String> = cat.element_meta.values().map(|m| m.mark.clone()).collect();
    for el in &w.elements {
        used_marks.insert(default_mark_for_element(el.category, el.id));
    }

    let mut created_elements = Vec::with_capacity(total_created);
    let mut created_phases = Vec::new();
    let mut created_meta = Vec::with_capacity(total_created);
    let mut created_transforms = Vec::new();
    let mut created_params = Vec::new();
    let mut created_ids = Vec::with_capacity(total_created);

    for k in 1..req.count {
        let kf = f64::from(k);
        let shift = [step_m[0] * kf, step_m[1] * kf, step_m[2] * kf];
        for src in &sources {
            let (smin, smax) = validate_element_bbox_m(src.id, &src.bbox)?;
            let nmin = [smin[0] + shift[0], smin[1] + shift[1], smin[2] + shift[2]];
            let nmax = [smax[0] + shift[0], smax[1] + shift[1], smax[2] + shift[2]];
            for v in nmin.iter().chain(nmax.iter()) {
                if !v.is_finite() || v.abs() > MAX_COORD_M {
                    return Err((
                        StatusCode::BAD_REQUEST,
                        format!("linear array copy of element {} exceeds +/-{MAX_COORD_M} m bounds", src.id),
                    ));
                }
            }

            next_id = next_id.checked_add(1).ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "element ID overflow".to_string()))?;
            let new_id = next_id;
            let mut copy_el = src.clone();
            copy_el.id = new_id;
            copy_el.bbox = FeetBox {
                min: [m_to_ft(nmin[0]), m_to_ft(nmin[1]), m_to_ft(nmin[2])],
                max: [m_to_ft(nmax[0]), m_to_ft(nmax[1]), m_to_ft(nmax[2])],
            };

            let src_yaw = resolve_element_yaw_rad(&w, &cat, src.id);
            if let Some(p) = w.element_phases.iter().find(|p| p.element_id == src.id).cloned() {
                let mut np = p;
                np.element_id = new_id;
                created_phases.push(np);
            }
            if let Some(t) = w.element_transforms.iter().find(|t| t.element_id == src.id).cloned() {
                let mut nt = t;
                nt.element_id = new_id;
                nt.bbox_min_m = nmin;
                nt.bbox_max_m = nmax;
                nt.yaw_rad = src_yaw;
                created_transforms.push(nt);
            } else if src_yaw.abs() > 1e-9 {
                let part_id = w.partition_assignments.iter().rfind(|(id, _)| *id == src.id).map_or(21, |(_, pid)| *pid);
                created_transforms.push(revcraft_rvt_writer::ElementTransformRecord {
                    element_id: new_id,
                    category: src.category,
                    partition_id: part_id,
                    bbox_min_m: nmin,
                    bbox_max_m: nmax,
                    yaw_rad: src_yaw,
                    slope_deg: 0.0,
                    arc_sagitta_m: 0.0,
                    cantilever_m: 0.0,
                    material_id: None,
                    material_name: String::new(),
                });
            }
            for p in w.parameters.iter().filter(|p| p.element_id == src.id && !p.name.eq_ignore_ascii_case("Mark")) {
                let mut cp = p.clone();
                cp.element_id = new_id;
                created_params.push(cp);
            }
            let src_meta = cat.element_meta.get(&src.id).cloned();
            let base_mark = src_meta.as_ref().map(|m| m.mark.clone()).unwrap_or_else(|| default_mark_for_element(src.category, src.id));
            let fresh_mark = next_unique_mark(&base_mark, &used_marks);
            used_marks.insert(fresh_mark.clone());
            let mut nm = src_meta.unwrap_or_else(|| StudioElementMetadata {
                type_id: None,
                mark: fresh_mark.clone(),
                level_name: "Level 1".to_string(),
                comments: String::new(),
                unit_cost_override_usd: None,
                yaw_rad: None,
                host_wall_id: None,
            });
            nm.mark = fresh_mark;
            nm.host_wall_id = None;
            nm.yaw_rad = if src_yaw.abs() > 1e-9 { Some(src_yaw) } else { None };
            created_meta.push((new_id, nm));
            created_ids.push(new_id);
            created_elements.push(copy_el);
        }
    }

    w.elements.extend(created_elements.iter().cloned());
    w.element_phases.extend(created_phases.iter().cloned());
    w.element_transforms.extend(created_transforms.iter().cloned());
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
    let (undo_depth, redo_depth) = (hist.undo_stack.len(), hist.redo_stack.len());
    drop(cat);
    drop(hist);
    drop(w);

    let span_mul = f64::from(req.count - 1);
    let total_span_m = [step_m[0] * span_mul, step_m[1] * span_mul, step_m[2] * span_mul];
    state.emit_studio_event(
        "elements_linear_arrayed",
        actor,
        created_ids.first().copied(),
        Some(format!("linear-arrayed {} source(s) x{} ({mode_norm}) -> {} new elements", req.element_ids.len(), req.count, total_created)),
    );
    Ok(LinearArrayResponse {
        created_element_ids: created_ids,
        created_count: total_created,
        step_m,
        total_span_m,
        mode: mode_norm,
        undo_depth,
        redo_depth,
    })
}

pub(crate) fn linear_array_mcp_inner(
    state: &StudioState,
    actor: &str,
    role: Role,
    req: LinearArrayRequest,
) -> Result<serde_json::Value, (StatusCode, String)> {
    if !crate::phase8::role_satisfies(role, Role::Editor) {
        return Err((StatusCode::FORBIDDEN, "Editor role required to linear-array elements".to_string()));
    }
    let resp = linear_array_elements_inner(state, actor, req)?;
    serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
}

// ---------------------------------------------------------------------------
// 2. Tag All Not Tagged (TG)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StudioElementTag {
    pub element_id: u32,
    pub tag_label: String,
    pub category: String,
    pub leader_offset_m: [f64; 2],
    pub has_leader: bool,
}

pub(crate) fn prune_element_tags(cat: &mut StudioCatalog, removed_id: u32) {
    cat.element_tags.remove(&removed_id);
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ListElementTagsResponse {
    pub tags: Vec<StudioElementTag>,
    pub total_tags: usize,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TagAllRequest {
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub level_name: Option<String>,
    #[serde(default)]
    pub element_ids: Option<Vec<u32>>,
    #[serde(default)]
    pub prefix: Option<String>,
    #[serde(default = "default_leader_offset_m")]
    pub leader_offset_m: [f64; 2],
    #[serde(default = "default_true")]
    pub has_leader: bool,
    #[serde(default)]
    pub overwrite_existing: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TagAllResponse {
    pub tagged_ids: Vec<u32>,
    pub tagged_count: usize,
    pub skipped_already_tagged: usize,
    pub total_tags: usize,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeleteTagResponse {
    pub deleted_element_id: u32,
    pub total_tags: usize,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

pub(crate) async fn list_element_tags(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<ListElementTagsResponse>, (StatusCode, String)> {
    let _actor = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(list_element_tags_inner(&state)?))
}

pub(crate) fn list_element_tags_inner(state: &StudioState) -> Result<ListElementTagsResponse, (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let live_ids: BTreeSet<u32> = w.elements.iter().filter(|e| e.placed && is_3d_model_category(e.category)).map(|e| e.id).collect();
    let tags: Vec<StudioElementTag> = cat.element_tags.iter().filter(|(id, _)| live_ids.contains(id)).map(|(_, t)| t.clone()).collect();
    let total_tags = tags.len();
    Ok(ListElementTagsResponse { tags, total_tags })
}

pub(crate) async fn tag_all_elements(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<TagAllRequest>,
) -> Result<Json<TagAllResponse>, (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    Ok(Json(tag_all_elements_inner(&state, &actor.user, req)?))
}

pub(crate) fn tag_all_elements_inner(state: &StudioState, actor: &str, req: TagAllRequest) -> Result<TagAllResponse, (StatusCode, String)> {
    for v in req.leader_offset_m {
        if !v.is_finite() || v.abs() > MAX_TAG_LEADER_OFFSET_M {
            return Err((
                StatusCode::BAD_REQUEST,
                format!("leader_offset_m components must be finite within +/-{MAX_TAG_LEADER_OFFSET_M} m"),
            ));
        }
    }
    let prefix = match req.prefix {
        Some(p) => {
            let trimmed = p.trim();
            if trimmed.chars().count() > MAX_TAG_PREFIX_LEN || trimmed.chars().any(char::is_control) {
                return Err((StatusCode::BAD_REQUEST, format!("prefix must be within 0..={MAX_TAG_PREFIX_LEN} non-control characters")));
            }
            trimmed.to_string()
        }
        None => String::new(),
    };
    let cat_filter = match req.category {
        Some(c) => {
            let trimmed = c.trim();
            if trimmed.is_empty() || trimmed.chars().count() > 64 || trimmed.chars().any(char::is_control) {
                return Err((StatusCode::BAD_REQUEST, "category must be within 1..=64 non-control characters".to_string()));
            }
            Some(trimmed.to_ascii_lowercase())
        }
        None => None,
    };
    let level_filter = match req.level_name {
        Some(l) => {
            let trimmed = l.trim();
            if trimmed.is_empty() || trimmed.chars().count() > 64 || trimmed.chars().any(char::is_control) {
                return Err((StatusCode::BAD_REQUEST, "level_name must be within 1..=64 non-control characters".to_string()));
            }
            Some(trimmed.to_ascii_lowercase())
        }
        None => None,
    };
    let explicit_ids: Option<BTreeSet<u32>> = match req.element_ids {
        Some(ids) => {
            if ids.is_empty() || ids.len() > MAX_TAG_BATCH {
                return Err((StatusCode::BAD_REQUEST, format!("element_ids count must be within 1..={MAX_TAG_BATCH} limit")));
            }
            let mut set = BTreeSet::new();
            for id in ids {
                if !set.insert(id) {
                    return Err((StatusCode::BAD_REQUEST, format!("duplicate element_id {id}")));
                }
            }
            Some(set)
        }
        None => None,
    };

    // Canonical lock order: writer -> history -> catalog (held together to prevent TOCTOU).
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let live_elements: Vec<&revcraft_rvt_writer::ElementSpec> =
        w.elements.iter().filter(|e| e.placed && is_3d_model_category(e.category)).collect();

    if let Some(ids) = &explicit_ids {
        for &id in ids {
            if !live_elements.iter().any(|e| e.id == id) {
                return Err((StatusCode::BAD_REQUEST, format!("placed 3D element {id} not found")));
            }
        }
    }

    let mut target_elements = Vec::new();
    for el in &live_elements {
        if let Some(ids) = &explicit_ids
            && !ids.contains(&el.id)
        {
            continue;
        }
        let el_cat = format!("{:?}", el.category);
        if let Some(cf) = &cat_filter
            && el_cat.to_ascii_lowercase() != *cf
        {
            continue;
        }
        if let Some(lf) = &level_filter {
            let el_lvl = cat.element_meta.get(&el.id).map(|m| m.level_name.as_str()).unwrap_or("Level 1");
            if el_lvl.to_ascii_lowercase() != *lf {
                continue;
            }
        }
        target_elements.push((*el, el_cat));
    }

    let mut changes: Vec<(u32, Option<StudioElementTag>, Option<StudioElementTag>)> = Vec::new();
    let mut tagged_ids = Vec::new();
    let mut skipped_already_tagged = 0usize;
    let mut new_tag_additions = 0usize;

    for (el, el_cat) in target_elements {
        let existing = cat.element_tags.get(&el.id).cloned();
        if existing.is_some() && !req.overwrite_existing {
            skipped_already_tagged += 1;
            continue;
        }
        if existing.is_none() {
            new_tag_additions += 1;
        }
        let mark = cat
            .element_meta
            .get(&el.id)
            .map(|m| m.mark.clone())
            .filter(|m| !m.trim().is_empty())
            .unwrap_or_else(|| default_mark_for_element(el.category, el.id));
        let mut label = if prefix.is_empty() { mark } else { format!("{prefix}{mark}") };
        if label.chars().count() > MAX_TAG_LABEL_LEN {
            label = label.chars().take(MAX_TAG_LABEL_LEN).collect();
        }
        let next_tag = StudioElementTag {
            element_id: el.id,
            tag_label: label,
            category: el_cat,
            leader_offset_m: req.leader_offset_m,
            has_leader: req.has_leader,
        };
        if existing.as_ref() == Some(&next_tag) {
            skipped_already_tagged += 1;
            continue;
        }
        tagged_ids.push(el.id);
        changes.push((el.id, existing, Some(next_tag)));
    }

    if cat.element_tags.len().saturating_add(new_tag_additions) > MAX_ELEMENT_TAGS {
        return Err((StatusCode::BAD_REQUEST, format!("tagging would exceed maximum element tags ({MAX_ELEMENT_TAGS})")));
    }

    for (id, _, after) in &changes {
        if let Some(tag) = after {
            cat.element_tags.insert(*id, tag.clone());
        }
    }
    if !changes.is_empty() {
        hist.push_undo(StudioCommand::ElementTagsChanged { changes });
    }
    let live_ids: BTreeSet<u32> = live_elements.iter().map(|e| e.id).collect();
    let total_tags = cat.element_tags.keys().filter(|id| live_ids.contains(id)).count();
    let (undo_depth, redo_depth) = (hist.undo_stack.len(), hist.redo_stack.len());
    drop(cat);
    drop(hist);
    drop(w);

    if !tagged_ids.is_empty() {
        state.emit_studio_event(
            "elements_tagged",
            actor,
            tagged_ids.first().copied(),
            Some(format!("tagged {} element(s) ({skipped_already_tagged} already tagged)", tagged_ids.len())),
        );
    }
    Ok(TagAllResponse { tagged_count: tagged_ids.len(), tagged_ids, skipped_already_tagged, total_tags, undo_depth, redo_depth })
}

pub(crate) async fn delete_element_tag(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(element_id): Path<u32>,
) -> Result<Json<DeleteTagResponse>, (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    Ok(Json(delete_element_tag_inner(&state, &actor.user, element_id)?))
}

pub(crate) fn delete_element_tag_inner(
    state: &StudioState,
    actor: &str,
    element_id: u32,
) -> Result<DeleteTagResponse, (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let prev =
        cat.element_tags.remove(&element_id).ok_or_else(|| (StatusCode::NOT_FOUND, format!("no tag found for element {element_id}")))?;
    hist.push_undo(StudioCommand::ElementTagsChanged { changes: vec![(element_id, Some(prev), None)] });

    let live_ids: BTreeSet<u32> = w.elements.iter().filter(|e| e.placed && is_3d_model_category(e.category)).map(|e| e.id).collect();
    let total_tags = cat.element_tags.keys().filter(|id| live_ids.contains(id)).count();
    let (undo_depth, redo_depth) = (hist.undo_stack.len(), hist.redo_stack.len());
    drop(cat);
    drop(hist);
    drop(w);

    state.emit_studio_event("element_tag_deleted", actor, Some(element_id), Some(format!("deleted tag on element {element_id}")));
    Ok(DeleteTagResponse { deleted_element_id: element_id, total_tags, undo_depth, redo_depth })
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TagAllMcpRequest {
    pub action: String,
    #[serde(default)]
    pub element_id: Option<u32>,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub level_name: Option<String>,
    #[serde(default)]
    pub element_ids: Option<Vec<u32>>,
    #[serde(default)]
    pub prefix: Option<String>,
    #[serde(default = "default_leader_offset_m")]
    pub leader_offset_m: [f64; 2],
    #[serde(default = "default_true")]
    pub has_leader: bool,
    #[serde(default)]
    pub overwrite_existing: bool,
}

pub(crate) fn tag_all_elements_mcp_inner(
    state: &StudioState,
    actor: &str,
    role: Role,
    req: TagAllMcpRequest,
) -> Result<serde_json::Value, (StatusCode, String)> {
    match req.action.trim().to_ascii_lowercase().as_str() {
        "list" => {
            let resp = list_element_tags_inner(state)?;
            serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        }
        "tag_all" => {
            if !crate::phase8::role_satisfies(role, Role::Editor) {
                return Err((StatusCode::FORBIDDEN, "Editor role required to tag elements".to_string()));
            }
            let resp = tag_all_elements_inner(
                state,
                actor,
                TagAllRequest {
                    category: req.category,
                    level_name: req.level_name,
                    element_ids: req.element_ids,
                    prefix: req.prefix,
                    leader_offset_m: req.leader_offset_m,
                    has_leader: req.has_leader,
                    overwrite_existing: req.overwrite_existing,
                },
            )?;
            serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        }
        "delete" => {
            if !crate::phase8::role_satisfies(role, Role::Editor) {
                return Err((StatusCode::FORBIDDEN, "Editor role required to delete element tags".to_string()));
            }
            let eid = req.element_id.ok_or_else(|| (StatusCode::BAD_REQUEST, "element_id is required for action 'delete'".to_string()))?;
            let resp = delete_element_tag_inner(state, actor, eid)?;
            serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        }
        _ => Err((StatusCode::BAD_REQUEST, "unknown action: expected 'tag_all', 'delete', or 'list'".to_string())),
    }
}

// ---------------------------------------------------------------------------
// 3. Measure Between Two References / Chain Distance (DI)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MeasureReferencesRequest {
    #[serde(default)]
    pub element_ids: Option<Vec<u32>>,
    #[serde(default)]
    pub points_m: Option<Vec<[f64; 3]>>,
    #[serde(default)]
    pub closed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MeasureSegmentDto {
    pub from_m: [f64; 3],
    pub to_m: [f64; 3],
    pub distance_3d_m: f64,
    pub horizontal_xy_m: f64,
    pub delta_z_m: f64,
    pub bearing_deg: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MeasureReferencesResponse {
    pub reference_count: usize,
    pub segments: Vec<MeasureSegmentDto>,
    pub total_distance_3d_m: f64,
    pub total_horizontal_xy_m: f64,
    pub net_delta_z_m: f64,
    pub clear_gap_m: Option<f64>,
    pub overlap_detected: bool,
    pub polygon_area_m2: Option<f64>,
    pub perimeter_m: Option<f64>,
}

pub(crate) async fn measure_references(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<MeasureReferencesRequest>,
) -> Result<Json<MeasureReferencesResponse>, (StatusCode, String)> {
    let _actor = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(measure_references_inner(&state, req)?))
}

pub(crate) fn measure_references_inner(
    state: &StudioState,
    req: MeasureReferencesRequest,
) -> Result<MeasureReferencesResponse, (StatusCode, String)> {
    let (pts, clear_gap_m, overlap_detected) = match (req.element_ids, req.points_m) {
        (Some(ids), None) => {
            if ids.len() < 2 || ids.len() > MAX_MEASURE_REFS {
                return Err((StatusCode::BAD_REQUEST, format!("element_ids count must be within 2..={MAX_MEASURE_REFS} limit")));
            }
            let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
            let mut centroids = Vec::with_capacity(ids.len());
            let mut boxes = Vec::with_capacity(ids.len());
            for id in ids {
                let el = w
                    .elements
                    .iter()
                    .find(|e| e.id == id && e.placed && is_3d_model_category(e.category))
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, format!("placed 3D element {id} not found")))?;
                let (min_m, max_m) = validate_element_bbox_m(el.id, &el.bbox)?;
                centroids.push([0.5 * (min_m[0] + max_m[0]), 0.5 * (min_m[1] + max_m[1]), 0.5 * (min_m[2] + max_m[2])]);
                boxes.push((min_m, max_m));
            }
            let (gap, overlap) = if boxes.len() == 2 {
                let (a_min, a_max) = boxes[0];
                let (b_min, b_max) = boxes[1];
                let mut sq = 0.0;
                let mut all_overlap = true;
                for ax in 0..3 {
                    let sep = if a_max[ax] < b_min[ax] {
                        all_overlap = false;
                        b_min[ax] - a_max[ax]
                    } else if b_max[ax] < a_min[ax] {
                        all_overlap = false;
                        a_min[ax] - b_max[ax]
                    } else {
                        0.0
                    };
                    sq += sep * sep;
                }
                (Some(sq.sqrt()), all_overlap)
            } else {
                (None, false)
            };
            (centroids, gap, overlap)
        }
        (None, Some(points)) => {
            if points.len() < 2 || points.len() > MAX_MEASURE_REFS {
                return Err((StatusCode::BAD_REQUEST, format!("points_m count must be within 2..={MAX_MEASURE_REFS} limit")));
            }
            for p in &points {
                for &v in p {
                    if !v.is_finite() || v.abs() > MAX_COORD_M {
                        return Err((StatusCode::BAD_REQUEST, format!("point coordinates must be finite within +/-{MAX_COORD_M} m")));
                    }
                }
            }
            (points, None, false)
        }
        _ => {
            return Err((StatusCode::BAD_REQUEST, "provide exactly one of 'element_ids' or 'points_m' (2..=32 references)".to_string()));
        }
    };

    let mut segments = Vec::with_capacity(pts.len() - 1);
    let mut total_3d = 0.0;
    let mut total_xy = 0.0;
    for pair in pts.windows(2) {
        let a = pair[0];
        let b = pair[1];
        let dx = b[0] - a[0];
        let dy = b[1] - a[1];
        let dz = b[2] - a[2];
        let dxy = (dx * dx + dy * dy).sqrt();
        let d3 = (dx * dx + dy * dy + dz * dz).sqrt();
        let mut bearing = dy.atan2(dx).to_degrees();
        if bearing < 0.0 {
            bearing += 360.0;
        }
        total_3d += d3;
        total_xy += dxy;
        segments.push(MeasureSegmentDto {
            from_m: a,
            to_m: b,
            distance_3d_m: d3,
            horizontal_xy_m: dxy,
            delta_z_m: dz,
            bearing_deg: bearing,
        });
    }
    let net_delta_z_m = pts.last().map(|p| p[2]).unwrap_or(0.0) - pts.first().map(|p| p[2]).unwrap_or(0.0);

    let (polygon_area_m2, perimeter_m) = if req.closed && pts.len() >= 3 {
        let mut cross_sum = 0.0;
        let mut perim = 0.0;
        for i in 0..pts.len() {
            let a = pts[i];
            let b = pts[(i + 1) % pts.len()];
            cross_sum += a[0] * b[1] - b[0] * a[1];
            let dx = b[0] - a[0];
            let dy = b[1] - a[1];
            perim += (dx * dx + dy * dy).sqrt();
        }
        (Some(0.5 * cross_sum.abs()), Some(perim))
    } else {
        (None, None)
    };

    Ok(MeasureReferencesResponse {
        reference_count: pts.len(),
        segments,
        total_distance_3d_m: total_3d,
        total_horizontal_xy_m: total_xy,
        net_delta_z_m,
        clear_gap_m,
        overlap_detected,
        polygon_area_m2,
        perimeter_m,
    })
}

pub(crate) fn measure_references_mcp_inner(
    state: &StudioState,
    req: MeasureReferencesRequest,
) -> Result<serde_json::Value, (StatusCode, String)> {
    let resp = measure_references_inner(state, req)?;
    serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
}
