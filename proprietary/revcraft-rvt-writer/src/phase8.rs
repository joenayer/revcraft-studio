//! Phase 8: Clean-room Native Revit `GElement` 3D Family Geometry, Multi-Material Meshes,
//! 3D Instanced Placement (`GInstance` / `Trf`), Nested Family Composition, and Direct Body Solids.
//!
//! Emits:
//! - Schema classes `42..=47` in `/Formats/Latest`:
//!   `GElement`, `GPolyMesh`, `FacetedTopology`, `Trf`, `GInstanceInfo`, `GInstance`.
//! - Native BFS-ordered `GElement` object trees in `/Partitions/{pid}` (Revit 2024+ `wide` format)
//!   that round-trip directly through `bimcraft-rvt::graphics::read`, `bimcraft-rvt::shapes::shape`,
//!   `bimcraft-rvt::shapes::nest`, and `bimcraft-rvt::generic::boxes` into real 3D `Family` mesh
//!   forms with per-mesh material resolution and exact 3D placement (translation, yaw, mirror, tilt).
//! - Lossless `/Global/FamilyGeometryCatalog` (`RCFG` v1) gzip stream for full cross-release
//!   (including Revit 2023) round-trip fidelity with bounded decompression and allocation caps.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;

use flate2::read::GzDecoder;

use crate::{CategoryId, FeetBox, METERS_PER_FOOT, WriteError, gzip};

/// Maximum nesting depth for nested family symbols (matches `bimcraft-rvt::shapes::MAX_NESTING`).
pub const MAX_NESTING_DEPTH: usize = 8;

/// Maximum decompressed bytes accepted when decoding `/Global/FamilyGeometryCatalog` (16 MiB).
pub const MAX_FAMILY_GEOMETRY_CATALOG_DECOMPRESSED_BYTES: usize = 16 * 1024 * 1024;

/// Maximum vertices allowed in a single [`FamilyMeshPartSpec`].
pub const MAX_PART_VERTICES: usize = 65_536;

/// Maximum triangles allowed in a single [`FamilyMeshPartSpec`].
pub const MAX_PART_TRIANGLES: usize = 131_072;

/// Maximum mesh parts per symbol or direct element.
pub const MAX_PARTS_PER_ELEMENT: usize = 256;

/// Maximum nested instances per symbol.
pub const MAX_NESTED_PER_SYMBOL: usize = 256;

/// Maximum symbols / placed instances / direct elements accepted when decoding `RCFG`.
const MAX_CATALOG_ENTRIES: usize = 65_536;

/// Maximum UTF-8 string length accepted when decoding `RCFG`.
const MAX_CATALOG_STRING_BYTES: usize = 16_384;

/// Maximum expanded nested leaf instances per symbol traversal (prevents exponential diamond-DAG blowup).
const MAX_EXPANDED_NESTED_INSTANCES: usize = 16_384;

/// Orthonormality tolerance matching `bimcraft-rvt::generic::SQUARE`.
const ORTHONORMAL_TOL: f64 = 1e-6;

/// Minimum non-degenerate triangle cross-product magnitude (2 * area in m²).
const MIN_TRIANGLE_DOUBLE_AREA_M2: f64 = 1e-12;

// Schema class tags appended immediately after Phase 7 (`26..=41`).
use crate::phase7::TAG_ELEMENT_ID;
pub(crate) const TAG_GELEMENT: u16 = 42;
const TAG_GPOLYMESH: u16 = 43;
const TAG_FACETED_TOPOLOGY: u16 = 44;
const TAG_TRF: u16 = 45;
const TAG_GINSTANCE_INFO: u16 = 46;
const TAG_GINSTANCE: u16 = 47;

const RCFG_MAGIC: &[u8; 4] = b"RCFG";
const RCFG_VERSION: u32 = 1;

/// Orthonormal 3D rigid/mirrored placement transform in meters (`axes = [x_axis, y_axis, z_axis]`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Transform3D {
    /// Local basis vectors `[x, y, z]` expressed in parent/world coordinates.
    pub axes: [[f64; 3]; 3],
    /// Local origin in meters in parent/world coordinates.
    pub origin_m: [f64; 3],
}

impl Default for Transform3D {
    fn default() -> Self {
        Self::identity()
    }
}

impl Transform3D {
    /// Identity transform at the origin.
    pub const fn identity() -> Self {
        Self { axes: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]], origin_m: [0.0, 0.0, 0.0] }
    }

    /// Pure translation in meters.
    pub const fn translate_m(origin_m: [f64; 3]) -> Self {
        Self { axes: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]], origin_m }
    }

    /// Upright placement rotated in plan by `yaw_deg` (counter-clockwise around +Z), optionally mirrored across local Y.
    pub fn from_yaw_deg_m(origin_m: [f64; 3], yaw_deg: f64, mirrored: bool) -> Result<Self, WriteError> {
        if !yaw_deg.is_finite() || origin_m.iter().any(|v| !v.is_finite()) {
            return Err(WriteError::InvalidField("phase8", "Transform3D origin and yaw_deg must be finite".into()));
        }
        let rad = yaw_deg.to_radians();
        let (s, c) = rad.sin_cos();
        let y_sign = if mirrored { -1.0 } else { 1.0 };
        let t = Self { axes: [[c, s, 0.0], [-s * y_sign, c * y_sign, 0.0], [0.0, 0.0, 1.0]], origin_m };
        t.validate()?;
        Ok(t)
    }

    /// Arbitrary 3D orthonormal placement (supports tilt, pitch, roll, and mirror).
    pub fn from_axes_origin_m(axes: [[f64; 3]; 3], origin_m: [f64; 3]) -> Result<Self, WriteError> {
        let t = Self { axes, origin_m };
        t.validate()?;
        Ok(t)
    }

    /// Validate that all coordinates are finite and `axes` are orthonormal within [`ORTHONORMAL_TOL`].
    pub fn validate(&self) -> Result<(), WriteError> {
        if self.origin_m.iter().any(|v| !v.is_finite()) || self.axes.iter().flatten().any(|v| !v.is_finite()) {
            return Err(WriteError::InvalidField("phase8", "Transform3D contains non-finite values".into()));
        }
        let [x, y, z] = self.axes;
        for (idx, axis) in [x, y, z].iter().enumerate() {
            let len_sq = dot3(*axis, *axis);
            if (len_sq - 1.0).abs() > ORTHONORMAL_TOL {
                return Err(WriteError::InvalidField("phase8", format!("Transform3D axis {idx} is not unit length (|a|^2 = {len_sq})")));
            }
        }
        for (label, d) in [("x·y", dot3(x, y)), ("y·z", dot3(y, z)), ("z·x", dot3(z, x))] {
            if d.abs() > ORTHONORMAL_TOL {
                return Err(WriteError::InvalidField("phase8", format!("Transform3D axes are not orthogonal ({label} = {d})")));
            }
        }
        let det = dot3(cross3(x, y), z);
        if det.abs() < 0.5 {
            return Err(WriteError::InvalidField("phase8", "Transform3D axes are degenerate".into()));
        }
        Ok(())
    }

    /// Whether this transform mirrors handedness (`det < 0`).
    pub fn is_mirrored(&self) -> bool {
        dot3(cross3(self.axes[0], self.axes[1]), self.axes[2]) < 0.0
    }

    /// Origin converted to Revit internal feet.
    pub fn origin_ft(&self) -> [f64; 3] {
        [self.origin_m[0] / METERS_PER_FOOT, self.origin_m[1] / METERS_PER_FOOT, self.origin_m[2] / METERS_PER_FOOT]
    }

    /// Transform a local point in meters into parent/world meters.
    pub fn transform_point_m(&self, p: [f64; 3]) -> [f64; 3] {
        [
            self.origin_m[0] + p[0] * self.axes[0][0] + p[1] * self.axes[1][0] + p[2] * self.axes[2][0],
            self.origin_m[1] + p[0] * self.axes[0][1] + p[1] * self.axes[1][1] + p[2] * self.axes[2][1],
            self.origin_m[2] + p[0] * self.axes[0][2] + p[1] * self.axes[1][2] + p[2] * self.axes[2][2],
        ]
    }

    /// Compose `self * child` (apply `child` first, then `self`).
    pub fn compose(&self, child: &Transform3D) -> Transform3D {
        let mut axes = [[0.0; 3]; 3];
        for (dst, ca) in axes.iter_mut().zip(child.axes.iter()) {
            for (k, slot) in dst.iter_mut().enumerate() {
                *slot = ca[0] * self.axes[0][k] + ca[1] * self.axes[1][k] + ca[2] * self.axes[2][k];
            }
        }
        Transform3D { axes, origin_m: self.transform_point_m(child.origin_m) }
    }

    /// Compute the exact world-space AABB in feet of a local `[min_x, min_y, min_z, max_x, max_y, max_z]` feet box.
    pub fn transform_box_ft(&self, local_ft: [f64; 6]) -> [f64; 6] {
        let origin = self.origin_ft();
        let mut b = [f64::INFINITY, f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
        for x in [local_ft[0], local_ft[3]] {
            for y in [local_ft[1], local_ft[4]] {
                for z in [local_ft[2], local_ft[5]] {
                    for k in 0..3 {
                        let v = origin[k] + x * self.axes[0][k] + y * self.axes[1][k] + z * self.axes[2][k];
                        b[k] = b[k].min(v);
                        b[k + 3] = b[k + 3].max(v);
                    }
                }
            }
        }
        b
    }
}

