//! Phase 61: Revit Modify Ribbon Part 4 — Trim/Extend to Corner (TR),
//! Radial Array (AR-R), and Scale (RE), with full yaw-rotated geometry,
//! hosted-opening / pin / group / workset guards, and 1-step Undo/Redo.

use std::collections::BTreeSet;

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use revcraft_cloud_workshare::Role;
use revcraft_rvt_writer::{CategoryId, ElementSpec, FeetBox};
use serde::{Deserialize, Serialize};

use super::{
    MAX_COORD_M, MAX_DIM_M, MAX_DUPLICATE_SOURCES, MAX_STUDIO_ELEMENTS, MIN_DIM_M, StudioCommand, StudioElementMetadata, StudioState,
    default_mark_for_element, ensure_workset_not_locked_by_other, ft_to_m, is_3d_model_category, is_splittable_category, m_to_ft,
    next_unique_mark, normalize_yaw_rad, require_studio_role, resolve_element_yaw_rad, workset_for_category,
};

fn default_true() -> bool {
    true
}

fn is_linear_corner_category(cat: CategoryId) -> bool {
    matches!(
        cat,
        CategoryId::Wall | CategoryId::Beam | CategoryId::Duct | CategoryId::Pipe | CategoryId::Railing | CategoryId::CurtainPanel
    ) && is_splittable_category(cat)
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrimCornerRequest {
    pub element_a_id: u32,
    pub element_b_id: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrimCornerResponse {
    pub element_a_id: u32,
    pub element_b_id: u32,
    pub corner_x_m: f64,
    pub corner_y_m: f64,
    pub new_length_a_m: f64,
    pub new_length_b_m: f64,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

pub(crate) async fn trim_extend_corner(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<TrimCornerRequest>,
) -> Result<(StatusCode, Json<TrimCornerResponse>), (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    let resp = trim_extend_corner_inner(&state, &actor.user, req)?;
    Ok((StatusCode::OK, Json(resp)))
}

struct LinearAxisGeom {
    cx: f64,
    cy: f64,
    length: f64,
    width: f64,
    x_major: bool,
    ux: f64,
    uy: f64,
}

fn extract_linear_axis(el: &ElementSpec, yaw: f64) -> LinearAxisGeom {
    let min_x = ft_to_m(el.bbox.min[0]);
    let max_x = ft_to_m(el.bbox.max[0]);
    let min_y = ft_to_m(el.bbox.min[1]);
    let max_y = ft_to_m(el.bbox.max[1]);
    let dx = (max_x - min_x).abs();
    let dy = (max_y - min_y).abs();
    let x_major = dx >= dy;
    let (length, width, theta) = if x_major { (dx, dy, yaw) } else { (dy, dx, yaw + std::f64::consts::FRAC_PI_2) };
    LinearAxisGeom { cx: 0.5 * (min_x + max_x), cy: 0.5 * (min_y + max_y), length, width, x_major, ux: theta.cos(), uy: theta.sin() }
}

pub(crate) fn trim_extend_corner_inner(
    state: &StudioState,
    actor: &str,
    req: TrimCornerRequest,
) -> Result<TrimCornerResponse, (StatusCode, String)> {
    if req.element_a_id == req.element_b_id {
        return Err((StatusCode::BAD_REQUEST, "element_a_id and element_b_id must be distinct".to_string()));
    }

    let checked_ws: BTreeSet<&'static str> = {
        let w_ro = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
        let mut ws = BTreeSet::new();
        for id in [req.element_a_id, req.element_b_id] {
            let el = w_ro
                .elements
                .iter()
                .find(|e| e.id == id && e.placed && is_3d_model_category(e.category))
                .ok_or_else(|| (StatusCode::NOT_FOUND, format!("placed 3D element {id} not found")))?;
            ws.insert(workset_for_category(el.category));
        }
        ws
    };
    for ws in &checked_ws {
        ensure_workset_not_locked_by_other(state, actor, ws)?;
    }

    let mut w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let el_a = w
        .elements
        .iter()
        .find(|e| e.id == req.element_a_id && e.placed && is_3d_model_category(e.category))
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("placed 3D element {} not found", req.element_a_id)))?
        .clone();
    let el_b = w
        .elements
        .iter()
        .find(|e| e.id == req.element_b_id && e.placed && is_3d_model_category(e.category))
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("placed 3D element {} not found", req.element_b_id)))?
        .clone();

    let mut actual_ws = BTreeSet::new();
    for el in [&el_a, &el_b] {
        actual_ws.insert(workset_for_category(el.category));
        if !is_linear_corner_category(el.category) {
            return Err((
                StatusCode::BAD_REQUEST,
                format!("element {} category {:?} does not support Trim/Extend to Corner", el.id, el.category),
            ));
        }
        if cat.pinned_elements.contains(&el.id) {
            return Err((StatusCode::CONFLICT, format!("element {} is pinned; unpin it before trimming/extending", el.id)));
        }
        if let (Some(gid), _) = cat.group_for_element(el.id) {
            return Err((
                StatusCode::CONFLICT,
                format!("element {} belongs to model group {gid}; ungroup before trimming/extending", el.id),
            ));
        }
    }
    if !actual_ws.is_subset(&checked_ws) {
        return Err((StatusCode::CONFLICT, "target element worksets changed concurrently; retry trim-corner".to_string()));
    }

    // Require vertical overlap so elements on unrelated stories don't form phantom corners.
    let az_min = ft_to_m(el_a.bbox.min[2]);
    let az_max = ft_to_m(el_a.bbox.max[2]);
    let bz_min = ft_to_m(el_b.bbox.min[2]);
    let bz_max = ft_to_m(el_b.bbox.max[2]);
    if az_max < bz_min - 1e-3 || bz_max < az_min - 1e-3 {
        return Err((StatusCode::BAD_REQUEST, "elements do not overlap vertically and cannot form a corner".to_string()));
    }

    let yaw_a = resolve_element_yaw_rad(&w, &cat, el_a.id);
    let yaw_b = resolve_element_yaw_rad(&w, &cat, el_b.id);
    let ga = extract_linear_axis(&el_a, yaw_a);
    let gb = extract_linear_axis(&el_b, yaw_b);

    let det = ga.ux * gb.uy - ga.uy * gb.ux;
    if det.abs() < 1e-6 {
        return Err((StatusCode::BAD_REQUEST, "elements are parallel or collinear; cannot trim/extend to corner".to_string()));
    }
    let dx_c = gb.cx - ga.cx;
    let dy_c = gb.cy - ga.cy;
    let t_a = (dx_c * gb.uy - dy_c * gb.ux) / det;
    let t_b = (dx_c * ga.uy - dy_c * ga.ux) / det;
    let corner_x = ga.cx + t_a * ga.ux;
    let corner_y = ga.cy + t_a * ga.uy;
    if !corner_x.is_finite() || corner_x.abs() > MAX_COORD_M || !corner_y.is_finite() || corner_y.abs() > MAX_COORD_M {
        return Err((StatusCode::BAD_REQUEST, format!("corner intersection exceeds +/-{MAX_COORD_M} m bounds")));
    }

    struct TrimmedElement {
        after: ElementSpec,
        min_m: [f64; 3],
        max_m: [f64; 3],
        new_len_m: f64,
    }

    let compute_trimmed = |el: &ElementSpec, g: &LinearAxisGeom, t: f64| -> Result<TrimmedElement, (StatusCode, String)> {
        let half = 0.5 * g.length;
        // Keep the endpoint farther from t; move the endpoint closer to t onto t.
        let (s_lo, s_hi) = if t >= 0.0 { (-half, t) } else { (t, half) };
        let new_len = s_hi - s_lo;
        if !new_len.is_finite() || !(MIN_DIM_M..=MAX_DIM_M).contains(&new_len) {
            return Err((
                StatusCode::BAD_REQUEST,
                format!("trimming/extending element {} yields invalid length {new_len:.4} m (allowed {MIN_DIM_M}..={MAX_DIM_M} m)", el.id),
            ));
        }

        // Guard hosted openings on Walls so trimming never orphans a Door/Window outside the wall.
        if el.category == CategoryId::Wall {
            for (oid, meta) in &cat.element_meta {
                if meta.host_wall_id == Some(el.id)
                    && let Some(op) = w.elements.iter().find(|e| e.id == *oid && e.placed)
                {
                    let ocx = 0.5 * (ft_to_m(op.bbox.min[0]) + ft_to_m(op.bbox.max[0]));
                    let ocy = 0.5 * (ft_to_m(op.bbox.min[1]) + ft_to_m(op.bbox.max[1]));
                    let odx = (ft_to_m(op.bbox.max[0]) - ft_to_m(op.bbox.min[0])).abs();
                    let ody = (ft_to_m(op.bbox.max[1]) - ft_to_m(op.bbox.min[1])).abs();
                    let op_half = 0.5 * (odx * g.ux.abs() + ody * g.uy.abs());
                    let proj = (ocx - g.cx) * g.ux + (ocy - g.cy) * g.uy;
                    if proj - op_half < s_lo - 1e-4 || proj + op_half > s_hi + 1e-4 {
                        return Err((
                            StatusCode::CONFLICT,
                            format!("trimming wall {} would cut off hosted opening {}; move or delete opening first", el.id, oid),
                        ));
                    }
                }
            }
        }

        let mid_s = 0.5 * (s_lo + s_hi);
        let ncx = g.cx + mid_s * g.ux;
        let ncy = g.cy + mid_s * g.uy;
        let (ndx, ndy) = if g.x_major { (new_len, g.width) } else { (g.width, new_len) };
        let nmin = [ncx - 0.5 * ndx, ncy - 0.5 * ndy, ft_to_m(el.bbox.min[2])];
        let nmax = [ncx + 0.5 * ndx, ncy + 0.5 * ndy, ft_to_m(el.bbox.max[2])];
        for v in nmin.iter().chain(nmax.iter()) {
            if !v.is_finite() || v.abs() > MAX_COORD_M {
                return Err((StatusCode::BAD_REQUEST, format!("trimmed element {} exceeds +/-{MAX_COORD_M} m bounds", el.id)));
            }
        }
        let mut after = el.clone();
        after.bbox = FeetBox {
            min: [m_to_ft(nmin[0]), m_to_ft(nmin[1]), m_to_ft(nmin[2])],
            max: [m_to_ft(nmax[0]), m_to_ft(nmax[1]), m_to_ft(nmax[2])],
        };
        Ok(TrimmedElement { after, min_m: nmin, max_m: nmax, new_len_m: new_len })
    };

    let trimmed_a = compute_trimmed(&el_a, &ga, t_a)?;
    let trimmed_b = compute_trimmed(&el_b, &gb, t_b)?;
    let (after_a, min_a, max_a, new_len_a) = (trimmed_a.after, trimmed_a.min_m, trimmed_a.max_m, trimmed_a.new_len_m);
    let (after_b, min_b, max_b, new_len_b) = (trimmed_b.after, trimmed_b.min_m, trimmed_b.max_m, trimmed_b.new_len_m);

    let mut transform_changes = Vec::new();
    for (before, after, nmin, nmax) in [(&el_a, &after_a, min_a, max_a), (&el_b, &after_b, min_b, max_b)] {
        if let Some(el_mut) = w.elements.iter_mut().find(|e| e.id == after.id) {
            *el_mut = after.clone();
        }
        let before_trf = w.element_transforms.iter().find(|t| t.element_id == before.id).cloned();
        let after_trf = before_trf.as_ref().map(|t| {
            let mut nt = t.clone();
            nt.bbox_min_m = nmin;
            nt.bbox_max_m = nmax;
            nt
        });
        if before_trf.is_some() {
            w.element_transforms.retain(|t| t.element_id != before.id);
            if let Some(trf) = &after_trf {
                w.element_transforms.push(trf.clone());
            }
            transform_changes.push((before.id, before_trf, after_trf));
        }
    }

    hist.push_undo(StudioCommand::ElementsTransformed {
        changes: vec![(el_a, after_a), (el_b, after_b)],
        yaw_changes: Vec::new(),
        transform_changes,
    });
    let (undo_depth, redo_depth) = (hist.undo_stack.len(), hist.redo_stack.len());
    drop(cat);
    drop(hist);
    drop(w);

    state.emit_studio_event(
        "elements_trimmed_corner",
        actor,
        Some(req.element_a_id),
        Some(format!("trimmed/extended elements {} & {} to corner ({corner_x:.2}, {corner_y:.2})", req.element_a_id, req.element_b_id)),
    );
    Ok(TrimCornerResponse {
        element_a_id: req.element_a_id,
        element_b_id: req.element_b_id,
        corner_x_m: corner_x,
        corner_y_m: corner_y,
        new_length_a_m: new_len_a,
        new_length_b_m: new_len_b,
        undo_depth,
        redo_depth,
    })
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RadialArrayRequest {
    pub element_ids: Vec<u32>,
    pub center_x_m: f64,
    pub center_y_m: f64,
    pub count: u32,
    pub total_angle_deg: f64,
    #[serde(default = "default_true")]
    pub rotate_elements: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RadialArrayResponse {
    pub created_element_ids: Vec<u32>,
    pub created_count: usize,
    pub step_angle_deg: f64,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

pub(crate) async fn radial_array_elements(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<RadialArrayRequest>,
) -> Result<(StatusCode, Json<RadialArrayResponse>), (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    let resp = radial_array_elements_inner(&state, &actor.user, req)?;
    Ok((StatusCode::CREATED, Json(resp)))
}

pub(crate) fn radial_array_elements_inner(
    state: &StudioState,
    actor: &str,
    req: RadialArrayRequest,
) -> Result<RadialArrayResponse, (StatusCode, String)> {
    if req.element_ids.is_empty() || req.element_ids.len() > MAX_DUPLICATE_SOURCES {
        return Err((StatusCode::BAD_REQUEST, format!("element_ids count must be in 1..={MAX_DUPLICATE_SOURCES}")));
    }
    if !req.center_x_m.is_finite()
        || req.center_x_m.abs() > MAX_COORD_M
        || !req.center_y_m.is_finite()
        || req.center_y_m.abs() > MAX_COORD_M
    {
        return Err((StatusCode::BAD_REQUEST, format!("center coordinates must be finite within +/-{MAX_COORD_M} m")));
    }
    if !(2..=36).contains(&req.count) {
        return Err((StatusCode::BAD_REQUEST, "count must be in 2..=36 (total instances including original)".to_string()));
    }
    if !req.total_angle_deg.is_finite() || req.total_angle_deg.abs() < 1.0 || req.total_angle_deg.abs() > 360.0 {
        return Err((StatusCode::BAD_REQUEST, "total_angle_deg must be finite with magnitude in [1.0, 360.0]".to_string()));
    }
    let mut seen = BTreeSet::new();
    for &id in &req.element_ids {
        if !seen.insert(id) {
            return Err((StatusCode::BAD_REQUEST, format!("duplicate element_id {id}")));
        }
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
        return Err((StatusCode::CONFLICT, "target element worksets changed concurrently; retry radial-array".to_string()));
    }

    let copies_per_source = (req.count - 1) as usize;
    let total_created = sources.len().saturating_mul(copies_per_source);
    if w.elements.len().saturating_add(total_created) > MAX_STUDIO_ELEMENTS {
        return Err((StatusCode::BAD_REQUEST, format!("radial array would exceed element limit ({MAX_STUDIO_ELEMENTS})")));
    }

    let full_circle = (req.total_angle_deg.abs() - 360.0).abs() < 1e-6;
    let step_deg = if full_circle { req.total_angle_deg / f64::from(req.count) } else { req.total_angle_deg / f64::from(req.count - 1) };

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
        let angle_rad = (step_deg * f64::from(k)).to_radians();
        let cos_a = angle_rad.cos();
        let sin_a = angle_rad.sin();
        for src in &sources {
            let min_x = ft_to_m(src.bbox.min[0]);
            let max_x = ft_to_m(src.bbox.max[0]);
            let min_y = ft_to_m(src.bbox.min[1]);
            let max_y = ft_to_m(src.bbox.max[1]);
            let min_z = ft_to_m(src.bbox.min[2]);
            let max_z = ft_to_m(src.bbox.max[2]);
            let cx = 0.5 * (min_x + max_x);
            let cy = 0.5 * (min_y + max_y);
            let half_x = 0.5 * (max_x - min_x);
            let half_y = 0.5 * (max_y - min_y);
            let rx = cx - req.center_x_m;
            let ry = cy - req.center_y_m;
            let ncx = req.center_x_m + rx * cos_a - ry * sin_a;
            let ncy = req.center_y_m + rx * sin_a + ry * cos_a;
            let nmin = [ncx - half_x, ncy - half_y, min_z];
            let nmax = [ncx + half_x, ncy + half_y, max_z];
            for v in nmin.iter().chain(nmax.iter()) {
                if !v.is_finite() || v.abs() > MAX_COORD_M {
                    return Err((
                        StatusCode::BAD_REQUEST,
                        format!("radial array copy of element {} exceeds +/-{MAX_COORD_M} m bounds", src.id),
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
            let new_yaw = if req.rotate_elements { normalize_yaw_rad(src_yaw + angle_rad) } else { src_yaw };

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
                nt.yaw_rad = new_yaw;
                created_transforms.push(nt);
            } else if new_yaw.abs() > 1e-9 {
                let part_id = w.partition_assignments.iter().rfind(|(id, _)| *id == src.id).map_or(21, |(_, pid)| *pid);
                created_transforms.push(revcraft_rvt_writer::ElementTransformRecord {
                    element_id: new_id,
                    category: src.category,
                    partition_id: part_id,
                    bbox_min_m: nmin,
                    bbox_max_m: nmax,
                    yaw_rad: new_yaw,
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
            nm.yaw_rad = if new_yaw.abs() > 1e-9 { Some(new_yaw) } else { None };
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

    state.emit_studio_event(
        "elements_radial_arrayed",
        actor,
        created_ids.first().copied(),
        Some(format!("radial-arrayed {} copy(ies) at {step_deg:.1} deg step", created_ids.len())),
    );
    Ok(RadialArrayResponse {
        created_count: created_ids.len(),
        created_element_ids: created_ids,
        step_angle_deg: step_deg,
        undo_depth,
        redo_depth,
    })
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScaleElementsRequest {
    pub element_ids: Vec<u32>,
    pub factor: f64,
    #[serde(default)]
    pub origin_x_m: Option<f64>,
    #[serde(default)]
    pub origin_y_m: Option<f64>,
    #[serde(default)]
    pub origin_z_m: Option<f64>,
    #[serde(default)]
    pub scale_z: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScaleElementsResponse {
    pub affected_element_ids: Vec<u32>,
    pub affected_count: usize,
    pub factor: f64,
    pub origin_m: [f64; 3],
    pub undo_depth: usize,
    pub redo_depth: usize,
}

pub(crate) async fn scale_elements(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<ScaleElementsRequest>,
) -> Result<(StatusCode, Json<ScaleElementsResponse>), (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    let resp = scale_elements_inner(&state, &actor.user, req)?;
    Ok((StatusCode::OK, Json(resp)))
}

pub(crate) fn scale_elements_inner(
    state: &StudioState,
    actor: &str,
    req: ScaleElementsRequest,
) -> Result<ScaleElementsResponse, (StatusCode, String)> {
    if req.element_ids.is_empty() || req.element_ids.len() > MAX_DUPLICATE_SOURCES {
        return Err((StatusCode::BAD_REQUEST, format!("element_ids count must be in 1..={MAX_DUPLICATE_SOURCES}")));
    }
    if !req.factor.is_finite() || !(0.1..=10.0).contains(&req.factor) || (req.factor - 1.0).abs() < 1e-4 {
        return Err((StatusCode::BAD_REQUEST, "factor must be finite in [0.1, 10.0] and not equal to 1.0".to_string()));
    }
    for (name, val) in [("origin_x_m", req.origin_x_m), ("origin_y_m", req.origin_y_m), ("origin_z_m", req.origin_z_m)] {
        if let Some(v) = val
            && (!v.is_finite() || v.abs() > MAX_COORD_M)
        {
            return Err((StatusCode::BAD_REQUEST, format!("{name} must be finite within +/-{MAX_COORD_M} m")));
        }
    }
    let mut seen = BTreeSet::new();
    for &id in &req.element_ids {
        if !seen.insert(id) {
            return Err((StatusCode::BAD_REQUEST, format!("duplicate element_id {id}")));
        }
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
    let cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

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
        if cat.pinned_elements.contains(&id) {
            return Err((StatusCode::CONFLICT, format!("element {id} is pinned; unpin it before scaling")));
        }
        if let (Some(gid), _) = cat.group_for_element(id) {
            return Err((StatusCode::CONFLICT, format!("element {id} belongs to model group {gid}; ungroup before scaling")));
        }
        sources.push(el);
    }
    if !actual_ws.is_subset(&checked_ws) {
        return Err((StatusCode::CONFLICT, "target element worksets changed concurrently; retry scale".to_string()));
    }

    // Compute default selection centroid if origin coordinates are omitted.
    let n = sources.len() as f64;
    let mut sum = [0.0_f64; 3];
    for s in &sources {
        for (axis, acc) in sum.iter_mut().enumerate() {
            *acc += 0.5 * (ft_to_m(s.bbox.min[axis]) + ft_to_m(s.bbox.max[axis]));
        }
    }
    let origin = [req.origin_x_m.unwrap_or(sum[0] / n), req.origin_y_m.unwrap_or(sum[1] / n), req.origin_z_m.unwrap_or(sum[2] / n)];

    let mut changes = Vec::with_capacity(sources.len());
    let mut transform_changes = Vec::new();
    let mut affected_ids = Vec::with_capacity(sources.len());
    for src in &sources {
        let min_m = [ft_to_m(src.bbox.min[0]), ft_to_m(src.bbox.min[1]), ft_to_m(src.bbox.min[2])];
        let max_m = [ft_to_m(src.bbox.max[0]), ft_to_m(src.bbox.max[1]), ft_to_m(src.bbox.max[2])];
        let cx = 0.5 * (min_m[0] + max_m[0]);
        let cy = 0.5 * (min_m[1] + max_m[1]);
        let cz = 0.5 * (min_m[2] + max_m[2]);
        let ndx = (max_m[0] - min_m[0]).abs() * req.factor;
        let ndy = (max_m[1] - min_m[1]).abs() * req.factor;
        let ndz = if req.scale_z { (max_m[2] - min_m[2]).abs() * req.factor } else { (max_m[2] - min_m[2]).abs() };
        for (axis_name, dim) in [("length_x_m", ndx), ("width_y_m", ndy), ("height_z_m", ndz)] {
            if !dim.is_finite() || !(MIN_DIM_M..=MAX_DIM_M).contains(&dim) {
                return Err((
                    StatusCode::BAD_REQUEST,
                    format!("scaling element {} produces invalid {axis_name} {dim:.4} m (allowed {MIN_DIM_M}..={MAX_DIM_M} m)", src.id),
                ));
            }
        }
        let ncx = origin[0] + (cx - origin[0]) * req.factor;
        let ncy = origin[1] + (cy - origin[1]) * req.factor;
        let ncz = if req.scale_z { origin[2] + (cz - origin[2]) * req.factor } else { cz };
        let nmin = [ncx - 0.5 * ndx, ncy - 0.5 * ndy, if req.scale_z { ncz - 0.5 * ndz } else { min_m[2] }];
        let nmax = [ncx + 0.5 * ndx, ncy + 0.5 * ndy, if req.scale_z { ncz + 0.5 * ndz } else { max_m[2] }];
        for v in nmin.iter().chain(nmax.iter()) {
            if !v.is_finite() || v.abs() > MAX_COORD_M {
                return Err((StatusCode::BAD_REQUEST, format!("scaling element {} exceeds +/-{MAX_COORD_M} m bounds", src.id)));
            }
        }

        // Guard unscaled hosted openings on a scaled Wall, and hosted openings scaled without their host Wall.
        if src.category == CategoryId::Wall {
            for (oid, meta) in &cat.element_meta {
                if meta.host_wall_id == Some(src.id) && !seen.contains(oid) && w.elements.iter().any(|e| e.id == *oid && e.placed) {
                    return Err((
                        StatusCode::CONFLICT,
                        format!("wall {} hosts opening {}; include the opening in element_ids or delete it before scaling", src.id, oid),
                    ));
                }
            }
        }
        if let Some(host_id) = cat.element_meta.get(&src.id).and_then(|m| m.host_wall_id)
            && !seen.contains(&host_id)
            && w.elements.iter().any(|e| e.id == host_id && e.placed)
        {
            return Err((
                StatusCode::CONFLICT,
                format!("opening {} is hosted on wall {host_id}; include wall {host_id} in element_ids before scaling", src.id),
            ));
        }

        let mut after = src.clone();
        after.bbox = FeetBox {
            min: [m_to_ft(nmin[0]), m_to_ft(nmin[1]), m_to_ft(nmin[2])],
            max: [m_to_ft(nmax[0]), m_to_ft(nmax[1]), m_to_ft(nmax[2])],
        };
        let before_trf = w.element_transforms.iter().find(|t| t.element_id == src.id).cloned();
        let after_trf = before_trf.as_ref().map(|t| {
            let mut nt = t.clone();
            nt.bbox_min_m = nmin;
            nt.bbox_max_m = nmax;
            nt
        });
        if before_trf.is_some() {
            transform_changes.push((src.id, before_trf, after_trf));
        }
        changes.push((src.clone(), after));
        affected_ids.push(src.id);
    }

    for (_, after) in &changes {
        if let Some(el) = w.elements.iter_mut().find(|e| e.id == after.id) {
            *el = after.clone();
        }
    }
    for (id, _, after_trf) in &transform_changes {
        w.element_transforms.retain(|t| t.element_id != *id);
        if let Some(trf) = after_trf {
            w.element_transforms.push(trf.clone());
        }
    }
    hist.push_undo(StudioCommand::ElementsTransformed { changes, yaw_changes: Vec::new(), transform_changes });
    let (undo_depth, redo_depth) = (hist.undo_stack.len(), hist.redo_stack.len());
    drop(cat);
    drop(hist);
    drop(w);

    state.emit_studio_event(
        "elements_scaled",
        actor,
        affected_ids.first().copied(),
        Some(format!("scaled {} element(s) by {:.2}x (scale_z={})", affected_ids.len(), req.factor, req.scale_z)),
    );
    Ok(ScaleElementsResponse {
        affected_count: affected_ids.len(),
        affected_element_ids: affected_ids,
        factor: req.factor,
        origin_m: origin,
        undo_depth,
        redo_depth,
    })
}
