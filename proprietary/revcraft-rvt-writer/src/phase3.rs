//! Phase 3 clean-room `.rvt` / `.rfa` native geometry, compound type, and family type-catalog streams:
//! - Native `/Partitions/21` element-data blocks (`CellList` header):
//!   - Wall location curves (`BoundedLine`, `BoundedArc`) and `WallOrientation`
//!   - Compound layer structures (`VerticalRegionsStructure`, release-accurate 29B/37B/41B records) + framed type names
//!   - Room identity (`ROOM_NUMBER` `-1006901` / `ROOM_NAME` `-1006900`)
//! - `/Global/GeometryTable` (`RCGM` v1): clean-room 3D solids, closed sketch loops with voids, and triangulated B-Rep meshes in internal feet
//! - `/Global/FamilyTypeCatalog` + companion `.txt` CSV: Revit `ParamName##TYPE##UNITS` type catalog encoder/decoder
//! - `/ProjectInformation`: clean-room single-entry DEFLATE ZIP wrapping the project Atom XML entry

use std::collections::BTreeSet;
use std::io::Write;
use std::path::Path;

use flate2::{Compression, Crc, write::DeflateEncoder};

use crate::phase2::{SolidPrimitive, check_xml10_text, inflate_gzip_bounded};
use crate::{METERS_PER_FOOT, WriteError, gzip, wide_utf16, write_bytes_atomically, xml_escape_attr};

const GEOM_TABLE_MAGIC: &[u8; 4] = b"RCGM";
const GEOM_TABLE_VERSION: u16 = 1;
const CURVE_TAG: [u8; 4] = [0x04, 0x00, 0x08, 0x01];
const WALL_FLIP_ANCHOR: [u8; 8] = [0xff, 0xff, 0xff, 0xff, 0x01, 0x00, 0x00, 0x00];
const ROOM_NUMBER_PARAM: i64 = -1_006_901;
const ROOM_NAME_PARAM: i64 = -1_006_900;
pub(crate) const MAX_REVIT_FEET: f64 = 2.5e5;
const MAX_COMPOUND_LAYERS: usize = 32;
const MAX_MESH_VERTICES: usize = 100_000;
const MAX_MESH_TRIANGLES: usize = 200_000;
const MAX_LOOP_POINTS: usize = 4_096;
const MAX_LOOP_VOIDS: usize = 256;

pub(crate) const CELL_LIST_TAG: u16 = 16;
pub(crate) const VERTICAL_REGIONS_TAG: u16 = 17;

/// Revit compound-structure layer function codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum LayerFunction {
    Structure = 1,
    Substrate = 2,
    Thermal = 3,
    Finish1 = 4,
    Finish2 = 5,
    Membrane = 100,
    StructuralDeck = 200,
}

/// One layer in a Wall, Floor, Roof, or Ceiling compound type (exterior/top first).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CompoundLayerSpec {
    /// Layer thickness in meters (`0.0` allowed only for `Membrane` or `StructuralDeck`).
    pub width_m: f64,
    /// Optional Material ElementId (`None` = By Category).
    pub material_id: Option<u32>,
    pub function: LayerFunction,
}

impl CompoundLayerSpec {
    pub fn validate(&self) -> Result<(), WriteError> {
        if !self.width_m.is_finite() {
            return Err(WriteError::InvalidField("layer.width_m", "must be finite".to_string()));
        }
        let width_ft = self.width_m / METERS_PER_FOOT;
        let widthless = matches!(self.function, LayerFunction::Membrane | LayerFunction::StructuralDeck);
        if width_ft >= 10.0 || !(width_ft >= 1e-3 || (widthless && self.width_m == 0.0)) {
            return Err(WriteError::InvalidField(
                "layer.width_m",
                "width must be in [0.0003048 m, 3.048 m) (or 0 for Membrane/StructuralDeck)".to_string(),
            ));
        }
        if let Some(mat_id) = self.material_id
            && (mat_id == 0 || mat_id == u32::MAX)
        {
            return Err(WriteError::InvalidElementId(mat_id));
        }
        Ok(())
    }
}

/// Native compound type data serialized into `/Partitions/21` (`CellList` + framed name + `VerticalRegionsStructure`).
#[derive(Debug, Clone, PartialEq)]
pub struct CompoundTypeData {
    pub type_id: u32,
    pub name: String,
    pub layers: Vec<CompoundLayerSpec>,
}

impl CompoundTypeData {
    pub fn validate(&self) -> Result<(), WriteError> {
        if self.type_id == 0 || self.type_id == u32::MAX {
            return Err(WriteError::InvalidElementId(self.type_id));
        }
        if self.name.trim().is_empty()
            || self.name.encode_utf16().count() > 256
            || self.name.chars().any(|c| c.is_control() || matches!(c, '\u{fffd}' | '\u{fffe}' | '\u{ffff}'))
        {
            return Err(WriteError::InvalidField(
                "type.name",
                "must be 1..=256 UTF-16 units with no control/special characters".to_string(),
            ));
        }
        if self.layers.is_empty() || self.layers.len() > MAX_COMPOUND_LAYERS {
            return Err(WriteError::InvalidField("type.layers", format!("must have 1..={MAX_COMPOUND_LAYERS} layers")));
        }
        for layer in &self.layers {
            layer.validate()?;
        }
        Ok(())
    }
}

/// Native Revit wall location curve (straight line or circular arc in plan, SI meters).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum WallCurve {
    Line { start_m: [f64; 3], end_m: [f64; 3] },
    Arc { centre_m: [f64; 3], radius_m: f64, start_angle_rad: f64, end_angle_rad: f64, ccw: bool },
}

