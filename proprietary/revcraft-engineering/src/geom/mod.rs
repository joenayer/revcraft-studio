//! Layer 0: Pure-Rust f64 geometry kernel, watertight mesh primitives,
//! wall-opening boolean subdivision, 2D polygon ops, and topological invariants.

pub mod curtain_stair;
pub mod curve;
pub mod hlr;
pub mod wave2;

pub use curtain_stair::{
    CurtainGeometry, CurtainSystemSpec, GridLayout, MultiStairGeometry, MultiStairSpec, StairTopology, build_curtain_system,
    build_multi_story_stair, compute_grid_stations,
};
pub use curve::{ResolvedArc, WallCurve, arc_from_bulge, resolve_arc_3pt};
pub use hlr::{
    CutLoop, EdgeKind, HlrConfig, HlrResult, ProjectedSegment, SectionPlane, ViewPreset, VisibilityMode, compute_hlr, extract_section_loops,
};
pub use wave2::{
    JoinConfig, JoinKind, Obb3, RebarCageResult, RebarCageSpec, SectionProperties, TrimmedWallPolygon, WShapeSpec, WallJoinInput,
    extrude_w_shape, generate_rebar_cage, intersect_lines_2d, obb_sat_distance, solve_wall_joins,
};

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Supported BIM length units. Internal coordinates are stored in meters (`f64`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum LengthUnit {
    Mm,
    Cm,
    #[default]
    M,
    In,
    Ft,
}

impl LengthUnit {
    /// Parses a unit string (`mm`, `cm`, `m`, `in`, `ft`).
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "mm" | "millimeters" => Some(Self::Mm),
            "cm" | "centimeters" => Some(Self::Cm),
            "m" | "meters" => Some(Self::M),
            "in" | "inch" | "inches" => Some(Self::In),
            "ft" | "feet" | "foot" => Some(Self::Ft),
            _ => None,
        }
    }

    /// Meters per 1 unit.
    pub const fn meters_per_unit(self) -> f64 {
        match self {
            Self::Mm => 0.001,
            Self::Cm => 0.01,
            Self::M => 1.0,
            Self::In => 0.0254,
            Self::Ft => 0.3048,
        }
    }

    /// Short canonical unit label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Mm => "mm",
            Self::Cm => "cm",
            Self::M => "m",
            Self::In => "in",
            Self::Ft => "ft",
        }
    }

    /// Converts a value in this unit into meters.
    pub const fn to_meters(self, value: f64) -> f64 {
        value * self.meters_per_unit()
    }

    /// Converts a value in meters into this unit.
    pub const fn from_meters(self, meters: f64) -> f64 {
        meters / self.meters_per_unit()
    }
}

/// 2D point/vector in double precision.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub struct Vec2 {
    pub x: f64,
    pub y: f64,
}

impl Vec2 {
    pub const ZERO: Self = Self { x: 0.0, y: 0.0 };

    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }

    pub fn plus(self, other: Self) -> Self {
        Self::new(self.x + other.x, self.y + other.y)
    }

    pub fn minus(self, other: Self) -> Self {
        Self::new(self.x - other.x, self.y - other.y)
    }

    pub fn scale(self, s: f64) -> Self {
        Self::new(self.x * s, self.y * s)
    }

    pub fn dot(self, other: Self) -> f64 {
        self.x * other.x + self.y * other.y
    }

    pub fn cross(self, other: Self) -> f64 {
        self.x * other.y - self.y * other.x
    }

    pub fn length(self) -> f64 {
        (self.x * self.x + self.y * self.y).sqrt()
    }

    pub fn distance(self, other: Self) -> f64 {
        self.minus(other).length()
    }

    pub fn normalize(self) -> Option<Self> {
        let len = self.length();
        if len <= 1e-12 || !len.is_finite() { None } else { Some(self.scale(1.0 / len)) }
    }

    /// Left-hand perpendicular normal (-y, x).
    pub const fn perp_left(self) -> Self {
        Self::new(-self.y, self.x)
    }

    pub fn is_finite(self) -> bool {
        self.x.is_finite() && self.y.is_finite()
    }
}

