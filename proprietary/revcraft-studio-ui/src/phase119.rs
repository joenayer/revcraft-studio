//! Phase 119: Interactive 3D Viewport Direct Manipulation
//! - Exact 3D Ray-OBB slab pick & Revit-style Window/Crossing Marquee multi-select (`POST /api/studio/viewport/raycast`)
//! - Atomic Multi-Select Gizmo Translate & Yaw-Ring Rotate with Endpoint/Midpoint/Grid-Intersection Snapping (`POST /api/studio/viewport/batch-transform`)
//! - Interactive 6-Face 3D Section-Box Clipping Plane Drag (`POST /api/studio/viewport/section-box/drag`)

use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode},
};
use revcraft_cloud_workshare::Role;
use revcraft_rvt_writer::{CategoryId, ElementSpec, FeetBox};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;
use std::sync::OnceLock;
use tokio::sync::Semaphore;

use crate::{
    ElementYawChange, MAX_COORD_M, StudioCommand, StudioElementMetadata, StudioSectionBox, StudioState, default_mark_for_element,
    ensure_workset_not_locked_by_other, ft_to_m, is_3d_model_category, m_to_ft, normalize_yaw_rad, require_studio_role,
    resolve_element_yaw_rad, validate_coord, workset_for_category,
};

pub(crate) const MAX_BATCH_TRANSFORM_IDS: usize = 512;
pub(crate) const MAX_RAYCAST_HITS: usize = 64;
pub(crate) const MIN_SECTION_SPAN_M: f64 = 0.20;
const MAX_CONCURRENT_VIEWPORT_JOBS: usize = 8;

fn viewport_job_semaphore() -> &'static Semaphore {
    static SEM: OnceLock<Semaphore> = OnceLock::new();
    SEM.get_or_init(|| Semaphore::new(MAX_CONCURRENT_VIEWPORT_JOBS))
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ViewportRaycastRequest {
    #[serde(default = "default_raycast_mode")]
    pub mode: String,
    #[serde(default)]
    pub origin_m: Option<[f64; 3]>,
    #[serde(default)]
    pub direction: Option<[f64; 3]>,
    #[serde(default = "default_max_distance_m")]
    pub max_distance_m: f64,
    #[serde(default)]
    pub marquee_min_m: Option<[f64; 3]>,
    #[serde(default)]
    pub marquee_max_m: Option<[f64; 3]>,
    #[serde(default = "default_marquee_rule")]
    pub marquee_rule: String,
    #[serde(default = "default_true")]
    pub respect_section_box: bool,
    #[serde(default)]
    pub category_filter: Option<String>,
    #[serde(default = "default_max_hits")]
    pub max_hits: usize,
}

fn default_raycast_mode() -> String {
    "ray".to_string()
}

fn default_max_distance_m() -> f64 {
    5_000.0
}

fn default_marquee_rule() -> String {
    "crossing".to_string()
}

