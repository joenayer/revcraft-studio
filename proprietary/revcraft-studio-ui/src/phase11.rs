//! Phase 11 — 2D Closed-Loop Room/Space Boundary Detection, Auto-Tagging (RoomTag),
//! IFC4 WR31 IFCSPACE Linking & Live Room Schedule.

use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode},
};
use revcraft_cloud_workshare::Role;
use revcraft_rvt_writer::{
    AnnotationTagSpec, CategoryId, ElementPhaseSpec, ElementSpec, FeetBox, LevelSpec, RvtWriter, TagLeaderStyle, TagOrientation, ViewKind,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

use crate::{
    DEFAULT_PHASE_ID, MAX_STUDIO_ELEMENTS, StudioCatalog, StudioCommand, StudioState, ensure_workset_not_locked_by_other, ft_to_m, m_to_ft,
    phase5::{StudioElementMetadata, StudioRoomGeometry},
    phase10::element_belongs_to_level,
    require_studio_role, resolve_element_yaw_rad,
};

pub const MAX_DETECTED_ROOMS: usize = 256;
pub const MAX_WALL_SEGMENTS: usize = 1024;
pub const MAX_INTERSECTION_SPLITS: usize = 16_384;
pub const DEFAULT_SNAP_TOL_M: f64 = 0.25;
pub const MIN_SNAP_TOL_M: f64 = 0.01;
pub const MAX_SNAP_TOL_M: f64 = 1.0;
pub const DEFAULT_MIN_ROOM_AREA_M2: f64 = 0.5;
pub const MIN_ROOM_AREA_M2: f64 = 0.1;
pub const MAX_ROOM_AREA_M2: f64 = 100.0;

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DetectRoomsRequest {
    #[serde(default)]
    pub level_id: Option<u32>,
    #[serde(default)]
    pub snap_tol_m: Option<f64>,
    #[serde(default)]
    pub min_area_m2: Option<f64>,
    #[serde(default)]
    pub apply: bool,
    #[serde(default = "default_true")]
    pub auto_tag: bool,
    #[serde(default)]
    pub name_prefix: Option<String>,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DetectedRoomDto {
    pub index: usize,
    pub level_id: u32,
    pub level_name: String,
    pub name: String,
    pub polygon_m: Vec<[f64; 2]>,
    pub centroid_m: [f64; 2],
    pub bbox_min_m: [f64; 3],
    pub bbox_max_m: [f64; 3],
    pub area_m2: f64,
    pub perimeter_m: f64,
    pub height_m: f64,
    pub volume_m3: f64,
    pub bounding_wall_ids: Vec<u32>,
    pub door_count: usize,
    pub window_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioRoomDetectionResponse {
    pub detected_rooms: Vec<DetectedRoomDto>,
    pub total_area_m2: f64,
    pub total_volume_m3: f64,
    pub applied: bool,
    pub created_room_ids: Vec<u32>,
    pub created_tag_ids: Vec<u32>,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoomScheduleRowDto {
    pub room_id: u32,
    pub mark: String,
    pub name: String,
    pub level_name: String,
    pub area_m2: f64,
    pub perimeter_m: f64,
    pub height_m: f64,
    pub volume_m3: f64,
    pub tag_label: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioRoomScheduleResponse {
    pub rooms: Vec<RoomScheduleRowDto>,
    pub total_rooms: usize,
    pub total_area_m2: f64,
    pub total_volume_m3: f64,
}

fn round4(v: f64) -> f64 {
    let r = (v * 10_000.0).round() / 10_000.0;
    if r == 0.0 { 0.0 } else { r }
}

fn validate_prefix(raw: Option<&str>) -> Result<String, (StatusCode, String)> {
    let s = raw.unwrap_or("Room").trim();
    if s.is_empty() || s.chars().count() > 32 || s.chars().any(|c| c.is_control()) {
        return Err((StatusCode::BAD_REQUEST, "name_prefix must be 1..=32 printable non-control characters".to_string()));
    }
    Ok(s.to_string())
}

fn dist_point_to_segment_2d(p: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
    let ab = [b[0] - a[0], b[1] - a[1]];
    let len2 = ab[0] * ab[0] + ab[1] * ab[1];
    if len2 <= 1e-12 {
        return (p[0] - a[0]).hypot(p[1] - a[1]);
    }
    let t = (((p[0] - a[0]) * ab[0] + (p[1] - a[1]) * ab[1]) / len2).clamp(0.0, 1.0);
    let proj = [a[0] + t * ab[0], a[1] + t * ab[1]];
    (p[0] - proj[0]).hypot(p[1] - proj[1])
}

fn point_in_polygon_2d(pt: [f64; 2], poly: &[[f64; 2]]) -> bool {
    let n = poly.len();
    if n < 3 {
        return false;
    }
    let mut inside = false;
    for i in 0..n {
        let a = poly[i];
        let b = poly[(i + 1) % n];
        if dist_point_to_segment_2d(pt, a, b) <= 0.02 {
            return true;
        }
        let cond = (a[1] > pt[1]) != (b[1] > pt[1]);
        if cond {
            let x_int = a[0] + (pt[1] - a[1]) * (b[0] - a[0]) / (b[1] - a[1]);
            if pt[0] < x_int {
                inside = !inside;
            }
        }
    }
    inside
}

fn walls_levels_fingerprint(w: &RvtWriter, cat: &StudioCatalog) -> u64 {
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
        if matches!(el.category, CategoryId::Wall | CategoryId::Room | CategoryId::Door | CategoryId::Window) {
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

fn next_room_mark_number(w: &RvtWriter, cat: &StudioCatalog) -> usize {
    let mut max_num: usize = 100;
    for el in &w.elements {
        if el.placed
            && el.category == CategoryId::Room
            && let Some(m) = cat.element_meta.get(&el.id)
            && let Some(num_str) = m.mark.strip_prefix("RM-")
            && let Ok(n) = num_str.parse::<usize>()
        {
            max_num = max_num.max(n);
        }
    }
    max_num.saturating_add(1)
}

#[derive(Clone)]
struct WallSeg {
    wall_id: u32,
    p0: [f64; 2],
    p1: [f64; 2],
    height_m: f64,
}

fn wall_centerline(w: &RvtWriter, cat: &StudioCatalog, el: &ElementSpec) -> Option<WallSeg> {
    let min_x = ft_to_m(el.bbox.min[0]);
    let min_y = ft_to_m(el.bbox.min[1]);
    let min_z = ft_to_m(el.bbox.min[2]);
    let max_x = ft_to_m(el.bbox.max[0]);
    let max_y = ft_to_m(el.bbox.max[1]);
    let max_z = ft_to_m(el.bbox.max[2]);
    if ![min_x, min_y, min_z, max_x, max_y, max_z].iter().all(|v| v.is_finite()) {
        return None;
    }
    let wx = max_x - min_x;
    let wy = max_y - min_y;
    let wz = (max_z - min_z).max(0.5);
    let cx = 0.5 * (min_x + max_x);
    let cy = 0.5 * (min_y + max_y);
    let yaw = resolve_element_yaw_rad(w, cat, el.id);
    if !yaw.is_finite() {
        return None;
    }
    let yaw_mod = yaw.rem_euclid(std::f64::consts::PI);
    let is_horizontal_cardinal = yaw_mod < 1e-4 || (std::f64::consts::PI - yaw_mod) < 1e-4;
    let is_vertical_cardinal = (yaw_mod - std::f64::consts::FRAC_PI_2).abs() < 1e-4;
    let (p0, p1) = if is_horizontal_cardinal {
        if wx >= wy { ([min_x, cy], [max_x, cy]) } else { ([cx, min_y], [cx, max_y]) }
    } else if is_vertical_cardinal {
        if wy >= wx {
            // World-aligned vertical wall AABB (e.g. revcraft_create_wall_layout or post-thickness-sync)
            ([cx, min_y], [cx, max_y])
        } else {
            // Unrotated local OBB rotated 90 deg by yaw
            ([cx, cy - 0.5 * wx], [cx, cy + 0.5 * wx])
        }
    } else {
        // Oblique wall: check if WallLayout recorded exact length L=..m in comments, else use OBB extent
        let layout_half = cat.element_meta.get(&el.id).and_then(|m| {
            let rest = m.comments.strip_prefix("WallLayout: L=")?;
            let len_str = rest.split('m').next()?;
            let l: f64 = len_str.parse().ok()?;
            if l.is_finite() && l > 0.05 { Some(0.5 * l) } else { None }
        });
        let (half, ang) = if let Some(h) = layout_half {
            (h, yaw_mod)
        } else {
            let c = yaw_mod.cos().abs();
            let s = yaw_mod.sin().abs();
            let det = (c * c - s * s).abs();
            let len = if wy > wx || (det > 1e-4 && wy > 0.35 * wx) {
                if det > 1e-4 {
                    ((wx * c - wy * s).abs() / det).clamp(0.05, wx.hypot(wy))
                } else {
                    let t_est = 0.20_f64.min(0.25 * wx.min(wy));
                    (wx.max(wy) * std::f64::consts::SQRT_2 - t_est).max(0.05)
                }
            } else {
                wx
            };
            (0.5 * len, yaw_mod)
        };
        let dx = half * ang.cos();
        let dy = half * ang.sin();
        ([cx - dx, cy - dy], [cx + dx, cy + dy])
    };
    if (p1[0] - p0[0]).hypot(p1[1] - p0[1]) < 0.05 {
        return None;
    }
    Some(WallSeg { wall_id: el.id, p0, p1, height_m: wz })
}

/// Pure-Rust 2D planar subdivision face extractor for closed wall loops on a single level.
fn detect_rooms_for_level(
    w: &RvtWriter,
    cat: &StudioCatalog,
    level: &LevelSpec,
    next_level_elev_m: Option<f64>,
    snap_tol_m: f64,
    min_area_m2: f64,
    name_prefix: &str,
) -> Vec<DetectedRoomDto> {
    let level_z = ft_to_m(level.elevation_feet);
    if !level_z.is_finite() {
        return Vec::new();
    }
    let mut segs: Vec<WallSeg> = w
        .elements
        .iter()
        .filter(|e| e.placed && e.category == CategoryId::Wall && element_belongs_to_level(w, e, cat, level))
        .filter_map(|e| wall_centerline(w, cat, e))
        .collect();
    segs.truncate(MAX_WALL_SEGMENTS);
    if segs.len() < 3 {
        return Vec::new();
    }

    // 1. Collect split parameters along each wall segment from pairwise intersections (with endpoint extension snap_tol_m)
    //    and collinear/overlapping endpoint projections, bounded by MAX_INTERSECTION_SPLITS.
    let mut split_pts: Vec<Vec<(f64, [f64; 2])>> = segs.iter().map(|s| vec![(0.0, s.p0), (1.0, s.p1)]).collect();
    let mut total_splits = 0usize;
    'outer: for i in 0..segs.len() {
        let a0 = segs[i].p0;
        let r = [segs[i].p1[0] - a0[0], segs[i].p1[1] - a0[1]];
        let r_len = r[0].hypot(r[1]);
        if r_len <= 1e-9 {
            continue;
        }
        let ext_t = snap_tol_m / r_len;
        for j in (i + 1)..segs.len() {
            if total_splits >= MAX_INTERSECTION_SPLITS {
                break 'outer;
            }
            let b0 = segs[j].p0;
            let s = [segs[j].p1[0] - b0[0], segs[j].p1[1] - b0[1]];
            let s_len = s[0].hypot(s[1]);
            if s_len <= 1e-9 {
                continue;
            }
            let ext_u = snap_tol_m / s_len;
            let denom = r[0] * s[1] - r[1] * s[0];
            if !denom.is_finite() || denom.abs() <= 1e-9 * r_len * s_len {
                // Nearly collinear/parallel: node overlapping endpoints within snap_tol_m
                for &(ep, target_idx, base, dir, dir_len, ext) in &[
                    (segs[j].p0, i, a0, r, r_len, ext_t),
                    (segs[j].p1, i, a0, r, r_len, ext_t),
                    (segs[i].p0, j, b0, s, s_len, ext_u),
                    (segs[i].p1, j, b0, s, s_len, ext_u),
                ] {
                    let perp = ((ep[0] - base[0]) * dir[1] - (ep[1] - base[1]) * dir[0]).abs() / dir_len;
                    if perp <= snap_tol_m {
                        let proj_t = ((ep[0] - base[0]) * dir[0] + (ep[1] - base[1]) * dir[1]) / (dir_len * dir_len);
                        if proj_t >= -ext && proj_t <= 1.0 + ext {
                            let p_on = [base[0] + proj_t * dir[0], base[1] + proj_t * dir[1]];
                            if p_on[0].is_finite() && p_on[1].is_finite() {
                                split_pts[target_idx].push((proj_t, p_on));
                                total_splits += 1;
                            }
                        }
                    }
                }
                continue;
            }
            let qp = [b0[0] - a0[0], b0[1] - a0[1]];
            let t = (qp[0] * s[1] - qp[1] * s[0]) / denom;
            let u = (qp[0] * r[1] - qp[1] * r[0]) / denom;
            if t >= -ext_t && t <= 1.0 + ext_t && u >= -ext_u && u <= 1.0 + ext_u {
                let ix = a0[0] + t * r[0];
                let iy = a0[1] + t * r[1];
                if ix.is_finite() && iy.is_finite() {
                    split_pts[i].push((t, [ix, iy]));
                    split_pts[j].push((u, [ix, iy]));
                    total_splits += 1;
                }
            }
        }
    }

    // 2. Snap points within snap_tol_m into canonical vertex IDs.
    let mut verts: Vec<[f64; 2]> = Vec::new();
    let mut intern_vertex = |pt: [f64; 2]| -> usize {
        for (idx, existing) in verts.iter().enumerate() {
            if (existing[0] - pt[0]).hypot(existing[1] - pt[1]) <= snap_tol_m {
                return idx;
            }
        }
        verts.push(pt);
        verts.len() - 1
    };

    // Map undirected edge (min(u,v), max(u,v)) -> set of wall IDs & heights
    let mut edge_walls: BTreeMap<(usize, usize), Vec<(u32, f64)>> = BTreeMap::new();
    for (seg_idx, pts) in split_pts.iter_mut().enumerate() {
        pts.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut prev_v = intern_vertex(pts[0].1);
        for &(_, pt) in pts.iter().skip(1) {
            let cur_v = intern_vertex(pt);
            if cur_v != prev_v {
                let key = if prev_v < cur_v { (prev_v, cur_v) } else { (cur_v, prev_v) };
                edge_walls.entry(key).or_default().push((segs[seg_idx].wall_id, segs[seg_idx].height_m));
                prev_v = cur_v;
            }
        }
    }

    // 3. Iteratively prune dangling degree-1 spurs so only closed loops remain.
    loop {
        let mut deg: BTreeMap<usize, usize> = BTreeMap::new();
        for &(u, v) in edge_walls.keys() {
            *deg.entry(u).or_insert(0) += 1;
            *deg.entry(v).or_insert(0) += 1;
        }
        let before = edge_walls.len();
        edge_walls.retain(|&(u, v), _| deg.get(&u).copied().unwrap_or(0) >= 2 && deg.get(&v).copied().unwrap_or(0) >= 2);
        if edge_walls.len() == before {
            break;
        }
    }
    if edge_walls.len() < 3 {
        return Vec::new();
    }

    // 4. Build directed half-edges and sort outgoing half-edges at each vertex by angle ascending.
    let mut half_edges: Vec<(usize, usize)> = Vec::with_capacity(edge_walls.len() * 2);
    let mut outgoing: BTreeMap<usize, Vec<(f64, usize)>> = BTreeMap::new();
    for &(u, v) in edge_walls.keys() {
        let h_uv = half_edges.len();
        half_edges.push((u, v));
        let h_vu = half_edges.len();
        half_edges.push((v, u));
        let ang_uv = (verts[v][1] - verts[u][1]).atan2(verts[v][0] - verts[u][0]);
        let ang_vu = (verts[u][1] - verts[v][1]).atan2(verts[u][0] - verts[v][0]);
        outgoing.entry(u).or_default().push((ang_uv, h_uv));
        outgoing.entry(v).or_default().push((ang_vu, h_vu));
    }
    for list in outgoing.values_mut() {
        list.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    }

    // 5. Trace minimal CCW elementary faces (next half-edge = predecessor of twin in CCW order at target vertex).
    let mut visited = vec![false; half_edges.len()];
    let mut raw_rooms: Vec<DetectedRoomDto> = Vec::new();

    for start_h in 0..half_edges.len() {
        if visited[start_h] {
            continue;
        }
        let mut cur_h = start_h;
        let mut face_verts: Vec<usize> = Vec::new();
        let mut face_edges: Vec<(usize, usize)> = Vec::new();
        let mut closed = false;

        for _ in 0..=half_edges.len() {
            if visited[cur_h] {
                closed = cur_h == start_h;
                break;
            }
            visited[cur_h] = true;
            let (u, v) = half_edges[cur_h];
            face_verts.push(u);
            face_edges.push(if u < v { (u, v) } else { (v, u) });
            let twin_h = cur_h ^ 1;
            let Some(adj) = outgoing.get(&v) else {
                break;
            };
            let Some(pos) = adj.iter().position(|&(_, hid)| hid == twin_h) else {
                break;
            };
            // Turning sharpest left (minimal interior CCW face) takes the previous entry cyclically from twin.
            let next_pos = if pos == 0 { adj.len() - 1 } else { pos - 1 };
            cur_h = adj[next_pos].1;
        }

        if !closed || face_verts.len() < 3 {
            continue;
        }

        // Shoelace signed area, perimeter, and area-weighted centroid
        let n = face_verts.len();
        let mut area2 = 0.0_f64;
        let mut cx_acc = 0.0_f64;
        let mut cy_acc = 0.0_f64;
        let mut perim = 0.0_f64;
        let mut min_x = f64::INFINITY;
        let mut min_y = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut max_y = f64::NEG_INFINITY;
        let mut poly: Vec<[f64; 2]> = Vec::with_capacity(n);

        for i in 0..n {
            let p = verts[face_verts[i]];
            let q = verts[face_verts[(i + 1) % n]];
            poly.push([round4(p[0]), round4(p[1])]);
            min_x = min_x.min(p[0]);
            min_y = min_y.min(p[1]);
            max_x = max_x.max(p[0]);
            max_y = max_y.max(p[1]);
            let cross = p[0] * q[1] - q[0] * p[1];
            area2 += cross;
            cx_acc += (p[0] + q[0]) * cross;
            cy_acc += (p[1] + q[1]) * cross;
            perim += (q[0] - p[0]).hypot(q[1] - p[1]);
        }

        let signed_area = 0.5 * area2;
        if !signed_area.is_finite() || signed_area < min_area_m2 {
            continue;
        }
        let cx = cx_acc / (3.0 * area2);
        let cy = cy_acc / (3.0 * area2);
        if !cx.is_finite() || !cy.is_finite() {
            continue;
        }

        let mut wall_ids: BTreeSet<u32> = BTreeSet::new();
        let mut wall_height_sum = 0.0_f64;
        let mut wall_height_cnt = 0usize;
        for ek in &face_edges {
            if let Some(ws) = edge_walls.get(ek) {
                for &(wid, wh) in ws {
                    if wall_ids.insert(wid) {
                        wall_height_sum += wh;
                        wall_height_cnt += 1;
                    }
                }
            }
        }
        let avg_wall_h = if wall_height_cnt > 0 { wall_height_sum / wall_height_cnt as f64 } else { 3.0 };
        let height_m = next_level_elev_m
            .and_then(|next_z| {
                let dz = next_z - level_z;
                if (1.5..=20.0).contains(&dz) { Some(dz) } else { None }
            })
            .unwrap_or(avg_wall_h)
            .clamp(0.5, 50.0);

        let mut door_count = 0usize;
        let mut window_count = 0usize;
        for el in &w.elements {
            if !el.placed {
                continue;
            }
            let hosted_on_boundary = cat.element_meta.get(&el.id).and_then(|m| m.host_wall_id).is_some_and(|hw| wall_ids.contains(&hw));
            if hosted_on_boundary {
                let oc =
                    [0.5 * (ft_to_m(el.bbox.min[0]) + ft_to_m(el.bbox.max[0])), 0.5 * (ft_to_m(el.bbox.min[1]) + ft_to_m(el.bbox.max[1]))];
                let near_face_edge = (0..n).any(|idx| {
                    let p = verts[face_verts[idx]];
                    let q = verts[face_verts[(idx + 1) % n]];
                    dist_point_to_segment_2d(oc, p, q) <= 0.5
                });
                if near_face_edge {
                    match el.category {
                        CategoryId::Door => door_count += 1,
                        CategoryId::Window => window_count += 1,
                        _ => {}
                    }
                }
            }
        }

        raw_rooms.push(DetectedRoomDto {
            index: 0,
            level_id: level.id,
            level_name: level.name.clone(),
            name: String::new(),
            polygon_m: poly,
            centroid_m: [round4(cx), round4(cy)],
            bbox_min_m: [round4(min_x), round4(min_y), round4(level_z)],
            bbox_max_m: [round4(max_x), round4(max_y), round4(level_z + height_m)],
            area_m2: round4(signed_area),
            perimeter_m: round4(perim),
            height_m: round4(height_m),
            volume_m3: round4(signed_area * height_m),
            bounding_wall_ids: wall_ids.into_iter().collect(),
            door_count,
            window_count,
        });
    }

    raw_rooms.sort_by(|a, b| a.centroid_m[1].total_cmp(&b.centroid_m[1]).then_with(|| a.centroid_m[0].total_cmp(&b.centroid_m[0])));
    raw_rooms.truncate(MAX_DETECTED_ROOMS);
    for (idx, r) in raw_rooms.iter_mut().enumerate() {
        r.index = idx + 1;
        r.name = format!("{name_prefix} {}", idx + 1);
    }
    raw_rooms
}

fn detect_rooms_on_snapshot(
    w: &RvtWriter,
    cat: &StudioCatalog,
    level_id_filter: Option<u32>,
    snap_tol_m: f64,
    min_area_m2: f64,
    name_prefix: &str,
) -> Result<Vec<DetectedRoomDto>, (StatusCode, String)> {
    let mut sorted_levels = w.levels.clone();
    sorted_levels.sort_by(|a, b| a.elevation_feet.total_cmp(&b.elevation_feet));

    let target_levels: Vec<LevelSpec> = if let Some(lid) = level_id_filter {
        let lvl = sorted_levels
            .iter()
            .find(|l| l.id == lid)
            .cloned()
            .ok_or_else(|| (StatusCode::NOT_FOUND, format!("level_id {lid} not found")))?;
        vec![lvl]
    } else {
        sorted_levels.clone()
    };

    let mut all = Vec::new();
    for lvl in &target_levels {
        let lvl_z = ft_to_m(lvl.elevation_feet);
        let next_z = sorted_levels.iter().map(|l| ft_to_m(l.elevation_feet)).find(|&z| z > lvl_z + 0.5);
        let mut rooms = detect_rooms_for_level(w, cat, lvl, next_z, snap_tol_m, min_area_m2, name_prefix);
        all.append(&mut rooms);
        if all.len() >= MAX_DETECTED_ROOMS {
            all.truncate(MAX_DETECTED_ROOMS);
            break;
        }
    }
    for (idx, r) in all.iter_mut().enumerate() {
        r.index = idx + 1;
        r.name = format!("{name_prefix} {}", idx + 1);
    }
    Ok(all)
}

/// HTTP handler for `POST /api/studio/rooms/detect` (`Viewer+` dry-run, `Editor+` apply).
pub(crate) async fn detect_studio_rooms(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<DetectRoomsRequest>,
) -> Result<(StatusCode, Json<StudioRoomDetectionResponse>), (StatusCode, String)> {
    let min_role = if req.apply { Role::Editor } else { Role::Viewer };
    let principal = require_studio_role(&state, &headers, min_role)?;
    let status = if req.apply { StatusCode::CREATED } else { StatusCode::OK };
    let resp = detect_studio_rooms_inner(&state, &principal.user, req).await?;
    Ok((status, Json(resp)))
}

pub(crate) async fn detect_studio_rooms_inner(
    state: &StudioState,
    actor: &str,
    req: DetectRoomsRequest,
) -> Result<StudioRoomDetectionResponse, (StatusCode, String)> {
    let snap_tol_m = req.snap_tol_m.unwrap_or(DEFAULT_SNAP_TOL_M);
    if !snap_tol_m.is_finite() || !(MIN_SNAP_TOL_M..=MAX_SNAP_TOL_M).contains(&snap_tol_m) {
        return Err((StatusCode::BAD_REQUEST, format!("snap_tol_m must be finite within [{MIN_SNAP_TOL_M}, {MAX_SNAP_TOL_M}]")));
    }
    let min_area_m2 = req.min_area_m2.unwrap_or(DEFAULT_MIN_ROOM_AREA_M2);
    if !min_area_m2.is_finite() || !(MIN_ROOM_AREA_M2..=MAX_ROOM_AREA_M2).contains(&min_area_m2) {
        return Err((StatusCode::BAD_REQUEST, format!("min_area_m2 must be finite within [{MIN_ROOM_AREA_M2}, {MAX_ROOM_AREA_M2}]")));
    }
    let name_prefix = validate_prefix(req.name_prefix.as_deref())?;

    // Snapshot under read locks, then drop before running planar graph detection in spawn_blocking.
    let (w_snap, cat_snap, snap_fp) = {
        let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
        let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
        let fp = walls_levels_fingerprint(&w, &cat);
        (w.clone(), cat.clone(), fp)
    };
    let level_filter = req.level_id;
    let prefix_clone = name_prefix.clone();
    let detected_rooms = tokio::task::spawn_blocking(move || {
        detect_rooms_on_snapshot(&w_snap, &cat_snap, level_filter, snap_tol_m, min_area_m2, &prefix_clone)
    })
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("room detection task failed: {e}")))??;

    let total_area_m2 = round4(detected_rooms.iter().map(|r| r.area_m2).sum());
    let total_volume_m3 = round4(detected_rooms.iter().map(|r| r.volume_m3).sum());

    if !req.apply {
        let (undo_depth, redo_depth) = {
            let hist = state.history.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
            (hist.undo_stack.len(), hist.redo_stack.len())
        };
        return Ok(StudioRoomDetectionResponse {
            detected_rooms,
            total_area_m2,
            total_volume_m3,
            applied: false,
            created_room_ids: Vec::new(),
            created_tag_ids: Vec::new(),
            undo_depth,
            redo_depth,
        });
    }

    // Apply atomically inside canonical writer -> history -> catalog lock order.
    let mut w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    ensure_workset_not_locked_by_other(state, actor, "Architecture")?;

    // Guard against TOCTOU concurrent wall/level/room edits during lock-free detection.
    if walls_levels_fingerprint(&w, &cat) != snap_fp {
        return Err((StatusCode::CONFLICT, "model walls or levels changed concurrently during room detection; please retry".to_string()));
    }

    // Deduplicate against already-placed Rooms on the same level using exact polygon containment when available.
    let mut to_create: Vec<&DetectedRoomDto> = Vec::new();
    for room in &detected_rooms {
        if !w.levels.iter().any(|l| l.id == room.level_id) {
            continue;
        }
        let already_exists = w.elements.iter().any(|e| {
            if !e.placed || e.category != CategoryId::Room {
                return false;
            }
            let same_level = e.refs.contains(&u64::from(room.level_id))
                || cat.element_meta.get(&e.id).is_some_and(|m| m.level_name.eq_ignore_ascii_case(&room.level_name));
            if !same_level {
                return false;
            }
            if let Some(geom) = cat.room_geometry.get(&e.id)
                && geom.polygon_m.len() >= 3
            {
                return point_in_polygon_2d(room.centroid_m, &geom.polygon_m);
            }
            let ex0 = ft_to_m(e.bbox.min[0]);
            let ey0 = ft_to_m(e.bbox.min[1]);
            let ex1 = ft_to_m(e.bbox.max[0]);
            let ey1 = ft_to_m(e.bbox.max[1]);
            room.centroid_m[0] >= ex0 - 0.05
                && room.centroid_m[0] <= ex1 + 0.05
                && room.centroid_m[1] >= ey0 - 0.05
                && room.centroid_m[1] <= ey1 + 0.05
        });
        if !already_exists {
            to_create.push(room);
        }
    }

    if w.elements.len().saturating_add(to_create.len()) > MAX_STUDIO_ELEMENTS {
        return Err((StatusCode::BAD_REQUEST, format!("creating rooms would exceed element cap (max {MAX_STUDIO_ELEMENTS})")));
    }

    // Pre-allocate IDs with checked_add(1) before mutating.
    let mut next_el_id = w.max_used_id().max(2000);
    let mut next_tag_id = next_el_id.saturating_add(u32::try_from(to_create.len()).unwrap_or(0)).max(8000);
    let mut allocated_ids: Vec<(u32, Option<u32>)> = Vec::with_capacity(to_create.len());
    for room in &to_create {
        next_el_id = next_el_id.checked_add(1).ok_or_else(|| (StatusCode::CONFLICT, "element ID space exhausted".to_string()))?;
        let plan_view_id = if req.auto_tag {
            w.views
                .iter()
                .find(|v| v.kind == ViewKind::FloorPlan && v.level_id == Some(room.level_id))
                .or_else(|| w.views.first())
                .map(|v| v.id)
        } else {
            None
        };
        let tag_id = if plan_view_id.is_some() {
            next_tag_id = next_tag_id.checked_add(1).ok_or_else(|| (StatusCode::CONFLICT, "tag ID space exhausted".to_string()))?;
            Some(next_tag_id)
        } else {
            None
        };
        allocated_ids.push((next_el_id, tag_id));
    }

    let mut added_elements = Vec::with_capacity(to_create.len());
    let mut added_phases = Vec::with_capacity(to_create.len());
    let mut added_meta = Vec::with_capacity(to_create.len());
    let mut added_room_geom = Vec::with_capacity(to_create.len());
    let mut added_tags = Vec::new();
    let mut created_room_ids = Vec::with_capacity(to_create.len());
    let mut created_tag_ids = Vec::new();
    let mut next_mark_num = next_room_mark_number(&w, &cat);

    for (idx, room) in to_create.iter().enumerate() {
        let (room_id, tag_id_opt) = allocated_ids[idx];
        let spec = ElementSpec {
            id: room_id,
            category: CategoryId::Room,
            placed: true,
            bbox: FeetBox {
                min: [m_to_ft(room.bbox_min_m[0]), m_to_ft(room.bbox_min_m[1]), m_to_ft(room.bbox_min_m[2])],
                max: [m_to_ft(room.bbox_max_m[0]), m_to_ft(room.bbox_max_m[1]), m_to_ft(room.bbox_max_m[2])],
            },
            refs: vec![u64::from(room.level_id)],
        };
        let ep = ElementPhaseSpec { element_id: room_id, created_phase_id: DEFAULT_PHASE_ID, demolished_phase_id: None };
        let mark = format!("RM-{:03}", next_mark_num);
        next_mark_num = next_mark_num.saturating_add(1);
        let meta = StudioElementMetadata {
            type_id: None,
            mark: mark.clone(),
            level_name: room.level_name.clone(),
            comments: room.name.clone(),
            unit_cost_override_usd: None,
            yaw_rad: None,
            host_wall_id: None,
        };
        let geom = StudioRoomGeometry {
            area_m2: room.area_m2,
            perimeter_m: room.perimeter_m,
            height_m: room.height_m,
            polygon_m: room.polygon_m.clone(),
        };

        w.elements.push(spec.clone());
        w.element_phases.push(ep);
        cat.element_meta.insert(room_id, meta.clone());
        cat.room_geometry.insert(room_id, geom.clone());
        added_elements.push(spec);
        added_phases.push(ep);
        added_meta.push((room_id, meta));
        added_room_geom.push((room_id, geom));
        created_room_ids.push(room_id);

        if let Some(tag_id) = tag_id_opt {
            let view_id = w
                .views
                .iter()
                .find(|v| v.kind == ViewKind::FloorPlan && v.level_id == Some(room.level_id))
                .or_else(|| w.views.first())
                .map(|v| v.id)
                .unwrap_or(501);
            let tag = AnnotationTagSpec {
                id: tag_id,
                view_id,
                host_element_id: room_id,
                tag_category: CategoryId::RoomTag,
                head_position_m: [room.centroid_m[0], room.centroid_m[1], room.bbox_min_m[2]],
                orientation: TagOrientation::Horizontal,
                has_leader: false,
                leader_style: TagLeaderStyle::AttachedEnd,
                leader_elbow_m: None,
                leader_end_m: None,
                label_text: format!("{mark} {}", room.name),
                partition_id: None,
            };
            w.annotation_tags.push(tag.clone());
            added_tags.push(tag);
            created_tag_ids.push(tag_id);
        }
    }

    if !added_elements.is_empty() {
        hist.push_undo(StudioCommand::RoomsDetected { added_elements, added_phases, added_meta, added_room_geom, added_tags });
    }
    let (undo_depth, redo_depth) = (hist.undo_stack.len(), hist.redo_stack.len());
    drop(cat);
    drop(hist);
    drop(w);

    if !created_room_ids.is_empty() {
        state.emit_studio_event(
            "rooms_detected",
            actor,
            created_room_ids.first().copied(),
            Some(format!("created {} rooms ({} tags)", created_room_ids.len(), created_tag_ids.len())),
        );
    }

    Ok(StudioRoomDetectionResponse {
        detected_rooms,
        total_area_m2,
        total_volume_m3,
        applied: true,
        created_room_ids,
        created_tag_ids,
        undo_depth,
        redo_depth,
    })
}

/// HTTP handler for `GET /api/studio/schedules/rooms` (`Viewer+`).
pub(crate) async fn get_studio_room_schedule(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<StudioRoomScheduleResponse>, (StatusCode, String)> {
    let _principal = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(get_studio_room_schedule_inner(&state)?))
}

pub(crate) fn get_studio_room_schedule_inner(state: &StudioState) -> Result<StudioRoomScheduleResponse, (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let mut rooms: Vec<RoomScheduleRowDto> = Vec::new();
    for el in &w.elements {
        if !el.placed || el.category != CategoryId::Room {
            continue;
        }
        let (area_m2, perimeter_m, height_m, volume_m3) = if let Some(geom) = cat.room_geometry.get(&el.id) {
            (round4(geom.area_m2), round4(geom.perimeter_m), round4(geom.height_m), round4(geom.area_m2 * geom.height_m))
        } else {
            let lx = (ft_to_m(el.bbox.max[0]) - ft_to_m(el.bbox.min[0])).max(0.0);
            let ly = (ft_to_m(el.bbox.max[1]) - ft_to_m(el.bbox.min[1])).max(0.0);
            let lz = (ft_to_m(el.bbox.max[2]) - ft_to_m(el.bbox.min[2])).max(0.0);
            (round4(lx * ly), round4(2.0 * (lx + ly)), round4(lz), round4(lx * ly * lz))
        };
        let meta = cat.element_meta.get(&el.id);
        let mark = meta.map(|m| m.mark.clone()).unwrap_or_else(|| format!("RM-{}", el.id));
        let name = meta.filter(|m| !m.comments.is_empty()).map(|m| m.comments.clone()).unwrap_or_else(|| format!("Room {}", el.id));
        let level_name = meta
            .map(|m| m.level_name.clone())
            .or_else(|| el.refs.iter().find_map(|r| w.levels.iter().find(|l| u64::from(l.id) == *r).map(|l| l.name.clone())))
            .unwrap_or_else(|| "Level 1".to_string());
        let tag_label = w
            .annotation_tags
            .iter()
            .find(|t| t.tag_category == CategoryId::RoomTag && t.host_element_id == el.id)
            .map(|t| t.label_text.clone());

        rooms.push(RoomScheduleRowDto { room_id: el.id, mark, name, level_name, area_m2, perimeter_m, height_m, volume_m3, tag_label });
    }
    rooms.sort_by_key(|r| r.room_id);
    let total_rooms = rooms.len();
    let total_area_m2 = round4(rooms.iter().map(|r| r.area_m2).sum());
    let total_volume_m3 = round4(rooms.iter().map(|r| r.volume_m3).sum());
    Ok(StudioRoomScheduleResponse { rooms, total_rooms, total_area_m2, total_volume_m3 })
}
