//! Phase 126: True 3D CSG Join Geometry, Switch Join Order, Unjoin Geometry & Wall Attach Top/Base.
//!
//! Unifies Revit-style element-to-element Join Geometry (automatic discipline precedence,
//! Switch Join Order, Unjoin Geometry) and Wall Attach/Detach Top & Base to sloped Roofs/Floors
//! directly on top of Phase 125's 3D BSP B-rep CSG subtraction & 2-manifold verification engine.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use revcraft_cloud_workshare::Role;
use revcraft_rvt_writer::{CategoryId, RvtWriter};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::phase5::StudioCatalog;
use crate::phase125::{
    CsgManifoldDiagnostics, MAX_CSG_MESHES_IN_CATALOG, Poly3, StudioCsgVoidMeshRecord, box_polygons, run_csg_subtraction_pipeline,
};
use crate::{
    StudioCommand, StudioState, build_native_yaw_map, ensure_workset_not_locked_by_other, ft_to_m, require_studio_role,
    require_studio_role_with_member_role, resolve_element_yaw_rad_with_map, workset_for_category,
};

pub const MAX_GEOMETRY_JOINS: usize = 512;
pub const MAX_WALL_ATTACHMENTS: usize = 512;
const HALFSPACE_EXTENT_M: f64 = 120.0;
const GEOM_TOCTOU_TOL: f64 = 1e-5;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GeometryJoinRecord {
    pub pair_key: (u32, u32),
    pub cutter_element_id: u32,
    pub cut_element_id: u32,
    pub net_volume_m3: f64,
    pub cut_volume_m3: f64,
    pub watertight: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WallAttachmentRecord {
    pub wall_id: u32,
    pub target_element_id: u32,
    pub attachment: String, // "top" | "base"
    pub target_slope_deg: f64,
    pub net_volume_m3: f64,
    pub cut_volume_m3: f64,
    pub watertight: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GeometryJoinRequest {
    pub element_a_id: u32,
    pub element_b_id: u32,
    #[serde(default = "default_join_mode")]
    pub mode: String, // "join" | "switch" | "unjoin"
    #[serde(default)]
    pub switch_order: bool,
}

fn default_join_mode() -> String {
    "join".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GeometryJoinResponse {
    pub mode: String,
    pub cutter_element_id: u32,
    pub cut_element_id: u32,
    pub did_change: bool,
    pub manifold: Option<CsgManifoldDiagnostics>,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WallAttachRequest {
    pub wall_id: u32,
    pub target_element_id: u32,
    #[serde(default = "default_attachment")]
    pub attachment: String, // "top" | "base"
    #[serde(default)]
    pub detach: bool,
}

fn default_attachment() -> String {
    "top".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WallAttachResponse {
    pub wall_id: u32,
    pub target_element_id: u32,
    pub attachment: String,
    pub detached: bool,
    pub did_change: bool,
    pub manifold: Option<CsgManifoldDiagnostics>,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GeometryJoinsListResponse {
    pub join_count: usize,
    pub attachment_count: usize,
    pub joins: Vec<GeometryJoinRecord>,
    pub attachments: Vec<WallAttachmentRecord>,
}

#[derive(Debug, Clone)]
struct ElementGeomSnapshot {
    id: u32,
    category: CategoryId,
    /// Authoritative bbox from `ElementSpec` (used for `StudioCsgVoidMeshRecord::matches_source`).
    bbox_min_m: [f64; 3],
    bbox_max_m: [f64; 3],
    /// Unrotated local extents (from `ElementTransformRecord` when present, else `bbox_*_m`).
    local_min_m: [f64; 3],
    local_max_m: [f64; 3],
    yaw_rad: f64,
    slope_deg: f64,
}

impl ElementGeomSnapshot {
    fn matches(&self, other: &Self) -> bool {
        if self.id != other.id || self.category != other.category {
            return false;
        }
        let dyaw = (self.yaw_rad - other.yaw_rad).rem_euclid(std::f64::consts::TAU);
        let dyaw_min = dyaw.min(std::f64::consts::TAU - dyaw);
        dyaw_min <= GEOM_TOCTOU_TOL
            && (self.slope_deg - other.slope_deg).abs() <= GEOM_TOCTOU_TOL
            && (0..3).all(|i| {
                (self.bbox_min_m[i] - other.bbox_min_m[i]).abs() <= GEOM_TOCTOU_TOL
                    && (self.bbox_max_m[i] - other.bbox_max_m[i]).abs() <= GEOM_TOCTOU_TOL
                    && (self.local_min_m[i] - other.local_min_m[i]).abs() <= GEOM_TOCTOU_TOL
                    && (self.local_max_m[i] - other.local_max_m[i]).abs() <= GEOM_TOCTOU_TOL
            })
    }
}

fn snapshot_element_geom(
    w: &RvtWriter,
    cat: &StudioCatalog,
    native_yaws: &HashMap<u32, f64>,
    id: u32,
) -> Result<ElementGeomSnapshot, (StatusCode, String)> {
    let el =
        w.elements.iter().find(|e| e.id == id && e.placed).ok_or_else(|| (StatusCode::NOT_FOUND, format!("element {id} not found")))?;
    let bbox_min_m = [ft_to_m(el.bbox.min[0]), ft_to_m(el.bbox.min[1]), ft_to_m(el.bbox.min[2])];
    let bbox_max_m = [ft_to_m(el.bbox.max[0]), ft_to_m(el.bbox.max[1]), ft_to_m(el.bbox.max[2])];
    let yaw_rad = resolve_element_yaw_rad_with_map(native_yaws, cat, el.id);
    let tf = w.element_transforms.iter().find(|r| r.element_id == el.id);
    let (local_min_m, local_max_m, slope_deg) =
        if let Some(r) = tf { (r.bbox_min_m, r.bbox_max_m, r.slope_deg) } else { (bbox_min_m, bbox_max_m, 0.0) };
    Ok(ElementGeomSnapshot { id: el.id, category: el.category, bbox_min_m, bbox_max_m, local_min_m, local_max_m, yaw_rad, slope_deg })
}

#[derive(Debug, Clone)]
struct RecomputePlan {
    target: ElementGeomSnapshot,
    user_void_poly_sets: Vec<Vec<Vec<[f64; 3]>>>,
    cutter_poly_sets: Vec<Vec<Poly3>>,
    /// Snapshots of all other elements referenced as join cutters or attachment targets for TOCTOU checks.
    dep_snapshots: Vec<ElementGeomSnapshot>,
    /// Pre-mutation snapshot of all active joins cutting `target.id` (`(pair_key, cutter_element_id)`).
    snapshot_join_cutters: Vec<((u32, u32), u32)>,
    /// Pre-mutation snapshot of all active wall attachments on `target.id` (`(attach_key, target_element_id)`).
    snapshot_wall_attachments: Vec<((u32, String), u32)>,
}

/// Builds a unified CSG recomputation plan for `target_id` combining:
/// 1) Preserved Phase 125 user-authored void cuts,
/// 2) All active `geometry_joins` where `cut_element_id == target_id`, and
/// 3) All active `wall_attachments` where `wall_id == target_id`.
///
/// This guarantees that joins, dual `top`+`base` wall attachments, and Phase 125 CSG voids
/// compose cleanly and never overwrite or destructively erase one another.
fn build_recompute_plan(
    w: &RvtWriter,
    cat: &StudioCatalog,
    native_yaws: &HashMap<u32, f64>,
    target_id: u32,
    joins: &BTreeMap<(u32, u32), GeometryJoinRecord>,
    attachments: &BTreeMap<(u32, String), WallAttachmentRecord>,
) -> Result<RecomputePlan, (StatusCode, String)> {
    let target = snapshot_element_geom(w, cat, native_yaws, target_id)?;
    let mut cutter_poly_sets: Vec<Vec<Poly3>> = Vec::new();
    let mut dep_snapshots: Vec<ElementGeomSnapshot> = Vec::new();
    let mut seen_deps: BTreeSet<u32> = BTreeSet::new();

    // 1. Preserve Phase 125 user-authored void cuts if still valid for this element's source transform
    let user_void_poly_sets = cat
        .csg_void_meshes
        .get(&target_id)
        .filter(|rec| rec.matches_source(target.bbox_min_m, target.bbox_max_m, target.yaw_rad))
        .map(|rec| rec.user_void_poly_sets.clone())
        .unwrap_or_default();
    for poly_verts in &user_void_poly_sets {
        let polys: Vec<Poly3> = poly_verts.iter().filter_map(|v| Poly3::from_vertices(v.clone())).collect();
        if !polys.is_empty() {
            cutter_poly_sets.push(polys);
        }
    }

    // 2. All active geometry joins cutting this element
    for j in joins.values() {
        if j.cut_element_id == target_id
            && let Ok(cutter) = snapshot_element_geom(w, cat, native_yaws, j.cutter_element_id)
        {
            cutter_poly_sets.push(box_polygons(cutter.bbox_min_m, cutter.bbox_max_m, cutter.yaw_rad));
            if seen_deps.insert(cutter.id) {
                dep_snapshots.push(cutter);
            }
        }
    }

    // 3. All active wall attachments (top and/or base) on this element
    for a in attachments.values() {
        if a.wall_id == target_id
            && let Ok(att_target) = snapshot_element_geom(w, cat, native_yaws, a.target_element_id)
        {
            let clip_polys = sloped_halfspace_box_polygons(
                att_target.local_min_m,
                att_target.local_max_m,
                att_target.yaw_rad,
                att_target.slope_deg,
                a.attachment == "top",
            )?;
            cutter_poly_sets.push(clip_polys);
            if seen_deps.insert(att_target.id) {
                dep_snapshots.push(att_target);
            }
        }
    }

    let snapshot_join_cutters: Vec<((u32, u32), u32)> =
        cat.geometry_joins.iter().filter(|(_, j)| j.cut_element_id == target_id).map(|(&k, j)| (k, j.cutter_element_id)).collect();
    let snapshot_wall_attachments: Vec<((u32, String), u32)> =
        cat.wall_attachments.iter().filter(|(_, a)| a.wall_id == target_id).map(|(k, a)| (k.clone(), a.target_element_id)).collect();

    Ok(RecomputePlan { target, user_void_poly_sets, cutter_poly_sets, dep_snapshots, snapshot_join_cutters, snapshot_wall_attachments })
}

/// Executes a `RecomputePlan` synchronously (intended to run inside `tokio::task::spawn_blocking`).
/// Returns `Ok(None)` when no active cutters remain (restoring the element to its base solid).
fn recompute_element_csg_mesh(plan: RecomputePlan) -> Result<Option<StudioCsgVoidMeshRecord>, (StatusCode, String)> {
    if plan.cutter_poly_sets.is_empty() {
        return Ok(None);
    }
    let void_count = plan.cutter_poly_sets.len();
    let solid_polys = box_polygons(plan.target.bbox_min_m, plan.target.bbox_max_m, plan.target.yaw_rad);
    let (triangles_m, manifold) = run_csg_subtraction_pipeline(solid_polys, plan.cutter_poly_sets)?;
    Ok(Some(StudioCsgVoidMeshRecord {
        element_id: plan.target.id,
        void_count,
        source_bbox_min_m: plan.target.bbox_min_m,
        source_bbox_max_m: plan.target.bbox_max_m,
        source_yaw_rad: plan.target.yaw_rad,
        triangles_m,
        manifold,
        user_void_poly_sets: plan.user_void_poly_sets,
    }))
}

fn verify_recompute_plan_under_write_lock(
    w: &RvtWriter,
    cat: &StudioCatalog,
    native_yaws: &HashMap<u32, f64>,
    plan: &RecomputePlan,
) -> Result<(), (StatusCode, String)> {
    let cur_target = snapshot_element_geom(w, cat, native_yaws, plan.target.id)?;
    if !cur_target.matches(&plan.target) {
        return Err((
            StatusCode::CONFLICT,
            format!("element {} geometry changed concurrently during CSG computation; retry", plan.target.id),
        ));
    }
    for dep in &plan.dep_snapshots {
        let cur_dep = snapshot_element_geom(w, cat, native_yaws, dep.id)?;
        if !cur_dep.matches(dep) {
            return Err((
                StatusCode::CONFLICT,
                format!("referenced element {} geometry changed concurrently during CSG computation; retry", dep.id),
            ));
        }
    }
    let cur_user_voids = cat
        .csg_void_meshes
        .get(&plan.target.id)
        .filter(|rec| rec.matches_source(cur_target.bbox_min_m, cur_target.bbox_max_m, cur_target.yaw_rad))
        .map(|rec| &rec.user_void_poly_sets[..])
        .unwrap_or(&[]);
    if cur_user_voids != plan.user_void_poly_sets.as_slice() {
        return Err((
            StatusCode::CONFLICT,
            format!("element {} CSG voids changed concurrently during recomputation; retry", plan.target.id),
        ));
    }
    let cur_join_cutters: Vec<((u32, u32), u32)> =
        cat.geometry_joins.iter().filter(|(_, j)| j.cut_element_id == plan.target.id).map(|(&k, j)| (k, j.cutter_element_id)).collect();
    let cur_wall_attachments: Vec<((u32, String), u32)> =
        cat.wall_attachments.iter().filter(|(_, a)| a.wall_id == plan.target.id).map(|(k, a)| (k.clone(), a.target_element_id)).collect();
    if cur_join_cutters != plan.snapshot_join_cutters || cur_wall_attachments != plan.snapshot_wall_attachments {
        return Err((
            StatusCode::CONFLICT,
            format!("element {} active joins or wall attachments changed concurrently during CSG computation; retry", plan.target.id),
        ));
    }
    Ok(())
}

/// Invalidates stale Phase 126 joins, wall attachments, and partner CSG meshes when an element
/// is transformed (moved, rotated, resized, or re-sloped).
///
/// Note: The transformed element's own `StudioCsgVoidMeshRecord` is guarded by `matches_source`
/// (bbox + yaw) so undoing a move can still restore Phase 125 void meshes; partner elements whose
/// own transform did not change must have their cut meshes evicted explicitly.
pub(crate) fn invalidate_phase126_on_transform(cat: &mut StudioCatalog, id: u32) {
    let mut stale_join_keys: Vec<(u32, u32)> = Vec::new();
    let mut partner_mesh_ids: Vec<u32> = Vec::new();
    for (&pair, rec) in &cat.geometry_joins {
        if pair.0 == id || pair.1 == id {
            stale_join_keys.push(pair);
            if rec.cut_element_id != id {
                partner_mesh_ids.push(rec.cut_element_id);
            }
        }
    }
    for k in stale_join_keys {
        cat.geometry_joins.remove(&k);
    }
    let mut stale_att_keys: Vec<(u32, String)> = Vec::new();
    for (k, rec) in &cat.wall_attachments {
        if k.0 == id || rec.target_element_id == id {
            stale_att_keys.push(k.clone());
            if k.0 != id {
                partner_mesh_ids.push(k.0);
            }
        }
    }
    for k in stale_att_keys {
        cat.wall_attachments.remove(&k);
    }
    for pid in partner_mesh_ids {
        cat.csg_void_meshes.remove(&pid);
    }
}

/// Prunes all Phase 126 joins and wall attachments referencing a deleted element, returning the
/// removed records and any partner CSG meshes invalidated so Delete Undo/Redo can restore them.
#[allow(clippy::type_complexity)]
pub(crate) fn prune_phase126_for_deleted_element(
    cat: &mut StudioCatalog,
    id: u32,
) -> (Vec<((u32, u32), GeometryJoinRecord)>, Vec<((u32, String), WallAttachmentRecord)>, Vec<(u32, StudioCsgVoidMeshRecord)>) {
    let mut removed_joins = Vec::new();
    let mut removed_atts = Vec::new();
    let mut partner_ids: BTreeSet<u32> = BTreeSet::new();

    let join_keys: Vec<(u32, u32)> = cat.geometry_joins.keys().copied().filter(|&(a, b)| a == id || b == id).collect();
    for k in join_keys {
        if let Some(rec) = cat.geometry_joins.remove(&k) {
            if rec.cut_element_id != id {
                partner_ids.insert(rec.cut_element_id);
            }
            removed_joins.push((k, rec));
        }
    }

    let att_keys: Vec<(u32, String)> =
        cat.wall_attachments.iter().filter(|((wid, _), r)| *wid == id || r.target_element_id == id).map(|(k, _)| k.clone()).collect();
    for k in att_keys {
        if let Some(rec) = cat.wall_attachments.remove(&k) {
            if k.0 != id {
                partner_ids.insert(k.0);
            }
            removed_atts.push((k, rec));
        }
    }

    let mut invalidated_partner_meshes = Vec::new();
    for pid in partner_ids {
        if let Some(m) = cat.csg_void_meshes.remove(&pid) {
            invalidated_partner_meshes.push((pid, m));
        }
    }

    (removed_joins, removed_atts, invalidated_partner_meshes)
}

fn join_precedence_rank(cat: CategoryId) -> u8 {
    match cat {
        CategoryId::Column | CategoryId::Beam => 10,
        CategoryId::Floor => 20,
        CategoryId::Roof => 30,
        CategoryId::Wall => 40,
        _ => 50,
    }
}

fn canonical_pair(a: u32, b: u32) -> (u32, u32) {
    if a <= b { (a, b) } else { (b, a) }
}

fn default_cutter_and_cut(a_id: u32, a_cat: CategoryId, b_id: u32, b_cat: CategoryId) -> (u32, u32) {
    let ra = join_precedence_rank(a_cat);
    let rb = join_precedence_rank(b_cat);
    if ra < rb || (ra == rb && a_id <= b_id) { (a_id, b_id) } else { (b_id, a_id) }
}

/// Builds a watertight 6-face oriented half-space cutting box aligned to a sloped roof/floor plane.
///
/// Pivots about the slab's midplane `(cx, cy, mid_z)` using its unrotated local extents (`dx`, `dy`,
/// `half_t`) before applying `target_yaw_rad`:
/// - For `is_top == true`, cuts everything ABOVE the sloped soffit plane (`lz >= -half_t`).
/// - For `is_top == false` ("base"), cuts everything BELOW the sloped top plane (`lz <= +half_t`).
///
/// When `slope_deg == 0.0`, the planes reduce identically to `z = target_min[2]` and `z = target_max[2]`.
fn sloped_halfspace_box_polygons(
    local_min: [f64; 3],
    local_max: [f64; 3],
    target_yaw_rad: f64,
    slope_deg: f64,
    is_top: bool,
) -> Result<Vec<Poly3>, (StatusCode, String)> {
    if !slope_deg.is_finite() || slope_deg.abs() > 75.0 {
        return Err((StatusCode::UNPROCESSABLE_ENTITY, format!("target slope_deg {slope_deg} out of supported [-75, 75] range")));
    }
    let cx = (local_min[0] + local_max[0]) * 0.5;
    let cy = (local_min[1] + local_max[1]) * 0.5;
    let mid_z = (local_min[2] + local_max[2]) * 0.5;
    let half_t = ((local_max[2] - local_min[2]).abs()) * 0.5;
    let dx = (local_max[0] - local_min[0]).abs();
    let dy = (local_max[1] - local_min[1]).abs();
    let pitch = slope_deg.to_radians();
    let (sp, cp) = pitch.sin_cos();
    let (sy, cyw) = target_yaw_rad.sin_cos();

    // Tilt along the target's major unrotated horizontal axis (X if dx >= dy, else Y)
    let tilt_along_x = dx >= dy;
    let to_world = |lx: f64, ly: f64, lz: f64| -> [f64; 3] {
        let (tx, ty, tz) = if tilt_along_x {
            // Rotate in XZ plane so +X rises by +pitch around slab midplane
            (lx * cp - lz * sp, ly, lx * sp + lz * cp)
        } else {
            // Rotate in YZ plane so +Y rises by +pitch around slab midplane
            (lx, ly * cp - lz * sp, ly * sp + lz * cp)
        };
        let wx = cx + tx * cyw - ty * sy;
        let wy = cy + tx * sy + ty * cyw;
        let wz = mid_z + tz;
        [wx, wy, wz]
    };

    let e = HALFSPACE_EXTENT_M;
    let (z0, z1) = if is_top { (-half_t, -half_t + e) } else { (half_t - e, half_t) };
    let c = [
        to_world(-e, -e, z0),
        to_world(e, -e, z0),
        to_world(e, e, z0),
        to_world(-e, e, z0),
        to_world(-e, -e, z1),
        to_world(e, -e, z1),
        to_world(e, e, z1),
        to_world(-e, e, z1),
    ];
    let faces = [
        vec![c[0], c[3], c[2], c[1]], // -Z
        vec![c[4], c[5], c[6], c[7]], // +Z
        vec![c[0], c[1], c[5], c[4]], // -Y
        vec![c[2], c[3], c[7], c[6]], // +Y
        vec![c[0], c[4], c[7], c[3]], // -X
        vec![c[1], c[2], c[6], c[5]], // +X
    ];
    let polys: Vec<Poly3> = faces.into_iter().filter_map(Poly3::from_vertices).collect();
    if polys.len() != 6 {
        return Err((StatusCode::INTERNAL_SERVER_ERROR, "failed to construct sloped half-space prism".to_string()));
    }
    Ok(polys)
}

pub(crate) async fn geometry_join_inner(
    state: &StudioState,
    actor: &str,
    role: Role,
    req: GeometryJoinRequest,
) -> Result<GeometryJoinResponse, (StatusCode, String)> {
    if !role.can_edit() {
        return Err((StatusCode::FORBIDDEN, "editor or admin role required for geometry join".to_string()));
    }
    if req.element_a_id == 0 || req.element_b_id == 0 {
        return Err((StatusCode::BAD_REQUEST, "element_a_id and element_b_id must be >= 1".to_string()));
    }
    if req.element_a_id == req.element_b_id {
        return Err((StatusCode::BAD_REQUEST, "cannot join an element with itself".to_string()));
    }
    let mode = req.mode.trim().to_ascii_lowercase();
    if !matches!(mode.as_str(), "join" | "switch" | "unjoin") {
        return Err((StatusCode::BAD_REQUEST, format!("unsupported join mode '{}'; expected join|switch|unjoin", req.mode)));
    }
    let pair_key = canonical_pair(req.element_a_id, req.element_b_id);

    // Snapshot both elements and build unified recompute plan(s) under read locks
    let (a_snap, b_snap, existing_join, unjoin_plan) = {
        let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
        let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
        let native_yaws = build_native_yaw_map(&w);
        let a_snap = snapshot_element_geom(&w, &cat, &native_yaws, req.element_a_id)?;
        let b_snap = snapshot_element_geom(&w, &cat, &native_yaws, req.element_b_id)?;
        let existing_join = cat.geometry_joins.get(&pair_key).cloned();
        let unjoin_plan = if mode == "unjoin"
            && let Some(prev) = &existing_join
        {
            let mut next_joins = cat.geometry_joins.clone();
            next_joins.remove(&pair_key);
            Some(build_recompute_plan(&w, &cat, &native_yaws, prev.cut_element_id, &next_joins, &cat.wall_attachments)?)
        } else {
            None
        };
        (a_snap, b_snap, existing_join, unjoin_plan)
    };

    if mode == "unjoin" {
        let recomputed_cut_mesh = if let Some(plan) = unjoin_plan.clone() {
            tokio::task::spawn_blocking(move || recompute_element_csg_mesh(plan))
                .await
                .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("CSG unjoin worker panicked: {e}")))??
        } else {
            None
        };

        let w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
        let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
        let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
        let native_yaws = build_native_yaw_map(&w);
        let cur_a = snapshot_element_geom(&w, &cat, &native_yaws, req.element_a_id)?;
        let cur_b = snapshot_element_geom(&w, &cat, &native_yaws, req.element_b_id)?;
        if !cur_a.matches(&a_snap) || !cur_b.matches(&b_snap) || cat.geometry_joins.get(&pair_key) != existing_join.as_ref() {
            return Err((StatusCode::CONFLICT, "elements or join state changed concurrently during unjoin; retry".to_string()));
        }
        if let Some(plan) = &unjoin_plan {
            verify_recompute_plan_under_write_lock(&w, &cat, &native_yaws, plan)?;
        }

        let mut ws_set: BTreeSet<&'static str> = BTreeSet::new();
        ws_set.insert(workset_for_category(cur_a.category));
        ws_set.insert(workset_for_category(cur_b.category));
        for ws in &ws_set {
            ensure_workset_not_locked_by_other(state, actor, ws)?;
        }

        let live_ids: BTreeSet<u32> = w.elements.iter().filter(|e| e.placed).map(|e| e.id).collect();
        cat.csg_void_meshes.retain(|id, _| live_ids.contains(id));

        let before_join = cat.geometry_joins.get(&pair_key).cloned();
        let (cutter_id, cut_id) = before_join.as_ref().map_or_else(
            || default_cutter_and_cut(req.element_a_id, cur_a.category, req.element_b_id, cur_b.category),
            |j| (j.cutter_element_id, j.cut_element_id),
        );
        let before_a_mesh = cat.csg_void_meshes.get(&pair_key.0).cloned();
        let before_b_mesh = cat.csg_void_meshes.get(&pair_key.1).cloned();
        let did_change = before_join.is_some();
        if did_change {
            if recomputed_cut_mesh.is_some()
                && !cat.csg_void_meshes.contains_key(&cut_id)
                && cat.csg_void_meshes.len() >= MAX_CSG_MESHES_IN_CATALOG
            {
                return Err((
                    StatusCode::BAD_REQUEST,
                    format!("catalog CSG mesh cap ({MAX_CSG_MESHES_IN_CATALOG}) reached; reset unused cuts first"),
                ));
            }
            cat.geometry_joins.remove(&pair_key);
            if let Some(m) = recomputed_cut_mesh {
                cat.csg_void_meshes.insert(cut_id, m);
            } else {
                cat.csg_void_meshes.remove(&cut_id);
            }
        }
        let after_a_mesh = cat.csg_void_meshes.get(&pair_key.0).cloned();
        let after_b_mesh = cat.csg_void_meshes.get(&pair_key.1).cloned();
        if did_change {
            hist.push_undo(StudioCommand::GeometryJoinUpdated {
                pair_key,
                worksets: ws_set.into_iter().collect(),
                before_join,
                after_join: None,
                before_a_mesh: before_a_mesh.map(Box::new),
                after_a_mesh: after_a_mesh.map(Box::new),
                before_b_mesh: before_b_mesh.map(Box::new),
                after_b_mesh: after_b_mesh.map(Box::new),
            });
        }
        let (undo_depth, redo_depth) = (hist.undo_stack.len(), hist.redo_stack.len());
        drop(cat);
        drop(hist);
        drop(w);
        if did_change {
            state.emit_studio_event("geometry_unjoined", actor, Some(cut_id), Some(format!("unjoined {} and {}", pair_key.0, pair_key.1)));
        }
        return Ok(GeometryJoinResponse {
            mode,
            cutter_element_id: cutter_id,
            cut_element_id: cut_id,
            did_change,
            manifold: None,
            undo_depth,
            redo_depth,
        });
    }

    // Determine cutter vs cut element
    let (cutter_id, cut_id) = if mode == "switch" {
        if let Some(prev) = &existing_join {
            (prev.cut_element_id, prev.cutter_element_id)
        } else {
            let (d_cutter, d_cut) = default_cutter_and_cut(req.element_a_id, a_snap.category, req.element_b_id, b_snap.category);
            (d_cut, d_cutter)
        }
    } else {
        let (d_cutter, d_cut) = default_cutter_and_cut(req.element_a_id, a_snap.category, req.element_b_id, b_snap.category);
        if req.switch_order { (d_cut, d_cutter) } else { (d_cutter, d_cut) }
    };

    let (cutter_snap, cut_snap) = if cutter_id == req.element_a_id { (&a_snap, &b_snap) } else { (&b_snap, &a_snap) };

    // Build hypothetical recompute plans for cut_id (and prev cut element on switch) under read lock
    let (cut_plan, prev_cut_plan) = {
        let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
        let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
        let native_yaws = build_native_yaw_map(&w);
        let mut next_joins = cat.geometry_joins.clone();
        next_joins.insert(
            pair_key,
            GeometryJoinRecord {
                pair_key,
                cutter_element_id: cutter_id,
                cut_element_id: cut_id,
                net_volume_m3: 0.0,
                cut_volume_m3: 0.0,
                watertight: true,
            },
        );
        let cut_plan = build_recompute_plan(&w, &cat, &native_yaws, cut_id, &next_joins, &cat.wall_attachments)?;
        let prev_cut_plan = if let Some(prev) = &existing_join
            && prev.cut_element_id != cut_id
        {
            Some(build_recompute_plan(&w, &cat, &native_yaws, prev.cut_element_id, &next_joins, &cat.wall_attachments)?)
        } else {
            None
        };
        (cut_plan, prev_cut_plan)
    };

    // Run true 3D BSP boolean subtraction off the async executor
    let cutter_min = cutter_snap.bbox_min_m;
    let cutter_max = cutter_snap.bbox_max_m;
    let cutter_yaw = cutter_snap.yaw_rad;
    let cut_min = cut_snap.bbox_min_m;
    let cut_max = cut_snap.bbox_max_m;
    let cut_yaw = cut_snap.yaw_rad;
    let cut_plan_worker = cut_plan.clone();
    let prev_cut_plan_worker = prev_cut_plan.clone();

    let (new_cut_mesh, prev_cut_recomputed, single_cut_vol) = tokio::task::spawn_blocking(move || {
        // Always verify this pair itself actually intersects in 3D
        let solid_polys = box_polygons(cut_min, cut_max, cut_yaw);
        let cutter_polys = box_polygons(cutter_min, cutter_max, cutter_yaw);
        let (single_tris, single_manifold) = run_csg_subtraction_pipeline(solid_polys, vec![cutter_polys])?;
        if single_manifold.void_cut_volume_m3 <= 1e-6 {
            return Err((
                StatusCode::UNPROCESSABLE_ENTITY,
                format!(
                    "elements {} and {} do not intersect in 3D (cut volume = {:.6} m3)",
                    cutter_id, cut_id, single_manifold.void_cut_volume_m3
                ),
            ));
        }

        // If this join is the sole cutter on cut_id, reuse single-cutter result directly;
        // otherwise run the unified multi-cutter recompute so existing joins/attachments/Phase 125 voids are preserved.
        let combined_mesh = if cut_plan_worker.cutter_poly_sets.len() == 1 && cut_plan_worker.user_void_poly_sets.is_empty() {
            StudioCsgVoidMeshRecord {
                element_id: cut_id,
                void_count: 1,
                source_bbox_min_m: cut_min,
                source_bbox_max_m: cut_max,
                source_yaw_rad: cut_yaw,
                triangles_m: single_tris,
                manifold: single_manifold.clone(),
                user_void_poly_sets: Vec::new(),
            }
        } else {
            recompute_element_csg_mesh(cut_plan_worker)?
                .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "expected non-empty CSG mesh for joined element".to_string()))?
        };

        let prev_recomputed = if let Some(prev_plan) = prev_cut_plan_worker { recompute_element_csg_mesh(prev_plan)? } else { None };
        Ok((combined_mesh, prev_recomputed, single_manifold.void_cut_volume_m3))
    })
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("CSG join worker panicked: {e}")))??;

    // Commit atomically under canonical writer -> history -> catalog lock order with full TOCTOU re-validation
    let w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let native_yaws = build_native_yaw_map(&w);
    let cur_a = snapshot_element_geom(&w, &cat, &native_yaws, req.element_a_id)?;
    let cur_b = snapshot_element_geom(&w, &cat, &native_yaws, req.element_b_id)?;
    if !cur_a.matches(&a_snap) || !cur_b.matches(&b_snap) || cat.geometry_joins.get(&pair_key) != existing_join.as_ref() {
        return Err((StatusCode::CONFLICT, "element geometry or join state changed concurrently; retry".to_string()));
    }
    verify_recompute_plan_under_write_lock(&w, &cat, &native_yaws, &cut_plan)?;
    if let Some(prev_plan) = &prev_cut_plan {
        verify_recompute_plan_under_write_lock(&w, &cat, &native_yaws, prev_plan)?;
    }

    let mut ws_set: BTreeSet<&'static str> = BTreeSet::new();
    ws_set.insert(workset_for_category(cur_a.category));
    ws_set.insert(workset_for_category(cur_b.category));
    for ws in &ws_set {
        ensure_workset_not_locked_by_other(state, actor, ws)?;
    }

    // Prune orphaned joins & CSG meshes before cap checks
    let live_ids: BTreeSet<u32> = w.elements.iter().filter(|e| e.placed).map(|e| e.id).collect();
    cat.geometry_joins.retain(|(id1, id2), _| live_ids.contains(id1) && live_ids.contains(id2));
    cat.csg_void_meshes.retain(|id, _| live_ids.contains(id));
    if !cat.geometry_joins.contains_key(&pair_key) && cat.geometry_joins.len() >= MAX_GEOMETRY_JOINS {
        return Err((StatusCode::BAD_REQUEST, format!("geometry join limit ({MAX_GEOMETRY_JOINS}) reached")));
    }

    let will_add_mesh = !cat.csg_void_meshes.contains_key(&cut_id);
    let will_remove_prev_mesh = existing_join.as_ref().is_some_and(|p| {
        p.cut_element_id != cut_id && prev_cut_recomputed.is_none() && cat.csg_void_meshes.contains_key(&p.cut_element_id)
    });
    let net_mesh_delta: isize = isize::from(will_add_mesh) - isize::from(will_remove_prev_mesh);
    if net_mesh_delta > 0 && cat.csg_void_meshes.len() + (net_mesh_delta as usize) > MAX_CSG_MESHES_IN_CATALOG {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("catalog CSG mesh cap ({MAX_CSG_MESHES_IN_CATALOG}) reached; reset unused cuts first"),
        ));
    }

    let before_join = cat.geometry_joins.get(&pair_key).cloned();
    let before_a_mesh = cat.csg_void_meshes.get(&pair_key.0).cloned();
    let before_b_mesh = cat.csg_void_meshes.get(&pair_key.1).cloned();

    // If switching order, update the old cut element's mesh using its unified recompute (preserving any other cuts)
    if let Some(prev) = &before_join
        && prev.cut_element_id != cut_id
    {
        if let Some(m) = prev_cut_recomputed {
            cat.csg_void_meshes.insert(prev.cut_element_id, m);
        } else {
            cat.csg_void_meshes.remove(&prev.cut_element_id);
        }
    }

    let manifold = new_cut_mesh.manifold.clone();
    cat.csg_void_meshes.insert(cut_id, new_cut_mesh);

    let new_join = GeometryJoinRecord {
        pair_key,
        cutter_element_id: cutter_id,
        cut_element_id: cut_id,
        net_volume_m3: manifold.net_volume_m3,
        cut_volume_m3: single_cut_vol,
        watertight: manifold.watertight,
    };
    cat.geometry_joins.insert(pair_key, new_join.clone());

    let after_a_mesh = cat.csg_void_meshes.get(&pair_key.0).cloned();
    let after_b_mesh = cat.csg_void_meshes.get(&pair_key.1).cloned();
    let did_change = before_join.as_ref() != Some(&new_join) || before_a_mesh != after_a_mesh || before_b_mesh != after_b_mesh;
    if did_change {
        hist.push_undo(StudioCommand::GeometryJoinUpdated {
            pair_key,
            worksets: ws_set.into_iter().collect(),
            before_join,
            after_join: Some(new_join),
            before_a_mesh: before_a_mesh.map(Box::new),
            after_a_mesh: after_a_mesh.map(Box::new),
            before_b_mesh: before_b_mesh.map(Box::new),
            after_b_mesh: after_b_mesh.map(Box::new),
        });
    }
    let (undo_depth, redo_depth) = (hist.undo_stack.len(), hist.redo_stack.len());
    drop(cat);
    drop(hist);
    drop(w);

    if did_change {
        state.emit_studio_event(
            "geometry_joined",
            actor,
            Some(cut_id),
            Some(format!("{} cuts {} (cut={:.3} m3)", cutter_id, cut_id, manifold.void_cut_volume_m3)),
        );
    }

    Ok(GeometryJoinResponse {
        mode,
        cutter_element_id: cutter_id,
        cut_element_id: cut_id,
        did_change,
        manifold: Some(manifold),
        undo_depth,
        redo_depth,
    })
}