impl WallCurve {
    pub fn validate(&self) -> Result<(), WriteError> {
        let check_pt = |p: [f64; 3], label: &'static str| -> Result<(), WriteError> {
            for c in p {
                if !c.is_finite() || (c / METERS_PER_FOOT).abs() > MAX_REVIT_FEET {
                    return Err(WriteError::InvalidField(label, "coordinate out of Revit working bounds".to_string()));
                }
            }
            Ok(())
        };
        match *self {
            Self::Line { start_m, end_m } => {
                check_pt(start_m, "wall.start_m")?;
                check_pt(end_m, "wall.end_m")?;
                let dx = end_m[0] - start_m[0];
                let dy = end_m[1] - start_m[1];
                let dz = end_m[2] - start_m[2];
                let len = (dx * dx + dy * dy + dz * dz).sqrt();
                if !len.is_finite() || len < 1e-4 {
                    return Err(WriteError::InvalidField("wall.line", "start and end points must be distinct".to_string()));
                }
            }
            Self::Arc { centre_m, radius_m, start_angle_rad, end_angle_rad, .. } => {
                check_pt(centre_m, "wall.centre_m")?;
                if !radius_m.is_finite() || radius_m <= 1e-4 || (radius_m / METERS_PER_FOOT) > MAX_REVIT_FEET {
                    return Err(WriteError::InvalidField("wall.radius_m", "must be positive and within bounds".to_string()));
                }
                if !start_angle_rad.is_finite() || !end_angle_rad.is_finite() || start_angle_rad >= end_angle_rad {
                    return Err(WriteError::InvalidField("wall.arc_angles", "start_angle_rad must be < end_angle_rad".to_string()));
                }
                let sweep = end_angle_rad - start_angle_rad;
                if sweep > std::f64::consts::TAU {
                    return Err(WriteError::InvalidField("wall.arc_angles", "arc sweep must be <= 2*PI".to_string()));
                }
            }
        }
        Ok(())
    }
}

/// Native Revit wall location-line & flip-side orientation metadata.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WallOrientationSpec {
    /// Revit location-line setting (`0..=5`; 0 = Wall Centerline).
    pub location_line: u32,
    /// When `true`, exterior (layer 0) lies to the right of the location curve; `false` = left.
    pub flip: bool,
}

impl WallOrientationSpec {
    pub fn validate(&self) -> Result<(), WriteError> {
        if self.location_line > 5 {
            return Err(WriteError::InvalidField("wall.location_line", "must be in 0..=5".to_string()));
        }
        Ok(())
    }
}

/// Wall geometry data bound to a placed Wall element in `/Partitions/21`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WallGeometrySpec {
    pub element_id: u32,
    pub curve: WallCurve,
    pub orientation: WallOrientationSpec,
}

impl WallGeometrySpec {
    pub fn validate(&self) -> Result<(), WriteError> {
        if self.element_id == 0 || self.element_id == u32::MAX {
            return Err(WriteError::InvalidElementId(self.element_id));
        }
        self.curve.validate()?;
        self.orientation.validate()?;
        Ok(())
    }
}

/// Room identity parameters (`ROOM_NUMBER` & `ROOM_NAME`) serialized into `/Partitions/21`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoomIdentitySpec {
    pub element_id: u32,
    pub number: String,
    pub name: String,
}

impl RoomIdentitySpec {
    pub fn validate(&self) -> Result<(), WriteError> {
        if self.element_id == 0 || self.element_id == u32::MAX {
            return Err(WriteError::InvalidElementId(self.element_id));
        }
        if self.number.encode_utf16().count() > 64 || self.number.chars().any(char::is_control) {
            return Err(WriteError::InvalidField("room.number", "must be <= 64 UTF-16 units without control chars".to_string()));
        }
        if self.name.trim().is_empty() || self.name.encode_utf16().count() > 256 || self.name.chars().any(char::is_control) {
            return Err(WriteError::InvalidField("room.name", "must be 1..=256 UTF-16 units without control chars".to_string()));
        }
        Ok(())
    }
}