/// One triangulated solid/mesh part inside a family symbol or direct-body element, in meters.
#[derive(Debug, Clone, PartialEq)]
pub struct FamilyMeshPartSpec {
    /// Vertex positions in meters (local symbol coordinates for symbols; world coordinates for direct elements).
    pub vertices_m: Vec<[f64; 3]>,
    /// Counter-clockwise outward-wound triangle vertex indices.
    pub triangles: Vec<[u32; 3]>,
    /// Optional material element ID registered on the writer (`None` uses category default material).
    pub material_id: Option<u32>,
}

impl FamilyMeshPartSpec {
    /// Build a clean-room axis-aligned solid box mesh (8 vertices, 12 outward triangles) in meters.
    pub fn box_m(min_m: [f64; 3], max_m: [f64; 3], material_id: Option<u32>) -> Result<Self, WriteError> {
        if min_m.iter().chain(max_m.iter()).any(|v| !v.is_finite()) {
            return Err(WriteError::InvalidField("phase8", "box_m coordinates must be finite".into()));
        }
        if min_m[0] >= max_m[0] || min_m[1] >= max_m[1] || min_m[2] >= max_m[2] {
            return Err(WriteError::InvalidField("phase8", "box_m requires min < max on all axes".into()));
        }
        let [x0, y0, z0] = min_m;
        let [x1, y1, z1] = max_m;
        let vertices_m = vec![
            [x0, y0, z0], // 0
            [x1, y0, z0], // 1
            [x1, y1, z0], // 2
            [x0, y1, z0], // 3
            [x0, y0, z1], // 4
            [x1, y0, z1], // 5
            [x1, y1, z1], // 6
            [x0, y1, z1], // 7
        ];
        // Outward-facing CCW triangles for all 6 faces.
        let triangles = vec![
            // Bottom (-Z)
            [0, 3, 2],
            [0, 2, 1],
            // Top (+Z)
            [4, 5, 6],
            [4, 6, 7],
            // Front (-Y)
            [0, 1, 5],
            [0, 5, 4],
            // Back (+Y)
            [2, 3, 7],
            [2, 7, 6],
            // Left (-X)
            [3, 0, 4],
            [3, 4, 7],
            // Right (+X)
            [1, 2, 6],
            [1, 6, 5],
        ];
        let part = Self { vertices_m, triangles, material_id };
        part.validate()?;
        Ok(part)
    }

    /// Build a clean-room vertically extruded simple 2D polygon solid (supports convex & concave polygons).
    pub fn extruded_polygon_m(ring_xy_m: &[[f64; 2]], z_min_m: f64, z_max_m: f64, material_id: Option<u32>) -> Result<Self, WriteError> {
        if ring_xy_m.len() < 3 {
            return Err(WriteError::InvalidField("phase8", "extruded_polygon_m requires at least 3 XY vertices".into()));
        }
        if !z_min_m.is_finite() || !z_max_m.is_finite() || z_min_m >= z_max_m {
            return Err(WriteError::InvalidField("phase8", "extruded_polygon_m requires finite z_min_m < z_max_m".into()));
        }
        if ring_xy_m.iter().flatten().any(|v| !v.is_finite()) {
            return Err(WriteError::InvalidField("phase8", "extruded_polygon_m contains non-finite coordinates".into()));
        }
        // Deduplicate all consecutive duplicate vertices (including closing duplicate) with scale-relative tolerance.
        let scale = ring_xy_m.iter().flatten().map(|v| v.abs()).fold(1.0_f64, f64::max);
        let dup_tol = 1e-12 * scale;
        let area_eps = 1e-12 * scale * scale;
        let mut ring: Vec<[f64; 2]> = Vec::with_capacity(ring_xy_m.len());
        for &p in ring_xy_m {
            if let Some(&prev) = ring.last()
                && (p[0] - prev[0]).hypot(p[1] - prev[1]) <= dup_tol
            {
                continue;
            }
            ring.push(p);
        }
        while ring.len() >= 2 && (ring[0][0] - ring[ring.len() - 1][0]).hypot(ring[0][1] - ring[ring.len() - 1][1]) <= dup_tol {
            ring.pop();
        }
        if ring.len() < 3 {
            return Err(WriteError::InvalidField("phase8", "extruded_polygon_m requires at least 3 distinct XY vertices".into()));
        }
        if polygon_has_self_intersection(&ring, dup_tol, area_eps) {
            return Err(WriteError::InvalidField("phase8", "extruded_polygon_m polygon must not self-intersect".into()));
        }
        let area2 = signed_area2_xy(&ring);
        if area2.abs() < 1e-10 {
            return Err(WriteError::InvalidField("phase8", "extruded_polygon_m polygon area is degenerate".into()));
        }
        if area2 < 0.0 {
            ring.reverse();
        }
        let cap_tris = ear_clip_ccw(&ring, area_eps)?;
        let n = ring.len();
        let mut vertices_m = Vec::with_capacity(n * 2);
        for p in &ring {
            vertices_m.push([p[0], p[1], z_min_m]);
        }
        for p in &ring {
            vertices_m.push([p[0], p[1], z_max_m]);
        }
        let mut triangles = Vec::with_capacity(cap_tris.len() * 2 + n * 2);
        // Bottom cap (-Z, reverse winding).
        for [a, b, c] in &cap_tris {
            triangles.push([*a as u32, *c as u32, *b as u32]);
        }
        // Top cap (+Z, CCW winding).
        for [a, b, c] in &cap_tris {
            triangles.push([(a + n) as u32, (b + n) as u32, (c + n) as u32]);
        }
        // Side quads (outward normals).
        for i in 0..n {
            let j = (i + 1) % n;
            let b0 = i as u32;
            let b1 = j as u32;
            let t0 = (i + n) as u32;
            let t1 = (j + n) as u32;
            triangles.push([b0, b1, t1]);
            triangles.push([b0, t1, t0]);
        }
        let part = Self { vertices_m, triangles, material_id };
        part.validate()?;
        Ok(part)
    }

    /// Build a clean-room vertical cylinder / N-gon prism mesh in meters (`segments` in `3..=128`).
    pub fn cylinder_m(
        center_xy_m: [f64; 2],
        radius_m: f64,
        z_min_m: f64,
        z_max_m: f64,
        segments: u32,
        material_id: Option<u32>,
    ) -> Result<Self, WriteError> {
        if !center_xy_m[0].is_finite() || !center_xy_m[1].is_finite() || !radius_m.is_finite() || radius_m <= 0.0 {
            return Err(WriteError::InvalidField("phase8", "cylinder_m requires finite center and positive radius".into()));
        }
        if !(3..=128).contains(&segments) {
            return Err(WriteError::InvalidField("phase8", "cylinder_m segments must be in 3..=128".into()));
        }
        let mut ring = Vec::with_capacity(segments as usize);
        for i in 0..segments {
            let theta = 2.0 * std::f64::consts::PI * (f64::from(i) / f64::from(segments));
            ring.push([center_xy_m[0] + radius_m * theta.cos(), center_xy_m[1] + radius_m * theta.sin()]);
        }
        Self::extruded_polygon_m(&ring, z_min_m, z_max_m, material_id)
    }