/// 3D point/vector in right-handed Z-up double precision.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub struct Vec3 {
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

impl Vec3 {
    pub const ZERO: Self = Self { x: 0.0, y: 0.0, z: 0.0 };

    pub const fn new(x: f64, y: f64, z: f64) -> Self {
        Self { x, y, z }
    }

    pub fn plus(self, other: Self) -> Self {
        Self::new(self.x + other.x, self.y + other.y, self.z + other.z)
    }

    pub fn minus(self, other: Self) -> Self {
        Self::new(self.x - other.x, self.y - other.y, self.z - other.z)
    }

    pub fn scale(self, s: f64) -> Self {
        Self::new(self.x * s, self.y * s, self.z * s)
    }

    pub fn dot(self, other: Self) -> f64 {
        self.x * other.x + self.y * other.y + self.z * other.z
    }

    pub fn cross(self, other: Self) -> Self {
        Self::new(self.y * other.z - self.z * other.y, self.z * other.x - self.x * other.z, self.x * other.y - self.y * other.x)
    }

    pub fn length(self) -> f64 {
        self.dot(self).sqrt()
    }

    pub fn distance(self, other: Self) -> f64 {
        self.minus(other).length()
    }

    pub fn normalize(self) -> Option<Self> {
        let len = self.length();
        if len <= 1e-12 || !len.is_finite() { None } else { Some(self.scale(1.0 / len)) }
    }

    pub fn is_finite(self) -> bool {
        self.x.is_finite() && self.y.is_finite() && self.z.is_finite()
    }

    pub fn xy(self) -> Vec2 {
        Vec2::new(self.x, self.y)
    }
}

/// 3D Axis-Aligned Bounding Box.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Aabb3 {
    pub min: Vec3,
    pub max: Vec3,
}

impl Aabb3 {
    pub const fn new(min: Vec3, max: Vec3) -> Self {
        Self { min, max }
    }

    pub fn from_points(points: &[Vec3]) -> Option<Self> {
        let first = *points.first()?;
        let mut min = first;
        let mut max = first;
        for &p in &points[1..] {
            min.x = min.x.min(p.x);
            min.y = min.y.min(p.y);
            min.z = min.z.min(p.z);
            max.x = max.x.max(p.x);
            max.y = max.y.max(p.y);
            max.z = max.z.max(p.z);
        }
        Some(Self { min, max })
    }

    pub fn union(self, other: Self) -> Self {
        Self {
            min: Vec3::new(self.min.x.min(other.min.x), self.min.y.min(other.min.y), self.min.z.min(other.min.z)),
            max: Vec3::new(self.max.x.max(other.max.x), self.max.y.max(other.max.y), self.max.z.max(other.max.z)),
        }
    }

    pub fn size(self) -> Vec3 {
        self.max.minus(self.min)
    }

    pub fn center(self) -> Vec3 {
        self.min.plus(self.max).scale(0.5)
    }

    /// Strict interior overlap volume (returns 0.0 if separated or only touching).
    pub fn overlap_volume(self, other: Self, eps: f64) -> f64 {
        let dx = self.max.x.min(other.max.x) - self.min.x.max(other.min.x);
        let dy = self.max.y.min(other.max.y) - self.min.y.max(other.min.y);
        let dz = self.max.z.min(other.max.z) - self.min.z.max(other.min.z);
        if dx > eps && dy > eps && dz > eps { dx * dy * dz } else { 0.0 }
    }

    /// Returns true if boxes intersect with interior penetration > `eps`.
    pub fn intersects_strict(self, other: Self, eps: f64) -> bool {
        self.overlap_volume(other, eps) > 0.0
    }
}

/// RGB material hint for headless rendering and glTF PBR export.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ColorRgb {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub alpha: f32,
}

impl ColorRgb {
    pub const fn new(r: f32, g: f32, b: f32) -> Self {
        Self { r, g, b, alpha: 1.0 }
    }