/// Encodes the `CellList` element-data header (`ff ff ff ff` + `CELL_LIST_TAG` + `01 00 00 00` + id + 4B pad if 32-bit).
pub(crate) fn encode_element_data_header(element_id: u32, wide: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(18);
    out.extend_from_slice(&[0xff, 0xff, 0xff, 0xff]);
    out.extend_from_slice(&CELL_LIST_TAG.to_le_bytes());
    out.extend_from_slice(&1u32.to_le_bytes());
    if wide {
        out.extend_from_slice(&u64::from(element_id).to_le_bytes());
    } else {
        out.extend_from_slice(&element_id.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
    }
    out
}

/// Encodes a `CompoundTypeData` block into `/Partitions/21` bytes readable by `bimcraft-rvt`.
pub(crate) fn encode_compound_type_data(spec: &CompoundTypeData, release: u32) -> Vec<u8> {
    let wide = release >= 2024;
    let mut out = encode_element_data_header(spec.type_id, wide);
    // Framed type name: ff ff ff ff + non-0xffff u16 tag + u32 UTF-16 count + UTF-16LE code units.
    out.extend_from_slice(&[0xff, 0xff, 0xff, 0xff]);
    out.extend_from_slice(&0x0001u16.to_le_bytes());
    let units = spec.name.encode_utf16().count() as u32;
    out.extend_from_slice(&units.to_le_bytes());
    out.extend_from_slice(&wide_utf16(&spec.name));
    // VerticalRegionsStructure frame: ff ff ff ff + VERTICAL_REGIONS_TAG + u32 layer count + records.
    out.extend_from_slice(&[0xff, 0xff, 0xff, 0xff]);
    out.extend_from_slice(&VERTICAL_REGIONS_TAG.to_le_bytes());
    out.extend_from_slice(&(spec.layers.len() as u32).to_le_bytes());
    for layer in &spec.layers {
        let width_ft = layer.width_m / METERS_PER_FOOT;
        let func = layer.function as u32;
        if release >= 2026 {
            // 41-byte record: [0..8] width_ft, [8..16] mat_id u64, [16..24] deck u64::MAX, [24..28] func, [28..32] func, [32..41] pad
            let mut rec = [0u8; 41];
            rec[0..8].copy_from_slice(&width_ft.to_le_bytes());
            let mat = layer.material_id.map_or(u64::MAX, u64::from);
            rec[8..16].copy_from_slice(&mat.to_le_bytes());
            rec[16..24].copy_from_slice(&u64::MAX.to_le_bytes());
            rec[24..28].copy_from_slice(&func.to_le_bytes());
            rec[28..32].copy_from_slice(&func.to_le_bytes());
            out.extend_from_slice(&rec);
        } else if release >= 2024 {
            // 37-byte record: [0..8] width_ft, [8..16] mat_id u64, [16..24] deck u64::MAX, [24..28] func, [28..37] pad
            let mut rec = [0u8; 37];
            rec[0..8].copy_from_slice(&width_ft.to_le_bytes());
            let mat = layer.material_id.map_or(u64::MAX, u64::from);
            rec[8..16].copy_from_slice(&mat.to_le_bytes());
            rec[16..24].copy_from_slice(&u64::MAX.to_le_bytes());
            rec[24..28].copy_from_slice(&func.to_le_bytes());
            out.extend_from_slice(&rec);
        } else {
            // 29-byte record (<= 2023): [0..8] width_ft, [8..12] func, [12..16] pad, [16..20] mat_id u32, [20..24] deck u32::MAX, [24..29] pad
            let mut rec = [0u8; 29];
            rec[0..8].copy_from_slice(&width_ft.to_le_bytes());
            rec[8..12].copy_from_slice(&func.to_le_bytes());
            let mat = layer.material_id.unwrap_or(u32::MAX);
            rec[16..20].copy_from_slice(&mat.to_le_bytes());
            rec[20..24].copy_from_slice(&u32::MAX.to_le_bytes());
            out.extend_from_slice(&rec);
        }
    }
    out
}

/// Encodes a native Revit `BoundedLine` or `BoundedArc` curve record.
pub(crate) fn encode_wall_curve(curve: &WallCurve) -> Vec<u8> {
    let mut out = Vec::new();
    match *curve {
        WallCurve::Line { start_m, end_m } => {
            let s = [start_m[0] / METERS_PER_FOOT, start_m[1] / METERS_PER_FOOT, start_m[2] / METERS_PER_FOOT];
            let e = [end_m[0] / METERS_PER_FOOT, end_m[1] / METERS_PER_FOOT, end_m[2] / METERS_PER_FOOT];
            let dx = e[0] - s[0];
            let dy = e[1] - s[1];
            let dz = e[2] - s[2];
            let len = (dx * dx + dy * dy + dz * dz).sqrt();
            let dir = [dx / len, dy / len, dz / len];
            out.extend_from_slice(&0u64.to_le_bytes()); // 0 = line
            out.extend_from_slice(&CURVE_TAG);
            for v in [0.0f64, len, s[0], s[1], s[2], dir[0], dir[1], dir[2]] {
                out.extend_from_slice(&v.to_le_bytes());
            }
        }
        WallCurve::Arc { centre_m, radius_m, start_angle_rad, end_angle_rad, ccw } => {
            let c = [centre_m[0] / METERS_PER_FOOT, centre_m[1] / METERS_PER_FOOT, centre_m[2] / METERS_PER_FOOT];
            let r = radius_m / METERS_PER_FOOT;
            let x_axis = [1.0f64, 0.0, 0.0];
            let y_axis = if ccw { [0.0f64, 1.0, 0.0] } else { [0.0f64, -1.0, 0.0] };
            out.extend_from_slice(&1u64.to_le_bytes()); // 1 = arc
            out.extend_from_slice(&CURVE_TAG);
            for v in [start_angle_rad, end_angle_rad, x_axis[0], x_axis[1], x_axis[2], y_axis[0], y_axis[1], y_axis[2], r, c[0], c[1], c[2]]
            {
                out.extend_from_slice(&v.to_le_bytes());
            }
        }
    }
    out
}

/// Encodes a `WallGeometrySpec` block into `/Partitions/21` bytes readable by `bimcraft-rvt`.
pub(crate) fn encode_wall_geometry_data(spec: &WallGeometrySpec, release: u32) -> Vec<u8> {
    let wide = release >= 2024;
    let mut out = encode_element_data_header(spec.element_id, wide);
    // Wall orientation anchor + fields
    out.extend_from_slice(&WALL_FLIP_ANCHOR);
    out.extend_from_slice(&spec.orientation.location_line.to_le_bytes());
    if release >= 2021 {
        out.extend_from_slice(&0u32.to_le_bytes());
    }
    out.extend_from_slice(&[u8::from(spec.orientation.flip), 0, 0, 0]);
    // Location curve record (BoundedLine or BoundedArc)
    out.extend_from_slice(&encode_wall_curve(&spec.curve));
    out
}

/// Encodes a `RoomIdentitySpec` block (`01 00 00 00` + id + `ROOM_NUMBER` + `ROOM_NAME`).
pub(crate) fn encode_room_identity_data(spec: &RoomIdentitySpec, wide: bool) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&1u32.to_le_bytes());
    if wide {
        out.extend_from_slice(&u64::from(spec.element_id).to_le_bytes());
        out.extend_from_slice(&ROOM_NUMBER_PARAM.to_le_bytes());
    } else {
        out.extend_from_slice(&spec.element_id.to_le_bytes());
        out.extend_from_slice(&(ROOM_NUMBER_PARAM as i32).to_le_bytes());
    }
    out.extend_from_slice(&(spec.number.encode_utf16().count() as u32).to_le_bytes());
    out.extend_from_slice(&wide_utf16(&spec.number));
    if wide {
        out.extend_from_slice(&ROOM_NAME_PARAM.to_le_bytes());
    } else {
        out.extend_from_slice(&(ROOM_NAME_PARAM as i32).to_le_bytes());
    }
    out.extend_from_slice(&(spec.name.encode_utf16().count() as u32).to_le_bytes());
    out.extend_from_slice(&wide_utf16(&spec.name));
    out
}

/// Clean-room 3D geometry representation stored in `/Global/GeometryTable` (`RCGM` v1).
#[derive(Debug, Clone, PartialEq)]
pub enum GeometryBody {
    /// Parametric solid primitive (`Extrusion`, `Sweep`, `Revolve`, `Blend`).
    Solid(SolidPrimitive),
    /// Closed 2D plan sketch loop with optional interior void loops at `elevation_m`.
    SketchLoop { elevation_m: f64, outer_m: Vec<[f64; 2]>, voids_m: Vec<Vec<[f64; 2]>> },
    /// Triangulated 3D B-Rep surface mesh in meters (stored in internal feet on disk).
    TriMesh { vertices_m: Vec<[f64; 3]>, triangles: Vec<[u32; 3]> },
}

pub(crate) fn check_coord_meters(v: f64, field: &'static str) -> Result<(), WriteError> {
    if !v.is_finite() {
        return Err(WriteError::InvalidField(field, "coordinate must be finite".to_string()));
    }
    let feet = v / METERS_PER_FOOT;
    if !feet.is_finite() || feet.abs() > MAX_REVIT_FEET {
        return Err(WriteError::InvalidField(field, format!("coordinate exceeds ±{MAX_REVIT_FEET} ft Revit extent")));
    }
    Ok(())
}

