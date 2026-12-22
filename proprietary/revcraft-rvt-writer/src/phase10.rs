//! Phase 10: Structural Rebar (`OST_Rebar`), Site Toposurface & Building Pads
//! (`OST_Topography`, `OST_BuildingPad`), Design Options (`OST_DesignOptionSets`,
//! `OST_DesignOptions`), Project Coordinates (`OST_ProjectBasePoint`,
//! `OST_SharedBasePoint`), Linked Revit Models (`OST_RvtLinks`), and lossless
//! `/Global/SiteRebarLinkCatalog` (`RCSR` v1) serialization.

use std::collections::{BTreeMap, BTreeSet};
use std::f64::consts::PI;
use std::io::Read;

use flate2::read::GzDecoder;

use crate::{CategoryId, FeetBox, METERS_PER_FOOT, RvtWriter, Transform3D, WriteError, gzip};

const RCSR_MAGIC: &[u8; 4] = b"RCSR";
const RCSR_VERSION: u32 = 1;

/// Maximum decompressed byte size for `/Global/SiteRebarLinkCatalog` (16 MiB).
pub const MAX_SITE_REBAR_LINK_CATALOG_DECOMPRESSED_BYTES: usize = 16 * 1024 * 1024;

const MAX_REBAR_BAR_TYPES: usize = 4_096;
const MAX_REBARS: usize = 65_536;
const MAX_REBAR_CENTERLINE_PTS: usize = 4_096;
const MAX_TOPOSURFACES: usize = 256;
const MAX_TOPO_POINTS: usize = 100_000;
const MAX_AUTO_DELAUNAY_POINTS: usize = 4_096;
const MAX_TOPO_TRIANGLES: usize = 200_000;
const MAX_BUILDING_PADS: usize = 4_096;
const MAX_PAD_BOUNDARY_PTS: usize = 4_096;
const MAX_DESIGN_OPTION_SETS: usize = 256;
const MAX_DESIGN_OPTIONS: usize = 4_096;
const MAX_ELEMENT_DESIGN_OPTIONS: usize = 131_072;
const MAX_RVT_LINKS: usize = 1_024;
const MAX_STR_LEN: usize = 4_096;
const STEEL_DENSITY_KG_PER_M3: f64 = 7_850.0;

fn check_clean_nonempty(field: &'static str, s: &str) -> Result<(), WriteError> {
    if s.trim().is_empty() {
        return Err(WriteError::EmptyField(field));
    }
    if s.len() > MAX_STR_LEN {
        return Err(WriteError::InvalidField(field, format!("length {} exceeds cap {MAX_STR_LEN}", s.len())));
    }
    if s.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0) {
        return Err(WriteError::InvalidField(field, "must not contain CR, LF, or NUL".to_string()));
    }
    Ok(())
}

fn check_elem_id(field: &'static str, id: u32) -> Result<(), WriteError> {
    if id == 0 || id == u32::MAX {
        return Err(WriteError::InvalidField(field, format!("invalid element id {id}")));
    }
    Ok(())
}

fn check_finite3(field: &'static str, v: [f64; 3]) -> Result<(), WriteError> {
    if !v.iter().all(|c| c.is_finite()) {
        return Err(WriteError::InvalidField(field, "coordinates must be finite".to_string()));
    }
    Ok(())
}

fn check_unit_vec3(field: &'static str, v: [f64; 3]) -> Result<(), WriteError> {
    check_finite3(field, v)?;
    let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if (len - 1.0).abs() > 1e-6 {
        return Err(WriteError::InvalidField(field, format!("direction vector must be unit length, got {len}")));
    }
    Ok(())
}

// ============================================================================
// 1. Structural Rebar (`OST_Rebar` -2_009_000)
// ============================================================================

/// Structural reinforcing bar type definition (e.g. `#5 (16M)` ASTM A615 Gr 60).
#[derive(Debug, Clone, PartialEq)]
pub struct RebarBarTypeSpec {
    pub id: u32,
    pub name: String,
    pub grade: String,
    pub bar_diameter_mm: f64,
    pub standard_bend_diameter_mm: f64,
    pub standard_hook_bend_diameter_mm: f64,
    pub material_id: Option<u32>,
}

impl RebarBarTypeSpec {
    pub fn validate(&self) -> Result<(), WriteError> {
        check_elem_id("rebar_bar_type.id", self.id)?;
        check_clean_nonempty("rebar_bar_type.name", &self.name)?;
        check_clean_nonempty("rebar_bar_type.grade", &self.grade)?;
        if !self.bar_diameter_mm.is_finite() || self.bar_diameter_mm <= 0.0 || self.bar_diameter_mm > 100.0 {
            return Err(WriteError::InvalidField(
                "rebar_bar_type.bar_diameter_mm",
                format!("bar diameter {} mm must be in (0, 100]", self.bar_diameter_mm),
            ));
        }
        if !self.standard_bend_diameter_mm.is_finite() || self.standard_bend_diameter_mm < self.bar_diameter_mm {
            return Err(WriteError::InvalidField(
                "rebar_bar_type.standard_bend_diameter_mm",
                "standard bend diameter must be finite and >= bar_diameter_mm".to_string(),
            ));
        }
        if !self.standard_hook_bend_diameter_mm.is_finite() || self.standard_hook_bend_diameter_mm < self.bar_diameter_mm {
            return Err(WriteError::InvalidField(
                "rebar_bar_type.standard_hook_bend_diameter_mm",
                "standard hook bend diameter must be finite and >= bar_diameter_mm".to_string(),
            ));
        }
        if let Some(mid) = self.material_id {
            check_elem_id("rebar_bar_type.material_id", mid)?;
        }
        Ok(())
    }
}

/// Rebar distribution layout rule along `distribution_dir`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RebarLayoutRule {
    Single,
    FixedNumber { count: u32 },
    MaximumSpacing { spacing_mm: f64 },
    NumberWithSpacing { count: u32, spacing_mm: f64 },
}

impl RebarLayoutRule {
    pub fn validate(&self, array_length_m: f64) -> Result<(), WriteError> {
        if !array_length_m.is_finite() || array_length_m < 0.0 {
            return Err(WriteError::InvalidField("rebar.array_length_m", "array_length_m must be finite and >= 0".to_string()));
        }
        match *self {
            Self::Single => Ok(()),
            Self::FixedNumber { count } => {
                if !(2..=10_000).contains(&count) {
                    return Err(WriteError::InvalidField("rebar.layout.count", format!("count {count} must be in 2..=10000")));
                }
                if array_length_m <= 0.0 {
                    return Err(WriteError::InvalidField("rebar.array_length_m", "FixedNumber requires array_length_m > 0".to_string()));
                }
                Ok(())
            }
            Self::MaximumSpacing { spacing_mm } => {
                if !spacing_mm.is_finite() || spacing_mm <= 0.0 || spacing_mm > 10_000.0 {
                    return Err(WriteError::InvalidField(
                        "rebar.layout.spacing_mm",
                        format!("spacing {spacing_mm} mm must be in (0, 10000]"),
                    ));
                }
                if array_length_m <= 0.0 {
                    return Err(WriteError::InvalidField("rebar.array_length_m", "MaximumSpacing requires array_length_m > 0".to_string()));
                }
                let needed = (array_length_m * 1_000.0 / spacing_mm).ceil();
                if !needed.is_finite() || needed + 1.0 > 10_000.0 {
                    return Err(WriteError::InvalidField("rebar.layout", "MaximumSpacing produces > 10000 bars".to_string()));
                }
                Ok(())
            }
            Self::NumberWithSpacing { count, spacing_mm } => {
                if !(2..=10_000).contains(&count) {
                    return Err(WriteError::InvalidField("rebar.layout.count", format!("count {count} must be in 2..=10000")));
                }
                if !spacing_mm.is_finite() || spacing_mm <= 0.0 || spacing_mm > 10_000.0 {
                    return Err(WriteError::InvalidField(
                        "rebar.layout.spacing_mm",
                        format!("spacing {spacing_mm} mm must be in (0, 10000]"),
                    ));
                }
                Ok(())
            }
        }
    }
}

/// Standard seismic or structural hook at a rebar end.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RebarHookSpec {
    pub angle_deg: f64,
    pub extension_mm: f64,
}

impl RebarHookSpec {
    pub fn validate(&self) -> Result<(), WriteError> {
        if !self.angle_deg.is_finite() || self.angle_deg <= 0.0 || self.angle_deg > 180.0 {
            return Err(WriteError::InvalidField("rebar.hook.angle_deg", format!("hook angle {} must be in (0, 180]", self.angle_deg)));
        }
        if !self.extension_mm.is_finite() || self.extension_mm <= 0.0 || self.extension_mm > 5_000.0 {
            return Err(WriteError::InvalidField(
                "rebar.hook.extension_mm",
                format!("hook extension {} mm must be in (0, 5000]", self.extension_mm),
            ));
        }
        Ok(())
    }
}

/// Placed structural reinforcing bar or bar set (`OST_Rebar` `-2_009_000`).
#[derive(Debug, Clone, PartialEq)]
pub struct RebarSpec {
    pub id: u32,
    pub bar_type_id: u32,
    pub host_element_id: u32,
    pub centerline_pts_m: Vec<[f64; 3]>,
    pub distribution_dir: [f64; 3],
    pub array_length_m: f64,
    pub layout: RebarLayoutRule,
    pub start_hook: Option<RebarHookSpec>,
    pub end_hook: Option<RebarHookSpec>,
    pub cover_mm: f64,
    pub partition_id: Option<u32>,
}

/// Returns `true` if `cat` is a valid concrete/structural host category for `OST_Rebar`.
pub const fn rebar_host_category_supported(cat: CategoryId) -> bool {
    matches!(
        cat,
        CategoryId::StructuralColumn
            | CategoryId::Beam
            | CategoryId::StructuralFoundation
            | CategoryId::Wall
            | CategoryId::Floor
            | CategoryId::GenericModel
    )
}

