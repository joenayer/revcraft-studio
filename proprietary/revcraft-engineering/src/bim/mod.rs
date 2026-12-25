//! Layer 1: Clean-room Autodesk Revit (`Autodesk.Revit.DB`) BIM Domain Model.
//! Covers Datum, Architectural, Structural, MEP, Parametric Families, Phases,
//! Worksets, Views, Schedules, Sheets, and watertight 3D geometry generation.

pub mod analysis;
pub mod bbs;
pub mod bem;
pub mod formula;
pub mod mep_network;
pub mod schedule4d;
pub mod structural_code;

use crate::geom::{
    Aabb3, ColorRgb, CurtainSystemSpec, GridLayout, LengthUnit, MultiStairSpec, PolyMesh, StairTopology, Vec2, Vec3, WallCurve,
    WallOpeningCutout, build_curtain_system, build_multi_story_stair, polygon_area_2d, polygon_perimeter_2d,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Stable 64-bit Revit-style ElementId.
pub type ElementId = u64;

/// Built-in Revit-parity discipline & element categories.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Category {
    Levels,
    Grids,
    ReferencePlanes,
    Walls,
    CurtainWalls,
    Doors,
    Windows,
    Floors,
    Roofs,
    Ceilings,
    Stairs,
    Railings,
    Ramps,
    Rooms,
    StructuralColumns,
    StructuralFraming,
    StructuralFoundations,
    Rebar,
    Ducts,
    Pipes,
    Conduits,
    CableTrays,
    MepEquipment,
    GenericModels,
}

impl Category {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Levels => "Levels",
            Self::Grids => "Grids",
            Self::ReferencePlanes => "Reference Planes",
            Self::Walls => "Walls",
            Self::CurtainWalls => "Curtain Walls",
            Self::Doors => "Doors",
            Self::Windows => "Windows",
            Self::Floors => "Floors",
            Self::Roofs => "Roofs",
            Self::Ceilings => "Ceilings",
            Self::Stairs => "Stairs",
            Self::Railings => "Railings",
            Self::Ramps => "Ramps",
            Self::Rooms => "Rooms",
            Self::StructuralColumns => "Structural Columns",
            Self::StructuralFraming => "Structural Framing",
            Self::StructuralFoundations => "Structural Foundations",
            Self::Rebar => "Structural Rebar",
            Self::Ducts => "Ducts",
            Self::Pipes => "Pipes",
            Self::Conduits => "Conduits",
            Self::CableTrays => "Cable Trays",
            Self::MepEquipment => "MEP Equipment",
            Self::GenericModels => "Generic Models",
        }
    }

    pub const fn default_color(self) -> ColorRgb {
        match self {
            Self::Walls => ColorRgb::new(0.86, 0.84, 0.80),
            Self::CurtainWalls => ColorRgb::rgba(0.55, 0.78, 0.92, 0.65),
            Self::Doors => ColorRgb::new(0.58, 0.36, 0.20),
            Self::Windows => ColorRgb::rgba(0.45, 0.75, 0.95, 0.55),
            Self::Floors => ColorRgb::new(0.72, 0.72, 0.74),
            Self::Roofs => ColorRgb::new(0.42, 0.32, 0.28),
            Self::Ceilings => ColorRgb::new(0.95, 0.95, 0.94),
            Self::Stairs | Self::Ramps => ColorRgb::new(0.68, 0.66, 0.62),
            Self::Railings => ColorRgb::new(0.30, 0.32, 0.36),
            Self::Rooms => ColorRgb::rgba(0.65, 0.88, 0.72, 0.25),
            Self::StructuralColumns | Self::StructuralFraming => ColorRgb::new(0.36, 0.44, 0.54),
            Self::StructuralFoundations => ColorRgb::new(0.52, 0.52, 0.54),
            Self::Rebar => ColorRgb::new(0.50, 0.25, 0.20),
            Self::Ducts => ColorRgb::new(0.28, 0.64, 0.82),
            Self::Pipes => ColorRgb::new(0.24, 0.70, 0.42),
            Self::Conduits | Self::CableTrays => ColorRgb::new(0.85, 0.62, 0.18),
            Self::MepEquipment => ColorRgb::new(0.35, 0.50, 0.65),
            _ => ColorRgb::new(0.75, 0.75, 0.75),
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "level" | "levels" => Some(Self::Levels),
            "grid" | "grids" => Some(Self::Grids),
            "wall" | "walls" => Some(Self::Walls),
            "curtainwall" | "curtain_wall" | "curtain walls" => Some(Self::CurtainWalls),
            "door" | "doors" => Some(Self::Doors),
            "window" | "windows" => Some(Self::Windows),
            "floor" | "floors" | "slab" | "slabs" => Some(Self::Floors),
            "roof" | "roofs" => Some(Self::Roofs),
            "ceiling" | "ceilings" => Some(Self::Ceilings),
            "stair" | "stairs" => Some(Self::Stairs),
            "railing" | "railings" => Some(Self::Railings),
            "ramp" | "ramps" => Some(Self::Ramps),
            "room" | "rooms" => Some(Self::Rooms),
            "column" | "columns" | "structural columns" => Some(Self::StructuralColumns),
            "beam" | "beams" | "framing" | "structural framing" => Some(Self::StructuralFraming),
            "foundation" | "foundations" | "footing" | "structural foundations" => Some(Self::StructuralFoundations),
            "rebar" | "structural rebar" => Some(Self::Rebar),
            "duct" | "ducts" => Some(Self::Ducts),
            "pipe" | "pipes" => Some(Self::Pipes),
            "conduit" | "conduits" => Some(Self::Conduits),
            "cabletray" | "cable_tray" | "cable trays" => Some(Self::CableTrays),
            "mep" | "equipment" | "mep equipment" => Some(Self::MepEquipment),
            _ => None,
        }
    }
}

/// Revit `CompoundStructure` layer function.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LayerFunction {
    Structure,
    Substrate,
    ThermalAir,
    Membrane,
    Finish1,
    Finish2,
}

/// Single material layer inside a compound wall, floor, roof, or ceiling assembly.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CompoundLayer {
    pub function: LayerFunction,
    pub material: String,
    pub thickness_m: f64,
    pub r_value: f64,
    pub unit_cost_per_m2: f64,
}

/// Multi-layer assembly (Revit `CompoundStructure`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CompoundAssembly {
    pub name: String,
    pub category: Category,
    pub fire_rating: String,
    pub layers: Vec<CompoundLayer>,
}

