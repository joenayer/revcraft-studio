//! Phase 4 clean-room native Revit architectural & structural builders:
//! - Hosted Doors (`OST_Doors`) and Windows (`OST_Windows`) with exact wall-aligned opening boxes and named family symbols
//! - Native partition family/symbol name entries (64-bit 2024+ and 32-bit <=2023)
//! - Native Floors (`OST_Floors`), Ceilings (`OST_Ceilings`), and Footprint Roofs (`OST_Roofs` / `ProfileRoof`)
//!   with closed `OST_SketchLines` (`-2_000_045`) outer + void loops and compound layer types
//! - Architectural & Structural Columns (`OST_Columns`, `OST_StructuralColumns`),
//!   Structural Framing Beams (`OST_StructuralFraming`), and Isolated Foundations (`OST_StructuralFoundation`)
//! - Multi-partition sharding (`/Partitions/21`, `/Partitions/22`, ...)

use crate::phase3::{MAX_REVIT_FEET, WallCurve, check_coord_meters, encode_element_data_header, encode_wall_curve};
use crate::{CategoryId, FeetBox, METERS_PER_FOOT, WriteError, wide_utf16};

pub(crate) const PROFILE_ROOF_TAG: u16 = 21;
const MAX_SKETCH_VERTICES: usize = 512;
const MAX_SKETCH_VOIDS: usize = 64;
const MAX_SYMBOL_NAME_UNITS: usize = 128;

/// Checks all 6 coordinates against `MAX_REVIT_FEET` and constructs a validated `FeetBox`.
pub(crate) fn check_box_meters(min_m: [f64; 3], max_m: [f64; 3], field: &'static str) -> Result<FeetBox, WriteError> {
    for c in min_m.into_iter().chain(max_m) {
        check_coord_meters(c, field)?;
    }
    FeetBox::from_meters(min_m, max_m)
}