impl RebarSpec {
    pub fn validate(&self) -> Result<(), WriteError> {
        check_elem_id("rebar.id", self.id)?;
        check_elem_id("rebar.bar_type_id", self.bar_type_id)?;
        check_elem_id("rebar.host_element_id", self.host_element_id)?;
        if self.centerline_pts_m.len() < 2 || self.centerline_pts_m.len() > MAX_REBAR_CENTERLINE_PTS {
            return Err(WriteError::InvalidField(
                "rebar.centerline_pts_m",
                format!("centerline must have 2..={MAX_REBAR_CENTERLINE_PTS} points"),
            ));
        }
        for p in &self.centerline_pts_m {
            check_finite3("rebar.centerline_pts_m", *p)?;
        }
        for w in self.centerline_pts_m.windows(2) {
            let dx = w[1][0] - w[0][0];
            let dy = w[1][1] - w[0][1];
            let dz = w[1][2] - w[0][2];
            if (dx * dx + dy * dy + dz * dz).sqrt() <= 1e-6 {
                return Err(WriteError::InvalidField(
                    "rebar.centerline_pts_m",
                    "consecutive centerline points must be distinct (> 1e-6 m)".to_string(),
                ));
            }
        }
        check_unit_vec3("rebar.distribution_dir", self.distribution_dir)?;
        self.layout.validate(self.array_length_m)?;
        if let Some(h) = self.start_hook {
            h.validate()?;
        }
        if let Some(h) = self.end_hook {
            h.validate()?;
        }
        if !self.cover_mm.is_finite() || self.cover_mm < 0.0 || self.cover_mm > 500.0 {
            return Err(WriteError::InvalidField("rebar.cover_mm", format!("cover {} mm must be in [0, 500]", self.cover_mm)));
        }
        if let Some(pid) = self.partition_id
            && pid < 21
        {
            return Err(WriteError::InvalidField("rebar.partition_id", format!("partition id {pid} must be >= 21")));
        }
        Ok(())
    }

    /// Number of individual bars in this rebar set.
    pub fn bar_count(&self) -> u32 {
        match self.layout {
            RebarLayoutRule::Single => 1,
            RebarLayoutRule::FixedNumber { count } | RebarLayoutRule::NumberWithSpacing { count, .. } => count.max(1),
            RebarLayoutRule::MaximumSpacing { spacing_mm } => {
                if spacing_mm <= 0.0 || self.array_length_m <= 0.0 {
                    1
                } else {
                    let ratio = (self.array_length_m * 1_000.0 / spacing_mm) - 1e-9;
                    if ratio <= 0.0 { 2 } else { (ratio.ceil() as u32).saturating_add(1).max(2) }
                }
            }
        }
    }

    /// Total array distribution span in meters.
    pub fn effective_span_m(&self) -> f64 {
        match self.layout {
            RebarLayoutRule::Single => 0.0,
            RebarLayoutRule::FixedNumber { .. } | RebarLayoutRule::MaximumSpacing { .. } => self.array_length_m,
            RebarLayoutRule::NumberWithSpacing { count, spacing_mm } => f64::from(count.saturating_sub(1)) * (spacing_mm / 1_000.0),
        }
    }

    /// Developed length of one bar in meters (centerline segments + start/end hook extensions).
    pub fn single_bar_length_m(&self) -> f64 {
        let seg_sum: f64 = self
            .centerline_pts_m
            .windows(2)
            .map(|w| {
                let dx = w[1][0] - w[0][0];
                let dy = w[1][1] - w[0][1];
                let dz = w[1][2] - w[0][2];
                (dx * dx + dy * dy + dz * dz).sqrt()
            })
            .sum();
        let hooks = self.start_hook.map_or(0.0, |h| h.extension_mm / 1_000.0) + self.end_hook.map_or(0.0, |h| h.extension_mm / 1_000.0);
        seg_sum + hooks
    }

    /// Total developed steel length across all bars in the set (meters).
    pub fn total_length_m(&self) -> f64 {
        self.single_bar_length_m() * f64::from(self.bar_count())
    }

    /// Total steel mass in kilograms using standard 7,850 kg/m³ carbon steel density.
    pub fn total_steel_mass_kg(&self, bar_diameter_mm: f64) -> f64 {
        let radius_m = (bar_diameter_mm / 1_000.0) * 0.5;
        let area_m2 = PI * radius_m * radius_m;
        self.total_length_m() * area_m2 * STEEL_DENSITY_KG_PER_M3
    }

    /// Tight world bounding box in internal feet spanning all bars in the set + bar radius.
    pub fn bounds_ft(&self, bar_diameter_mm: f64) -> Result<FeetBox, WriteError> {
        let span = self.effective_span_m();
        let r_m = (bar_diameter_mm / 1_000.0) * 0.5;
        let shift = [self.distribution_dir[0] * span, self.distribution_dir[1] * span, self.distribution_dir[2] * span];
        let mut min_m = [f64::INFINITY; 3];
        let mut max_m = [f64::NEG_INFINITY; 3];
        for p in &self.centerline_pts_m {
            for k in 0..3 {
                let a = p[k];
                let b = p[k] + shift[k];
                min_m[k] = min_m[k].min(a.min(b) - r_m);
                max_m[k] = max_m[k].max(a.max(b) + r_m);
            }
        }
        FeetBox::from_meters(min_m, max_m)
    }
}

// ============================================================================
// 2. Site Toposurface (`OST_Topography`) & Building Pads (`OST_BuildingPad`)
// ============================================================================

/// Site triangulated irregular network (TIN) toposurface (`OST_Topography` `-2_001_340`).
#[derive(Debug, Clone, PartialEq)]
pub struct ToposurfaceSpec {
    pub id: u32,
    pub name: String,
    pub points_m: Vec<[f64; 3]>,
    /// Optional explicit triangle indices; if empty, auto-triangulated via 2D Bowyer-Watson Delaunay.
    pub triangles: Vec<[u32; 3]>,
    pub material_id: Option<u32>,
    pub partition_id: Option<u32>,
}

impl ToposurfaceSpec {
    pub fn validate(&self) -> Result<(), WriteError> {
        check_elem_id("toposurface.id", self.id)?;
        check_clean_nonempty("toposurface.name", &self.name)?;
        if self.points_m.len() < 3 || self.points_m.len() > MAX_TOPO_POINTS {
            return Err(WriteError::InvalidField("toposurface.points_m", format!("toposurface requires 3..={MAX_TOPO_POINTS} points")));
        }
        for p in &self.points_m {
            check_finite3("toposurface.points_m", *p)?;
        }
        // Check duplicate XY points using quantized grid key + exact distance check for small/medium sets.
        let mut seen_xy: BTreeSet<(i64, i64)> = BTreeSet::new();
        for p in &self.points_m {
            let key = ((p[0] * 1_000_000.0).round() as i64, (p[1] * 1_000_000.0).round() as i64);
            if !seen_xy.insert(key) {
                return Err(WriteError::InvalidField(
                    "toposurface.points_m",
                    format!("duplicate XY topography point near ({}, {})", p[0], p[1]),
                ));
            }
        }
        // Check non-collinearity in XY.
        let p0 = self.points_m[0];
        let p1 = self.points_m[1];
        let mut non_collinear = false;
        for p in self.points_m.iter().skip(2) {
            let cross = (p1[0] - p0[0]) * (p[1] - p0[1]) - (p1[1] - p0[1]) * (p[0] - p0[0]);
            if cross.abs() > 1e-6 {
                non_collinear = true;
                break;
            }
        }
        if !non_collinear {
            return Err(WriteError::InvalidField("toposurface.points_m", "toposurface points must not all be collinear in XY".to_string()));
        }
        if self.triangles.len() > MAX_TOPO_TRIANGLES {
            return Err(WriteError::InvalidField(
                "toposurface.triangles",
                format!("triangle count {} exceeds cap {MAX_TOPO_TRIANGLES}", self.triangles.len()),
            ));
        }
        let n = self.points_m.len() as u32;
        for &[i0, i1, i2] in &self.triangles {
            if i0 >= n || i1 >= n || i2 >= n {
                return Err(WriteError::InvalidField("toposurface.triangles", "triangle vertex index out of bounds".to_string()));
            }
            if i0 == i1 || i1 == i2 || i0 == i2 {
                return Err(WriteError::InvalidField("toposurface.triangles", "triangle has duplicate vertex index".to_string()));
            }
            let a = self.points_m[i0 as usize];
            let b = self.points_m[i1 as usize];
            let c = self.points_m[i2 as usize];
            let area2 = ((b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])).abs();
            if area2 <= 1e-9 {
                return Err(WriteError::InvalidField("toposurface.triangles", "degenerate zero-area XY triangle".to_string()));
            }
        }
        if let Some(mid) = self.material_id {
            check_elem_id("toposurface.material_id", mid)?;
        }
        if let Some(pid) = self.partition_id
            && pid < 21
        {
            return Err(WriteError::InvalidField("toposurface.partition_id", format!("partition id {pid} must be >= 21")));
        }
        Ok(())
    }

    /// Returns explicit triangles if supplied, otherwise computes a clean-room 2D Bowyer-Watson
    /// Delaunay triangulation over the XY projections of `points_m`.
    pub fn compute_triangles(&self) -> Result<Vec<[u32; 3]>, WriteError> {
        self.validate()?;
        if !self.triangles.is_empty() {
            return Ok(self.triangles.clone());
        }
        delaunay_triangulate_xy(&self.points_m)
    }

    /// Barycentric elevation sampling at `(x, y)` using a precomputed triangle slice.
    pub fn sample_elevation_with_tris(&self, tris: &[[u32; 3]], x: f64, y: f64) -> Option<f64> {
        if !x.is_finite() || !y.is_finite() {
            return None;
        }
        for &[i0, i1, i2] in tris {
            let a = self.points_m[i0 as usize];
            let b = self.points_m[i1 as usize];
            let c = self.points_m[i2 as usize];
            let denom = (b[1] - c[1]) * (a[0] - c[0]) + (c[0] - b[0]) * (a[1] - c[1]);
            if denom.abs() <= 1e-12 {
                continue;
            }
            let w0 = ((b[1] - c[1]) * (x - c[0]) + (c[0] - b[0]) * (y - c[1])) / denom;
            let w1 = ((c[1] - a[1]) * (x - c[0]) + (a[0] - c[0]) * (y - c[1])) / denom;
            let w2 = 1.0 - w0 - w1;
            if w0 >= -1e-9 && w1 >= -1e-9 && w2 >= -1e-9 {
                return Some(w0 * a[2] + w1 * b[2] + w2 * c[2]);
            }
        }
        None
    }

    /// Barycentric elevation sampling at `(x, y)` in meters; returns `None` if outside the TIN hull.
    pub fn sample_elevation_m(&self, x: f64, y: f64) -> Option<f64> {
        let tris = self.compute_triangles().ok()?;
        self.sample_elevation_with_tris(&tris, x, y)
    }

    /// True 3D sloped surface area of the TIN mesh in square meters.
    pub fn surface_area_m2(&self) -> Result<f64, WriteError> {
        let tris = self.compute_triangles()?;
        let mut total = 0.0;
        for [i0, i1, i2] in tris {
            let a = self.points_m[i0 as usize];
            let b = self.points_m[i1 as usize];
            let c = self.points_m[i2 as usize];
            let ab = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
            let ac = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
            let cx = ab[1] * ac[2] - ab[2] * ac[1];
            let cy = ab[2] * ac[0] - ab[0] * ac[2];
            let cz = ab[0] * ac[1] - ab[1] * ac[0];
            total += 0.5 * (cx * cx + cy * cy + cz * cz).sqrt();
        }
        Ok(total)
    }

    /// Projected horizontal plan area of the TIN mesh in square meters.
    pub fn projected_area_m2(&self) -> Result<f64, WriteError> {
        let tris = self.compute_triangles()?;
        let mut total = 0.0;
        for [i0, i1, i2] in tris {
            let a = self.points_m[i0 as usize];
            let b = self.points_m[i1 as usize];
            let c = self.points_m[i2 as usize];
            total += 0.5 * ((b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])).abs();
        }
        Ok(total)
    }

    /// Tight 3D world bounding box in internal feet.
    pub fn bounds_ft(&self) -> Result<FeetBox, WriteError> {
        let mut min_m = [f64::INFINITY; 3];
        let mut max_m = [f64::NEG_INFINITY; 3];
        for p in &self.points_m {
            for k in 0..3 {
                min_m[k] = min_m[k].min(p[k]);
                max_m[k] = max_m[k].max(p[k]);
            }
        }
        // Guarantee non-zero Z thickness on perfectly flat terrain so FeetBox is well-formed.
        if (max_m[2] - min_m[2]).abs() < 1e-6 {
            min_m[2] -= 0.01;
            max_m[2] += 0.01;
        }
        FeetBox::from_meters(min_m, max_m)
    }
}