impl CompoundAssembly {
    pub fn total_thickness(&self) -> f64 {
        self.layers.iter().map(|l| l.thickness_m).sum()
    }

    pub fn total_r_value(&self) -> f64 {
        self.layers.iter().map(|l| l.r_value).sum()
    }

    pub fn unit_cost_per_m2(&self) -> f64 {
        self.layers.iter().map(|l| l.unit_cost_per_m2).sum()
    }
}

/// Typed BIM parameter value (Revit `StorageType`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ParamValue {
    Number(f64),
    Text(String),
    Bool(bool),
}

/// Parametric family definition (`.rfa` clean-room equivalent).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FamilyDef {
    pub name: String,
    pub category: Category,
    pub default_params: BTreeMap<String, f64>,
    pub formulas: BTreeMap<String, String>,
    pub text_params: BTreeMap<String, String>,
}

/// Datum Level (`Autodesk.Revit.DB.Level`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Level {
    pub id: ElementId,
    pub name: String,
    pub elevation_m: f64,
}

/// Datum Grid line (`Autodesk.Revit.DB.Grid`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GridLine {
    pub id: ElementId,
    pub name: String,
    pub start: Vec2,
    pub end: Vec2,
}

/// Architectural or Curtain Wall (`Autodesk.Revit.DB.Wall`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Wall {
    pub id: ElementId,
    pub name: String,
    pub mark: String,
    pub level: String,
    pub top_level: Option<String>,
    pub start: Vec2,
    pub end: Vec2,
    #[serde(default)]
    pub curve: WallCurve,
    pub height_m: f64,
    pub thickness_m: f64,
    pub assembly_type: String,
    pub is_curtain: bool,
    pub structural: bool,
    pub phase: String,
    pub workset: String,
    pub params: BTreeMap<String, ParamValue>,
}

impl Wall {
    pub fn length_m(&self) -> f64 {
        self.curve.length(self.start, self.end)
    }

    pub fn gross_area_m2(&self) -> f64 {
        self.length_m() * self.height_m
    }
}

/// Hosted Door (`FamilyInstance` in `OST_Doors`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Door {
    pub id: ElementId,
    pub name: String,
    pub mark: String,
    pub host_wall: String,
    pub offset_along_wall_m: f64,
    pub width_m: f64,
    pub height_m: f64,
    pub sill_m: f64,
    pub swing_left: bool,
    pub fire_rating: String,
    pub family_type: String,
    pub phase: String,
    pub params: BTreeMap<String, ParamValue>,
}

/// Hosted Window (`FamilyInstance` in `OST_Windows`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Window {
    pub id: ElementId,
    pub name: String,
    pub mark: String,
    pub host_wall: String,
    pub offset_along_wall_m: f64,
    pub width_m: f64,
    pub height_m: f64,
    pub sill_m: f64,
    pub u_value: f64,
    pub family_type: String,
    pub phase: String,
    pub params: BTreeMap<String, ParamValue>,
}

/// Floor / Structural Slab (`Autodesk.Revit.DB.Floor`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Floor {
    pub id: ElementId,
    pub name: String,
    pub level: String,
    pub boundary: Vec<Vec2>,
    pub thickness_m: f64,
    pub assembly_type: String,
    pub structural: bool,
    pub phase: String,
}

impl Floor {
    pub fn area_m2(&self) -> f64 {
        polygon_area_2d(&self.boundary)
    }
    pub fn volume_m3(&self) -> f64 {
        self.area_m2() * self.thickness_m
    }
}

/// Roof (`Autodesk.Revit.DB.FootPrintRoof`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Roof {
    pub id: ElementId,
    pub name: String,
    pub level: String,
    pub boundary: Vec<Vec2>,
    pub thickness_m: f64,
    pub slope_deg: f64,
    pub overhang_m: f64,
    pub assembly_type: String,
    pub phase: String,
}

/// Ceiling (`Autodesk.Revit.DB.Ceiling`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Ceiling {
    pub id: ElementId,
    pub name: String,
    pub level: String,
    pub boundary: Vec<Vec2>,
    pub height_offset_m: f64,
    pub thickness_m: f64,
    pub phase: String,
}

/// Architectural Stair (`Autodesk.Revit.DB.Architecture.Stairs`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Stair {
    pub id: ElementId,
    pub name: String,
    pub base_level: String,
    pub top_level: String,
    pub start: Vec2,
    pub end: Vec2,
    pub width_m: f64,
    pub risers: usize,
    pub phase: String,
    #[serde(default)]
    pub topology: StairTopology,
    #[serde(default = "default_one")]
    pub stories: usize,
    #[serde(default)]
    pub include_railings: bool,
}

fn default_one() -> usize {
    1
}

/// Parametric Curtain Wall / Sloped Glazing System (`IfcCurtainWall` / `IfcRoof(SLOPEDGLAZING)`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CurtainSystem {
    pub id: ElementId,
    pub name: String,
    pub level: String,
    pub start: Vec2,
    pub end: Vec2,
    pub height_m: f64,
    /// Tilt from vertical in degrees (`0.0` = vertical curtain wall, `1..=85` = sloped glazing).
    pub slope_deg: f64,
    pub u_spacing_m: f64,
    pub v_spacing_m: f64,
    pub mullion_width_m: f64,
    pub mullion_depth_m: f64,
    pub phase: String,
}

/// Room (`Autodesk.Revit.DB.Architecture.Room`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Room {
    pub id: ElementId,
    pub name: String,
    pub number: String,
    pub level: String,
    pub department: String,
    pub boundary: Vec<Vec2>,
    pub height_m: f64,
    pub phase: String,
}

impl Room {
    pub fn area_m2(&self) -> f64 {
        polygon_area_2d(&self.boundary)
    }
    pub fn perimeter_m(&self) -> f64 {
        polygon_perimeter_2d(&self.boundary)
    }
    pub fn volume_m3(&self) -> f64 {
        self.area_m2() * self.height_m
    }
    pub fn centroid(&self) -> Vec2 {
        if self.boundary.is_empty() {
            return Vec2::ZERO;
        }
        let n = self.boundary.len() as f64;
        let sum = self.boundary.iter().fold(Vec2::ZERO, |acc, &p| acc.plus(p));
        sum.scale(1.0 / n)
    }
}

/// Structural Column (`OST_StructuralColumns`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StructuralColumn {
    pub id: ElementId,
    pub name: String,
    pub mark: String,
    pub base_level: String,
    pub top_level: Option<String>,
    pub position: Vec2,
    pub width_m: f64,
    pub depth_m: f64,
    pub height_m: f64,
    pub circular: bool,
    pub material: String,
    pub phase: String,
}

