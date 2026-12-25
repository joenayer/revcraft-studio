//! Analytic Hidden-Line Removal (HLR) for orthographic BIM sections & elevations.
//!
//! Pure-Rust BVH-accelerated 2D Cyrus-Beck segment-interval subtraction:
//! - Orthographic projection from arbitrary `SectionPlane` or standard `ViewPreset`
//!   (`North`, `South`, `East`, `West`, `SectionAA`).
//! - Exact section-plane triangle intersection producing closed `CutLoop` polylines.
//! - Edge classification (`CutContour`, `Boundary`, `Silhouette`, `Crease`).
//! - Deterministic `f64::total_cmp` ordering for byte-reproducible Vector PDF 1.7 sheets.

use super::{Aabb3, PolyMesh, Vec2, Vec3};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Orthographic section / elevation plane definition.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SectionPlane {
    pub name: String,
    pub origin: Vec3,
    /// Unit normal pointing toward the viewer (opposite to view direction).
    pub normal: Vec3,
    /// Hint for view-up axis (typically +Z).
    pub up: Vec3,
    /// Far clip depth behind `origin` along `-normal` (meters).
    pub cut_depth: f64,
}

impl SectionPlane {
    /// Orthonormal basis `(right, up, forward_to_viewer)` for orthographic projection.
    pub fn basis(&self) -> (Vec3, Vec3, Vec3) {
        let n = self.normal.normalize().unwrap_or(Vec3::new(0.0, -1.0, 0.0));
        let up_hint = if n.cross(self.up).length() > 1e-6 { self.up } else { Vec3::new(0.0, 1.0, 0.0) };
        let right = up_hint.cross(n).normalize().unwrap_or(Vec3::new(1.0, 0.0, 0.0));
        let up = n.cross(right).normalize().unwrap_or(Vec3::new(0.0, 0.0, 1.0));
        (right, up, n)
    }

    /// Projects a world point `p` to `(u, v, depth)` where `depth = (origin - p) · normal`
    /// is positive behind the cut plane (further from viewer) and 0 on the cut plane.
    pub fn project(&self, p: Vec3) -> (f64, f64, f64) {
        let (right, up, n) = self.basis();
        let d = p.minus(self.origin);
        let u = d.dot(right);
        let v = d.dot(up);
        let depth = -d.dot(n);
        (u, v, depth)
    }
}

/// Standard architectural elevation & section presets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ViewPreset {
    North,
    South,
    East,
    West,
    SectionAA,
}

impl ViewPreset {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "north" | "n" => Some(Self::North),
            "south" | "s" => Some(Self::South),
            "east" | "e" => Some(Self::East),
            "west" | "w" => Some(Self::West),
            "section-aa" | "section_aa" | "section" | "aa" => Some(Self::SectionAA),
            _ => None,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::North => "NORTH ELEVATION",
            Self::South => "SOUTH ELEVATION",
            Self::East => "EAST ELEVATION",
            Self::West => "WEST ELEVATION",
            Self::SectionAA => "SECTION A-A",
        }
    }

    /// Builds a `SectionPlane` framed around `bbox`.
    pub fn section_plane(self, bbox: Aabb3) -> SectionPlane {
        let c = bbox.center();
        let sz = bbox.size();
        let pad = sz.length().max(2.0) * 0.25;
        let depth = sz.length().max(4.0) + pad * 2.0;
        match self {
            Self::South => SectionPlane {
                name: self.label().to_string(),
                origin: Vec3::new(c.x, bbox.min.y - pad, bbox.min.z),
                normal: Vec3::new(0.0, -1.0, 0.0),
                up: Vec3::new(0.0, 0.0, 1.0),
                cut_depth: depth,
            },
            Self::North => SectionPlane {
                name: self.label().to_string(),
                origin: Vec3::new(c.x, bbox.max.y + pad, bbox.min.z),
                normal: Vec3::new(0.0, 1.0, 0.0),
                up: Vec3::new(0.0, 0.0, 1.0),
                cut_depth: depth,
            },
            Self::East => SectionPlane {
                name: self.label().to_string(),
                origin: Vec3::new(bbox.max.x + pad, c.y, bbox.min.z),
                normal: Vec3::new(1.0, 0.0, 0.0),
                up: Vec3::new(0.0, 0.0, 1.0),
                cut_depth: depth,
            },
            Self::West => SectionPlane {
                name: self.label().to_string(),
                origin: Vec3::new(bbox.min.x - pad, c.y, bbox.min.z),
                normal: Vec3::new(-1.0, 0.0, 0.0),
                up: Vec3::new(0.0, 0.0, 1.0),
                cut_depth: depth,
            },
            Self::SectionAA => SectionPlane {
                name: self.label().to_string(),
                origin: Vec3::new(c.x, c.y, bbox.min.z),
                normal: Vec3::new(0.0, -1.0, 0.0),
                up: Vec3::new(0.0, 0.0, 1.0),
                cut_depth: depth,
            },
        }
    }
}