/// Deterministic 2D Bowyer-Watson Delaunay triangulation returning CCW triangles.
/// Coordinates are normalized to `[-1, 1]^2` so circumcircle and orientation tolerances
/// remain scale-invariant across millimeters through UTM coordinate ranges.
fn delaunay_triangulate_xy(points: &[[f64; 3]]) -> Result<Vec<[u32; 3]>, WriteError> {
    let n = points.len();
    if n > MAX_AUTO_DELAUNAY_POINTS {
        return Err(WriteError::InvalidField(
            "toposurface.points_m",
            format!(
                "auto-Delaunay supports at most {MAX_AUTO_DELAUNAY_POINTS} points (got {n}); supply explicit triangles for larger meshes"
            ),
        ));
    }
    let mut min_x = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for p in points {
        min_x = min_x.min(p[0]);
        max_x = max_x.max(p[0]);
        min_y = min_y.min(p[1]);
        max_y = max_y.max(p[1]);
    }
    let half_span = 0.5 * (max_x - min_x).max(max_y - min_y).max(1e-6);
    let mid_x = 0.5 * (min_x + max_x);
    let mid_y = 0.5 * (min_y + max_y);

    // Normalized coordinates in [-1, 1]^2; super-triangle vertices appended at indices n, n+1, n+2.
    let mut pts: Vec<[f64; 2]> = points.iter().map(|p| [(p[0] - mid_x) / half_span, (p[1] - mid_y) / half_span]).collect();
    let s0 = n;
    let s1 = n + 1;
    let s2 = n + 2;
    pts.push([-40.0, -20.0]);
    pts.push([40.0, -20.0]);
    pts.push([0.0, 40.0]);

    let mut tris: Vec<[usize; 3]> = vec![[s0, s1, s2]];

    for p_idx in 0..n {
        let p = pts[p_idx];
        let mut bad = Vec::new();
        for (ti, &[i0, i1, i2]) in tris.iter().enumerate() {
            if in_circumcircle(p, pts[i0], pts[i1], pts[i2]) {
                bad.push(ti);
            }
        }
        let mut edge_counts: BTreeMap<(usize, usize), usize> = BTreeMap::new();
        for &ti in &bad {
            let [a, b, c] = tris[ti];
            for (u, v) in [(a, b), (b, c), (c, a)] {
                let key = if u < v { (u, v) } else { (v, u) };
                *edge_counts.entry(key).or_insert(0) += 1;
            }
        }
        let bad_set: BTreeSet<usize> = bad.into_iter().collect();
        let mut next_tris = Vec::with_capacity(tris.len());
        for (ti, tri) in tris.into_iter().enumerate() {
            if !bad_set.contains(&ti) {
                next_tris.push(tri);
            }
        }
        for ((u, v), count) in edge_counts {
            if count == 1 {
                let orient = orient2d(pts[u], pts[v], p);
                if orient > 1e-12 {
                    next_tris.push([u, v, p_idx]);
                } else if orient < -1e-12 {
                    next_tris.push([v, u, p_idx]);
                }
            }
        }
        tris = next_tris;
    }

    let mut out = Vec::new();
    for [a, b, c] in tris {
        if a < n && b < n && c < n {
            let orient = orient2d(pts[a], pts[b], pts[c]);
            if orient > 1e-9 {
                out.push([a as u32, b as u32, c as u32]);
            } else if orient < -1e-9 {
                out.push([a as u32, c as u32, b as u32]);
            }
        }
    }
    if out.is_empty() {
        return Err(WriteError::InvalidField(
            "toposurface.points_m",
            "Delaunay triangulation produced zero non-degenerate triangles".to_string(),
        ));
    }
    Ok(out)
}