fn default_max_hits() -> usize {
    16
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ViewportRaycastHit {
    pub element_id: u32,
    pub category: String,
    pub name: String,
    pub distance_m: f64,
    pub hit_point_m: [f64; 3],
    pub face_normal: [f64; 3],
    pub yaw_rad: f64,
    pub bbox_min_m: [f64; 3],
    pub bbox_max_m: [f64; 3],
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ViewportRaycastResponse {
    pub mode: String,
    pub marquee_rule: Option<String>,
    pub respect_section_box: bool,
    pub evaluated_elements: usize,
    pub hit_count: usize,
    pub hits: Vec<ViewportRaycastHit>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ViewportSnapConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_snap_mode")]
    pub mode: String,
    #[serde(default = "default_grid_step_m")]
    pub grid_step_m: f64,
    #[serde(default = "default_snap_tol_m")]
    pub snap_tol_m: f64,
    #[serde(default = "default_angle_step_deg")]
    pub angle_step_deg: f64,
}

fn default_snap_mode() -> String {
    "all".to_string()
}

fn default_grid_step_m() -> f64 {
    0.25
}

fn default_snap_tol_m() -> f64 {
    0.18
}

fn default_angle_step_deg() -> f64 {
    15.0
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ViewportSnapHit {
    pub kind: String,
    pub point_m: [f64; 3],
    pub target_element_id: Option<u32>,
    pub label: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ViewportBatchTransformRequest {
    pub element_ids: Vec<u32>,
    #[serde(default)]
    pub delta_m: [f64; 3],
    #[serde(default)]
    pub delta_yaw_deg: f64,
    #[serde(default)]
    pub pivot_m: Option<[f64; 2]>,
    #[serde(default)]
    pub snap: Option<ViewportSnapConfig>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ViewportBatchTransformResponse {
    pub transformed_count: usize,
    pub element_ids: Vec<u32>,
    pub pivot_m: [f64; 2],
    pub applied_delta_m: [f64; 3],
    pub applied_delta_yaw_deg: f64,
    pub snap_hit: Option<ViewportSnapHit>,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ViewportSectionBoxDragRequest {
    pub face: String,
    #[serde(default)]
    pub delta_m: Option<f64>,
    #[serde(default)]
    pub target_m: Option<f64>,
    #[serde(default)]
    pub snap_step_m: Option<f64>,
    #[serde(default = "default_true")]
    pub auto_enable: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ViewportSectionBoxDragResponse {
    pub face: String,
    pub applied_value_m: f64,
    pub section_box: StudioSectionBox,
    pub clipped_element_count: usize,
    pub total_element_count: usize,
    pub visible_element_ids: Vec<u32>,
}

#[derive(Debug, Clone)]
struct SnapshottedElem {
    id: u32,
    category: CategoryId,
    name: String,
    min_m: [f64; 3],
    max_m: [f64; 3],
    yaw_rad: f64,
}

fn obb_corners_world(min_m: [f64; 3], max_m: [f64; 3], yaw_rad: f64) -> [[f64; 3]; 8] {
    let cx = 0.5 * (min_m[0] + max_m[0]);
    let cy = 0.5 * (min_m[1] + max_m[1]);
    let (s, c) = yaw_rad.sin_cos();
    let xs = [min_m[0], max_m[0]];
    let ys = [min_m[1], max_m[1]];
    let zs = [min_m[2], max_m[2]];
    let mut out = [[0.0_f64; 3]; 8];
    let mut k = 0;
    for &x in &xs {
        for &y in &ys {
            let rx = x - cx;
            let ry = y - cy;
            let wx = cx + rx * c - ry * s;
            let wy = cy + rx * s + ry * c;
            for &z in &zs {
                out[k] = [wx, wy, z];
                k += 1;
            }
        }
    }
    out
}

/// Exact 3D Ray-OBB slab intersection returning the full hit interval
/// `(t_enter, t_exit, world_enter_normal)` in `[0.0, max_distance]`.
fn ray_intersect_obb_interval(
    origin: [f64; 3],
    dir: [f64; 3],
    min_m: [f64; 3],
    max_m: [f64; 3],
    yaw_rad: f64,
    max_distance: f64,
) -> Option<(f64, f64, [f64; 3])> {
    let cx = 0.5 * (min_m[0] + max_m[0]);
    let cy = 0.5 * (min_m[1] + max_m[1]);
    let cz = 0.5 * (min_m[2] + max_m[2]);
    let half = [0.5 * (max_m[0] - min_m[0]), 0.5 * (max_m[1] - min_m[1]), 0.5 * (max_m[2] - min_m[2])];
    if half.iter().any(|h| !h.is_finite() || *h <= 0.0) {
        return None;
    }

    // Rotate ray origin & direction by -yaw around (cx, cy) into local OBB coordinates.
    let (s, c) = yaw_rad.sin_cos();
    let ox = origin[0] - cx;
    let oy = origin[1] - cy;
    let lo = [ox * c + oy * s, -ox * s + oy * c, origin[2] - cz];
    let ld = [dir[0] * c + dir[1] * s, -dir[0] * s + dir[1] * c, dir[2]];

    let mut t_min = 0.0_f64;
    let mut t_max = max_distance;
    let mut hit_axis: Option<(usize, f64)> = None;

    for i in 0..3 {
        let eps = 1e-12;
        if ld[i].abs() < eps {
            if lo[i] < -half[i] || lo[i] > half[i] {
                return None;
            }
        } else {
            let inv = 1.0 / ld[i];
            let mut t1 = (-half[i] - lo[i]) * inv;
            let mut t2 = (half[i] - lo[i]) * inv;
            let mut sign = -1.0_f64;
            if t1 > t2 {
                std::mem::swap(&mut t1, &mut t2);
                sign = 1.0;
            }
            if t1 > t_min {
                t_min = t1;
                hit_axis = Some((i, sign));
            }
            if t2 < t_max {
                t_max = t2;
            }
            if t_min > t_max {
                return None;
            }
        }
    }

    if t_min < 0.0 || t_min > max_distance {
        return None;
    }

    let local_normal = match hit_axis {
        Some((0, sign)) => [sign, 0.0, 0.0],
        Some((1, sign)) => [0.0, sign, 0.0],
        Some((2, sign)) => [0.0, 0.0, sign],
        _ => {
            // Ray originated inside the OBB: use nearest slab face normal
            let mut best_i = 0usize;
            let mut best_gap = f64::INFINITY;
            let mut best_sign = 1.0_f64;
            for i in 0..3 {
                let d_neg = (lo[i] + half[i]).abs();
                if d_neg < best_gap {
                    best_gap = d_neg;
                    best_i = i;
                    best_sign = -1.0;
                }
                let d_pos = (half[i] - lo[i]).abs();
                if d_pos < best_gap {
                    best_gap = d_pos;
                    best_i = i;
                    best_sign = 1.0;
                }
            }
            let mut n = [0.0_f64; 3];
            n[best_i] = best_sign;
            n
        }
    };
    let world_normal = [local_normal[0] * c - local_normal[1] * s, local_normal[0] * s + local_normal[1] * c, local_normal[2]];
    let n_len = (world_normal[0] * world_normal[0] + world_normal[1] * world_normal[1] + world_normal[2] * world_normal[2]).sqrt();
    let norm = if n_len > 1e-12 { [world_normal[0] / n_len, world_normal[1] / n_len, world_normal[2] / n_len] } else { [0.0, 0.0, 1.0] };
    Some((t_min, t_max, norm))
}

/// Exact 3D Ray-OBB slab intersection in the element's local XY-rotated frame.
/// Returns `Some((t_hit, world_hit_point, world_face_normal))`.
#[cfg(test)]
pub(crate) fn ray_intersect_obb(
    origin: [f64; 3],
    dir: [f64; 3],
    min_m: [f64; 3],
    max_m: [f64; 3],
    yaw_rad: f64,
    max_distance: f64,
) -> Option<(f64, [f64; 3], [f64; 3])> {
    let (t_min, _t_max, norm) = ray_intersect_obb_interval(origin, dir, min_m, max_m, yaw_rad, max_distance)?;
    let hit_point = [origin[0] + dir[0] * t_min, origin[1] + dir[1] * t_min, origin[2] + dir[2] * t_min];
    Some((t_min, hit_point, norm))
}

/// Exact 2D XY Separating Axis Theorem (SAT) + Z-interval overlap test between
/// a yaw-rotated OBB and an axis-aligned 3D box `[box_min, box_max]`.
fn obb_intersects_aabb(min_m: [f64; 3], max_m: [f64; 3], yaw_rad: f64, box_min: [f64; 3], box_max: [f64; 3]) -> bool {
    if max_m[2] < box_min[2] || min_m[2] > box_max[2] {
        return false;
    }
    let corners = obb_corners_world(min_m, max_m, yaw_rad);
    // 4 unique XY corners (z-pairs share XY)
    let obb_xy =
        [[corners[0][0], corners[0][1]], [corners[2][0], corners[2][1]], [corners[4][0], corners[4][1]], [corners[6][0], corners[6][1]]];
    let box_xy = [[box_min[0], box_min[1]], [box_max[0], box_min[1]], [box_max[0], box_max[1]], [box_min[0], box_max[1]]];
    let (s, c) = yaw_rad.sin_cos();
    let axes = [[1.0, 0.0], [0.0, 1.0], [c, s], [-s, c]];
    for ax in axes {
        let mut o_min = f64::INFINITY;
        let mut o_max = f64::NEG_INFINITY;
        for p in obb_xy {
            let proj = p[0] * ax[0] + p[1] * ax[1];
            o_min = o_min.min(proj);
            o_max = o_max.max(proj);
        }
        let mut b_min = f64::INFINITY;
        let mut b_max = f64::NEG_INFINITY;
        for p in box_xy {
            let proj = p[0] * ax[0] + p[1] * ax[1];
            b_min = b_min.min(proj);
            b_max = b_max.max(proj);
        }
        if o_max < b_min || b_max < o_min {
            return false;
        }
    }
    true
}

fn marquee_matches_obb(min_m: [f64; 3], max_m: [f64; 3], yaw_rad: f64, box_min: [f64; 3], box_max: [f64; 3], window_rule: bool) -> bool {
    if window_rule {
        let corners = obb_corners_world(min_m, max_m, yaw_rad);
        corners.iter().all(|p| {
            p[0] >= box_min[0] && p[0] <= box_max[0] && p[1] >= box_min[1] && p[1] <= box_max[1] && p[2] >= box_min[2] && p[2] <= box_max[2]
        })
    } else {
        obb_intersects_aabb(min_m, max_m, yaw_rad, box_min, box_max)
    }
}

pub(crate) async fn viewport_raycast_inner(
    state: &StudioState,
    req: ViewportRaycastRequest,
) -> Result<ViewportRaycastResponse, (StatusCode, String)> {
    let mode = req.mode.trim().to_ascii_lowercase();
    if mode != "ray" && mode != "marquee" {
        return Err((StatusCode::BAD_REQUEST, format!("unsupported raycast mode '{}' (expected ray|marquee)", req.mode)));
    }
    if req.max_hits == 0 || req.max_hits > MAX_RAYCAST_HITS {
        return Err((StatusCode::BAD_REQUEST, format!("max_hits must be in 1..={MAX_RAYCAST_HITS}")));
    }

    let (ray_origin, ray_dir, max_dist) = if mode == "ray" {
        let o = req.origin_m.ok_or_else(|| (StatusCode::BAD_REQUEST, "origin_m is required for mode=ray".to_string()))?;
        let d = req.direction.ok_or_else(|| (StatusCode::BAD_REQUEST, "direction is required for mode=ray".to_string()))?;
        for i in 0..3 {
            validate_coord("origin_m", o[i])?;
            if !d[i].is_finite() {
                return Err((StatusCode::BAD_REQUEST, "direction must be finite".to_string()));
            }
        }
        let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
        if !len.is_finite() || len < 1e-9 {
            return Err((StatusCode::BAD_REQUEST, "direction must be a non-zero vector".to_string()));
        }
        if !req.max_distance_m.is_finite() || !(0.1..=50_000.0).contains(&req.max_distance_m) {
            return Err((StatusCode::BAD_REQUEST, "max_distance_m must be in 0.1..=50000.0".to_string()));
        }
        (o, [d[0] / len, d[1] / len, d[2] / len], req.max_distance_m)
    } else {
        ([0.0; 3], [0.0, 0.0, 1.0], 1.0)
    };

    let (marquee_min, marquee_max, marquee_rule) = if mode == "marquee" {
        let bmin = req.marquee_min_m.ok_or_else(|| (StatusCode::BAD_REQUEST, "marquee_min_m is required for mode=marquee".to_string()))?;
        let bmax = req.marquee_max_m.ok_or_else(|| (StatusCode::BAD_REQUEST, "marquee_max_m is required for mode=marquee".to_string()))?;
        let rule = req.marquee_rule.trim().to_ascii_lowercase();
        if rule != "window" && rule != "crossing" {
            return Err((StatusCode::BAD_REQUEST, format!("unsupported marquee_rule '{}' (expected window|crossing)", req.marquee_rule)));
        }
        for i in 0..3 {
            validate_coord("marquee_min_m", bmin[i])?;
            validate_coord("marquee_max_m", bmax[i])?;
            if bmin[i] > bmax[i] {
                return Err((StatusCode::BAD_REQUEST, "marquee_min_m must be <= marquee_max_m on all axes".to_string()));
            }
        }
        (bmin, bmax, Some(rule))
    } else {
        ([0.0; 3], [0.0; 3], None)
    };

    let cat_filter = req.category_filter.as_deref().map(|s| s.trim().to_ascii_lowercase()).filter(|s| !s.is_empty());

    // Brief read-only snapshot; drop all locks before geometry work.
    let (snapshot, section_box) = {
        let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
        let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
        let sb =
            state.section_box.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "section box lock poisoned".to_string()))?.clone();
        let elems: Vec<SnapshottedElem> = w
            .elements
            .iter()
            .filter(|e| e.placed && is_3d_model_category(e.category))
            .map(|e| {
                let (mark, _, type_name, _, _) = crate::resolve_element_display_meta(&cat, e);
                let label = if !mark.is_empty() {
                    mark
                } else if !type_name.is_empty() {
                    type_name
                } else {
                    format!("{:?} #{}", e.category, e.id)
                };
                SnapshottedElem {
                    id: e.id,
                    category: e.category,
                    name: label,
                    min_m: [ft_to_m(e.bbox.min[0]), ft_to_m(e.bbox.min[1]), ft_to_m(e.bbox.min[2])],
                    max_m: [ft_to_m(e.bbox.max[0]), ft_to_m(e.bbox.max[1]), ft_to_m(e.bbox.max[2])],
                    yaw_rad: resolve_element_yaw_rad(&w, &cat, e.id),
                }
            })
            .collect();
        (elems, sb)
    };

    let _permit = viewport_job_semaphore()
        .acquire()
        .await
        .map_err(|_| (StatusCode::SERVICE_UNAVAILABLE, "viewport raycast concurrency pool closed".to_string()))?;

    let respect_sb = req.respect_section_box;
    let max_hits = req.max_hits;

    tokio::task::spawn_blocking(move || {
        let mut evaluated = 0usize;
        let mut hits: Vec<ViewportRaycastHit> = Vec::new();
        let marquee_center =
            [0.5 * (marquee_min[0] + marquee_max[0]), 0.5 * (marquee_min[1] + marquee_max[1]), 0.5 * (marquee_min[2] + marquee_max[2])];

        // Precompute ray interval against section box when clipping is active.
        let sb_ray_interval = if mode == "ray" && respect_sb && section_box.enabled {
            ray_intersect_obb_interval(ray_origin, ray_dir, section_box.min_m, section_box.max_m, 0.0, max_dist)
        } else {
            None
        };
        if mode == "ray" && respect_sb && section_box.enabled && sb_ray_interval.is_none() {
            return ViewportRaycastResponse {
                mode,
                marquee_rule,
                respect_section_box: respect_sb,
                evaluated_elements: 0,
                hit_count: 0,
                hits,
            };
        }

        for el in &snapshot {
            let cat_str = format!("{:?}", el.category);
            if let Some(ref cf) = cat_filter
                && cat_str.to_ascii_lowercase() != *cf
            {
                continue;
            }
            if respect_sb
                && section_box.enabled
                && !obb_intersects_aabb(el.min_m, el.max_m, el.yaw_rad, section_box.min_m, section_box.max_m)
            {
                continue;
            }
            evaluated += 1;

            if mode == "ray" {
                if let Some((obb_enter, obb_exit, obb_normal)) =
                    ray_intersect_obb_interval(ray_origin, ray_dir, el.min_m, el.max_m, el.yaw_rad, max_dist)
                {
                    let (dist, normal) = if let Some((sb_enter, sb_exit, sb_normal)) = sb_ray_interval {
                        let t_enter = obb_enter.max(sb_enter);
                        let t_exit = obb_exit.min(sb_exit);
                        if t_enter > t_exit || t_enter < 0.0 || t_enter > max_dist {
                            continue;
                        }
                        if sb_enter > obb_enter { (t_enter, sb_normal) } else { (t_enter, obb_normal) }
                    } else {
                        (obb_enter, obb_normal)
                    };
                    let hit_pt = [ray_origin[0] + ray_dir[0] * dist, ray_origin[1] + ray_dir[1] * dist, ray_origin[2] + ray_dir[2] * dist];
                    hits.push(ViewportRaycastHit {
                        element_id: el.id,
                        category: cat_str,
                        name: el.name.clone(),
                        distance_m: (dist * 10_000.0).round() / 10_000.0,
                        hit_point_m: hit_pt,
                        face_normal: normal,
                        yaw_rad: el.yaw_rad,
                        bbox_min_m: el.min_m,
                        bbox_max_m: el.max_m,
                    });
                }
            } else {
                let is_window = marquee_rule.as_deref() == Some("window");
                if marquee_matches_obb(el.min_m, el.max_m, el.yaw_rad, marquee_min, marquee_max, is_window) {
                    let center = [0.5 * (el.min_m[0] + el.max_m[0]), 0.5 * (el.min_m[1] + el.max_m[1]), 0.5 * (el.min_m[2] + el.max_m[2])];
                    let dx = center[0] - marquee_center[0];
                    let dy = center[1] - marquee_center[1];
                    let dz = center[2] - marquee_center[2];
                    let dist = (dx * dx + dy * dy + dz * dz).sqrt();
                    hits.push(ViewportRaycastHit {
                        element_id: el.id,
                        category: cat_str,
                        name: el.name.clone(),
                        distance_m: (dist * 10_000.0).round() / 10_000.0,
                        hit_point_m: center,
                        face_normal: [0.0, 0.0, 1.0],
                        yaw_rad: el.yaw_rad,
                        bbox_min_m: el.min_m,
                        bbox_max_m: el.max_m,
                    });
                }
            }
        }

        hits.sort_by(|a, b| a.distance_m.total_cmp(&b.distance_m).then_with(|| a.element_id.cmp(&b.element_id)));
        hits.truncate(max_hits);

        ViewportRaycastResponse {
            mode,
            marquee_rule,
            respect_section_box: respect_sb,
            evaluated_elements: evaluated,
            hit_count: hits.len(),
            hits,
        }
    })
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("viewport raycast task failed: {e}")))
}

fn compute_snap_adjustment(
    anchor_after: [f64; 3],
    raw_delta: [f64; 3],
    selected_ids: &BTreeSet<u32>,
    others: &[SnapshottedElem],
    grid_intersections: &[(String, [f64; 2])],
    cfg: &ViewportSnapConfig,
) -> ([f64; 3], Option<ViewportSnapHit>) {
    if !cfg.enabled {
        return ([0.0, 0.0, 0.0], None);
    }
    let mode = cfg.mode.trim().to_ascii_lowercase();
    let tol = cfg.snap_tol_m;
    let snap_z = raw_delta[2].abs() > 1e-9;
    let mut best_dist = tol;
    let mut best_delta = [0.0_f64; 3];
    let mut best_hit: Option<ViewportSnapHit> = None;

    let try_endpoint = mode == "all" || mode == "endpoint";
    let try_midpoint = mode == "all" || mode == "midpoint";
    let try_grid_ix = mode == "all" || mode == "grid_intersection";

    if try_endpoint || try_midpoint {
        for o in others {
            if selected_ids.contains(&o.id) {
                continue;
            }
            if try_endpoint {
                let corners = obb_corners_world(o.min_m, o.max_m, o.yaw_rad);
                for pt in corners {
                    let dx = pt[0] - anchor_after[0];
                    let dy = pt[1] - anchor_after[1];
                    let dz = if snap_z { pt[2] - anchor_after[2] } else { 0.0 };
                    let dist = (dx * dx + dy * dy + dz * dz).sqrt();
                    if dist < best_dist {
                        best_dist = dist;
                        best_delta = [dx, dy, dz];
                        best_hit = Some(ViewportSnapHit {
                            kind: "endpoint".to_string(),
                            point_m: [pt[0], pt[1], if snap_z { pt[2] } else { anchor_after[2] }],
                            target_element_id: Some(o.id),
                            label: format!("Endpoint #{}", o.id),
                        });
                    }
                }
            }
            if try_midpoint {
                let mid = [0.5 * (o.min_m[0] + o.max_m[0]), 0.5 * (o.min_m[1] + o.max_m[1]), 0.5 * (o.min_m[2] + o.max_m[2])];
                let dx = mid[0] - anchor_after[0];
                let dy = mid[1] - anchor_after[1];
                let dz = if snap_z { mid[2] - anchor_after[2] } else { 0.0 };
                let dist = (dx * dx + dy * dy + dz * dz).sqrt();
                if dist < best_dist {
                    best_dist = dist;
                    best_delta = [dx, dy, dz];
                    best_hit = Some(ViewportSnapHit {
                        kind: "midpoint".to_string(),
                        point_m: [mid[0], mid[1], if snap_z { mid[2] } else { anchor_after[2] }],
                        target_element_id: Some(o.id),
                        label: format!("Midpoint #{}", o.id),
                    });
                }
            }
        }
    }

    if try_grid_ix {
        for (glabel, gpt) in grid_intersections {
            let dx = gpt[0] - anchor_after[0];
            let dy = gpt[1] - anchor_after[1];
            let dist = (dx * dx + dy * dy).sqrt();
            if dist < best_dist {
                best_dist = dist;
                best_delta = [dx, dy, 0.0];
                best_hit = Some(ViewportSnapHit {
                    kind: "grid_intersection".to_string(),
                    point_m: [gpt[0], gpt[1], anchor_after[2]],
                    target_element_id: None,
                    label: format!("Grid {glabel}"),
                });
            }
        }
    }

    if best_hit.is_some() {
        return (best_delta, best_hit);
    }

    if mode == "all" || mode == "grid" {
        let step = cfg.grid_step_m;
        let sx = if raw_delta[0].abs() > 1e-9 { (anchor_after[0] / step).round() * step } else { anchor_after[0] };
        let sy = if raw_delta[1].abs() > 1e-9 { (anchor_after[1] / step).round() * step } else { anchor_after[1] };
        let sz = if snap_z { (anchor_after[2] / step).round() * step } else { anchor_after[2] };
        let adj = [sx - anchor_after[0], sy - anchor_after[1], sz - anchor_after[2]];
        return (
            adj,
            Some(ViewportSnapHit {
                kind: "grid".to_string(),
                point_m: [sx, sy, sz],
                target_element_id: None,
                label: format!("Grid {step:.2}m"),
            }),
        );
    }

    ([0.0, 0.0, 0.0], None)
}

pub(crate) fn viewport_batch_transform_inner(
    state: &StudioState,
    actor: &str,
    req: ViewportBatchTransformRequest,
) -> Result<ViewportBatchTransformResponse, (StatusCode, String)> {
    if req.element_ids.is_empty() {
        return Err((StatusCode::BAD_REQUEST, "element_ids must contain at least 1 element".to_string()));
    }
    if req.element_ids.len() > MAX_BATCH_TRANSFORM_IDS {
        return Err((StatusCode::BAD_REQUEST, format!("element_ids exceeds maximum of {MAX_BATCH_TRANSFORM_IDS}")));
    }
    for v in req.delta_m {
        validate_coord("delta_m", v)?;
    }
    if !req.delta_yaw_deg.is_finite() || !(-360.0..=360.0).contains(&req.delta_yaw_deg) {
        return Err((StatusCode::BAD_REQUEST, "delta_yaw_deg must be finite and in -360..=360".to_string()));
    }
    if let Some(p) = req.pivot_m {
        validate_coord("pivot_m.x", p[0])?;
        validate_coord("pivot_m.y", p[1])?;
    }
    if let Some(ref sc) = req.snap
        && sc.enabled
    {
        let sm = sc.mode.trim().to_ascii_lowercase();
        if !matches!(sm.as_str(), "all" | "endpoint" | "midpoint" | "grid" | "grid_intersection") {
            return Err((StatusCode::BAD_REQUEST, format!("unsupported snap.mode '{}'", sc.mode)));
        }
        if !sc.grid_step_m.is_finite() || !(0.05..=10.0).contains(&sc.grid_step_m) {
            return Err((StatusCode::BAD_REQUEST, "snap.grid_step_m must be in 0.05..=10.0".to_string()));
        }
        if !sc.snap_tol_m.is_finite() || !(0.01..=2.0).contains(&sc.snap_tol_m) {
            return Err((StatusCode::BAD_REQUEST, "snap.snap_tol_m must be in 0.01..=2.0".to_string()));
        }
        if !sc.angle_step_deg.is_finite() || !(1.0..=90.0).contains(&sc.angle_step_deg) {
            return Err((StatusCode::BAD_REQUEST, "snap.angle_step_deg must be in 1.0..=90.0".to_string()));
        }
    }

    let mut unique_ids = Vec::with_capacity(req.element_ids.len());
    let mut seen = BTreeSet::new();
    for id in req.element_ids {
        if seen.insert(id) {
            unique_ids.push(id);
        }
    }

    // Canonical lock order: writer -> history -> catalog.
    let mut w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let mut sources: Vec<ElementSpec> = Vec::with_capacity(unique_ids.len());
    let mut actual_ws = BTreeSet::new();
    let mut sum_cx = 0.0_f64;
    let mut sum_cy = 0.0_f64;
    let mut sum_cz = 0.0_f64;

    for &id in &unique_ids {
        let el = w
            .elements
            .iter()
            .find(|e| e.id == id && e.placed && is_3d_model_category(e.category))
            .ok_or_else(|| (StatusCode::BAD_REQUEST, format!("placed 3D element {id} not found")))?
            .clone();
        actual_ws.insert(workset_for_category(el.category));
        sum_cx += 0.5 * (ft_to_m(el.bbox.min[0]) + ft_to_m(el.bbox.max[0]));
        sum_cy += 0.5 * (ft_to_m(el.bbox.min[1]) + ft_to_m(el.bbox.max[1]));
        sum_cz += 0.5 * (ft_to_m(el.bbox.min[2]) + ft_to_m(el.bbox.max[2]));
        sources.push(el);
    }
    // Check workset leases inside write locks (SQLite store is lock-disjoint from writer/history/catalog) to prevent TOCTOU races.
    for ws in &actual_ws {
        ensure_workset_not_locked_by_other(state, actor, ws)?;
    }
    for src in &sources {
        if cat.pinned_elements.contains(&src.id) {
            return Err((StatusCode::CONFLICT, format!("element {} is pinned; unpin it before transforming", src.id)));
        }
    }

    let n = sources.len() as f64;
    let centroid = [sum_cx / n, sum_cy / n, sum_cz / n];
    let pivot = req.pivot_m.unwrap_or([centroid[0], centroid[1]]);

    let mut applied_delta = req.delta_m;
    let mut applied_yaw_deg = req.delta_yaw_deg;
    let mut snap_hit: Option<ViewportSnapHit> = None;

    if let Some(ref sc) = req.snap
        && sc.enabled
        && applied_yaw_deg.abs() > 1e-6
    {
        applied_yaw_deg = (applied_yaw_deg / sc.angle_step_deg).round() * sc.angle_step_deg;
    }

    let rot_rad = applied_yaw_deg.to_radians();
    let (sin_r, cos_r) = rot_rad.sin_cos();

    if let Some(ref sc) = req.snap
        && sc.enabled
        && applied_delta[0].abs() + applied_delta[1].abs() + applied_delta[2].abs() > 1e-9
    {
        let others: Vec<SnapshottedElem> = w
            .elements
            .iter()
            .filter(|e| e.placed && is_3d_model_category(e.category) && !seen.contains(&e.id))
            .map(|e| {
                let (mark, _, type_name, _, _) = crate::resolve_element_display_meta(&cat, e);
                let label = if !mark.is_empty() {
                    mark
                } else if !type_name.is_empty() {
                    type_name
                } else {
                    format!("{:?} #{}", e.category, e.id)
                };
                SnapshottedElem {
                    id: e.id,
                    category: e.category,
                    name: label,
                    min_m: [ft_to_m(e.bbox.min[0]), ft_to_m(e.bbox.min[1]), ft_to_m(e.bbox.min[2])],
                    max_m: [ft_to_m(e.bbox.max[0]), ft_to_m(e.bbox.max[1]), ft_to_m(e.bbox.max[2])],
                    yaw_rad: resolve_element_yaw_rad(&w, &cat, e.id),
                }
            })
            .collect();
        let grid_ix: Vec<(String, [f64; 2])> = crate::phase10::compute_grid_intersections(&w.grids)
            .into_iter()
            .map(|ix| (format!("{}/{}", ix.grid_a_label, ix.grid_b_label), [ix.x_m, ix.y_m]))
            .collect();
        // Snap against the POST-rotation centroid around `pivot` so custom pivot + yaw + delta lands cleanly on grid/targets.
        let rcx = centroid[0] - pivot[0];
        let rcy = centroid[1] - pivot[1];
        let rot_centroid = [pivot[0] + rcx * cos_r - rcy * sin_r, pivot[1] + rcx * sin_r + rcy * cos_r, centroid[2]];
        let anchor_after = [rot_centroid[0] + applied_delta[0], rot_centroid[1] + applied_delta[1], rot_centroid[2] + applied_delta[2]];
        let (adj, hit) = compute_snap_adjustment(anchor_after, applied_delta, &seen, &others, &grid_ix, sc);
        applied_delta[0] += adj[0];
        applied_delta[1] += adj[1];
        applied_delta[2] += adj[2];
        snap_hit = hit;
    }

    // No-op transform guard: avoid pushing empty Undo entries or emitting spurious scene_changed events.
    if applied_delta[0].abs() <= 1e-9 && applied_delta[1].abs() <= 1e-9 && applied_delta[2].abs() <= 1e-9 && applied_yaw_deg.abs() <= 1e-6 {
        let (undo_depth, redo_depth) = (hist.undo_stack.len(), hist.redo_stack.len());
        return Ok(ViewportBatchTransformResponse {
            transformed_count: 0,
            element_ids: unique_ids,
            pivot_m: pivot,
            applied_delta_m: [0.0, 0.0, 0.0],
            applied_delta_yaw_deg: 0.0,
            snap_hit,
            undo_depth,
            redo_depth,
        });
    }

    let mut changes = Vec::with_capacity(sources.len());
    let mut yaw_changes = Vec::with_capacity(sources.len());
    let mut transform_changes = Vec::with_capacity(sources.len());

    for src in &sources {
        let min_m = [ft_to_m(src.bbox.min[0]), ft_to_m(src.bbox.min[1]), ft_to_m(src.bbox.min[2])];
        let max_m = [ft_to_m(src.bbox.max[0]), ft_to_m(src.bbox.max[1]), ft_to_m(src.bbox.max[2])];
        let half_x = 0.5 * (max_m[0] - min_m[0]);
        let half_y = 0.5 * (max_m[1] - min_m[1]);
        let cx = 0.5 * (min_m[0] + max_m[0]);
        let cy = 0.5 * (min_m[1] + max_m[1]);
        let rx = cx - pivot[0];
        let ry = cy - pivot[1];
        let ncx = pivot[0] + rx * cos_r - ry * sin_r + applied_delta[0];
        let ncy = pivot[1] + rx * sin_r + ry * cos_r + applied_delta[1];
        let new_min_m = [ncx - half_x, ncy - half_y, min_m[2] + applied_delta[2]];
        let new_max_m = [ncx + half_x, ncy + half_y, max_m[2] + applied_delta[2]];

        for v in new_min_m.into_iter().chain(new_max_m) {
            if !v.is_finite() || v.abs() > MAX_COORD_M {
                return Err((StatusCode::BAD_REQUEST, format!("transformed element {} exceeds +/-{MAX_COORD_M} m bounds", src.id)));
            }
        }

        let src_yaw = resolve_element_yaw_rad(&w, &cat, src.id);
        let new_yaw = normalize_yaw_rad(src_yaw + rot_rad);
        let has_yaw = new_yaw.abs() > 1e-6;
        let before_yaw = cat.element_meta.get(&src.id).and_then(|m| m.yaw_rad);
        let after_yaw = if has_yaw { Some(new_yaw) } else { None };

        let mut after_spec = src.clone();
        after_spec.bbox = FeetBox {
            min: [m_to_ft(new_min_m[0]), m_to_ft(new_min_m[1]), m_to_ft(new_min_m[2])],
            max: [m_to_ft(new_max_m[0]), m_to_ft(new_max_m[1]), m_to_ft(new_max_m[2])],
        };

        let before_tf = w.element_transforms.iter().find(|r| r.element_id == src.id).cloned();
        let after_tf = if let Some(mut tf) = before_tf.clone() {
            tf.bbox_min_m = new_min_m;
            tf.bbox_max_m = new_max_m;
            tf.yaw_rad = new_yaw;
            Some(tf)
        } else if has_yaw {
            let part_id = w.partition_assignments.iter().rfind(|(id, _)| *id == src.id).map_or(21, |(_, pid)| *pid);
            Some(revcraft_rvt_writer::ElementTransformRecord {
                element_id: src.id,
                category: src.category,
                partition_id: part_id,
                bbox_min_m: new_min_m,
                bbox_max_m: new_max_m,
                yaw_rad: new_yaw,
                slope_deg: 0.0,
                arc_sagitta_m: 0.0,
                cantilever_m: 0.0,
                material_id: None,
                material_name: String::new(),
            })
        } else {
            None
        };

        changes.push((src.clone(), after_spec));
        let meta_existed = cat.element_meta.contains_key(&src.id);
        yaw_changes.push(ElementYawChange { element_id: src.id, category: src.category, before_yaw, after_yaw, meta_existed });
        transform_changes.push((src.id, before_tf, after_tf));
    }

    for (_, after) in &changes {
        if let Some(el) = w.elements.iter_mut().find(|e| e.id == after.id) {
            *el = after.clone();
        }
    }
    for yc in &yaw_changes {
        if yc.before_yaw != yc.after_yaw {
            if let Some(entry) = cat.element_meta.get_mut(&yc.element_id) {
                entry.yaw_rad = yc.after_yaw;
            } else if let Some(y) = yc.after_yaw {
                cat.element_meta.insert(
                    yc.element_id,
                    StudioElementMetadata {
                        type_id: None,
                        mark: default_mark_for_element(yc.category, yc.element_id),
                        level_name: "Level 1".to_string(),
                        comments: String::new(),
                        unit_cost_override_usd: None,
                        yaw_rad: Some(y),
                        host_wall_id: None,
                    },
                );
            }
        }
    }
    for (el_id, _, after_tf) in &transform_changes {
        w.element_transforms.retain(|r| r.element_id != *el_id);
        if let Some(trf) = after_tf {
            w.element_transforms.push(trf.clone());
        }
    }

    hist.push_undo(StudioCommand::ElementsTransformed { changes, yaw_changes, transform_changes });
    let (undo_depth, redo_depth) = (hist.undo_stack.len(), hist.redo_stack.len());
    drop(cat);
    drop(hist);
    drop(w);

    state.emit_studio_event(
        "scene_changed",
        actor,
        unique_ids.first().copied(),
        Some(format!("viewport batch transform {} elements (yaw={applied_yaw_deg:.1}deg)", unique_ids.len())),
    );

    Ok(ViewportBatchTransformResponse {
        transformed_count: unique_ids.len(),
        element_ids: unique_ids,
        pivot_m: pivot,
        applied_delta_m: applied_delta,
        applied_delta_yaw_deg: applied_yaw_deg,
        snap_hit,
        undo_depth,
        redo_depth,
    })
}

pub(crate) fn viewport_section_box_drag_inner(
    state: &StudioState,
    actor: &str,
    req: ViewportSectionBoxDragRequest,
) -> Result<ViewportSectionBoxDragResponse, (StatusCode, String)> {
    let face = req.face.trim().to_ascii_lowercase();
    let (is_max, axis) = match face.as_str() {
        "min_x" => (false, 0usize),
        "max_x" => (true, 0usize),
        "min_y" => (false, 1usize),
        "max_y" => (true, 1usize),
        "min_z" => (false, 2usize),
        "max_z" => (true, 2usize),
        _ => {
            return Err((
                StatusCode::BAD_REQUEST,
                format!("unsupported face '{}' (expected min_x|max_x|min_y|max_y|min_z|max_z)", req.face),
            ));
        }
    };

    if req.delta_m.is_some() == req.target_m.is_some() {
        return Err((StatusCode::BAD_REQUEST, "provide exactly one of delta_m or target_m".to_string()));
    }
    if let Some(d) = req.delta_m {
        validate_coord("delta_m", d)?;
    }
    if let Some(t) = req.target_m {
        validate_coord("target_m", t)?;
    }
    if let Some(s) = req.snap_step_m
        && (!s.is_finite() || !(0.05..=10.0).contains(&s))
    {
        return Err((StatusCode::BAD_REQUEST, "snap_step_m must be in 0.05..=10.0".to_string()));
    }

    // Acquire writer -> catalog -> section_box in canonical order so section-box update and visible/clipped OBB counts are atomic.
    let (updated_sb, changed, total_element_count, clipped_element_count, visible_element_ids) = {
        let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
        let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
        let mut sb = state.section_box.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "section box lock poisoned".to_string()))?;
        let was_enabled = sb.enabled;
        let mut next = sb.clone();
        if req.auto_enable {
            next.enabled = true;
        }
        let current = if is_max { next.max_m[axis] } else { next.min_m[axis] };
        let mut val = if let Some(d) = req.delta_m { current + d } else { req.target_m.unwrap_or(current) };
        if let Some(step) = req.snap_step_m {
            val = (val / step).round() * step;
        }
        validate_coord("section_box_face", val)?;
        if is_max {
            if val - next.min_m[axis] < MIN_SECTION_SPAN_M {
                return Err((
                    StatusCode::BAD_REQUEST,
                    format!("section box span on face '{face}' cannot be less than {MIN_SECTION_SPAN_M} m"),
                ));
            }
            next.max_m[axis] = val;
        } else {
            if next.max_m[axis] - val < MIN_SECTION_SPAN_M {
                return Err((
                    StatusCode::BAD_REQUEST,
                    format!("section box span on face '{face}' cannot be less than {MIN_SECTION_SPAN_M} m"),
                ));
            }
            next.min_m[axis] = val;
        }
        next.validate()?;
        let did_change = (val - current).abs() > 1e-9 || was_enabled != next.enabled;
        if did_change {
            *sb = next.clone();
        }

        let mut total = 0usize;
        let mut clipped = 0usize;
        let mut visible = Vec::new();
        for e in w.elements.iter().filter(|e| e.placed && is_3d_model_category(e.category)) {
            total += 1;
            let min_m = [ft_to_m(e.bbox.min[0]), ft_to_m(e.bbox.min[1]), ft_to_m(e.bbox.min[2])];
            let max_m = [ft_to_m(e.bbox.max[0]), ft_to_m(e.bbox.max[1]), ft_to_m(e.bbox.max[2])];
            let yaw = resolve_element_yaw_rad(&w, &cat, e.id);
            if !next.enabled || obb_intersects_aabb(min_m, max_m, yaw, next.min_m, next.max_m) {
                if visible.len() < MAX_BATCH_TRANSFORM_IDS {
                    visible.push(e.id);
                }
            } else {
                clipped += 1;
            }
        }
        (next, did_change, total, clipped, visible)
    };

    let applied_value_m = if is_max { updated_sb.max_m[axis] } else { updated_sb.min_m[axis] };
    if changed {
        state.emit_studio_event("section_box_updated", actor, None, Some(format!("face={face} val={applied_value_m:.2}m")));
    }

    Ok(ViewportSectionBoxDragResponse {
        face,
        applied_value_m,
        section_box: updated_sb,
        clipped_element_count,
        total_element_count,
        visible_element_ids,
    })
}

pub(crate) async fn api_viewport_raycast(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<ViewportRaycastRequest>,
) -> Result<Json<ViewportRaycastResponse>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let res = viewport_raycast_inner(&state, req).await?;
    Ok(Json(res))
}