impl GeometryBody {
    pub fn validate(&self) -> Result<(), WriteError> {
        match self {
            Self::Solid(s) => s.validate(),
            Self::SketchLoop { elevation_m, outer_m, voids_m } => {
                check_coord_meters(*elevation_m, "sketch.elevation_m")?;
                if outer_m.len() < 3 || outer_m.len() > MAX_LOOP_POINTS {
                    return Err(WriteError::InvalidField("sketch.outer_m", format!("must have 3..={MAX_LOOP_POINTS} points")));
                }
                for p in outer_m {
                    check_coord_meters(p[0], "sketch.outer_m")?;
                    check_coord_meters(p[1], "sketch.outer_m")?;
                }
                if voids_m.len() > MAX_LOOP_VOIDS {
                    return Err(WriteError::InvalidField("sketch.voids_m", format!("at most {MAX_LOOP_VOIDS} voids allowed")));
                }
                for void_loop in voids_m {
                    if void_loop.len() < 3 || void_loop.len() > MAX_LOOP_POINTS {
                        return Err(WriteError::InvalidField(
                            "sketch.voids_m",
                            format!("each void must have 3..={MAX_LOOP_POINTS} points"),
                        ));
                    }
                    for p in void_loop {
                        check_coord_meters(p[0], "sketch.voids_m")?;
                        check_coord_meters(p[1], "sketch.voids_m")?;
                    }
                }
                Ok(())
            }
            Self::TriMesh { vertices_m, triangles } => {
                if vertices_m.len() < 3 || vertices_m.len() > MAX_MESH_VERTICES {
                    return Err(WriteError::InvalidField("mesh.vertices_m", format!("must have 3..={MAX_MESH_VERTICES} vertices")));
                }
                if triangles.is_empty() || triangles.len() > MAX_MESH_TRIANGLES {
                    return Err(WriteError::InvalidField("mesh.triangles", format!("must have 1..={MAX_MESH_TRIANGLES} triangles")));
                }
                for v in vertices_m {
                    check_coord_meters(v[0], "mesh.vertices_m")?;
                    check_coord_meters(v[1], "mesh.vertices_m")?;
                    check_coord_meters(v[2], "mesh.vertices_m")?;
                }
                let n = vertices_m.len() as u32;
                for t in triangles {
                    if t[0] >= n || t[1] >= n || t[2] >= n {
                        return Err(WriteError::InvalidField("mesh.triangles", "triangle index out of bounds".to_string()));
                    }
                    if t[0] == t[1] || t[1] == t[2] || t[0] == t[2] {
                        return Err(WriteError::InvalidField("mesh.triangles", "degenerate triangle with repeated vertex".to_string()));
                    }
                }
                Ok(())
            }
        }
    }
}

/// Element-bound geometry record in `/Global/GeometryTable`.
#[derive(Debug, Clone, PartialEq)]
pub struct GeometryEntry {
    pub element_id: u32,
    pub material_id: Option<u32>,
    pub body: GeometryBody,
}

impl GeometryEntry {
    pub fn validate(&self) -> Result<(), WriteError> {
        if self.element_id == 0 || self.element_id == u32::MAX {
            return Err(WriteError::InvalidElementId(self.element_id));
        }
        if let Some(m) = self.material_id
            && (m == 0 || m == u32::MAX)
        {
            return Err(WriteError::InvalidElementId(m));
        }
        self.body.validate()
    }
}

/// Encodes validated `GeometryEntry` records into a gzip-compressed `/Global/GeometryTable` (`RCGM` v1) stream.
pub fn encode_geometry_table(entries: &[GeometryEntry]) -> Result<Vec<u8>, WriteError> {
    let count =
        u32::try_from(entries.len()).map_err(|_| WriteError::InvalidField("GeometryTable", "entry count exceeds u32::MAX".to_string()))?;
    let mut raw = Vec::new();
    raw.extend_from_slice(GEOM_TABLE_MAGIC);
    raw.extend_from_slice(&GEOM_TABLE_VERSION.to_le_bytes());
    raw.extend_from_slice(&count.to_le_bytes());

    let push_str = |buf: &mut Vec<u8>, s: &str| -> Result<(), WriteError> {
        let bytes = s.as_bytes();
        let len =
            u16::try_from(bytes.len()).map_err(|_| WriteError::InvalidField("GeometryTable", "id exceeds 65535 bytes".to_string()))?;
        buf.extend_from_slice(&len.to_le_bytes());
        buf.extend_from_slice(bytes);
        Ok(())
    };

    for entry in entries {
        entry.validate()?;
        raw.extend_from_slice(&entry.element_id.to_le_bytes());
        match entry.material_id {
            Some(m) => {
                raw.push(1);
                raw.extend_from_slice(&m.to_le_bytes());
            }
            None => raw.push(0),
        }
        match &entry.body {
            GeometryBody::Solid(solid) => {
                raw.push(1);
                match solid {
                    SolidPrimitive::Extrusion { id, width_m, depth_m, height_m } => {
                        raw.push(1);
                        push_str(&mut raw, id)?;
                        for v in [width_m / METERS_PER_FOOT, depth_m / METERS_PER_FOOT, height_m / METERS_PER_FOOT] {
                            raw.extend_from_slice(&v.to_le_bytes());
                        }
                    }
                    SolidPrimitive::Sweep { id, radius_m, length_m } => {
                        raw.push(2);
                        push_str(&mut raw, id)?;
                        for v in [radius_m / METERS_PER_FOOT, length_m / METERS_PER_FOOT] {
                            raw.extend_from_slice(&v.to_le_bytes());
                        }
                    }
                    SolidPrimitive::Revolve { id, radius_m, height_m, angle_deg } => {
                        raw.push(3);
                        push_str(&mut raw, id)?;
                        for v in [radius_m / METERS_PER_FOOT, height_m / METERS_PER_FOOT, *angle_deg] {
                            raw.extend_from_slice(&v.to_le_bytes());
                        }
                    }
                    SolidPrimitive::Blend { id, bottom_width_m, top_width_m, height_m } => {
                        raw.push(4);
                        push_str(&mut raw, id)?;
                        for v in [bottom_width_m / METERS_PER_FOOT, top_width_m / METERS_PER_FOOT, height_m / METERS_PER_FOOT] {
                            raw.extend_from_slice(&v.to_le_bytes());
                        }
                    }
                }
            }
            GeometryBody::SketchLoop { elevation_m, outer_m, voids_m } => {
                raw.push(2);
                raw.extend_from_slice(&(elevation_m / METERS_PER_FOOT).to_le_bytes());
                raw.extend_from_slice(&(outer_m.len() as u32).to_le_bytes());
                for p in outer_m {
                    raw.extend_from_slice(&(p[0] / METERS_PER_FOOT).to_le_bytes());
                    raw.extend_from_slice(&(p[1] / METERS_PER_FOOT).to_le_bytes());
                }
                raw.extend_from_slice(&(voids_m.len() as u32).to_le_bytes());
                for vloop in voids_m {
                    raw.extend_from_slice(&(vloop.len() as u32).to_le_bytes());
                    for p in vloop {
                        raw.extend_from_slice(&(p[0] / METERS_PER_FOOT).to_le_bytes());
                        raw.extend_from_slice(&(p[1] / METERS_PER_FOOT).to_le_bytes());
                    }
                }
            }
            GeometryBody::TriMesh { vertices_m, triangles } => {
                raw.push(3);
                raw.extend_from_slice(&(vertices_m.len() as u32).to_le_bytes());
                for v in vertices_m {
                    raw.extend_from_slice(&(v[0] / METERS_PER_FOOT).to_le_bytes());
                    raw.extend_from_slice(&(v[1] / METERS_PER_FOOT).to_le_bytes());
                    raw.extend_from_slice(&(v[2] / METERS_PER_FOOT).to_le_bytes());
                }
                raw.extend_from_slice(&(triangles.len() as u32).to_le_bytes());
                for t in triangles {
                    raw.extend_from_slice(&t[0].to_le_bytes());
                    raw.extend_from_slice(&t[1].to_le_bytes());
                    raw.extend_from_slice(&t[2].to_le_bytes());
                }
            }
        }
    }
    gzip(&raw)
}