pub(crate) async fn wall_attach_top_base_inner(
    state: &StudioState,
    actor: &str,
    role: Role,
    req: WallAttachRequest,
) -> Result<WallAttachResponse, (StatusCode, String)> {
    if !role.can_edit() {
        return Err((StatusCode::FORBIDDEN, "editor or admin role required for wall attach top/base".to_string()));
    }
    if req.wall_id == 0 || req.target_element_id == 0 {
        return Err((StatusCode::BAD_REQUEST, "wall_id and target_element_id must be >= 1".to_string()));
    }
    if req.wall_id == req.target_element_id {
        return Err((StatusCode::BAD_REQUEST, "wall_id and target_element_id must be distinct".to_string()));
    }
    let attachment = req.attachment.trim().to_ascii_lowercase();
    if attachment != "top" && attachment != "base" {
        return Err((StatusCode::BAD_REQUEST, format!("attachment must be 'top' or 'base', got '{}'", req.attachment)));
    }
    let attach_key = (req.wall_id, attachment.clone());

    let (w_snap, t_snap, existing_att, plan) = {
        let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
        let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
        let native_yaws = build_native_yaw_map(&w);
        let w_snap = snapshot_element_geom(&w, &cat, &native_yaws, req.wall_id)?;
        if w_snap.category != CategoryId::Wall {
            return Err((StatusCode::BAD_REQUEST, format!("element {} is {:?}, expected Wall", req.wall_id, w_snap.category)));
        }
        let t_snap = snapshot_element_geom(&w, &cat, &native_yaws, req.target_element_id)?;
        if !matches!(t_snap.category, CategoryId::Roof | CategoryId::Floor) {
            return Err((
                StatusCode::BAD_REQUEST,
                format!("target element {} is {:?}, expected Roof or Floor", req.target_element_id, t_snap.category),
            ));
        }
        let existing_att = cat.wall_attachments.get(&attach_key).cloned();
        let plan = if req.detach {
            if existing_att.as_ref().is_some_and(|a| a.target_element_id == req.target_element_id) {
                let mut next_atts = cat.wall_attachments.clone();
                next_atts.remove(&attach_key);
                Some(build_recompute_plan(&w, &cat, &native_yaws, req.wall_id, &cat.geometry_joins, &next_atts)?)
            } else {
                None
            }
        } else {
            let mut next_atts = cat.wall_attachments.clone();
            next_atts.insert(
                attach_key.clone(),
                WallAttachmentRecord {
                    wall_id: req.wall_id,
                    target_element_id: req.target_element_id,
                    attachment: attachment.clone(),
                    target_slope_deg: t_snap.slope_deg,
                    net_volume_m3: 0.0,
                    cut_volume_m3: 0.0,
                    watertight: true,
                },
            );
            Some(build_recompute_plan(&w, &cat, &native_yaws, req.wall_id, &cat.geometry_joins, &next_atts)?)
        };
        (w_snap, t_snap, existing_att, plan)
    };

    if req.detach {
        let recomputed_mesh = if let Some(p) = plan.clone() {
            tokio::task::spawn_blocking(move || recompute_element_csg_mesh(p))
                .await
                .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("CSG detach worker panicked: {e}")))??
        } else {
            None
        };

        let w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
        let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
        let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
        let native_yaws = build_native_yaw_map(&w);
        let cur_w = snapshot_element_geom(&w, &cat, &native_yaws, req.wall_id)?;
        let cur_t = snapshot_element_geom(&w, &cat, &native_yaws, req.target_element_id)?;
        if !cur_w.matches(&w_snap) || !cur_t.matches(&t_snap) || cat.wall_attachments.get(&attach_key) != existing_att.as_ref() {
            return Err((StatusCode::CONFLICT, "wall or target attachment state changed concurrently during detach; retry".to_string()));
        }
        if let Some(p) = &plan {
            verify_recompute_plan_under_write_lock(&w, &cat, &native_yaws, p)?;
        }

        let mut ws_set: BTreeSet<&'static str> = BTreeSet::new();
        ws_set.insert(workset_for_category(cur_w.category));
        ws_set.insert(workset_for_category(cur_t.category));
        for ws in &ws_set {
            ensure_workset_not_locked_by_other(state, actor, ws)?;
        }

        let live_ids: BTreeSet<u32> = w.elements.iter().filter(|e| e.placed).map(|e| e.id).collect();
        cat.csg_void_meshes.retain(|id, _| live_ids.contains(id));

        let matches_target = existing_att.as_ref().is_some_and(|a| a.target_element_id == req.target_element_id);
        let before_att = if matches_target { cat.wall_attachments.get(&attach_key).cloned() } else { None };
        let before_mesh = cat.csg_void_meshes.get(&req.wall_id).cloned();
        let did_change = before_att.is_some();
        if did_change {
            if recomputed_mesh.is_some()
                && !cat.csg_void_meshes.contains_key(&req.wall_id)
                && cat.csg_void_meshes.len() >= MAX_CSG_MESHES_IN_CATALOG
            {
                return Err((
                    StatusCode::BAD_REQUEST,
                    format!("catalog CSG mesh cap ({MAX_CSG_MESHES_IN_CATALOG}) reached; reset unused cuts first"),
                ));
            }
            cat.wall_attachments.remove(&attach_key);
            if let Some(m) = recomputed_mesh {
                cat.csg_void_meshes.insert(req.wall_id, m);
            } else {
                cat.csg_void_meshes.remove(&req.wall_id);
            }
        }
        let after_mesh = cat.csg_void_meshes.get(&req.wall_id).cloned();
        if did_change {
            hist.push_undo(StudioCommand::WallAttachmentUpdated {
                attach_key,
                wall_id: req.wall_id,
                worksets: ws_set.into_iter().collect(),
                before_att,
                after_att: None,
                before_mesh: before_mesh.map(Box::new),
                after_mesh: after_mesh.map(Box::new),
            });
        }
        let (undo_depth, redo_depth) = (hist.undo_stack.len(), hist.redo_stack.len());
        drop(cat);
        drop(hist);
        drop(w);
        if did_change {
            state.emit_studio_event("wall_detached", actor, Some(req.wall_id), Some(format!("detached wall {} {attachment}", req.wall_id)));
        }
        return Ok(WallAttachResponse {
            wall_id: req.wall_id,
            target_element_id: req.target_element_id,
            attachment,
            detached: true,
            did_change,
            manifold: None,
            undo_depth,
            redo_depth,
        });
    }

    let is_top = attachment == "top";
    let attach_plan = plan.ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "missing attach recompute plan".to_string()))?;
    let attach_plan_worker = attach_plan.clone();
    let w_min = w_snap.bbox_min_m;
    let w_max = w_snap.bbox_max_m;
    let w_yaw = w_snap.yaw_rad;
    let t_local_min = t_snap.local_min_m;
    let t_local_max = t_snap.local_max_m;
    let t_yaw = t_snap.yaw_rad;
    let t_slope_deg = t_snap.slope_deg;
    let wall_id_copy = req.wall_id;
    let target_id_copy = req.target_element_id;
    let att_label = attachment.clone();

    let (new_mesh, single_cut_vol) = tokio::task::spawn_blocking(move || {
        // Verify this attachment plane actually intersects the wall
        let solid_polys = box_polygons(w_min, w_max, w_yaw);
        let clip_polys = sloped_halfspace_box_polygons(t_local_min, t_local_max, t_yaw, t_slope_deg, is_top)?;
        let (single_tris, single_manifold) = run_csg_subtraction_pipeline(solid_polys, vec![clip_polys])?;
        if single_manifold.void_cut_volume_m3 <= 1e-6 {
            return Err((
                StatusCode::UNPROCESSABLE_ENTITY,
                format!("wall {} {} does not intersect target {} plane", wall_id_copy, att_label, target_id_copy),
            ));
        }

        let combined_mesh = if attach_plan_worker.cutter_poly_sets.len() == 1 && attach_plan_worker.user_void_poly_sets.is_empty() {
            StudioCsgVoidMeshRecord {
                element_id: wall_id_copy,
                void_count: 1,
                source_bbox_min_m: w_min,
                source_bbox_max_m: w_max,
                source_yaw_rad: w_yaw,
                triangles_m: single_tris,
                manifold: single_manifold.clone(),
                user_void_poly_sets: Vec::new(),
            }
        } else {
            recompute_element_csg_mesh(attach_plan_worker)?
                .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "expected non-empty CSG mesh for attached wall".to_string()))?
        };
        Ok((combined_mesh, single_manifold.void_cut_volume_m3))
    })
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("CSG attach worker panicked: {e}")))??;

    // Commit atomically under canonical write locks with full TOCTOU re-validation
    let w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let native_yaws = build_native_yaw_map(&w);
    let cur_w = snapshot_element_geom(&w, &cat, &native_yaws, req.wall_id)?;
    let cur_t = snapshot_element_geom(&w, &cat, &native_yaws, req.target_element_id)?;
    if !cur_w.matches(&w_snap) || !cur_t.matches(&t_snap) || cat.wall_attachments.get(&attach_key) != existing_att.as_ref() {
        return Err((StatusCode::CONFLICT, "wall or target geometry changed concurrently during wall attach; retry".to_string()));
    }
    verify_recompute_plan_under_write_lock(&w, &cat, &native_yaws, &attach_plan)?;

    let mut ws_set: BTreeSet<&'static str> = BTreeSet::new();
    ws_set.insert(workset_for_category(cur_w.category));
    ws_set.insert(workset_for_category(cur_t.category));
    for ws in &ws_set {
        ensure_workset_not_locked_by_other(state, actor, ws)?;
    }

    let live_ids: BTreeSet<u32> = w.elements.iter().filter(|e| e.placed).map(|e| e.id).collect();
    cat.wall_attachments.retain(|(wid, _), r| live_ids.contains(wid) && live_ids.contains(&r.target_element_id));
    cat.csg_void_meshes.retain(|id, _| live_ids.contains(id));
    if !cat.wall_attachments.contains_key(&attach_key) && cat.wall_attachments.len() >= MAX_WALL_ATTACHMENTS {
        return Err((StatusCode::BAD_REQUEST, format!("wall attachment limit ({MAX_WALL_ATTACHMENTS}) reached")));
    }
    if !cat.csg_void_meshes.contains_key(&req.wall_id) && cat.csg_void_meshes.len() >= MAX_CSG_MESHES_IN_CATALOG {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("catalog CSG mesh cap ({MAX_CSG_MESHES_IN_CATALOG}) reached; reset unused cuts first"),
        ));
    }

    let before_att = cat.wall_attachments.get(&attach_key).cloned();
    let before_mesh = cat.csg_void_meshes.get(&req.wall_id).cloned();

    let manifold = new_mesh.manifold.clone();
    cat.csg_void_meshes.insert(req.wall_id, new_mesh.clone());

    let new_att = WallAttachmentRecord {
        wall_id: req.wall_id,
        target_element_id: req.target_element_id,
        attachment: attachment.clone(),
        target_slope_deg: cur_t.slope_deg,
        net_volume_m3: manifold.net_volume_m3,
        cut_volume_m3: single_cut_vol,
        watertight: manifold.watertight,
    };
    cat.wall_attachments.insert(attach_key.clone(), new_att.clone());

    let did_change = before_att.as_ref() != Some(&new_att) || before_mesh.as_ref() != Some(&new_mesh);
    if did_change {
        hist.push_undo(StudioCommand::WallAttachmentUpdated {
            attach_key,
            wall_id: req.wall_id,
            worksets: ws_set.into_iter().collect(),
            before_att,
            after_att: Some(new_att),
            before_mesh: before_mesh.map(Box::new),
            after_mesh: Some(Box::new(new_mesh)),
        });
    }
    let (undo_depth, redo_depth) = (hist.undo_stack.len(), hist.redo_stack.len());
    drop(cat);
    drop(hist);
    drop(w);

    if did_change {
        state.emit_studio_event(
            "wall_attached",
            actor,
            Some(req.wall_id),
            Some(format!("attached wall {} {attachment} to #{} (slope={:.1} deg)", req.wall_id, req.target_element_id, cur_t.slope_deg)),
        );
    }

    Ok(WallAttachResponse {
        wall_id: req.wall_id,
        target_element_id: req.target_element_id,
        attachment,
        detached: false,
        did_change,
        manifold: Some(manifold),
        undo_depth,
        redo_depth,
    })
}