/// Semantic edge classification for architectural lineweight assignment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum EdgeKind {
    CutContour,
    Boundary,
    Silhouette,
    Crease,
}

/// Handling of occluded segment intervals.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum VisibilityMode {
    CullHidden,
    KeepHiddenDashed,
}

/// Configuration for analytic HLR computation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HlrConfig {
    /// Dihedral angle threshold (degrees) for emitting crease edges.
    pub crease_angle_deg: f64,
    /// Depth bias (meters) to avoid self-occlusion against coplanar faces.
    pub depth_eps: f64,
    /// Whether hidden segments are culled or preserved as dashed.
    pub visibility: VisibilityMode,
    /// Whether to clip geometry in front of the section plane (`depth < 0`).
    pub clip_front: bool,
}

impl Default for HlrConfig {
    fn default() -> Self {
        Self { crease_angle_deg: 20.0, depth_eps: 1e-4, visibility: VisibilityMode::CullHidden, clip_front: true }
    }
}

/// A 2D projected edge segment in orthographic view `(u, v)` coordinates (meters).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectedSegment {
    pub a: Vec2,
    pub b: Vec2,
    pub kind: EdgeKind,
    pub visible: bool,
    pub depth: f64,
    pub element_tag: String,
}

/// A closed 2D section-cut polyline in view `(u, v)` coordinates for poché fill.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CutLoop {
    pub points: Vec<Vec2>,
    pub element_tag: String,
}

/// Complete analytic HLR output ready for PDF/SVG plotting.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HlrResult {
    pub view_name: String,
    pub segments: Vec<ProjectedSegment>,
    pub cut_loops: Vec<CutLoop>,
    pub min_uv: Vec2,
    pub max_uv: Vec2,
}

#[derive(Debug, Clone, Copy)]
struct Tri2D {
    p: [Vec2; 3],
    z: [f64; 3],
    min: Vec2,
    max: Vec2,
    min_z: f64,
    area2: f64,
}

/// Lightweight 2D BVH over front-facing occluder triangles.
#[derive(Debug)]
struct BvhNode {
    min: Vec2,
    max: Vec2,
    left: Option<usize>,
    right: Option<usize>,
    tris: Vec<usize>,
}

struct Bvh2D {
    nodes: Vec<BvhNode>,
}

impl Bvh2D {
    fn build(tris: &[Tri2D]) -> Self {
        let mut bvh = Self { nodes: Vec::new() };
        if !tris.is_empty() {
            let indices: Vec<usize> = (0..tris.len()).collect();
            bvh.build_node(tris, indices, 0);
        }
        bvh
    }

    fn build_node(&mut self, tris: &[Tri2D], mut indices: Vec<usize>, depth: usize) -> usize {
        let (mut min_u, mut min_v) = (f64::INFINITY, f64::INFINITY);
        let (mut max_u, mut max_v) = (f64::NEG_INFINITY, f64::NEG_INFINITY);
        for &i in &indices {
            min_u = min_u.min(tris[i].min.x);
            min_v = min_v.min(tris[i].min.y);
            max_u = max_u.max(tris[i].max.x);
            max_v = max_v.max(tris[i].max.y);
        }
        let idx = self.nodes.len();
        self.nodes.push(BvhNode { min: Vec2::new(min_u, min_v), max: Vec2::new(max_u, max_v), left: None, right: None, tris: Vec::new() });

        if indices.len() <= 8 || depth >= 16 {
            self.nodes[idx].tris = indices;
            return idx;
        }

        let split_u = (max_u - min_u) >= (max_v - min_v);
        indices.sort_by(|&a, &b| {
            let ca = if split_u { 0.5 * (tris[a].min.x + tris[a].max.x) } else { 0.5 * (tris[a].min.y + tris[a].max.y) };
            let cb = if split_u { 0.5 * (tris[b].min.x + tris[b].max.x) } else { 0.5 * (tris[b].min.y + tris[b].max.y) };
            ca.total_cmp(&cb)
        });
        let mid = indices.len() / 2;
        let right_idx = indices.split_off(mid);
        let left_node = self.build_node(tris, indices, depth + 1);
        let right_node = self.build_node(tris, right_idx, depth + 1);
        self.nodes[idx].left = Some(left_node);
        self.nodes[idx].right = Some(right_node);
        idx
    }