fn orient2d(a: [f64; 2], b: [f64; 2], c: [f64; 2]) -> f64 {
    (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
}

fn in_circumcircle(p: [f64; 2], a: [f64; 2], b: [f64; 2], c: [f64; 2]) -> bool {
    let ax = a[0] - p[0];
    let ay = a[1] - p[1];
    let bx = b[0] - p[0];
    let by = b[1] - p[1];
    let cx = c[0] - p[0];
    let cy = c[1] - p[1];
    let det =
        (ax * ax + ay * ay) * (bx * cy - cx * by) - (bx * bx + by * by) * (ax * cy - cx * ay) + (cx * cx + cy * cy) * (ax * by - bx * ay);
    if orient2d(a, b, c) > 0.0 { det > 1e-12 } else { det < -1e-12 }
}

/// Site building pad cut into a toposurface (`OST_BuildingPad` `-2_001_263`).
#[derive(Debug, Clone, PartialEq)]
pub struct BuildingPadSpec {
    pub id: u32,
    pub name: String,
    pub toposurface_id: u32,
    pub level_id: u32,
    pub elevation_offset_m: f64,
    pub thickness_m: f64,
    pub boundary_xy_m: Vec<[f64; 2]>,
    pub material_id: Option<u32>,
    pub partition_id: Option<u32>,
}

impl BuildingPadSpec {
    pub fn validate(&self) -> Result<(), WriteError> {
        check_elem_id("building_pad.id", self.id)?;
        check_clean_nonempty("building_pad.name", &self.name)?;
        check_elem_id("building_pad.toposurface_id", self.toposurface_id)?;
        check_elem_id("building_pad.level_id", self.level_id)?;
        if !self.elevation_offset_m.is_finite() {
            return Err(WriteError::InvalidField("building_pad.elevation_offset_m", "elevation_offset_m must be finite".to_string()));
        }
        if !self.thickness_m.is_finite() || self.thickness_m <= 0.0 || self.thickness_m > 50.0 {
            return Err(WriteError::InvalidField(
                "building_pad.thickness_m",
                format!("thickness {} m must be in (0, 50]", self.thickness_m),
            ));
        }
        if self.boundary_xy_m.len() < 3 || self.boundary_xy_m.len() > MAX_PAD_BOUNDARY_PTS {
            return Err(WriteError::InvalidField(
                "building_pad.boundary_xy_m",
                format!("boundary requires 3..={MAX_PAD_BOUNDARY_PTS} vertices"),
            ));
        }
        for p in &self.boundary_xy_m {
            if !p[0].is_finite() || !p[1].is_finite() {
                return Err(WriteError::InvalidField("building_pad.boundary_xy_m", "boundary points must be finite".to_string()));
            }
        }
        let n = self.boundary_xy_m.len();
        for i in 0..n {
            let a = self.boundary_xy_m[i];
            let b = self.boundary_xy_m[(i + 1) % n];
            if ((b[0] - a[0]).hypot(b[1] - a[1])) <= 1e-6 {
                return Err(WriteError::InvalidField(
                    "building_pad.boundary_xy_m",
                    "consecutive boundary vertices must be distinct".to_string(),
                ));
            }
        }
        if polygon_area_xy(&self.boundary_xy_m) <= 1e-6 {
            return Err(WriteError::InvalidField("building_pad.boundary_xy_m", "boundary polygon must have non-zero area".to_string()));
        }
        if polygon_self_intersects(&self.boundary_xy_m) {
            return Err(WriteError::InvalidField("building_pad.boundary_xy_m", "boundary polygon must not self-intersect".to_string()));
        }
        if let Some(mid) = self.material_id {
            check_elem_id("building_pad.material_id", mid)?;
        }
        if let Some(pid) = self.partition_id
            && pid < 21
        {
            return Err(WriteError::InvalidField("building_pad.partition_id", format!("partition id {pid} must be >= 21")));
        }
        Ok(())
    }

    /// Plan area of the building pad polygon in square meters.
    pub fn area_m2(&self) -> f64 {
        polygon_area_xy(&self.boundary_xy_m)
    }

    /// Tight 3D bounding box in internal feet given the host level elevation in meters.
    pub fn bounds_ft(&self, level_elevation_m: f64) -> Result<FeetBox, WriteError> {
        let mut min_x = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut min_y = f64::INFINITY;
        let mut max_y = f64::NEG_INFINITY;
        for p in &self.boundary_xy_m {
            min_x = min_x.min(p[0]);
            max_x = max_x.max(p[0]);
            min_y = min_y.min(p[1]);
            max_y = max_y.max(p[1]);
        }
        let top_z = level_elevation_m + self.elevation_offset_m;
        let bot_z = top_z - self.thickness_m;
        FeetBox::from_meters([min_x, min_y, bot_z], [max_x, max_y, top_z])
    }
}

/// Estimates earthwork `(cut_m3, fill_m3)` for placing `pad` on `topo` at `level_elevation_m`.
/// Cut occurs where existing terrain is above pad underside (`top_z - thickness_m`);
/// fill occurs where existing terrain is below pad underside.
pub fn compute_pad_cut_fill_m3(topo: &ToposurfaceSpec, pad: &BuildingPadSpec, level_elevation_m: f64) -> Result<(f64, f64), WriteError> {
    let tris = topo.compute_triangles()?;
    pad.validate()?;
    if !level_elevation_m.is_finite() {
        return Err(WriteError::InvalidField("level_elevation_m", "must be finite".to_string()));
    }
    let mut min_x = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for p in &pad.boundary_xy_m {
        min_x = min_x.min(p[0]);
        max_x = max_x.max(p[0]);
        min_y = min_y.min(p[1]);
        max_y = max_y.max(p[1]);
    }
    let pad_underside_z = level_elevation_m + pad.elevation_offset_m - pad.thickness_m;
    let nx: usize = 32;
    let ny: usize = 32;
    let dx = (max_x - min_x) / (nx as f64);
    let dy = (max_y - min_y) / (ny as f64);
    let cell_area = dx * dy;
    let mut cut_m3 = 0.0;
    let mut fill_m3 = 0.0;
    let mut inside_cells = 0usize;
    for ix in 0..nx {
        let cx = min_x + (ix as f64 + 0.5) * dx;
        for iy in 0..ny {
            let cy = min_y + (iy as f64 + 0.5) * dy;
            if point_in_polygon_xy([cx, cy], &pad.boundary_xy_m) {
                inside_cells += 1;
                if let Some(topo_z) = topo.sample_elevation_with_tris(&tris, cx, cy) {
                    let dz = topo_z - pad_underside_z;
                    if dz > 0.0 {
                        cut_m3 += dz * cell_area;
                    } else if dz < 0.0 {
                        fill_m3 += (-dz) * cell_area;
                    }
                }
            }
        }
    }
    // Scale sampled cell total to exact polygon area to eliminate grid-boundary discretization error.
    let sampled_area = (inside_cells as f64) * cell_area;
    if sampled_area > 1e-9 {
        let scale = pad.area_m2() / sampled_area;
        cut_m3 *= scale;
        fill_m3 *= scale;
    }
    Ok((cut_m3, fill_m3))
}

fn polygon_area_xy(pts: &[[f64; 2]]) -> f64 {
    let n = pts.len();
    let mut sum = 0.0;
    for i in 0..n {
        let a = pts[i];
        let b = pts[(i + 1) % n];
        sum += a[0] * b[1] - b[0] * a[1];
    }
    0.5 * sum.abs()
}

fn point_in_polygon_xy(pt: [f64; 2], poly: &[[f64; 2]]) -> bool {
    let mut inside = false;
    let n = poly.len();
    let mut j = n - 1;
    for i in 0..n {
        let pi = poly[i];
        let pj = poly[j];
        let crosses = (pi[1] > pt[1]) != (pj[1] > pt[1]);
        if crosses {
            let x_int = (pj[0] - pi[0]) * (pt[1] - pi[1]) / (pj[1] - pi[1]) + pi[0];
            if pt[0] < x_int {
                inside = !inside;
            }
        }
        j = i;
    }
    inside
}

fn polygon_self_intersects(poly: &[[f64; 2]]) -> bool {
    let n = poly.len();
    for i in 0..n {
        let a1 = poly[i];
        let a2 = poly[(i + 1) % n];
        for j in (i + 1)..n {
            if j == i || j == (i + 1) % n || i == (j + 1) % n {
                continue;
            }
            let b1 = poly[j];
            let b2 = poly[(j + 1) % n];
            if segments_intersect_2d(a1, a2, b1, b2) {
                return true;
            }
        }
    }
    false
}

fn segments_intersect_2d(a1: [f64; 2], a2: [f64; 2], b1: [f64; 2], b2: [f64; 2]) -> bool {
    let d1 = orient2d(b1, b2, a1);
    let d2 = orient2d(b1, b2, a2);
    let d3 = orient2d(a1, a2, b1);
    let d4 = orient2d(a1, a2, b2);
    if ((d1 > 1e-12 && d2 < -1e-12) || (d1 < -1e-12 && d2 > 1e-12)) && ((d3 > 1e-12 && d4 < -1e-12) || (d3 < -1e-12 && d4 > 1e-12)) {
        return true;
    }
    let on_seg = |p: [f64; 2], q: [f64; 2], r: [f64; 2]| {
        r[0] >= p[0].min(q[0]) - 1e-12 && r[0] <= p[0].max(q[0]) + 1e-12 && r[1] >= p[1].min(q[1]) - 1e-12 && r[1] <= p[1].max(q[1]) + 1e-12
    };
    (d1.abs() <= 1e-12 && on_seg(b1, b2, a1))
        || (d2.abs() <= 1e-12 && on_seg(b1, b2, a2))
        || (d3.abs() <= 1e-12 && on_seg(a1, a2, b1))
        || (d4.abs() <= 1e-12 && on_seg(a1, a2, b2))
}

// ============================================================================
// 3. Design Options (`OST_DesignOptionSets`, `OST_DesignOptions`)
// ============================================================================

/// Design option set (`OST_DesignOptionSets` `-2_006_112`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesignOptionSetSpec {
    pub id: u32,
    pub name: String,
}

impl DesignOptionSetSpec {
    pub fn validate(&self) -> Result<(), WriteError> {
        check_elem_id("design_option_set.id", self.id)?;
        check_clean_nonempty("design_option_set.name", &self.name)
    }
}

/// Individual design option within a set (`OST_DesignOptions` `-2_006_114`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesignOptionSpec {
    pub id: u32,
    pub set_id: u32,
    pub name: String,
    pub is_primary: bool,
}

impl DesignOptionSpec {
    pub fn validate(&self) -> Result<(), WriteError> {
        check_elem_id("design_option.id", self.id)?;
        check_elem_id("design_option.set_id", self.set_id)?;
        check_clean_nonempty("design_option.name", &self.name)
    }
}

/// Assignment of a model element to a specific design option (elements not listed live in the Main Model).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ElementDesignOptionSpec {
    pub element_id: u32,
    pub design_option_id: u32,
}

impl ElementDesignOptionSpec {
    pub fn validate(&self) -> Result<(), WriteError> {
        check_elem_id("element_design_option.element_id", self.element_id)?;
        check_elem_id("element_design_option.design_option_id", self.design_option_id)
    }
}

// ============================================================================
// 4. Project Coordinates & Linked Revit Models
// ============================================================================

/// Shared/survey coordinate system (`OST_ProjectBasePoint` `-2_001_271` & `OST_SharedBasePoint` `-2_001_272`).
#[derive(Debug, Clone, PartialEq)]
pub struct ProjectCoordinatesSpec {
    pub project_base_point_id: u32,
    pub survey_point_id: u32,
    pub project_base_point_m: [f64; 3],
    pub survey_point_m: [f64; 3],
    pub shared_origin_easting_m: f64,
    pub shared_origin_northing_m: f64,
    pub shared_origin_elevation_m: f64,
    pub angle_to_true_north_deg: f64,
    pub crs_epsg: Option<u32>,
    pub site_name: String,
}

impl ProjectCoordinatesSpec {
    pub fn validate(&self) -> Result<(), WriteError> {
        check_elem_id("project_coordinates.project_base_point_id", self.project_base_point_id)?;
        check_elem_id("project_coordinates.survey_point_id", self.survey_point_id)?;
        if self.project_base_point_id == self.survey_point_id {
            return Err(WriteError::DuplicateElementId(self.survey_point_id));
        }
        check_finite3("project_coordinates.project_base_point_m", self.project_base_point_m)?;
        check_finite3("project_coordinates.survey_point_m", self.survey_point_m)?;
        if !self.shared_origin_easting_m.is_finite()
            || !self.shared_origin_northing_m.is_finite()
            || !self.shared_origin_elevation_m.is_finite()
        {
            return Err(WriteError::InvalidField(
                "project_coordinates.shared_origin",
                "shared origin coordinates must be finite".to_string(),
            ));
        }
        if !self.angle_to_true_north_deg.is_finite() || self.angle_to_true_north_deg <= -360.0 || self.angle_to_true_north_deg >= 360.0 {
            return Err(WriteError::InvalidField(
                "project_coordinates.angle_to_true_north_deg",
                format!("angle_to_true_north_deg {} must be in (-360, 360)", self.angle_to_true_north_deg),
            ));
        }
        if let Some(epsg) = self.crs_epsg
            && epsg < 1024
        {
            return Err(WriteError::InvalidField("project_coordinates.crs_epsg", format!("EPSG code {epsg} must be >= 1024")));
        }
        check_clean_nonempty("project_coordinates.site_name", &self.site_name)?;
        Ok(())
    }

    /// Converts an internal project coordinate `[x, y, z]` (m) into shared survey coordinates
    /// `[easting, northing, elevation]` (m) using the survey point and angle to True North.
    pub fn internal_to_shared_m(&self, internal_pt: [f64; 3]) -> [f64; 3] {
        let dx = internal_pt[0] - self.survey_point_m[0];
        let dy = internal_pt[1] - self.survey_point_m[1];
        let dz = internal_pt[2] - self.survey_point_m[2];
        let theta = self.angle_to_true_north_deg.to_radians();
        let (sin_t, cos_t) = theta.sin_cos();
        let easting = dx * cos_t - dy * sin_t + self.shared_origin_easting_m;
        let northing = dx * sin_t + dy * cos_t + self.shared_origin_northing_m;
        let elevation = dz + self.shared_origin_elevation_m;
        [easting, northing, elevation]
    }

