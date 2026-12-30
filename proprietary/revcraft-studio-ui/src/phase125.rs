//! Phase 125: True 3D CSG Boolean Void Cutting in 3D Meshes.
//!
//! Pure-Rust (`#![forbid(unsafe_code)]`) BSP-tree CSG boolean subtraction (`A \ (V1 ∪ ... ∪ Vk)`)
//! with quantized vertex welding, T-junction edge resolution, centroid-fan collinear-safe
//! triangulation, 2-manifold & watertight half-edge verification, Euler characteristic / genus
//! diagnostics, Divergence Theorem volume/area integration, live WebGL2 3D viewport mesh streaming,
//! Phase 123 Parametric Family solid/void CSG inspection, 1-step Undo/Redo, zero-TOCTOU workset
//! lease 409 guards, and MCP tools 376-378 (`revcraft_csg_void_cut`, `revcraft_csg_void_reset`,
//! `revcraft_csg_mesh_inspect`).

use std::collections::{BTreeMap, HashMap, HashSet};

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use revcraft_cloud_workshare::Role;
use revcraft_rvt_writer::CategoryId;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::phase123::{ParametricFormKind, ParametricFormSpec};
use crate::{
    MAX_COORD_M, MAX_DIM_M, StudioCommand, StudioState, ensure_workset_not_locked_by_other, ft_to_m, require_studio_role,
    require_studio_role_with_member_role, resolve_element_yaw_rad_with_map, workset_for_category,
};

pub const MAX_VOIDS_PER_CUT: usize = 16;
pub const MAX_CSG_TRIANGLES: usize = 16_384;
pub const MAX_BSP_POLYGONS: usize = 32_768;
pub const MAX_CSG_MESHES_IN_CATALOG: usize = 256;
pub const MAX_CYLINDER_SEGMENTS: usize = 32;
pub const MAX_PRISM_VERTICES: usize = 32;
const MAX_BSP_DEPTH: usize = 48;
const COPLANAR_EPS: f64 = 1e-7;
const WELD_SCALE: f64 = 1_000_000.0; // 1e-6 m grid
const MIN_DIM_M: f64 = 0.002;
const MIN_TRI_AREA_M2: f64 = 1e-10;