/// Structural Beam / Framing (`OST_StructuralFraming`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StructuralBeam {
    pub id: ElementId,
    pub name: String,
    pub mark: String,
    pub level: String,
    pub start: Vec3,
    pub end: Vec3,
    pub width_m: f64,
    pub depth_m: f64,
    pub profile: String,
    pub material: String,
    pub phase: String,
}

/// Structural Foundation / Footing (`OST_StructuralFoundation`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Foundation {
    pub id: ElementId,
    pub name: String,
    pub level: String,
    pub position: Vec2,
    pub width_m: f64,
    pub length_m: f64,
    pub depth_m: f64,
    pub material: String,
    pub phase: String,
}

/// MEP System classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MepSystem {
    SupplyAir,
    ReturnAir,
    ExhaustAir,
    DomesticColdWater,
    DomesticHotWater,
    Sanitary,
    FireProtection,
    ElectricalPower,
    ElectricalLighting,
}

/// MEP Duct segment (`Autodesk.Revit.DB.Mechanical.Duct`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Duct {
    pub id: ElementId,
    pub name: String,
    pub level: String,
    pub system: MepSystem,
    pub start: Vec3,
    pub end: Vec3,
    pub width_m: f64,
    pub height_m: f64,
    pub airflow_lps: f64,
    pub phase: String,
}

/// MEP Pipe segment (`Autodesk.Revit.DB.Plumbing.Pipe`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pipe {
    pub id: ElementId,
    pub name: String,
    pub level: String,
    pub system: MepSystem,
    pub start: Vec3,
    pub end: Vec3,
    pub diameter_m: f64,
    pub flow_lps: f64,
    pub phase: String,
}

/// Generic parametric `FamilyInstance` (equipment, furniture, fixtures, custom `.rfa`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FamilyInstance {
    pub id: ElementId,
    pub name: String,
    pub family: String,
    pub category: Category,
    pub level: String,
    pub position: Vec3,
    pub rotation_deg: f64,
    pub resolved_params: BTreeMap<String, f64>,
    pub phase: String,
}

/// ISO 16739-1:2024 `IFCPROJECTEDCRS` + `IFCMAPCONVERSION` georeferencing definition.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MapConversion {
    pub crs_name: String,
    pub geodetic_datum: String,
    pub vertical_datum: String,
    pub map_projection: String,
    pub map_zone: String,
    pub eastings: f64,
    pub northings: f64,
    pub orthogonal_height: f64,
    pub x_axis_abscissa: f64,
    pub x_axis_ordinate: f64,
    pub scale: f64,
}

impl Default for MapConversion {
    fn default() -> Self {
        Self {
            crs_name: "EPSG:32618".into(),
            geodetic_datum: "WGS84".into(),
            vertical_datum: "NAVD88".into(),
            map_projection: "UTM".into(),
            map_zone: "18N".into(),
            eastings: 0.0,
            northings: 0.0,
            orthogonal_height: 0.0,
            x_axis_abscissa: 1.0,
            x_axis_ordinate: 0.0,
            scale: 1.0,
        }
    }
}

/// `IfcAlignmentHorizontalSegmentTypeEnum` supported segment kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HorizontalSegmentKind {
    Line,
    CircularArc,
    Clothoid,
}

impl HorizontalSegmentKind {
    pub const fn step_enum(self) -> &'static str {
        match self {
            Self::Line => ".LINE.",
            Self::CircularArc => ".CIRCULARARC.",
            Self::Clothoid => ".CLOTHOID.",
        }
    }

    pub fn parse_step(s: &str) -> Self {
        match s.trim().trim_matches('.').to_ascii_uppercase().as_str() {
            "CIRCULARARC" => Self::CircularArc,
            "CLOTHOID" => Self::Clothoid,
            _ => Self::Line,
        }
    }
}

/// Single horizontal alignment segment (`IFCALIGNMENTHORIZONTALSEGMENT`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HorizontalAlignmentSegment {
    pub start_point: Vec2,
    pub start_direction_rad: f64,
    /// Signed start radius (`+` CCW/left, `-` CW/right, `0.0` = straight/infinite).
    pub start_radius_m: f64,
    /// Signed end radius (`+` CCW/left, `-` CW/right, `0.0` = straight/infinite).
    pub end_radius_m: f64,
    pub length_m: f64,
    pub kind: HorizontalSegmentKind,
}

/// `IfcAlignmentVerticalSegmentTypeEnum` supported segment kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum VerticalSegmentKind {
    ConstantGradient,
    ParabolicArc,
}

impl VerticalSegmentKind {
    pub const fn step_enum(self) -> &'static str {
        match self {
            Self::ConstantGradient => ".CONSTANTGRADIENT.",
            Self::ParabolicArc => ".PARABOLICARC.",
        }
    }

    pub fn parse_step(s: &str) -> Self {
        match s.trim().trim_matches('.').to_ascii_uppercase().as_str() {
            "PARABOLICARC" => Self::ParabolicArc,
            _ => Self::ConstantGradient,
        }
    }
}

/// Single vertical alignment segment (`IFCALIGNMENTVERTICALSEGMENT`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VerticalAlignmentSegment {
    pub start_dist_along_m: f64,
    pub horizontal_length_m: f64,
    pub start_height_m: f64,
    pub start_gradient: f64,
    pub end_gradient: f64,
    pub radius_m: Option<f64>,
    pub kind: VerticalSegmentKind,
}

/// ISO 16739-1:2024 `IFCALIGNMENT` with horizontal & vertical layouts and Fresnel clothoid evaluation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Alignment {
    pub id: ElementId,
    pub name: String,
    pub horizontal: Vec<HorizontalAlignmentSegment>,
    pub vertical: Vec<VerticalAlignmentSegment>,
}

impl Alignment {
    /// Evaluates station `s_m` along the alignment into `(3D position, 3D unit tangent)`.
    pub fn evaluate_station(&self, s_m: f64) -> Option<(Vec3, Vec3)> {
        if !s_m.is_finite() || s_m < 0.0 || self.horizontal.is_empty() {
            return None;
        }
        let mut accum = 0.0_f64;
        let mut h_eval = None;
        for seg in &self.horizontal {
            let seg_len = if seg.length_m.is_finite() { seg.length_m.max(0.0) } else { 0.0 };
            if s_m <= accum + seg_len + 1e-9 || seg_len <= 0.0 {
                let local_s = (s_m - accum).clamp(0.0, seg_len);
                h_eval = Some(eval_horizontal_segment(seg, local_s));
                break;
            }
            accum += seg_len;
        }
        let (x, y, theta) = h_eval.or_else(|| {
            self.horizontal.last().map(|seg| {
                let seg_len = if seg.length_m.is_finite() { seg.length_m.max(0.0) } else { 0.0 };
                eval_horizontal_segment(seg, seg_len)
            })
        })?;

        let (z, grade) = self.evaluate_vertical(s_m);
        let inv_n = 1.0 / (1.0 + grade * grade).sqrt();
        let tangent = Vec3::new(theta.cos() * inv_n, theta.sin() * inv_n, grade * inv_n);
        Some((Vec3::new(x, y, z), tangent))
    }