/// Decodes a gzip-compressed (paged or unpaged) `/Global/GeometryTable` (`RCGM` v1) stream.
pub fn decode_geometry_table(stream: &[u8]) -> Result<Vec<GeometryEntry>, WriteError> {
    let data = inflate_gzip_bounded(stream)?;
    let bad = |why: &str| WriteError::InvalidField("GeometryTable", why.to_string());
    if data.len() < 10 || &data[0..4] != GEOM_TABLE_MAGIC {
        return Err(bad("missing RCGM magic header"));
    }
    let version = u16::from_le_bytes([data[4], data[5]]);
    if version != GEOM_TABLE_VERSION {
        return Err(bad("unsupported GeometryTable version"));
    }
    let count = u32::from_le_bytes([data[6], data[7], data[8], data[9]]) as usize;
    let mut pos = 10usize;
    fn take<'a>(buf: &'a [u8], pos: &mut usize, n: usize) -> Result<&'a [u8], WriteError> {
        let end = pos.checked_add(n).ok_or_else(|| WriteError::InvalidField("GeometryTable", "offset overflow".to_string()))?;
        let slice = buf.get(*pos..end).ok_or_else(|| WriteError::InvalidField("GeometryTable", "unexpected EOF".to_string()))?;
        *pos = end;
        Ok(slice)
    }
    let read_f64 = |buf: &[u8], pos: &mut usize| -> Result<f64, WriteError> {
        Ok(f64::from_le_bytes(take(buf, pos, 8)?.try_into().map_err(|_| bad("f64"))?))
    };
    let read_u32 = |buf: &[u8], pos: &mut usize| -> Result<u32, WriteError> {
        Ok(u32::from_le_bytes(take(buf, pos, 4)?.try_into().map_err(|_| bad("u32"))?))
    };
    let read_str = |buf: &[u8], pos: &mut usize| -> Result<String, WriteError> {
        let len = u16::from_le_bytes(take(buf, pos, 2)?.try_into().map_err(|_| bad("str_len"))?) as usize;
        String::from_utf8(take(buf, pos, len)?.to_vec()).map_err(|_| bad("non-UTF8 id"))
    };

    let ensure_remaining = |buf: &[u8], pos: usize, items: usize, item_bytes: usize| -> Result<(), WriteError> {
        let needed = items.checked_mul(item_bytes).ok_or_else(|| bad("payload size overflow"))?;
        if buf.len().saturating_sub(pos) < needed {
            return Err(bad("unexpected EOF before declared payload"));
        }
        Ok(())
    };

    ensure_remaining(&data, pos, count, 6)?;
    let mut entries = Vec::with_capacity(count.min(4096));
    for _ in 0..count {
        let element_id = read_u32(&data, &mut pos)?;
        let has_mat = take(&data, &mut pos, 1)?[0];
        let material_id = match has_mat {
            0 => None,
            1 => Some(read_u32(&data, &mut pos)?),
            _ => return Err(bad("invalid material flag")),
        };
        let body_tag = take(&data, &mut pos, 1)?[0];
        let body = match body_tag {
            1 => {
                let solid_tag = take(&data, &mut pos, 1)?[0];
                let id = read_str(&data, &mut pos)?;
                let solid = match solid_tag {
                    1 => SolidPrimitive::Extrusion {
                        id,
                        width_m: read_f64(&data, &mut pos)? * METERS_PER_FOOT,
                        depth_m: read_f64(&data, &mut pos)? * METERS_PER_FOOT,
                        height_m: read_f64(&data, &mut pos)? * METERS_PER_FOOT,
                    },
                    2 => SolidPrimitive::Sweep {
                        id,
                        radius_m: read_f64(&data, &mut pos)? * METERS_PER_FOOT,
                        length_m: read_f64(&data, &mut pos)? * METERS_PER_FOOT,
                    },
                    3 => SolidPrimitive::Revolve {
                        id,
                        radius_m: read_f64(&data, &mut pos)? * METERS_PER_FOOT,
                        height_m: read_f64(&data, &mut pos)? * METERS_PER_FOOT,
                        angle_deg: read_f64(&data, &mut pos)?,
                    },
                    4 => SolidPrimitive::Blend {
                        id,
                        bottom_width_m: read_f64(&data, &mut pos)? * METERS_PER_FOOT,
                        top_width_m: read_f64(&data, &mut pos)? * METERS_PER_FOOT,
                        height_m: read_f64(&data, &mut pos)? * METERS_PER_FOOT,
                    },
                    _ => return Err(bad("unknown solid primitive tag")),
                };
                GeometryBody::Solid(solid)
            }
            2 => {
                let elevation_m = read_f64(&data, &mut pos)? * METERS_PER_FOOT;
                let outer_len = read_u32(&data, &mut pos)? as usize;
                if !(3..=MAX_LOOP_POINTS).contains(&outer_len) {
                    return Err(bad("outer loop point count out of bounds"));
                }
                ensure_remaining(&data, pos, outer_len, 16)?;
                let mut outer_m = Vec::with_capacity(outer_len);
                for _ in 0..outer_len {
                    outer_m.push([read_f64(&data, &mut pos)? * METERS_PER_FOOT, read_f64(&data, &mut pos)? * METERS_PER_FOOT]);
                }
                let void_count = read_u32(&data, &mut pos)? as usize;
                if void_count > MAX_LOOP_VOIDS {
                    return Err(bad("void loop count out of bounds"));
                }
                ensure_remaining(&data, pos, void_count, 4)?;
                let mut voids_m = Vec::with_capacity(void_count);
                for _ in 0..void_count {
                    let vlen = read_u32(&data, &mut pos)? as usize;
                    if !(3..=MAX_LOOP_POINTS).contains(&vlen) {
                        return Err(bad("void loop point count out of bounds"));
                    }
                    ensure_remaining(&data, pos, vlen, 16)?;
                    let mut vloop = Vec::with_capacity(vlen);
                    for _ in 0..vlen {
                        vloop.push([read_f64(&data, &mut pos)? * METERS_PER_FOOT, read_f64(&data, &mut pos)? * METERS_PER_FOOT]);
                    }
                    voids_m.push(vloop);
                }
                GeometryBody::SketchLoop { elevation_m, outer_m, voids_m }
            }
            3 => {
                let vcount = read_u32(&data, &mut pos)? as usize;
                if !(3..=MAX_MESH_VERTICES).contains(&vcount) {
                    return Err(bad("mesh vertex count out of bounds"));
                }
                ensure_remaining(&data, pos, vcount, 24)?;
                let mut vertices_m = Vec::with_capacity(vcount);
                for _ in 0..vcount {
                    vertices_m.push([
                        read_f64(&data, &mut pos)? * METERS_PER_FOOT,
                        read_f64(&data, &mut pos)? * METERS_PER_FOOT,
                        read_f64(&data, &mut pos)? * METERS_PER_FOOT,
                    ]);
                }
                let tcount = read_u32(&data, &mut pos)? as usize;
                if !(1..=MAX_MESH_TRIANGLES).contains(&tcount) {
                    return Err(bad("mesh triangle count out of bounds"));
                }
                ensure_remaining(&data, pos, tcount, 12)?;
                let mut triangles = Vec::with_capacity(tcount);
                for _ in 0..tcount {
                    triangles.push([read_u32(&data, &mut pos)?, read_u32(&data, &mut pos)?, read_u32(&data, &mut pos)?]);
                }
                GeometryBody::TriMesh { vertices_m, triangles }
            }
            _ => return Err(bad("unknown geometry body tag")),
        };
        let entry = GeometryEntry { element_id, material_id, body };
        entry.validate()?;
        entries.push(entry);
    }
    if pos != data.len() {
        return Err(bad("unexpected trailing bytes after GeometryTable entries"));
    }
    Ok(entries)
}