    fn query_aabb(&self, min: Vec2, max: Vec2, out: &mut Vec<usize>) {
        if self.nodes.is_empty() {
            return;
        }
        let mut stack = vec![0usize];
        while let Some(ni) = stack.pop() {
            let node = &self.nodes[ni];
            if node.max.x < min.x || node.min.x > max.x || node.max.y < min.y || node.min.y > max.y {
                continue;
            }
            if !node.tris.is_empty() {
                out.extend_from_slice(&node.tris);
            }
            if let Some(l) = node.left {
                stack.push(l);
            }
            if let Some(r) = node.right {
                stack.push(r);
            }
        }
    }
}

/// Extracts closed 2D cut loops where `mesh` intersects `plane`.
pub fn extract_section_loops(mesh: &PolyMesh, plane: &SectionPlane, element_tag: &str) -> Vec<CutLoop> {
    let mut raw_segs: Vec<(Vec2, Vec2)> = Vec::new();
    let eps = 1e-7;

    for &[i0, i1, i2] in &mesh.triangles {
        let (Some(&v0), Some(&v1), Some(&v2)) =
            (mesh.vertices.get(i0 as usize), mesh.vertices.get(i1 as usize), mesh.vertices.get(i2 as usize))
        else {
            continue;
        };
        let p = [plane.project(v0), plane.project(v1), plane.project(v2)];
        let d = [p[0].2, p[1].2, p[2].2];
        let mut hits: Vec<Vec2> = Vec::with_capacity(2);
        for &(a, b) in &[(0usize, 1usize), (1, 2), (2, 0)] {
            let da = d[a];
            let db = d[b];
            if (da.abs() <= eps) && (db.abs() <= eps) {
                continue;
            }
            if (da <= 0.0 && db > 0.0) || (da > 0.0 && db <= 0.0) {
                let t = da / (da - db);
                let u = p[a].0 + t * (p[b].0 - p[a].0);
                let v = p[a].1 + t * (p[b].1 - p[a].1);
                let pt = Vec2::new(u, v);
                if hits.iter().all(|h| h.distance(pt) > 1e-6) {
                    hits.push(pt);
                }
            }
        }
        if hits.len() == 2 && hits[0].distance(hits[1]) > 1e-5 {
            raw_segs.push((hits[0], hits[1]));
        }
    }

    if raw_segs.is_empty() {
        return Vec::new();
    }

    // Chain unordered segments into polylines/loops
    let mut used = vec![false; raw_segs.len()];
    let mut loops = Vec::new();
    let snap = 2e-4;

    for start_idx in 0..raw_segs.len() {
        if used[start_idx] {
            continue;
        }
        used[start_idx] = true;
        let mut chain = vec![raw_segs[start_idx].0, raw_segs[start_idx].1];
        while let Some(&tail) = chain.last() {
            let mut found = None;
            for (j, &(a, b)) in raw_segs.iter().enumerate() {
                if used[j] {
                    continue;
                }
                if a.distance(tail) <= snap {
                    found = Some((j, b));
                    break;
                }
                if b.distance(tail) <= snap {
                    found = Some((j, a));
                    break;
                }
            }
            if let Some((j, next_pt)) = found {
                used[j] = true;
                if next_pt.distance(chain[0]) <= snap {
                    break;
                }
                chain.push(next_pt);
            } else {
                break;
            }
        }
        if chain.len() >= 3 {
            loops.push(CutLoop { points: chain, element_tag: element_tag.to_string() });
        }
    }

    loops
}