pub(crate) async fn api_viewport_batch_transform(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<ViewportBatchTransformRequest>,
) -> Result<Json<ViewportBatchTransformResponse>, (StatusCode, String)> {
    let principal = require_studio_role(&state, &headers, Role::Editor)?;
    let res = viewport_batch_transform_inner(&state, &principal.user, req)?;
    Ok(Json(res))
}

pub(crate) async fn api_viewport_section_box_drag(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<ViewportSectionBoxDragRequest>,
) -> Result<Json<ViewportSectionBoxDragResponse>, (StatusCode, String)> {
    let principal = require_studio_role(&state, &headers, Role::Editor)?;
    let res = viewport_section_box_drag_inner(&state, &principal.user, req)?;
    Ok(Json(res))
}

pub(crate) async fn mcp_viewport_raycast_pick(state: &StudioState, _role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let req: ViewportRaycastRequest =
        serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid viewport raycast arguments: {e}")))?;
    let res = viewport_raycast_inner(state, req).await?;
    serde_json::to_value(res).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
}

pub(crate) fn mcp_viewport_batch_transform(
    state: &StudioState,
    actor: &str,
    role: Role,
    args: Value,
) -> Result<Value, (StatusCode, String)> {
    if !role.can_edit() {
        return Err((StatusCode::FORBIDDEN, "Editor or Admin role required for viewport batch transform".to_string()));
    }
    let req: ViewportBatchTransformRequest =
        serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid batch transform arguments: {e}")))?;
    let res = viewport_batch_transform_inner(state, actor, req)?;
    serde_json::to_value(res).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
}