/// Revit Type Catalog parameter data type (`ParamName##TYPE##UNITS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TypeCatalogParamType {
    Length,
    Area,
    Volume,
    Angle,
    Force,
    Currency,
    Number,
    Integer,
    Other,
}

impl TypeCatalogParamType {
    pub fn as_revit_token(self) -> &'static str {
        match self {
            Self::Length => "LENGTH",
            Self::Area => "AREA",
            Self::Volume => "VOLUME",
            Self::Angle => "ANGLE",
            Self::Force => "FORCE",
            Self::Currency => "CURRENCY",
            Self::Number => "NUMBER",
            Self::Integer => "INTEGER",
            Self::Other => "OTHER",
        }
    }

    pub fn from_revit_token(token: &str) -> Option<Self> {
        match token {
            "LENGTH" => Some(Self::Length),
            "AREA" => Some(Self::Area),
            "VOLUME" => Some(Self::Volume),
            "ANGLE" => Some(Self::Angle),
            "FORCE" => Some(Self::Force),
            "CURRENCY" => Some(Self::Currency),
            "NUMBER" => Some(Self::Number),
            "INTEGER" => Some(Self::Integer),
            "OTHER" => Some(Self::Other),
            _ => None,
        }
    }
}

/// Column definition in a Revit Family Type Catalog (`ParamName##TYPE##UNITS`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeCatalogColumn {
    pub name: String,
    pub param_type: TypeCatalogParamType,
    /// Unit token (e.g., `MILLIMETERS`, `FEET`, `SQUARE_METERS`, `DEGREES`), or `None` for unitless (`OTHER`/`INTEGER`).
    pub units: Option<String>,
}

impl TypeCatalogColumn {
    pub fn new(name: impl Into<String>, param_type: TypeCatalogParamType, units: Option<&str>) -> Self {
        Self { name: name.into(), param_type, units: units.map(str::to_string) }
    }

    pub fn format_header(&self) -> String {
        let u = self.units.as_deref().unwrap_or("");
        format!("{}##{}##{u}", self.name, self.param_type.as_revit_token())
    }
}

/// One family type row in a `FamilyTypeCatalog`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeCatalogRow {
    pub type_name: String,
    pub values: Vec<String>,
}

/// Revit Family Type Catalog (`.txt` companion CSV & embedded `/Global/FamilyTypeCatalog` stream).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FamilyTypeCatalog {
    pub columns: Vec<TypeCatalogColumn>,
    pub rows: Vec<TypeCatalogRow>,
}

