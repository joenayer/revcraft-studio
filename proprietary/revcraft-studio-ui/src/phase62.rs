//! Phase 62: Revit Modify Ribbon Part 5 + View Visibility — Create Similar (CS),
//! Trim/Extend Single/Multiple Elements to Boundary (TR-E), and Hide/Unhide/Isolate/Reset
//! Elements in View (EH/EU/HI/HR), with full yaw-rotated geometry, hosted-opening / pin /
//! group / workset guards, and 1-step Undo/Redo.

use std::collections::BTreeSet;

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use revcraft_cloud_workshare::Role;
use revcraft_rvt_writer::{CategoryId, ElementSpec, FeetBox};
use serde::{Deserialize, Serialize};

use super::phase5::MAX_META_LEVEL_LEN;
use super::{
    MAX_COORD_M, MAX_DIM_M, MAX_DUPLICATE_SOURCES, MAX_STUDIO_ELEMENTS, MIN_DIM_M, StudioCommand, StudioElementMetadata, StudioState,
    default_mark_for_element, ensure_workset_not_locked_by_other, ft_to_m, is_3d_model_category, is_splittable_category, m_to_ft,
    next_unique_mark, normalize_yaw_rad, require_studio_role, resolve_element_yaw_rad, workset_for_category,
};

fn is_linear_boundary_category(cat: CategoryId) -> bool {
    matches!(
        cat,
        CategoryId::Wall | CategoryId::Beam | CategoryId::Duct | CategoryId::Pipe | CategoryId::Railing | CategoryId::CurtainPanel
    ) && is_splittable_category(cat)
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

// ---------------------------------------------------------------------------
// 1. Create Similar (Revit CS)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateSimilarRequest {
    pub source_element_id: u32,
    pub x_m: f64,
    pub y_m: f64,
    #[serde(default)]
    pub z_m: Option<f64>,
    #[serde(default)]
    pub yaw_deg: Option<f64>,
    #[serde(default)]
    pub length_x_m: Option<f64>,
    #[serde(default)]
    pub width_y_m: Option<f64>,
    #[serde(default)]
    pub height_z_m: Option<f64>,
    #[serde(default)]
    pub level_name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateSimilarResponse {
    pub created_element_id: u32,
    pub source_element_id: u32,
    pub category: String,
    pub mark: String,
    pub type_id: Option<u32>,
    pub bbox_min_m: [f64; 3],
    pub bbox_max_m: [f64; 3],
    pub yaw_rad: f64,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

pub(crate) async fn create_similar_element(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateSimilarRequest>,
) -> Result<(StatusCode, Json<CreateSimilarResponse>), (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    let resp = create_similar_inner(&state, &actor.user, req)?;
    Ok((StatusCode::CREATED, Json(resp)))
}

pub(crate) fn create_similar_inner(
    state: &StudioState,
    actor: &str,
    req: CreateSimilarRequest,
) -> Result<CreateSimilarResponse, (StatusCode, String)> {
    for (name, val) in [("x_m", Some(req.x_m)), ("y_m", Some(req.y_m)), ("z_m", req.z_m)] {
        if let Some(v) = val
            && (!v.is_finite() || v.abs() > MAX_COORD_M)
        {
            return Err((StatusCode::BAD_REQUEST, format!("{name} must be finite within +/-{MAX_COORD_M} m")));
        }
    }
    if let Some(yaw_deg) = req.yaw_deg
        && (!yaw_deg.is_finite() || yaw_deg.abs() > 360.0)
    {
        return Err((StatusCode::BAD_REQUEST, "yaw_deg must be finite within [-360.0, 360.0]".to_string()));
    }
    for (name, val) in [("length_x_m", req.length_x_m), ("width_y_m", req.width_y_m), ("height_z_m", req.height_z_m)] {
        if let Some(v) = val
            && (!v.is_finite() || !(MIN_DIM_M..=MAX_DIM_M).contains(&v))
        {
            return Err((StatusCode::BAD_REQUEST, format!("{name} must be finite in {MIN_DIM_M}..={MAX_DIM_M} m")));
        }
    }
    let clean_level = match req.level_name {
        Some(ref s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() || trimmed.len() > MAX_META_LEVEL_LEN {
                return Err((StatusCode::BAD_REQUEST, format!("level_name length must be 1..={MAX_META_LEVEL_LEN}")));
            }
            Some(trimmed.to_string())
        }
        None => None,
    };

    let checked_ws: &'static str = {
        let w_ro = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
        let src = w_ro
            .elements
            .iter()
            .find(|e| e.id == req.source_element_id && e.placed && is_3d_model_category(e.category))
            .ok_or_else(|| (StatusCode::NOT_FOUND, format!("placed 3D source element {} not found", req.source_element_id)))?;
        workset_for_category(src.category)
    };
    ensure_workset_not_locked_by_other(state, actor, checked_ws)?;

    let mut w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let src = w
        .elements
        .iter()
        .find(|e| e.id == req.source_element_id && e.placed && is_3d_model_category(e.category))
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("placed 3D source element {} not found", req.source_element_id)))?
        .clone();
    if workset_for_category(src.category) != checked_ws {
        return Err((StatusCode::CONFLICT, "source element workset changed concurrently; retry create-similar".to_string()));
    }
    if w.elements.len().saturating_add(1) > MAX_STUDIO_ELEMENTS {
        return Err((StatusCode::BAD_REQUEST, format!("create-similar would exceed element limit ({MAX_STUDIO_ELEMENTS})")));
    }

    let src_dx = (ft_to_m(src.bbox.max[0]) - ft_to_m(src.bbox.min[0])).abs().max(MIN_DIM_M);
    let src_dy = (ft_to_m(src.bbox.max[1]) - ft_to_m(src.bbox.min[1])).abs().max(MIN_DIM_M);
    let src_dz = (ft_to_m(src.bbox.max[2]) - ft_to_m(src.bbox.min[2])).abs().max(MIN_DIM_M);
    let dx = req.length_x_m.unwrap_or(src_dx);
    let dy = req.width_y_m.unwrap_or(src_dy);
    let dz = req.height_z_m.unwrap_or(src_dz);
    let base_z = req.z_m.unwrap_or_else(|| ft_to_m(src.bbox.min[2]));
    let nmin = [req.x_m - 0.5 * dx, req.y_m - 0.5 * dy, base_z];
    let nmax = [req.x_m + 0.5 * dx, req.y_m + 0.5 * dy, base_z + dz];
    for v in nmin.iter().chain(nmax.iter()) {
        if !v.is_finite() || v.abs() > MAX_COORD_M {
            return Err((StatusCode::BAD_REQUEST, format!("new element bounds exceed +/-{MAX_COORD_M} m")));
        }
    }

    let new_yaw = match req.yaw_deg {
        Some(deg) => normalize_yaw_rad(deg.to_radians()),
        None => resolve_element_yaw_rad(&w, &cat, src.id),
    };

    let next_id = w
        .elements
        .iter()
        .map(|e| e.id)
        .max()
        .unwrap_or(1999)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "element ID overflow".to_string()))?;

    let mut copy_el = src.clone();
    copy_el.id = next_id;
    copy_el.bbox = FeetBox {
        min: [m_to_ft(nmin[0]), m_to_ft(nmin[1]), m_to_ft(nmin[2])],
        max: [m_to_ft(nmax[0]), m_to_ft(nmax[1]), m_to_ft(nmax[2])],
    };

    let mut created_phases = Vec::new();
    if let Some(p) = w.element_phases.iter().find(|p| p.element_id == src.id).cloned() {
        let mut np = p;
        np.element_id = next_id;
        created_phases.push(np);
    }

    let mut created_transforms = Vec::new();
    if let Some(t) = w.element_transforms.iter().rfind(|t| t.element_id == src.id).cloned() {
        let mut nt = t;
        nt.element_id = next_id;
        nt.bbox_min_m = nmin;
        nt.bbox_max_m = nmax;
        nt.yaw_rad = new_yaw;
        created_transforms.push(nt);
    } else if new_yaw.abs() > 1e-9 {
        let part_id = w.partition_assignments.iter().rfind(|(id, _)| *id == src.id).map_or(21, |(_, pid)| *pid);
        created_transforms.push(revcraft_rvt_writer::ElementTransformRecord {
            element_id: next_id,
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

    let mut created_params = Vec::new();
    for p in w.parameters.iter().filter(|p| p.element_id == src.id && !p.name.eq_ignore_ascii_case("Mark")) {
        let mut cp = p.clone();
        cp.element_id = next_id;
        created_params.push(cp);
    }

    let mut used_marks: BTreeSet<String> = cat.element_meta.values().map(|m| m.mark.clone()).collect();
    for el in &w.elements {
        used_marks.insert(default_mark_for_element(el.category, el.id));
    }
    let src_meta = cat.element_meta.get(&src.id).cloned();
    let base_mark = src_meta.as_ref().map(|m| m.mark.clone()).unwrap_or_else(|| default_mark_for_element(src.category, src.id));
    let fresh_mark = next_unique_mark(&base_mark, &used_marks);
    let mut nm = src_meta.unwrap_or_else(|| StudioElementMetadata {
        type_id: None,
        mark: fresh_mark.clone(),
        level_name: "Level 1".to_string(),
        comments: String::new(),
        unit_cost_override_usd: None,
        yaw_rad: None,
        host_wall_id: None,
    });
    nm.mark = fresh_mark.clone();
    nm.host_wall_id = None;
    nm.yaw_rad = if new_yaw.abs() > 1e-9 { Some(new_yaw) } else { None };
    if let Some(lvl) = clean_level {
        nm.level_name = lvl;
    }
    let out_type_id = nm.type_id;

    w.elements.push(copy_el.clone());
    w.element_phases.extend(created_phases.iter().cloned());
    w.element_transforms.extend(created_transforms.iter().cloned());
    w.parameters.extend(created_params.iter().cloned());
    cat.hidden_elements.remove(&next_id);
    cat.element_meta.insert(next_id, nm.clone());

    hist.push_undo(StudioCommand::ElementsDuplicated {
        elements: vec![copy_el],
        phases: created_phases,
        meta: vec![(next_id, nm)],
        transforms: created_transforms,
        parameters: created_params,
    });
    let (undo_depth, redo_depth) = (hist.undo_stack.len(), hist.redo_stack.len());
    drop(cat);
    drop(hist);
    drop(w);

    state.emit_studio_event(
        "element_created_similar",
        actor,
        Some(next_id),
        Some(format!("created similar {:?} {} from {} at ({:.2}, {:.2})", src.category, next_id, src.id, req.x_m, req.y_m)),
    );
    Ok(CreateSimilarResponse {
        created_element_id: next_id,
        source_element_id: src.id,
        category: format!("{:?}", src.category),
        mark: fresh_mark,
        type_id: out_type_id,
        bbox_min_m: nmin,
        bbox_max_m: nmax,
        yaw_rad: new_yaw,
        undo_depth,
        redo_depth,
    })
}

// ---------------------------------------------------------------------------
// 2. Trim/Extend Single or Multiple Elements to Boundary (Revit TR-E)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TrimKeepSide {
    #[default]
    Far,
    Near,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrimBoundaryRequest {
    pub boundary_element_id: u32,
    pub target_element_ids: Vec<u32>,
    #[serde(default)]
    pub keep_side: TrimKeepSide,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrimBoundaryItemResult {
    pub element_id: u32,
    pub intersection_x_m: f64,
    pub intersection_y_m: f64,
    pub new_length_m: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrimBoundaryResponse {
    pub boundary_element_id: u32,
    pub affected_element_ids: Vec<u32>,
    pub affected_count: usize,
    pub results: Vec<TrimBoundaryItemResult>,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

pub(crate) async fn trim_extend_boundary(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<TrimBoundaryRequest>,
) -> Result<(StatusCode, Json<TrimBoundaryResponse>), (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    let resp = trim_extend_boundary_inner(&state, &actor.user, req)?;
    Ok((StatusCode::OK, Json(resp)))
}

pub(crate) fn trim_extend_boundary_inner(
    state: &StudioState,
    actor: &str,
    req: TrimBoundaryRequest,
) -> Result<TrimBoundaryResponse, (StatusCode, String)> {
    if req.target_element_ids.is_empty() || req.target_element_ids.len() > MAX_DUPLICATE_SOURCES {
        return Err((StatusCode::BAD_REQUEST, format!("target_element_ids count must be in 1..={MAX_DUPLICATE_SOURCES}")));
    }
    let mut seen = BTreeSet::new();
    for &id in &req.target_element_ids {
        if id == req.boundary_element_id {
            return Err((StatusCode::BAD_REQUEST, "boundary_element_id cannot also appear in target_element_ids".to_string()));
        }
        if !seen.insert(id) {
            return Err((StatusCode::BAD_REQUEST, format!("duplicate target element_id {id}")));
        }
    }

    let checked_ws: BTreeSet<&'static str> = {
        let w_ro = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
        let _bnd = w_ro
            .elements
            .iter()
            .find(|e| e.id == req.boundary_element_id && e.placed && is_3d_model_category(e.category))
            .ok_or_else(|| (StatusCode::NOT_FOUND, format!("placed 3D boundary element {} not found", req.boundary_element_id)))?;
        let mut ws = BTreeSet::new();
        for &id in &req.target_element_ids {
            let el = w_ro
                .elements
                .iter()
                .find(|e| e.id == id && e.placed && is_3d_model_category(e.category))
                .ok_or_else(|| (StatusCode::NOT_FOUND, format!("placed 3D target element {id} not found")))?;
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

    let bnd = w
        .elements
        .iter()
        .find(|e| e.id == req.boundary_element_id && e.placed && is_3d_model_category(e.category))
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("placed 3D boundary element {} not found", req.boundary_element_id)))?
        .clone();
    if !is_linear_boundary_category(bnd.category) {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("boundary element {} category {:?} does not support Trim/Extend to Boundary", bnd.id, bnd.category),
        ));
    }

    let bz_min = ft_to_m(bnd.bbox.min[2]);
    let bz_max = ft_to_m(bnd.bbox.max[2]);
    let yaw_b = resolve_element_yaw_rad(&w, &cat, bnd.id);
    let gb = extract_linear_axis(&bnd, yaw_b);

    let mut targets = Vec::with_capacity(req.target_element_ids.len());
    let mut actual_ws = BTreeSet::new();
    for &id in &req.target_element_ids {
        let el = w
            .elements
            .iter()
            .find(|e| e.id == id && e.placed && is_3d_model_category(e.category))
            .ok_or_else(|| (StatusCode::NOT_FOUND, format!("placed 3D target element {id} not found")))?
            .clone();
        actual_ws.insert(workset_for_category(el.category));
        if !is_linear_boundary_category(el.category) {
            return Err((
                StatusCode::BAD_REQUEST,
                format!("target element {} category {:?} does not support Trim/Extend to Boundary", el.id, el.category),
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
        targets.push(el);
    }
    if !actual_ws.is_subset(&checked_ws) {
        return Err((StatusCode::CONFLICT, "target element worksets changed concurrently; retry trim-boundary".to_string()));
    }

    let mut changes = Vec::with_capacity(targets.len());
    let mut transform_changes = Vec::new();
    let mut results = Vec::with_capacity(targets.len());
    let mut affected_ids = Vec::with_capacity(targets.len());

    for el in &targets {
        let ez_min = ft_to_m(el.bbox.min[2]);
        let ez_max = ft_to_m(el.bbox.max[2]);
        if ez_max < bz_min - 1e-3 || bz_max < ez_min - 1e-3 {
            return Err((StatusCode::BAD_REQUEST, format!("target element {} does not overlap boundary {} vertically", el.id, bnd.id)));
        }

        let yaw_t = resolve_element_yaw_rad(&w, &cat, el.id);
        let gt = extract_linear_axis(el, yaw_t);
        let det = gt.ux * gb.uy - gt.uy * gb.ux;
        if det.abs() < 1e-6 {
            return Err((StatusCode::BAD_REQUEST, format!("target element {} is parallel or collinear with boundary {}", el.id, bnd.id)));
        }
        let dx_c = gb.cx - gt.cx;
        let dy_c = gb.cy - gt.cy;
        let t = (dx_c * gb.uy - dy_c * gb.ux) / det;
        let ix = gt.cx + t * gt.ux;
        let iy = gt.cy + t * gt.uy;
        if !ix.is_finite() || ix.abs() > MAX_COORD_M || !iy.is_finite() || iy.abs() > MAX_COORD_M {
            return Err((StatusCode::BAD_REQUEST, format!("boundary intersection for element {} exceeds +/-{MAX_COORD_M} m", el.id)));
        }

        let half = 0.5 * gt.length;
        let (s_lo, s_hi) = match req.keep_side {
            TrimKeepSide::Far => {
                if t >= 0.0 {
                    (-half, t)
                } else {
                    (t, half)
                }
            }
            TrimKeepSide::Near => {
                if t.abs() >= half - 1e-4 {
                    return Err((
                        StatusCode::BAD_REQUEST,
                        format!("target element {} does not cross boundary {}; use keep_side='far' to extend", el.id, bnd.id),
                    ));
                }
                if t >= 0.0 { (t, half) } else { (-half, t) }
            }
        };

        let new_len = s_hi - s_lo;
        let min_allowed_len = gt.width.max(MIN_DIM_M);
        if !new_len.is_finite() || !(min_allowed_len..=MAX_DIM_M).contains(&new_len) {
            return Err((
                StatusCode::BAD_REQUEST,
                format!(
                    "trimming element {} yields invalid length {new_len:.4} m (allowed {min_allowed_len:.4}..={MAX_DIM_M} m without flipping major axis)",
                    el.id
                ),
            ));
        }

        if el.category == CategoryId::Wall {
            for (oid, meta) in &cat.element_meta {
                if meta.host_wall_id == Some(el.id)
                    && let Some(op) = w.elements.iter().find(|e| e.id == *oid && e.placed)
                {
                    let ocx = 0.5 * (ft_to_m(op.bbox.min[0]) + ft_to_m(op.bbox.max[0]));
                    let ocy = 0.5 * (ft_to_m(op.bbox.min[1]) + ft_to_m(op.bbox.max[1]));
                    let odx = (ft_to_m(op.bbox.max[0]) - ft_to_m(op.bbox.min[0])).abs();
                    let ody = (ft_to_m(op.bbox.max[1]) - ft_to_m(op.bbox.min[1])).abs();
                    let yaw_o = resolve_element_yaw_rad(&w, &cat, *oid);
                    let (uox, uoy) = (yaw_o.cos(), yaw_o.sin());
                    let (vox, voy) = (-uoy, uox);
                    let op_half = 0.5 * (odx * (uox * gt.ux + uoy * gt.uy).abs() + ody * (vox * gt.ux + voy * gt.uy).abs());
                    let proj = (ocx - gt.cx) * gt.ux + (ocy - gt.cy) * gt.uy;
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
        let ncx = gt.cx + mid_s * gt.ux;
        let ncy = gt.cy + mid_s * gt.uy;
        let (ndx, ndy) = if gt.x_major { (new_len, gt.width) } else { (gt.width, new_len) };
        let nmin = [ncx - 0.5 * ndx, ncy - 0.5 * ndy, ez_min];
        let nmax = [ncx + 0.5 * ndx, ncy + 0.5 * ndy, ez_max];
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
        let before_trf = w.element_transforms.iter().rfind(|tr| tr.element_id == el.id).cloned();
        let after_trf = before_trf.as_ref().map(|tr| {
            let mut nt = tr.clone();
            nt.bbox_min_m = nmin;
            nt.bbox_max_m = nmax;
            nt
        });
        if before_trf.is_some() {
            transform_changes.push((el.id, before_trf, after_trf));
        }
        changes.push((el.clone(), after));
        affected_ids.push(el.id);
        results.push(TrimBoundaryItemResult { element_id: el.id, intersection_x_m: ix, intersection_y_m: iy, new_length_m: new_len });
    }

    for (_, after) in &changes {
        if let Some(el_mut) = w.elements.iter_mut().find(|e| e.id == after.id) {
            *el_mut = after.clone();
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
        "elements_trimmed_to_boundary",
        actor,
        affected_ids.first().copied(),
        Some(format!("trimmed/extended {} element(s) to boundary {}", affected_ids.len(), req.boundary_element_id)),
    );
    Ok(TrimBoundaryResponse {
        boundary_element_id: req.boundary_element_id,
        affected_count: affected_ids.len(),
        affected_element_ids: affected_ids,
        results,
        undo_depth,
        redo_depth,
    })
}

// ---------------------------------------------------------------------------
// 3. View Visibility: Hide (EH), Unhide (EU), Isolate (HI), Reset (HR)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VisibilityAction {
    Hide,
    Unhide,
    Isolate,
    Reset,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ElementVisibilityRequest {
    pub action: VisibilityAction,
    #[serde(default)]
    pub element_ids: Vec<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ElementVisibilityResponse {
    pub action: VisibilityAction,
    pub hidden_element_ids: Vec<u32>,
    pub hidden_count: usize,
    pub visible_count: usize,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

pub(crate) async fn set_element_visibility(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<ElementVisibilityRequest>,
) -> Result<(StatusCode, Json<ElementVisibilityResponse>), (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    let resp = element_visibility_inner(&state, &actor.user, req)?;
    Ok((StatusCode::OK, Json(resp)))
}

pub(crate) fn element_visibility_inner(
    state: &StudioState,
    actor: &str,
    req: ElementVisibilityRequest,
) -> Result<ElementVisibilityResponse, (StatusCode, String)> {
    let mut seen = BTreeSet::new();
    match req.action {
        VisibilityAction::Reset => {
            if !req.element_ids.is_empty() {
                return Err((StatusCode::BAD_REQUEST, "element_ids must be empty for action='reset'".to_string()));
            }
        }
        VisibilityAction::Hide | VisibilityAction::Unhide | VisibilityAction::Isolate => {
            if req.element_ids.is_empty() || req.element_ids.len() > MAX_DUPLICATE_SOURCES {
                return Err((StatusCode::BAD_REQUEST, format!("element_ids count must be in 1..={MAX_DUPLICATE_SOURCES}")));
            }
            for &id in &req.element_ids {
                if !seen.insert(id) {
                    return Err((StatusCode::BAD_REQUEST, format!("duplicate element_id {id}")));
                }
            }
        }
    }

    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let live_ids: BTreeSet<u32> = w.elements.iter().filter(|e| e.placed && is_3d_model_category(e.category)).map(|e| e.id).collect();
    for &id in &req.element_ids {
        if !live_ids.contains(&id) {
            return Err((StatusCode::NOT_FOUND, format!("placed 3D element {id} not found")));
        }
    }

    let before_hidden = cat.hidden_elements.clone();
    let mut after_hidden = before_hidden.clone();
    match req.action {
        VisibilityAction::Hide => {
            for &id in &req.element_ids {
                after_hidden.insert(id);
            }
        }
        VisibilityAction::Unhide => {
            for &id in &req.element_ids {
                after_hidden.remove(&id);
            }
        }
        VisibilityAction::Isolate => {
            after_hidden = live_ids.difference(&seen).copied().collect();
        }
        VisibilityAction::Reset => {
            after_hidden.clear();
        }
    }
    // Prune any IDs that no longer correspond to placed 3D elements.
    after_hidden.retain(|id| live_ids.contains(id));

    let changed = after_hidden != before_hidden;
    if changed {
        cat.hidden_elements = after_hidden.clone();
        hist.push_undo(StudioCommand::VisibilityChanged { before_hidden, after_hidden: after_hidden.clone() });
    }

    let hidden_element_ids: Vec<u32> = after_hidden.iter().copied().collect();
    let hidden_count = hidden_element_ids.len();
    let visible_count = live_ids.len().saturating_sub(hidden_count);
    let (undo_depth, redo_depth) = (hist.undo_stack.len(), hist.redo_stack.len());
    drop(cat);
    drop(hist);
    drop(w);

    if changed {
        state.emit_studio_event(
            "elements_visibility_changed",
            actor,
            req.element_ids.first().copied(),
            Some(format!("visibility {:?}: {} hidden, {} visible", req.action, hidden_count, visible_count)),
        );
    }
    Ok(ElementVisibilityResponse { action: req.action, hidden_element_ids, hidden_count, visible_count, undo_depth, redo_depth })
}