/// Ray-casting point-in-polygon test with boundary tolerance (`1e-6` m).
fn point_in_or_on_polygon(pt: [f64; 2], poly: &[[f64; 2]]) -> bool {
    let mut inside = false;
    let n = poly.len();
    for i in 0..n {
        let a = poly[i];
        let b = poly[(i + 1) % n];
        // Check if pt lies on segment a..b within 1e-6 m
        let abx = b[0] - a[0];
        let aby = b[1] - a[1];
        let apx = pt[0] - a[0];
        let apy = pt[1] - a[1];
        let len2 = abx * abx + aby * aby;
        if len2 > 0.0 {
            let t = (apx * abx + apy * aby) / len2;
            if (-1e-6..=1.0 + 1e-6).contains(&t) {
                let proj_x = a[0] + t.clamp(0.0, 1.0) * abx;
                let proj_y = a[1] + t.clamp(0.0, 1.0) * aby;
                if (pt[0] - proj_x).hypot(pt[1] - proj_y) <= 1e-6 {
                    return true;
                }
            }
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

/// Kind of hosted wall opening (`Door` or `Window`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpeningKind {
    Door,
    Window,
}

impl OpeningKind {
    pub fn category(self) -> CategoryId {
        match self {
            Self::Door => CategoryId::Door,
            Self::Window => CategoryId::Window,
        }
    }
}

/// Family/symbol name entry written into a partition stream so `bimcraft-rvt::import`
/// resolves real Revit type names for doors, windows, and columns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SymbolNameSpec {
    pub symbol_id: u32,
    pub category: CategoryId,
    pub name: String,
}

impl SymbolNameSpec {
    pub fn validate(&self) -> Result<(), WriteError> {
        if self.symbol_id == 0 || self.symbol_id == u32::MAX {
            return Err(WriteError::InvalidElementId(self.symbol_id));
        }
        let trimmed = self.name.trim();
        if trimmed.is_empty() {
            return Err(WriteError::EmptyField("symbol_name.name"));
        }
        let units = self.name.encode_utf16().count();
        if units > MAX_SYMBOL_NAME_UNITS {
            return Err(WriteError::InvalidField("symbol_name.name", format!("exceeds {MAX_SYMBOL_NAME_UNITS} UTF-16 code units")));
        }
        if self.name.chars().any(|c| c.is_control() || ('\u{e000}'..='\u{f8ff}').contains(&c) || ('\u{fff0}'..='\u{ffff}').contains(&c)) {
            return Err(WriteError::InvalidField(
                "symbol_name.name",
                "contains control or private-use/noncharacter code points".to_string(),
            ));
        }
        Ok(())
    }
}

/// Encodes a native partition symbol/family name entry (`names::entries_64` for 2024+, `names::entries_32` for <=2023).
pub(crate) fn encode_symbol_name_entry(spec: &SymbolNameSpec, wide: bool) -> Vec<u8> {
    let utf16 = wide_utf16(&spec.name);
    let len_units = (utf16.len() / 2) as u32;
    let mut out = Vec::new();
    if wide {
        out.extend_from_slice(&u64::from(spec.symbol_id).to_le_bytes());
        out.extend_from_slice(&len_units.to_le_bytes());
        out.extend_from_slice(&utf16);
        out.extend_from_slice(&spec.category.as_i64().to_le_bytes());
    } else {
        out.extend_from_slice(&1u32.to_le_bytes());
        out.extend_from_slice(&spec.symbol_id.to_le_bytes());
        out.extend_from_slice(&len_units.to_le_bytes());
        out.extend_from_slice(&utf16);
    }
    out
}

/// Hosted door or window placed along a straight host wall.
#[derive(Debug, Clone, PartialEq)]
pub struct HostedOpeningSpec {
    pub id: u32,
    pub kind: OpeningKind,
    pub host_wall_id: u32,
    pub symbol_id: u32,
    pub type_name: String,
    /// Host wall start `[x, y]` in meters.
    pub wall_start_m: [f64; 2],
    /// Host wall end `[x, y]` in meters.
    pub wall_end_m: [f64; 2],
    /// Host wall base elevation in meters.
    pub wall_base_z_m: f64,
    /// Host wall total thickness in meters (used for opening depth across wall).
    pub wall_thickness_m: f64,
    /// Distance from `wall_start_m` to the center of the opening along the wall, in meters.
    pub offset_along_wall_m: f64,
    /// Opening clear width in meters.
    pub width_m: f64,
    /// Opening clear height in meters.
    pub height_m: f64,
    /// Sill height above `wall_base_z_m` in meters (`0.0` for doors).
    pub sill_m: f64,
}

impl HostedOpeningSpec {
    pub fn validate_and_boxes(&self) -> Result<(FeetBox, FeetBox), WriteError> {
        if self.id == 0 || self.id == u32::MAX {
            return Err(WriteError::InvalidElementId(self.id));
        }
        if self.host_wall_id == 0 || self.host_wall_id == u32::MAX {
            return Err(WriteError::InvalidElementId(self.host_wall_id));
        }
        if self.symbol_id == 0 || self.symbol_id == u32::MAX {
            return Err(WriteError::InvalidElementId(self.symbol_id));
        }
        if self.id == self.host_wall_id || self.id == self.symbol_id || self.host_wall_id == self.symbol_id {
            return Err(WriteError::InvalidField("opening", "id, host_wall_id, and symbol_id must be distinct".to_string()));
        }
        SymbolNameSpec { symbol_id: self.symbol_id, category: self.kind.category(), name: self.type_name.clone() }.validate()?;

        check_coord_meters(self.wall_start_m[0], "opening.wall_start_m")?;
        check_coord_meters(self.wall_start_m[1], "opening.wall_start_m")?;
        check_coord_meters(self.wall_end_m[0], "opening.wall_end_m")?;
        check_coord_meters(self.wall_end_m[1], "opening.wall_end_m")?;
        check_coord_meters(self.wall_base_z_m, "opening.wall_base_z_m")?;

        if !self.width_m.is_finite() || self.width_m <= 0.01 {
            return Err(WriteError::InvalidField("opening.width_m", "must be finite and > 0.01 m".to_string()));
        }
        if !self.height_m.is_finite() || self.height_m <= 0.01 {
            return Err(WriteError::InvalidField("opening.height_m", "must be finite and > 0.01 m".to_string()));
        }
        if !self.wall_thickness_m.is_finite() || self.wall_thickness_m <= 0.01 || (self.wall_thickness_m / METERS_PER_FOOT) > MAX_REVIT_FEET
        {
            return Err(WriteError::InvalidField("opening.wall_thickness_m", "must be finite in (0.01 m, MAX_REVIT_FEET]".to_string()));
        }
        if !self.sill_m.is_finite() || self.sill_m < 0.0 || (self.sill_m / METERS_PER_FOOT) > MAX_REVIT_FEET {
            return Err(WriteError::InvalidField("opening.sill_m", "must be finite in [0, MAX_REVIT_FEET]".to_string()));
        }
        if !self.offset_along_wall_m.is_finite() {
            return Err(WriteError::InvalidField("opening.offset_along_wall_m", "must be finite".to_string()));
        }

        let dx = self.wall_end_m[0] - self.wall_start_m[0];
        let dy = self.wall_end_m[1] - self.wall_start_m[1];
        let len = dx.hypot(dy);
        if !len.is_finite() || len <= self.width_m {
            return Err(WriteError::InvalidField("opening", "host wall must be longer than opening width".to_string()));
        }
        let half_w = self.width_m * 0.5;
        if self.offset_along_wall_m - half_w < -1e-6 || self.offset_along_wall_m + half_w > len + 1e-6 {
            return Err(WriteError::InvalidField("opening.offset_along_wall_m", "opening extends past host wall ends".to_string()));
        }

        let ux = dx / len;
        let uy = dy / len;
        let nx = -uy;
        let ny = ux;
        let cx = self.wall_start_m[0] + ux * self.offset_along_wall_m;
        let cy = self.wall_start_m[1] + uy * self.offset_along_wall_m;
        let half_t = self.wall_thickness_m * 0.5;

        // Axis-aligned envelope of the opening rectangle oriented along (ux, uy) × (nx, ny)
        let hx = half_w * ux.abs() + half_t * nx.abs();
        let hy = half_w * uy.abs() + half_t * ny.abs();
        let z0 = self.wall_base_z_m + self.sill_m;
        let z1 = z0 + self.height_m;

        let placed_box = check_box_meters([cx - hx, cy - hy, z0], [cx + hx, cy + hy, z1], "opening.bbox")?;
        let symbol_box = check_box_meters([-half_w, -half_t, 0.0], [half_w, half_t, self.height_m], "opening.symbol_box")?;
        Ok((placed_box, symbol_box))
    }
}

/// Native `OST_SketchLines` (`-2_000_045`) boundary curve record belonging to a Floor, Ceiling, or Roof.
#[derive(Debug, Clone, PartialEq)]
pub struct SketchLineSpec {
    pub id: u32,
    pub owner_id: u32,
    pub level_id: u32,
    pub bbox: FeetBox,
    pub curve: WallCurve,
}

impl SketchLineSpec {
    pub fn validate(&self) -> Result<(), WriteError> {
        if self.id == 0 || self.id == u32::MAX {
            return Err(WriteError::InvalidElementId(self.id));
        }
        if self.owner_id == 0 || self.owner_id == u32::MAX {
            return Err(WriteError::InvalidElementId(self.owner_id));
        }
        if self.level_id == 0 || self.level_id == u32::MAX {
            return Err(WriteError::InvalidElementId(self.level_id));
        }
        if self.id == self.owner_id || self.id == self.level_id || self.owner_id == self.level_id {
            return Err(WriteError::InvalidField("sketch_line", "id, owner_id, and level_id must be distinct".to_string()));
        }
        self.curve.validate()
    }
}

/// Encodes a `/Partitions/21` `CellList` element-data block holding a single sketch-line curve.
pub(crate) fn encode_sketch_line_data(spec: &SketchLineSpec, wide: bool) -> Vec<u8> {
    let mut out = encode_element_data_header(spec.id, wide);
    out.extend_from_slice(&encode_wall_curve(&spec.curve));
    out
}

/// Kind of sketched horizontal assembly (`Floor`, `Ceiling`, or footprint `ProfileRoof`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlabKind {
    Floor,
    Ceiling,
    ProfileRoof,
}