    fn evaluate_vertical(&self, s_m: f64) -> (f64, f64) {
        for seg in &self.vertical {
            let hlen = if seg.horizontal_length_m.is_finite() { seg.horizontal_length_m.max(0.0) } else { 0.0 };
            let end_s = seg.start_dist_along_m + hlen;
            if s_m >= seg.start_dist_along_m - 1e-9 && s_m <= end_s + 1e-9 {
                let ds = (s_m - seg.start_dist_along_m).clamp(0.0, hlen);
                return match seg.kind {
                    VerticalSegmentKind::ConstantGradient => (seg.start_height_m + seg.start_gradient * ds, seg.start_gradient),
                    VerticalSegmentKind::ParabolicArc => {
                        let l = hlen.max(1e-9);
                        let dg = (seg.end_gradient - seg.start_gradient) / l;
                        let z = seg.start_height_m + seg.start_gradient * ds + 0.5 * dg * ds * ds;
                        let g = seg.start_gradient + dg * ds;
                        (z, g)
                    }
                };
            }
        }
        (0.0, 0.0)
    }
}

/// Evaluates a horizontal alignment segment at local arc length `s` (`0 <= s <= length_m`),
/// returning `(x, y, tangent_angle_rad)`.
pub fn eval_horizontal_segment(seg: &HorizontalAlignmentSegment, s: f64) -> (f64, f64, f64) {
    let x0 = seg.start_point.x;
    let y0 = seg.start_point.y;
    let th0 = seg.start_direction_rad;
    let s = if s.is_finite() { s.max(0.0) } else { 0.0 };
    match seg.kind {
        HorizontalSegmentKind::Line => (x0 + s * th0.cos(), y0 + s * th0.sin(), th0),
        HorizontalSegmentKind::CircularArc => {
            let r = seg.start_radius_m;
            if r.abs() < 1e-9 {
                return (x0 + s * th0.cos(), y0 + s * th0.sin(), th0);
            }
            let dth = s / r;
            let th = th0 + dth;
            let dx = r * (th.sin() - th0.sin());
            let dy = -r * (th.cos() - th0.cos());
            (x0 + dx, y0 + dy, th)
        }
        HorizontalSegmentKind::Clothoid => {
            let k0 = if seg.start_radius_m.abs() > 1e-9 { 1.0 / seg.start_radius_m } else { 0.0 };
            let k1 = if seg.end_radius_m.abs() > 1e-9 { 1.0 / seg.end_radius_m } else { 0.0 };
            let l = seg.length_m.max(1e-9);
            let c = (k1 - k0) / l;
            if c.abs() < 1e-12 {
                // Degenerate clothoid: exact circular arc if k0 != 0, else straight line
                if k0.abs() > 1e-12 {
                    let r = 1.0 / k0;
                    let th = th0 + k0 * s;
                    let dx = r * (th.sin() - th0.sin());
                    let dy = -r * (th.cos() - th0.cos());
                    return (x0 + dx, y0 + dy, th);
                }
                return (x0 + s * th0.cos(), y0 + s * th0.sin(), th0);
            }
            // Composite 16-point Gauss-Legendre quadrature over [0, s] (exact to <1e-12 m at any spiral angle)
            let dth_est = (k0 * s).abs() + 0.5 * (c * s * s).abs();
            let n_sub = ((dth_est / 0.5).ceil() as usize).clamp(1, 64);
            let h = s / (n_sub as f64);
            let mut gx = x0;
            let mut gy = y0;
            for sub in 0..n_sub {
                let a = (sub as f64) * h;
                let mid = a + 0.5 * h;
                let half = 0.5 * h;
                for &(xi, wi) in &GAUSS_LEGENDRE_16 {
                    let u = mid + half * xi;
                    let th_u = th0 + k0 * u + 0.5 * c * u * u;
                    let (su, cu) = th_u.sin_cos();
                    gx += half * wi * cu;
                    gy += half * wi * su;
                }
            }
            let th = th0 + k0 * s + 0.5 * c * s * s;
            (gx, gy, th)
        }
    }
}

/// 16-point Gauss–Legendre nodes and weights on `[-1, 1]` for exact Fresnel clothoid integration.
const GAUSS_LEGENDRE_16: [(f64, f64); 16] = [
    (-0.989_400_934_991_649_9, 0.027_152_459_411_754_095),
    (-0.944_575_023_073_232_6, 0.062_253_523_938_647_894),
    (-0.865_631_202_387_831_8, 0.095_158_511_682_492_78),
    (-0.755_404_408_355_003_1, 0.124_628_971_255_533_87),
    (-0.617_876_244_402_643_8, 0.149_595_988_816_576_73),
    (-0.458_016_777_657_227_37, 0.169_156_519_395_002_54),
    (-0.281_603_550_779_258_9, 0.182_603_415_044_923_59),
    (-0.095_012_509_837_637_44, 0.189_450_610_455_068_5),
    (0.095_012_509_837_637_44, 0.189_450_610_455_068_5),
    (0.281_603_550_779_258_9, 0.182_603_415_044_923_59),
    (0.458_016_777_657_227_37, 0.169_156_519_395_002_54),
    (0.617_876_244_402_643_8, 0.149_595_988_816_576_73),
    (0.755_404_408_355_003_1, 0.124_628_971_255_533_87),
    (0.865_631_202_387_831_8, 0.095_158_511_682_492_78),
    (0.944_575_023_073_232_6, 0.062_253_523_938_647_894),
    (0.989_400_934_991_649_9, 0.027_152_459_411_754_095),
];

/// ISO 16739-1:2024 `IFCLINEARPLACEMENT` reference along an `Alignment`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LinearPlacement {
    pub alignment_name: String,
    pub distance_along_m: f64,
    pub offset_lateral_m: f64,
    pub offset_vertical_m: f64,
    pub offset_longitudinal_m: f64,
}