/// Computes analytic Hidden-Line Removal for a scene of tagged `(tag, mesh)` solids.
pub fn compute_hlr(meshes: &[(String, &PolyMesh)], plane: &SectionPlane, cfg: &HlrConfig) -> HlrResult {
    let (_, _, view_n) = plane.basis();
    let crease_cos = cfg.crease_angle_deg.to_radians().cos();

    let mut occluders: Vec<Tri2D> = Vec::new();
    let mut candidate_edges: Vec<(Vec2, f64, Vec2, f64, EdgeKind, String)> = Vec::new();
    let mut cut_loops: Vec<CutLoop> = Vec::new();

    for (tag, mesh) in meshes {
        // 1. Cut loops if clipping at section plane
        if cfg.clip_front {
            let loops = extract_section_loops(mesh, plane, tag);
            for cl in &loops {
                for w in 0..cl.points.len() {
                    let a = cl.points[w];
                    let b = cl.points[(w + 1) % cl.points.len()];
                    candidate_edges.push((a, 0.0, b, 0.0, EdgeKind::CutContour, tag.clone()));
                }
            }
            cut_loops.extend(loops);
        }

        // 2. Per-triangle normal, facing, and clipped projection
        let mut tri_normals: Vec<Vec3> = Vec::with_capacity(mesh.triangles.len());
        let mut tri_front: Vec<bool> = Vec::with_capacity(mesh.triangles.len());
        let mut edge_adj: BTreeMap<(u32, u32), Vec<usize>> = BTreeMap::new();

        for (ti, &[i0, i1, i2]) in mesh.triangles.iter().enumerate() {
            let (Some(&v0), Some(&v1), Some(&v2)) =
                (mesh.vertices.get(i0 as usize), mesh.vertices.get(i1 as usize), mesh.vertices.get(i2 as usize))
            else {
                tri_normals.push(Vec3::ZERO);
                tri_front.push(false);
                continue;
            };
            let n = v1.minus(v0).cross(v2.minus(v0)).normalize().unwrap_or(Vec3::ZERO);
            let front = n.dot(view_n) > 1e-7;
            tri_normals.push(n);
            tri_front.push(front);

            for &(a, b) in &[(i0, i1), (i1, i2), (i2, i0)] {
                let key = if a < b { (a, b) } else { (b, a) };
                edge_adj.entry(key).or_default().push(ti);
            }

            if front {
                let p = [plane.project(v0), plane.project(v1), plane.project(v2)];
                let clipped = if cfg.clip_front { clip_tri_behind_plane(p, plane.cut_depth) } else { vec![p] };
                for ct in clipped {
                    let p0 = Vec2::new(ct[0].0, ct[0].1);
                    let p1 = Vec2::new(ct[1].0, ct[1].1);
                    let p2 = Vec2::new(ct[2].0, ct[2].1);
                    let area2 = p1.minus(p0).cross(p2.minus(p0));
                    if area2.abs() <= 1e-10 {
                        continue;
                    }
                    // Ensure CCW in 2D for Cyrus-Beck half-plane clipping
                    let (p_ccw, z_ccw, a2) = if area2 > 0.0 {
                        ([p0, p1, p2], [ct[0].2, ct[1].2, ct[2].2], area2)
                    } else {
                        ([p0, p2, p1], [ct[0].2, ct[2].2, ct[1].2], -area2)
                    };
                    let min = Vec2::new(p_ccw[0].x.min(p_ccw[1].x).min(p_ccw[2].x), p_ccw[0].y.min(p_ccw[1].y).min(p_ccw[2].y));
                    let max = Vec2::new(p_ccw[0].x.max(p_ccw[1].x).max(p_ccw[2].x), p_ccw[0].y.max(p_ccw[1].y).max(p_ccw[2].y));
                    let min_z = z_ccw[0].min(z_ccw[1]).min(z_ccw[2]);
                    occluders.push(Tri2D { p: p_ccw, z: z_ccw, min, max, min_z, area2: a2 });
                }
            }
        }

        // 3. Classify topological edges
        for ((a, b), tris) in edge_adj {
            let kind = match tris.as_slice() {
                [t0] => {
                    if tri_front[*t0] {
                        Some(EdgeKind::Boundary)
                    } else {
                        None
                    }
                }
                [t0, t1] => {
                    let f0 = tri_front[*t0];
                    let f1 = tri_front[*t1];
                    if f0 != f1 {
                        Some(EdgeKind::Silhouette)
                    } else if f0 && tri_normals[*t0].dot(tri_normals[*t1]) < crease_cos {
                        Some(EdgeKind::Crease)
                    } else {
                        None
                    }
                }
                _ => Some(EdgeKind::Crease),
            };
            let Some(kind) = kind else {
                continue;
            };
            let (Some(&va), Some(&vb)) = (mesh.vertices.get(a as usize), mesh.vertices.get(b as usize)) else {
                continue;
            };
            let pa = plane.project(va);
            let pb = plane.project(vb);
            let clipped = if cfg.clip_front { clip_seg_depth(pa, pb, 0.0, plane.cut_depth) } else { Some((pa, pb)) };
            if let Some((ca, cb)) = clipped {
                let p0 = Vec2::new(ca.0, ca.1);
                let p1 = Vec2::new(cb.0, cb.1);
                if p0.distance(p1) > 1e-5 {
                    candidate_edges.push((p0, ca.2, p1, cb.2, kind, tag.clone()));
                }
            }
        }
    }

    // 4. BVH-accelerated 2D Cyrus-Beck occlusion interval subtraction
    let bvh = Bvh2D::build(&occluders);
    let mut segments: Vec<ProjectedSegment> = Vec::with_capacity(candidate_edges.len());
    let mut query_hits: Vec<usize> = Vec::new();
    let mut occ_intervals: Vec<(f64, f64)> = Vec::new();

    for (p0, z0, p1, z1, kind, tag) in candidate_edges {
        if kind == EdgeKind::CutContour {
            segments.push(ProjectedSegment { a: p0, b: p1, kind, visible: true, depth: 0.0, element_tag: tag });
            continue;
        }

        let seg_min = Vec2::new(p0.x.min(p1.x), p0.y.min(p1.y));
        let seg_max = Vec2::new(p0.x.max(p1.x), p0.y.max(p1.y));
        let seg_max_z = z0.max(z1);

        query_hits.clear();
        bvh.query_aabb(seg_min, seg_max, &mut query_hits);

        occ_intervals.clear();
        for &ti in &query_hits {
            let tri = &occluders[ti];
            if tri.min_z >= seg_max_z - cfg.depth_eps {
                continue;
            }
            if let Some((t_enter, t_exit)) = cyrus_beck_clip_2d(p0, p1, tri.p)
                && t_exit - t_enter > 1e-6
            {
                // Compare segment depth vs triangle depth at t_enter and t_exit
                let z_seg_0 = z0 + t_enter * (z1 - z0);
                let z_seg_1 = z0 + t_exit * (z1 - z0);
                let pt_0 = p0.plus(p1.minus(p0).scale(t_enter));
                let pt_1 = p0.plus(p1.minus(p0).scale(t_exit));
                let z_tri_0 = tri_depth_at(tri, pt_0);
                let z_tri_1 = tri_depth_at(tri, pt_1);

                // Occluded where z_tri + depth_eps < z_seg (smaller depth = closer to viewer)
                let d0 = z_seg_0 - z_tri_0 - cfg.depth_eps;
                let d1 = z_seg_1 - z_tri_1 - cfg.depth_eps;
                if d0 > 0.0 && d1 > 0.0 {
                    occ_intervals.push((t_enter, t_exit));
                } else if d0 > 0.0 && d1 <= 0.0 {
                    let frac = d0 / (d0 - d1);
                    let t_mid = t_enter + frac * (t_exit - t_enter);
                    if t_mid - t_enter > 1e-6 {
                        occ_intervals.push((t_enter, t_mid));
                    }
                } else if d0 <= 0.0 && d1 > 0.0 {
                    let frac = -d0 / (d1 - d0);
                    let t_mid = t_enter + frac * (t_exit - t_enter);
                    if t_exit - t_mid > 1e-6 {
                        occ_intervals.push((t_mid, t_exit));
                    }
                }
            }
        }

        // Merge occluded intervals and emit visible (and optionally hidden) sub-segments
        occ_intervals.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)));
        let mut merged: Vec<(f64, f64)> = Vec::new();
        for (s, e) in occ_intervals.drain(..) {
            if let Some(last) = merged.last_mut()
                && s <= last.1 + 1e-6
            {
                last.1 = last.1.max(e);
                continue;
            }
            merged.push((s, e));
        }

        let mut cursor = 0.0;
        let dir = p1.minus(p0);
        for (s, e) in merged {
            if s - cursor > 1e-5 {
                let a = p0.plus(dir.scale(cursor));
                let b = p0.plus(dir.scale(s));
                let z_mid = z0 + 0.5 * (cursor + s) * (z1 - z0);
                segments.push(ProjectedSegment { a, b, kind, visible: true, depth: z_mid, element_tag: tag.clone() });
            }
            if cfg.visibility == VisibilityMode::KeepHiddenDashed && e - s > 1e-5 {
                let a = p0.plus(dir.scale(s));
                let b = p0.plus(dir.scale(e));
                let z_mid = z0 + 0.5 * (s + e) * (z1 - z0);
                segments.push(ProjectedSegment { a, b, kind, visible: false, depth: z_mid, element_tag: tag.clone() });
            }
            cursor = cursor.max(e);
        }
        if 1.0 - cursor > 1e-5 {
            let a = p0.plus(dir.scale(cursor));
            let z_mid = z0 + 0.5 * (cursor + 1.0) * (z1 - z0);
            segments.push(ProjectedSegment { a, b: p1, kind, visible: true, depth: z_mid, element_tag: tag });
        }
    }

    // Deterministic output ordering
    segments.sort_by(|x, y| {
        x.visible
            .cmp(&y.visible)
            .then_with(|| x.kind.cmp(&y.kind))
            .then_with(|| x.a.x.total_cmp(&y.a.x))
            .then_with(|| x.a.y.total_cmp(&y.a.y))
            .then_with(|| x.b.x.total_cmp(&y.b.x))
            .then_with(|| x.b.y.total_cmp(&y.b.y))
    });

    let (mut min_u, mut min_v) = (f64::INFINITY, f64::INFINITY);
    let (mut max_u, mut max_v) = (f64::NEG_INFINITY, f64::NEG_INFINITY);
    for s in &segments {
        min_u = min_u.min(s.a.x).min(s.b.x);
        min_v = min_v.min(s.a.y).min(s.b.y);
        max_u = max_u.max(s.a.x).max(s.b.x);
        max_v = max_v.max(s.a.y).max(s.b.y);
    }
    if !min_u.is_finite() {
        min_u = 0.0;
        min_v = 0.0;
        max_u = 1.0;
        max_v = 1.0;
    }

    HlrResult { view_name: plane.name.clone(), segments, cut_loops, min_uv: Vec2::new(min_u, min_v), max_uv: Vec2::new(max_u, max_v) }
}