impl SlabKind {
    pub fn category(self) -> CategoryId {
        match self {
            Self::Floor => CategoryId::Floor,
            Self::Ceiling => CategoryId::Ceiling,
            Self::ProfileRoof => CategoryId::Roof,
        }
    }
}

/// High-level sketched Floor, Ceiling, or Footprint Roof specification.
///
/// Automatically generates the slab element record, optional `ProfileRoof` class tag,
/// and closed `OST_SketchLines` records (`refs2: [owner_id]`) with native `BoundedLine` curves.
#[derive(Debug, Clone, PartialEq)]
pub struct SketchedSlabSpec {
    pub id: u32,
    pub kind: SlabKind,
    pub level_id: u32,
    /// Elevation of `level_id` in meters (used to compute the slab's 3D bounding box).
    pub level_elevation_m: f64,
    /// Compound type ElementId (must match a `TypeSpec` + `CompoundTypeData` of the same category).
    pub type_id: u32,
    /// Total slab thickness in meters (should match the sum of `CompoundTypeData` layer thicknesses).
    pub thickness_m: f64,
    /// Offset in meters from `level_elevation_m` (top of slab for `Floor`; underside for `Ceiling` and `ProfileRoof`).
    pub offset_m: f64,
    /// Outer closed polygon vertices `[x, y]` in meters (`>= 3` distinct points; closing segment is automatic).
    pub outer_m: Vec<[f64; 2]>,
    /// Optional interior void / courtyard polygon loops in meters.
    pub voids_m: Vec<Vec<[f64; 2]>>,
    /// Starting ElementId for generated `OST_SketchLines` records (one per edge across `outer_m` + `voids_m`).
    pub sketch_line_start_id: u32,
}