impl FamilyTypeCatalog {
    pub fn validate(&self) -> Result<(), WriteError> {
        if self.columns.is_empty() {
            return Err(WriteError::EmptyField("type_catalog.columns"));
        }
        if self.rows.is_empty() {
            return Err(WriteError::EmptyField("type_catalog.rows"));
        }
        let mut seen_cols = BTreeSet::new();
        for col in &self.columns {
            let trimmed = col.name.trim();
            if trimmed.is_empty()
                || col.name.contains("##")
                || col.name.contains(',')
                || col.name.contains('"')
                || col.name.contains('\r')
                || col.name.contains('\n')
                || col.name.contains('\0')
            {
                return Err(WriteError::InvalidField(
                    "type_catalog.column.name",
                    "invalid column name (must not be empty or contain ##, comma, quote, CR, LF, or NUL)".to_string(),
                ));
            }
            if !seen_cols.insert(trimmed.to_string()) {
                return Err(WriteError::InvalidField("type_catalog.column.name", format!("duplicate column `{trimmed}`")));
            }
            if let Some(ref u) = col.units
                && (u.contains("##") || u.contains(',') || u.contains('"') || u.contains('\r') || u.contains('\n') || u.contains('\0'))
            {
                return Err(WriteError::InvalidField("type_catalog.column.units", "invalid unit token".to_string()));
            }
        }
        let mut seen_types = BTreeSet::new();
        for row in &self.rows {
            let trimmed = row.type_name.trim();
            if trimmed.is_empty() || row.type_name.contains('\r') || row.type_name.contains('\n') || row.type_name.contains('\0') {
                return Err(WriteError::InvalidField("type_catalog.row.type_name", "invalid type name".to_string()));
            }
            if !seen_types.insert(trimmed.to_string()) {
                return Err(WriteError::InvalidField("type_catalog.row.type_name", format!("duplicate type `{trimmed}`")));
            }
            if row.values.len() != self.columns.len() {
                return Err(WriteError::InvalidField(
                    "type_catalog.row.values",
                    format!("row `{trimmed}` has {} values, expected {}", row.values.len(), self.columns.len()),
                ));
            }
            for v in &row.values {
                if v.contains('\r') || v.contains('\n') || v.contains('\0') {
                    return Err(WriteError::InvalidField("type_catalog.row.value", "must not contain CR, LF, or NUL".to_string()));
                }
            }
        }
        Ok(())
    }

    /// Encodes this catalog into standard Revit Type Catalog CSV text (`\r\n` terminated, RFC-4180 quoting).
    pub fn to_csv(&self) -> Result<String, WriteError> {
        self.validate()?;
        let mut out = String::new();
        // Leading empty column is the Revit type-name column.
        for col in &self.columns {
            out.push(',');
            out.push_str(&col.format_header());
        }
        out.push_str("\r\n");
        for row in &self.rows {
            out.push_str(&csv_quote(&row.type_name));
            for val in &row.values {
                out.push(',');
                out.push_str(&csv_quote(val));
            }
            out.push_str("\r\n");
        }
        Ok(out)
    }

    /// Writes a standalone companion `.txt` Revit Family Type Catalog atomically
    /// (same-directory temp file + `sync_all` + `rename`).
    pub fn write_txt_to_path(&self, path: &Path) -> Result<usize, WriteError> {
        let csv = self.to_csv()?;
        write_bytes_atomically(path, csv.as_bytes())
    }
}

fn csv_quote(field: &str) -> String {
    if field.contains(',') || field.contains('"') { format!("\"{}\"", field.replace('"', "\"\"")) } else { field.to_string() }
}

fn parse_csv_line(line: &str) -> Result<Vec<String>, WriteError> {
    let mut fields = Vec::new();
    let mut cur = String::new();
    let mut chars = line.chars().peekable();
    let mut in_quotes = false;
    let mut just_closed_quote = false;
    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    cur.push('"');
                } else {
                    in_quotes = false;
                    just_closed_quote = true;
                }
            } else {
                cur.push(ch);
            }
        } else if just_closed_quote {
            if ch == ',' {
                fields.push(std::mem::take(&mut cur));
                just_closed_quote = false;
            } else {
                return Err(WriteError::InvalidField(
                    "FamilyTypeCatalog",
                    "unexpected character after closing quote in CSV field".to_string(),
                ));
            }
        } else if ch == '"' {
            if cur.is_empty() {
                in_quotes = true;
            } else {
                return Err(WriteError::InvalidField("FamilyTypeCatalog", "unescaped quote inside unquoted CSV field".to_string()));
            }
        } else if ch == ',' {
            fields.push(std::mem::take(&mut cur));
        } else {
            cur.push(ch);
        }
    }
    if in_quotes {
        return Err(WriteError::InvalidField("FamilyTypeCatalog", "unterminated quoted CSV field".to_string()));
    }
    fields.push(cur);
    Ok(fields)
}

/// Decodes standard Revit Type Catalog CSV text back into a validated `FamilyTypeCatalog`.
pub fn decode_type_catalog_csv(csv: &str) -> Result<FamilyTypeCatalog, WriteError> {
    let mut lines = csv.lines().filter(|l| !l.trim().is_empty());
    let header_line = lines.next().ok_or(WriteError::EmptyField("FamilyTypeCatalog"))?;
    let header_fields = parse_csv_line(header_line)?;
    if header_fields.len() < 2 || !header_fields[0].trim().is_empty() {
        return Err(WriteError::InvalidField(
            "FamilyTypeCatalog",
            "header must start with empty type-name column followed by Param##TYPE##UNITS columns".to_string(),
        ));
    }
    let mut columns = Vec::with_capacity(header_fields.len() - 1);
    for raw_col in &header_fields[1..] {
        let parts: Vec<&str> = raw_col.split("##").collect();
        if parts.len() != 3 {
            return Err(WriteError::InvalidField("FamilyTypeCatalog", format!("column `{raw_col}` must follow ParamName##TYPE##UNITS")));
        }
        let param_type = TypeCatalogParamType::from_revit_token(parts[1])
            .ok_or_else(|| WriteError::InvalidField("FamilyTypeCatalog", format!("unknown parameter type `{}`", parts[1])))?;
        let units = if parts[2].is_empty() { None } else { Some(parts[2].to_string()) };
        columns.push(TypeCatalogColumn { name: parts[0].to_string(), param_type, units });
    }
    let mut rows = Vec::new();
    for line in lines {
        let fields = parse_csv_line(line)?;
        if fields.len() != columns.len() + 1 {
            return Err(WriteError::InvalidField(
                "FamilyTypeCatalog",
                format!("row has {} columns, expected {}", fields.len(), columns.len() + 1),
            ));
        }
        rows.push(TypeCatalogRow { type_name: fields[0].clone(), values: fields[1..].to_vec() });
    }
    let catalog = FamilyTypeCatalog { columns, rows };
    catalog.validate()?;
    Ok(catalog)
}

/// Encodes a `FamilyTypeCatalog` into a gzip-compressed `/Global/FamilyTypeCatalog` stream.
pub fn encode_type_catalog_stream(catalog: &FamilyTypeCatalog) -> Result<Vec<u8>, WriteError> {
    let csv = catalog.to_csv()?;
    gzip(csv.as_bytes())
}

/// Decodes a gzip-compressed (paged or unpaged) `/Global/FamilyTypeCatalog` stream.
pub fn decode_type_catalog_stream(stream: &[u8]) -> Result<FamilyTypeCatalog, WriteError> {
    let data = inflate_gzip_bounded(stream)?;
    let text =
        String::from_utf8(data).map_err(|_| WriteError::InvalidField("FamilyTypeCatalog", "stream is not valid UTF-8".to_string()))?;
    decode_type_catalog_csv(&text)
}