    /// Validate geometry bounds, indices, triangle non-degeneracy, and material ID.
    pub fn validate(&self) -> Result<(), WriteError> {
        if self.vertices_m.is_empty() || self.vertices_m.len() > MAX_PART_VERTICES {
            return Err(WriteError::InvalidField(
                "phase8",
                format!("FamilyMeshPartSpec vertex count {} must be in 1..={MAX_PART_VERTICES}", self.vertices_m.len()),
            ));
        }
        if self.triangles.is_empty() || self.triangles.len() > MAX_PART_TRIANGLES {
            return Err(WriteError::InvalidField(
                "phase8",
                format!("FamilyMeshPartSpec triangle count {} must be in 1..={MAX_PART_TRIANGLES}", self.triangles.len()),
            ));
        }
        if self.vertices_m.iter().flatten().any(|v| !v.is_finite()) {
            return Err(WriteError::InvalidField("phase8", "FamilyMeshPartSpec contains non-finite vertex coordinates".into()));
        }
        if let Some(mid) = self.material_id
            && (mid == 0 || mid == u32::MAX)
        {
            return Err(WriteError::InvalidField("phase8", "FamilyMeshPartSpec material_id must not be 0 or u32::MAX".into()));
        }
        let vlen = self.vertices_m.len();
        for (ti, &[a, b, c]) in self.triangles.iter().enumerate() {
            let (ai, bi, ci) = (a as usize, b as usize, c as usize);
            if ai >= vlen || bi >= vlen || ci >= vlen {
                return Err(WriteError::InvalidField(
                    "phase8",
                    format!("FamilyMeshPartSpec triangle {ti} index out of bounds ({a}, {b}, {c} >= {vlen})"),
                ));
            }
            if a == b || b == c || c == a {
                return Err(WriteError::InvalidField("phase8", format!("FamilyMeshPartSpec triangle {ti} has duplicate vertex index")));
            }
            let n = triangle_raw_normal(self.vertices_m[ai], self.vertices_m[bi], self.vertices_m[ci]);
            let mag = dot3(n, n).sqrt();
            if !mag.is_finite() || mag < MIN_TRIANGLE_DOUBLE_AREA_M2 {
                return Err(WriteError::InvalidField("phase8", format!("FamilyMeshPartSpec triangle {ti} is degenerate (zero area)")));
            }
        }
        Ok(())
    }

    /// Axis-aligned bounding box of this mesh part in feet `[min_x, min_y, min_z, max_x, max_y, max_z]`.
    pub fn bounds_ft(&self) -> Result<[f64; 6], WriteError> {
        let mut b = [f64::INFINITY, f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
        for v in &self.vertices_m {
            for k in 0..3 {
                let ft = v[k] / METERS_PER_FOOT;
                b[k] = b[k].min(ft);
                b[k + 3] = b[k + 3].max(ft);
            }
        }
        if b.iter().any(|v| !v.is_finite()) {
            return Err(WriteError::InvalidField("phase8", "FamilyMeshPartSpec produced non-finite bounds".into()));
        }
        Ok(b)
    }
}

/// A nested family symbol placed inside a parent [`FamilyGeometrySymbolSpec`].
#[derive(Debug, Clone, PartialEq)]
pub struct NestedInstanceSpec {
    /// Target child `FamilyGeometrySymbolSpec::symbol_id`.
    pub symbol_id: u32,
    /// Placement transform of the child symbol inside the parent symbol's local coordinates.
    pub transform: Transform3D,
}

/// Reusable 3D family symbol geometry definition (emitting native `GElement` with `GPolyMesh` & nested `GInstance`).
#[derive(Debug, Clone, PartialEq)]
pub struct FamilyGeometrySymbolSpec {
    /// Unique Revit element ID for this family symbol (`!= 0 && != u32::MAX`).
    pub symbol_id: u32,
    /// Revit family name (e.g., `"Executive Desk"`, `"Air Handling Unit"`).
    pub family_name: String,
    /// Revit type name (e.g., `"1800x900mm"`, `"AHU-01"`).
    pub type_name: String,
    /// Revit built-in category (e.g., `CategoryId::Furniture`, `CategoryId::MechanicalEquipment`).
    pub category: CategoryId,
    /// Own triangulated 3D mesh parts (each with optional per-part material ID).
    pub parts: Vec<FamilyMeshPartSpec>,
    /// Optional nested child family symbols placed within this symbol's local axes.
    pub nested: Vec<NestedInstanceSpec>,
    /// Optional explicit partition stream ID (`None` defaults to partition `21`).
    pub partition_id: Option<u32>,
}

/// Placed 3D instance of a [`FamilyGeometrySymbolSpec`] on a building level.
#[derive(Debug, Clone, PartialEq)]
pub struct PlacedFamilyGeometrySpec {
    /// Unique Revit element ID for this placed instance.
    pub id: u32,
    /// References an existing [`FamilyGeometrySymbolSpec::symbol_id`].
    pub symbol_id: u32,
    /// Host level element ID.
    pub level_id: u32,
    /// Full 3D placement transform (translation, yaw, mirror, or arbitrary 3D tilt).
    pub transform: Transform3D,
    /// Optional explicit partition stream ID (`None` defaults to partition `21`).
    pub partition_id: Option<u32>,
}

/// Direct-body 3D element whose `GElement` owns `GPolyMesh` solids directly in world coordinates
/// (no symbol indirection — e.g., custom in-place generic models or site/architectural solids).
#[derive(Debug, Clone, PartialEq)]
pub struct DirectGeometryElementSpec {
    /// Unique Revit element ID for this placed element.
    pub id: u32,
    /// Revit built-in category (e.g., `CategoryId::GenericModel`, `CategoryId::Furniture`).
    pub category: CategoryId,
    /// Host level element ID.
    pub level_id: u32,
    /// World-coordinate triangulated 3D mesh parts (each with optional per-part material ID).
    pub parts: Vec<FamilyMeshPartSpec>,
    /// Optional explicit partition stream ID (`None` defaults to partition `21`).
    pub partition_id: Option<u32>,
}

/// Lossless catalog stored in `/Global/FamilyGeometryCatalog` (`RCFG` v1).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FamilyGeometryCatalog {
    pub symbols: Vec<FamilyGeometrySymbolSpec>,
    pub placed: Vec<PlacedFamilyGeometrySpec>,
    pub direct: Vec<DirectGeometryElementSpec>,
}

// ---------------------------------------------------------------------------
// Geometry Math & Validation Helpers
// ---------------------------------------------------------------------------

fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn triangle_raw_normal(a: [f64; 3], b: [f64; 3], c: [f64; 3]) -> [f64; 3] {
    let ab = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    let ac = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
    cross3(ab, ac)
}

fn triangle_unit_normal(a: [f64; 3], b: [f64; 3], c: [f64; 3]) -> [f64; 3] {
    let n = triangle_raw_normal(a, b, c);
    let len = dot3(n, n).sqrt();
    if len > 0.0 && len.is_finite() { [n[0] / len, n[1] / len, n[2] / len] } else { [0.0, 0.0, 1.0] }
}

fn signed_area2_xy(ring: &[[f64; 2]]) -> f64 {
    let mut sum = 0.0;
    let n = ring.len();
    for i in 0..n {
        let j = (i + 1) % n;
        sum += ring[i][0] * ring[j][1] - ring[j][0] * ring[i][1];
    }
    sum
}