impl SketchedSlabSpec {
    pub fn validate_and_build(&self) -> Result<(FeetBox, Vec<SketchLineSpec>), WriteError> {
        if self.id == 0 || self.id == u32::MAX {
            return Err(WriteError::InvalidElementId(self.id));
        }
        if self.level_id == 0 || self.level_id == u32::MAX {
            return Err(WriteError::InvalidElementId(self.level_id));
        }
        if self.type_id == 0 || self.type_id == u32::MAX {
            return Err(WriteError::InvalidElementId(self.type_id));
        }
        if self.sketch_line_start_id == 0 || self.sketch_line_start_id == u32::MAX {
            return Err(WriteError::InvalidElementId(self.sketch_line_start_id));
        }
        if self.id == self.level_id || self.id == self.type_id || self.level_id == self.type_id {
            return Err(WriteError::InvalidField("slab", "id, level_id, and type_id must be distinct".to_string()));
        }
        check_coord_meters(self.level_elevation_m, "slab.level_elevation_m")?;
        check_coord_meters(self.offset_m, "slab.offset_m")?;
        if !self.thickness_m.is_finite() || self.thickness_m <= 0.001 || self.thickness_m > 10.0 {
            return Err(WriteError::InvalidField("slab.thickness_m", "must be finite in (0.001, 10.0] m".to_string()));
        }
        if self.voids_m.len() > MAX_SKETCH_VOIDS {
            return Err(WriteError::InvalidField("slab.voids_m", format!("at most {MAX_SKETCH_VOIDS} voids allowed")));
        }

        let validate_loop = |pts: &[[f64; 2]], field: &'static str| -> Result<f64, WriteError> {
            if pts.len() < 3 || pts.len() > MAX_SKETCH_VERTICES {
                return Err(WriteError::InvalidField(field, format!("loop must have 3..={MAX_SKETCH_VERTICES} vertices")));
            }
            let mut area2 = 0.0f64;
            for i in 0..pts.len() {
                let a = pts[i];
                let b = pts[(i + 1) % pts.len()];
                check_coord_meters(a[0], field)?;
                check_coord_meters(a[1], field)?;
                if (b[0] - a[0]).hypot(b[1] - a[1]) <= 1e-4 {
                    return Err(WriteError::InvalidField(field, "consecutive vertices must not coincide".to_string()));
                }
                area2 += a[0] * b[1] - b[0] * a[1];
            }
            let abs_area2 = area2.abs();
            if !abs_area2.is_finite() || abs_area2 <= 1e-6 {
                return Err(WriteError::InvalidField(field, "loop must enclose non-zero area".to_string()));
            }
            Ok(abs_area2)
        };