/// ISO 16739-1:2024 14-slot `IFCREINFORCINGBAR` entity.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReinforcingBar {
    pub id: ElementId,
    pub name: String,
    pub level: String,
    pub tag: String,
    pub steel_grade: String,
    pub nominal_diameter_mm: f64,
    pub cross_section_area_mm2: f64,
    pub bar_length_mm: f64,
    pub predefined_type: String,
    pub bar_surface: String,
    #[serde(default)]
    pub linear_placement: Option<LinearPlacement>,
}

/// Named BIM View (`FloorPlan`, `Section`, `Elevation`, `ThreeD`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ViewDef {
    pub name: String,
    pub kind: String,
    pub level: Option<String>,
    pub cut_height_m: f64,
    pub scale: u32,
}

/// Named Drawing Sheet (`ARCH D`, `ISO A1`, etc.).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SheetDef {
    pub number: String,
    pub title: String,
    pub size: String,
    pub views: Vec<String>,
}

/// Complete, serializable, Copy-on-Write friendly BIM Model (`Autodesk.Revit.DB.Document`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BimModel {
    pub project_name: String,
    pub project_number: String,
    pub unit: LengthUnit,
    pub active_phase: String,
    pub next_id: ElementId,
    pub assemblies: BTreeMap<String, CompoundAssembly>,
    pub families: BTreeMap<String, FamilyDef>,
    pub levels: BTreeMap<String, Level>,
    pub grids: BTreeMap<String, GridLine>,
    pub walls: BTreeMap<String, Wall>,
    pub doors: BTreeMap<String, Door>,
    pub windows: BTreeMap<String, Window>,
    pub floors: BTreeMap<String, Floor>,
    pub roofs: BTreeMap<String, Roof>,
    pub ceilings: BTreeMap<String, Ceiling>,
    #[serde(default)]
    pub curtain_systems: BTreeMap<String, CurtainSystem>,
    pub stairs: BTreeMap<String, Stair>,
    pub rooms: BTreeMap<String, Room>,
    pub columns: BTreeMap<String, StructuralColumn>,
    pub beams: BTreeMap<String, StructuralBeam>,
    pub foundations: BTreeMap<String, Foundation>,
    pub ducts: BTreeMap<String, Duct>,
    pub pipes: BTreeMap<String, Pipe>,
    #[serde(default)]
    pub map_conversion: Option<MapConversion>,
    #[serde(default)]
    pub alignments: BTreeMap<String, Alignment>,
    #[serde(default)]
    pub rebars: BTreeMap<String, ReinforcingBar>,
    pub instances: BTreeMap<String, FamilyInstance>,
    pub views: BTreeMap<String, ViewDef>,
    pub sheets: BTreeMap<String, SheetDef>,
}

impl Default for BimModel {
    fn default() -> Self {
        Self::new("Untitled Project")
    }
}

impl BimModel {
    pub fn new(project_name: &str) -> Self {
        let mut assemblies = BTreeMap::new();
        assemblies.insert(
            "Ext_Brick_300".to_string(),
            CompoundAssembly {
                name: "Ext_Brick_300".to_string(),
                category: Category::Walls,
                fire_rating: "2HR".to_string(),
                layers: vec![
                    CompoundLayer {
                        function: LayerFunction::Finish1,
                        material: "Brick Common".to_string(),
                        thickness_m: 0.100,
                        r_value: 0.14,
                        unit_cost_per_m2: 95.0,
                    },
                    CompoundLayer {
                        function: LayerFunction::ThermalAir,
                        material: "Rigid Insulation".to_string(),
                        thickness_m: 0.060,
                        r_value: 2.10,
                        unit_cost_per_m2: 28.0,
                    },
                    CompoundLayer {
                        function: LayerFunction::Structure,
                        material: "CMU Concrete Block".to_string(),
                        thickness_m: 0.125,
                        r_value: 0.22,
                        unit_cost_per_m2: 65.0,
                    },
                    CompoundLayer {
                        function: LayerFunction::Finish2,
                        material: "Gypsum Wall Board".to_string(),
                        thickness_m: 0.015,
                        r_value: 0.08,
                        unit_cost_per_m2: 18.0,
                    },
                ],
            },
        );
        assemblies.insert(
            "Int_Partition_120".to_string(),
            CompoundAssembly {
                name: "Int_Partition_120".to_string(),
                category: Category::Walls,
                fire_rating: "1HR".to_string(),
                layers: vec![
                    CompoundLayer {
                        function: LayerFunction::Finish1,
                        material: "Gypsum Wall Board".to_string(),
                        thickness_m: 0.015,
                        r_value: 0.08,
                        unit_cost_per_m2: 18.0,
                    },
                    CompoundLayer {
                        function: LayerFunction::Structure,
                        material: "Metal Stud 90mm".to_string(),
                        thickness_m: 0.090,
                        r_value: 1.20,
                        unit_cost_per_m2: 35.0,
                    },
                    CompoundLayer {
                        function: LayerFunction::Finish2,
                        material: "Gypsum Wall Board".to_string(),
                        thickness_m: 0.015,
                        r_value: 0.08,
                        unit_cost_per_m2: 18.0,
                    },
                ],
            },
        );
        assemblies.insert(
            "Slab_Concrete_200".to_string(),
            CompoundAssembly {
                name: "Slab_Concrete_200".to_string(),
                category: Category::Floors,
                fire_rating: "2HR".to_string(),
                layers: vec![CompoundLayer {
                    function: LayerFunction::Structure,
                    material: "Cast-in-Place Concrete".to_string(),
                    thickness_m: 0.200,
                    r_value: 0.16,
                    unit_cost_per_m2: 140.0,
                }],
            },
        );

        Self {
            project_name: project_name.to_string(),
            project_number: "RC-001".to_string(),
            unit: LengthUnit::M,
            active_phase: "New Construction".to_string(),
            next_id: 1001,
            assemblies,
            families: BTreeMap::new(),
            levels: BTreeMap::new(),
            grids: BTreeMap::new(),
            walls: BTreeMap::new(),
            doors: BTreeMap::new(),
            windows: BTreeMap::new(),
            floors: BTreeMap::new(),
            roofs: BTreeMap::new(),
            ceilings: BTreeMap::new(),
            curtain_systems: BTreeMap::new(),
            stairs: BTreeMap::new(),
            rooms: BTreeMap::new(),
            columns: BTreeMap::new(),
            beams: BTreeMap::new(),
            foundations: BTreeMap::new(),
            ducts: BTreeMap::new(),
            pipes: BTreeMap::new(),
            map_conversion: None,
            alignments: BTreeMap::new(),
            rebars: BTreeMap::new(),
            instances: BTreeMap::new(),
            views: BTreeMap::new(),
            sheets: BTreeMap::new(),
        }
    }