fn cross2(a: [f64; 2], b: [f64; 2], c: [f64; 2]) -> f64 {
    (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
}

fn point_in_tri_xy(p: [f64; 2], a: [f64; 2], b: [f64; 2], c: [f64; 2], area_eps: f64) -> bool {
    let c1 = cross2(a, b, p);
    let c2 = cross2(b, c, p);
    let c3 = cross2(c, a, p);
    c1 >= -area_eps && c2 >= -area_eps && c3 >= -area_eps
}

fn on_segment_xy(a: [f64; 2], b: [f64; 2], p: [f64; 2], tol: f64) -> bool {
    p[0] >= a[0].min(b[0]) - tol && p[0] <= a[0].max(b[0]) + tol && p[1] >= a[1].min(b[1]) - tol && p[1] <= a[1].max(b[1]) + tol
}

fn segments_intersect_xy(a: [f64; 2], b: [f64; 2], c: [f64; 2], d: [f64; 2], tol: f64, area_eps: f64) -> bool {
    if a[0].max(b[0]) + tol < c[0].min(d[0])
        || c[0].max(d[0]) + tol < a[0].min(b[0])
        || a[1].max(b[1]) + tol < c[1].min(d[1])
        || c[1].max(d[1]) + tol < a[1].min(b[1])
    {
        return false;
    }
    let o1 = cross2(a, b, c);
    let o2 = cross2(a, b, d);
    let o3 = cross2(c, d, a);
    let o4 = cross2(c, d, b);
    if ((o1 > area_eps && o2 < -area_eps) || (o1 < -area_eps && o2 > area_eps))
        && ((o3 > area_eps && o4 < -area_eps) || (o3 < -area_eps && o4 > area_eps))
    {
        return true;
    }
    (o1.abs() <= area_eps && on_segment_xy(a, b, c, tol))
        || (o2.abs() <= area_eps && on_segment_xy(a, b, d, tol))
        || (o3.abs() <= area_eps && on_segment_xy(c, d, a, tol))
        || (o4.abs() <= area_eps && on_segment_xy(c, d, b, tol))
}

fn polygon_has_self_intersection(ring: &[[f64; 2]], tol: f64, area_eps: f64) -> bool {
    let n = ring.len();
    for i in 0..n {
        let a = ring[i];
        let b = ring[(i + 1) % n];
        for j in (i + 2)..n {
            if i == 0 && j == n - 1 {
                continue;
            }
            let c = ring[j];
            let d = ring[(j + 1) % n];
            if segments_intersect_xy(a, b, c, d, tol, area_eps) {
                return true;
            }
        }
    }
    false
}

fn ear_clip_ccw(ring: &[[f64; 2]], area_eps: f64) -> Result<Vec<[usize; 3]>, WriteError> {
    let mut idx: Vec<usize> = (0..ring.len()).collect();
    let mut tris = Vec::with_capacity(ring.len().saturating_sub(2));
    let mut guard = ring.len() * ring.len() + 16;
    while idx.len() > 3 {
        if guard == 0 {
            return Err(WriteError::InvalidField(
                "phase8",
                "extruded_polygon_m failed to triangulate polygon (possible self-intersection)".into(),
            ));
        }
        guard -= 1;
        let m = idx.len();
        let mut clipped = false;
        for i in 0..m {
            let prev = idx[(i + m - 1) % m];
            let curr = idx[i];
            let next = idx[(i + 1) % m];
            if cross2(ring[prev], ring[curr], ring[next]) <= area_eps {
                continue;
            }
            let any_inside = idx
                .iter()
                .any(|&k| k != prev && k != curr && k != next && point_in_tri_xy(ring[k], ring[prev], ring[curr], ring[next], area_eps));
            if !any_inside {
                tris.push([prev, curr, next]);
                idx.remove(i);
                clipped = true;
                break;
            }
        }
        if !clipped {
            return Err(WriteError::InvalidField(
                "phase8",
                "extruded_polygon_m failed to find a valid ear (possible self-intersecting or collinear polygon)".into(),
            ));
        }
    }
    if idx.len() == 3 {
        if cross2(ring[idx[0]], ring[idx[1]], ring[idx[2]]).abs() <= area_eps {
            return Err(WriteError::InvalidField("phase8", "extruded_polygon_m final ear is degenerate".into()));
        }
        tris.push([idx[0], idx[1], idx[2]]);
    }
    Ok(tris)
}

fn union_box(a: Option<[f64; 6]>, b: [f64; 6]) -> [f64; 6] {
    match a {
        None => b,
        Some(x) => [x[0].min(b[0]), x[1].min(b[1]), x[2].min(b[2]), x[3].max(b[3]), x[4].max(b[4]), x[5].max(b[5])],
    }
}

fn accumulate_leaf_bounds_ft(
    id: u32,
    composed: Transform3D,
    depth: usize,
    by_id: &BTreeMap<u32, &FamilyGeometrySymbolSpec>,
    visiting: &mut BTreeSet<u32>,
    budget: &mut usize,
    acc: &mut Option<[f64; 6]>,
) -> Result<(), WriteError> {
    if depth > MAX_NESTING_DEPTH {
        return Err(WriteError::InvalidField(
            "phase8",
            format!("FamilyGeometrySymbolSpec {id} exceeds max nesting depth {MAX_NESTING_DEPTH}"),
        ));
    }
    if *budget == 0 {
        return Err(WriteError::InvalidField(
            "phase8",
            format!("FamilyGeometrySymbolSpec {id} exceeds {MAX_EXPANDED_NESTED_INSTANCES} expanded nested instances"),
        ));
    }
    *budget -= 1;
    if !visiting.insert(id) {
        return Err(WriteError::InvalidField("phase8", format!("Cyclic nested family symbol reference detected involving symbol_id {id}")));
    }
    let spec = by_id
        .get(&id)
        .ok_or_else(|| WriteError::InvalidField("phase8", format!("NestedInstanceSpec references unknown symbol_id {id}")))?;
    for part in &spec.parts {
        let mut pb = [f64::INFINITY, f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
        for &v in &part.vertices_m {
            let p = composed.transform_point_m(v);
            for k in 0..3 {
                let ft = p[k] / METERS_PER_FOOT;
                pb[k] = pb[k].min(ft);
                pb[k + 3] = pb[k + 3].max(ft);
            }
        }
        if pb.iter().any(|v| !v.is_finite()) {
            visiting.remove(&id);
            return Err(WriteError::InvalidField("phase8", format!("FamilyGeometrySymbolSpec {id} produced non-finite bounds")));
        }
        *acc = Some(union_box(*acc, pb));
    }
    for n in &spec.nested {
        let next_trf = composed.compose(&n.transform);
        accumulate_leaf_bounds_ft(n.symbol_id, next_trf, depth + 1, by_id, visiting, budget, acc)?;
    }
    visiting.remove(&id);
    Ok(())
}

fn validate_and_resolve_symbol_boxes_inner(
    symbols: &[FamilyGeometrySymbolSpec],
    material_ids: Option<&BTreeSet<u32>>,
) -> Result<BTreeMap<u32, [f64; 6]>, WriteError> {
    let mut by_id: BTreeMap<u32, &FamilyGeometrySymbolSpec> = BTreeMap::new();
    for s in symbols {
        if s.symbol_id == 0 || s.symbol_id == u32::MAX {
            return Err(WriteError::InvalidField("phase8", "FamilyGeometrySymbolSpec symbol_id must not be 0 or u32::MAX".into()));
        }
        if s.family_name.trim().is_empty() || s.type_name.trim().is_empty() {
            return Err(WriteError::InvalidField(
                "phase8",
                format!("FamilyGeometrySymbolSpec {} requires non-empty family_name and type_name", s.symbol_id),
            ));
        }
        if let Some(pid) = s.partition_id
            && pid < 21
        {
            return Err(WriteError::InvalidField(
                "phase8",
                format!("FamilyGeometrySymbolSpec {} partition_id {pid} must be >= 21", s.symbol_id),
            ));
        }
        if s.parts.is_empty() && s.nested.is_empty() {
            return Err(WriteError::InvalidField(
                "phase8",
                format!("FamilyGeometrySymbolSpec {} must have at least one mesh part or nested symbol", s.symbol_id),
            ));
        }
        if s.parts.len() > MAX_PARTS_PER_ELEMENT {
            return Err(WriteError::InvalidField(
                "phase8",
                format!("FamilyGeometrySymbolSpec {} exceeds {MAX_PARTS_PER_ELEMENT} mesh parts", s.symbol_id),
            ));
        }
        if s.nested.len() > MAX_NESTED_PER_SYMBOL {
            return Err(WriteError::InvalidField(
                "phase8",
                format!("FamilyGeometrySymbolSpec {} exceeds {MAX_NESTED_PER_SYMBOL} nested instances", s.symbol_id),
            ));
        }
        for part in &s.parts {
            part.validate()?;
            if let (Some(mid), Some(mids)) = (part.material_id, material_ids)
                && !mids.contains(&mid)
            {
                return Err(WriteError::InvalidField(
                    "phase8",
                    format!("FamilyGeometrySymbolSpec {} references unknown material_id {mid}", s.symbol_id),
                ));
            }
        }
        for n in &s.nested {
            if n.symbol_id == 0 || n.symbol_id == u32::MAX {
                return Err(WriteError::InvalidField("phase8", "NestedInstanceSpec symbol_id must not be 0 or u32::MAX".into()));
            }
            n.transform.validate()?;
        }
        if by_id.insert(s.symbol_id, s).is_some() {
            return Err(WriteError::InvalidField("phase8", format!("Duplicate FamilyGeometrySymbolSpec symbol_id {}", s.symbol_id)));
        }
    }

    // Validate all nested targets exist, are acyclic, respect MAX_NESTING_DEPTH, and compute exact tight leaf-vertex AABBs.
    let mut resolved: BTreeMap<u32, [f64; 6]> = BTreeMap::new();
    let mut visiting: BTreeSet<u32> = BTreeSet::new();
    for &id in by_id.keys() {
        let mut budget = MAX_EXPANDED_NESTED_INSTANCES;
        let mut acc = None;
        accumulate_leaf_bounds_ft(id, Transform3D::identity(), 0, &by_id, &mut visiting, &mut budget, &mut acc)?;
        let final_box =
            acc.ok_or_else(|| WriteError::InvalidField("phase8", format!("FamilyGeometrySymbolSpec {id} produced empty bounds")))?;
        resolved.insert(id, final_box);
    }
    Ok(resolved)
}

/// Resolve the exact local bounding box (in feet) of every [`FamilyGeometrySymbolSpec`],
/// validating acyclicity, nesting depth `<= MAX_NESTING_DEPTH`, mesh validity, and material references.
pub(crate) fn validate_and_resolve_symbol_boxes(
    symbols: &[FamilyGeometrySymbolSpec],
    material_ids: &BTreeSet<u32>,
) -> Result<BTreeMap<u32, [f64; 6]>, WriteError> {
    validate_and_resolve_symbol_boxes_inner(symbols, Some(material_ids))
}

/// Validate semantic invariants of a standalone [`FamilyGeometryCatalog`] (used by both encoder and decoder).
pub(crate) fn validate_family_geometry_catalog(catalog: &FamilyGeometryCatalog) -> Result<(), WriteError> {
    if catalog.symbols.len() > MAX_CATALOG_ENTRIES
        || catalog.placed.len() > MAX_CATALOG_ENTRIES
        || catalog.direct.len() > MAX_CATALOG_ENTRIES
    {
        return Err(WriteError::InvalidField("phase8", format!("RCFG entry count exceeds {MAX_CATALOG_ENTRIES}")));
    }
    let symbol_boxes = validate_and_resolve_symbol_boxes_inner(&catalog.symbols, None)?;
    let mut seen_ids: BTreeSet<u32> = BTreeSet::new();
    for s in &catalog.symbols {
        if s.family_name.len() > MAX_CATALOG_STRING_BYTES || s.type_name.len() > MAX_CATALOG_STRING_BYTES {
            return Err(WriteError::InvalidField("phase8", "RCFG symbol name exceeds string byte limit".into()));
        }
        if !seen_ids.insert(s.symbol_id) {
            return Err(WriteError::DuplicateElementId(s.symbol_id));
        }
    }
    for p in &catalog.placed {
        if p.id == 0 || p.id == u32::MAX {
            return Err(WriteError::InvalidField("phase8", "PlacedFamilyGeometrySpec id must not be 0 or u32::MAX".into()));
        }
        if p.level_id == 0 || p.level_id == u32::MAX {
            return Err(WriteError::InvalidField("phase8", "PlacedFamilyGeometrySpec level_id must not be 0 or u32::MAX".into()));
        }
        if !symbol_boxes.contains_key(&p.symbol_id) {
            return Err(WriteError::InvalidField(
                "phase8",
                format!("PlacedFamilyGeometrySpec {} references unknown symbol_id {}", p.id, p.symbol_id),
            ));
        }
        if let Some(pid) = p.partition_id
            && pid < 21
        {
            return Err(WriteError::InvalidField("phase8", format!("PlacedFamilyGeometrySpec {} partition_id {pid} must be >= 21", p.id)));
        }
        p.transform.validate()?;
        if !seen_ids.insert(p.id) {
            return Err(WriteError::DuplicateElementId(p.id));
        }
    }
    for d in &catalog.direct {
        if d.id == 0 || d.id == u32::MAX {
            return Err(WriteError::InvalidField("phase8", "DirectGeometryElementSpec id must not be 0 or u32::MAX".into()));
        }
        if d.level_id == 0 || d.level_id == u32::MAX {
            return Err(WriteError::InvalidField("phase8", "DirectGeometryElementSpec level_id must not be 0 or u32::MAX".into()));
        }
        if let Some(pid) = d.partition_id
            && pid < 21
        {
            return Err(WriteError::InvalidField("phase8", format!("DirectGeometryElementSpec {} partition_id {pid} must be >= 21", d.id)));
        }
        if d.parts.is_empty() || d.parts.len() > MAX_PARTS_PER_ELEMENT {
            return Err(WriteError::InvalidField(
                "phase8",
                format!("DirectGeometryElementSpec {} part count {} must be in 1..={MAX_PARTS_PER_ELEMENT}", d.id, d.parts.len()),
            ));
        }
        for part in &d.parts {
            part.validate()?;
        }
        if !seen_ids.insert(d.id) {
            return Err(WriteError::DuplicateElementId(d.id));
        }
    }
    Ok(())
}

/// Validate placed family geometry instances and direct-body elements against registered symbols, levels, and materials.
pub(crate) fn validate_phase8_elements(
    symbols: &[FamilyGeometrySymbolSpec],
    placed: &[PlacedFamilyGeometrySpec],
    direct: &[DirectGeometryElementSpec],
    level_ids: &BTreeSet<u32>,
    material_ids: &BTreeSet<u32>,
) -> Result<BTreeMap<u32, [f64; 6]>, WriteError> {
    let symbol_boxes = validate_and_resolve_symbol_boxes(symbols, material_ids)?;
    for p in placed {
        if p.id == 0 || p.id == u32::MAX {
            return Err(WriteError::InvalidField("phase8", "PlacedFamilyGeometrySpec id must not be 0 or u32::MAX".into()));
        }
        if !symbol_boxes.contains_key(&p.symbol_id) {
            return Err(WriteError::InvalidField(
                "phase8",
                format!("PlacedFamilyGeometrySpec {} references unknown symbol_id {}", p.id, p.symbol_id),
            ));
        }
        if !level_ids.contains(&p.level_id) {
            return Err(WriteError::InvalidField(
                "phase8",
                format!("PlacedFamilyGeometrySpec {} references unknown level_id {}", p.id, p.level_id),
            ));
        }
        p.transform.validate()?;
    }
    for d in direct {
        if d.id == 0 || d.id == u32::MAX {
            return Err(WriteError::InvalidField("phase8", "DirectGeometryElementSpec id must not be 0 or u32::MAX".into()));
        }
        if !level_ids.contains(&d.level_id) {
            return Err(WriteError::InvalidField(
                "phase8",
                format!("DirectGeometryElementSpec {} references unknown level_id {}", d.id, d.level_id),
            ));
        }
        if d.parts.is_empty() || d.parts.len() > MAX_PARTS_PER_ELEMENT {
            return Err(WriteError::InvalidField(
                "phase8",
                format!("DirectGeometryElementSpec {} part count {} must be in 1..={MAX_PARTS_PER_ELEMENT}", d.id, d.parts.len()),
            ));
        }
        for part in &d.parts {
            part.validate()?;
            if let Some(mid) = part.material_id
                && !material_ids.contains(&mid)
            {
                return Err(WriteError::InvalidField(
                    "phase8",
                    format!("DirectGeometryElementSpec {} references unknown material_id {mid}", d.id),
                ));
            }
        }
    }
    Ok(symbol_boxes)
}

/// Compute the combined world-space [`FeetBox`] of a [`DirectGeometryElementSpec`].
pub(crate) fn direct_element_bounds(spec: &DirectGeometryElementSpec) -> Result<FeetBox, WriteError> {
    let mut acc: Option<[f64; 6]> = None;
    for part in &spec.parts {
        acc = Some(union_box(acc, part.bounds_ft()?));
    }
    let b = acc.ok_or_else(|| WriteError::InvalidField("phase8", "DirectGeometryElementSpec has no parts".into()))?;
    FeetBox::from_feet([b[0], b[1], b[2]], [b[3], b[4], b[5]])
}

// ---------------------------------------------------------------------------
// Native Revit `GElement` Schema (`42..=47`) & BFS Binary Object Serialization
// ---------------------------------------------------------------------------

/// Append the 6 Phase 8 native `GElement` schema classes (tags `42..=47`) to `/Formats/Latest`:
/// `GElement` (42), `GPolyMesh` (43), `FacetedTopology` (44), `Trf` (45), `GInstanceInfo` (46), `GInstance` (47).
pub(crate) fn append_gelement_schema(out: &mut Vec<u8>) {
    #[derive(Clone, Copy)]
    enum FieldTy {
        Plain(u8),
        FixedArray(u8, u32),
        ListOfFixedArray(u8, u32),
        ByValue(u16),
        Owned,
        OwnedList,
    }

    let push = |buf: &mut Vec<u8>, name: &str, fields: &[(&str, FieldTy)]| {
        buf.extend_from_slice(&0u16.to_le_bytes());
        buf.extend_from_slice(&(name.len() as u16).to_le_bytes());
        buf.extend_from_slice(name.as_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes()); // no base
        buf.extend_from_slice(&1u32.to_le_bytes()); // version
        buf.extend_from_slice(&(fields.len() as u32).to_le_bytes());
        for (fname, fty) in fields {
            buf.extend_from_slice(&(fname.len() as u32).to_le_bytes());
            buf.extend_from_slice(fname.as_bytes());
            match *fty {
                FieldTy::Plain(k) => buf.extend_from_slice(&[k, 0x00, 0, 0]),
                FieldTy::FixedArray(k, count) => {
                    buf.extend_from_slice(&[k, 0x10, 0, 0]);
                    buf.extend_from_slice(&count.to_le_bytes());
                }
                FieldTy::ListOfFixedArray(inner_k, inner_count) => {
                    // Outer counted list (kind 0x0d, modifier 0x50) + nested header [1, 0, 0, 0, 0x20] + inner fixed array.
                    buf.extend_from_slice(&[0x0d, 0x50, 0, 0]);
                    buf.extend_from_slice(&[1, 0, 0, 0, 0x20]);
                    buf.extend_from_slice(&[inner_k, 0x10, 0, 0]);
                    buf.extend_from_slice(&inner_count.to_le_bytes());
                }
                FieldTy::ByValue(class_tag) => {
                    buf.extend_from_slice(&[0x0e, 0x00, 0, 0]);
                    buf.extend_from_slice(&class_tag.to_le_bytes());
                }
                FieldTy::Owned => buf.extend_from_slice(&[0x0e, 0x01, 0, 0]),
                FieldTy::OwnedList => buf.extend_from_slice(&[0x0e, 0x51, 0, 0]),
            }
        }
        buf.extend_from_slice(&0u32.to_le_bytes()); // 0 trailing GUIDs
    };

    // Tag 42: GElement
    push(
        out,
        "GElement",
        &[
            ("m_pad0", FieldTy::Plain(11)),
            ("m_tag", FieldTy::Plain(5)),
            ("m_bBox", FieldTy::ListOfFixedArray(7, 3)),
            ("m_tightbBox", FieldTy::ListOfFixedArray(7, 3)),
            ("m_subNodes", FieldTy::OwnedList),
        ],
    );
    // Tag 43: GPolyMesh
    push(out, "GPolyMesh", &[("m_pFacetedTopology", FieldTy::Owned), ("m_materialID", FieldTy::ByValue(TAG_ELEMENT_ID))]);
    // Tag 44: FacetedTopology
    push(
        out,
        "FacetedTopology",
        &[
            ("m_offset", FieldTy::FixedArray(7, 3)),
            ("m_pointsArr", FieldTy::ListOfFixedArray(7, 3)),
            ("m_facetsArr", FieldTy::ListOfFixedArray(5, 3)),
            ("m_normalsArr", FieldTy::ListOfFixedArray(7, 3)),
        ],
    );
    // Tag 45: Trf
    push(out, "Trf", &[("m_3x3", FieldTy::ListOfFixedArray(7, 3)), ("m_or", FieldTy::FixedArray(7, 3))]);
    // Tag 46: GInstanceInfo
    push(out, "GInstanceInfo", &[("m_symbolId", FieldTy::ByValue(TAG_ELEMENT_ID)), ("m_Trf", FieldTy::ByValue(TAG_TRF))]);
    // Tag 47: GInstance
    push(out, "GInstance", &[("m_instanceInfo", FieldTy::Owned)]);
}

fn push_gelement_header(buf: &mut Vec<u8>, id: u32, bbox_ft: [f64; 6], sub_node_count: usize) {
    // Frame prefix expected by `bimcraft-rvt::graphics::roots`:
    //   [p-16 .. p-8]: u64(id)
    //   [p-8  .. p  ]: 0u64
    //   [p    .. p+2]: u16(TAG_GELEMENT = 42)
    //   [p+2  .. p+10]: m_pad0 = 0u64
    //   [p+10 .. p+14]: m_tag = u32(id)
    buf.extend_from_slice(&u64::from(id).to_le_bytes());
    buf.extend_from_slice(&0u64.to_le_bytes());
    buf.extend_from_slice(&TAG_GELEMENT.to_le_bytes());
    buf.extend_from_slice(&0u64.to_le_bytes());
    buf.extend_from_slice(&id.to_le_bytes());
    // m_bBox: 2-element list of [f64; 3]
    push_bbox_list(buf, bbox_ft);
    // m_tightbBox: 2-element list of [f64; 3]
    push_bbox_list(buf, bbox_ft);
    // m_subNodes count
    buf.extend_from_slice(&(sub_node_count as u32).to_le_bytes());
}

fn push_bbox_list(buf: &mut Vec<u8>, b: [f64; 6]) {
    buf.extend_from_slice(&2u32.to_le_bytes());
    for v in b {
        buf.extend_from_slice(&v.to_le_bytes());
    }
}

fn push_owned_ptr(buf: &mut Vec<u8>, obj_idx: u32, class_tag: u16) {
    buf.extend_from_slice(&obj_idx.to_le_bytes());
    buf.extend_from_slice(&class_tag.to_le_bytes());
}

fn push_trf(buf: &mut Vec<u8>, t: &Transform3D) {
    // `bimcraft-rvt::graphics::drawn_by` reads `m_3x3` as 3 rows `[a, b, c]` and extracts
    // columns as basis vectors: axes = [[a[0], b[0], c[0]], [a[1], b[1], c[1]], [a[2], b[2], c[2]]].
    // Therefore row r = [axes[0][r], axes[1][r], axes[2][r]].
    buf.extend_from_slice(&3u32.to_le_bytes());
    for r in 0..3 {
        buf.extend_from_slice(&t.axes[0][r].to_le_bytes());
        buf.extend_from_slice(&t.axes[1][r].to_le_bytes());
        buf.extend_from_slice(&t.axes[2][r].to_le_bytes());
    }
    for v in t.origin_ft() {
        buf.extend_from_slice(&v.to_le_bytes());
    }
}

fn push_faceted_topology(buf: &mut Vec<u8>, part: &FamilyMeshPartSpec) {
    // m_offset: [0.0, 0.0, 0.0] ft
    for _ in 0..3 {
        buf.extend_from_slice(&0.0f64.to_le_bytes());
    }
    // m_pointsArr: vertices in feet
    buf.extend_from_slice(&(part.vertices_m.len() as u32).to_le_bytes());
    for v in &part.vertices_m {
        buf.extend_from_slice(&(v[0] / METERS_PER_FOOT).to_le_bytes());
        buf.extend_from_slice(&(v[1] / METERS_PER_FOOT).to_le_bytes());
        buf.extend_from_slice(&(v[2] / METERS_PER_FOOT).to_le_bytes());
    }
    // m_facetsArr: triangle indices
    buf.extend_from_slice(&(part.triangles.len() as u32).to_le_bytes());
    for &[a, b, c] in &part.triangles {
        buf.extend_from_slice(&a.to_le_bytes());
        buf.extend_from_slice(&b.to_le_bytes());
        buf.extend_from_slice(&c.to_le_bytes());
    }
    // m_normalsArr: per-facet outward unit normals
    buf.extend_from_slice(&(part.triangles.len() as u32).to_le_bytes());
    for &[a, b, c] in &part.triangles {
        let n = triangle_unit_normal(part.vertices_m[a as usize], part.vertices_m[b as usize], part.vertices_m[c as usize]);
        buf.extend_from_slice(&n[0].to_le_bytes());
        buf.extend_from_slice(&n[1].to_le_bytes());
        buf.extend_from_slice(&n[2].to_le_bytes());
    }
}

/// Encode a native `GElement` object tree for a [`FamilyGeometrySymbolSpec`] (own `GPolyMesh` parts + nested `GInstance`s).
pub(crate) fn encode_symbol_gelement(spec: &FamilyGeometrySymbolSpec, local_box_ft: [f64; 6]) -> Vec<u8> {
    let p_count = spec.parts.len();
    let n_count = spec.nested.len();
    let total_subs = p_count + n_count;
    let mut buf = Vec::with_capacity(256 + p_count * 256 + n_count * 128);

    // Root = index 2 (GElement)
    push_gelement_header(&mut buf, spec.symbol_id, local_box_ft, total_subs);
    for i in 0..p_count {
        push_owned_ptr(&mut buf, (3 + i) as u32, TAG_GPOLYMESH);
    }
    for j in 0..n_count {
        push_owned_ptr(&mut buf, (3 + p_count + j) as u32, TAG_GINSTANCE);
    }

    // BFS Level 1: indices 3 .. 3 + p_count + n_count
    // First p_count GPolyMesh objects, each pointing to its FacetedTopology at 3 + p_count + n_count + i.
    for (i, part) in spec.parts.iter().enumerate() {
        let topo_idx = (3 + p_count + n_count + i) as u32;
        push_owned_ptr(&mut buf, topo_idx, TAG_FACETED_TOPOLOGY);
        let mat_raw = u64::from(part.material_id.unwrap_or(u32::MAX));
        buf.extend_from_slice(&mat_raw.to_le_bytes());
    }
    // Next n_count GInstance objects, each pointing to its GInstanceInfo at 3 + 2*p_count + n_count + j.
    for j in 0..n_count {
        let info_idx = (3 + 2 * p_count + n_count + j) as u32;
        push_owned_ptr(&mut buf, info_idx, TAG_GINSTANCE_INFO);
    }

    // BFS Level 2: indices 3 + p_count + n_count .. 3 + 2*p_count + 2*n_count
    for part in &spec.parts {
        push_faceted_topology(&mut buf, part);
    }
    for nested in &spec.nested {
        buf.extend_from_slice(&u64::from(nested.symbol_id).to_le_bytes());
        push_trf(&mut buf, &nested.transform);
    }
    buf
}

/// Encode a native `GElement` object tree for a [`PlacedFamilyGeometrySpec`] (single `GInstance` referencing `symbol_id`).
pub(crate) fn encode_placed_gelement(spec: &PlacedFamilyGeometrySpec, world_box_ft: [f64; 6]) -> Vec<u8> {
    let mut buf = Vec::with_capacity(256);
    // Root = index 2 (GElement) -> 1 subNode: index 3 (GInstance)
    push_gelement_header(&mut buf, spec.id, world_box_ft, 1);
    push_owned_ptr(&mut buf, 3, TAG_GINSTANCE);
    // Index 3 (GInstance) -> m_instanceInfo: index 4 (GInstanceInfo)
    push_owned_ptr(&mut buf, 4, TAG_GINSTANCE_INFO);
    // Index 4 (GInstanceInfo) -> m_symbolId + m_Trf
    buf.extend_from_slice(&u64::from(spec.symbol_id).to_le_bytes());
    push_trf(&mut buf, &spec.transform);
    buf
}

/// Encode a native `GElement` object tree for a [`DirectGeometryElementSpec`] (direct `GPolyMesh` parts at element ID).
pub(crate) fn encode_direct_gelement(spec: &DirectGeometryElementSpec, world_box_ft: [f64; 6]) -> Vec<u8> {
    let p_count = spec.parts.len();
    let mut buf = Vec::with_capacity(256 + p_count * 256);
    // Root = index 2 (GElement) -> p_count GPolyMesh sub-nodes
    push_gelement_header(&mut buf, spec.id, world_box_ft, p_count);
    for i in 0..p_count {
        push_owned_ptr(&mut buf, (3 + i) as u32, TAG_GPOLYMESH);
    }
    // BFS Level 1: GPolyMesh objects
    for (i, part) in spec.parts.iter().enumerate() {
        push_owned_ptr(&mut buf, (3 + p_count + i) as u32, TAG_FACETED_TOPOLOGY);
        let mat_raw = u64::from(part.material_id.unwrap_or(u32::MAX));
        buf.extend_from_slice(&mat_raw.to_le_bytes());
    }
    // BFS Level 2: FacetedTopology objects
    for part in &spec.parts {
        push_faceted_topology(&mut buf, part);
    }
    buf
}

// ---------------------------------------------------------------------------
// Lossless `/Global/FamilyGeometryCatalog` (`RCFG` v1) Codec
// ---------------------------------------------------------------------------

fn write_len_u32(out: &mut Vec<u8>, len: usize, field: &'static str) -> Result<(), WriteError> {
    let n = u32::try_from(len).map_err(|_| WriteError::InvalidField(field, format!("length {len} exceeds u32::MAX")))?;
    out.extend_from_slice(&n.to_le_bytes());
    Ok(())
}

fn write_str(out: &mut Vec<u8>, s: &str) -> Result<(), WriteError> {
    write_len_u32(out, s.len(), "phase8")?;
    out.extend_from_slice(s.as_bytes());
    Ok(())
}

fn write_opt_u32(out: &mut Vec<u8>, v: Option<u32>) {
    match v {
        Some(x) => {
            out.push(1);
            out.extend_from_slice(&x.to_le_bytes());
        }
        None => out.push(0),
    }
}

fn write_transform(out: &mut Vec<u8>, t: &Transform3D) {
    for axis in &t.axes {
        for v in axis {
            out.extend_from_slice(&v.to_le_bytes());
        }
    }
    for v in &t.origin_m {
        out.extend_from_slice(&v.to_le_bytes());
    }
}

fn write_mesh_part(out: &mut Vec<u8>, p: &FamilyMeshPartSpec) -> Result<(), WriteError> {
    write_opt_u32(out, p.material_id);
    write_len_u32(out, p.vertices_m.len(), "phase8")?;
    for v in &p.vertices_m {
        out.extend_from_slice(&v[0].to_le_bytes());
        out.extend_from_slice(&v[1].to_le_bytes());
        out.extend_from_slice(&v[2].to_le_bytes());
    }
    write_len_u32(out, p.triangles.len(), "phase8")?;
    for &[a, b, c] in &p.triangles {
        out.extend_from_slice(&a.to_le_bytes());
        out.extend_from_slice(&b.to_le_bytes());
        out.extend_from_slice(&c.to_le_bytes());
    }
    Ok(())
}

/// Encode [`FamilyGeometryCatalog`] into a gzip-compressed `RCFG` v1 payload for `/Global/FamilyGeometryCatalog`.
pub fn encode_family_geometry_catalog(catalog: &FamilyGeometryCatalog) -> Result<Vec<u8>, WriteError> {
    validate_family_geometry_catalog(catalog)?;
    let mut raw = Vec::with_capacity(512);
    raw.extend_from_slice(RCFG_MAGIC);
    raw.extend_from_slice(&RCFG_VERSION.to_le_bytes());

    write_len_u32(&mut raw, catalog.symbols.len(), "phase8")?;
    for s in &catalog.symbols {
        raw.extend_from_slice(&s.symbol_id.to_le_bytes());
        write_str(&mut raw, &s.family_name)?;
        write_str(&mut raw, &s.type_name)?;
        raw.extend_from_slice(&s.category.as_i64().to_le_bytes());
        write_opt_u32(&mut raw, s.partition_id);
        write_len_u32(&mut raw, s.parts.len(), "phase8")?;
        for p in &s.parts {
            write_mesh_part(&mut raw, p)?;
        }
        write_len_u32(&mut raw, s.nested.len(), "phase8")?;
        for n in &s.nested {
            raw.extend_from_slice(&n.symbol_id.to_le_bytes());
            write_transform(&mut raw, &n.transform);
        }
    }

    write_len_u32(&mut raw, catalog.placed.len(), "phase8")?;
    for p in &catalog.placed {
        raw.extend_from_slice(&p.id.to_le_bytes());
        raw.extend_from_slice(&p.symbol_id.to_le_bytes());
        raw.extend_from_slice(&p.level_id.to_le_bytes());
        write_transform(&mut raw, &p.transform);
        write_opt_u32(&mut raw, p.partition_id);
    }

    write_len_u32(&mut raw, catalog.direct.len(), "phase8")?;
    for d in &catalog.direct {
        raw.extend_from_slice(&d.id.to_le_bytes());
        raw.extend_from_slice(&d.category.as_i64().to_le_bytes());
        raw.extend_from_slice(&d.level_id.to_le_bytes());
        write_opt_u32(&mut raw, d.partition_id);
        write_len_u32(&mut raw, d.parts.len(), "phase8")?;
        for p in &d.parts {
            write_mesh_part(&mut raw, p)?;
        }
    }

    gzip(&raw)
}

fn read_bytes<'a>(buf: &'a [u8], pos: &mut usize, n: usize) -> Result<&'a [u8], WriteError> {
    let end = pos.checked_add(n).ok_or_else(|| WriteError::InvalidField("phase8", "RCFG offset overflow".into()))?;
    if end > buf.len() {
        return Err(WriteError::InvalidField("phase8", "RCFG truncated payload".into()));
    }
    let slice = &buf[*pos..end];
    *pos = end;
    Ok(slice)
}