        let outer_area2 = validate_loop(&self.outer_m, "slab.outer_m")?;
        for vloop in &self.voids_m {
            let void_area2 = validate_loop(vloop, "slab.voids_m")?;
            if void_area2 >= outer_area2 {
                return Err(WriteError::InvalidField(
                    "slab.voids_m",
                    "void loop area must be strictly smaller than outer loop".to_string(),
                ));
            }
            for &pt in vloop {
                if !point_in_or_on_polygon(pt, &self.outer_m) {
                    return Err(WriteError::InvalidField("slab.voids_m", "void loop vertices must lie inside outer loop".to_string()));
                }
            }
        }

        let total_edges = self.outer_m.len() + self.voids_m.iter().map(Vec::len).sum::<usize>();
        let start_u64 = u64::from(self.sketch_line_start_id);
        let end_u64 = start_u64 + total_edges as u64;
        if end_u64 > u64::from(u32::MAX) {
            return Err(WriteError::InvalidElementId(u32::MAX));
        }
        for reserved in [self.id, self.level_id, self.type_id] {
            let r = u64::from(reserved);
            if r >= start_u64 && r < end_u64 {
                return Err(WriteError::DuplicateElementId(reserved));
            }
        }

        let (z_bot, z_top) = match self.kind {
            SlabKind::Floor => {
                let top = self.level_elevation_m + self.offset_m;
                (top - self.thickness_m, top)
            }
            SlabKind::Ceiling | SlabKind::ProfileRoof => {
                let bot = self.level_elevation_m + self.offset_m;
                (bot, bot + self.thickness_m)
            }
        };

        let mut min_x = f64::INFINITY;
        let mut min_y = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut max_y = f64::NEG_INFINITY;
        for p in &self.outer_m {
            min_x = min_x.min(p[0]);
            min_y = min_y.min(p[1]);
            max_x = max_x.max(p[0]);
            max_y = max_y.max(p[1]);
        }
        let slab_box = check_box_meters([min_x, min_y, z_bot], [max_x, max_y, z_top], "slab.bbox")?;

        let mut lines = Vec::with_capacity(total_edges);
        let mut next_id = self.sketch_line_start_id;
        let sketch_z = match self.kind {
            SlabKind::Floor => z_top,
            SlabKind::Ceiling | SlabKind::ProfileRoof => z_bot,
        };

        for loop_pts in std::iter::once(&self.outer_m).chain(self.voids_m.iter()) {
            for i in 0..loop_pts.len() {
                if next_id == 0 || next_id == u32::MAX {
                    return Err(WriteError::InvalidElementId(next_id));
                }
                let a = loop_pts[i];
                let b = loop_pts[(i + 1) % loop_pts.len()];
                let line_box = check_box_meters(
                    [a[0].min(b[0]), a[1].min(b[1]), sketch_z],
                    [a[0].max(b[0]), a[1].max(b[1]), sketch_z],
                    "slab.sketch_line",
                )?;
                let curve = WallCurve::Line { start_m: [a[0], a[1], sketch_z], end_m: [b[0], b[1], sketch_z] };
                let spec = SketchLineSpec { id: next_id, owner_id: self.id, level_id: self.level_id, bbox: line_box, curve };
                spec.validate()?;
                lines.push(spec);
                next_id = next_id.checked_add(1).filter(|&v| v != u32::MAX).ok_or(WriteError::InvalidElementId(u32::MAX))?;
            }
        }
        Ok((slab_box, lines))
    }
}