    pub const fn rgba(r: f32, g: f32, b: f32, alpha: f32) -> Self {
        Self { r, g, b, alpha }
    }
}

/// Rectangular opening in a wall's local (s, z) frame.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct WallOpeningCutout {
    pub s_min: f64,
    pub s_max: f64,
    pub z_min: f64,
    pub z_max: f64,
}

/// Double-precision triangle mesh with semantic face tags and color.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct PolyMesh {
    pub vertices: Vec<Vec3>,
    pub triangles: Vec<[u32; 3]>,
    pub face_tags: Vec<String>,
    pub color: Option<ColorRgb>,
}

/// Single-pass sort-based topological & geometric invariants.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MeshInvariants {
    pub vertices: usize,
    pub triangles: usize,
    pub boundary_edges: usize,
    pub non_manifold_edges: usize,
    pub volume: f64,
    pub surface_area: f64,
    pub watertight: bool,
    pub finite: bool,
    pub bbox: Option<Aabb3>,
}

impl PolyMesh {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_color(mut self, color: ColorRgb) -> Self {
        self.color = Some(color);
        self
    }

    pub fn push_tri(&mut self, a: u32, b: u32, c: u32, tag: &str) {
        self.triangles.push([a, b, c]);
        self.face_tags.push(tag.to_string());
    }

    pub fn push_quad(&mut self, a: u32, b: u32, c: u32, d: u32, tag: &str) {
        self.push_tri(a, b, c, tag);
        self.push_tri(a, c, d, tag);
    }

    /// Merges `other` into `self` preserving winding and tags.
    pub fn merge(&mut self, other: &Self) {
        let base = self.vertices.len() as u32;
        self.vertices.extend_from_slice(&other.vertices);
        for (idx, &[a, b, c]) in other.triangles.iter().enumerate() {
            self.triangles.push([a + base, b + base, c + base]);
            let tag = other.face_tags.get(idx).map_or("solid", String::as_str);
            self.face_tags.push(tag.to_string());
        }
        if self.color.is_none() {
            self.color = other.color;
        }
    }

    /// Constructs a watertight axis-aligned box `[min, max]`.
    pub fn box_mesh(min: Vec3, max: Vec3, tag: &str) -> Self {
        let mut m = Self::new();
        let x0 = min.x.min(max.x);
        let y0 = min.y.min(max.y);
        let z0 = min.z.min(max.z);
        let x1 = min.x.max(max.x);
        let y1 = min.y.max(max.y);
        let z1 = min.z.max(max.z);
        m.vertices = vec![
            Vec3::new(x0, y0, z0), // 0
            Vec3::new(x1, y0, z0), // 1
            Vec3::new(x1, y1, z0), // 2
            Vec3::new(x0, y1, z0), // 3
            Vec3::new(x0, y0, z1), // 4
            Vec3::new(x1, y0, z1), // 5
            Vec3::new(x1, y1, z1), // 6
            Vec3::new(x0, y1, z1), // 7
        ];
        // Outward-facing CCW winding
        m.push_quad(0, 3, 2, 1, "bottom");
        m.push_quad(4, 5, 6, 7, "top");
        m.push_quad(0, 1, 5, 4, tag);
        m.push_quad(1, 2, 6, 5, tag);
        m.push_quad(2, 3, 7, 6, tag);
        m.push_quad(3, 0, 4, 7, tag);
        m
    }