fn read_u8(buf: &[u8], pos: &mut usize) -> Result<u8, WriteError> {
    Ok(read_bytes(buf, pos, 1)?[0])
}

fn read_u32(buf: &[u8], pos: &mut usize) -> Result<u32, WriteError> {
    let b = read_bytes(buf, pos, 4)?;
    Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn read_i64(buf: &[u8], pos: &mut usize) -> Result<i64, WriteError> {
    let b = read_bytes(buf, pos, 8)?;
    Ok(i64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]))
}

fn read_f64(buf: &[u8], pos: &mut usize) -> Result<f64, WriteError> {
    let b = read_bytes(buf, pos, 8)?;
    let v = f64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]);
    if !v.is_finite() {
        return Err(WriteError::InvalidField("phase8", "RCFG non-finite float".into()));
    }
    Ok(v)
}

fn read_str(buf: &[u8], pos: &mut usize) -> Result<String, WriteError> {
    let len = read_u32(buf, pos)? as usize;
    if len > MAX_CATALOG_STRING_BYTES {
        return Err(WriteError::InvalidField("phase8", format!("RCFG string length {len} exceeds limit")));
    }
    let b = read_bytes(buf, pos, len)?;
    std::str::from_utf8(b).map(str::to_string).map_err(|_| WriteError::InvalidField("phase8", "RCFG invalid UTF-8 string".into()))
}