// ---------------------------------------------------------------------------
// Persisted Catalog Record & DTOs
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CsgManifoldDiagnostics {
    pub watertight: bool,
    pub boundary_edges: usize,
    pub non_manifold_edges: usize,
    pub vertex_count: usize,
    pub edge_count: usize,
    pub triangle_count: usize,
    pub connected_components: usize,
    pub euler_characteristic: i64,
    pub genus: i64,
    pub gross_volume_m3: f64,
    pub void_cut_volume_m3: f64,
    pub net_volume_m3: f64,
    pub surface_area_m2: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StudioCsgVoidMeshRecord {
    pub element_id: u32,
    pub void_count: usize,
    pub source_bbox_min_m: [f64; 3],
    pub source_bbox_max_m: [f64; 3],
    pub source_yaw_rad: f64,
    pub triangles_m: Vec<[[f64; 3]; 3]>,
    pub manifold: CsgManifoldDiagnostics,
    /// Preserved Phase 125 user-authored void polygon sets (world meters) so Phase 126
    /// join / wall-attach recomputations never erase existing Phase 125 void cuts.
    #[serde(default)]
    pub user_void_poly_sets: Vec<Vec<Vec<[f64; 3]>>>,
}

impl StudioCsgVoidMeshRecord {
    pub(crate) fn matches_source(&self, min_m: [f64; 3], max_m: [f64; 3], yaw_rad: f64) -> bool {
        const TOL: f64 = 1e-5;
        let dyaw = (self.source_yaw_rad - yaw_rad).rem_euclid(std::f64::consts::TAU);
        let dyaw_min = dyaw.min(std::f64::consts::TAU - dyaw);
        dyaw_min <= TOL
            && (0..3).all(|i| (self.source_bbox_min_m[i] - min_m[i]).abs() <= TOL && (self.source_bbox_max_m[i] - max_m[i]).abs() <= TOL)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum CsgVoidPrimitiveSpec {
    Box {
        center_m: [f64; 3],
        size_m: [f64; 3],
        #[serde(default)]
        yaw_deg: f64,
    },
    Cylinder {
        center_m: [f64; 3],
        radius_m: f64,
        length_m: f64,
        #[serde(default = "default_cyl_axis")]
        axis: String,
        #[serde(default = "default_cyl_segments")]
        segments: usize,
    },
    Prism {
        profile_xy_m: Vec<[f64; 2]>,
        z_min_m: f64,
        z_max_m: f64,
    },
}

fn default_cyl_axis() -> String {
    "y".to_string()
}

fn default_cyl_segments() -> usize {
    16
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CsgSolidBoxInput {
    pub min_m: [f64; 3],
    pub max_m: [f64; 3],
    #[serde(default)]
    pub yaw_deg: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CsgVoidCutRequest {
    pub target_element_id: u32,
    #[serde(default)]
    pub voids: Vec<CsgVoidPrimitiveSpec>,
    #[serde(default)]
    pub use_hosted_openings: bool,
    #[serde(default)]
    pub include_triangles: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CsgVoidCutResponse {
    pub element_id: u32,
    pub voids_applied: usize,
    pub manifold: CsgManifoldDiagnostics,
    pub undo_depth: usize,
    pub redo_depth: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub triangles_m: Option<Vec<[[f64; 3]; 3]>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CsgVoidResetRequest {
    pub target_element_id: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CsgVoidResetResponse {
    pub element_id: u32,
    pub did_reset: bool,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CsgMeshInspectRequest {
    #[serde(default)]
    pub element_id: Option<u32>,
    #[serde(default)]
    pub family_id: Option<u32>,
    #[serde(default)]
    pub solid_box_m: Option<CsgSolidBoxInput>,
    #[serde(default)]
    pub voids: Vec<CsgVoidPrimitiveSpec>,
    #[serde(default)]
    pub include_triangles: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CsgMeshInspectResponse {
    pub source: String,
    pub voids_evaluated: usize,
    pub manifold: CsgManifoldDiagnostics,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub triangles_m: Option<Vec<[[f64; 3]; 3]>>,
}

// ---------------------------------------------------------------------------
// 3D Vector & Geometry Primitives
// ---------------------------------------------------------------------------

type Vec3 = [f64; 3];

#[inline]
fn v_add(a: Vec3, b: Vec3) -> Vec3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

#[inline]
fn v_sub(a: Vec3, b: Vec3) -> Vec3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

#[inline]
fn v_scale(a: Vec3, s: f64) -> Vec3 {
    [a[0] * s, a[1] * s, a[2] * s]
}

#[inline]
fn v_dot(a: Vec3, b: Vec3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline]
fn v_cross(a: Vec3, b: Vec3) -> Vec3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

#[inline]
fn v_len_sq(a: Vec3) -> f64 {
    v_dot(a, a)
}

#[inline]
fn v_len(a: Vec3) -> f64 {
    v_len_sq(a).sqrt()
}

#[inline]
fn v_lerp(a: Vec3, b: Vec3, t: f64) -> Vec3 {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t]
}

#[inline]
fn round4(v: f64) -> f64 {
    (v * 10_000.0).round() / 10_000.0
}

fn rotate_xy_around(p: Vec3, cx: f64, cy: f64, yaw_rad: f64) -> Vec3 {
    if yaw_rad.abs() <= 1e-12 {
        return p;
    }
    let (s, c) = yaw_rad.sin_cos();
    let dx = p[0] - cx;
    let dy = p[1] - cy;
    [cx + dx * c - dy * s, cy + dx * s + dy * c, p[2]]
}

fn check_finite_vec3(v: Vec3, label: &str) -> Result<(), (StatusCode, String)> {
    for &c in &v {
        if !c.is_finite() || c.abs() > MAX_COORD_M {
            return Err((StatusCode::BAD_REQUEST, format!("{label} coordinates must be finite and within ±{MAX_COORD_M} m")));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// BSP-Tree CSG Engine
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
struct Plane3 {
    normal: Vec3,
    w: f64,
}

impl Plane3 {
    fn flip(&mut self) {
        self.normal = [-self.normal[0], -self.normal[1], -self.normal[2]];
        self.w = -self.w;
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Poly3 {
    vertices: Vec<Vec3>,
    plane: Plane3,
}

impl Poly3 {
    pub(crate) fn from_vertices(verts: Vec<Vec3>) -> Option<Self> {
        if verts.len() < 3 {
            return None;
        }
        // Newell's method for robust outward normal
        let mut n = [0.0, 0.0, 0.0];
        let count = verts.len();
        for i in 0..count {
            let curr = verts[i];
            let next = verts[(i + 1) % count];
            n[0] += (curr[1] - next[1]) * (curr[2] + next[2]);
            n[1] += (curr[2] - next[2]) * (curr[0] + next[0]);
            n[2] += (curr[0] - next[0]) * (curr[1] + next[1]);
        }
        let mag = v_len(n);
        if !mag.is_finite() || mag < 1e-10 {
            return None;
        }
        let normal = [n[0] / mag, n[1] / mag, n[2] / mag];
        let w = v_dot(normal, verts[0]);
        Some(Self { vertices: verts, plane: Plane3 { normal, w } })
    }

    fn flip(&mut self) {
        self.vertices.reverse();
        self.plane.flip();
    }
}

fn dedup_poly_verts(verts: Vec<Vec3>) -> Vec<Vec3> {
    let mut out: Vec<Vec3> = Vec::with_capacity(verts.len());
    for v in verts {
        if let Some(&last) = out.last()
            && v_len_sq(v_sub(v, last)) < 1e-16
        {
            continue;
        }
        out.push(v);
    }
    while out.len() >= 2 && v_len_sq(v_sub(out[0], *out.last().unwrap_or(&out[0]))) < 1e-16 {
        out.pop();
    }
    out
}

fn split_polygon(
    plane: &Plane3,
    poly: Poly3,
    coplanar_front: &mut Vec<Poly3>,
    coplanar_back: &mut Vec<Poly3>,
    front: &mut Vec<Poly3>,
    back: &mut Vec<Poly3>,
) {
    const COPLANAR: u8 = 0;
    const FRONT: u8 = 1;
    const BACK: u8 = 2;
    const SPANNING: u8 = 3;

    let mut poly_type: u8 = 0;
    let mut types = Vec::with_capacity(poly.vertices.len());
    for &v in &poly.vertices {
        let t = v_dot(plane.normal, v) - plane.w;
        let vt = if t < -COPLANAR_EPS {
            BACK
        } else if t > COPLANAR_EPS {
            FRONT
        } else {
            COPLANAR
        };
        poly_type |= vt;
        types.push(vt);
    }

    match poly_type {
        COPLANAR => {
            if v_dot(plane.normal, poly.plane.normal) > 0.0 {
                coplanar_front.push(poly);
            } else {
                coplanar_back.push(poly);
            }
        }
        FRONT => front.push(poly),
        BACK => back.push(poly),
        SPANNING => {
            let mut f = Vec::new();
            let mut b = Vec::new();
            let n = poly.vertices.len();
            for i in 0..n {
                let j = (i + 1) % n;
                let ti = types[i];
                let tj = types[j];
                let vi = poly.vertices[i];
                let vj = poly.vertices[j];
                if ti != BACK {
                    f.push(vi);
                }
                if ti != FRONT {
                    b.push(vi);
                }
                if (ti | tj) == SPANNING {
                    let denom = v_dot(plane.normal, v_sub(vj, vi));
                    if denom.abs() > 1e-14 {
                        let t = ((plane.w - v_dot(plane.normal, vi)) / denom).clamp(0.0, 1.0);
                        let mid = v_lerp(vi, vj, t);
                        f.push(mid);
                        b.push(mid);
                    }
                }
            }
            let f = dedup_poly_verts(f);
            let b = dedup_poly_verts(b);
            if let Some(pf) = Poly3::from_vertices(f) {
                front.push(pf);
            }
            if let Some(pb) = Poly3::from_vertices(b) {
                back.push(pb);
            }
        }
        _ => {}
    }
}

#[derive(Default)]
struct BspNode {
    plane: Option<Plane3>,
    front: Option<Box<BspNode>>,
    back: Option<Box<BspNode>>,
    polygons: Vec<Poly3>,
}

impl BspNode {
    fn new() -> Self {
        Self::default()
    }

    fn invert(&mut self) {
        for p in &mut self.polygons {
            p.flip();
        }
        if let Some(pl) = &mut self.plane {
            pl.flip();
        }
        if let Some(f) = &mut self.front {
            f.invert();
        }
        if let Some(b) = &mut self.back {
            b.invert();
        }
        std::mem::swap(&mut self.front, &mut self.back);
    }

    fn max_depth(&self) -> usize {
        let fd = self.front.as_ref().map_or(0, |f| f.max_depth());
        let bd = self.back.as_ref().map_or(0, |b| b.max_depth());
        1 + fd.max(bd)
    }

    fn clip_polygons(&self, polygons: Vec<Poly3>, poly_budget: &mut usize) -> Result<Vec<Poly3>, (StatusCode, String)> {
        let Some(plane) = self.plane else {
            return Ok(polygons);
        };
        let mut front = Vec::new();
        let mut back = Vec::new();
        let mut co_front = Vec::new();
        let mut co_back = Vec::new();
        for p in polygons {
            split_polygon(&plane, p, &mut co_front, &mut co_back, &mut front, &mut back);
        }
        front.extend(co_front);
        back.extend(co_back);
        let produced = front.len() + back.len();
        *poly_budget = poly_budget.saturating_add(produced);
        if *poly_budget > MAX_BSP_POLYGONS {
            return Err((
                StatusCode::UNPROCESSABLE_ENTITY,
                format!("CSG BSP polygon budget ({MAX_BSP_POLYGONS}) exceeded during clipping"),
            ));
        }
        if let Some(f_node) = &self.front {
            front = f_node.clip_polygons(front, poly_budget)?;
        }
        if let Some(b_node) = &self.back {
            back = b_node.clip_polygons(back, poly_budget)?;
        } else {
            back.clear();
        }
        front.extend(back);
        Ok(front)
    }

    fn clip_to(&mut self, bsp: &BspNode, poly_budget: &mut usize) -> Result<(), (StatusCode, String)> {
        let existing = std::mem::take(&mut self.polygons);
        self.polygons = bsp.clip_polygons(existing, poly_budget)?;
        if let Some(f) = &mut self.front {
            f.clip_to(bsp, poly_budget)?;
        }
        if let Some(b) = &mut self.back {
            b.clip_to(bsp, poly_budget)?;
        }
        Ok(())
    }

    fn all_polygons(&self) -> Vec<Poly3> {
        let mut out = self.polygons.clone();
        if let Some(f) = &self.front {
            out.extend(f.all_polygons());
        }
        if let Some(b) = &self.back {
            out.extend(b.all_polygons());
        }
        out
    }

    fn build(&mut self, polygons: Vec<Poly3>, depth: usize, poly_budget: &mut usize) -> Result<(), (StatusCode, String)> {
        if polygons.is_empty() {
            return Ok(());
        }
        if depth >= MAX_BSP_DEPTH {
            return Err((StatusCode::UNPROCESSABLE_ENTITY, format!("CSG BSP recursion depth limit ({MAX_BSP_DEPTH}) exceeded")));
        }
        let plane = match self.plane {
            Some(pl) => pl,
            None => {
                let pl = polygons[0].plane;
                self.plane = Some(pl);
                pl
            }
        };
        let mut front = Vec::new();
        let mut back = Vec::new();
        let mut co_front = Vec::new();
        let mut co_back = Vec::new();
        for p in polygons {
            split_polygon(&plane, p, &mut co_front, &mut co_back, &mut front, &mut back);
        }
        self.polygons.extend(co_front);
        self.polygons.extend(co_back);
        *poly_budget = poly_budget.saturating_add(self.polygons.len() + front.len() + back.len());
        if *poly_budget > MAX_BSP_POLYGONS {
            return Err((
                StatusCode::UNPROCESSABLE_ENTITY,
                format!("CSG BSP polygon budget ({MAX_BSP_POLYGONS}) exceeded during tree build"),
            ));
        }
        if !front.is_empty() {
            self.front.get_or_insert_with(|| Box::new(BspNode::new())).build(front, depth + 1, poly_budget)?;
        }
        if !back.is_empty() {
            self.back.get_or_insert_with(|| Box::new(BspNode::new())).build(back, depth + 1, poly_budget)?;
        }
        Ok(())
    }
}

fn csg_subtract_polys(solid: Vec<Poly3>, void: Vec<Poly3>, poly_budget: &mut usize) -> Result<Vec<Poly3>, (StatusCode, String)> {
    if solid.is_empty() || void.is_empty() {
        return Ok(solid);
    }
    let mut a = BspNode::new();
    a.build(solid, 0, poly_budget)?;
    let mut b = BspNode::new();
    b.build(void, 0, poly_budget)?;

    a.invert();
    a.clip_to(&b, poly_budget)?;
    b.clip_to(&a, poly_budget)?;
    b.invert();
    b.clip_to(&a, poly_budget)?;
    b.invert();
    let base_depth = a.max_depth();
    a.build(b.all_polygons(), base_depth.min(MAX_BSP_DEPTH.saturating_sub(1)), poly_budget)?;
    a.invert();
    Ok(a.all_polygons())
}

fn csg_union_polys(solid_a: Vec<Poly3>, solid_b: Vec<Poly3>, poly_budget: &mut usize) -> Result<Vec<Poly3>, (StatusCode, String)> {
    if solid_a.is_empty() {
        return Ok(solid_b);
    }
    if solid_b.is_empty() {
        return Ok(solid_a);
    }
    let mut a = BspNode::new();
    a.build(solid_a, 0, poly_budget)?;
    let mut b = BspNode::new();
    b.build(solid_b, 0, poly_budget)?;

    a.clip_to(&b, poly_budget)?;
    b.clip_to(&a, poly_budget)?;
    b.invert();
    b.clip_to(&a, poly_budget)?;
    b.invert();
    let base_depth = a.max_depth();
    a.build(b.all_polygons(), base_depth.min(MAX_BSP_DEPTH.saturating_sub(1)), poly_budget)?;
    Ok(a.all_polygons())
}

// ---------------------------------------------------------------------------
// Primitive Solid Builders (Outward-Oriented Convex Polygons)
// ---------------------------------------------------------------------------

pub(crate) fn box_polygons(min_m: Vec3, max_m: Vec3, yaw_rad: f64) -> Vec<Poly3> {
    let cx = (min_m[0] + max_m[0]) * 0.5;
    let cy = (min_m[1] + max_m[1]) * 0.5;
    let x0 = min_m[0].min(max_m[0]);
    let x1 = min_m[0].max(max_m[0]);
    let y0 = min_m[1].min(max_m[1]);
    let y1 = min_m[1].max(max_m[1]);
    let z0 = min_m[2].min(max_m[2]);
    let z1 = min_m[2].max(max_m[2]);

    let c = [
        rotate_xy_around([x0, y0, z0], cx, cy, yaw_rad), // 0
        rotate_xy_around([x1, y0, z0], cx, cy, yaw_rad), // 1
        rotate_xy_around([x1, y1, z0], cx, cy, yaw_rad), // 2
        rotate_xy_around([x0, y1, z0], cx, cy, yaw_rad), // 3
        rotate_xy_around([x0, y0, z1], cx, cy, yaw_rad), // 4
        rotate_xy_around([x1, y0, z1], cx, cy, yaw_rad), // 5
        rotate_xy_around([x1, y1, z1], cx, cy, yaw_rad), // 6
        rotate_xy_around([x0, y1, z1], cx, cy, yaw_rad), // 7
    ];

    // All 6 faces strictly CCW when viewed from outside (outward normal)
    let faces = [
        [0, 3, 2, 1], // -Z bottom
        [4, 5, 6, 7], // +Z top
        [0, 1, 5, 4], // -Y front
        [2, 3, 7, 6], // +Y back
        [3, 0, 4, 7], // -X left
        [1, 2, 6, 5], // +X right
    ];
    faces.iter().filter_map(|idx| Poly3::from_vertices(idx.iter().map(|&i| c[i]).collect())).collect()
}

fn cylinder_polygons(center: Vec3, radius: f64, length: f64, axis: &str, segments: usize) -> Vec<Poly3> {
    let half = length * 0.5;
    let mut cap0 = Vec::with_capacity(segments);
    let mut cap1 = Vec::with_capacity(segments);
    for i in 0..segments {
        let theta = 2.0 * std::f64::consts::PI * (i as f64) / (segments as f64);
        let (s, c) = theta.sin_cos();
        let u = radius * c;
        let v = radius * s;
        let (p0, p1) = match axis {
            "x" => ([center[0] - half, center[1] + u, center[2] + v], [center[0] + half, center[1] + u, center[2] + v]),
            "y" => ([center[0] + v, center[1] - half, center[2] + u], [center[0] + v, center[1] + half, center[2] + u]),
            _ => ([center[0] + u, center[1] + v, center[2] - half], [center[0] + u, center[1] + v, center[2] + half]),
        };
        cap0.push(p0);
        cap1.push(p1);
    }

    let mut polys = Vec::with_capacity(segments + 2);
    // cap0 faces -axis (reversed order), cap1 faces +axis
    let mut cap0_rev = cap0.clone();
    cap0_rev.reverse();
    if let Some(p) = Poly3::from_vertices(cap0_rev) {
        polys.push(p);
    }
    if let Some(p) = Poly3::from_vertices(cap1.clone()) {
        polys.push(p);
    }
    for i in 0..segments {
        let j = (i + 1) % segments;
        if let Some(p) = Poly3::from_vertices(vec![cap0[i], cap0[j], cap1[j], cap1[i]]) {
            polys.push(p);
        }
    }
    polys
}

fn prism_polygons(profile_xy: &[[f64; 2]], z_min: f64, z_max: f64) -> Result<Vec<Poly3>, (StatusCode, String)> {
    if profile_xy.len() < 3 || profile_xy.len() > MAX_PRISM_VERTICES {
        return Err((StatusCode::BAD_REQUEST, format!("prism profile_xy_m must have 3..={MAX_PRISM_VERTICES} vertices")));
    }
    let mut area2 = 0.0;
    let n = profile_xy.len();
    for i in 0..n {
        let p0 = profile_xy[i];
        let p1 = profile_xy[(i + 1) % n];
        if !p0[0].is_finite() || !p0[1].is_finite() || p0[0].abs() > MAX_COORD_M || p0[1].abs() > MAX_COORD_M {
            return Err((StatusCode::BAD_REQUEST, "prism profile vertices must be finite and within bounds".to_string()));
        }
        area2 += p0[0] * p1[1] - p1[0] * p0[1];
    }
    if area2.abs() < 1e-6 {
        return Err((StatusCode::BAD_REQUEST, "prism profile has degenerate zero area".to_string()));
    }
    let mut pts: Vec<[f64; 2]> = profile_xy.to_vec();
    if area2 < 0.0 {
        pts.reverse();
    }
    // Check strict convexity: all turns >= -1e-7, no 180-deg collinear reversals, and total turning angle == 2*PI
    let mut total_turn = 0.0;
    for i in 0..n {
        let a = pts[i];
        let b = pts[(i + 1) % n];
        let c = pts[(i + 2) % n];
        let u = [b[0] - a[0], b[1] - a[1]];
        let v = [c[0] - b[0], c[1] - b[1]];
        let u_len = (u[0] * u[0] + u[1] * u[1]).sqrt();
        let v_len = (v[0] * v[0] + v[1] * v[1]).sqrt();
        if u_len < 1e-6 || v_len < 1e-6 {
            return Err((StatusCode::BAD_REQUEST, "prism void profile has duplicate/zero-length edges".to_string()));
        }
        let cross = u[0] * v[1] - u[1] * v[0];
        let dot = u[0] * v[0] + u[1] * v[1];
        if cross < -1e-7 || (cross.abs() <= 1e-7 && dot < 0.0) {
            return Err((StatusCode::BAD_REQUEST, "prism void profile must be strictly convex".to_string()));
        }
        total_turn += cross.atan2(dot);
    }
    if (total_turn - std::f64::consts::TAU).abs() > 1e-2 {
        return Err((StatusCode::BAD_REQUEST, "prism void profile must be a simple non-self-intersecting convex polygon".to_string()));
    }

    let bot: Vec<Vec3> = pts.iter().map(|p| [p[0], p[1], z_min]).collect();
    let top: Vec<Vec3> = pts.iter().map(|p| [p[0], p[1], z_max]).collect();
    let mut polys = Vec::with_capacity(n + 2);
    let mut bot_rev = bot.clone();
    bot_rev.reverse();
    if let Some(p) = Poly3::from_vertices(bot_rev) {
        polys.push(p);
    }
    if let Some(p) = Poly3::from_vertices(top.clone()) {
        polys.push(p);
    }
    for i in 0..n {
        let j = (i + 1) % n;
        if let Some(p) = Poly3::from_vertices(vec![bot[i], bot[j], top[j], top[i]]) {
            polys.push(p);
        }
    }
    Ok(polys)
}

fn validate_and_build_void(spec: &CsgVoidPrimitiveSpec) -> Result<Vec<Poly3>, (StatusCode, String)> {
    match spec {
        CsgVoidPrimitiveSpec::Box { center_m, size_m, yaw_deg } => {
            check_finite_vec3(*center_m, "void center_m")?;
            if !yaw_deg.is_finite() {
                return Err((StatusCode::BAD_REQUEST, "void yaw_deg must be finite".to_string()));
            }
            for &d in size_m {
                if !d.is_finite() || d < MIN_DIM_M || d > MAX_DIM_M {
                    return Err((StatusCode::BAD_REQUEST, format!("void size_m components must be in [{MIN_DIM_M}, {MAX_DIM_M}]")));
                }
            }
            let min_m = [center_m[0] - size_m[0] * 0.5, center_m[1] - size_m[1] * 0.5, center_m[2] - size_m[2] * 0.5];
            let max_m = [center_m[0] + size_m[0] * 0.5, center_m[1] + size_m[1] * 0.5, center_m[2] + size_m[2] * 0.5];
            Ok(box_polygons(min_m, max_m, yaw_deg.to_radians()))
        }
        CsgVoidPrimitiveSpec::Cylinder { center_m, radius_m, length_m, axis, segments } => {
            check_finite_vec3(*center_m, "void center_m")?;
            if !radius_m.is_finite() || *radius_m < MIN_DIM_M || *radius_m > MAX_DIM_M * 0.5 {
                return Err((StatusCode::BAD_REQUEST, format!("cylinder radius_m must be in [{MIN_DIM_M}, {}]", MAX_DIM_M * 0.5)));
            }
            if !length_m.is_finite() || *length_m < MIN_DIM_M || *length_m > MAX_DIM_M {
                return Err((StatusCode::BAD_REQUEST, format!("cylinder length_m must be in [{MIN_DIM_M}, {MAX_DIM_M}]")));
            }
            if *segments < 3 || *segments > MAX_CYLINDER_SEGMENTS {
                return Err((StatusCode::BAD_REQUEST, format!("cylinder segments must be in 3..={MAX_CYLINDER_SEGMENTS}")));
            }
            let ax = axis.trim().to_ascii_lowercase();
            if !matches!(ax.as_str(), "x" | "y" | "z") {
                return Err((StatusCode::BAD_REQUEST, format!("cylinder axis must be x, y, or z (got '{axis}')")));
            }
            Ok(cylinder_polygons(*center_m, *radius_m, *length_m, &ax, *segments))
        }
        CsgVoidPrimitiveSpec::Prism { profile_xy_m, z_min_m, z_max_m } => {
            if !z_min_m.is_finite() || !z_max_m.is_finite() || z_min_m.abs() > MAX_COORD_M || z_max_m.abs() > MAX_COORD_M {
                return Err((StatusCode::BAD_REQUEST, "prism z_min_m/z_max_m must be finite and within bounds".to_string()));
            }
            if z_max_m - z_min_m < MIN_DIM_M || z_max_m - z_min_m > MAX_DIM_M {
                return Err((StatusCode::BAD_REQUEST, format!("prism height (z_max_m - z_min_m) must be in [{MIN_DIM_M}, {MAX_DIM_M}]")));
            }
            prism_polygons(profile_xy_m, *z_min_m, *z_max_m)
        }
    }
}

// ---------------------------------------------------------------------------
// Vertex Welding, T-Junction Resolution, Triangulation & 2-Manifold Audit
// ---------------------------------------------------------------------------

type QuantKey = (i64, i64, i64);

#[inline]
fn quant_key(v: Vec3) -> QuantKey {
    ((v[0] * WELD_SCALE).round() as i64, (v[1] * WELD_SCALE).round() as i64, (v[2] * WELD_SCALE).round() as i64)
}

pub(crate) type CsgMeshOutput = (Vec<[[f64; 3]; 3]>, CsgManifoldDiagnostics);

fn polygons_to_watertight_mesh(polys: &[Poly3], gross_volume_m3: f64) -> Result<CsgMeshOutput, (StatusCode, String)> {
    // 1. Weld vertices onto a 1e-6 m grid
    let mut key_to_idx: HashMap<QuantKey, usize> = HashMap::new();
    let mut unique_verts: Vec<Vec3> = Vec::new();
    let mut indexed_polys: Vec<Vec<usize>> = Vec::with_capacity(polys.len());

    let intern = |v: Vec3, map: &mut HashMap<QuantKey, usize>, verts: &mut Vec<Vec3>| -> usize {
        let k = quant_key(v);
        if let Some(&idx) = map.get(&k) {
            idx
        } else {
            let idx = verts.len();
            verts.push([k.0 as f64 / WELD_SCALE, k.1 as f64 / WELD_SCALE, k.2 as f64 / WELD_SCALE]);
            map.insert(k, idx);
            idx
        }
    };

    for poly in polys {
        let mut ring: Vec<usize> = Vec::with_capacity(poly.vertices.len());
        for &v in &poly.vertices {
            let idx = intern(v, &mut key_to_idx, &mut unique_verts);
            if ring.last().copied() != Some(idx) {
                ring.push(idx);
            }
        }
        while ring.len() >= 2 && ring.first() == ring.last() {
            ring.pop();
        }
        if ring.len() >= 3 {
            indexed_polys.push(ring);
        }
    }

    if indexed_polys.is_empty() {
        return Err((StatusCode::UNPROCESSABLE_ENTITY, "void subtraction leaves zero remaining solid geometry".to_string()));
    }
    if indexed_polys.len() > MAX_BSP_POLYGONS {
        return Err((
            StatusCode::UNPROCESSABLE_ENTITY,
            format!("CSG polygon count ({}) exceeds cap ({MAX_BSP_POLYGONS})", indexed_polys.len()),
        ));
    }

    // 2. T-Junction Resolution: split every polygon edge at any welded vertex lying strictly on it
    const TJUNC_DIST_SQ: f64 = 1e-11; // (~3.16e-6 m)^2
    const ENDPOINT_DIST_SQ: f64 = 1e-12; // (1e-6 m)^2 matching weld grid
    let base_vert_count = unique_verts.len();
    let mut resolved_polys: Vec<(Vec<usize>, Vec<usize>, bool)> = Vec::with_capacity(indexed_polys.len());
    for ring in &indexed_polys {
        let mut out_ring = Vec::with_capacity(ring.len());
        let mut had_split = false;
        let m = ring.len();
        for i in 0..m {
            let ia = ring[i];
            let ib = ring[(i + 1) % m];
            out_ring.push(ia);
            let pa = unique_verts[ia];
            let pb = unique_verts[ib];
            let ab = v_sub(pb, pa);
            let ab_len_sq = v_len_sq(ab);
            if ab_len_sq < 1e-12 {
                continue;
            }
            let min_x = pa[0].min(pb[0]) - 5e-6;
            let max_x = pa[0].max(pb[0]) + 5e-6;
            let min_y = pa[1].min(pb[1]) - 5e-6;
            let max_y = pa[1].max(pb[1]) + 5e-6;
            let min_z = pa[2].min(pb[2]) - 5e-6;
            let max_z = pa[2].max(pb[2]) + 5e-6;

            let mut splits: Vec<(f64, usize)> = Vec::new();
            for (iq, &pq) in unique_verts.iter().enumerate().take(base_vert_count) {
                if iq == ia || iq == ib {
                    continue;
                }
                if pq[0] < min_x || pq[0] > max_x || pq[1] < min_y || pq[1] > max_y || pq[2] < min_z || pq[2] > max_z {
                    continue;
                }
                let aq = v_sub(pq, pa);
                let bq = v_sub(pq, pb);
                if v_len_sq(aq) <= ENDPOINT_DIST_SQ || v_len_sq(bq) <= ENDPOINT_DIST_SQ {
                    continue;
                }
                let t = v_dot(aq, ab) / ab_len_sq;
                if t > 0.0 && t < 1.0 {
                    let proj = v_lerp(pa, pb, t);
                    if v_len_sq(v_sub(pq, proj)) < TJUNC_DIST_SQ {
                        splits.push((t, iq));
                    }
                }
            }
            if !splits.is_empty() {
                had_split = true;
                splits.sort_by(|x, y| x.0.total_cmp(&y.0));
                for (_, iq) in splits {
                    if out_ring.last().copied() != Some(iq) {
                        out_ring.push(iq);
                    }
                }
            }
        }
        if out_ring.len() >= 3 {
            resolved_polys.push((ring.clone(), out_ring, had_split));
        }
    }

    // 3. Triangulate each resolved convex polygon without re-introducing T-junctions:
    //    - If the polygon has collinear edge splits (or >3 verts with collinear triples), fan from the
    //      centroid of its unsplit corner vertices so collinear T-junctions don't bias the interior point
    //      and every boundary sub-edge (v_i, v_{i+1}) is preserved 1-to-1.
    //    - Otherwise fan from v_0. Never silently drop non-degenerate boundary triangles.
    const ZERO_AREA_EPS: f64 = 1e-14;
    let mut tri_indices: Vec<[usize; 3]> = Vec::new();
    for (orig_ring, ring, had_split) in resolved_polys {
        let m = ring.len();
        if m == 3 {
            if ring[0] != ring[1] && ring[1] != ring[2] && ring[2] != ring[0] {
                let area = 0.5
                    * v_len(v_cross(
                        v_sub(unique_verts[ring[1]], unique_verts[ring[0]]),
                        v_sub(unique_verts[ring[2]], unique_verts[ring[0]]),
                    ));
                if area > ZERO_AREA_EPS {
                    tri_indices.push([ring[0], ring[1], ring[2]]);
                }
            }
            continue;
        }
        let use_centroid = had_split || {
            let mut any_collinear = false;
            for i in 1..(m - 1) {
                let area = 0.5
                    * v_len(v_cross(
                        v_sub(unique_verts[ring[i]], unique_verts[ring[0]]),
                        v_sub(unique_verts[ring[i + 1]], unique_verts[ring[0]]),
                    ));
                if area < MIN_TRI_AREA_M2 {
                    any_collinear = true;
                    break;
                }
            }
            any_collinear
        };

        if use_centroid {
            let corner_src = if orig_ring.len() >= 3 { &orig_ring } else { &ring };
            let mut c = [0.0, 0.0, 0.0];
            for &idx in corner_src {
                c = v_add(c, unique_verts[idx]);
            }
            let inv = 1.0 / (corner_src.len() as f64);
            let centroid = v_scale(c, inv);
            let c_idx = unique_verts.len();
            unique_verts.push(centroid);
            for i in 0..m {
                let ia = ring[i];
                let ib = ring[(i + 1) % m];
                if ia == ib {
                    continue;
                }
                let area = 0.5 * v_len(v_cross(v_sub(unique_verts[ia], centroid), v_sub(unique_verts[ib], centroid)));
                if area > ZERO_AREA_EPS {
                    tri_indices.push([c_idx, ia, ib]);
                }
            }
        } else {
            for i in 1..(m - 1) {
                if ring[0] != ring[i] && ring[i] != ring[i + 1] && ring[i + 1] != ring[0] {
                    let area = 0.5
                        * v_len(v_cross(
                            v_sub(unique_verts[ring[i]], unique_verts[ring[0]]),
                            v_sub(unique_verts[ring[i + 1]], unique_verts[ring[0]]),
                        ));
                    if area > ZERO_AREA_EPS {
                        tri_indices.push([ring[0], ring[i], ring[i + 1]]);
                    }
                }
            }
        }

        if tri_indices.len() > MAX_CSG_TRIANGLES {
            return Err((StatusCode::UNPROCESSABLE_ENTITY, format!("CSG mesh exceeds maximum cap of {MAX_CSG_TRIANGLES} triangles")));
        }
    }

    if tri_indices.len() < 4 {
        return Err((StatusCode::UNPROCESSABLE_ENTITY, "void subtraction leaves zero remaining solid volume".to_string()));
    }

    // 4. 2-Manifold Half-Edge Verification + Divergence Theorem Volume & Surface Area + Euler/Genus
    let mut directed_edges: HashMap<(usize, usize), usize> = HashMap::with_capacity(tri_indices.len() * 3);
    let mut undirected_edges: HashSet<(usize, usize)> = HashSet::with_capacity(tri_indices.len() * 2);
    let mut used_verts: HashSet<usize> = HashSet::with_capacity(unique_verts.len());
    let mut signed_vol_6 = 0.0;
    let mut surface_area = 0.0;
    let mut triangles_m = Vec::with_capacity(tri_indices.len());

    for &[i0, i1, i2] in &tri_indices {
        used_verts.insert(i0);
        used_verts.insert(i1);
        used_verts.insert(i2);
        let p0 = unique_verts[i0];
        let p1 = unique_verts[i1];
        let p2 = unique_verts[i2];
        signed_vol_6 += v_dot(p0, v_cross(p1, p2));
        surface_area += 0.5 * v_len(v_cross(v_sub(p1, p0), v_sub(p2, p0)));
        triangles_m.push([p0, p1, p2]);

        for (u, v) in [(i0, i1), (i1, i2), (i2, i0)] {
            *directed_edges.entry((u, v)).or_insert(0) += 1;
            let key = if u < v { (u, v) } else { (v, u) };
            undirected_edges.insert(key);
        }
    }

    let net_vol = signed_vol_6 / 6.0;
    if !net_vol.is_finite() || net_vol <= 1e-6 {
        return Err((StatusCode::UNPROCESSABLE_ENTITY, "void subtraction leaves zero or non-positive remaining solid volume".to_string()));
    }

    let mut boundary_edges = 0usize;
    let mut non_manifold_edges = 0usize;
    for &(u, v) in &undirected_edges {
        let fwd = directed_edges.get(&(u, v)).copied().unwrap_or(0);
        let rev = directed_edges.get(&(v, u)).copied().unwrap_or(0);
        if fwd == 1 && rev == 1 {
            continue;
        }
        if fwd + rev == 1 {
            boundary_edges += 1;
        } else {
            non_manifold_edges += 1;
        }
    }

    // Connected components via Union-Find over used vertices
    let mut parent: HashMap<usize, usize> = used_verts.iter().map(|&v| (v, v)).collect();
    fn find(parent: &mut HashMap<usize, usize>, x: usize) -> usize {
        let mut r = x;
        while let Some(&p) = parent.get(&r) {
            if p == r {
                break;
            }
            r = p;
        }
        let mut curr = x;
        while let Some(&p) = parent.get(&curr) {
            if p == r {
                break;
            }
            parent.insert(curr, r);
            curr = p;
        }
        r
    }
    for &(u, v) in &undirected_edges {
        let ru = find(&mut parent, u);
        let rv = find(&mut parent, v);
        if ru != rv {
            parent.insert(ru, rv);
        }
    }
    let mut roots: HashSet<usize> = HashSet::new();
    for &v in &used_verts {
        roots.insert(find(&mut parent, v));
    }
    let connected_components = roots.len().max(1);

    let v_count = used_verts.len();
    let e_count = undirected_edges.len();
    let f_count = tri_indices.len();
    let euler = (v_count as i64) - (e_count as i64) + (f_count as i64);
    let watertight = boundary_edges == 0 && non_manifold_edges == 0 && f_count >= 4;
    let genus = if watertight { ((2 * (connected_components as i64) - euler) / 2).max(0) } else { 0 };

    if net_vol > gross_volume_m3 + 1e-3 {
        return Err((
            StatusCode::UNPROCESSABLE_ENTITY,
            format!("CSG net volume ({net_vol:.4} m3) exceeded gross solid volume ({gross_volume_m3:.4} m3)"),
        ));
    }
    let cut_vol = (gross_volume_m3 - net_vol).max(0.0);
    let diag = CsgManifoldDiagnostics {
        watertight,
        boundary_edges,
        non_manifold_edges,
        vertex_count: v_count,
        edge_count: e_count,
        triangle_count: f_count,
        connected_components,
        euler_characteristic: euler,
        genus,
        gross_volume_m3: round4(gross_volume_m3),
        void_cut_volume_m3: round4(cut_vol),
        net_volume_m3: round4(net_vol),
        surface_area_m2: round4(surface_area),
    };
    Ok((triangles_m, diag))
}

fn poly_list_signed_volume(polys: &[Poly3]) -> f64 {
    let mut v6 = 0.0;
    for p in polys {
        if p.vertices.len() < 3 {
            continue;
        }
        let p0 = p.vertices[0];
        for i in 1..(p.vertices.len() - 1) {
            v6 += v_dot(p0, v_cross(p.vertices[i], p.vertices[i + 1]));
        }
    }
    (v6 / 6.0).abs()
}

pub(crate) fn run_csg_subtraction_pipeline(
    solid_polys: Vec<Poly3>,
    void_poly_sets: Vec<Vec<Poly3>>,
) -> Result<CsgMeshOutput, (StatusCode, String)> {
    let gross_vol = poly_list_signed_volume(&solid_polys);
    let mut current = solid_polys;
    let mut poly_budget = current.len();
    for vp in void_poly_sets {
        current = csg_subtract_polys(current, vp, &mut poly_budget)?;
        if current.is_empty() {
            return Err((StatusCode::UNPROCESSABLE_ENTITY, "void subtraction leaves zero remaining solid volume".to_string()));
        }
    }
    polygons_to_watertight_mesh(&current, gross_vol)
}

// ---------------------------------------------------------------------------
// Phase 123 Family Solid/Void Poly Builder (For Family CSG Inspect)
// ---------------------------------------------------------------------------

fn frustum_polygons(origin: Vec3, bot_w: f64, bot_d: f64, top_w: f64, top_d: f64, h: f64) -> Vec<Poly3> {
    let cx = origin[0] + bot_w * 0.5;
    let cy = origin[1] + bot_d * 0.5;
    let z0 = origin[2];
    let z1 = origin[2] + h;
    let bx0 = cx - bot_w * 0.5;
    let bx1 = cx + bot_w * 0.5;
    let by0 = cy - bot_d * 0.5;
    let by1 = cy + bot_d * 0.5;
    let tx0 = cx - top_w * 0.5;
    let tx1 = cx + top_w * 0.5;
    let ty0 = cy - top_d * 0.5;
    let ty1 = cy + top_d * 0.5;
    let c = [
        [bx0, by0, z0], // 0
        [bx1, by0, z0], // 1
        [bx1, by1, z0], // 2
        [bx0, by1, z0], // 3
        [tx0, ty0, z1], // 4
        [tx1, ty0, z1], // 5
        [tx1, ty1, z1], // 6
        [tx0, ty1, z1], // 7
    ];
    let faces = [
        vec![c[0], c[3], c[2], c[1]], // -Z
        vec![c[4], c[5], c[6], c[7]], // +Z
        vec![c[0], c[1], c[5], c[4]], // -Y
        vec![c[2], c[3], c[7], c[6]], // +Y
        vec![c[0], c[4], c[7], c[3]], // -X
        vec![c[1], c[2], c[6], c[5]], // +X
    ];
    faces.into_iter().filter_map(Poly3::from_vertices).collect()
}

fn form_spec_to_polygons(
    form: &ParametricFormSpec,
    params: &BTreeMap<String, f64>,
    poly_budget: &mut usize,
) -> Result<Vec<Poly3>, (StatusCode, String)> {
    check_finite_vec3(form.origin_m, "family form origin_m")?;
    let resolve_dim = |lit: Option<f64>, p_name: &Option<String>, fallback: f64, label: &str| -> Result<f64, (StatusCode, String)> {
        let val = if let Some(pn) = p_name
            && let Some(&v) = params.get(pn)
        {
            v
        } else {
            lit.unwrap_or(fallback)
        };
        if !val.is_finite() || !(MIN_DIM_M..=MAX_DIM_M).contains(&val) {
            return Err((
                StatusCode::UNPROCESSABLE_ENTITY,
                format!("family form '{}' {label} ({val}) must be finite and in [{MIN_DIM_M}, {MAX_DIM_M}]", form.id),
            ));
        }
        Ok(val)
    };
    let o = form.origin_m;
    match form.kind {
        ParametricFormKind::Extrusion => {
            if let Some(dir) = form.extrusion_dir
                && (!dir.iter().all(|c| c.is_finite()) || dir[0].abs() > 1e-6 || dir[1].abs() > 1e-6 || dir[2].abs() <= 1e-6)
            {
                return Err((
                    StatusCode::UNPROCESSABLE_ENTITY,
                    format!("family form '{}' oblique extrusion_dir is not supported in CSG inspection", form.id),
                ));
            }
            let h = resolve_dim(form.height_m, &form.height_param, 1.0, "height_m")?;
            let sign_z = form.extrusion_dir.map_or(1.0, |d| if d[2] < 0.0 { -1.0 } else { 1.0 });
            let (z_min, z_max) = if sign_z >= 0.0 { (o[2], o[2] + h) } else { (o[2] - h, o[2]) };
            if let Some(prof) = &form.profile_m {
                let shifted: Vec<[f64; 2]> = prof.iter().map(|p| [o[0] + p[0], o[1] + p[1]]).collect();
                return prism_polygons(&shifted, z_min, z_max).map_err(|(_, msg)| {
                    (StatusCode::UNPROCESSABLE_ENTITY, format!("family form '{}' profile_m cannot be CSG-extruded: {msg}", form.id))
                });
            }
            let w = resolve_dim(form.width_m, &form.width_param, 1.0, "width_m")?;
            let d = resolve_dim(form.depth_m, &form.depth_param, 0.2, "depth_m")?;
            Ok(box_polygons([o[0], o[1], z_min], [o[0] + w, o[1] + d, z_max], 0.0))
        }
        ParametricFormKind::Revolve | ParametricFormKind::Sweep => {
            if let Some(ang) = form.angle_deg
                && (!ang.is_finite() || (ang - 360.0).abs() > 1e-3)
            {
                return Err((
                    StatusCode::UNPROCESSABLE_ENTITY,
                    format!("family form '{}' partial revolve angle_deg ({ang}) is not supported in CSG inspection", form.id),
                ));
            }
            if let Some(adir) = form.axis_dir
                && (!adir.iter().all(|c| c.is_finite()) || adir[0].abs() > 1e-6 || adir[1].abs() > 1e-6 || adir[2].abs() <= 1e-6)
            {
                return Err((
                    StatusCode::UNPROCESSABLE_ENTITY,
                    format!("family form '{}' non-Z axis_dir is not supported in CSG inspection", form.id),
                ));
            }
            if let Some(dir) = &form.directrix_m
                && dir.len() > 2
            {
                return Err((
                    StatusCode::UNPROCESSABLE_ENTITY,
                    format!("family form '{}' curved multi-segment directrix_m is not supported in CSG inspection", form.id),
                ));
            }
            let r = resolve_dim(form.radius_m, &form.radius_param, 0.25, "radius_m")?;
            let h = resolve_dim(form.height_m, &form.height_param, 1.0, "height_m")?;
            let center = form.axis_origin_m.unwrap_or(o);
            check_finite_vec3(center, "family form axis_origin_m")?;
            let outer = cylinder_polygons([center[0], center[1], center[2] + h * 0.5], r, h, "z", 16);
            if let Some(ir) = form.inner_radius_m
                && ir > MIN_DIM_M
            {
                if !ir.is_finite() || ir >= r - MIN_DIM_M {
                    return Err((
                        StatusCode::UNPROCESSABLE_ENTITY,
                        format!("family form '{}' inner_radius_m ({ir}) must be < radius_m ({r})", form.id),
                    ));
                }
                let inner = cylinder_polygons([center[0], center[1], center[2] + h * 0.5], ir, h + 0.02, "z", 16);
                return csg_subtract_polys(outer, inner, poly_budget);
            }
            Ok(outer)
        }
        ParametricFormKind::Blend => {
            let bot_w = resolve_dim(form.bottom_width_m.or(form.width_m), &form.bottom_width_param, 1.0, "bottom_width_m")?;
            let bot_d = resolve_dim(form.depth_m, &form.depth_param, 0.5, "depth_m")?;
            let top_w = resolve_dim(form.top_width_m.or(Some(bot_w)), &form.top_width_param, bot_w, "top_width_m")?;
            let top_d = resolve_dim(form.top_depth_m.or(Some(bot_d)), &form.top_depth_param, bot_d, "top_depth_m")?;
            let h = resolve_dim(form.height_m, &form.height_param, 1.0, "height_m")?;
            Ok(frustum_polygons(o, bot_w, bot_d, top_w, top_d, h))
        }
    }
}

// ---------------------------------------------------------------------------
// Core Inner Handlers (Shared by HTTP + MCP Tools 376-378)
// ---------------------------------------------------------------------------

pub(crate) async fn csg_void_cut_inner(
    state: &StudioState,
    actor: &str,
    role: Role,
    req: CsgVoidCutRequest,
) -> Result<CsgVoidCutResponse, (StatusCode, String)> {
    if !role.can_edit() {
        return Err((StatusCode::FORBIDDEN, "Editor or Admin role required for CSG void cutting".to_string()));
    }
    if req.voids.len() > MAX_VOIDS_PER_CUT {
        return Err((StatusCode::BAD_REQUEST, format!("at most {MAX_VOIDS_PER_CUT} voids allowed per CSG cut")));
    }
    if req.voids.is_empty() && !req.use_hosted_openings {
        return Err((StatusCode::BAD_REQUEST, "provide at least one void or set use_hosted_openings=true".to_string()));
    }

    // Pre-validate user voids before taking any locks
    let mut void_poly_sets = Vec::with_capacity(req.voids.len());
    for v in &req.voids {
        void_poly_sets.push(validate_and_build_void(v)?);
    }

    // Snapshot target element + optional hosted openings under brief read locks (canonical order: writer -> catalog)
    let (solid_polys, hosted_void_polys, src_min_m, src_max_m, src_yaw_rad) = {
        let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
        let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
        let native_yaws = crate::build_native_yaw_map(&w);
        let target = w
            .elements
            .iter()
            .find(|e| e.id == req.target_element_id && e.placed)
            .ok_or_else(|| (StatusCode::NOT_FOUND, format!("element {} not found", req.target_element_id)))?;
        let min_m = [ft_to_m(target.bbox.min[0]), ft_to_m(target.bbox.min[1]), ft_to_m(target.bbox.min[2])];
        let max_m = [ft_to_m(target.bbox.max[0]), ft_to_m(target.bbox.max[1]), ft_to_m(target.bbox.max[2])];
        let yaw_rad = resolve_element_yaw_rad_with_map(&native_yaws, &cat, target.id);
        let solid = box_polygons(min_m, max_m, yaw_rad);

        let mut hosted = Vec::new();
        if req.use_hosted_openings {
            let wall_cx = 0.5 * (min_m[0] + max_m[0]);
            let wall_cy = 0.5 * (min_m[1] + max_m[1]);
            let wall_dx = (max_m[0] - min_m[0]).abs();
            let wall_dy = (max_m[1] - min_m[1]).abs();
            let pad = wall_dx.min(wall_dy) + 0.20;
            for other in &w.elements {
                if !other.placed || !matches!(other.category, CategoryId::Door | CategoryId::Window) {
                    continue;
                }
                let host_id = cat.element_meta.get(&other.id).and_then(|m| m.host_wall_id);
                if host_id == Some(target.id) {
                    let omin = [ft_to_m(other.bbox.min[0]), ft_to_m(other.bbox.min[1]), ft_to_m(other.bbox.min[2])];
                    let omax = [ft_to_m(other.bbox.max[0]), ft_to_m(other.bbox.max[1]), ft_to_m(other.bbox.max[2])];
                    let oyaw = resolve_element_yaw_rad_with_map(&native_yaws, &cat, other.id);
                    // Project opening corners into host wall's local frame (-yaw_rad around wall center),
                    // pad strictly along the host wall's thickness axis, and emit void aligned to host wall yaw_rad.
                    let ocx = 0.5 * (omin[0] + omax[0]);
                    let ocy = 0.5 * (omin[1] + omax[1]);
                    let mut lx_min = f64::INFINITY;
                    let mut lx_max = f64::NEG_INFINITY;
                    let mut ly_min = f64::INFINITY;
                    let mut ly_max = f64::NEG_INFINITY;
                    for &ox in &[omin[0], omax[0]] {
                        for &oy in &[omin[1], omax[1]] {
                            let world_pt = rotate_xy_around([ox, oy, omin[2]], ocx, ocy, oyaw);
                            let local_pt = rotate_xy_around(world_pt, wall_cx, wall_cy, -yaw_rad);
                            lx_min = lx_min.min(local_pt[0]);
                            lx_max = lx_max.max(local_pt[0]);
                            ly_min = ly_min.min(local_pt[1]);
                            ly_max = ly_max.max(local_pt[1]);
                        }
                    }
                    let (mut ldx, mut ldy) = ((lx_max - lx_min).max(MIN_DIM_M), (ly_max - ly_min).max(MIN_DIM_M));
                    if wall_dx >= wall_dy {
                        ldy += pad;
                    } else {
                        ldx += pad;
                    }
                    let local_center = [0.5 * (lx_min + lx_max), 0.5 * (ly_min + ly_max), 0.5 * (omin[2] + omax[2])];
                    let world_center = rotate_xy_around(local_center, wall_cx, wall_cy, yaw_rad);
                    let vmin = [world_center[0] - ldx * 0.5, world_center[1] - ldy * 0.5, omin[2]];
                    let vmax = [world_center[0] + ldx * 0.5, world_center[1] + ldy * 0.5, omax[2]];
                    hosted.push(box_polygons(vmin, vmax, yaw_rad));
                }
            }
        }
        (solid, hosted, min_m, max_m, yaw_rad)
    };

    void_poly_sets.extend(hosted_void_polys);
    if void_poly_sets.is_empty() {
        return Err((StatusCode::BAD_REQUEST, "no voids or hosted openings found for target element".to_string()));
    }
    if void_poly_sets.len() > MAX_VOIDS_PER_CUT {
        return Err((StatusCode::BAD_REQUEST, format!("total voids exceed cap of {MAX_VOIDS_PER_CUT}")));
    }
    let voids_applied = void_poly_sets.len();
    let user_void_poly_sets: Vec<Vec<Vec<[f64; 3]>>> =
        void_poly_sets.iter().map(|set| set.iter().map(|p| p.vertices.clone()).collect()).collect();

    // Offload CPU-heavy BSP CSG subtraction + T-junction resolution + manifold audit to spawn_blocking
    let (triangles_m, manifold) = tokio::task::spawn_blocking(move || run_csg_subtraction_pipeline(solid_polys, void_poly_sets))
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("CSG boolean worker failed: {e}")))??;

    let new_rec = StudioCsgVoidMeshRecord {
        element_id: req.target_element_id,
        void_count: voids_applied,
        source_bbox_min_m: src_min_m,
        source_bbox_max_m: src_max_m,
        source_yaw_rad: src_yaw_rad,
        triangles_m: triangles_m.clone(),
        manifold: manifold.clone(),
        user_void_poly_sets,
    };

    // Commit atomically under canonical lock order: writer -> history -> catalog (zero-TOCTOU)
    let w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let target = w
        .elements
        .iter()
        .find(|e| e.id == req.target_element_id && e.placed)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("element {} not found", req.target_element_id)))?;
    let target_cat = target.category;
    let ws = workset_for_category(target_cat);
    ensure_workset_not_locked_by_other(state, actor, ws)?;

    // Prune any orphaned CSG meshes whose elements were removed outside delete_element_inner
    let live_ids: HashSet<u32> = w.elements.iter().filter(|e| e.placed).map(|e| e.id).collect();
    cat.csg_void_meshes.retain(|id, _| live_ids.contains(id));

    if !cat.csg_void_meshes.contains_key(&req.target_element_id) && cat.csg_void_meshes.len() >= MAX_CSG_MESHES_IN_CATALOG {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("catalog CSG mesh cap ({MAX_CSG_MESHES_IN_CATALOG}) reached; reset unused cuts first"),
        ));
    }

    let before = cat.csg_void_meshes.insert(req.target_element_id, new_rec.clone());
    let did_change = before.as_ref() != Some(&new_rec);
    if did_change {
        hist.push_undo(StudioCommand::CsgVoidMeshUpdated {
            element_id: req.target_element_id,
            category: target_cat,
            before,
            after: Some(new_rec),
        });
    }
    let (undo_depth, redo_depth) = (hist.undo_stack.len(), hist.redo_stack.len());
    drop(cat);
    drop(hist);
    drop(w);

    if did_change {
        state.emit_studio_event(
            "csg_void_cut",
            actor,
            Some(req.target_element_id),
            Some(format!(
                "CSG void cut on element #{}: {} tris, watertight={}, genus={}, net_vol={:.3}m3",
                req.target_element_id, manifold.triangle_count, manifold.watertight, manifold.genus, manifold.net_volume_m3
            )),
        );
    }

    Ok(CsgVoidCutResponse {
        element_id: req.target_element_id,
        voids_applied,
        manifold,
        undo_depth,
        redo_depth,
        triangles_m: if req.include_triangles { Some(triangles_m) } else { None },
    })
}

pub(crate) fn csg_void_reset_inner(
    state: &StudioState,
    actor: &str,
    role: Role,
    req: CsgVoidResetRequest,
) -> Result<CsgVoidResetResponse, (StatusCode, String)> {
    if !role.can_edit() {
        return Err((StatusCode::FORBIDDEN, "Editor or Admin role required for CSG void reset".to_string()));
    }

    let w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let target = w
        .elements
        .iter()
        .find(|e| e.id == req.target_element_id && e.placed)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("element {} not found", req.target_element_id)))?;
    let target_cat = target.category;
    ensure_workset_not_locked_by_other(state, actor, workset_for_category(target_cat))?;

    let before = cat.csg_void_meshes.remove(&req.target_element_id);
    let did_reset = before.is_some();
    if did_reset {
        hist.push_undo(StudioCommand::CsgVoidMeshUpdated { element_id: req.target_element_id, category: target_cat, before, after: None });
    }
    let (undo_depth, redo_depth) = (hist.undo_stack.len(), hist.redo_stack.len());
    drop(cat);
    drop(hist);
    drop(w);

    if did_reset {
        state.emit_studio_event(
            "csg_void_reset",
            actor,
            Some(req.target_element_id),
            Some(format!("Reset CSG void mesh on element #{}", req.target_element_id)),
        );
    }

    Ok(CsgVoidResetResponse { element_id: req.target_element_id, did_reset, undo_depth, redo_depth })
}

pub(crate) async fn csg_mesh_inspect_inner(
    state: &StudioState,
    req: CsgMeshInspectRequest,
) -> Result<CsgMeshInspectResponse, (StatusCode, String)> {
    let mode_count = usize::from(req.element_id.is_some()) + usize::from(req.family_id.is_some()) + usize::from(req.solid_box_m.is_some());
    if mode_count != 1 {
        return Err((StatusCode::BAD_REQUEST, "specify exactly one of: element_id, family_id, or solid_box_m".to_string()));
    }
    if req.voids.len() > MAX_VOIDS_PER_CUT {
        return Err((StatusCode::BAD_REQUEST, format!("at most {MAX_VOIDS_PER_CUT} voids allowed")));
    }

    if let Some(eid) = req.element_id {
        let (existing, fallback_box) = {
            let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
            let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
            let target = w
                .elements
                .iter()
                .find(|e| e.id == eid && e.placed)
                .ok_or_else(|| (StatusCode::NOT_FOUND, format!("element {eid} not found")))?;
            let native_yaws = crate::build_native_yaw_map(&w);
            let min_m = [ft_to_m(target.bbox.min[0]), ft_to_m(target.bbox.min[1]), ft_to_m(target.bbox.min[2])];
            let max_m = [ft_to_m(target.bbox.max[0]), ft_to_m(target.bbox.max[1]), ft_to_m(target.bbox.max[2])];
            let yaw = resolve_element_yaw_rad_with_map(&native_yaws, &cat, eid);
            if let Some(rec) = cat.csg_void_meshes.get(&eid).filter(|r| r.matches_source(min_m, max_m, yaw)).cloned() {
                (Some(rec), None)
            } else {
                (None, Some((min_m, max_m, yaw)))
            }
        };
        if let Some(rec) = existing {
            return Ok(CsgMeshInspectResponse {
                source: format!("element:{eid}:csg"),
                voids_evaluated: rec.void_count,
                manifold: rec.manifold,
                triangles_m: if req.include_triangles { Some(rec.triangles_m) } else { None },
            });
        }
        let (min_m, max_m, yaw) = fallback_box.ok_or_else(|| (StatusCode::NOT_FOUND, format!("element {eid} not found")))?;
        let solid = box_polygons(min_m, max_m, yaw);
        let (tris, manifold) = tokio::task::spawn_blocking(move || run_csg_subtraction_pipeline(solid, Vec::new()))
            .await
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("CSG inspect worker failed: {e}")))??;
        return Ok(CsgMeshInspectResponse {
            source: format!("element:{eid}:uncut"),
            voids_evaluated: 0,
            manifold,
            triangles_m: if req.include_triangles { Some(tris) } else { None },
        });
    }

    if let Some(fid) = req.family_id {
        let fam = {
            let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
            cat.parametric_families
                .get(&fid)
                .cloned()
                .ok_or_else(|| (StatusCode::NOT_FOUND, format!("parametric family {fid} not found")))?
        };
        let include_tris = req.include_triangles;
        let (voids_evaluated, tris, manifold) = tokio::task::spawn_blocking(move || {
            let mut poly_budget = 0usize;
            let mut solid_polys = Vec::new();
            let mut void_sets = Vec::new();
            for form in &fam.forms {
                let polys = form_spec_to_polygons(form, &fam.evaluated_parameters, &mut poly_budget)?;
                if form.is_void {
                    void_sets.push(polys);
                    if void_sets.len() > MAX_VOIDS_PER_CUT {
                        return Err((
                            StatusCode::BAD_REQUEST,
                            format!("parametric family {fid} exceeds max {MAX_VOIDS_PER_CUT} void forms"),
                        ));
                    }
                } else {
                    solid_polys = csg_union_polys(solid_polys, polys, &mut poly_budget)?;
                }
            }
            if solid_polys.is_empty() {
                return Err((StatusCode::UNPROCESSABLE_ENTITY, format!("parametric family {fid} has no solid forms")));
            }
            let vc = void_sets.len();
            let (tris, diag) = run_csg_subtraction_pipeline(solid_polys, void_sets)?;
            Ok((vc, tris, diag))
        })
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("CSG family inspect worker failed: {e}")))??;

        return Ok(CsgMeshInspectResponse {
            source: format!("family:{fid}"),
            voids_evaluated,
            manifold,
            triangles_m: if include_tris { Some(tris) } else { None },
        });
    }

    let sb = req.solid_box_m.ok_or_else(|| (StatusCode::BAD_REQUEST, "missing solid_box_m".to_string()))?;
    check_finite_vec3(sb.min_m, "solid_box_m.min_m")?;
    check_finite_vec3(sb.max_m, "solid_box_m.max_m")?;
    if !sb.yaw_deg.is_finite() {
        return Err((StatusCode::BAD_REQUEST, "solid_box_m.yaw_deg must be finite".to_string()));
    }
    for i in 0..3 {
        let span = (sb.max_m[i] - sb.min_m[i]).abs();
        if span < MIN_DIM_M || span > MAX_DIM_M {
            return Err((StatusCode::BAD_REQUEST, format!("solid_box_m span on axis {i} must be in [{MIN_DIM_M}, {MAX_DIM_M}]")));
        }
    }
    let mut void_sets = Vec::with_capacity(req.voids.len());
    for v in &req.voids {
        void_sets.push(validate_and_build_void(v)?);
    }
    let voids_evaluated = void_sets.len();
    let solid = box_polygons(sb.min_m, sb.max_m, sb.yaw_deg.to_radians());
    let (tris, manifold) = tokio::task::spawn_blocking(move || run_csg_subtraction_pipeline(solid, void_sets))
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("CSG preview inspect worker failed: {e}")))??;

    Ok(CsgMeshInspectResponse {
        source: "adhoc_preview".to_string(),
        voids_evaluated,
        manifold,
        triangles_m: if req.include_triangles { Some(tris) } else { None },
    })
}