    /// Constructs a watertight oriented prism along segment `p0 -> p1` with width `thickness`
    /// and vertical span `[z0, z1]`, subdividing around any rectangular `openings` so doors
    /// and windows create true geometric voids.
    pub fn wall_with_openings(p0: Vec2, p1: Vec2, thickness: f64, z0: f64, z1: f64, openings: &[WallOpeningCutout]) -> Self {
        let delta = p1.minus(p0);
        let len = delta.length();
        let Some(dir) = delta.normalize() else {
            return Self::new();
        };
        let n = dir.perp_left().scale(thickness * 0.5);
        let height = (z1 - z0).max(0.0);
        if height <= 1e-9 || thickness <= 1e-9 {
            return Self::new();
        }

        // Collect unique sorted s and z partition coordinates
        let mut s_cuts = vec![0.0_f64, len];
        let mut z_cuts = vec![z0, z1];
        for op in openings {
            let s0 = op.s_min.clamp(0.0, len);
            let s1 = op.s_max.clamp(0.0, len);
            let oz0 = op.z_min.clamp(z0, z1);
            let oz1 = op.z_max.clamp(z0, z1);
            if s1 - s0 > 1e-6 && oz1 - oz0 > 1e-6 {
                s_cuts.push(s0);
                s_cuts.push(s1);
                z_cuts.push(oz0);
                z_cuts.push(oz1);
            }
        }
        s_cuts.sort_by(f64::total_cmp);
        s_cuts.dedup_by(|a, b| (*a - *b).abs() < 1e-7);
        z_cuts.sort_by(f64::total_cmp);
        z_cuts.dedup_by(|a, b| (*a - *b).abs() < 1e-7);

        let mut out = Self::new();
        for sw in s_cuts.windows(2) {
            let (sa, sb) = (sw[0], sw[1]);
            if sb - sa <= 1e-7 {
                continue;
            }
            let smid = 0.5 * (sa + sb);
            for zw in z_cuts.windows(2) {
                let (za, zb) = (zw[0], zw[1]);
                if zb - za <= 1e-7 {
                    continue;
                }
                let zmid = 0.5 * (za + zb);
                let inside_opening = openings
                    .iter()
                    .any(|op| smid > op.s_min + 1e-7 && smid < op.s_max - 1e-7 && zmid > op.z_min + 1e-7 && zmid < op.z_max - 1e-7);
                if inside_opening {
                    continue;
                }
                let a2 = p0.plus(dir.scale(sa));
                let b2 = p0.plus(dir.scale(sb));
                let cell = Self::oriented_quad_prism(a2.minus(n), b2.minus(n), b2.plus(n), a2.plus(n), za, zb, "wall");
                out.merge(&cell);
            }
        }
        out
    }

    /// Watertight vertical prism over a CCW 2D quad `(q0, q1, q2, q3)` from `z0` to `z1`.
    pub fn oriented_quad_prism(q0: Vec2, q1: Vec2, q2: Vec2, q3: Vec2, z0: f64, z1: f64, tag: &str) -> Self {
        let mut m = Self::new();
        m.vertices = vec![
            Vec3::new(q0.x, q0.y, z0),
            Vec3::new(q1.x, q1.y, z0),
            Vec3::new(q2.x, q2.y, z0),
            Vec3::new(q3.x, q3.y, z0),
            Vec3::new(q0.x, q0.y, z1),
            Vec3::new(q1.x, q1.y, z1),
            Vec3::new(q2.x, q2.y, z1),
            Vec3::new(q3.x, q3.y, z1),
        ];
        m.push_quad(0, 3, 2, 1, "bottom");
        m.push_quad(4, 5, 6, 7, "top");
        m.push_quad(0, 1, 5, 4, tag);
        m.push_quad(1, 2, 6, 5, tag);
        m.push_quad(2, 3, 7, 6, tag);
        m.push_quad(3, 0, 4, 7, tag);
        m
    }