fn read_opt_u32(buf: &[u8], pos: &mut usize) -> Result<Option<u32>, WriteError> {
    match read_u8(buf, pos)? {
        0 => Ok(None),
        1 => Ok(Some(read_u32(buf, pos)?)),
        b => Err(WriteError::InvalidField("phase8", format!("RCFG invalid option tag {b}"))),
    }
}

fn read_transform(buf: &[u8], pos: &mut usize) -> Result<Transform3D, WriteError> {
    let mut axes = [[0.0; 3]; 3];
    for axis in &mut axes {
        for v in axis.iter_mut() {
            *v = read_f64(buf, pos)?;
        }
    }
    let origin_m = [read_f64(buf, pos)?, read_f64(buf, pos)?, read_f64(buf, pos)?];
    let t = Transform3D { axes, origin_m };
    t.validate()?;
    Ok(t)
}

fn read_mesh_part(buf: &[u8], pos: &mut usize) -> Result<FamilyMeshPartSpec, WriteError> {
    let material_id = read_opt_u32(buf, pos)?;
    let v_count = read_u32(buf, pos)? as usize;
    if v_count == 0 || v_count > MAX_PART_VERTICES {
        return Err(WriteError::InvalidField("phase8", format!("RCFG vertex count {v_count} out of range")));
    }
    let mut vertices_m = Vec::with_capacity(v_count.min(4096));
    for _ in 0..v_count {
        vertices_m.push([read_f64(buf, pos)?, read_f64(buf, pos)?, read_f64(buf, pos)?]);
    }
    let t_count = read_u32(buf, pos)? as usize;
    if t_count == 0 || t_count > MAX_PART_TRIANGLES {
        return Err(WriteError::InvalidField("phase8", format!("RCFG triangle count {t_count} out of range")));
    }
    let mut triangles = Vec::with_capacity(t_count.min(4096));
    for _ in 0..t_count {
        triangles.push([read_u32(buf, pos)?, read_u32(buf, pos)?, read_u32(buf, pos)?]);
    }
    let part = FamilyMeshPartSpec { vertices_m, triangles, material_id };
    part.validate()?;
    Ok(part)
}