pub(crate) fn mcp_viewport_section_box_drag(
    state: &StudioState,
    actor: &str,
    role: Role,
    args: Value,
) -> Result<Value, (StatusCode, String)> {
    if !role.can_edit() {
        return Err((StatusCode::FORBIDDEN, "Editor or Admin role required for section box drag".to_string()));
    }
    let req: ViewportSectionBoxDragRequest =
        serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid section box drag arguments: {e}")))?;
    let res = viewport_section_box_drag_inner(state, actor, req)?;
    serde_json::to_value(res).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phase119_unit_ray_obb_and_marquee_math() {
        // Axis-aligned hit along +X
        let hit = ray_intersect_obb([-5.0, 1.0, 1.0], [1.0, 0.0, 0.0], [0.0, 0.0, 0.0], [2.0, 2.0, 2.0], 0.0, 100.0);
        let (t, pt, n) = hit.expect("axis-aligned ray should hit");
        assert!((t - 5.0).abs() < 1e-6);
        assert!((pt[0] - 0.0).abs() < 1e-6);
        assert!((n[0] + 1.0).abs() < 1e-6);

        // Rotated 45-deg OBB miss where unrotated AABB would false-hit
        let yaw45 = std::f64::consts::FRAC_PI_4;
        // Thin wall centered at (0,0,1), length 4m along X, thickness 0.2m along Y -> rotated 45 deg
        // Corner at (1.9, 1.9, 1.0) is on the diagonal (distance sqrt(2)*1.9 > 2.0), so ray at (1.8, -1.8, 1.0) misses
        let miss = ray_intersect_obb([1.8, -1.8, 5.0], [0.0, 0.0, -1.0], [-2.0, -0.1, 0.0], [2.0, 0.1, 2.0], yaw45, 100.0);
        assert!(miss.is_none(), "rotated OBB must reject off-diagonal point");
        let diag_hit = ray_intersect_obb([0.7, 0.7, 5.0], [0.0, 0.0, -1.0], [-2.0, -0.1, 0.0], [2.0, 0.1, 2.0], yaw45, 100.0);
        assert!(diag_hit.is_some(), "rotated OBB must hit along 45-deg diagonal");

        // Marquee Window vs Crossing
        assert!(marquee_matches_obb([0.0, 0.0, 0.0], [2.0, 2.0, 2.0], 0.0, [1.5, 1.5, 0.0], [5.0, 5.0, 3.0], false));
        assert!(!marquee_matches_obb([0.0, 0.0, 0.0], [2.0, 2.0, 2.0], 0.0, [1.5, 1.5, 0.0], [5.0, 5.0, 3.0], true));
        assert!(marquee_matches_obb([0.0, 0.0, 0.0], [2.0, 2.0, 2.0], 0.0, [-1.0, -1.0, -1.0], [3.0, 3.0, 3.0], true));
    }
}