    /// Extrudes a simple 2D polygon (automatically ensured CCW) from `z0` to `z1`
    /// using ear-clipping triangulation so concave L-shaped slabs/rooms are watertight.
    pub fn extrude_polygon_2d(poly: &[Vec2], z0: f64, z1: f64, tag: &str) -> Self {
        if poly.len() < 3 || (z1 - z0).abs() <= 1e-9 {
            return Self::new();
        }
        let mut pts: Vec<Vec2> = poly.to_vec();
        if polygon_signed_area_2d(&pts) < 0.0 {
            pts.reverse();
        }
        let n = pts.len();
        let tris = ear_clip_2d(&pts);
        if tris.is_empty() {
            return Self::new();
        }

        let mut m = Self::new();
        for &p in &pts {
            m.vertices.push(Vec3::new(p.x, p.y, z0));
        }
        for &p in &pts {
            m.vertices.push(Vec3::new(p.x, p.y, z1));
        }
        let top_off = n as u32;

        // Bottom cap (reversed winding) & top cap (CCW winding)
        for [a, b, c] in tris {
            m.push_tri(a as u32, c as u32, b as u32, "bottom");
            m.push_tri(top_off + a as u32, top_off + b as u32, top_off + c as u32, "top");
        }
        // Side walls
        for i in 0..n {
            let j = (i + 1) % n;
            m.push_quad(i as u32, j as u32, top_off + j as u32, top_off + i as u32, tag);
        }
        m
    }

    /// Watertight cylinder between `p0` and `p1` with radius `r` and `segments >= 6`.
    pub fn cylinder_mesh(p0: Vec3, p1: Vec3, radius: f64, segments: usize, tag: &str) -> Self {
        let segs = segments.max(6);
        let axis = p1.minus(p0);
        let Some(dir) = axis.normalize() else {
            return Self::new();
        };
        if radius <= 1e-9 {
            return Self::new();
        }
        let ref_v = if dir.z.abs() < 0.9 { Vec3::new(0.0, 0.0, 1.0) } else { Vec3::new(1.0, 0.0, 0.0) };
        let Some(u) = ref_v.cross(dir).normalize() else {
            return Self::new();
        };
        let v = dir.cross(u);

        let mut m = Self::new();
        m.vertices.push(p0); // 0 = bottom center
        m.vertices.push(p1); // 1 = top center
        let bot_start = 2u32;
        let top_start = bot_start + segs as u32;

        for i in 0..segs {
            let theta = std::f64::consts::TAU * (i as f64) / (segs as f64);
            let offset = u.scale(theta.cos() * radius).plus(v.scale(theta.sin() * radius));
            m.vertices.push(p0.plus(offset));
        }
        for i in 0..segs {
            let theta = std::f64::consts::TAU * (i as f64) / (segs as f64);
            let offset = u.scale(theta.cos() * radius).plus(v.scale(theta.sin() * radius));
            m.vertices.push(p1.plus(offset));
        }
        for i in 0..segs {
            let j = (i + 1) % segs;
            let b0 = bot_start + i as u32;
            let b1 = bot_start + j as u32;
            let t0 = top_start + i as u32;
            let t1 = top_start + j as u32;
            m.push_tri(0, b1, b0, "bottom");
            m.push_tri(1, t0, t1, "top");
            m.push_quad(b0, b1, t1, t0, tag);
        }
        m
    }

    /// Stepped watertight stair flight along `dir` from `start` spanning `z0..z1`.
    pub fn stair_flight_mesh(start: Vec2, end: Vec2, width: f64, z0: f64, z1: f64, risers: usize) -> Self {
        let count = risers.max(1);
        let delta = end.minus(start);
        let total_run = delta.length();
        let Some(dir) = delta.normalize() else {
            return Self::new();
        };
        let n = dir.perp_left().scale(width * 0.5);
        let step_run = total_run / (count as f64);
        let step_rise = (z1 - z0) / (count as f64);
        let mut out = Self::new();
        for i in 0..count {
            let s0 = (i as f64) * step_run;
            let s1 = ((i + 1) as f64) * step_run;
            let z_top = z0 + ((i + 1) as f64) * step_rise;
            let z_bot = (z0 + (i as f64) * step_rise - 0.15).max(z0);
            let a = start.plus(dir.scale(s0));
            let b = start.plus(dir.scale(s1));
            let step = Self::oriented_quad_prism(a.minus(n), b.minus(n), b.plus(n), a.plus(n), z_bot, z_top, "stair");
            out.merge(&step);
        }
        out
    }

    /// Computes exact bounding box.
    pub fn bbox(&self) -> Option<Aabb3> {
        Aabb3::from_points(&self.vertices)
    }