/// Project Atom metadata written into `/ProjectInformation` (DEFLATE ZIP) for `.rvt` projects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectAtomSpec {
    pub title: String,
    pub updated: String,
    pub product_version: String,
    pub categories: Vec<String>,
}

impl ProjectAtomSpec {
    pub fn validate(&self) -> Result<(), WriteError> {
        if self.title.trim().is_empty() {
            return Err(WriteError::EmptyField("project_atom.title"));
        }
        check_xml10_text(&self.title, "project_atom.title")?;
        if self.updated.trim().is_empty() {
            return Err(WriteError::EmptyField("project_atom.updated"));
        }
        check_xml10_text(&self.updated, "project_atom.updated")?;
        if self.product_version.trim().is_empty() {
            return Err(WriteError::EmptyField("project_atom.product_version"));
        }
        check_xml10_text(&self.product_version, "project_atom.product_version")?;
        for cat in &self.categories {
            if cat.trim().is_empty() {
                return Err(WriteError::EmptyField("project_atom.category"));
            }
            check_xml10_text(cat, "project_atom.category")?;
        }
        Ok(())
    }

    pub fn to_xml(&self) -> Result<Vec<u8>, WriteError> {
        self.validate()?;
        let mut xml = String::new();
        xml.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\r\n");
        xml.push_str("<entry xmlns=\"http://www.w3.org/2005/Atom\" xmlns:A=\"urn:revcraft:partatom\">\r\n");
        xml.push_str(&format!("  <title>{}</title>\r\n", xml_escape_attr(&self.title)));
        xml.push_str(&format!("  <updated>{}</updated>\r\n", xml_escape_attr(&self.updated)));
        xml.push_str(&format!("  <A:product-version>{}</A:product-version>\r\n", xml_escape_attr(&self.product_version)));
        for cat in &self.categories {
            xml.push_str(&format!("  <category term=\"{}\"/>\r\n", xml_escape_attr(cat)));
        }
        xml.push_str("</entry>\r\n");
        Ok(xml.into_bytes())
    }
}

/// Clean-room single-entry DEFLATE ZIP writer for `/ProjectInformation` (readable by `bimcraft-rvt::Revit::document_atom`).
pub fn encode_project_information_zip(atom_xml: &[u8]) -> Result<Vec<u8>, WriteError> {
    let entry_name = b"project_information.xml";
    let mut crc = Crc::new();
    crc.update(atom_xml);
    let crc32 = crc.sum();

    let mut deflated = Vec::new();
    {
        let mut enc = DeflateEncoder::new(&mut deflated, Compression::default());
        enc.write_all(atom_xml)?;
        enc.finish()?;
    }

    let comp_len = u32::try_from(deflated.len())
        .map_err(|_| WriteError::InvalidField("ProjectInformation", "compressed payload exceeds u32::MAX".to_string()))?;
    let uncomp_len = u32::try_from(atom_xml.len())
        .map_err(|_| WriteError::InvalidField("ProjectInformation", "uncompressed payload exceeds u32::MAX".to_string()))?;
    let name_len = entry_name.len() as u16;

    let mut out = Vec::with_capacity(30 + entry_name.len() + deflated.len() + 46 + entry_name.len() + 22);
    // Local file header (PK\x03\x04)
    out.extend_from_slice(b"PK\x03\x04");
    out.extend_from_slice(&20u16.to_le_bytes()); // version needed: 2.0
    out.extend_from_slice(&0u16.to_le_bytes()); // flags
    out.extend_from_slice(&8u16.to_le_bytes()); // method: DEFLATE
    out.extend_from_slice(&0u16.to_le_bytes()); // mod time
    out.extend_from_slice(&0u16.to_le_bytes()); // mod date
    out.extend_from_slice(&crc32.to_le_bytes());
    out.extend_from_slice(&comp_len.to_le_bytes());
    out.extend_from_slice(&uncomp_len.to_le_bytes());
    out.extend_from_slice(&name_len.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // extra len
    out.extend_from_slice(entry_name);
    out.extend_from_slice(&deflated);

    // Central directory header (PK\x01\x02)
    let cd_offset = u32::try_from(out.len())
        .map_err(|_| WriteError::InvalidField("ProjectInformation", "ZIP central directory offset exceeds u32::MAX".to_string()))?;
    out.extend_from_slice(b"PK\x01\x02");
    out.extend_from_slice(&20u16.to_le_bytes()); // version made by
    out.extend_from_slice(&20u16.to_le_bytes()); // version needed
    out.extend_from_slice(&0u16.to_le_bytes()); // flags
    out.extend_from_slice(&8u16.to_le_bytes()); // method: DEFLATE
    out.extend_from_slice(&0u16.to_le_bytes()); // mod time
    out.extend_from_slice(&0u16.to_le_bytes()); // mod date
    out.extend_from_slice(&crc32.to_le_bytes());
    out.extend_from_slice(&comp_len.to_le_bytes());
    out.extend_from_slice(&uncomp_len.to_le_bytes());
    out.extend_from_slice(&name_len.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // extra len
    out.extend_from_slice(&0u16.to_le_bytes()); // comment len
    out.extend_from_slice(&0u16.to_le_bytes()); // disk start
    out.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
    out.extend_from_slice(&0u32.to_le_bytes()); // external attrs
    out.extend_from_slice(&0u32.to_le_bytes()); // local header offset
    out.extend_from_slice(entry_name);
    let cd_end = u32::try_from(out.len())
        .map_err(|_| WriteError::InvalidField("ProjectInformation", "ZIP central directory size exceeds u32::MAX".to_string()))?;
    let cd_size = cd_end
        .checked_sub(cd_offset)
        .ok_or_else(|| WriteError::InvalidField("ProjectInformation", "ZIP central directory size underflow".to_string()))?;

    // End of central directory record (PK\x05\x06)
    out.extend_from_slice(b"PK\x05\x06");
    out.extend_from_slice(&0u16.to_le_bytes()); // disk number
    out.extend_from_slice(&0u16.to_le_bytes()); // cd start disk
    out.extend_from_slice(&1u16.to_le_bytes()); // entries on disk
    out.extend_from_slice(&1u16.to_le_bytes()); // total entries
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // comment len
    Ok(out)
}