/// Architectural or Structural Column specification.
#[derive(Debug, Clone, PartialEq)]
pub struct ColumnSpec {
    pub id: u32,
    pub structural: bool,
    pub base_level_id: u32,
    pub base_level_elevation_m: f64,
    pub top_level_id: Option<u32>,
    pub center_m: [f64; 2],
    pub width_m: f64,
    pub depth_m: f64,
    pub height_m: f64,
    pub base_offset_m: f64,
    pub symbol_id: Option<u32>,
    pub type_name: Option<String>,
}

impl ColumnSpec {
    pub fn validate_and_boxes(&self) -> Result<(FeetBox, Option<FeetBox>), WriteError> {
        if self.id == 0 || self.id == u32::MAX {
            return Err(WriteError::InvalidElementId(self.id));
        }
        if self.base_level_id == 0 || self.base_level_id == u32::MAX {
            return Err(WriteError::InvalidElementId(self.base_level_id));
        }
        if self.id == self.base_level_id {
            return Err(WriteError::InvalidField("column", "id and base_level_id must be distinct".to_string()));
        }
        if let Some(tid) = self.top_level_id {
            if tid == 0 || tid == u32::MAX {
                return Err(WriteError::InvalidElementId(tid));
            }
            if tid == self.base_level_id || tid == self.id {
                return Err(WriteError::InvalidField("column.top_level_id", "must be distinct from id and base_level_id".to_string()));
            }
        }
        check_coord_meters(self.base_level_elevation_m, "column.base_level_elevation_m")?;
        check_coord_meters(self.center_m[0], "column.center_m")?;
        check_coord_meters(self.center_m[1], "column.center_m")?;
        check_coord_meters(self.base_offset_m, "column.base_offset_m")?;
        if !self.width_m.is_finite() || self.width_m <= 0.01 || !self.depth_m.is_finite() || self.depth_m <= 0.01 {
            return Err(WriteError::InvalidField("column.section", "width_m and depth_m must be finite and > 0.01 m".to_string()));
        }
        if !self.height_m.is_finite() || self.height_m <= 0.01 {
            return Err(WriteError::InvalidField("column.height_m", "must be finite and > 0.01 m".to_string()));
        }
        let z0 = self.base_level_elevation_m + self.base_offset_m;
        let z1 = z0 + self.height_m;

        let hw = self.width_m * 0.5;
        let hd = self.depth_m * 0.5;
        let placed = check_box_meters(
            [self.center_m[0] - hw, self.center_m[1] - hd, z0],
            [self.center_m[0] + hw, self.center_m[1] + hd, z1],
            "column.bbox",
        )?;
        let symbol = match (self.symbol_id, &self.type_name) {
            (Some(sid), Some(name)) => {
                if sid == self.id || sid == self.base_level_id || self.top_level_id == Some(sid) {
                    return Err(WriteError::InvalidField("column.symbol_id", "must be distinct from column and level IDs".to_string()));
                }
                let cat = if self.structural { CategoryId::StructuralColumn } else { CategoryId::Column };
                SymbolNameSpec { symbol_id: sid, category: cat, name: name.clone() }.validate()?;
                Some(check_box_meters([-hw, -hd, 0.0], [hw, hd, self.height_m], "column.symbol_box")?)
            }
            (None, None) => None,
            _ => {
                return Err(WriteError::InvalidField(
                    "column",
                    "symbol_id and type_name must either both be provided or both be None".to_string(),
                ));
            }
        };
        Ok((placed, symbol))
    }
}

/// Horizontal axis-aligned structural framing beam specification (`OST_StructuralFraming`).
#[derive(Debug, Clone, PartialEq)]
pub struct BeamSpec {
    pub id: u32,
    pub level_id: u32,
    pub start_m: [f64; 2],
    pub end_m: [f64; 2],
    pub width_m: f64,
    pub depth_m: f64,
    pub top_z_m: f64,
}

