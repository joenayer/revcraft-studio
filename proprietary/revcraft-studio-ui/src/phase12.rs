//! Phase 12: Wall L/T/X-Join Miter Geometry Analyzer & Atomic Corner/Butt Trim Engine.

use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode},
};
use revcraft_cloud_workshare::Role;
use revcraft_rvt_writer::{CategoryId, ElementSpec, FeetBox, LevelSpec, RvtWriter};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

use crate::{
    StudioCatalog, StudioCommand, StudioState, ensure_workset_not_locked_by_other, ft_to_m, m_to_ft, phase10::element_belongs_to_level,
    require_studio_role, resolve_element_yaw_rad,
};

pub const MAX_JOIN_WALLS: usize = 1024;
pub const MAX_WALL_JOINS: usize = 2048;
pub const DEFAULT_JOIN_TOL_M: f64 = 0.30;
pub const MIN_JOIN_TOL_M: f64 = 0.01;
pub const MAX_JOIN_TOL_M: f64 = 1.0;

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnalyzeWallJoinsRequest {
    #[serde(default)]
    pub level_id: Option<u32>,
    #[serde(default)]
    pub join_tol_m: Option<f64>,
    #[serde(default)]
    pub apply_trim: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WallJoinKind {
    #[serde(rename = "LJoin")]
    L,
    #[serde(rename = "TJoin")]
    T,
    #[serde(rename = "XJoin")]
    X,
}

type EndpointTrims = (Option<[f64; 2]>, Option<[f64; 2]>);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WallJoinDto {
    pub kind: WallJoinKind,
    pub level_id: u32,
    pub wall_a_id: u32,
    pub wall_b_id: u32,
    pub intersection_m: [f64; 2],
    pub miter_angle_deg: f64,
    pub outer_corner_m: Option<[f64; 2]>,
    pub inner_corner_m: Option<[f64; 2]>,
    pub join_polygon_m: Vec<[f64; 2]>,
    pub butt_wall_id: Option<u32>,
    pub butt_point_m: Option<[f64; 2]>,
    pub trim_delta_m: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioWallJoinsResponse {
    pub joins: Vec<WallJoinDto>,
    pub l_join_count: usize,
    pub t_join_count: usize,
    pub x_join_count: usize,
    pub applied_trim: bool,
    pub trimmed_wall_ids: Vec<u32>,
    pub skipped_hosted_wall_ids: Vec<u32>,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

#[derive(Clone)]
struct OrientedWall {
    id: u32,
    p0: [f64; 2],
    p1: [f64; 2],
    dir: [f64; 2],
    normal: [f64; 2],
    len_m: f64,
    half_thick_m: f64,
    major_x: bool,
    yaw_rad: f64,
    z_min_m: f64,
    z_max_m: f64,
}

#[derive(Clone)]
struct TrimCandidate {
    wall_id: u32,
    adjust_end: bool, // false = p0, true = p1
    new_endpoint_m: [f64; 2],
}

fn round4(v: f64) -> f64 {
    let r = (v * 10_000.0).round() / 10_000.0;
    if r == 0.0 { 0.0 } else { r }
}

fn line_intersect_2d(p: [f64; 2], r: [f64; 2], q: [f64; 2], s: [f64; 2]) -> Option<[f64; 2]> {
    let denom = r[0] * s[1] - r[1] * s[0];
    if !denom.is_finite() || denom.abs() <= 1e-9 {
        return None;
    }
    let qp = [q[0] - p[0], q[1] - p[1]];
    let t = (qp[0] * s[1] - qp[1] * s[0]) / denom;
    let pt = [p[0] + t * r[0], p[1] + t * r[1]];
    if pt[0].is_finite() && pt[1].is_finite() { Some(pt) } else { None }
}

fn extract_oriented_wall(w: &RvtWriter, cat: &StudioCatalog, el: &ElementSpec) -> Option<OrientedWall> {
    let min_x = ft_to_m(el.bbox.min[0]);
    let min_y = ft_to_m(el.bbox.min[1]);
    let min_z = ft_to_m(el.bbox.min[2]);
    let max_x = ft_to_m(el.bbox.max[0]);
    let max_y = ft_to_m(el.bbox.max[1]);
    let max_z = ft_to_m(el.bbox.max[2]);
    if ![min_x, min_y, min_z, max_x, max_y, max_z].iter().all(|v| v.is_finite()) {
        return None;
    }
    let yaw = resolve_element_yaw_rad(w, cat, el.id);
    if !yaw.is_finite() {
        return None;
    }
    let wx = max_x - min_x;
    let wy = max_y - min_y;
    let major_x = wx >= wy;
    let len_m = if major_x { wx } else { wy };
    let thick_m = if major_x { wy } else { wx };
    if len_m < 0.05 || thick_m < 0.01 {
        return None;
    }
    let cx = 0.5 * (min_x + max_x);
    let cy = 0.5 * (min_y + max_y);
    let ang = if major_x { yaw } else { yaw + std::f64::consts::FRAC_PI_2 };
    let dir = [ang.cos(), ang.sin()];
    let normal = [-dir[1], dir[0]];
    let half = 0.5 * len_m;
    let p0 = [cx - half * dir[0], cy - half * dir[1]];
    let p1 = [cx + half * dir[0], cy + half * dir[1]];
    Some(OrientedWall {
        id: el.id,
        p0,
        p1,
        dir,
        normal,
        len_m,
        half_thick_m: 0.5 * thick_m,
        major_x,
        yaw_rad: yaw,
        z_min_m: min_z,
        z_max_m: max_z,
    })
}

fn walls_join_fingerprint(w: &RvtWriter, cat: &StudioCatalog) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    let mut mix = |bytes: &[u8]| {
        for &b in bytes {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x100000001b3);
        }
    };
    for lvl in &w.levels {
        mix(&lvl.id.to_le_bytes());
        mix(&lvl.elevation_feet.to_bits().to_le_bytes());
    }
    for el in &w.elements {
        if !el.placed {
            continue;
        }
        if matches!(el.category, CategoryId::Wall | CategoryId::Door | CategoryId::Window) {
            mix(&el.id.to_le_bytes());
            for v in el.bbox.min.iter().chain(el.bbox.max.iter()) {
                mix(&v.to_bits().to_le_bytes());
            }
            if let Some(m) = cat.element_meta.get(&el.id) {
                if let Some(y) = m.yaw_rad {
                    mix(&y.to_bits().to_le_bytes());
                }
                if let Some(hw) = m.host_wall_id {
                    mix(&hw.to_le_bytes());
                }
            }
        }
    }
    h
}

fn analyze_joins_for_level(
    w: &RvtWriter,
    cat: &StudioCatalog,
    level: &LevelSpec,
    join_tol_m: f64,
) -> (Vec<WallJoinDto>, Vec<TrimCandidate>) {
    let mut walls: Vec<OrientedWall> = w
        .elements
        .iter()
        .filter(|e| e.placed && e.category == CategoryId::Wall && element_belongs_to_level(w, e, cat, level))
        .filter_map(|e| extract_oriented_wall(w, cat, e))
        .collect();
    walls.sort_by_key(|wl| wl.id);
    walls.truncate(MAX_JOIN_WALLS);

    let mut joins = Vec::new();
    let mut trims = Vec::new();

    'outer: for i in 0..walls.len() {
        let a = &walls[i];
        let r = [a.p1[0] - a.p0[0], a.p1[1] - a.p0[1]];
        for b in walls.iter().skip(i + 1) {
            if joins.len() >= MAX_WALL_JOINS {
                break 'outer;
            }
            let s = [b.p1[0] - b.p0[0], b.p1[1] - b.p0[1]];
            let denom = r[0] * s[1] - r[1] * s[0];
            let sin_ang = (a.dir[0] * b.dir[1] - a.dir[1] * b.dir[0]).abs();
            if !denom.is_finite() || sin_ang <= 0.08 {
                // Skip parallel or nearly collinear walls (< ~4.6 deg)
                continue;
            }
            let qp = [b.p0[0] - a.p0[0], b.p0[1] - a.p0[1]];
            let t = (qp[0] * s[1] - qp[1] * s[0]) / denom;
            let u = (qp[0] * r[1] - qp[1] * r[0]) / denom;
            let ext_a = (join_tol_m + b.half_thick_m) / a.len_m;
            let ext_b = (join_tol_m + a.half_thick_m) / b.len_m;
            if t < -ext_a || t > 1.0 + ext_a || u < -ext_b || u > 1.0 + ext_b {
                continue;
            }

            let ix = a.p0[0] + t * r[0];
            let iy = a.p0[1] + t * r[1];
            if !ix.is_finite() || !iy.is_finite() {
                continue;
            }
            let inter = [ix, iy];

            let end_tol_a = (join_tol_m + b.half_thick_m) / a.len_m;
            let end_tol_b = (join_tol_m + a.half_thick_m) / b.len_m;
            let a_near_p0 = t <= end_tol_a.min(0.25);
            let a_near_p1 = t >= (1.0 - end_tol_a).max(0.75);
            let b_near_p0 = u <= end_tol_b.min(0.25);
            let b_near_p1 = u >= (1.0 - end_tol_b).max(0.75);
            let a_at_end = a_near_p0 || a_near_p1;
            let b_at_end = b_near_p0 || b_near_p1;

            let cos_raw = (a.dir[0] * b.dir[0] + a.dir[1] * b.dir[1]).clamp(-1.0, 1.0);
            let angle_deg = cos_raw.abs().acos().to_degrees();

            if a_at_end && b_at_end {
                // L-Join (Corner Miter): intersect the 4 face offset line pairs to build the miter junction quad.
                let a_left = [a.p0[0] + a.half_thick_m * a.normal[0], a.p0[1] + a.half_thick_m * a.normal[1]];
                let a_right = [a.p0[0] - a.half_thick_m * a.normal[0], a.p0[1] - a.half_thick_m * a.normal[1]];
                let b_left = [b.p0[0] + b.half_thick_m * b.normal[0], b.p0[1] + b.half_thick_m * b.normal[1]];
                let b_right = [b.p0[0] - b.half_thick_m * b.normal[0], b.p0[1] - b.half_thick_m * b.normal[1]];

                let mut corners = Vec::with_capacity(4);
                for (ap, bp) in [(a_left, b_left), (a_left, b_right), (a_right, b_right), (a_right, b_left)] {
                    if let Some(pt) = line_intersect_2d(ap, a.dir, bp, b.dir) {
                        corners.push(pt);
                    }
                }
                // Order polygon vertices CCW around intersection
                corners.sort_by(|p, q| {
                    let ang_p = (p[1] - inter[1]).atan2(p[0] - inter[0]);
                    let ang_q = (q[1] - inter[1]).atan2(q[0] - inter[0]);
                    ang_p.total_cmp(&ang_q)
                });

                // Direction pointing from intersection into each wall's body
                let into_a = if a_near_p0 { a.dir } else { [-a.dir[0], -a.dir[1]] };
                let into_b = if b_near_p0 { b.dir } else { [-b.dir[0], -b.dir[1]] };
                let bisector = [into_a[0] + into_b[0], into_a[1] + into_b[1]];
                let inner = corners
                    .iter()
                    .max_by(|p, q| {
                        let dp = (p[0] - inter[0]) * bisector[0] + (p[1] - inter[1]) * bisector[1];
                        let dq = (q[0] - inter[0]) * bisector[0] + (q[1] - inter[1]) * bisector[1];
                        dp.total_cmp(&dq)
                    })
                    .copied();
                let outer = corners
                    .iter()
                    .min_by(|p, q| {
                        let dp = (p[0] - inter[0]) * bisector[0] + (p[1] - inter[1]) * bisector[1];
                        let dq = (q[0] - inter[0]) * bisector[0] + (q[1] - inter[1]) * bisector[1];
                        dp.total_cmp(&dq)
                    })
                    .copied();

                let a_ep = if a_near_p0 { a.p0 } else { a.p1 };
                let b_ep = if b_near_p0 { b.p0 } else { b.p1 };
                let delta_a = (a_ep[0] - inter[0]).hypot(a_ep[1] - inter[1]);
                let delta_b = (b_ep[0] - inter[0]).hypot(b_ep[1] - inter[1]);
                if delta_a > 1e-4 && delta_a <= join_tol_m + b.half_thick_m {
                    trims.push(TrimCandidate { wall_id: a.id, adjust_end: !a_near_p0, new_endpoint_m: inter });
                }
                if delta_b > 1e-4 && delta_b <= join_tol_m + a.half_thick_m {
                    trims.push(TrimCandidate { wall_id: b.id, adjust_end: !b_near_p0, new_endpoint_m: inter });
                }

                joins.push(WallJoinDto {
                    kind: WallJoinKind::L,
                    level_id: level.id,
                    wall_a_id: a.id,
                    wall_b_id: b.id,
                    intersection_m: [round4(inter[0]), round4(inter[1])],
                    miter_angle_deg: round4(angle_deg),
                    outer_corner_m: outer.map(|p| [round4(p[0]), round4(p[1])]),
                    inner_corner_m: inner.map(|p| [round4(p[0]), round4(p[1])]),
                    join_polygon_m: corners.into_iter().map(|p| [round4(p[0]), round4(p[1])]).collect(),
                    butt_wall_id: None,
                    butt_point_m: None,
                    trim_delta_m: Some(round4(delta_a.max(delta_b))),
                });
            } else if a_at_end ^ b_at_end {
                // T-Join: one wall's endpoint butts cleanly against the other wall's near face.
                let (stem, stem_near_p0, host) = if a_at_end { (a, a_near_p0, b) } else { (b, b_near_p0, a) };
                let stem_mid = [0.5 * (stem.p0[0] + stem.p1[0]), 0.5 * (stem.p0[1] + stem.p1[1])];
                let side_dot = (stem_mid[0] - inter[0]) * host.normal[0] + (stem_mid[1] - inter[1]) * host.normal[1];
                let side_sign = if side_dot >= 0.0 { 1.0 } else { -1.0 };
                let host_face_pt =
                    [inter[0] + side_sign * host.half_thick_m * host.normal[0], inter[1] + side_sign * host.half_thick_m * host.normal[1]];
                let butt_pt = line_intersect_2d(stem.p0, stem.dir, host_face_pt, host.dir).unwrap_or(host_face_pt);
                let stem_ep = if stem_near_p0 { stem.p0 } else { stem.p1 };
                let delta = (stem_ep[0] - butt_pt[0]).hypot(stem_ep[1] - butt_pt[1]);
                if delta > 1e-4 && delta <= join_tol_m + host.half_thick_m {
                    trims.push(TrimCandidate { wall_id: stem.id, adjust_end: !stem_near_p0, new_endpoint_m: butt_pt });
                }

                joins.push(WallJoinDto {
                    kind: WallJoinKind::T,
                    level_id: level.id,
                    wall_a_id: a.id,
                    wall_b_id: b.id,
                    intersection_m: [round4(inter[0]), round4(inter[1])],
                    miter_angle_deg: round4(angle_deg),
                    outer_corner_m: None,
                    inner_corner_m: None,
                    join_polygon_m: Vec::new(),
                    butt_wall_id: Some(stem.id),
                    butt_point_m: Some([round4(butt_pt[0]), round4(butt_pt[1])]),
                    trim_delta_m: Some(round4(delta)),
                });
            } else {
                // X-Join: both walls cross in their interiors
                joins.push(WallJoinDto {
                    kind: WallJoinKind::X,
                    level_id: level.id,
                    wall_a_id: a.id,
                    wall_b_id: b.id,
                    intersection_m: [round4(inter[0]), round4(inter[1])],
                    miter_angle_deg: round4(angle_deg),
                    outer_corner_m: None,
                    inner_corner_m: None,
                    join_polygon_m: Vec::new(),
                    butt_wall_id: None,
                    butt_point_m: None,
                    trim_delta_m: None,
                });
            }
        }
    }

    (joins, trims)
}