fn cyrus_beck_clip_2d(p0: Vec2, p1: Vec2, tri: [Vec2; 3]) -> Option<(f64, f64)> {
    let d = p1.minus(p0);
    let mut t0 = 0.0_f64;
    let mut t1 = 1.0_f64;

    for i in 0..3 {
        let a = tri[i];
        let b = tri[(i + 1) % 3];
        let edge = b.minus(a);
        // Inward normal for CCW triangle is (-edge.y, edge.x)
        let n_in = Vec2::new(-edge.y, edge.x);
        let num = n_in.dot(p0.minus(a));
        let den = n_in.dot(d);
        if den.abs() <= 1e-12 {
            if num < -1e-9 {
                return None;
            }
        } else {
            let t = -num / den;
            if den > 0.0 {
                t0 = t0.max(t);
            } else {
                t1 = t1.min(t);
            }
            if t0 > t1 {
                return None;
            }
        }
    }
    Some((t0, t1))
}

fn tri_depth_at(tri: &Tri2D, pt: Vec2) -> f64 {
    let v0 = tri.p[1].minus(tri.p[0]);
    let v1 = tri.p[2].minus(tri.p[0]);
    let v2 = pt.minus(tri.p[0]);
    let w1 = v2.cross(v1) / tri.area2;
    let w2 = v0.cross(v2) / tri.area2;
    let w0 = 1.0 - w1 - w2;
    w0 * tri.z[0] + w1 * tri.z[1] + w2 * tri.z[2]
}