impl BeamSpec {
    pub fn validate_and_box(&self) -> Result<FeetBox, WriteError> {
        if self.id == 0 || self.id == u32::MAX {
            return Err(WriteError::InvalidElementId(self.id));
        }
        if self.level_id == 0 || self.level_id == u32::MAX {
            return Err(WriteError::InvalidElementId(self.level_id));
        }
        if self.id == self.level_id {
            return Err(WriteError::InvalidField("beam", "id and level_id must be distinct".to_string()));
        }
        check_coord_meters(self.start_m[0], "beam.start_m")?;
        check_coord_meters(self.start_m[1], "beam.start_m")?;
        check_coord_meters(self.end_m[0], "beam.end_m")?;
        check_coord_meters(self.end_m[1], "beam.end_m")?;
        check_coord_meters(self.top_z_m, "beam.top_z_m")?;
        if !self.width_m.is_finite() || self.width_m <= 0.01 || !self.depth_m.is_finite() || self.depth_m <= 0.01 {
            return Err(WriteError::InvalidField("beam.section", "width_m and depth_m must be finite and > 0.01 m".to_string()));
        }
        let dx = (self.end_m[0] - self.start_m[0]).abs();
        let dy = (self.end_m[1] - self.start_m[1]).abs();
        let axis_x = dy <= 1e-6 && dx > 0.01;
        let axis_y = dx <= 1e-6 && dy > 0.01;
        if !axis_x && !axis_y {
            return Err(WriteError::InvalidField("beam", "beam must run along X or Y axis with positive length".to_string()));
        }
        let length = dx.max(dy);
        if self.width_m > length / 3.0 || self.depth_m >= length {
            return Err(WriteError::InvalidField("beam", "beam span must satisfy width <= length/3 and depth < length".to_string()));
        }
        let z0 = self.top_z_m - self.depth_m;
        let hw = self.width_m * 0.5;
        let (min_m, max_m) = if axis_x {
            let y = self.start_m[1];
            ([self.start_m[0].min(self.end_m[0]), y - hw, z0], [self.start_m[0].max(self.end_m[0]), y + hw, self.top_z_m])
        } else {
            let x = self.start_m[0];
            ([x - hw, self.start_m[1].min(self.end_m[1]), z0], [x + hw, self.start_m[1].max(self.end_m[1]), self.top_z_m])
        };
        check_box_meters(min_m, max_m, "beam.bbox")
    }
}

/// Isolated structural foundation footing specification (`OST_StructuralFoundation`).
#[derive(Debug, Clone, PartialEq)]
pub struct FoundationSpec {
    pub id: u32,
    pub level_id: u32,
    pub center_m: [f64; 2],
    pub width_m: f64,
    pub depth_m: f64,
    pub thickness_m: f64,
    pub top_z_m: f64,
}

impl FoundationSpec {
    pub fn validate_and_box(&self) -> Result<FeetBox, WriteError> {
        if self.id == 0 || self.id == u32::MAX {
            return Err(WriteError::InvalidElementId(self.id));
        }
        if self.level_id == 0 || self.level_id == u32::MAX {
            return Err(WriteError::InvalidElementId(self.level_id));
        }
        if self.id == self.level_id {
            return Err(WriteError::InvalidField("foundation", "id and level_id must be distinct".to_string()));
        }
        check_coord_meters(self.center_m[0], "foundation.center_m")?;
        check_coord_meters(self.center_m[1], "foundation.center_m")?;
        check_coord_meters(self.top_z_m, "foundation.top_z_m")?;
        if !self.width_m.is_finite()
            || self.width_m <= 0.01
            || !self.depth_m.is_finite()
            || self.depth_m <= 0.01
            || !self.thickness_m.is_finite()
            || self.thickness_m <= 0.01
        {
            return Err(WriteError::InvalidField(
                "foundation",
                "width_m, depth_m, and thickness_m must be finite and > 0.01 m".to_string(),
            ));
        }
        let z0 = self.top_z_m - self.thickness_m;
        let hw = self.width_m * 0.5;
        let hd = self.depth_m * 0.5;
        check_box_meters(
            [self.center_m[0] - hw, self.center_m[1] - hd, z0],
            [self.center_m[0] + hw, self.center_m[1] + hd, self.top_z_m],
            "foundation.bbox",
        )
    }
}