// ---------------------------------------------------------------------------
// HTTP Route Handlers
// ---------------------------------------------------------------------------

pub(crate) async fn api_csg_void_cut(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(raw): Json<Value>,
) -> Result<Json<CsgVoidCutResponse>, (StatusCode, String)> {
    let (principal, role) = require_studio_role_with_member_role(&state, &headers, Role::Editor)?;
    let req: CsgVoidCutRequest =
        serde_json::from_value(raw).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid CSG void-cut request: {e}")))?;
    let res = csg_void_cut_inner(&state, &principal.user, role, req).await?;
    Ok(Json(res))
}

pub(crate) async fn api_csg_void_reset(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(raw): Json<Value>,
) -> Result<Json<CsgVoidResetResponse>, (StatusCode, String)> {
    let (principal, role) = require_studio_role_with_member_role(&state, &headers, Role::Editor)?;
    let req: CsgVoidResetRequest =
        serde_json::from_value(raw).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid CSG void-reset request: {e}")))?;
    let res = csg_void_reset_inner(&state, &principal.user, role, req)?;
    Ok(Json(res))
}

pub(crate) async fn api_csg_mesh_inspect(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(raw): Json<Value>,
) -> Result<Json<CsgMeshInspectResponse>, (StatusCode, String)> {
    let _principal = require_studio_role(&state, &headers, Role::Viewer)?;
    let req: CsgMeshInspectRequest =
        serde_json::from_value(raw).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid CSG inspect request: {e}")))?;
    let res = csg_mesh_inspect_inner(&state, req).await?;
    Ok(Json(res))
}

// ---------------------------------------------------------------------------
// MCP Tool Dispatchers (Tools 376-378)
// ---------------------------------------------------------------------------

pub(crate) async fn mcp_csg_void_cut(state: &StudioState, actor: &str, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let req: CsgVoidCutRequest =
        serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid revcraft_csg_void_cut args: {e}")))?;
    let res = csg_void_cut_inner(state, actor, role, req).await?;
    serde_json::to_value(res).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
}

pub(crate) fn mcp_csg_void_reset(state: &StudioState, actor: &str, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let req: CsgVoidResetRequest =
        serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid revcraft_csg_void_reset args: {e}")))?;
    let res = csg_void_reset_inner(state, actor, role, req)?;
    serde_json::to_value(res).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
}

pub(crate) async fn mcp_csg_mesh_inspect(state: &StudioState, args: Value) -> Result<Value, (StatusCode, String)> {
    let req: CsgMeshInspectRequest =
        serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid revcraft_csg_mesh_inspect args: {e}")))?;
    let res = csg_mesh_inspect_inner(state, req).await?;
    serde_json::to_value(res).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
}