    pub fn alloc_id(&mut self) -> ElementId {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    pub fn level_elevation(&self, name: &str) -> Option<f64> {
        self.levels.get(name).map(|l| l.elevation_m)
    }

    pub fn total_elements(&self) -> usize {
        self.levels.len()
            + self.grids.len()
            + self.walls.len()
            + self.doors.len()
            + self.windows.len()
            + self.floors.len()
            + self.roofs.len()
            + self.ceilings.len()
            + self.curtain_systems.len()
            + self.stairs.len()
            + self.rooms.len()
            + self.columns.len()
            + self.beams.len()
            + self.foundations.len()
            + self.ducts.len()
            + self.pipes.len()
            + self.instances.len()
            + self.alignments.len()
            + self.rebars.len()
    }

    /// Generates watertight 3D meshes keyed by `(element_name, Category, ElementId)`.
    pub fn build_meshes(&self) -> Vec<(String, Category, ElementId, PolyMesh)> {
        let mut out = Vec::new();

        // Walls with true geometric door & window cutouts
        for wall in self.walls.values() {
            let z0 = self.level_elevation(&wall.level).unwrap_or(0.0);
            let z1 = wall.top_level.as_deref().and_then(|tl| self.level_elevation(tl)).unwrap_or(z0 + wall.height_m);
            let mut openings = Vec::new();
            for d in self.doors.values().filter(|d| d.host_wall == wall.name) {
                openings.push(WallOpeningCutout {
                    s_min: d.offset_along_wall_m,
                    s_max: d.offset_along_wall_m + d.width_m,
                    z_min: z0 + d.sill_m,
                    z_max: z0 + d.sill_m + d.height_m,
                });
            }
            for w in self.windows.values().filter(|w| w.host_wall == wall.name) {
                openings.push(WallOpeningCutout {
                    s_min: w.offset_along_wall_m,
                    s_max: w.offset_along_wall_m + w.width_m,
                    z_min: z0 + w.sill_m,
                    z_max: z0 + w.sill_m + w.height_m,
                });
            }
            let cat = if wall.is_curtain { Category::CurtainWalls } else { Category::Walls };
            let mesh = if wall.curve.is_curved() {
                PolyMesh::curved_wall_with_openings(wall.start, wall.end, wall.curve, wall.thickness_m, z0, z1, &openings)
            } else {
                PolyMesh::wall_with_openings(wall.start, wall.end, wall.thickness_m, z0, z1, &openings)
            }
            .with_color(cat.default_color());
            out.push((wall.name.clone(), cat, wall.id, mesh));
        }

        // Doors (leaf panel inside opening)
        for d in self.doors.values() {
            if let Some(wall) = self.walls.get(&d.host_wall) {
                let z0 = self.level_elevation(&wall.level).unwrap_or(0.0) + d.sill_m;
                let (p0, _) = wall.curve.sample_at_arc_length(wall.start, wall.end, d.offset_along_wall_m);
                let (p1, _) = wall.curve.sample_at_arc_length(wall.start, wall.end, d.offset_along_wall_m + d.width_m);
                if p0.distance(p1) > 1e-6 {
                    let mesh =
                        PolyMesh::wall_with_openings(p0, p1, 0.045, z0, z0 + d.height_m, &[]).with_color(Category::Doors.default_color());
                    out.push((d.name.clone(), Category::Doors, d.id, mesh));
                }
            }
        }

        // Windows (glazing pane inside opening)
        for w in self.windows.values() {
            if let Some(wall) = self.walls.get(&w.host_wall) {
                let z0 = self.level_elevation(&wall.level).unwrap_or(0.0) + w.sill_m;
                let (p0, _) = wall.curve.sample_at_arc_length(wall.start, wall.end, w.offset_along_wall_m);
                let (p1, _) = wall.curve.sample_at_arc_length(wall.start, wall.end, w.offset_along_wall_m + w.width_m);
                if p0.distance(p1) > 1e-6 {
                    let mesh =
                        PolyMesh::wall_with_openings(p0, p1, 0.03, z0, z0 + w.height_m, &[]).with_color(Category::Windows.default_color());
                    out.push((w.name.clone(), Category::Windows, w.id, mesh));
                }
            }
        }

        // Floors / Slabs
        for fl in self.floors.values() {
            let z1 = self.level_elevation(&fl.level).unwrap_or(0.0);
            let z0 = z1 - fl.thickness_m;
            let mesh = PolyMesh::extrude_polygon_2d(&fl.boundary, z0, z1, "floor").with_color(Category::Floors.default_color());
            out.push((fl.name.clone(), Category::Floors, fl.id, mesh));
        }

        // Roofs
        for rf in self.roofs.values() {
            let z0 = self.level_elevation(&rf.level).unwrap_or(0.0);
            let mesh =
                PolyMesh::extrude_polygon_2d(&rf.boundary, z0, z0 + rf.thickness_m, "roof").with_color(Category::Roofs.default_color());
            out.push((rf.name.clone(), Category::Roofs, rf.id, mesh));
        }

        // Ceilings
        for cl in self.ceilings.values() {
            let z0 = self.level_elevation(&cl.level).unwrap_or(0.0) + cl.height_offset_m;
            let mesh = PolyMesh::extrude_polygon_2d(&cl.boundary, z0, z0 + cl.thickness_m, "ceiling")
                .with_color(Category::Ceilings.default_color());
            out.push((cl.name.clone(), Category::Ceilings, cl.id, mesh));
        }

        // Curtain Walls & Sloped Glazing Systems
        for cw in self.curtain_systems.values() {
            let z0 = self.level_elevation(&cw.level).unwrap_or(0.0);
            let spec = CurtainSystemSpec {
                origin: Vec3::new(cw.start.x, cw.start.y, z0),
                end_xy: cw.end,
                height_or_slant_m: cw.height_m,
                slope_deg: cw.slope_deg,
                u_layout: GridLayout::MaximumSpacing(cw.u_spacing_m),
                v_layout: GridLayout::MaximumSpacing(cw.v_spacing_m),
                mullion_width_m: cw.mullion_width_m,
                mullion_depth_m: cw.mullion_depth_m,
                ..CurtainSystemSpec::default()
            };
            let geom = build_curtain_system(&spec);
            let frame_col = ColorRgb::new(0.28, 0.30, 0.34);
            let glass_col = ColorRgb::rgba(0.60, 0.80, 0.92, 0.45);
            for (i, m) in geom.mullions.into_iter().enumerate() {
                out.push((format!("{}_mullion_{i}", cw.name), Category::CurtainWalls, cw.id, m.with_color(frame_col)));
            }
            for (i, t) in geom.transoms.into_iter().enumerate() {
                out.push((format!("{}_transom_{i}", cw.name), Category::CurtainWalls, cw.id, t.with_color(frame_col)));
            }
            for (i, p) in geom.panels.into_iter().enumerate() {
                out.push((format!("{}_panel_{i}", cw.name), Category::CurtainWalls, cw.id, p.with_color(glass_col)));
            }
        }

        // Stairs (single-flight legacy OR multi-story / multi-flight + IBC 2024 railings)
        for st in self.stairs.values() {
            let z0 = self.level_elevation(&st.base_level).unwrap_or(0.0);
            let z1 = self.level_elevation(&st.top_level).unwrap_or(z0 + 3.0);
            if st.topology == StairTopology::Straight && st.stories <= 1 && !st.include_railings {
                let mesh = PolyMesh::stair_flight_mesh(st.start, st.end, st.width_m, z0, z1, st.risers)
                    .with_color(Category::Stairs.default_color());
                out.push((st.name.clone(), Category::Stairs, st.id, mesh));
            } else {
                let story_h = (z1 - z0).abs().max(0.5);
                let stories = st.stories.max(1);
                let spec = MultiStairSpec {
                    origin: Vec3::new(st.start.x, st.start.y, z0),
                    dir_xy: st.end.minus(st.start),
                    width_m: st.width_m,
                    story_heights_m: vec![story_h; stories],
                    topology: st.topology,
                    max_riser_m: 0.178,
                    tread_depth_m: 0.280,
                    waist_thickness_m: 0.18,
                    landing_thickness_m: 0.20,
                    stairwell_gap_m: 0.20,
                    include_railings: st.include_railings,
                };
                let geom = build_multi_story_stair(&spec);
                let stair_col = Category::Stairs.default_color();
                let rail_col = Category::Railings.default_color();
                for (i, f) in geom.flights.into_iter().enumerate() {
                    out.push((format!("{}_flight_{i}", st.name), Category::Stairs, st.id, f.with_color(stair_col)));
                }
                for (i, l) in geom.landings.into_iter().enumerate() {
                    out.push((format!("{}_landing_{i}", st.name), Category::Stairs, st.id, l.with_color(stair_col)));
                }
                for (i, r) in geom.railings.into_iter().enumerate() {
                    out.push((format!("{}_railing_{i}", st.name), Category::Railings, st.id, r.with_color(rail_col)));
                }
            }
        }

        // Structural Columns
        for col in self.columns.values() {
            let z0 = self.level_elevation(&col.base_level).unwrap_or(0.0);
            let z1 = col.top_level.as_deref().and_then(|tl| self.level_elevation(tl)).unwrap_or(z0 + col.height_m);
            let mesh = if col.circular {
                PolyMesh::cylinder_mesh(
                    Vec3::new(col.position.x, col.position.y, z0),
                    Vec3::new(col.position.x, col.position.y, z1),
                    col.width_m * 0.5,
                    16,
                    "column",
                )
            } else {
                let hw = col.width_m * 0.5;
                let hd = col.depth_m * 0.5;
                PolyMesh::box_mesh(
                    Vec3::new(col.position.x - hw, col.position.y - hd, z0),
                    Vec3::new(col.position.x + hw, col.position.y + hd, z1),
                    "column",
                )
            }
            .with_color(Category::StructuralColumns.default_color());
            out.push((col.name.clone(), Category::StructuralColumns, col.id, mesh));
        }

        // Structural Beams
        for bm in self.beams.values() {
            let z_base = self.level_elevation(&bm.level).unwrap_or(0.0);
            let p0 = Vec2::new(bm.start.x, bm.start.y);
            let p1 = Vec2::new(bm.end.x, bm.end.y);
            let z_top = z_base + bm.start.z;
            let mesh = PolyMesh::wall_with_openings(p0, p1, bm.width_m, z_top - bm.depth_m, z_top, &[])
                .with_color(Category::StructuralFraming.default_color());
            out.push((bm.name.clone(), Category::StructuralFraming, bm.id, mesh));
        }

        // Foundations
        for fd in self.foundations.values() {
            let z1 = self.level_elevation(&fd.level).unwrap_or(0.0);
            let hw = fd.width_m * 0.5;
            let hl = fd.length_m * 0.5;
            let mesh = PolyMesh::box_mesh(
                Vec3::new(fd.position.x - hw, fd.position.y - hl, z1 - fd.depth_m),
                Vec3::new(fd.position.x + hw, fd.position.y + hl, z1),
                "foundation",
            )
            .with_color(Category::StructuralFoundations.default_color());
            out.push((fd.name.clone(), Category::StructuralFoundations, fd.id, mesh));
        }

        // MEP Ducts
        for duct in self.ducts.values() {
            let z_base = self.level_elevation(&duct.level).unwrap_or(0.0);
            let p0 = Vec2::new(duct.start.x, duct.start.y);
            let p1 = Vec2::new(duct.end.x, duct.end.y);
            let zc = z_base + duct.start.z;
            let mesh = PolyMesh::wall_with_openings(p0, p1, duct.width_m, zc - duct.height_m * 0.5, zc + duct.height_m * 0.5, &[])
                .with_color(Category::Ducts.default_color());
            out.push((duct.name.clone(), Category::Ducts, duct.id, mesh));
        }

        // MEP Pipes
        for pipe in self.pipes.values() {
            let z_base = self.level_elevation(&pipe.level).unwrap_or(0.0);
            let a = Vec3::new(pipe.start.x, pipe.start.y, z_base + pipe.start.z);
            let b = Vec3::new(pipe.end.x, pipe.end.y, z_base + pipe.end.z);
            let mesh = PolyMesh::cylinder_mesh(a, b, pipe.diameter_m * 0.5, 12, "pipe").with_color(Category::Pipes.default_color());
            out.push((pipe.name.clone(), Category::Pipes, pipe.id, mesh));
        }

        // Parametric Family Instances
        for inst in self.instances.values() {
            let z0 = self.level_elevation(&inst.level).unwrap_or(0.0) + inst.position.z;
            let w = inst.resolved_params.get("Width").copied().unwrap_or(0.6);
            let d = inst.resolved_params.get("Depth").copied().unwrap_or(0.6);
            let h = inst.resolved_params.get("Height").copied().unwrap_or(0.9);
            let mesh = PolyMesh::box_mesh(
                Vec3::new(inst.position.x - w * 0.5, inst.position.y - d * 0.5, z0),
                Vec3::new(inst.position.x + w * 0.5, inst.position.y + d * 0.5, z0 + h),
                "family_instance",
            )
            .with_color(inst.category.default_color());
            out.push((inst.name.clone(), inst.category, inst.id, mesh));
        }

        out
    }

    /// Overall 3D bounding box of the entire BIM model.
    pub fn model_bbox(&self) -> Option<Aabb3> {
        let mut acc: Option<Aabb3> = None;
        for (_, _, _, mesh) in self.build_meshes() {
            if let Some(bb) = mesh.bbox() {
                acc = Some(match acc {
                    Some(prev) => prev.union(bb),
                    None => bb,
                });
            }
        }
        acc
    }

    /// Generates a Revit-style parametric Schedule / BOQ table (`headers`, `rows`).
    pub fn generate_schedule(&self, kind: &str) -> (Vec<String>, Vec<Vec<String>>) {
        match kind.trim().to_ascii_lowercase().as_str() {
            "walls" | "wall" => {
                let headers = vec!["Mark", "Name", "Level", "Type", "Length (m)", "Height (m)", "Net Area (m2)", "R-Value", "Est Cost ($)"]
                    .into_iter()
                    .map(String::from)
                    .collect();
                let mut rows = Vec::new();
                for w in self.walls.values() {
                    let openings_area: f64 = self
                        .doors
                        .values()
                        .filter(|d| d.host_wall == w.name)
                        .map(|d| d.width_m * d.height_m)
                        .sum::<f64>()
                        + self.windows.values().filter(|win| win.host_wall == w.name).map(|win| win.width_m * win.height_m).sum::<f64>();
                    let net_area = (w.gross_area_m2() - openings_area).max(0.0);
                    let (r_val, unit_cost) =
                        self.assemblies.get(&w.assembly_type).map_or((0.0, 120.0), |a| (a.total_r_value(), a.unit_cost_per_m2()));
                    rows.push(vec![
                        w.mark.clone(),
                        w.name.clone(),
                        w.level.clone(),
                        w.assembly_type.clone(),
                        format!("{:.2}", w.length_m()),
                        format!("{:.2}", w.height_m),
                        format!("{net_area:.2}"),
                        format!("{r_val:.2}"),
                        format!("{:.2}", net_area * unit_cost),
                    ]);
                }
                (headers, rows)
            }
            "doors" | "door" => {
                let headers = vec!["Mark", "Name", "Host Wall", "Type", "Width (m)", "Height (m)", "Fire Rating"]
                    .into_iter()
                    .map(String::from)
                    .collect();
                let rows = self
                    .doors
                    .values()
                    .map(|d| {
                        vec![
                            d.mark.clone(),
                            d.name.clone(),
                            d.host_wall.clone(),
                            d.family_type.clone(),
                            format!("{:.2}", d.width_m),
                            format!("{:.2}", d.height_m),
                            d.fire_rating.clone(),
                        ]
                    })
                    .collect();
                (headers, rows)
            }
            "windows" | "window" => {
                let headers = vec!["Mark", "Name", "Host Wall", "Type", "Width (m)", "Height (m)", "Sill (m)", "U-Value"]
                    .into_iter()
                    .map(String::from)
                    .collect();
                let rows = self
                    .windows
                    .values()
                    .map(|w| {
                        vec![
                            w.mark.clone(),
                            w.name.clone(),
                            w.host_wall.clone(),
                            w.family_type.clone(),
                            format!("{:.2}", w.width_m),
                            format!("{:.2}", w.height_m),
                            format!("{:.2}", w.sill_m),
                            format!("{:.2}", w.u_value),
                        ]
                    })
                    .collect();
                (headers, rows)
            }
            "rooms" | "room" => {
                let headers = vec!["Number", "Name", "Level", "Department", "Area (m2)", "Perimeter (m)", "Volume (m3)"]
                    .into_iter()
                    .map(String::from)
                    .collect();
                let rows = self
                    .rooms
                    .values()
                    .map(|r| {
                        vec![
                            r.number.clone(),
                            r.name.clone(),
                            r.level.clone(),
                            r.department.clone(),
                            format!("{:.2}", r.area_m2()),
                            format!("{:.2}", r.perimeter_m()),
                            format!("{:.2}", r.volume_m3()),
                        ]
                    })
                    .collect();
                (headers, rows)
            }
            "mep" => {
                let headers =
                    vec!["Category", "Name", "Level", "System", "Length (m)", "Flow (L/s)"].into_iter().map(String::from).collect();
                let mut rows = Vec::new();
                for d in self.ducts.values() {
                    rows.push(vec![
                        "Duct".to_string(),
                        d.name.clone(),
                        d.level.clone(),
                        format!("{:?}", d.system),
                        format!("{:.2}", d.start.distance(d.end)),
                        format!("{:.1}", d.airflow_lps),
                    ]);
                }
                for p in self.pipes.values() {
                    rows.push(vec![
                        "Pipe".to_string(),
                        p.name.clone(),
                        p.level.clone(),
                        format!("{:?}", p.system),
                        format!("{:.2}", p.start.distance(p.end)),
                        format!("{:.1}", p.flow_lps),
                    ]);
                }
                (headers, rows)
            }
            _ => {
                // Full Bill of Quantities summary across all disciplines
                let headers = vec!["Category", "Count"].into_iter().map(String::from).collect();
                let counts = [
                    ("Levels", self.levels.len()),
                    ("Grids", self.grids.len()),
                    ("Walls", self.walls.len()),
                    ("Doors", self.doors.len()),
                    ("Windows", self.windows.len()),
                    ("Floors", self.floors.len()),
                    ("Roofs", self.roofs.len()),
                    ("Ceilings", self.ceilings.len()),
                    ("Stairs", self.stairs.len()),
                    ("Rooms", self.rooms.len()),
                    ("Structural Columns", self.columns.len()),
                    ("Structural Beams", self.beams.len()),
                    ("Foundations", self.foundations.len()),
                    ("Ducts", self.ducts.len()),
                    ("Pipes", self.pipes.len()),
                    ("Family Instances", self.instances.len()),
                ];
                let rows = counts.into_iter().filter(|(_, c)| *c > 0).map(|(cat, c)| vec![cat.to_string(), c.to_string()]).collect();
                (headers, rows)
            }
        }
    }
}