    /// Exact orthogonal inverse of [`Self::internal_to_shared_m`].
    pub fn shared_to_internal_m(&self, shared_pt: [f64; 3]) -> [f64; 3] {
        let de = shared_pt[0] - self.shared_origin_easting_m;
        let dn = shared_pt[1] - self.shared_origin_northing_m;
        let dz = shared_pt[2] - self.shared_origin_elevation_m;
        let theta = self.angle_to_true_north_deg.to_radians();
        let (sin_t, cos_t) = theta.sin_cos();
        let x = de * cos_t + dn * sin_t + self.survey_point_m[0];
        let y = -de * sin_t + dn * cos_t + self.survey_point_m[1];
        let z = dz + self.survey_point_m[2];
        [x, y, z]
    }
}

/// Placement positioning mode for a linked `.rvt` model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkPositioning {
    OriginToInternalOrigin = 0,
    BySharedCoordinates = 1,
    CenterToCenter = 2,
    ManualOrigin = 3,
}

impl LinkPositioning {
    const fn to_u8(self) -> u8 {
        self as u8
    }

    fn from_u8(v: u8) -> Result<Self, WriteError> {
        match v {
            0 => Ok(Self::OriginToInternalOrigin),
            1 => Ok(Self::BySharedCoordinates),
            2 => Ok(Self::CenterToCenter),
            3 => Ok(Self::ManualOrigin),
            other => Err(WriteError::InvalidField("rvt_link.positioning", format!("unknown positioning tag {other}"))),
        }
    }
}

/// Linked external `.rvt` model instance (`OST_RvtLinks` `-2_001_352`).
#[derive(Debug, Clone, PartialEq)]
pub struct RvtLinkSpec {
    pub id: u32,
    pub link_type_id: u32,
    pub name: String,
    pub relative_path: String,
    pub positioning: LinkPositioning,
    pub transform: Transform3D,
    /// Local bounding box of the linked model in meters `[min_x, min_y, min_z, max_x, max_y, max_z]`.
    pub local_bounds_m: [f64; 6],
    pub pinned: bool,
    pub room_bounding: bool,
    pub partition_id: Option<u32>,
}

impl RvtLinkSpec {
    pub fn validate(&self) -> Result<(), WriteError> {
        check_elem_id("rvt_link.id", self.id)?;
        check_elem_id("rvt_link.link_type_id", self.link_type_id)?;
        if self.id == self.link_type_id {
            return Err(WriteError::DuplicateElementId(self.link_type_id));
        }
        check_clean_nonempty("rvt_link.name", &self.name)?;
        check_clean_nonempty("rvt_link.relative_path", &self.relative_path)?;
        // Reject path traversal (`..`), dot segments (`.`), absolute paths (`/`, `\`), URI schemes or Windows drive prefixes (`:`).
        let rp = self.relative_path.as_str();
        if rp.starts_with('/') || rp.starts_with('\\') || rp.contains(':') {
            return Err(WriteError::InvalidField(
                "rvt_link.relative_path",
                "relative_path must not be an absolute path or contain ':'".to_string(),
            ));
        }
        if rp.split(['/', '\\']).any(|seg| seg == ".." || seg == ".") {
            return Err(WriteError::InvalidField(
                "rvt_link.relative_path",
                "relative_path must not contain '.' or '..' traversal segments".to_string(),
            ));
        }
        self.transform.validate()?;
        if !self.local_bounds_m.iter().all(|v| v.is_finite()) {
            return Err(WriteError::InvalidField("rvt_link.local_bounds_m", "local_bounds_m must be finite".to_string()));
        }
        if self.local_bounds_m[0] > self.local_bounds_m[3]
            || self.local_bounds_m[1] > self.local_bounds_m[4]
            || self.local_bounds_m[2] > self.local_bounds_m[5]
        {
            return Err(WriteError::InvalidBounds("rvt_link.local_bounds_m has min > max".to_string()));
        }
        if let Some(pid) = self.partition_id
            && pid < 21
        {
            return Err(WriteError::InvalidField("rvt_link.partition_id", format!("partition id {pid} must be >= 21")));
        }
        Ok(())
    }

    /// World bounding box in internal feet obtained by transforming all 8 corners of `local_bounds_m`.
    pub fn world_bounds_ft(&self) -> Result<FeetBox, WriteError> {
        let local_ft = [
            self.local_bounds_m[0] / METERS_PER_FOOT,
            self.local_bounds_m[1] / METERS_PER_FOOT,
            self.local_bounds_m[2] / METERS_PER_FOOT,
            self.local_bounds_m[3] / METERS_PER_FOOT,
            self.local_bounds_m[4] / METERS_PER_FOOT,
            self.local_bounds_m[5] / METERS_PER_FOOT,
        ];
        let world_ft = self.transform.transform_box_ft(local_ft);
        FeetBox::from_feet([world_ft[0], world_ft[1], world_ft[2]], [world_ft[3], world_ft[4], world_ft[5]])
    }
}

// ============================================================================
// 5. Lossless Catalog (`/Global/SiteRebarLinkCatalog`, `RCSR` v1)
// ============================================================================

/// Lossless cross-release Phase 10 catalog persisted in `/Global/SiteRebarLinkCatalog`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SiteRebarLinkCatalog {
    pub rebar_bar_types: Vec<RebarBarTypeSpec>,
    pub rebars: Vec<RebarSpec>,
    pub toposurfaces: Vec<ToposurfaceSpec>,
    pub building_pads: Vec<BuildingPadSpec>,
    pub design_option_sets: Vec<DesignOptionSetSpec>,
    pub design_options: Vec<DesignOptionSpec>,
    pub element_design_options: Vec<ElementDesignOptionSpec>,
    pub project_coordinates: Option<ProjectCoordinatesSpec>,
    pub rvt_links: Vec<RvtLinkSpec>,
}

impl SiteRebarLinkCatalog {
    pub fn is_empty(&self) -> bool {
        self.rebar_bar_types.is_empty()
            && self.rebars.is_empty()
            && self.toposurfaces.is_empty()
            && self.building_pads.is_empty()
            && self.design_option_sets.is_empty()
            && self.design_options.is_empty()
            && self.element_design_options.is_empty()
            && self.project_coordinates.is_none()
            && self.rvt_links.is_empty()
    }
}

/// Validates standalone semantic invariants of a [`SiteRebarLinkCatalog`] (used on both encode & decode).
pub fn validate_site_rebar_link_catalog(cat: &SiteRebarLinkCatalog) -> Result<(), WriteError> {
    if cat.rebar_bar_types.len() > MAX_REBAR_BAR_TYPES {
        return Err(WriteError::InvalidField("rebar_bar_types", "exceeds maximum cap".to_string()));
    }
    if cat.rebars.len() > MAX_REBARS {
        return Err(WriteError::InvalidField("rebars", "exceeds maximum cap".to_string()));
    }
    if cat.toposurfaces.len() > MAX_TOPOSURFACES {
        return Err(WriteError::InvalidField("toposurfaces", "exceeds maximum cap".to_string()));
    }
    if cat.building_pads.len() > MAX_BUILDING_PADS {
        return Err(WriteError::InvalidField("building_pads", "exceeds maximum cap".to_string()));
    }
    if cat.design_option_sets.len() > MAX_DESIGN_OPTION_SETS {
        return Err(WriteError::InvalidField("design_option_sets", "exceeds maximum cap".to_string()));
    }
    if cat.design_options.len() > MAX_DESIGN_OPTIONS {
        return Err(WriteError::InvalidField("design_options", "exceeds maximum cap".to_string()));
    }
    if cat.element_design_options.len() > MAX_ELEMENT_DESIGN_OPTIONS {
        return Err(WriteError::InvalidField("element_design_options", "exceeds maximum cap".to_string()));
    }
    if cat.rvt_links.len() > MAX_RVT_LINKS {
        return Err(WriteError::InvalidField("rvt_links", "exceeds maximum cap".to_string()));
    }

    let mut ids: BTreeSet<u32> = BTreeSet::new();
    let mut bar_type_ids: BTreeSet<u32> = BTreeSet::new();
    for bt in &cat.rebar_bar_types {
        bt.validate()?;
        if !ids.insert(bt.id) {
            return Err(WriteError::DuplicateElementId(bt.id));
        }
        bar_type_ids.insert(bt.id);
    }
    for r in &cat.rebars {
        r.validate()?;
        if !ids.insert(r.id) {
            return Err(WriteError::DuplicateElementId(r.id));
        }
        if !bar_type_ids.contains(&r.bar_type_id) {
            return Err(WriteError::InvalidField(
                "rebar.bar_type_id",
                format!("rebar {} references unknown bar_type_id {}", r.id, r.bar_type_id),
            ));
        }
    }
    let mut topo_ids: BTreeSet<u32> = BTreeSet::new();
    for t in &cat.toposurfaces {
        t.validate()?;
        if !ids.insert(t.id) {
            return Err(WriteError::DuplicateElementId(t.id));
        }
        topo_ids.insert(t.id);
    }
    for pad in &cat.building_pads {
        pad.validate()?;
        if !ids.insert(pad.id) {
            return Err(WriteError::DuplicateElementId(pad.id));
        }
        if !topo_ids.contains(&pad.toposurface_id) {
            return Err(WriteError::InvalidField(
                "building_pad.toposurface_id",
                format!("pad {} references unknown toposurface_id {}", pad.id, pad.toposurface_id),
            ));
        }
    }
    let mut set_ids: BTreeSet<u32> = BTreeSet::new();
    let mut set_names: BTreeSet<&str> = BTreeSet::new();
    for s in &cat.design_option_sets {
        s.validate()?;
        if !ids.insert(s.id) {
            return Err(WriteError::DuplicateElementId(s.id));
        }
        if !set_names.insert(s.name.as_str()) {
            return Err(WriteError::InvalidField("design_option_set.name", format!("duplicate design option set name '{}'", s.name)));
        }
        set_ids.insert(s.id);
    }
    let mut opt_ids: BTreeSet<u32> = BTreeSet::new();
    let mut opt_names_by_set: BTreeMap<u32, BTreeSet<&str>> = BTreeMap::new();
    let mut primary_count_by_set: BTreeMap<u32, usize> = BTreeMap::new();
    for o in &cat.design_options {
        o.validate()?;
        if !ids.insert(o.id) {
            return Err(WriteError::DuplicateElementId(o.id));
        }
        if !set_ids.contains(&o.set_id) {
            return Err(WriteError::InvalidField(
                "design_option.set_id",
                format!("design option {} references unknown set_id {}", o.id, o.set_id),
            ));
        }
        if !opt_names_by_set.entry(o.set_id).or_default().insert(o.name.as_str()) {
            return Err(WriteError::InvalidField(
                "design_option.name",
                format!("duplicate design option name '{}' in set {}", o.name, o.set_id),
            ));
        }
        if o.is_primary {
            *primary_count_by_set.entry(o.set_id).or_insert(0) += 1;
        }
        opt_ids.insert(o.id);
    }
    for &sid in &set_ids {
        let primaries = primary_count_by_set.get(&sid).copied().unwrap_or(0);
        if primaries != 1 {
            return Err(WriteError::InvalidField(
                "design_option.is_primary",
                format!("design option set {sid} must have exactly 1 primary option, found {primaries}"),
            ));
        }
    }
    let mut assigned_elems: BTreeSet<u32> = BTreeSet::new();
    for edo in &cat.element_design_options {
        edo.validate()?;
        if !opt_ids.contains(&edo.design_option_id) {
            return Err(WriteError::InvalidField(
                "element_design_option.design_option_id",
                format!("element {} references unknown design_option_id {}", edo.element_id, edo.design_option_id),
            ));
        }
        if !assigned_elems.insert(edo.element_id) {
            return Err(WriteError::InvalidField(
                "element_design_option.element_id",
                format!("element {} assigned to multiple design options", edo.element_id),
            ));
        }
    }
    if let Some(ref pc) = cat.project_coordinates {
        pc.validate()?;
        if !ids.insert(pc.project_base_point_id) {
            return Err(WriteError::DuplicateElementId(pc.project_base_point_id));
        }
        if !ids.insert(pc.survey_point_id) {
            return Err(WriteError::DuplicateElementId(pc.survey_point_id));
        }
    }
    let mut link_type_ids: BTreeSet<u32> = BTreeSet::new();
    for lk in &cat.rvt_links {
        lk.validate()?;
        if !ids.insert(lk.id) {
            return Err(WriteError::DuplicateElementId(lk.id));
        }
        // Multiple link instances may share the same `link_type_id`, provided it does not collide with placed IDs.
        link_type_ids.insert(lk.link_type_id);
    }
    for ltid in &link_type_ids {
        if ids.contains(ltid) {
            return Err(WriteError::DuplicateElementId(*ltid));
        }
    }
    Ok(())
}