fn analyze_joins_on_snapshot(
    w: &RvtWriter,
    cat: &StudioCatalog,
    level_id_filter: Option<u32>,
    join_tol_m: f64,
) -> Result<(Vec<WallJoinDto>, Vec<TrimCandidate>), (StatusCode, String)> {
    let target_levels: Vec<LevelSpec> = if let Some(lid) = level_id_filter {
        let lvl =
            w.levels.iter().find(|l| l.id == lid).cloned().ok_or_else(|| (StatusCode::NOT_FOUND, format!("level_id {lid} not found")))?;
        vec![lvl]
    } else {
        w.levels.clone()
    };

    let mut all_joins = Vec::new();
    let mut all_trims = Vec::new();
    for lvl in &target_levels {
        let (mut js, mut ts) = analyze_joins_for_level(w, cat, lvl, join_tol_m);
        all_joins.append(&mut js);
        all_trims.append(&mut ts);
        if all_joins.len() >= MAX_WALL_JOINS {
            all_joins.truncate(MAX_WALL_JOINS);
            break;
        }
    }
    Ok((all_joins, all_trims))
}

fn rebuild_wall_bbox(wl: &OrientedWall, new_p0: [f64; 2], new_p1: [f64; 2]) -> Option<FeetBox> {
    let signed_len = (new_p1[0] - new_p0[0]) * wl.dir[0] + (new_p1[1] - new_p0[1]) * wl.dir[1];
    let min_len = 0.2_f64.max(2.0 * wl.half_thick_m + 1e-3);
    if !signed_len.is_finite() || signed_len < min_len || signed_len > crate::MAX_DIM_M {
        return None;
    }
    let cx = 0.5 * (new_p0[0] + new_p1[0]);
    let cy = 0.5 * (new_p0[1] + new_p1[1]);
    let (half_x, half_y) = if wl.major_x { (0.5 * signed_len, wl.half_thick_m) } else { (wl.half_thick_m, 0.5 * signed_len) };
    let bounds = [cx - half_x, cx + half_x, cy - half_y, cy + half_y, wl.z_min_m, wl.z_max_m];
    if !bounds.iter().all(|v| v.is_finite() && v.abs() <= crate::MAX_COORD_M) {
        return None;
    }
    Some(FeetBox {
        min: [m_to_ft(cx - half_x), m_to_ft(cy - half_y), m_to_ft(wl.z_min_m)],
        max: [m_to_ft(cx + half_x), m_to_ft(cy + half_y), m_to_ft(wl.z_max_m)],
    })
}