pub(crate) fn geometry_joins_list_inner(state: &StudioState) -> Result<GeometryJoinsListResponse, (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let live_ids: BTreeSet<u32> = w.elements.iter().filter(|e| e.placed).map(|e| e.id).collect();
    let joins: Vec<GeometryJoinRecord> = cat
        .geometry_joins
        .values()
        .filter(|j| live_ids.contains(&j.cutter_element_id) && live_ids.contains(&j.cut_element_id))
        .cloned()
        .collect();
    let attachments: Vec<WallAttachmentRecord> = cat
        .wall_attachments
        .values()
        .filter(|a| live_ids.contains(&a.wall_id) && live_ids.contains(&a.target_element_id))
        .cloned()
        .collect();
    Ok(GeometryJoinsListResponse { join_count: joins.len(), attachment_count: attachments.len(), joins, attachments })
}

pub(crate) async fn post_geometry_join(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<GeometryJoinRequest>,
) -> Result<Json<GeometryJoinResponse>, (StatusCode, String)> {
    let (principal, member_role) = require_studio_role_with_member_role(&state, &headers, Role::Editor)?;
    Ok(Json(geometry_join_inner(&state, &principal.user, member_role, req).await?))
}

pub(crate) async fn post_wall_attach(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<WallAttachRequest>,
) -> Result<Json<WallAttachResponse>, (StatusCode, String)> {
    let (principal, member_role) = require_studio_role_with_member_role(&state, &headers, Role::Editor)?;
    Ok(Json(wall_attach_top_base_inner(&state, &principal.user, member_role, req).await?))
}