    /// Single-pass topological watertightness, signed volume, and surface area check.
    pub fn invariants(&self) -> MeshInvariants {
        let finite = self.vertices.iter().all(|v| v.is_finite());
        let mut directed_edges: BTreeMap<(u32, u32), usize> = BTreeMap::new();
        let mut undirected_edges: BTreeMap<(u32, u32), usize> = BTreeMap::new();
        let mut signed_vol6 = 0.0_f64;
        let mut area = 0.0_f64;

        for &[a, b, c] in &self.triangles {
            let (Some(&va), Some(&vb), Some(&vc)) =
                (self.vertices.get(a as usize), self.vertices.get(b as usize), self.vertices.get(c as usize))
            else {
                continue;
            };
            signed_vol6 += va.dot(vb.cross(vc));
            area += 0.5 * vb.minus(va).cross(vc.minus(va)).length();
            for (u, v) in [(a, b), (b, c), (c, a)] {
                *directed_edges.entry((u, v)).or_insert(0) += 1;
                let key = if u < v { (u, v) } else { (v, u) };
                *undirected_edges.entry(key).or_insert(0) += 1;
            }
        }

        let mut boundary_edges = 0usize;
        let mut non_manifold_edges = 0usize;
        for &count in undirected_edges.values() {
            if count == 1 {
                boundary_edges += 1;
            } else if count > 2 {
                non_manifold_edges += 1;
            }
        }
        let consistent_winding =
            directed_edges.iter().all(|(&(u, v), &cnt)| cnt == 1 && directed_edges.get(&(v, u)).copied().unwrap_or(0) == 1);
        let watertight = finite && !self.triangles.is_empty() && boundary_edges == 0 && non_manifold_edges == 0 && consistent_winding;

        MeshInvariants {
            vertices: self.vertices.len(),
            triangles: self.triangles.len(),
            boundary_edges,
            non_manifold_edges,
            volume: (signed_vol6 / 6.0).abs(),
            surface_area: area,
            watertight,
            finite,
            bbox: self.bbox(),
        }
    }
}

/// Signed area of a 2D polygon (positive = CCW).
pub fn polygon_signed_area_2d(pts: &[Vec2]) -> f64 {
    if pts.len() < 3 {
        return 0.0;
    }
    let mut sum = 0.0;
    for i in 0..pts.len() {
        let a = pts[i];
        let b = pts[(i + 1) % pts.len()];
        sum += a.x * b.y - b.x * a.y;
    }
    0.5 * sum
}

/// Unsigned area of a 2D polygon.
pub fn polygon_area_2d(pts: &[Vec2]) -> f64 {
    polygon_signed_area_2d(pts).abs()
}

/// Perimeter of a closed 2D polygon.
pub fn polygon_perimeter_2d(pts: &[Vec2]) -> f64 {
    if pts.len() < 2 {
        return 0.0;
    }
    let mut perim = 0.0;
    for i in 0..pts.len() {
        perim += pts[i].distance(pts[(i + 1) % pts.len()]);
    }
    perim
}

/// Ray-casting point-in-polygon test.
pub fn point_in_polygon_2d(p: Vec2, poly: &[Vec2]) -> bool {
    if poly.len() < 3 {
        return false;
    }
    let mut inside = false;
    let mut j = poly.len() - 1;
    for i in 0..poly.len() {
        let pi = poly[i];
        let pj = poly[j];
        let intersects = ((pi.y > p.y) != (pj.y > p.y)) && (p.x < (pj.x - pi.x) * (p.y - pi.y) / (pj.y - pi.y + 1e-18) + pi.x);
        if intersects {
            inside = !inside;
        }
        j = i;
    }
    inside
}