/// HTTP handler for `POST /api/studio/walls/joins` (`Viewer+` dry-run, `Editor+` `apply_trim`).
pub(crate) async fn analyze_studio_wall_joins(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<AnalyzeWallJoinsRequest>,
) -> Result<Json<StudioWallJoinsResponse>, (StatusCode, String)> {
    let min_role = if req.apply_trim { Role::Editor } else { Role::Viewer };
    let principal = require_studio_role(&state, &headers, min_role)?;
    Ok(Json(analyze_studio_wall_joins_inner(&state, &principal.user, req).await?))
}

pub(crate) async fn analyze_studio_wall_joins_inner(
    state: &StudioState,
    actor: &str,
    req: AnalyzeWallJoinsRequest,
) -> Result<StudioWallJoinsResponse, (StatusCode, String)> {
    let join_tol_m = req.join_tol_m.unwrap_or(DEFAULT_JOIN_TOL_M);
    if !join_tol_m.is_finite() || !(MIN_JOIN_TOL_M..=MAX_JOIN_TOL_M).contains(&join_tol_m) {
        return Err((StatusCode::BAD_REQUEST, format!("join_tol_m must be finite within [{MIN_JOIN_TOL_M}, {MAX_JOIN_TOL_M}]")));
    }

    let (w_snap, cat_snap, snap_fp) = {
        let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
        let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
        let fp = walls_join_fingerprint(&w, &cat);
        (w.clone(), cat.clone(), fp)
    };

    let level_filter = req.level_id;
    let (joins, trims) = tokio::task::spawn_blocking(move || analyze_joins_on_snapshot(&w_snap, &cat_snap, level_filter, join_tol_m))
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("wall join task failed: {e}")))??;

    let l_join_count = joins.iter().filter(|j| j.kind == WallJoinKind::L).count();
    let t_join_count = joins.iter().filter(|j| j.kind == WallJoinKind::T).count();
    let x_join_count = joins.iter().filter(|j| j.kind == WallJoinKind::X).count();

    if !req.apply_trim {
        let (undo_depth, redo_depth) = {
            let hist = state.history.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
            (hist.undo_stack.len(), hist.redo_stack.len())
        };
        return Ok(StudioWallJoinsResponse {
            joins,
            l_join_count,
            t_join_count,
            x_join_count,
            applied_trim: false,
            trimmed_wall_ids: Vec::new(),
            skipped_hosted_wall_ids: Vec::new(),
            undo_depth,
            redo_depth,
        });
    }

    let mut w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    ensure_workset_not_locked_by_other(state, actor, "Architecture")?;

    if walls_join_fingerprint(&w, &cat) != snap_fp {
        return Err((StatusCode::CONFLICT, "walls or openings changed concurrently during join analysis; please retry".to_string()));
    }

    // Identify walls that currently host Door/Window openings so trimming never pushes hosted openings out of bounds.
    let hosted_walls: BTreeSet<u32> = w
        .elements
        .iter()
        .filter(|e| e.placed && matches!(e.category, CategoryId::Door | CategoryId::Window))
        .filter_map(|e| cat.element_meta.get(&e.id).and_then(|m| m.host_wall_id))
        .collect();

    // Group endpoint updates per wall (first trim per endpoint wins deterministically).
    let mut per_wall: BTreeMap<u32, EndpointTrims> = BTreeMap::new();
    let mut skipped_hosted_set: BTreeSet<u32> = BTreeSet::new();
    for cand in &trims {
        if hosted_walls.contains(&cand.wall_id) {
            skipped_hosted_set.insert(cand.wall_id);
            continue;
        }
        let entry = per_wall.entry(cand.wall_id).or_insert((None, None));
        if cand.adjust_end {
            entry.1.get_or_insert(cand.new_endpoint_m);
        } else {
            entry.0.get_or_insert(cand.new_endpoint_m);
        }
    }

    let mut before_boxes: Vec<(u32, FeetBox)> = Vec::new();
    let mut after_boxes: Vec<(u32, FeetBox)> = Vec::new();
    let mut trimmed_wall_ids: Vec<u32> = Vec::new();

    for (wall_id, (opt_p0, opt_p1)) in per_wall {
        let Some(el_idx) = w.elements.iter().position(|e| e.id == wall_id && e.placed && e.category == CategoryId::Wall) else {
            continue;
        };
        let Some(wl) = extract_oriented_wall(&w, &cat, &w.elements[el_idx]) else {
            continue;
        };
        // Only trim endpoints along the wall's own axis (keep wall yaw invariant).
        let proj = |pt: [f64; 2]| -> [f64; 2] {
            let t = (pt[0] - wl.p0[0]) * wl.dir[0] + (pt[1] - wl.p0[1]) * wl.dir[1];
            [wl.p0[0] + t * wl.dir[0], wl.p0[1] + t * wl.dir[1]]
        };
        let new_p0 = opt_p0.map(proj).unwrap_or(wl.p0);
        let new_p1 = opt_p1.map(proj).unwrap_or(wl.p1);
        let Some(new_bbox) = rebuild_wall_bbox(&wl, new_p0, new_p1) else {
            continue;
        };
        let old_bbox = w.elements[el_idx].bbox;
        if old_bbox == new_bbox {
            continue;
        }
        let _ = wl.yaw_rad;
        w.elements[el_idx].bbox = new_bbox;
        before_boxes.push((wall_id, old_bbox));
        after_boxes.push((wall_id, new_bbox));
        trimmed_wall_ids.push(wall_id);
    }

    if !trimmed_wall_ids.is_empty() {
        hist.push_undo(StudioCommand::WallJoinsTrimmed { before: before_boxes, after: after_boxes });
    }
    let (undo_depth, redo_depth) = (hist.undo_stack.len(), hist.redo_stack.len());
    drop(cat);
    drop(hist);
    drop(w);

    if !trimmed_wall_ids.is_empty() {
        state.emit_studio_event(
            "wall_joins_trimmed",
            actor,
            trimmed_wall_ids.first().copied(),
            Some(format!("trimmed {} wall(s) across {} join(s)", trimmed_wall_ids.len(), joins.len())),
        );
    }

    Ok(StudioWallJoinsResponse {
        joins,
        l_join_count,
        t_join_count,
        x_join_count,
        applied_trim: true,
        trimmed_wall_ids,
        skipped_hosted_wall_ids: skipped_hosted_set.into_iter().collect(),
        undo_depth,
        redo_depth,
    })
}