pub(crate) async fn get_geometry_joins(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<GeometryJoinsListResponse>, (StatusCode, String)> {
    let _principal = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(geometry_joins_list_inner(&state)?))
}

pub(crate) async fn mcp_geometry_join(
    state: &StudioState,
    actor: &str,
    role: Role,
    args: Value,
) -> Result<(Value, String, Option<u32>), (StatusCode, String)> {
    let req: GeometryJoinRequest =
        serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid join arguments: {e}")))?;
    let resp = geometry_join_inner(state, actor, role, req).await?;
    let summary = if let Some(m) = &resp.manifold {
        format!(
            "Geometry {} (#{} cuts #{}): {} tris, watertight={}, net={:.3} m3, cut={:.3} m3",
            resp.mode, resp.cutter_element_id, resp.cut_element_id, m.triangle_count, m.watertight, m.net_volume_m3, m.void_cut_volume_m3
        )
    } else {
        format!("Geometry {} (#{} / #{}): did_change={}", resp.mode, resp.cutter_element_id, resp.cut_element_id, resp.did_change)
    };
    let val = serde_json::to_value(&resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok((val, summary, Some(resp.cut_element_id)))
}

pub(crate) async fn mcp_wall_attach_top_base(
    state: &StudioState,
    actor: &str,
    role: Role,
    args: Value,
) -> Result<(Value, String, Option<u32>), (StatusCode, String)> {
    let req: WallAttachRequest =
        serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid attach arguments: {e}")))?;
    let resp = wall_attach_top_base_inner(state, actor, role, req).await?;
    let summary = if let Some(m) = &resp.manifold {
        format!(
            "Wall #{} attached {} to #{}: {} tris, watertight={}, net={:.3} m3",
            resp.wall_id, resp.attachment, resp.target_element_id, m.triangle_count, m.watertight, m.net_volume_m3
        )
    } else {
        format!("Wall #{} detached {} from #{}: did_change={}", resp.wall_id, resp.attachment, resp.target_element_id, resp.did_change)
    };
    let val = serde_json::to_value(&resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok((val, summary, Some(resp.wall_id)))
}

pub(crate) async fn mcp_geometry_joins_list(
    state: &StudioState,
    args: Value,
) -> Result<(Value, String, Option<u32>), (StatusCode, String)> {
    if let Some(obj) = args.as_object()
        && !obj.is_empty()
    {
        return Err((StatusCode::BAD_REQUEST, "revcraft_geometry_joins_list takes no arguments".to_string()));
    }
    let resp = geometry_joins_list_inner(state)?;
    let summary = format!("{} active geometry join(s), {} wall top/base attachment(s).", resp.join_count, resp.attachment_count);
    let val = serde_json::to_value(&resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok((val, summary, None))
}