// ── Binary encode helpers ────────────────────────────────────────────────────

fn put_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn put_f64(out: &mut Vec<u8>, v: f64) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn put_str(out: &mut Vec<u8>, s: &str) {
    put_u32(out, s.len() as u32);
    out.extend_from_slice(s.as_bytes());
}

fn put_opt_u32(out: &mut Vec<u8>, v: Option<u32>) {
    match v {
        None => out.push(0),
        Some(x) => {
            out.push(1);
            put_u32(out, x);
        }
    }
}

fn put_vec3(out: &mut Vec<u8>, v: [f64; 3]) {
    put_f64(out, v[0]);
    put_f64(out, v[1]);
    put_f64(out, v[2]);
}

fn put_hook(out: &mut Vec<u8>, h: Option<RebarHookSpec>) {
    match h {
        None => out.push(0),
        Some(hk) => {
            out.push(1);
            put_f64(out, hk.angle_deg);
            put_f64(out, hk.extension_mm);
        }
    }
}

/// Encodes a [`SiteRebarLinkCatalog`] into gzip-compressed `RCSR` v1 bytes.
pub fn encode_site_rebar_link_catalog(cat: &SiteRebarLinkCatalog) -> Result<Vec<u8>, WriteError> {
    validate_site_rebar_link_catalog(cat)?;
    let mut raw = Vec::new();
    raw.extend_from_slice(RCSR_MAGIC);
    put_u32(&mut raw, RCSR_VERSION);

    // 1. Rebar bar types
    put_u32(&mut raw, cat.rebar_bar_types.len() as u32);
    for bt in &cat.rebar_bar_types {
        put_u32(&mut raw, bt.id);
        put_str(&mut raw, &bt.name);
        put_str(&mut raw, &bt.grade);
        put_f64(&mut raw, bt.bar_diameter_mm);
        put_f64(&mut raw, bt.standard_bend_diameter_mm);
        put_f64(&mut raw, bt.standard_hook_bend_diameter_mm);
        put_opt_u32(&mut raw, bt.material_id);
    }

    // 2. Rebars
    put_u32(&mut raw, cat.rebars.len() as u32);
    for r in &cat.rebars {
        put_u32(&mut raw, r.id);
        put_u32(&mut raw, r.bar_type_id);
        put_u32(&mut raw, r.host_element_id);
        put_u32(&mut raw, r.centerline_pts_m.len() as u32);
        for p in &r.centerline_pts_m {
            put_vec3(&mut raw, *p);
        }
        put_vec3(&mut raw, r.distribution_dir);
        put_f64(&mut raw, r.array_length_m);
        match r.layout {
            RebarLayoutRule::Single => raw.push(0),
            RebarLayoutRule::FixedNumber { count } => {
                raw.push(1);
                put_u32(&mut raw, count);
            }
            RebarLayoutRule::MaximumSpacing { spacing_mm } => {
                raw.push(2);
                put_f64(&mut raw, spacing_mm);
            }
            RebarLayoutRule::NumberWithSpacing { count, spacing_mm } => {
                raw.push(3);
                put_u32(&mut raw, count);
                put_f64(&mut raw, spacing_mm);
            }
        }
        put_hook(&mut raw, r.start_hook);
        put_hook(&mut raw, r.end_hook);
        put_f64(&mut raw, r.cover_mm);
        put_opt_u32(&mut raw, r.partition_id);
    }

    // 3. Toposurfaces
    put_u32(&mut raw, cat.toposurfaces.len() as u32);
    for t in &cat.toposurfaces {
        put_u32(&mut raw, t.id);
        put_str(&mut raw, &t.name);
        put_u32(&mut raw, t.points_m.len() as u32);
        for p in &t.points_m {
            put_vec3(&mut raw, *p);
        }
        put_u32(&mut raw, t.triangles.len() as u32);
        for tri in &t.triangles {
            put_u32(&mut raw, tri[0]);
            put_u32(&mut raw, tri[1]);
            put_u32(&mut raw, tri[2]);
        }
        put_opt_u32(&mut raw, t.material_id);
        put_opt_u32(&mut raw, t.partition_id);
    }

    // 4. Building pads
    put_u32(&mut raw, cat.building_pads.len() as u32);
    for pad in &cat.building_pads {
        put_u32(&mut raw, pad.id);
        put_str(&mut raw, &pad.name);
        put_u32(&mut raw, pad.toposurface_id);
        put_u32(&mut raw, pad.level_id);
        put_f64(&mut raw, pad.elevation_offset_m);
        put_f64(&mut raw, pad.thickness_m);
        put_u32(&mut raw, pad.boundary_xy_m.len() as u32);
        for p in &pad.boundary_xy_m {
            put_f64(&mut raw, p[0]);
            put_f64(&mut raw, p[1]);
        }
        put_opt_u32(&mut raw, pad.material_id);
        put_opt_u32(&mut raw, pad.partition_id);
    }

    // 5. Design option sets & options & assignments
    put_u32(&mut raw, cat.design_option_sets.len() as u32);
    for s in &cat.design_option_sets {
        put_u32(&mut raw, s.id);
        put_str(&mut raw, &s.name);
    }
    put_u32(&mut raw, cat.design_options.len() as u32);
    for o in &cat.design_options {
        put_u32(&mut raw, o.id);
        put_u32(&mut raw, o.set_id);
        put_str(&mut raw, &o.name);
        raw.push(u8::from(o.is_primary));
    }
    put_u32(&mut raw, cat.element_design_options.len() as u32);
    for edo in &cat.element_design_options {
        put_u32(&mut raw, edo.element_id);
        put_u32(&mut raw, edo.design_option_id);
    }

    // 6. Project coordinates
    match &cat.project_coordinates {
        None => raw.push(0),
        Some(pc) => {
            raw.push(1);
            put_u32(&mut raw, pc.project_base_point_id);
            put_u32(&mut raw, pc.survey_point_id);
            put_vec3(&mut raw, pc.project_base_point_m);
            put_vec3(&mut raw, pc.survey_point_m);
            put_f64(&mut raw, pc.shared_origin_easting_m);
            put_f64(&mut raw, pc.shared_origin_northing_m);
            put_f64(&mut raw, pc.shared_origin_elevation_m);
            put_f64(&mut raw, pc.angle_to_true_north_deg);
            put_opt_u32(&mut raw, pc.crs_epsg);
            put_str(&mut raw, &pc.site_name);
        }
    }

    // 7. Linked Revit models
    put_u32(&mut raw, cat.rvt_links.len() as u32);
    for lk in &cat.rvt_links {
        put_u32(&mut raw, lk.id);
        put_u32(&mut raw, lk.link_type_id);
        put_str(&mut raw, &lk.name);
        put_str(&mut raw, &lk.relative_path);
        raw.push(lk.positioning.to_u8());
        for ax in &lk.transform.axes {
            put_vec3(&mut raw, *ax);
        }
        put_vec3(&mut raw, lk.transform.origin_m);
        for v in &lk.local_bounds_m {
            put_f64(&mut raw, *v);
        }
        raw.push(u8::from(lk.pinned));
        raw.push(u8::from(lk.room_bounding));
        put_opt_u32(&mut raw, lk.partition_id);
    }

    gzip(&raw)
}

// ── Binary decode helpers ────────────────────────────────────────────────────