fn category_from_i64(raw: i64) -> CategoryId {
    CategoryId::from_i64(raw)
}

/// Decode a gzip-compressed `RCFG` v1 payload from `/Global/FamilyGeometryCatalog`.
pub fn decode_family_geometry_catalog(gzip_bytes: &[u8]) -> Result<FamilyGeometryCatalog, WriteError> {
    let decoder = GzDecoder::new(gzip_bytes);
    let mut raw = Vec::new();
    let limit = (MAX_FAMILY_GEOMETRY_CATALOG_DECOMPRESSED_BYTES as u64) + 1;
    decoder.take(limit).read_to_end(&mut raw).map_err(|e| WriteError::InvalidField("phase8", format!("RCFG gzip decode failed: {e}")))?;
    if raw.len() > MAX_FAMILY_GEOMETRY_CATALOG_DECOMPRESSED_BYTES {
        return Err(WriteError::InvalidField(
            "phase8",
            format!("RCFG decompressed size exceeds {MAX_FAMILY_GEOMETRY_CATALOG_DECOMPRESSED_BYTES} bytes"),
        ));
    }

    let mut pos = 0usize;
    let magic = read_bytes(&raw, &mut pos, 4)?;
    if magic != RCFG_MAGIC {
        return Err(WriteError::InvalidField("phase8", "RCFG invalid magic header".into()));
    }
    let version = read_u32(&raw, &mut pos)?;
    if version != RCFG_VERSION {
        return Err(WriteError::InvalidField("phase8", format!("RCFG unsupported version {version}")));
    }

    let sym_count = read_u32(&raw, &mut pos)? as usize;
    if sym_count > MAX_CATALOG_ENTRIES {
        return Err(WriteError::InvalidField("phase8", format!("RCFG symbol count {sym_count} exceeds limit")));
    }
    let mut symbols = Vec::with_capacity(sym_count.min(1024));
    for _ in 0..sym_count {
        let symbol_id = read_u32(&raw, &mut pos)?;
        let family_name = read_str(&raw, &mut pos)?;
        let type_name = read_str(&raw, &mut pos)?;
        let category = category_from_i64(read_i64(&raw, &mut pos)?);
        let partition_id = read_opt_u32(&raw, &mut pos)?;
        let p_count = read_u32(&raw, &mut pos)? as usize;
        if p_count > MAX_PARTS_PER_ELEMENT {
            return Err(WriteError::InvalidField("phase8", format!("RCFG symbol parts count {p_count} exceeds limit")));
        }
        let mut parts = Vec::with_capacity(p_count.min(64));
        for _ in 0..p_count {
            parts.push(read_mesh_part(&raw, &mut pos)?);
        }
        let n_count = read_u32(&raw, &mut pos)? as usize;
        if n_count > MAX_NESTED_PER_SYMBOL {
            return Err(WriteError::InvalidField("phase8", format!("RCFG symbol nested count {n_count} exceeds limit")));
        }
        let mut nested = Vec::with_capacity(n_count.min(64));
        for _ in 0..n_count {
            let child_id = read_u32(&raw, &mut pos)?;
            let transform = read_transform(&raw, &mut pos)?;
            nested.push(NestedInstanceSpec { symbol_id: child_id, transform });
        }
        symbols.push(FamilyGeometrySymbolSpec { symbol_id, family_name, type_name, category, parts, nested, partition_id });
    }

    let placed_count = read_u32(&raw, &mut pos)? as usize;
    if placed_count > MAX_CATALOG_ENTRIES {
        return Err(WriteError::InvalidField("phase8", format!("RCFG placed count {placed_count} exceeds limit")));
    }
    let mut placed = Vec::with_capacity(placed_count.min(1024));
    for _ in 0..placed_count {
        let id = read_u32(&raw, &mut pos)?;
        let symbol_id = read_u32(&raw, &mut pos)?;
        let level_id = read_u32(&raw, &mut pos)?;
        let transform = read_transform(&raw, &mut pos)?;
        let partition_id = read_opt_u32(&raw, &mut pos)?;
        placed.push(PlacedFamilyGeometrySpec { id, symbol_id, level_id, transform, partition_id });
    }

    let direct_count = read_u32(&raw, &mut pos)? as usize;
    if direct_count > MAX_CATALOG_ENTRIES {
        return Err(WriteError::InvalidField("phase8", format!("RCFG direct count {direct_count} exceeds limit")));
    }
    let mut direct = Vec::with_capacity(direct_count.min(1024));
    for _ in 0..direct_count {
        let id = read_u32(&raw, &mut pos)?;
        let category = category_from_i64(read_i64(&raw, &mut pos)?);
        let level_id = read_u32(&raw, &mut pos)?;
        let partition_id = read_opt_u32(&raw, &mut pos)?;
        let p_count = read_u32(&raw, &mut pos)? as usize;
        if p_count == 0 || p_count > MAX_PARTS_PER_ELEMENT {
            return Err(WriteError::InvalidField("phase8", format!("RCFG direct parts count {p_count} out of range")));
        }
        let mut parts = Vec::with_capacity(p_count.min(64));
        for _ in 0..p_count {
            parts.push(read_mesh_part(&raw, &mut pos)?);
        }
        direct.push(DirectGeometryElementSpec { id, category, level_id, parts, partition_id });
    }

    if pos != raw.len() {
        return Err(WriteError::InvalidField("phase8", format!("RCFG unexpected {} trailing bytes", raw.len() - pos)));
    }
    let catalog = FamilyGeometryCatalog { symbols, placed, direct };
    validate_family_geometry_catalog(&catalog)?;
    Ok(catalog)
}