type ProjPt = (f64, f64, f64);

fn clip_seg_depth(a: ProjPt, b: ProjPt, z_min: f64, z_max: f64) -> Option<(ProjPt, ProjPt)> {
    let mut t0 = 0.0_f64;
    let mut t1 = 1.0_f64;
    let dz = b.2 - a.2;
    for &(bound, keep_greater) in &[(z_min, true), (z_max, false)] {
        if dz.abs() <= 1e-12 {
            let ok = if keep_greater { a.2 >= bound } else { a.2 <= bound };
            if !ok {
                return None;
            }
        } else {
            let t = (bound - a.2) / dz;
            if (keep_greater && dz > 0.0) || (!keep_greater && dz < 0.0) {
                t0 = t0.max(t);
            } else {
                t1 = t1.min(t);
            }
            if t0 > t1 {
                return None;
            }
        }
    }
    let lerp = |t: f64| (a.0 + t * (b.0 - a.0), a.1 + t * (b.1 - a.1), a.2 + t * (b.2 - a.2));
    Some((lerp(t0), lerp(t1)))
}

fn clip_tri_behind_plane(tri: [(f64, f64, f64); 3], max_depth: f64) -> Vec<[(f64, f64, f64); 3]> {
    let mut poly: Vec<(f64, f64, f64)> = tri.to_vec();
    for &(bound, keep_ge) in &[(0.0_f64, true), (max_depth, false)] {
        if poly.is_empty() {
            break;
        }
        let mut next = Vec::with_capacity(poly.len() + 1);
        for i in 0..poly.len() {
            let cur = poly[i];
            let nxt = poly[(i + 1) % poly.len()];
            let cur_in = if keep_ge { cur.2 >= bound } else { cur.2 <= bound };
            let nxt_in = if keep_ge { nxt.2 >= bound } else { nxt.2 <= bound };
            if cur_in {
                next.push(cur);
            }
            if cur_in != nxt_in {
                let t = (bound - cur.2) / (nxt.2 - cur.2);
                next.push((cur.0 + t * (nxt.0 - cur.0), cur.1 + t * (nxt.1 - cur.1), bound));
            }
        }
        poly = next;
    }
    if poly.len() < 3 {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(poly.len() - 2);
    for i in 1..(poly.len() - 1) {
        out.push([poly[0], poly[i], poly[i + 1]]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hlr_culls_occluded_back_box_and_emits_section_cut_loop() {
        let front = PolyMesh::box_mesh(Vec3::new(0.0, 0.0, 0.0), Vec3::new(4.0, 1.0, 3.0), "front");
        let back = PolyMesh::box_mesh(Vec3::new(1.0, 2.0, 0.5), Vec3::new(3.0, 3.0, 2.5), "back");
        let bbox = front.invariants().bbox.unwrap().union(back.invariants().bbox.unwrap());

        // South elevation: front box completely occludes back box
        let elev_plane = ViewPreset::South.section_plane(bbox);
        let hlr = compute_hlr(&[("front".into(), &front), ("back".into(), &back)], &elev_plane, &HlrConfig::default());
        let back_visible = hlr.segments.iter().filter(|s| s.element_tag == "back" && s.visible).count();
        assert_eq!(back_visible, 0, "back box must be fully occluded in South elevation");
        assert!(hlr.segments.iter().any(|s| s.element_tag == "front" && s.visible));

        // KeepHiddenDashed retains back box as hidden dashed segments
        let hlr_dashed = compute_hlr(
            &[("front".into(), &front), ("back".into(), &back)],
            &elev_plane,
            &HlrConfig { visibility: VisibilityMode::KeepHiddenDashed, ..HlrConfig::default() },
        );
        assert!(hlr_dashed.segments.iter().any(|s| s.element_tag == "back" && !s.visible));

        // Section plane slicing through the front box at y = 0.5 produces a closed CutLoop
        let cut_plane = SectionPlane {
            name: "SECTION A-A".into(),
            origin: Vec3::new(2.0, 0.5, 0.0),
            normal: Vec3::new(0.0, -1.0, 0.0),
            up: Vec3::new(0.0, 0.0, 1.0),
            cut_depth: 10.0,
        };
        let sec = compute_hlr(&[("front".into(), &front)], &cut_plane, &HlrConfig::default());
        assert_eq!(sec.cut_loops.len(), 1);
        assert!(sec.cut_loops[0].points.len() >= 4);
    }
}