struct Cursor<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], WriteError> {
        let end = self.pos.checked_add(n).ok_or_else(|| WriteError::InvalidField("rcsr", "cursor overflow".to_string()))?;
        if end > self.buf.len() {
            return Err(WriteError::InvalidField("rcsr", "unexpected EOF in RCSR stream".to_string()));
        }
        let s = &self.buf[self.pos..end];
        self.pos = end;
        Ok(s)
    }

    fn u8(&mut self) -> Result<u8, WriteError> {
        Ok(self.take(1)?[0])
    }

    fn bool_strict(&mut self) -> Result<bool, WriteError> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            other => Err(WriteError::InvalidField("rcsr", format!("invalid bool tag {other}"))),
        }
    }

    fn u32(&mut self) -> Result<u32, WriteError> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn f64(&mut self) -> Result<f64, WriteError> {
        let b = self.take(8)?;
        let v = f64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]);
        if !v.is_finite() {
            return Err(WriteError::InvalidField("rcsr", "non-finite float in RCSR stream".to_string()));
        }
        Ok(v)
    }

    fn vec3(&mut self) -> Result<[f64; 3], WriteError> {
        Ok([self.f64()?, self.f64()?, self.f64()?])
    }

    fn opt_u32(&mut self) -> Result<Option<u32>, WriteError> {
        match self.u8()? {
            0 => Ok(None),
            1 => Ok(Some(self.u32()?)),
            other => Err(WriteError::InvalidField("rcsr", format!("invalid Option<u32> tag {other}"))),
        }
    }

    fn hook(&mut self) -> Result<Option<RebarHookSpec>, WriteError> {
        match self.u8()? {
            0 => Ok(None),
            1 => Ok(Some(RebarHookSpec { angle_deg: self.f64()?, extension_mm: self.f64()? })),
            other => Err(WriteError::InvalidField("rcsr", format!("invalid Option<RebarHookSpec> tag {other}"))),
        }
    }

    fn string(&mut self) -> Result<String, WriteError> {
        let len = self.u32()? as usize;
        if len > MAX_STR_LEN {
            return Err(WriteError::InvalidField("rcsr", format!("string length {len} exceeds cap {MAX_STR_LEN}")));
        }
        let bytes = self.take(len)?;
        std::str::from_utf8(bytes)
            .map(ToString::to_string)
            .map_err(|e| WriteError::InvalidField("rcsr", format!("invalid UTF-8 string: {e}")))
    }

    fn count(&mut self, max: usize, field: &'static str) -> Result<usize, WriteError> {
        let c = self.u32()? as usize;
        if c > max {
            return Err(WriteError::InvalidField(field, format!("count {c} exceeds cap {max}")));
        }
        Ok(c)
    }
}

/// Decodes gzip-compressed `RCSR` v1 bytes back into a validated [`SiteRebarLinkCatalog`].
pub fn decode_site_rebar_link_catalog(gzipped: &[u8]) -> Result<SiteRebarLinkCatalog, WriteError> {
    let mut decoder = GzDecoder::new(gzipped).take((MAX_SITE_REBAR_LINK_CATALOG_DECOMPRESSED_BYTES + 1) as u64);
    let mut raw = Vec::new();
    decoder.read_to_end(&mut raw).map_err(WriteError::Io)?;
    if raw.len() > MAX_SITE_REBAR_LINK_CATALOG_DECOMPRESSED_BYTES {
        return Err(WriteError::InvalidField(
            "rcsr",
            format!("decompressed RCSR stream exceeds {MAX_SITE_REBAR_LINK_CATALOG_DECOMPRESSED_BYTES} byte cap"),
        ));
    }

    let mut cur = Cursor::new(&raw);
    let magic = cur.take(4)?;
    if magic != RCSR_MAGIC {
        return Err(WriteError::InvalidField("rcsr", "invalid RCSR magic header".to_string()));
    }
    let ver = cur.u32()?;
    if ver != RCSR_VERSION {
        return Err(WriteError::InvalidField("rcsr", format!("unsupported RCSR version {ver}")));
    }

    let bt_n = cur.count(MAX_REBAR_BAR_TYPES, "rebar_bar_types")?;
    let mut rebar_bar_types = Vec::with_capacity(bt_n.min(256));
    for _ in 0..bt_n {
        rebar_bar_types.push(RebarBarTypeSpec {
            id: cur.u32()?,
            name: cur.string()?,
            grade: cur.string()?,
            bar_diameter_mm: cur.f64()?,
            standard_bend_diameter_mm: cur.f64()?,
            standard_hook_bend_diameter_mm: cur.f64()?,
            material_id: cur.opt_u32()?,
        });
    }

    let r_n = cur.count(MAX_REBARS, "rebars")?;
    let mut rebars = Vec::with_capacity(r_n.min(256));
    for _ in 0..r_n {
        let id = cur.u32()?;
        let bar_type_id = cur.u32()?;
        let host_element_id = cur.u32()?;
        let pt_n = cur.count(MAX_REBAR_CENTERLINE_PTS, "rebar.centerline_pts_m")?;
        let mut centerline_pts_m = Vec::with_capacity(pt_n.min(64));
        for _ in 0..pt_n {
            centerline_pts_m.push(cur.vec3()?);
        }
        let distribution_dir = cur.vec3()?;
        let array_length_m = cur.f64()?;
        let layout = match cur.u8()? {
            0 => RebarLayoutRule::Single,
            1 => RebarLayoutRule::FixedNumber { count: cur.u32()? },
            2 => RebarLayoutRule::MaximumSpacing { spacing_mm: cur.f64()? },
            3 => RebarLayoutRule::NumberWithSpacing { count: cur.u32()?, spacing_mm: cur.f64()? },
            other => return Err(WriteError::InvalidField("rebar.layout", format!("unknown layout tag {other}"))),
        };
        let start_hook = cur.hook()?;
        let end_hook = cur.hook()?;
        let cover_mm = cur.f64()?;
        let partition_id = cur.opt_u32()?;
        rebars.push(RebarSpec {
            id,
            bar_type_id,
            host_element_id,
            centerline_pts_m,
            distribution_dir,
            array_length_m,
            layout,
            start_hook,
            end_hook,
            cover_mm,
            partition_id,
        });
    }

    let t_n = cur.count(MAX_TOPOSURFACES, "toposurfaces")?;
    let mut toposurfaces = Vec::with_capacity(t_n.min(16));
    for _ in 0..t_n {
        let id = cur.u32()?;
        let name = cur.string()?;
        let pt_n = cur.count(MAX_TOPO_POINTS, "toposurface.points_m")?;
        let mut points_m = Vec::with_capacity(pt_n.min(1024));
        for _ in 0..pt_n {
            points_m.push(cur.vec3()?);
        }
        let tri_n = cur.count(MAX_TOPO_TRIANGLES, "toposurface.triangles")?;
        let mut triangles = Vec::with_capacity(tri_n.min(1024));
        for _ in 0..tri_n {
            triangles.push([cur.u32()?, cur.u32()?, cur.u32()?]);
        }
        let material_id = cur.opt_u32()?;
        let partition_id = cur.opt_u32()?;
        toposurfaces.push(ToposurfaceSpec { id, name, points_m, triangles, material_id, partition_id });
    }

    let pad_n = cur.count(MAX_BUILDING_PADS, "building_pads")?;
    let mut building_pads = Vec::with_capacity(pad_n.min(64));
    for _ in 0..pad_n {
        let id = cur.u32()?;
        let name = cur.string()?;
        let toposurface_id = cur.u32()?;
        let level_id = cur.u32()?;
        let elevation_offset_m = cur.f64()?;
        let thickness_m = cur.f64()?;
        let b_n = cur.count(MAX_PAD_BOUNDARY_PTS, "building_pad.boundary_xy_m")?;
        let mut boundary_xy_m = Vec::with_capacity(b_n.min(64));
        for _ in 0..b_n {
            boundary_xy_m.push([cur.f64()?, cur.f64()?]);
        }
        let material_id = cur.opt_u32()?;
        let partition_id = cur.opt_u32()?;
        building_pads.push(BuildingPadSpec {
            id,
            name,
            toposurface_id,
            level_id,
            elevation_offset_m,
            thickness_m,
            boundary_xy_m,
            material_id,
            partition_id,
        });
    }

    let set_n = cur.count(MAX_DESIGN_OPTION_SETS, "design_option_sets")?;
    let mut design_option_sets = Vec::with_capacity(set_n.min(32));
    for _ in 0..set_n {
        design_option_sets.push(DesignOptionSetSpec { id: cur.u32()?, name: cur.string()? });
    }

    let opt_n = cur.count(MAX_DESIGN_OPTIONS, "design_options")?;
    let mut design_options = Vec::with_capacity(opt_n.min(64));
    for _ in 0..opt_n {
        design_options.push(DesignOptionSpec { id: cur.u32()?, set_id: cur.u32()?, name: cur.string()?, is_primary: cur.bool_strict()? });
    }

    let edo_n = cur.count(MAX_ELEMENT_DESIGN_OPTIONS, "element_design_options")?;
    let mut element_design_options = Vec::with_capacity(edo_n.min(256));
    for _ in 0..edo_n {
        element_design_options.push(ElementDesignOptionSpec { element_id: cur.u32()?, design_option_id: cur.u32()? });
    }

    let project_coordinates = match cur.u8()? {
        0 => None,
        1 => Some(ProjectCoordinatesSpec {
            project_base_point_id: cur.u32()?,
            survey_point_id: cur.u32()?,
            project_base_point_m: cur.vec3()?,
            survey_point_m: cur.vec3()?,
            shared_origin_easting_m: cur.f64()?,
            shared_origin_northing_m: cur.f64()?,
            shared_origin_elevation_m: cur.f64()?,
            angle_to_true_north_deg: cur.f64()?,
            crs_epsg: cur.opt_u32()?,
            site_name: cur.string()?,
        }),
        other => return Err(WriteError::InvalidField("project_coordinates", format!("invalid Option tag {other}"))),
    };

    let lk_n = cur.count(MAX_RVT_LINKS, "rvt_links")?;
    let mut rvt_links = Vec::with_capacity(lk_n.min(32));
    for _ in 0..lk_n {
        let id = cur.u32()?;
        let link_type_id = cur.u32()?;
        let name = cur.string()?;
        let relative_path = cur.string()?;
        let positioning = LinkPositioning::from_u8(cur.u8()?)?;
        let axes = [cur.vec3()?, cur.vec3()?, cur.vec3()?];
        let origin_m = cur.vec3()?;
        let transform = Transform3D { axes, origin_m };
        let local_bounds_m = [cur.f64()?, cur.f64()?, cur.f64()?, cur.f64()?, cur.f64()?, cur.f64()?];
        let pinned = cur.bool_strict()?;
        let room_bounding = cur.bool_strict()?;
        let partition_id = cur.opt_u32()?;
        rvt_links.push(RvtLinkSpec {
            id,
            link_type_id,
            name,
            relative_path,
            positioning,
            transform,
            local_bounds_m,
            pinned,
            room_bounding,
            partition_id,
        });
    }

    if cur.pos != raw.len() {
        return Err(WriteError::InvalidField("rcsr", format!("trailing {} bytes in RCSR stream", raw.len() - cur.pos)));
    }

    let catalog = SiteRebarLinkCatalog {
        rebar_bar_types,
        rebars,
        toposurfaces,
        building_pads,
        design_option_sets,
        design_options,
        element_design_options,
        project_coordinates,
        rvt_links,
    };
    validate_site_rebar_link_catalog(&catalog)?;
    Ok(catalog)
}