/// Simple CCW ear-clipping triangulation returning index triples.
fn ear_clip_2d(pts: &[Vec2]) -> Vec<[usize; 3]> {
    let mut indices: Vec<usize> = (0..pts.len()).collect();
    let mut tris = Vec::with_capacity(pts.len().saturating_sub(2));
    let mut guard = pts.len() * pts.len() + 4;

    while indices.len() > 3 && guard > 0 {
        guard -= 1;
        let m = indices.len();
        let mut clipped = false;
        for i in 0..m {
            let prev = indices[(i + m - 1) % m];
            let curr = indices[i];
            let next = indices[(i + 1) % m];
            let (a, b, c) = (pts[prev], pts[curr], pts[next]);
            if b.minus(a).cross(c.minus(a)) <= 1e-12 {
                continue;
            }
            let any_inside = indices.iter().any(|&k| k != prev && k != curr && k != next && point_in_tri_2d(pts[k], a, b, c));
            if !any_inside {
                tris.push([prev, curr, next]);
                indices.remove(i);
                clipped = true;
                break;
            }
        }
        if !clipped {
            break;
        }
    }
    if indices.len() == 3 {
        tris.push([indices[0], indices[1], indices[2]]);
    }
    tris
}

fn point_in_tri_2d(p: Vec2, a: Vec2, b: Vec2, c: Vec2) -> bool {
    let c1 = b.minus(a).cross(p.minus(a));
    let c2 = c.minus(b).cross(p.minus(b));
    let c3 = a.minus(c).cross(p.minus(c));
    c1 >= -1e-10 && c2 >= -1e-10 && c3 >= -1e-10
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn box_is_watertight_with_exact_volume() {
        let m = PolyMesh::box_mesh(Vec3::ZERO, Vec3::new(4.0, 2.0, 3.0), "box");
        let inv = m.invariants();
        assert!(inv.watertight);
        assert_eq!(inv.boundary_edges, 0);
        assert_eq!(inv.non_manifold_edges, 0);
        assert!((inv.volume - 24.0).abs() < 1e-9);
    }

    #[test]
    fn wall_with_door_and_window_subtracts_exact_opening_volume() {
        let openings = vec![
            WallOpeningCutout { s_min: 1.0, s_max: 2.0, z_min: 0.0, z_max: 2.1 },
            WallOpeningCutout { s_min: 4.0, s_max: 5.5, z_min: 0.9, z_max: 2.1 },
        ];
        let m = PolyMesh::wall_with_openings(Vec2::new(0.0, 0.0), Vec2::new(8.0, 0.0), 0.25, 0.0, 3.0, &openings);
        let inv = m.invariants();
        // Total wall = 8 * 3 * 0.25 = 6.0; door = 1 * 2.1 * 0.25 = 0.525; window = 1.5 * 1.2 * 0.25 = 0.45
        let expected = 6.0 - 0.525 - 0.45;
        assert!((inv.volume - expected).abs() < 1e-6, "got {}", inv.volume);
        assert!(inv.watertight);
    }

    #[test]
    fn l_shaped_polygon_extrusion_is_watertight() {
        let poly = vec![
            Vec2::new(0.0, 0.0),
            Vec2::new(6.0, 0.0),
            Vec2::new(6.0, 2.0),
            Vec2::new(2.0, 2.0),
            Vec2::new(2.0, 5.0),
            Vec2::new(0.0, 5.0),
        ];
        // Area = 6*2 + 2*3 = 18.0 m^2, thickness = 0.2 -> vol = 3.6 m^3
        assert!((polygon_area_2d(&poly) - 18.0).abs() < 1e-9);
        let m = PolyMesh::extrude_polygon_2d(&poly, 0.0, 0.2, "slab");
        let inv = m.invariants();
        assert!(inv.watertight);
        assert!((inv.volume - 3.6).abs() < 1e-6);
    }

    #[test]
    fn cylinder_and_stair_are_watertight() {
        let cyl = PolyMesh::cylinder_mesh(Vec3::ZERO, Vec3::new(0.0, 0.0, 3.0), 0.2, 16, "col");
        assert!(cyl.invariants().watertight);
        let stair = PolyMesh::stair_flight_mesh(Vec2::ZERO, Vec2::new(3.0, 0.0), 1.2, 0.0, 3.0, 16);
        assert!(stair.invariants().watertight);
    }
}