// ============================================================================
// 6. RvtWriter Phase 10 Integration Methods
// ============================================================================

impl RvtWriter {
    pub fn add_rebar_bar_type(&mut self, spec: RebarBarTypeSpec) -> &mut Self {
        self.rebar_bar_types.push(spec);
        self
    }

    pub fn add_rebar(&mut self, spec: RebarSpec) -> &mut Self {
        self.rebars.push(spec);
        self
    }

    pub fn add_toposurface(&mut self, spec: ToposurfaceSpec) -> &mut Self {
        self.toposurfaces.push(spec);
        self
    }

    pub fn add_building_pad(&mut self, spec: BuildingPadSpec) -> &mut Self {
        self.building_pads.push(spec);
        self
    }

    pub fn add_design_option_set(&mut self, spec: DesignOptionSetSpec) -> &mut Self {
        self.design_option_sets.push(spec);
        self
    }

    pub fn add_design_option(&mut self, spec: DesignOptionSpec) -> &mut Self {
        self.design_options.push(spec);
        self
    }

    pub fn assign_element_design_option(&mut self, spec: ElementDesignOptionSpec) -> &mut Self {
        self.element_design_options.push(spec);
        self
    }

    pub fn set_project_coordinates(&mut self, spec: ProjectCoordinatesSpec) -> &mut Self {
        self.project_coordinates = Some(spec);
        self
    }

    pub fn add_rvt_link(&mut self, spec: RvtLinkSpec) -> &mut Self {
        self.rvt_links.push(spec);
        self
    }

    /// Returns the Phase 10 lossless catalog if any Phase 10 elements exist.
    pub fn site_rebar_link_catalog(&self) -> Option<SiteRebarLinkCatalog> {
        let cat = SiteRebarLinkCatalog {
            rebar_bar_types: self.rebar_bar_types.clone(),
            rebars: self.rebars.clone(),
            toposurfaces: self.toposurfaces.clone(),
            building_pads: self.building_pads.clone(),
            design_option_sets: self.design_option_sets.clone(),
            design_options: self.design_options.clone(),
            element_design_options: self.element_design_options.clone(),
            project_coordinates: self.project_coordinates.clone(),
            rvt_links: self.rvt_links.clone(),
        };
        if cat.is_empty() { None } else { Some(cat) }
    }

    /// Resolves the set of visible model element IDs for a given map of `set_id -> active_option_id`.
    /// Any design option set omitted from `active_options` defaults to its primary option.
    /// Elements not assigned to any design option live in the Main Model and are always visible.
    pub fn elements_visible_for_design_options(&self, active_options: &BTreeMap<u32, u32>) -> Result<BTreeSet<u32>, WriteError> {
        let mut opt_to_set: BTreeMap<u32, u32> = BTreeMap::new();
        let mut primary_by_set: BTreeMap<u32, u32> = BTreeMap::new();
        for o in &self.design_options {
            opt_to_set.insert(o.id, o.set_id);
            if o.is_primary && primary_by_set.insert(o.set_id, o.id).is_some() {
                return Err(WriteError::InvalidField(
                    "design_option.is_primary",
                    format!("design option set {} has multiple primary options", o.set_id),
                ));
            }
        }
        let mut resolved_active: BTreeSet<u32> = BTreeSet::new();
        for (&set_id, &opt_id) in active_options {
            if opt_to_set.get(&opt_id) != Some(&set_id) {
                return Err(WriteError::InvalidField("active_options", format!("design option {opt_id} does not belong to set {set_id}")));
            }
            resolved_active.insert(opt_id);
        }
        for (&set_id, &primary_id) in &primary_by_set {
            if !active_options.contains_key(&set_id) {
                resolved_active.insert(primary_id);
            }
        }
        let assigned: BTreeMap<u32, u32> = self.element_design_options.iter().map(|e| (e.element_id, e.design_option_id)).collect();

        let mut all_model_ids: BTreeSet<u32> = BTreeSet::new();
        for e in &self.elements {
            if e.placed {
                all_model_ids.insert(e.id);
            }
        }
        for p in &self.placed_family_geometries {
            all_model_ids.insert(p.id);
        }
        for d in &self.direct_geometry_elements {
            all_model_ids.insert(d.id);
        }
        for r in &self.rebars {
            all_model_ids.insert(r.id);
        }
        for t in &self.toposurfaces {
            all_model_ids.insert(t.id);
        }
        for pad in &self.building_pads {
            all_model_ids.insert(pad.id);
        }
        for lk in &self.rvt_links {
            all_model_ids.insert(lk.id);
        }

        let mut visible = BTreeSet::new();
        for id in all_model_ids {
            match assigned.get(&id) {
                None => {
                    visible.insert(id);
                }
                Some(opt_id) if resolved_active.contains(opt_id) => {
                    visible.insert(id);
                }
                Some(_) => {}
            }
        }
        Ok(visible)
    }

    pub(crate) fn validate_phase10(&self, ids: &mut BTreeSet<u32>) -> Result<(), WriteError> {
        if let Some(cat) = self.site_rebar_link_catalog() {
            validate_site_rebar_link_catalog(&cat)?;
        } else {
            return Ok(());
        }

        let mat_ids: BTreeSet<u32> = self.materials.iter().map(|m| m.id).collect();
        let level_ids: BTreeSet<u32> = self.levels.iter().map(|l| l.id).collect();
        let mut host_cats: BTreeMap<u32, CategoryId> = BTreeMap::new();
        for e in &self.elements {
            if e.placed {
                host_cats.insert(e.id, e.category);
            }
        }
        for d in &self.direct_geometry_elements {
            host_cats.insert(d.id, d.category);
        }

        // Insert all Phase 10 IDs into global `ids` set to guarantee zero collisions across all phases.
        for bt in &self.rebar_bar_types {
            if !ids.insert(bt.id) {
                return Err(WriteError::DuplicateElementId(bt.id));
            }
            if let Some(mid) = bt.material_id
                && !mat_ids.contains(&mid)
            {
                return Err(WriteError::InvalidField(
                    "rebar_bar_type.material_id",
                    format!("bar type {} references unknown material_id {mid}", bt.id),
                ));
            }
        }
        for r in &self.rebars {
            if !ids.insert(r.id) {
                return Err(WriteError::DuplicateElementId(r.id));
            }
            match host_cats.get(&r.host_element_id) {
                Some(&cat) if rebar_host_category_supported(cat) => {}
                Some(&cat) => {
                    return Err(WriteError::InvalidField(
                        "rebar.host_element_id",
                        format!("rebar {} host {} has unsupported category {cat:?}", r.id, r.host_element_id),
                    ));
                }
                None => {
                    return Err(WriteError::InvalidField(
                        "rebar.host_element_id",
                        format!("rebar {} references unknown host_element_id {}", r.id, r.host_element_id),
                    ));
                }
            }
        }
        for t in &self.toposurfaces {
            if !ids.insert(t.id) {
                return Err(WriteError::DuplicateElementId(t.id));
            }
            if let Some(mid) = t.material_id
                && !mat_ids.contains(&mid)
            {
                return Err(WriteError::InvalidField(
                    "toposurface.material_id",
                    format!("toposurface {} references unknown material_id {mid}", t.id),
                ));
            }
        }
        for pad in &self.building_pads {
            if !ids.insert(pad.id) {
                return Err(WriteError::DuplicateElementId(pad.id));
            }
            if !level_ids.contains(&pad.level_id) {
                return Err(WriteError::InvalidField(
                    "building_pad.level_id",
                    format!("pad {} references unknown level_id {}", pad.id, pad.level_id),
                ));
            }
            if let Some(mid) = pad.material_id
                && !mat_ids.contains(&mid)
            {
                return Err(WriteError::InvalidField(
                    "building_pad.material_id",
                    format!("pad {} references unknown material_id {mid}", pad.id),
                ));
            }
        }
        for s in &self.design_option_sets {
            if !ids.insert(s.id) {
                return Err(WriteError::DuplicateElementId(s.id));
            }
        }
        for o in &self.design_options {
            if !ids.insert(o.id) {
                return Err(WriteError::DuplicateElementId(o.id));
            }
        }
        if let Some(ref pc) = self.project_coordinates {
            if !ids.insert(pc.project_base_point_id) {
                return Err(WriteError::DuplicateElementId(pc.project_base_point_id));
            }
            if !ids.insert(pc.survey_point_id) {
                return Err(WriteError::DuplicateElementId(pc.survey_point_id));
            }
        }
        let mut seen_link_types: BTreeSet<u32> = BTreeSet::new();
        for lk in &self.rvt_links {
            if !ids.insert(lk.id) {
                return Err(WriteError::DuplicateElementId(lk.id));
            }
            seen_link_types.insert(lk.link_type_id);
        }
        for ltid in seen_link_types {
            if !ids.insert(ltid) {
                return Err(WriteError::DuplicateElementId(ltid));
            }
        }

        // Validate ElementDesignOptionSpec target existence across placed model elements (Phases 1-10).
        let mut assignable: BTreeSet<u32> = BTreeSet::new();
        for e in &self.elements {
            if e.placed {
                assignable.insert(e.id);
            }
        }
        for p in &self.placed_family_geometries {
            assignable.insert(p.id);
        }
        for d in &self.direct_geometry_elements {
            assignable.insert(d.id);
        }
        for r in &self.rebars {
            assignable.insert(r.id);
        }
        for t in &self.toposurfaces {
            assignable.insert(t.id);
        }
        for pad in &self.building_pads {
            assignable.insert(pad.id);
        }
        for lk in &self.rvt_links {
            assignable.insert(lk.id);
        }
        for edo in &self.element_design_options {
            if !assignable.contains(&edo.element_id) {
                return Err(WriteError::InvalidField(
                    "element_design_option.element_id",
                    format!("element {} is not a placed model element", edo.element_id),
                ));
            }
        }
        Ok(())
    }
}
