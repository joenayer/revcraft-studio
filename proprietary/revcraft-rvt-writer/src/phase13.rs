//! Phase 13: Building Energy & Thermal Analytical Model (`OST_MEPSpaces`, `OST_HVAC_Zones`,
//! gbXML 6.01 export), Area Plans, Color Fill Schemes & IBC Life-Safety Egress
//! (`OST_Areas`, `OST_AreaSchemes`), Reusable Model Groups & Fabrication Assemblies
//! (`OST_IOSModelGroups`, `OST_Assemblies`), 2D Detail Components (`OST_DetailComponents`),
//! Structural Steel Connections (`OST_StructConnections` with AISC LRFD bolt utilization),
//! and lossless `/Global/BuildingPerformanceCatalog` (`RCBP` v1).

use std::collections::{BTreeMap, BTreeSet};
use std::f64::consts::PI;
use std::io::Read;

use flate2::read::GzDecoder;

use crate::{CategoryId, FeetBox, METERS_PER_FOOT, RvtWriter, Transform3D, WriteError, gzip};

const RCBP_MAGIC: &[u8; 4] = b"RCBP";
const RCBP_VERSION: u32 = 1;

/// Maximum decompressed byte size for `/Global/BuildingPerformanceCatalog` (16 MiB).
pub const MAX_BUILDING_PERFORMANCE_CATALOG_DECOMPRESSED_BYTES: usize = 16 * 1024 * 1024;

const MAX_ENERGY_SPACES: usize = 16_384;
const MAX_ENVELOPE_SURFACES_PER_SPACE: usize = 128;
const MAX_HVAC_ZONES: usize = 4_096;
const MAX_ZONE_SPACES: usize = 2_048;
const MAX_AREA_SCHEMES: usize = 256;
const MAX_AREAS: usize = 16_384;
const MAX_AREA_VERTICES: usize = 1_024;
const MAX_COLOR_FILL_SCHEMES: usize = 512;
const MAX_COLOR_SWATCHES: usize = 512;
const MAX_MODEL_GROUP_TYPES: usize = 4_096;
const MAX_GROUP_MEMBERS: usize = 4_096;
const MAX_MODEL_GROUP_INSTANCES: usize = 16_384;
const MAX_ASSEMBLIES: usize = 8_192;
const MAX_ASSEMBLY_MEMBERS: usize = 4_096;
const MAX_DETAIL_COMPONENTS: usize = 32_768;
const MAX_STRUCTURAL_CONNECTIONS: usize = 32_768;
const MAX_STR_LEN: usize = 4_096;

/// Air volumetric heat capacity constant for infiltration: `1.2 kg/m^3 * 1005 J/(kg*K) / 3600 s/h`.
const AIR_INFILTRATION_W_M3K: f64 = 1.2 * 1005.0 / 3600.0;
/// Air sensible heat factor for ventilation airflow: `1.2 kg/m^3 * 1005 J/(kg*K) * 0.001 m^3/L`.
const AIR_VENTILATION_W_LSK: f64 = 1.2 * 1005.0 * 0.001;
/// ASHRAE sensible metabolic heat gain per seated/office occupant (W/person).
const OCCUPANT_SENSIBLE_W: f64 = 75.0;
/// LRFD resistance factor `phi` for high-strength bolts (AISC 360 Table J3.2).
const AISC_BOLT_PHI: f64 = 0.75;

fn check_clean_nonempty(field: &'static str, s: &str) -> Result<(), WriteError> {
    if s.trim().is_empty() {
        return Err(WriteError::EmptyField(field));
    }
    if s.len() > MAX_STR_LEN {
        return Err(WriteError::InvalidField(field, format!("length {} exceeds cap {MAX_STR_LEN}", s.len())));
    }
    if s.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err(WriteError::InvalidField(field, "must not contain ASCII control characters".to_string()));
    }
    Ok(())
}

fn check_clean_optional(field: &'static str, s: &str) -> Result<(), WriteError> {
    if s.len() > MAX_STR_LEN {
        return Err(WriteError::InvalidField(field, format!("length {} exceeds cap {MAX_STR_LEN}", s.len())));
    }
    if s.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err(WriteError::InvalidField(field, "must not contain ASCII control characters".to_string()));
    }
    Ok(())
}

fn check_elem_id(field: &'static str, id: u32) -> Result<(), WriteError> {
    if id == 0 || id == u32::MAX {
        return Err(WriteError::InvalidField(field, format!("invalid element id {id}")));
    }
    Ok(())
}

fn check_partition_id(field: &'static str, pid: Option<u32>) -> Result<(), WriteError> {
    if let Some(p) = pid
        && p < 21
    {
        return Err(WriteError::InvalidField(field, format!("partition_id {p} must be >= 21")));
    }
    Ok(())
}

fn check_finite_pos(field: &'static str, v: f64) -> Result<(), WriteError> {
    if !v.is_finite() || v <= 0.0 {
        return Err(WriteError::InvalidField(field, format!("value {v} must be finite and > 0")));
    }
    Ok(())
}

fn check_finite_nonneg(field: &'static str, v: f64) -> Result<(), WriteError> {
    if !v.is_finite() || v < 0.0 {
        return Err(WriteError::InvalidField(field, format!("value {v} must be finite and >= 0")));
    }
    Ok(())
}

fn escape_md_cell(s: &str) -> String {
    s.replace('\\', "\\\\").replace('|', "\\|").replace(['\r', '\n'], " ")
}

fn escape_csv_cell(s: &str) -> String {
    let safe = match s.as_bytes().first() {
        Some(b'=' | b'+' | b'-' | b'@' | b'\t' | b'\r') => format!("'{s}"),
        _ => s.to_string(),
    };
    if safe.contains([',', '"', '\n', '\r']) { format!("\"{}\"", safe.replace('"', "\"\"")) } else { safe }
}

fn escape_xml(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

fn polygon_area_m2(pts: &[[f64; 2]]) -> f64 {
    if pts.len() < 3 {
        return 0.0;
    }
    let mut sum = 0.0;
    for i in 0..pts.len() {
        let j = (i + 1) % pts.len();
        sum += pts[i][0] * pts[j][1] - pts[j][0] * pts[i][1];
    }
    0.5 * sum.abs()
}

fn cross_2d(o: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
    (a[0] - o[0]) * (b[1] - o[1]) - (a[1] - o[1]) * (b[0] - o[0])
}

fn point_on_segment_2d(p: [f64; 2], a: [f64; 2], b: [f64; 2]) -> bool {
    const EPS: f64 = 1e-9;
    let min_x = a[0].min(b[0]) - EPS;
    let max_x = a[0].max(b[0]) + EPS;
    let min_y = a[1].min(b[1]) - EPS;
    let max_y = a[1].max(b[1]) + EPS;
    p[0] >= min_x && p[0] <= max_x && p[1] >= min_y && p[1] <= max_y
}

fn segments_intersect_2d(a1: [f64; 2], a2: [f64; 2], b1: [f64; 2], b2: [f64; 2]) -> bool {
    const EPS: f64 = 1e-9;
    let d1 = cross_2d(a1, a2, b1);
    let d2 = cross_2d(a1, a2, b2);
    let d3 = cross_2d(b1, b2, a1);
    let d4 = cross_2d(b1, b2, a2);
    if ((d1 > EPS && d2 < -EPS) || (d1 < -EPS && d2 > EPS)) && ((d3 > EPS && d4 < -EPS) || (d3 < -EPS && d4 > EPS)) {
        return true;
    }
    (d1.abs() <= EPS && point_on_segment_2d(b1, a1, a2))
        || (d2.abs() <= EPS && point_on_segment_2d(b2, a1, a2))
        || (d3.abs() <= EPS && point_on_segment_2d(a1, b1, b2))
        || (d4.abs() <= EPS && point_on_segment_2d(a2, b1, b2))
}

fn validate_simple_polygon_2d(field: &'static str, pts: &[[f64; 2]]) -> Result<f64, WriteError> {
    if pts.len() < 3 || pts.len() > MAX_AREA_VERTICES {
        return Err(WriteError::InvalidField(field, format!("polygon must have 3..={MAX_AREA_VERTICES} vertices, got {}", pts.len())));
    }
    for p in pts {
        if !p[0].is_finite() || !p[1].is_finite() {
            return Err(WriteError::InvalidField(field, "polygon vertices must be finite".to_string()));
        }
    }
    let n = pts.len();
    for i in 0..n {
        let a = pts[i];
        let b = pts[(i + 1) % n];
        let len_sq = (b[0] - a[0]).powi(2) + (b[1] - a[1]).powi(2);
        if len_sq <= 1e-12 {
            return Err(WriteError::InvalidField(field, "polygon contains duplicate or zero-length edge".to_string()));
        }
    }
    for i in 0..n {
        let prev = pts[(i + n - 1) % n];
        let curr = pts[i];
        let next = pts[(i + 1) % n];
        let v1 = [curr[0] - prev[0], curr[1] - prev[1]];
        let v2 = [next[0] - curr[0], next[1] - curr[1]];
        let cross = v1[0] * v2[1] - v1[1] * v2[0];
        let dot = v1[0] * v2[0] + v1[1] * v2[1];
        if cross.abs() <= 1e-9 && dot < 0.0 {
            return Err(WriteError::InvalidField(field, "polygon contains 180-degree collinear fold-back edge".to_string()));
        }
    }
    for i in 0..n {
        let a1 = pts[i];
        let a2 = pts[(i + 1) % n];
        for j in (i + 1)..n {
            if j == i || j == (i + 1) % n || (j + 1) % n == i {
                continue;
            }
            let b1 = pts[j];
            let b2 = pts[(j + 1) % n];
            if segments_intersect_2d(a1, a2, b1, b2) {
                return Err(WriteError::InvalidField(field, "polygon boundary must not self-intersect".to_string()));
            }
        }
    }
    let area = polygon_area_m2(pts);
    if !area.is_finite() || area <= 1e-6 {
        return Err(WriteError::InvalidField(field, format!("polygon area {area} m^2 must be > 1e-6")));
    }
    Ok(area)
}

// ============================================================================
// 1. Building Energy & Thermal Analytical Model (gbXML 6.01)
// ============================================================================

/// Conditioning state of an analytical MEP energy space (`OST_MEPSpaces`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpaceConditionKind {
    Conditioned,
    Unconditioned,
    Plenum,
    Vented,
}

impl SpaceConditionKind {
    const fn to_u8(self) -> u8 {
        match self {
            Self::Conditioned => 0,
            Self::Unconditioned => 1,
            Self::Plenum => 2,
            Self::Vented => 3,
        }
    }

    fn from_u8(v: u8) -> Result<Self, WriteError> {
        match v {
            0 => Ok(Self::Conditioned),
            1 => Ok(Self::Unconditioned),
            2 => Ok(Self::Plenum),
            3 => Ok(Self::Vented),
            _ => Err(WriteError::InvalidField("energy_space.condition", format!("unknown SpaceConditionKind tag {v}"))),
        }
    }

    pub const fn gbxml_label(self) -> &'static str {
        match self {
            Self::Conditioned => "HeatedAndCooled",
            Self::Unconditioned | Self::Vented => "Unconditioned",
            Self::Plenum => "Plenum",
        }
    }
}

/// Thermal envelope surface classification for gbXML heat-transfer calculations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnvelopeSurfaceKind {
    ExteriorWall,
    Roof,
    SlabOnGrade,
    ExposedFloor,
    Glazing,
    Skylight,
}

impl EnvelopeSurfaceKind {
    const fn to_u8(self) -> u8 {
        match self {
            Self::ExteriorWall => 0,
            Self::Roof => 1,
            Self::SlabOnGrade => 2,
            Self::ExposedFloor => 3,
            Self::Glazing => 4,
            Self::Skylight => 5,
        }
    }

    fn from_u8(v: u8) -> Result<Self, WriteError> {
        match v {
            0 => Ok(Self::ExteriorWall),
            1 => Ok(Self::Roof),
            2 => Ok(Self::SlabOnGrade),
            3 => Ok(Self::ExposedFloor),
            4 => Ok(Self::Glazing),
            5 => Ok(Self::Skylight),
            _ => Err(WriteError::InvalidField("envelope_surface.kind", format!("unknown EnvelopeSurfaceKind tag {v}"))),
        }
    }

    pub const fn gbxml_type(self) -> &'static str {
        match self {
            Self::ExteriorWall => "ExteriorWall",
            Self::Roof => "Roof",
            Self::SlabOnGrade => "SlabOnGrade",
            Self::ExposedFloor => "RaisedFloor",
            Self::Glazing => "FixedWindow",
            Self::Skylight => "Skylight",
        }
    }

    pub const fn is_fenestration(self) -> bool {
        matches!(self, Self::Glazing | Self::Skylight)
    }
}

/// Envelope heat-transfer surface belonging to an [`EnergySpaceSpec`].
#[derive(Debug, Clone, PartialEq)]
pub struct ThermalEnvelopeSurfaceSpec {
    pub kind: EnvelopeSurfaceKind,
    pub area_m2: f64,
    pub u_value_w_m2k: f64,
    /// Solar Heat Gain Coefficient (0, 1]; required for `Glazing` and `Skylight`.
    pub shgc: Option<f64>,
    /// Surface outward normal azimuth in degrees `[0, 360)` (0 = North, 90 = East).
    pub azimuth_deg: f64,
    /// Surface tilt in degrees `[0, 180]` (0 = horizontal roof, 90 = vertical wall, 180 = floor).
    pub tilt_deg: f64,
}

impl ThermalEnvelopeSurfaceSpec {
    pub fn validate(&self) -> Result<(), WriteError> {
        check_finite_pos("envelope_surface.area_m2", self.area_m2)?;
        if !self.u_value_w_m2k.is_finite() || self.u_value_w_m2k <= 0.0 || self.u_value_w_m2k > 20.0 {
            return Err(WriteError::InvalidField(
                "envelope_surface.u_value_w_m2k",
                format!("u_value {} must be in (0, 20.0] W/(m^2*K)", self.u_value_w_m2k),
            ));
        }
        if self.kind.is_fenestration() && self.shgc.is_none() {
            return Err(WriteError::InvalidField("envelope_surface.shgc", "glazing/skylight surface requires shgc".to_string()));
        }
        if let Some(shgc) = self.shgc
            && (!shgc.is_finite() || shgc <= 0.0 || shgc > 1.0)
        {
            return Err(WriteError::InvalidField("envelope_surface.shgc", format!("shgc {shgc} must be in (0, 1]")));
        }
        if !self.azimuth_deg.is_finite() || !(0.0..360.0).contains(&self.azimuth_deg) {
            return Err(WriteError::InvalidField(
                "envelope_surface.azimuth_deg",
                format!("azimuth_deg {} must be in [0, 360)", self.azimuth_deg),
            ));
        }
        if !self.tilt_deg.is_finite() || !(0.0..=180.0).contains(&self.tilt_deg) {
            return Err(WriteError::InvalidField("envelope_surface.tilt_deg", format!("tilt_deg {} must be in [0, 180]", self.tilt_deg)));
        }
        Ok(())
    }
}

/// Analytical MEP thermal space (`OST_MEPSpaces`, `-2_003_600`).
#[derive(Debug, Clone, PartialEq)]
pub struct EnergySpaceSpec {
    pub id: u32,
    pub name: String,
    pub number: String,
    pub level_id: u32,
    pub room_id: Option<u32>,
    pub condition: SpaceConditionKind,
    pub floor_area_m2: f64,
    pub volume_m3: f64,
    pub occupant_count: f64,
    pub lighting_w_m2: f64,
    pub equipment_w_m2: f64,
    pub outdoor_air_l_s_person: f64,
    pub heating_setpoint_c: f64,
    pub cooling_setpoint_c: f64,
    pub infiltration_ach: f64,
    pub envelope_surfaces: Vec<ThermalEnvelopeSurfaceSpec>,
    pub bbox_min_m: [f64; 3],
    pub bbox_max_m: [f64; 3],
    pub partition_id: Option<u32>,
}

impl EnergySpaceSpec {
    pub fn validate(&self) -> Result<(), WriteError> {
        check_elem_id("energy_space.id", self.id)?;
        check_clean_nonempty("energy_space.name", &self.name)?;
        check_clean_nonempty("energy_space.number", &self.number)?;
        check_elem_id("energy_space.level_id", self.level_id)?;
        if let Some(rid) = self.room_id {
            check_elem_id("energy_space.room_id", rid)?;
        }
        check_finite_pos("energy_space.floor_area_m2", self.floor_area_m2)?;
        check_finite_pos("energy_space.volume_m3", self.volume_m3)?;
        check_finite_nonneg("energy_space.occupant_count", self.occupant_count)?;
        check_finite_nonneg("energy_space.lighting_w_m2", self.lighting_w_m2)?;
        check_finite_nonneg("energy_space.equipment_w_m2", self.equipment_w_m2)?;
        check_finite_nonneg("energy_space.outdoor_air_l_s_person", self.outdoor_air_l_s_person)?;
        if !self.heating_setpoint_c.is_finite() || !(-20.0..=40.0).contains(&self.heating_setpoint_c) {
            return Err(WriteError::InvalidField("energy_space.heating_setpoint_c", "must be in [-20, 40] C".to_string()));
        }
        if !self.cooling_setpoint_c.is_finite() || self.cooling_setpoint_c <= self.heating_setpoint_c || self.cooling_setpoint_c > 50.0 {
            return Err(WriteError::InvalidField(
                "energy_space.cooling_setpoint_c",
                "must be > heating_setpoint_c and <= 50 C".to_string(),
            ));
        }
        if !self.infiltration_ach.is_finite() || !(0.0..=20.0).contains(&self.infiltration_ach) {
            return Err(WriteError::InvalidField("energy_space.infiltration_ach", "must be in [0, 20] ACH".to_string()));
        }
        if self.envelope_surfaces.len() > MAX_ENVELOPE_SURFACES_PER_SPACE {
            return Err(WriteError::InvalidField(
                "energy_space.envelope_surfaces",
                format!("surface count exceeds cap {MAX_ENVELOPE_SURFACES_PER_SPACE}"),
            ));
        }
        for s in &self.envelope_surfaces {
            s.validate()?;
        }
        for i in 0..3 {
            if !self.bbox_min_m[i].is_finite() || !self.bbox_max_m[i].is_finite() || self.bbox_min_m[i] >= self.bbox_max_m[i] {
                return Err(WriteError::InvalidField("energy_space.bbox", "bbox_min_m must be strictly < bbox_max_m".to_string()));
            }
        }
        check_partition_id("energy_space.partition_id", self.partition_id)?;
        Ok(())
    }

    pub fn bounds_ft(&self) -> Result<FeetBox, WriteError> {
        FeetBox::from_feet(
            [self.bbox_min_m[0] / METERS_PER_FOOT, self.bbox_min_m[1] / METERS_PER_FOOT, self.bbox_min_m[2] / METERS_PER_FOOT],
            [self.bbox_max_m[0] / METERS_PER_FOOT, self.bbox_max_m[1] / METERS_PER_FOOT, self.bbox_max_m[2] / METERS_PER_FOOT],
        )
    }
}

/// HVAC terminal/system service type for an [`HvacZoneSpec`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HvacServiceKind {
    Vav,
    Fcu,
    Radiant,
    HeatPump,
    Doas,
    NaturalVentilation,
}

impl HvacServiceKind {
    const fn to_u8(self) -> u8 {
        match self {
            Self::Vav => 0,
            Self::Fcu => 1,
            Self::Radiant => 2,
            Self::HeatPump => 3,
            Self::Doas => 4,
            Self::NaturalVentilation => 5,
        }
    }

    fn from_u8(v: u8) -> Result<Self, WriteError> {
        match v {
            0 => Ok(Self::Vav),
            1 => Ok(Self::Fcu),
            2 => Ok(Self::Radiant),
            3 => Ok(Self::HeatPump),
            4 => Ok(Self::Doas),
            5 => Ok(Self::NaturalVentilation),
            _ => Err(WriteError::InvalidField("hvac_zone.service_kind", format!("unknown HvacServiceKind tag {v}"))),
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Vav => "VAV",
            Self::Fcu => "FCU",
            Self::Radiant => "Radiant",
            Self::HeatPump => "HeatPump",
            Self::Doas => "DOAS",
            Self::NaturalVentilation => "NaturalVentilation",
        }
    }
}

/// HVAC thermal zone (`OST_HVAC_Zones`, `-2_008_107`) aggregating one or more [`EnergySpaceSpec`]s.
#[derive(Debug, Clone, PartialEq)]
pub struct HvacZoneSpec {
    pub id: u32,
    pub name: String,
    pub service_kind: HvacServiceKind,
    pub space_ids: Vec<u32>,
    pub design_supply_airflow_l_s: f64,
    pub cooling_capacity_w: f64,
    pub heating_capacity_w: f64,
    pub partition_id: Option<u32>,
}

impl HvacZoneSpec {
    pub fn validate(&self) -> Result<(), WriteError> {
        check_elem_id("hvac_zone.id", self.id)?;
        check_clean_nonempty("hvac_zone.name", &self.name)?;
        if self.space_ids.is_empty() || self.space_ids.len() > MAX_ZONE_SPACES {
            return Err(WriteError::InvalidField("hvac_zone.space_ids", format!("must contain 1..={MAX_ZONE_SPACES} space ids")));
        }
        let mut seen = BTreeSet::new();
        for &sid in &self.space_ids {
            check_elem_id("hvac_zone.space_ids", sid)?;
            if !seen.insert(sid) {
                return Err(WriteError::InvalidField("hvac_zone.space_ids", format!("duplicate space_id {sid}")));
            }
        }
        check_finite_nonneg("hvac_zone.design_supply_airflow_l_s", self.design_supply_airflow_l_s)?;
        check_finite_nonneg("hvac_zone.cooling_capacity_w", self.cooling_capacity_w)?;
        check_finite_nonneg("hvac_zone.heating_capacity_w", self.heating_capacity_w)?;
        check_partition_id("hvac_zone.partition_id", self.partition_id)?;
        Ok(())
    }
}

/// Computed thermal/energy row for a single [`EnergySpaceSpec`].
#[derive(Debug, Clone, PartialEq)]
pub struct SpaceEnergySummary {
    pub space_id: u32,
    pub number: String,
    pub name: String,
    pub condition: SpaceConditionKind,
    pub floor_area_m2: f64,
    pub ua_w_k: f64,
    pub envelope_heating_w: f64,
    pub envelope_cooling_w: f64,
    pub infiltration_heating_w: f64,
    pub ventilation_l_s: f64,
    pub ventilation_heating_w: f64,
    pub internal_gains_w: f64,
    pub total_heating_load_w: f64,
    pub total_cooling_load_w: f64,
    pub lpd_compliant: bool,
}

/// Computed thermal/capacity rollup for an [`HvacZoneSpec`].
#[derive(Debug, Clone, PartialEq)]
pub struct ZoneEnergySummary {
    pub zone_id: u32,
    pub name: String,
    pub service_kind: HvacServiceKind,
    pub space_count: usize,
    pub total_area_m2: f64,
    pub total_heating_load_w: f64,
    pub total_cooling_load_w: f64,
    pub heating_capacity_w: f64,
    pub cooling_capacity_w: f64,
    pub undersized_heating: bool,
    pub undersized_cooling: bool,
}

/// Live energy/thermal performance report with gbXML 6.01, Markdown, and CSV export.
#[derive(Debug, Clone, PartialEq)]
pub struct EnergyPerformanceReport {
    pub winter_outdoor_c: f64,
    pub summer_outdoor_c: f64,
    pub lpd_limit_w_m2: f64,
    pub spaces: Vec<SpaceEnergySummary>,
    pub zones: Vec<ZoneEnergySummary>,
    pub total_conditioned_area_m2: f64,
    pub total_heating_load_w: f64,
    pub total_cooling_load_w: f64,
    pub lpd_violations: usize,
}

impl EnergyPerformanceReport {
    pub fn to_markdown(&self) -> String {
        let mut out = String::from(
            "| Space | Name | Area (m2) | UA (W/K) | Heating (W) | Cooling (W) | LPD OK |\n|---|---|---:|---:|---:|---:|---|\n",
        );
        for s in &self.spaces {
            out.push_str(&format!(
                "| {} | {} | {:.2} | {:.2} | {:.1} | {:.1} | {} |\n",
                escape_md_cell(&s.number),
                escape_md_cell(&s.name),
                s.floor_area_m2,
                s.ua_w_k,
                s.total_heating_load_w,
                s.total_cooling_load_w,
                if s.lpd_compliant { "PASS" } else { "FAIL" }
            ));
        }
        out
    }

    pub fn to_csv(&self) -> String {
        let mut out = String::from("Space,Name,Area_m2,UA_W_K,Heating_W,Cooling_W,LPD_Compliant\n");
        for s in &self.spaces {
            out.push_str(&format!(
                "{},{},{:.2},{:.2},{:.1},{:.1},{}\n",
                escape_csv_cell(&s.number),
                escape_csv_cell(&s.name),
                s.floor_area_m2,
                s.ua_w_k,
                s.total_heating_load_w,
                s.total_cooling_load_w,
                s.lpd_compliant
            ));
        }
        out
    }
}

// ============================================================================
// 2. Area Plans, Color Fill Schemes & IBC Life-Safety Egress
// ============================================================================

/// Revit Area Scheme classification (`OST_AreaSchemes`, `-2_003_201`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AreaSchemeKind {
    GrossBuilding,
    RentableBoma,
    Usable,
    Custom,
}

impl AreaSchemeKind {
    const fn to_u8(self) -> u8 {
        match self {
            Self::GrossBuilding => 0,
            Self::RentableBoma => 1,
            Self::Usable => 2,
            Self::Custom => 3,
        }
    }

    fn from_u8(v: u8) -> Result<Self, WriteError> {
        match v {
            0 => Ok(Self::GrossBuilding),
            1 => Ok(Self::RentableBoma),
            2 => Ok(Self::Usable),
            3 => Ok(Self::Custom),
            _ => Err(WriteError::InvalidField("area_scheme.kind", format!("unknown AreaSchemeKind tag {v}"))),
        }
    }
}

/// Area scheme definition (`OST_AreaSchemes`, `-2_003_201`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AreaSchemeSpec {
    pub id: u32,
    pub name: String,
    pub kind: AreaSchemeKind,
    pub description: String,
}

impl AreaSchemeSpec {
    pub fn validate(&self) -> Result<(), WriteError> {
        check_elem_id("area_scheme.id", self.id)?;
        check_clean_nonempty("area_scheme.name", &self.name)?;
        check_clean_optional("area_scheme.description", &self.description)?;
        Ok(())
    }
}

/// IBC Table 1004.5 occupancy group for life-safety egress load calculations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OccupancyGroup {
    Business,
    AssemblyConcentrated,
    AssemblyUnconcentrated,
    Mercantile,
    Residential,
    Educational,
    Storage,
    Industrial,
}

impl OccupancyGroup {
    const fn to_u8(self) -> u8 {
        match self {
            Self::Business => 0,
            Self::AssemblyConcentrated => 1,
            Self::AssemblyUnconcentrated => 2,
            Self::Mercantile => 3,
            Self::Residential => 4,
            Self::Educational => 5,
            Self::Storage => 6,
            Self::Industrial => 7,
        }
    }

    fn from_u8(v: u8) -> Result<Self, WriteError> {
        match v {
            0 => Ok(Self::Business),
            1 => Ok(Self::AssemblyConcentrated),
            2 => Ok(Self::AssemblyUnconcentrated),
            3 => Ok(Self::Mercantile),
            4 => Ok(Self::Residential),
            5 => Ok(Self::Educational),
            6 => Ok(Self::Storage),
            7 => Ok(Self::Industrial),
            _ => Err(WriteError::InvalidField("area.occupancy", format!("unknown OccupancyGroup tag {v}"))),
        }
    }

    /// Default IBC Table 1004.5 occupant load factor in m²/person.
    pub const fn default_load_factor_m2_per_person(self) -> f64 {
        match self {
            Self::Business => 13.94,              // 150 gross sq ft
            Self::AssemblyConcentrated => 0.65,   // 7 net sq ft
            Self::AssemblyUnconcentrated => 1.39, // 15 net sq ft
            Self::Mercantile => 5.57,             // 60 gross sq ft
            Self::Residential => 18.58,           // 200 gross sq ft
            Self::Educational => 1.86,            // 20 net sq ft
            Self::Storage => 27.87,               // 300 gross sq ft
            Self::Industrial => 9.29,             // 100 gross sq ft
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Business => "Business",
            Self::AssemblyConcentrated => "Assembly (Concentrated)",
            Self::AssemblyUnconcentrated => "Assembly (Unconcentrated)",
            Self::Mercantile => "Mercantile",
            Self::Residential => "Residential",
            Self::Educational => "Educational",
            Self::Storage => "Storage",
            Self::Industrial => "Industrial",
        }
    }
}

/// Placed Area element (`OST_Areas`, `-2_003_200`) with closed simple 2D boundary polygon.
#[derive(Debug, Clone, PartialEq)]
pub struct AreaSpec {
    pub id: u32,
    pub scheme_id: u32,
    pub level_id: u32,
    pub name: String,
    pub number: String,
    pub occupancy: OccupancyGroup,
    pub custom_load_factor_m2_per_person: Option<f64>,
    pub boundary_m: Vec<[f64; 2]>,
    pub elevation_m: f64,
    pub partition_id: Option<u32>,
}

impl AreaSpec {
    pub fn validate(&self) -> Result<(), WriteError> {
        check_elem_id("area.id", self.id)?;
        check_elem_id("area.scheme_id", self.scheme_id)?;
        check_elem_id("area.level_id", self.level_id)?;
        check_clean_nonempty("area.name", &self.name)?;
        check_clean_nonempty("area.number", &self.number)?;
        if let Some(lf) = self.custom_load_factor_m2_per_person {
            check_finite_pos("area.custom_load_factor_m2_per_person", lf)?;
        }
        validate_simple_polygon_2d("area.boundary_m", &self.boundary_m)?;
        if !self.elevation_m.is_finite() {
            return Err(WriteError::InvalidField("area.elevation_m", "elevation_m must be finite".to_string()));
        }
        check_partition_id("area.partition_id", self.partition_id)?;
        Ok(())
    }

    pub fn net_area_m2(&self) -> f64 {
        polygon_area_m2(&self.boundary_m)
    }

    pub fn bounds_ft(&self) -> Result<FeetBox, WriteError> {
        let mut min_x = f64::INFINITY;
        let mut min_y = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut max_y = f64::NEG_INFINITY;
        for p in &self.boundary_m {
            min_x = min_x.min(p[0]);
            min_y = min_y.min(p[1]);
            max_x = max_x.max(p[0]);
            max_y = max_y.max(p[1]);
        }
        FeetBox::from_feet(
            [min_x / METERS_PER_FOOT, min_y / METERS_PER_FOOT, self.elevation_m / METERS_PER_FOOT],
            [max_x / METERS_PER_FOOT, max_y / METERS_PER_FOOT, (self.elevation_m + 0.1) / METERS_PER_FOOT],
        )
    }
}

/// Single value-to-RGB color swatch inside a [`ColorFillSchemeSpec`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColorFillSwatchSpec {
    pub label: String,
    pub match_value: String,
    pub color_rgb: [u8; 3],
}

/// Color Fill Scheme mapping Room/Area/Space parameter values to RGB colors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColorFillSchemeSpec {
    pub id: u32,
    pub name: String,
    pub category: CategoryId,
    pub parameter_name: String,
    pub swatches: Vec<ColorFillSwatchSpec>,
}

impl ColorFillSchemeSpec {
    pub fn validate(&self) -> Result<(), WriteError> {
        check_elem_id("color_fill_scheme.id", self.id)?;
        check_clean_nonempty("color_fill_scheme.name", &self.name)?;
        if !matches!(self.category, CategoryId::Room | CategoryId::Area | CategoryId::MepSpace) {
            return Err(WriteError::InvalidField(
                "color_fill_scheme.category",
                "color fill scheme category must be Room, Area, or MepSpace".to_string(),
            ));
        }
        check_clean_nonempty("color_fill_scheme.parameter_name", &self.parameter_name)?;
        if self.swatches.is_empty() || self.swatches.len() > MAX_COLOR_SWATCHES {
            return Err(WriteError::InvalidField("color_fill_scheme.swatches", format!("must contain 1..={MAX_COLOR_SWATCHES} swatches")));
        }
        let mut seen = BTreeSet::new();
        for sw in &self.swatches {
            check_clean_nonempty("color_fill_swatch.label", &sw.label)?;
            check_clean_nonempty("color_fill_swatch.match_value", &sw.match_value)?;
            if !seen.insert(sw.match_value.as_str()) {
                return Err(WriteError::InvalidField("color_fill_scheme.swatches", format!("duplicate match_value '{}'", sw.match_value)));
            }
        }
        Ok(())
    }
}

/// IBC life-safety egress row for a single [`AreaSpec`].
#[derive(Debug, Clone, PartialEq)]
pub struct AreaEgressRow {
    pub area_id: u32,
    pub scheme_name: String,
    pub number: String,
    pub name: String,
    pub occupancy: OccupancyGroup,
    pub net_area_m2: f64,
    pub load_factor_m2_per_person: f64,
    pub occupant_load: u64,
    pub min_exits_required: u32,
    pub required_egress_width_mm: f64,
}

/// Live IBC life-safety egress & BOMA efficiency report.
#[derive(Debug, Clone, PartialEq)]
pub struct LifeSafetyEgressReport {
    pub sprinklered: bool,
    pub rows: Vec<AreaEgressRow>,
    pub total_gross_area_m2: f64,
    pub total_rentable_area_m2: f64,
    pub total_usable_area_m2: f64,
    pub efficiency_ratio: Option<f64>,
    pub total_occupants: u64,
}

impl LifeSafetyEgressReport {
    pub fn to_markdown(&self) -> String {
        let mut out = String::from(
            "| Number | Name | Occupancy | Area (m2) | Occupants | Min Exits | Egress Width (mm) |\n|---|---|---|---:|---:|---:|---:|\n",
        );
        for r in &self.rows {
            out.push_str(&format!(
                "| {} | {} | {} | {:.2} | {} | {} | {:.1} |\n",
                escape_md_cell(&r.number),
                escape_md_cell(&r.name),
                r.occupancy.label(),
                r.net_area_m2,
                r.occupant_load,
                r.min_exits_required,
                r.required_egress_width_mm
            ));
        }
        out
    }

    pub fn to_csv(&self) -> String {
        let mut out = String::from("Number,Name,Occupancy,Area_m2,Occupants,Min_Exits,Egress_Width_mm\n");
        for r in &self.rows {
            out.push_str(&format!(
                "{},{},{},{:.2},{},{},{:.1}\n",
                escape_csv_cell(&r.number),
                escape_csv_cell(&r.name),
                escape_csv_cell(r.occupancy.label()),
                r.net_area_m2,
                r.occupant_load,
                r.min_exits_required,
                r.required_egress_width_mm
            ));
        }
        out
    }
}

// ============================================================================
// 3. Reusable Model Groups & Fabrication Assemblies
// ============================================================================

/// Reusable model group definition (`OST_IOSModelGroups`, `-2_000_095`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelGroupTypeSpec {
    pub id: u32,
    pub name: String,
    pub member_ids: Vec<u32>,
}

impl ModelGroupTypeSpec {
    pub fn validate(&self) -> Result<(), WriteError> {
        check_elem_id("model_group_type.id", self.id)?;
        check_clean_nonempty("model_group_type.name", &self.name)?;
        if self.member_ids.is_empty() || self.member_ids.len() > MAX_GROUP_MEMBERS {
            return Err(WriteError::InvalidField("model_group_type.member_ids", format!("must contain 1..={MAX_GROUP_MEMBERS} members")));
        }
        let mut seen = BTreeSet::new();
        for &mid in &self.member_ids {
            check_elem_id("model_group_type.member_ids", mid)?;
            if mid == self.id {
                return Err(WriteError::InvalidField("model_group_type.member_ids", "group cannot reference itself".to_string()));
            }
            if !seen.insert(mid) {
                return Err(WriteError::InvalidField("model_group_type.member_ids", format!("duplicate member_id {mid}")));
            }
        }
        Ok(())
    }
}

/// Placed instance of a [`ModelGroupTypeSpec`] (`OST_IOSModelGroups`, `-2_000_095`).
#[derive(Debug, Clone, PartialEq)]
pub struct ModelGroupInstanceSpec {
    pub id: u32,
    pub group_type_id: u32,
    pub level_id: u32,
    pub transform: Transform3D,
    pub partition_id: Option<u32>,
}

impl ModelGroupInstanceSpec {
    pub fn validate(&self) -> Result<(), WriteError> {
        check_elem_id("model_group_instance.id", self.id)?;
        check_elem_id("model_group_instance.group_type_id", self.group_type_id)?;
        check_elem_id("model_group_instance.level_id", self.level_id)?;
        self.transform.validate()?;
        check_partition_id("model_group_instance.partition_id", self.partition_id)?;
        Ok(())
    }

    pub fn bounds_ft(&self) -> Result<FeetBox, WriteError> {
        let o = self.transform.origin_m;
        FeetBox::from_feet(
            [(o[0] - 0.1) / METERS_PER_FOOT, (o[1] - 0.1) / METERS_PER_FOOT, (o[2] - 0.1) / METERS_PER_FOOT],
            [(o[0] + 0.1) / METERS_PER_FOOT, (o[1] + 0.1) / METERS_PER_FOOT, (o[2] + 0.1) / METERS_PER_FOOT],
        )
    }
}

/// Shop-drawing / prefabrication assembly (`OST_Assemblies`, `-2_000_267`).
#[derive(Debug, Clone, PartialEq)]
pub struct AssemblySpec {
    pub id: u32,
    pub name: String,
    pub assembly_code: String,
    pub member_ids: Vec<u32>,
    pub origin_m: [f64; 3],
    pub estimated_mass_kg: f64,
    pub sheet_id: Option<u32>,
    pub partition_id: Option<u32>,
}

impl AssemblySpec {
    pub fn validate(&self) -> Result<(), WriteError> {
        check_elem_id("assembly.id", self.id)?;
        check_clean_nonempty("assembly.name", &self.name)?;
        check_clean_nonempty("assembly.assembly_code", &self.assembly_code)?;
        if self.member_ids.is_empty() || self.member_ids.len() > MAX_ASSEMBLY_MEMBERS {
            return Err(WriteError::InvalidField("assembly.member_ids", format!("must contain 1..={MAX_ASSEMBLY_MEMBERS} members")));
        }
        let mut seen = BTreeSet::new();
        for &mid in &self.member_ids {
            check_elem_id("assembly.member_ids", mid)?;
            if mid == self.id {
                return Err(WriteError::InvalidField("assembly.member_ids", "assembly cannot reference itself".to_string()));
            }
            if !seen.insert(mid) {
                return Err(WriteError::InvalidField("assembly.member_ids", format!("duplicate member_id {mid}")));
            }
        }
        if self.origin_m.iter().any(|v| !v.is_finite()) {
            return Err(WriteError::InvalidField("assembly.origin_m", "origin_m must be finite".to_string()));
        }
        check_finite_nonneg("assembly.estimated_mass_kg", self.estimated_mass_kg)?;
        if let Some(sid) = self.sheet_id {
            check_elem_id("assembly.sheet_id", sid)?;
        }
        check_partition_id("assembly.partition_id", self.partition_id)?;
        Ok(())
    }

    pub fn bounds_ft(&self) -> Result<FeetBox, WriteError> {
        let o = self.origin_m;
        FeetBox::from_feet(
            [(o[0] - 0.15) / METERS_PER_FOOT, (o[1] - 0.15) / METERS_PER_FOOT, (o[2] - 0.15) / METERS_PER_FOOT],
            [(o[0] + 0.15) / METERS_PER_FOOT, (o[1] + 0.15) / METERS_PER_FOOT, (o[2] + 0.15) / METERS_PER_FOOT],
        )
    }
}

// ============================================================================
// 4. 2D Detail Components & Structural Steel Connections
// ============================================================================

/// Placed 2D detail family instance (`OST_DetailComponents`, `-2_002_000`) on a [`crate::ViewSpec`].
#[derive(Debug, Clone, PartialEq)]
pub struct DetailComponentSpec {
    pub id: u32,
    pub view_id: u32,
    pub family_name: String,
    pub type_name: String,
    pub origin_m: [f64; 2],
    pub width_m: f64,
    pub height_m: f64,
    pub rotation_deg: f64,
    pub mirrored: bool,
    pub draw_order: i32,
    pub partition_id: Option<u32>,
}

impl DetailComponentSpec {
    pub fn validate(&self) -> Result<(), WriteError> {
        check_elem_id("detail_component.id", self.id)?;
        check_elem_id("detail_component.view_id", self.view_id)?;
        check_clean_nonempty("detail_component.family_name", &self.family_name)?;
        check_clean_nonempty("detail_component.type_name", &self.type_name)?;
        if !self.origin_m[0].is_finite() || !self.origin_m[1].is_finite() {
            return Err(WriteError::InvalidField("detail_component.origin_m", "origin_m must be finite".to_string()));
        }
        check_finite_pos("detail_component.width_m", self.width_m)?;
        check_finite_pos("detail_component.height_m", self.height_m)?;
        if !self.rotation_deg.is_finite() {
            return Err(WriteError::InvalidField("detail_component.rotation_deg", "rotation_deg must be finite".to_string()));
        }
        check_partition_id("detail_component.partition_id", self.partition_id)?;
        Ok(())
    }

    pub fn bounds_ft(&self) -> Result<FeetBox, WriteError> {
        let hw = 0.5 * self.width_m;
        let hh = 0.5 * self.height_m;
        let r = (hw * hw + hh * hh).sqrt();
        FeetBox::from_feet(
            [(self.origin_m[0] - r) / METERS_PER_FOOT, (self.origin_m[1] - r) / METERS_PER_FOOT, -0.01],
            [(self.origin_m[0] + r) / METERS_PER_FOOT, (self.origin_m[1] + r) / METERS_PER_FOOT, 0.01],
        )
    }
}

/// Structural steel connection classification (`OST_StructConnections`, `-2_009_030`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SteelConnectionKind {
    ShearTab,
    MomentEndPlate,
    BasePlate,
    GussetBrace,
    SplicePlate,
}

impl SteelConnectionKind {
    const fn to_u8(self) -> u8 {
        match self {
            Self::ShearTab => 0,
            Self::MomentEndPlate => 1,
            Self::BasePlate => 2,
            Self::GussetBrace => 3,
            Self::SplicePlate => 4,
        }
    }

    fn from_u8(v: u8) -> Result<Self, WriteError> {
        match v {
            0 => Ok(Self::ShearTab),
            1 => Ok(Self::MomentEndPlate),
            2 => Ok(Self::BasePlate),
            3 => Ok(Self::GussetBrace),
            4 => Ok(Self::SplicePlate),
            _ => Err(WriteError::InvalidField("structural_connection.kind", format!("unknown SteelConnectionKind tag {v}"))),
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::ShearTab => "ShearTab",
            Self::MomentEndPlate => "MomentEndPlate",
            Self::BasePlate => "BasePlate",
            Self::GussetBrace => "GussetBrace",
            Self::SplicePlate => "SplicePlate",
        }
    }
}

/// High-strength structural bolt grade (AISC / ISO 898-1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoltGrade {
    A325,
    A490,
    Iso8_8,
    Iso10_9,
}

impl BoltGrade {
    const fn to_u8(self) -> u8 {
        match self {
            Self::A325 => 0,
            Self::A490 => 1,
            Self::Iso8_8 => 2,
            Self::Iso10_9 => 3,
        }
    }

    fn from_u8(v: u8) -> Result<Self, WriteError> {
        match v {
            0 => Ok(Self::A325),
            1 => Ok(Self::A490),
            2 => Ok(Self::Iso8_8),
            3 => Ok(Self::Iso10_9),
            _ => Err(WriteError::InvalidField("structural_connection.bolt_grade", format!("unknown BoltGrade tag {v}"))),
        }
    }

    /// Nominal bolt shear strength `F_nv` in MPa (threads included in shear plane: A325-N = 372 MPa / 54 ksi, A490-N = 469 MPa / 68 ksi per AISC Table J3.2; ISO 898-1 8.8 / 10.9).
    pub const fn nominal_shear_mpa(self) -> f64 {
        match self {
            Self::A325 => 372.0,
            Self::A490 => 469.0,
            Self::Iso8_8 => 384.0,
            Self::Iso10_9 => 480.0,
        }
    }

    /// Nominal bolt tensile strength `F_nt` in MPa.
    pub const fn nominal_tensile_mpa(self) -> f64 {
        match self {
            Self::A325 => 620.0,
            Self::A490 => 780.0,
            Self::Iso8_8 => 600.0,
            Self::Iso10_9 => 750.0,
        }
    }
}

/// Structural steel connection (`OST_StructConnections`, `-2_009_030`) with AISC LRFD bolt-group data.
#[derive(Debug, Clone, PartialEq)]
pub struct StructuralConnectionSpec {
    pub id: u32,
    pub name: String,
    pub kind: SteelConnectionKind,
    pub primary_member_id: u32,
    pub secondary_member_id: Option<u32>,
    pub origin_m: [f64; 3],
    pub bolt_grade: BoltGrade,
    pub bolt_diameter_mm: f64,
    pub bolt_count: u16,
    pub plate_thickness_mm: f64,
    pub weld_size_mm: f64,
    pub design_shear_kn: f64,
    pub design_tension_kn: f64,
    pub partition_id: Option<u32>,
}

impl StructuralConnectionSpec {
    pub fn validate(&self) -> Result<(), WriteError> {
        check_elem_id("structural_connection.id", self.id)?;
        check_clean_nonempty("structural_connection.name", &self.name)?;
        check_elem_id("structural_connection.primary_member_id", self.primary_member_id)?;
        if let Some(sec) = self.secondary_member_id {
            check_elem_id("structural_connection.secondary_member_id", sec)?;
            if sec == self.primary_member_id {
                return Err(WriteError::InvalidField(
                    "structural_connection.secondary_member_id",
                    "secondary_member_id must differ from primary_member_id".to_string(),
                ));
            }
        }
        if self.origin_m.iter().any(|v| !v.is_finite()) {
            return Err(WriteError::InvalidField("structural_connection.origin_m", "origin_m must be finite".to_string()));
        }
        if !self.bolt_diameter_mm.is_finite() || !(6.0..=64.0).contains(&self.bolt_diameter_mm) {
            return Err(WriteError::InvalidField("structural_connection.bolt_diameter_mm", "must be in [6, 64] mm".to_string()));
        }
        if self.bolt_count == 0 || self.bolt_count > 64 {
            return Err(WriteError::InvalidField("structural_connection.bolt_count", "must be in 1..=64".to_string()));
        }
        if !self.plate_thickness_mm.is_finite() || !(3.0..=150.0).contains(&self.plate_thickness_mm) {
            return Err(WriteError::InvalidField("structural_connection.plate_thickness_mm", "must be in [3, 150] mm".to_string()));
        }
        if !self.weld_size_mm.is_finite() || !(0.0..=50.0).contains(&self.weld_size_mm) {
            return Err(WriteError::InvalidField("structural_connection.weld_size_mm", "must be in [0, 50] mm".to_string()));
        }
        check_finite_nonneg("structural_connection.design_shear_kn", self.design_shear_kn)?;
        check_finite_nonneg("structural_connection.design_tension_kn", self.design_tension_kn)?;
        check_partition_id("structural_connection.partition_id", self.partition_id)?;
        Ok(())
    }

    pub fn bounds_ft(&self) -> Result<FeetBox, WriteError> {
        let o = self.origin_m;
        FeetBox::from_feet(
            [(o[0] - 0.1) / METERS_PER_FOOT, (o[1] - 0.1) / METERS_PER_FOOT, (o[2] - 0.1) / METERS_PER_FOOT],
            [(o[0] + 0.1) / METERS_PER_FOOT, (o[1] + 0.1) / METERS_PER_FOOT, (o[2] + 0.1) / METERS_PER_FOOT],
        )
    }
}

/// Computed LRFD bolt-group utilization row for a [`StructuralConnectionSpec`].
#[derive(Debug, Clone, PartialEq)]
pub struct SteelConnectionCheckRow {
    pub connection_id: u32,
    pub name: String,
    pub kind: SteelConnectionKind,
    pub phi_rn_shear_kn: f64,
    pub phi_rn_tension_kn: f64,
    pub shear_ratio: f64,
    pub tension_ratio: f64,
    pub combined_utilization: f64,
    pub passing: bool,
}

/// Live AISC LRFD steel connection utilization report.
#[derive(Debug, Clone, PartialEq)]
pub struct SteelConnectionReport {
    pub rows: Vec<SteelConnectionCheckRow>,
    pub failing_count: usize,
    pub max_utilization: f64,
}

impl SteelConnectionReport {
    pub fn to_markdown(&self) -> String {
        let mut out =
            String::from("| Connection | Kind | phiRn_V (kN) | phiRn_T (kN) | Combined D/C | Status |\n|---|---|---:|---:|---:|---|\n");
        for r in &self.rows {
            out.push_str(&format!(
                "| {} | {} | {:.1} | {:.1} | {:.3} | {} |\n",
                escape_md_cell(&r.name),
                r.kind.label(),
                r.phi_rn_shear_kn,
                r.phi_rn_tension_kn,
                r.combined_utilization,
                if r.passing { "PASS" } else { "OVERSTRESSED" }
            ));
        }
        out
    }

    pub fn to_csv(&self) -> String {
        let mut out = String::from("Connection,Kind,phiRn_V_kN,phiRn_T_kN,Combined_DC,Passing\n");
        for r in &self.rows {
            out.push_str(&format!(
                "{},{},{:.1},{:.1},{:.3},{}\n",
                escape_csv_cell(&r.name),
                r.kind.label(),
                r.phi_rn_shear_kn,
                r.phi_rn_tension_kn,
                r.combined_utilization,
                r.passing
            ));
        }
        out
    }
}

// ============================================================================
// 5. BuildingPerformanceCatalog (`RCBP` v1)
// ============================================================================

/// Lossless Phase 13 catalog stored in `/Global/BuildingPerformanceCatalog` (`RCBP` v1).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BuildingPerformanceCatalog {
    pub energy_spaces: Vec<EnergySpaceSpec>,
    pub hvac_zones: Vec<HvacZoneSpec>,
    pub area_schemes: Vec<AreaSchemeSpec>,
    pub areas: Vec<AreaSpec>,
    pub color_fill_schemes: Vec<ColorFillSchemeSpec>,
    pub model_group_types: Vec<ModelGroupTypeSpec>,
    pub model_group_instances: Vec<ModelGroupInstanceSpec>,
    pub assemblies: Vec<AssemblySpec>,
    pub detail_components: Vec<DetailComponentSpec>,
    pub structural_connections: Vec<StructuralConnectionSpec>,
}

impl BuildingPerformanceCatalog {
    pub fn is_empty(&self) -> bool {
        self.energy_spaces.is_empty()
            && self.hvac_zones.is_empty()
            && self.area_schemes.is_empty()
            && self.areas.is_empty()
            && self.color_fill_schemes.is_empty()
            && self.model_group_types.is_empty()
            && self.model_group_instances.is_empty()
            && self.assemblies.is_empty()
            && self.detail_components.is_empty()
            && self.structural_connections.is_empty()
    }
}

/// Standalone semantic validation of a [`BuildingPerformanceCatalog`].
pub fn validate_building_performance_catalog(cat: &BuildingPerformanceCatalog) -> Result<(), WriteError> {
    if cat.energy_spaces.len() > MAX_ENERGY_SPACES {
        return Err(WriteError::InvalidField("building_performance.energy_spaces", "exceeds cap".to_string()));
    }
    if cat.hvac_zones.len() > MAX_HVAC_ZONES {
        return Err(WriteError::InvalidField("building_performance.hvac_zones", "exceeds cap".to_string()));
    }
    if cat.area_schemes.len() > MAX_AREA_SCHEMES {
        return Err(WriteError::InvalidField("building_performance.area_schemes", "exceeds cap".to_string()));
    }
    if cat.areas.len() > MAX_AREAS {
        return Err(WriteError::InvalidField("building_performance.areas", "exceeds cap".to_string()));
    }
    if cat.color_fill_schemes.len() > MAX_COLOR_FILL_SCHEMES {
        return Err(WriteError::InvalidField("building_performance.color_fill_schemes", "exceeds cap".to_string()));
    }
    if cat.model_group_types.len() > MAX_MODEL_GROUP_TYPES {
        return Err(WriteError::InvalidField("building_performance.model_group_types", "exceeds cap".to_string()));
    }
    if cat.model_group_instances.len() > MAX_MODEL_GROUP_INSTANCES {
        return Err(WriteError::InvalidField("building_performance.model_group_instances", "exceeds cap".to_string()));
    }
    if cat.assemblies.len() > MAX_ASSEMBLIES {
        return Err(WriteError::InvalidField("building_performance.assemblies", "exceeds cap".to_string()));
    }
    if cat.detail_components.len() > MAX_DETAIL_COMPONENTS {
        return Err(WriteError::InvalidField("building_performance.detail_components", "exceeds cap".to_string()));
    }
    if cat.structural_connections.len() > MAX_STRUCTURAL_CONNECTIONS {
        return Err(WriteError::InvalidField("building_performance.structural_connections", "exceeds cap".to_string()));
    }

    let mut all_ids = BTreeSet::new();
    let mut register_id = |id: u32| -> Result<(), WriteError> {
        if !all_ids.insert(id) {
            return Err(WriteError::DuplicateElementId(id));
        }
        Ok(())
    };

    let mut space_ids = BTreeSet::new();
    let mut space_numbers = BTreeSet::new();
    for sp in &cat.energy_spaces {
        sp.validate()?;
        register_id(sp.id)?;
        space_ids.insert(sp.id);
        if !space_numbers.insert(sp.number.as_str()) {
            return Err(WriteError::InvalidField("energy_space.number", format!("duplicate space number '{}'", sp.number)));
        }
    }

    let mut zoned_spaces = BTreeSet::new();
    let mut zone_names = BTreeSet::new();
    for z in &cat.hvac_zones {
        z.validate()?;
        register_id(z.id)?;
        if !zone_names.insert(z.name.as_str()) {
            return Err(WriteError::InvalidField("hvac_zone.name", format!("duplicate zone name '{}'", z.name)));
        }
        for &sid in &z.space_ids {
            if !space_ids.contains(&sid) {
                return Err(WriteError::InvalidField("hvac_zone.space_ids", format!("unknown energy space id {sid}")));
            }
            if !zoned_spaces.insert(sid) {
                return Err(WriteError::InvalidField("hvac_zone.space_ids", format!("energy space {sid} assigned to multiple HVAC zones")));
            }
        }
    }

    let mut scheme_ids = BTreeSet::new();
    let mut scheme_names = BTreeSet::new();
    for sc in &cat.area_schemes {
        sc.validate()?;
        register_id(sc.id)?;
        scheme_ids.insert(sc.id);
        if !scheme_names.insert(sc.name.as_str()) {
            return Err(WriteError::InvalidField("area_scheme.name", format!("duplicate area scheme name '{}'", sc.name)));
        }
    }

    let mut area_keys = BTreeSet::new();
    for a in &cat.areas {
        a.validate()?;
        register_id(a.id)?;
        if !scheme_ids.contains(&a.scheme_id) {
            return Err(WriteError::InvalidField("area.scheme_id", format!("unknown area scheme id {}", a.scheme_id)));
        }
        if !area_keys.insert((a.scheme_id, a.number.as_str())) {
            return Err(WriteError::InvalidField("area.number", format!("duplicate area number '{}' in scheme {}", a.number, a.scheme_id)));
        }
    }

    let mut cf_names = BTreeSet::new();
    for cf in &cat.color_fill_schemes {
        cf.validate()?;
        register_id(cf.id)?;
        if !cf_names.insert(cf.name.as_str()) {
            return Err(WriteError::InvalidField("color_fill_scheme.name", format!("duplicate color fill scheme name '{}'", cf.name)));
        }
    }

    let mut group_type_ids = BTreeSet::new();
    let mut group_type_names = BTreeSet::new();
    for gt in &cat.model_group_types {
        gt.validate()?;
        register_id(gt.id)?;
        group_type_ids.insert(gt.id);
        if !group_type_names.insert(gt.name.as_str()) {
            return Err(WriteError::InvalidField("model_group_type.name", format!("duplicate model group type name '{}'", gt.name)));
        }
    }

    let mut group_inst_ids = BTreeSet::new();
    for gi in &cat.model_group_instances {
        gi.validate()?;
        register_id(gi.id)?;
        group_inst_ids.insert(gi.id);
        if !group_type_ids.contains(&gi.group_type_id) {
            return Err(WriteError::InvalidField(
                "model_group_instance.group_type_id",
                format!("unknown model group type id {}", gi.group_type_id),
            ));
        }
    }
    for gt in &cat.model_group_types {
        for &mid in &gt.member_ids {
            if group_type_ids.contains(&mid) || group_inst_ids.contains(&mid) {
                return Err(WriteError::InvalidField(
                    "model_group_type.member_ids",
                    format!("member {mid} cannot be another model group type or instance"),
                ));
            }
        }
    }

    let mut asm_codes = BTreeSet::new();
    for asm in &cat.assemblies {
        asm.validate()?;
        register_id(asm.id)?;
        if !asm_codes.insert(asm.assembly_code.as_str()) {
            return Err(WriteError::InvalidField("assembly.assembly_code", format!("duplicate assembly_code '{}'", asm.assembly_code)));
        }
    }

    for dc in &cat.detail_components {
        dc.validate()?;
        register_id(dc.id)?;
    }

    for sc in &cat.structural_connections {
        sc.validate()?;
        register_id(sc.id)?;
    }

    Ok(())
}

// ============================================================================
// 6. RvtWriter Live Phase 13 Builders, Validation & Analysis Engines
// ============================================================================

impl RvtWriter {
    pub fn add_energy_space(&mut self, spec: EnergySpaceSpec) -> &mut Self {
        self.energy_spaces.push(spec);
        self
    }

    pub fn add_hvac_zone(&mut self, spec: HvacZoneSpec) -> &mut Self {
        self.hvac_zones.push(spec);
        self
    }

    pub fn add_area_scheme(&mut self, spec: AreaSchemeSpec) -> &mut Self {
        self.area_schemes.push(spec);
        self
    }

    pub fn add_area(&mut self, spec: AreaSpec) -> &mut Self {
        self.areas.push(spec);
        self
    }

    pub fn add_color_fill_scheme(&mut self, spec: ColorFillSchemeSpec) -> &mut Self {
        self.color_fill_schemes.push(spec);
        self
    }

    pub fn add_model_group_type(&mut self, spec: ModelGroupTypeSpec) -> &mut Self {
        self.model_group_types.push(spec);
        self
    }

    pub fn add_model_group_instance(&mut self, spec: ModelGroupInstanceSpec) -> &mut Self {
        self.model_group_instances.push(spec);
        self
    }

    pub fn add_assembly(&mut self, spec: AssemblySpec) -> &mut Self {
        self.assemblies.push(spec);
        self
    }

    pub fn add_detail_component(&mut self, spec: DetailComponentSpec) -> &mut Self {
        self.detail_components.push(spec);
        self
    }

    pub fn add_structural_connection(&mut self, spec: StructuralConnectionSpec) -> &mut Self {
        self.structural_connections.push(spec);
        self
    }

    pub fn building_performance_catalog(&self) -> Option<BuildingPerformanceCatalog> {
        let cat = BuildingPerformanceCatalog {
            energy_spaces: self.energy_spaces.clone(),
            hvac_zones: self.hvac_zones.clone(),
            area_schemes: self.area_schemes.clone(),
            areas: self.areas.clone(),
            color_fill_schemes: self.color_fill_schemes.clone(),
            model_group_types: self.model_group_types.clone(),
            model_group_instances: self.model_group_instances.clone(),
            assemblies: self.assemblies.clone(),
            detail_components: self.detail_components.clone(),
            structural_connections: self.structural_connections.clone(),
        };
        if cat.is_empty() { None } else { Some(cat) }
    }

    pub(crate) fn validate_phase13(&self, ids: &mut BTreeSet<u32>) -> Result<(), WriteError> {
        let Some(cat) = self.building_performance_catalog() else {
            return Ok(());
        };
        validate_building_performance_catalog(&cat)?;

        let level_ids: BTreeSet<u32> = self.levels.iter().map(|l| l.id).collect();
        let room_ids: BTreeSet<u32> = self.elements.iter().filter(|e| e.category == CategoryId::Room).map(|e| e.id).collect();
        let view_ids: BTreeSet<u32> = self.views.iter().map(|v| v.id).collect();
        let sheet_ids: BTreeSet<u32> = self.sheets.iter().map(|s| s.id).collect();
        let model_elem_ids: BTreeSet<u32> = self
            .elements
            .iter()
            .map(|e| e.id)
            .chain(self.placed_family_geometries.iter().map(|p| p.id))
            .chain(self.direct_geometry_elements.iter().map(|d| d.id))
            .chain(self.rebars.iter().map(|r| r.id))
            .collect();
        let structural_member_ids: BTreeSet<u32> = self
            .elements
            .iter()
            .filter(|e| matches!(e.category, CategoryId::StructuralColumn | CategoryId::Beam | CategoryId::StructuralFoundation))
            .map(|e| e.id)
            .chain(self.analytical_members.iter().map(|m| m.id))
            .collect();

        let mut register = |id: u32| -> Result<(), WriteError> {
            if !ids.insert(id) {
                return Err(WriteError::DuplicateElementId(id));
            }
            Ok(())
        };

        for sp in &self.energy_spaces {
            register(sp.id)?;
            if !level_ids.contains(&sp.level_id) {
                return Err(WriteError::InvalidField("energy_space.level_id", format!("unknown level_id {}", sp.level_id)));
            }
            if let Some(rid) = sp.room_id
                && !room_ids.contains(&rid)
            {
                return Err(WriteError::InvalidField("energy_space.room_id", format!("unknown room_id {rid}")));
            }
        }
        for z in &self.hvac_zones {
            register(z.id)?;
        }
        for sc in &self.area_schemes {
            register(sc.id)?;
        }
        for a in &self.areas {
            register(a.id)?;
            if !level_ids.contains(&a.level_id) {
                return Err(WriteError::InvalidField("area.level_id", format!("unknown level_id {}", a.level_id)));
            }
        }
        for cf in &self.color_fill_schemes {
            register(cf.id)?;
        }
        for gt in &self.model_group_types {
            register(gt.id)?;
            for &mid in &gt.member_ids {
                if !model_elem_ids.contains(&mid) {
                    return Err(WriteError::InvalidField("model_group_type.member_ids", format!("unknown model element {mid}")));
                }
            }
        }
        for gi in &self.model_group_instances {
            register(gi.id)?;
            if !level_ids.contains(&gi.level_id) {
                return Err(WriteError::InvalidField("model_group_instance.level_id", format!("unknown level_id {}", gi.level_id)));
            }
        }
        for asm in &self.assemblies {
            register(asm.id)?;
            for &mid in &asm.member_ids {
                if !model_elem_ids.contains(&mid) {
                    return Err(WriteError::InvalidField("assembly.member_ids", format!("unknown model element {mid}")));
                }
            }
            if let Some(sid) = asm.sheet_id
                && !sheet_ids.contains(&sid)
            {
                return Err(WriteError::InvalidField("assembly.sheet_id", format!("unknown sheet_id {sid}")));
            }
        }
        for dc in &self.detail_components {
            register(dc.id)?;
            if !view_ids.contains(&dc.view_id) {
                return Err(WriteError::InvalidField("detail_component.view_id", format!("unknown view_id {}", dc.view_id)));
            }
        }
        for sc in &self.structural_connections {
            register(sc.id)?;
            if !structural_member_ids.contains(&sc.primary_member_id) {
                return Err(WriteError::InvalidField(
                    "structural_connection.primary_member_id",
                    format!("unknown structural member {}", sc.primary_member_id),
                ));
            }
            if let Some(sec) = sc.secondary_member_id
                && !structural_member_ids.contains(&sec)
            {
                return Err(WriteError::InvalidField(
                    "structural_connection.secondary_member_id",
                    format!("unknown structural member {sec}"),
                ));
            }
        }
        Ok(())
    }

    /// Live building energy & thermal load analysis across all [`EnergySpaceSpec`]s and [`HvacZoneSpec`]s.
    pub fn analyze_energy_performance(
        &self,
        winter_outdoor_c: f64,
        summer_outdoor_c: f64,
        lpd_limit_w_m2: f64,
    ) -> Result<EnergyPerformanceReport, WriteError> {
        if !winter_outdoor_c.is_finite() || !summer_outdoor_c.is_finite() || summer_outdoor_c <= winter_outdoor_c {
            return Err(WriteError::InvalidField(
                "energy_analysis.outdoor_temp",
                "outdoor temperatures must be finite with summer_outdoor_c > winter_outdoor_c".to_string(),
            ));
        }
        check_finite_pos("energy_analysis.lpd_limit_w_m2", lpd_limit_w_m2)?;
        if let Some(cat) = self.building_performance_catalog() {
            validate_building_performance_catalog(&cat)?;
        }

        let mut spaces = Vec::with_capacity(self.energy_spaces.len());
        let mut space_by_id = BTreeMap::new();
        let mut total_conditioned_area_m2 = 0.0;
        let mut total_heating_load_w = 0.0;
        let mut total_cooling_load_w = 0.0;
        let mut lpd_violations = 0usize;

        for sp in &self.energy_spaces {
            let ua_w_k: f64 = sp.envelope_surfaces.iter().map(|s| s.area_m2 * s.u_value_w_m2k).sum();
            let dt_heat = (sp.heating_setpoint_c - winter_outdoor_c).max(0.0);
            let dt_cool = (summer_outdoor_c - sp.cooling_setpoint_c).max(0.0);
            let envelope_heating_w = ua_w_k * dt_heat;
            let envelope_cooling_w = ua_w_k * dt_cool;
            let infiltration_heating_w = AIR_INFILTRATION_W_M3K * sp.infiltration_ach * sp.volume_m3 * dt_heat;
            let infiltration_cooling_w = AIR_INFILTRATION_W_M3K * sp.infiltration_ach * sp.volume_m3 * dt_cool;
            let ventilation_l_s = sp.occupant_count * sp.outdoor_air_l_s_person;
            let ventilation_heating_w = AIR_VENTILATION_W_LSK * ventilation_l_s * dt_heat;
            let ventilation_cooling_w = AIR_VENTILATION_W_LSK * ventilation_l_s * dt_cool;
            let internal_gains_w = (sp.lighting_w_m2 + sp.equipment_w_m2) * sp.floor_area_m2 + sp.occupant_count * OCCUPANT_SENSIBLE_W;

            let (space_heat, space_cool) = if sp.condition == SpaceConditionKind::Conditioned {
                total_conditioned_area_m2 += sp.floor_area_m2;
                (
                    envelope_heating_w + infiltration_heating_w + ventilation_heating_w,
                    envelope_cooling_w + infiltration_cooling_w + ventilation_cooling_w + internal_gains_w,
                )
            } else {
                (0.0, 0.0)
            };
            total_heating_load_w += space_heat;
            total_cooling_load_w += space_cool;

            let lpd_compliant = sp.lighting_w_m2 <= lpd_limit_w_m2;
            if !lpd_compliant {
                lpd_violations += 1;
            }
            let summary = SpaceEnergySummary {
                space_id: sp.id,
                number: sp.number.clone(),
                name: sp.name.clone(),
                condition: sp.condition,
                floor_area_m2: sp.floor_area_m2,
                ua_w_k,
                envelope_heating_w,
                envelope_cooling_w,
                infiltration_heating_w,
                ventilation_l_s,
                ventilation_heating_w,
                internal_gains_w,
                total_heating_load_w: space_heat,
                total_cooling_load_w: space_cool,
                lpd_compliant,
            };
            space_by_id.insert(sp.id, summary.clone());
            spaces.push(summary);
        }

        let mut zones = Vec::with_capacity(self.hvac_zones.len());
        for z in &self.hvac_zones {
            let mut z_area = 0.0;
            let mut z_heat = 0.0;
            let mut z_cool = 0.0;
            for &sid in &z.space_ids {
                if let Some(s) = space_by_id.get(&sid) {
                    z_area += s.floor_area_m2;
                    z_heat += s.total_heating_load_w;
                    z_cool += s.total_cooling_load_w;
                }
            }
            zones.push(ZoneEnergySummary {
                zone_id: z.id,
                name: z.name.clone(),
                service_kind: z.service_kind,
                space_count: z.space_ids.len(),
                total_area_m2: z_area,
                total_heating_load_w: z_heat,
                total_cooling_load_w: z_cool,
                heating_capacity_w: z.heating_capacity_w,
                cooling_capacity_w: z.cooling_capacity_w,
                undersized_heating: z_heat > z.heating_capacity_w,
                undersized_cooling: z_cool > z.cooling_capacity_w,
            });
        }

        Ok(EnergyPerformanceReport {
            winter_outdoor_c,
            summer_outdoor_c,
            lpd_limit_w_m2,
            spaces,
            zones,
            total_conditioned_area_m2,
            total_heating_load_w,
            total_cooling_load_w,
            lpd_violations,
        })
    }

    /// Clean-room gbXML 6.01 export of all [`EnergySpaceSpec`]s, [`HvacZoneSpec`]s, and envelope surfaces.
    /// When no explicit `energy_spaces` are authored, automatically synthesizes `<Space>` entries from
    /// committed `Room` elements and `<Surface>` entries from placed `Wall`/`Roof`/`Floor` envelope elements.
    pub fn export_gbxml(&self) -> Result<String, WriteError> {
        self.export_gbxml_with_room_meta(&BTreeMap::new())
    }

    /// Clean-room gbXML 6.01 export with optional `(name, number)` overrides for `CategoryId::Room` elements.
    pub fn export_gbxml_with_room_meta(&self, room_meta: &BTreeMap<u32, (String, String)>) -> Result<String, WriteError> {
        if let Some(cat) = self.building_performance_catalog() {
            validate_building_performance_catalog(&cat)?;
        }
        let mut out = String::from(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<gbXML version=\"6.01\" temperatureUnit=\"C\" lengthUnit=\"Meters\" areaUnit=\"SquareMeters\" volumeUnit=\"CubicMeters\">\n  <Campus id=\"campus-1\">\n    <Building id=\"building-1\">\n",
        );
        let mut synthesized_space_ids: Vec<(u32, Option<u64>)> = Vec::new();
        if !self.energy_spaces.is_empty() {
            for sp in &self.energy_spaces {
                let zone_attr = self
                    .hvac_zones
                    .iter()
                    .find(|z| z.space_ids.contains(&sp.id))
                    .map(|z| format!(" zoneIdRef=\"zone-{}\"", z.id))
                    .unwrap_or_default();
                out.push_str(&format!(
                    "      <Space id=\"space-{}\" conditionType=\"{}\"{}>\n        <Name>{}</Name>\n        <CADObjectId>{}</CADObjectId>\n        <Area>{:.4}</Area>\n        <Volume>{:.4}</Volume>\n        <PeopleNumber>{:.2}</PeopleNumber>\n        <LightPowerPerArea>{:.3}</LightPowerPerArea>\n        <EquipPowerPerArea>{:.3}</EquipPowerPerArea>\n      </Space>\n",
                    sp.id,
                    sp.condition.gbxml_label(),
                    zone_attr,
                    escape_xml(&sp.name),
                    escape_xml(&sp.number),
                    sp.floor_area_m2,
                    sp.volume_m3,
                    sp.occupant_count,
                    sp.lighting_w_m2,
                    sp.equipment_w_m2,
                ));
            }
        } else {
            // Synthesize <Space> entries from committed CategoryId::Room elements.
            let known_level_ids: std::collections::BTreeSet<u64> = self.levels.iter().map(|l| u64::from(l.id)).collect();
            for el in &self.elements {
                if !el.placed || el.category != CategoryId::Room {
                    continue;
                }
                let raw_dx = (el.bbox.max[0] - el.bbox.min[0]) * METERS_PER_FOOT;
                let raw_dy = (el.bbox.max[1] - el.bbox.min[1]) * METERS_PER_FOOT;
                let raw_dz = (el.bbox.max[2] - el.bbox.min[2]) * METERS_PER_FOOT;
                if !raw_dx.is_finite() || !raw_dy.is_finite() || !raw_dz.is_finite() {
                    continue;
                }
                let dx = raw_dx.max(0.1);
                let dy = raw_dy.max(0.1);
                let dz = raw_dz.max(2.4);
                let area_m2 = dx * dy;
                let volume_m3 = area_m2 * dz;
                if !area_m2.is_finite() || !volume_m3.is_finite() {
                    continue;
                }
                let (name, number) = room_meta.get(&el.id).cloned().unwrap_or_else(|| {
                    let tag_label = self
                        .annotation_tags
                        .iter()
                        .find(|t| t.host_element_id == el.id && !t.label_text.trim().is_empty())
                        .map(|t| t.label_text.trim().to_string());
                    let n = tag_label.unwrap_or_else(|| format!("Room {}", el.id));
                    (n, format!("RM-{}", el.id))
                });
                let people = (area_m2 / 18.6).ceil().max(1.0);
                let lvl_ref = el.refs.iter().copied().find(|r| known_level_ids.contains(r)).or_else(|| el.refs.first().copied());
                synthesized_space_ids.push((el.id, lvl_ref));
                out.push_str(&format!(
                    "      <Space id=\"space-{}\" conditionType=\"HeatedAndCooled\">\n        <Name>{}</Name>\n        <CADObjectId>{}</CADObjectId>\n        <Area>{:.4}</Area>\n        <Volume>{:.4}</Volume>\n        <PeopleNumber>{:.2}</PeopleNumber>\n        <LightPowerPerArea>10.000</LightPowerPerArea>\n        <EquipPowerPerArea>8.000</EquipPowerPerArea>\n      </Space>\n",
                    el.id,
                    escape_xml(&name),
                    escape_xml(&number),
                    area_m2,
                    volume_m3,
                    people,
                ));
            }
        }
        out.push_str("    </Building>\n");
        if !self.energy_spaces.is_empty() {
            for sp in &self.energy_spaces {
                for (idx, surf) in sp.envelope_surfaces.iter().enumerate() {
                    let shgc_xml =
                        surf.shgc.map(|s| format!("      <SolarHeatGain unit=\"Fraction\">{s:.3}</SolarHeatGain>\n")).unwrap_or_default();
                    out.push_str(&format!(
                        "    <Surface id=\"surf-{}-{idx}\" surfaceType=\"{}\">\n      <AdjacentSpaceId spaceIdRef=\"space-{}\"/>\n      <U-value unit=\"WPerSquareMeterK\">{:.4}</U-value>\n      <RectangularGeometry>\n        <Azimuth>{:.2}</Azimuth>\n        <Tilt>{:.2}</Tilt>\n        <Area>{:.4}</Area>\n      </RectangularGeometry>\n{}    </Surface>\n",
                        sp.id,
                        surf.kind.gbxml_type(),
                        sp.id,
                        surf.u_value_w_m2k,
                        surf.azimuth_deg,
                        surf.tilt_deg,
                        surf.area_m2,
                        shgc_xml,
                    ));
                }
            }
        } else if !synthesized_space_ids.is_empty() {
            // Synthesize exterior envelope <Surface> elements from placed Wall, Roof, and Floor elements.
            for (idx, el) in self.elements.iter().enumerate() {
                if !el.placed {
                    continue;
                }
                let dx = ((el.bbox.max[0] - el.bbox.min[0]) * METERS_PER_FOOT).max(0.05);
                let dy = ((el.bbox.max[1] - el.bbox.min[1]) * METERS_PER_FOOT).max(0.05);
                let dz = ((el.bbox.max[2] - el.bbox.min[2]) * METERS_PER_FOOT).max(0.05);
                let (surf_type, u_val, azimuth, tilt, area_m2) = match el.category {
                    CategoryId::Wall => {
                        let (len, az) = if dx >= dy { (dx, 180.0) } else { (dy, 90.0) };
                        ("ExteriorWall", 0.35, az, 90.0, (len * dz).max(0.1))
                    }
                    CategoryId::Roof => ("Roof", 0.20, 0.0, 0.0, (dx * dy).max(0.1)),
                    CategoryId::Floor => ("SlabOnGrade", 0.40, 0.0, 180.0, (dx * dy).max(0.1)),
                    _ => continue,
                };
                let adj_space_id = el
                    .refs
                    .first()
                    .and_then(|lvl| synthesized_space_ids.iter().find(|(_, sl)| *sl == Some(*lvl)).map(|(sid, _)| *sid))
                    .unwrap_or(synthesized_space_ids[0].0);
                out.push_str(&format!(
                    "    <Surface id=\"surf-{}-{idx}\" surfaceType=\"{surf_type}\">\n      <AdjacentSpaceId spaceIdRef=\"space-{adj_space_id}\"/>\n      <U-value unit=\"WPerSquareMeterK\">{u_val:.4}</U-value>\n      <RectangularGeometry>\n        <Azimuth>{azimuth:.2}</Azimuth>\n        <Tilt>{tilt:.2}</Tilt>\n        <Area>{area_m2:.4}</Area>\n      </RectangularGeometry>\n    </Surface>\n",
                    el.id,
                ));
            }
        }
        out.push_str("  </Campus>\n");
        for z in &self.hvac_zones {
            out.push_str(&format!(
                "  <Zone id=\"zone-{}\">\n    <Name>{}</Name>\n    <DesignSupplyAirflow unit=\"LitersPerSecond\">{:.2}</DesignSupplyAirflow>\n    <DesignCoolLoad unit=\"Watts\">{:.1}</DesignCoolLoad>\n    <DesignHeatLoad unit=\"Watts\">{:.1}</DesignHeatLoad>\n  </Zone>\n",
                z.id,
                escape_xml(&z.name),
                z.design_supply_airflow_l_s,
                z.cooling_capacity_w,
                z.heating_capacity_w,
            ));
        }
        out.push_str("</gbXML>\n");
        Ok(out)
    }

    /// Live IBC Table 1004.5 / 1006.3.2 / §1005.3.2 life-safety egress & BOMA efficiency report.
    pub fn analyze_life_safety_egress(&self, sprinklered: bool) -> Result<LifeSafetyEgressReport, WriteError> {
        if let Some(cat) = self.building_performance_catalog() {
            validate_building_performance_catalog(&cat)?;
        }
        let scheme_map: BTreeMap<u32, &AreaSchemeSpec> = self.area_schemes.iter().map(|s| (s.id, s)).collect();
        let mm_per_occ = if sprinklered { 3.81 } else { 5.08 };
        let mut rows = Vec::with_capacity(self.areas.len());
        let mut total_gross = 0.0;
        let mut total_rentable = 0.0;
        let mut total_usable = 0.0;
        let mut total_occupants = 0u64;

        for a in &self.areas {
            let scheme = scheme_map
                .get(&a.scheme_id)
                .ok_or_else(|| WriteError::InvalidField("area.scheme_id", format!("unknown area scheme {}", a.scheme_id)))?;
            let area = a.net_area_m2();
            match scheme.kind {
                AreaSchemeKind::GrossBuilding => total_gross += area,
                AreaSchemeKind::RentableBoma => total_rentable += area,
                AreaSchemeKind::Usable => total_usable += area,
                AreaSchemeKind::Custom => {}
            }
            let lf = a.custom_load_factor_m2_per_person.unwrap_or_else(|| a.occupancy.default_load_factor_m2_per_person());
            let occ = (area / lf).ceil().max(1.0) as u64;
            let min_exits = match occ {
                0..=49 => 1,
                50..=500 => 2,
                501..=1000 => 3,
                _ => 4,
            };
            let egress_width_mm = (occ as f64 * mm_per_occ).max(915.0);
            total_occupants = total_occupants.saturating_add(occ);
            rows.push(AreaEgressRow {
                area_id: a.id,
                scheme_name: scheme.name.clone(),
                number: a.number.clone(),
                name: a.name.clone(),
                occupancy: a.occupancy,
                net_area_m2: area,
                load_factor_m2_per_person: lf,
                occupant_load: occ,
                min_exits_required: min_exits,
                required_egress_width_mm: egress_width_mm,
            });
        }

        let net_for_efficiency = if total_rentable > 0.0 { total_rentable } else { total_usable };
        let efficiency_ratio = if total_gross > 0.0 && net_for_efficiency > 0.0 { Some(net_for_efficiency / total_gross) } else { None };

        Ok(LifeSafetyEgressReport {
            sprinklered,
            rows,
            total_gross_area_m2: total_gross,
            total_rentable_area_m2: total_rentable,
            total_usable_area_m2: total_usable,
            efficiency_ratio,
            total_occupants,
        })
    }

    /// Live AISC 360 LRFD bolt-group shear + tension utilization check across all [`StructuralConnectionSpec`]s.
    pub fn analyze_steel_connections(&self) -> Result<SteelConnectionReport, WriteError> {
        if let Some(cat) = self.building_performance_catalog() {
            validate_building_performance_catalog(&cat)?;
        }
        let mut rows = Vec::with_capacity(self.structural_connections.len());
        let mut failing_count = 0usize;
        let mut max_utilization = 0.0f64;

        for sc in &self.structural_connections {
            let r = 0.5 * sc.bolt_diameter_mm;
            let a_b_mm2 = PI * r * r;
            let n = f64::from(sc.bolt_count);
            // MPa * mm^2 = N -> divide by 1000 for kN.
            let phi_rn_v = AISC_BOLT_PHI * n * sc.bolt_grade.nominal_shear_mpa() * a_b_mm2 / 1000.0;
            let phi_rn_t = AISC_BOLT_PHI * n * sc.bolt_grade.nominal_tensile_mpa() * a_b_mm2 / 1000.0;
            let shear_ratio = sc.design_shear_kn / phi_rn_v;
            let tension_ratio = sc.design_tension_kn / phi_rn_t;
            // AISC 360-16/22 §J3.7 Eq. J3-3a: F'_nt / F_nt = min(1.3 - f_rv / (phi * F_nv), 1.0)
            let combined = if sc.design_tension_kn == 0.0 {
                shear_ratio
            } else {
                let reduced_t_factor = (1.3 - shear_ratio).min(1.0);
                let combined_tension_ratio = if reduced_t_factor <= 0.0 { f64::INFINITY } else { tension_ratio / reduced_t_factor };
                shear_ratio.max(combined_tension_ratio)
            };
            let passing = combined <= 1.0;
            if !passing {
                failing_count += 1;
            }
            max_utilization = max_utilization.max(combined);
            rows.push(SteelConnectionCheckRow {
                connection_id: sc.id,
                name: sc.name.clone(),
                kind: sc.kind,
                phi_rn_shear_kn: phi_rn_v,
                phi_rn_tension_kn: phi_rn_t,
                shear_ratio,
                tension_ratio,
                combined_utilization: combined,
                passing,
            });
        }

        Ok(SteelConnectionReport { rows, failing_count, max_utilization })
    }
}

// ============================================================================
// 7. Binary Codec for `/Global/BuildingPerformanceCatalog` (`RCBP` v1)
// ============================================================================

fn put_u8(buf: &mut Vec<u8>, v: u8) {
    buf.push(v);
}

fn put_u16(buf: &mut Vec<u8>, v: u16) {
    buf.extend_from_slice(&v.to_le_bytes());
}

fn put_u32(buf: &mut Vec<u8>, v: u32) {
    buf.extend_from_slice(&v.to_le_bytes());
}

fn put_i32(buf: &mut Vec<u8>, v: i32) {
    buf.extend_from_slice(&v.to_le_bytes());
}

fn put_i64(buf: &mut Vec<u8>, v: i64) {
    buf.extend_from_slice(&v.to_le_bytes());
}

fn put_f64(buf: &mut Vec<u8>, v: f64) {
    buf.extend_from_slice(&v.to_le_bytes());
}

fn put_str(buf: &mut Vec<u8>, s: &str) {
    put_u32(buf, s.len() as u32);
    buf.extend_from_slice(s.as_bytes());
}

fn put_opt_u32(buf: &mut Vec<u8>, v: Option<u32>) {
    match v {
        Some(x) => {
            put_u8(buf, 1);
            put_u32(buf, x);
        }
        None => put_u8(buf, 0),
    }
}

fn put_opt_f64(buf: &mut Vec<u8>, v: Option<f64>) {
    match v {
        Some(x) => {
            put_u8(buf, 1);
            put_f64(buf, x);
        }
        None => put_u8(buf, 0),
    }
}

fn put_vec_u32(buf: &mut Vec<u8>, items: &[u32]) {
    put_u32(buf, items.len() as u32);
    for &x in items {
        put_u32(buf, x);
    }
}

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], WriteError> {
        if self.pos.checked_add(n).is_none_or(|end| end > self.data.len()) {
            return Err(WriteError::InvalidField("rcbp", "unexpected EOF in BuildingPerformanceCatalog".to_string()));
        }
        let s = &self.data[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }

    fn u8(&mut self) -> Result<u8, WriteError> {
        Ok(self.take(1)?[0])
    }

    fn bool(&mut self) -> Result<bool, WriteError> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            v => Err(WriteError::InvalidField("rcbp", format!("invalid bool tag {v}"))),
        }
    }

    fn u16(&mut self) -> Result<u16, WriteError> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    fn u32(&mut self) -> Result<u32, WriteError> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn i32(&mut self) -> Result<i32, WriteError> {
        let b = self.take(4)?;
        Ok(i32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn i64(&mut self) -> Result<i64, WriteError> {
        let b = self.take(8)?;
        Ok(i64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]))
    }

    fn f64(&mut self) -> Result<f64, WriteError> {
        let b = self.take(8)?;
        Ok(f64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]))
    }

    fn count(&mut self, field: &'static str, max: usize) -> Result<usize, WriteError> {
        let n = self.u32()? as usize;
        if n > max {
            return Err(WriteError::InvalidField(field, format!("count {n} exceeds cap {max}")));
        }
        Ok(n)
    }

    fn string(&mut self) -> Result<String, WriteError> {
        let len = self.count("rcbp.str", MAX_STR_LEN)?;
        let bytes = self.take(len)?;
        std::str::from_utf8(bytes).map(ToString::to_string).map_err(|_| WriteError::InvalidField("rcbp.str", "invalid UTF-8".to_string()))
    }

    fn opt_u32(&mut self) -> Result<Option<u32>, WriteError> {
        if self.bool()? { Ok(Some(self.u32()?)) } else { Ok(None) }
    }

    fn opt_f64(&mut self) -> Result<Option<f64>, WriteError> {
        if self.bool()? { Ok(Some(self.f64()?)) } else { Ok(None) }
    }

    fn vec_u32(&mut self, field: &'static str, max: usize) -> Result<Vec<u32>, WriteError> {
        let n = self.count(field, max)?;
        let mut out = Vec::with_capacity(n);
        for _ in 0..n {
            out.push(self.u32()?);
        }
        Ok(out)
    }
}

/// Encode a [`BuildingPerformanceCatalog`] into gzip-compressed `RCBP` v1 bytes.
pub fn encode_building_performance_catalog(cat: &BuildingPerformanceCatalog) -> Result<Vec<u8>, WriteError> {
    validate_building_performance_catalog(cat)?;
    let mut raw = Vec::new();
    raw.extend_from_slice(RCBP_MAGIC);
    put_u32(&mut raw, RCBP_VERSION);

    // 1. Energy spaces
    put_u32(&mut raw, cat.energy_spaces.len() as u32);
    for sp in &cat.energy_spaces {
        put_u32(&mut raw, sp.id);
        put_str(&mut raw, &sp.name);
        put_str(&mut raw, &sp.number);
        put_u32(&mut raw, sp.level_id);
        put_opt_u32(&mut raw, sp.room_id);
        put_u8(&mut raw, sp.condition.to_u8());
        put_f64(&mut raw, sp.floor_area_m2);
        put_f64(&mut raw, sp.volume_m3);
        put_f64(&mut raw, sp.occupant_count);
        put_f64(&mut raw, sp.lighting_w_m2);
        put_f64(&mut raw, sp.equipment_w_m2);
        put_f64(&mut raw, sp.outdoor_air_l_s_person);
        put_f64(&mut raw, sp.heating_setpoint_c);
        put_f64(&mut raw, sp.cooling_setpoint_c);
        put_f64(&mut raw, sp.infiltration_ach);
        put_u32(&mut raw, sp.envelope_surfaces.len() as u32);
        for s in &sp.envelope_surfaces {
            put_u8(&mut raw, s.kind.to_u8());
            put_f64(&mut raw, s.area_m2);
            put_f64(&mut raw, s.u_value_w_m2k);
            put_opt_f64(&mut raw, s.shgc);
            put_f64(&mut raw, s.azimuth_deg);
            put_f64(&mut raw, s.tilt_deg);
        }
        for &v in &sp.bbox_min_m {
            put_f64(&mut raw, v);
        }
        for &v in &sp.bbox_max_m {
            put_f64(&mut raw, v);
        }
        put_opt_u32(&mut raw, sp.partition_id);
    }

    // 2. HVAC zones
    put_u32(&mut raw, cat.hvac_zones.len() as u32);
    for z in &cat.hvac_zones {
        put_u32(&mut raw, z.id);
        put_str(&mut raw, &z.name);
        put_u8(&mut raw, z.service_kind.to_u8());
        put_vec_u32(&mut raw, &z.space_ids);
        put_f64(&mut raw, z.design_supply_airflow_l_s);
        put_f64(&mut raw, z.cooling_capacity_w);
        put_f64(&mut raw, z.heating_capacity_w);
        put_opt_u32(&mut raw, z.partition_id);
    }

    // 3. Area schemes
    put_u32(&mut raw, cat.area_schemes.len() as u32);
    for sc in &cat.area_schemes {
        put_u32(&mut raw, sc.id);
        put_str(&mut raw, &sc.name);
        put_u8(&mut raw, sc.kind.to_u8());
        put_str(&mut raw, &sc.description);
    }

    // 4. Areas
    put_u32(&mut raw, cat.areas.len() as u32);
    for a in &cat.areas {
        put_u32(&mut raw, a.id);
        put_u32(&mut raw, a.scheme_id);
        put_u32(&mut raw, a.level_id);
        put_str(&mut raw, &a.name);
        put_str(&mut raw, &a.number);
        put_u8(&mut raw, a.occupancy.to_u8());
        put_opt_f64(&mut raw, a.custom_load_factor_m2_per_person);
        put_u32(&mut raw, a.boundary_m.len() as u32);
        for p in &a.boundary_m {
            put_f64(&mut raw, p[0]);
            put_f64(&mut raw, p[1]);
        }
        put_f64(&mut raw, a.elevation_m);
        put_opt_u32(&mut raw, a.partition_id);
    }

    // 5. Color fill schemes
    put_u32(&mut raw, cat.color_fill_schemes.len() as u32);
    for cf in &cat.color_fill_schemes {
        put_u32(&mut raw, cf.id);
        put_str(&mut raw, &cf.name);
        put_i64(&mut raw, cf.category.as_i64());
        put_str(&mut raw, &cf.parameter_name);
        put_u32(&mut raw, cf.swatches.len() as u32);
        for sw in &cf.swatches {
            put_str(&mut raw, &sw.label);
            put_str(&mut raw, &sw.match_value);
            raw.extend_from_slice(&sw.color_rgb);
        }
    }

    // 6. Model group types
    put_u32(&mut raw, cat.model_group_types.len() as u32);
    for gt in &cat.model_group_types {
        put_u32(&mut raw, gt.id);
        put_str(&mut raw, &gt.name);
        put_vec_u32(&mut raw, &gt.member_ids);
    }

    // 7. Model group instances
    put_u32(&mut raw, cat.model_group_instances.len() as u32);
    for gi in &cat.model_group_instances {
        put_u32(&mut raw, gi.id);
        put_u32(&mut raw, gi.group_type_id);
        put_u32(&mut raw, gi.level_id);
        for axis in &gi.transform.axes {
            for &v in axis {
                put_f64(&mut raw, v);
            }
        }
        for &v in &gi.transform.origin_m {
            put_f64(&mut raw, v);
        }
        put_opt_u32(&mut raw, gi.partition_id);
    }

    // 8. Assemblies
    put_u32(&mut raw, cat.assemblies.len() as u32);
    for asm in &cat.assemblies {
        put_u32(&mut raw, asm.id);
        put_str(&mut raw, &asm.name);
        put_str(&mut raw, &asm.assembly_code);
        put_vec_u32(&mut raw, &asm.member_ids);
        for &v in &asm.origin_m {
            put_f64(&mut raw, v);
        }
        put_f64(&mut raw, asm.estimated_mass_kg);
        put_opt_u32(&mut raw, asm.sheet_id);
        put_opt_u32(&mut raw, asm.partition_id);
    }

    // 9. Detail components
    put_u32(&mut raw, cat.detail_components.len() as u32);
    for dc in &cat.detail_components {
        put_u32(&mut raw, dc.id);
        put_u32(&mut raw, dc.view_id);
        put_str(&mut raw, &dc.family_name);
        put_str(&mut raw, &dc.type_name);
        put_f64(&mut raw, dc.origin_m[0]);
        put_f64(&mut raw, dc.origin_m[1]);
        put_f64(&mut raw, dc.width_m);
        put_f64(&mut raw, dc.height_m);
        put_f64(&mut raw, dc.rotation_deg);
        put_u8(&mut raw, u8::from(dc.mirrored));
        put_i32(&mut raw, dc.draw_order);
        put_opt_u32(&mut raw, dc.partition_id);
    }

    // 10. Structural steel connections
    put_u32(&mut raw, cat.structural_connections.len() as u32);
    for sc in &cat.structural_connections {
        put_u32(&mut raw, sc.id);
        put_str(&mut raw, &sc.name);
        put_u8(&mut raw, sc.kind.to_u8());
        put_u32(&mut raw, sc.primary_member_id);
        put_opt_u32(&mut raw, sc.secondary_member_id);
        for &v in &sc.origin_m {
            put_f64(&mut raw, v);
        }
        put_u8(&mut raw, sc.bolt_grade.to_u8());
        put_f64(&mut raw, sc.bolt_diameter_mm);
        put_u16(&mut raw, sc.bolt_count);
        put_f64(&mut raw, sc.plate_thickness_mm);
        put_f64(&mut raw, sc.weld_size_mm);
        put_f64(&mut raw, sc.design_shear_kn);
        put_f64(&mut raw, sc.design_tension_kn);
        put_opt_u32(&mut raw, sc.partition_id);
    }

    gzip(&raw)
}

/// Decode and strictly validate a gzip-compressed `RCBP` v1 [`BuildingPerformanceCatalog`].
pub fn decode_building_performance_catalog(gz_bytes: &[u8]) -> Result<BuildingPerformanceCatalog, WriteError> {
    let decoder = GzDecoder::new(gz_bytes);
    let mut raw = Vec::new();
    let mut limited = decoder.take((MAX_BUILDING_PERFORMANCE_CATALOG_DECOMPRESSED_BYTES + 1) as u64);
    limited.read_to_end(&mut raw)?;
    if raw.len() > MAX_BUILDING_PERFORMANCE_CATALOG_DECOMPRESSED_BYTES {
        return Err(WriteError::InvalidField(
            "rcbp",
            format!("decompressed BuildingPerformanceCatalog exceeds {MAX_BUILDING_PERFORMANCE_CATALOG_DECOMPRESSED_BYTES} bytes"),
        ));
    }

    let mut r = Reader::new(&raw);
    if r.take(4)? != RCBP_MAGIC {
        return Err(WriteError::InvalidField("rcbp", "invalid RCBP magic header".to_string()));
    }
    let version = r.u32()?;
    if version != RCBP_VERSION {
        return Err(WriteError::InvalidField("rcbp", format!("unsupported RCBP version {version}")));
    }

    // 1. Energy spaces
    let n_spaces = r.count("rcbp.energy_spaces", MAX_ENERGY_SPACES)?;
    let mut energy_spaces = Vec::with_capacity(n_spaces);
    for _ in 0..n_spaces {
        let id = r.u32()?;
        let name = r.string()?;
        let number = r.string()?;
        let level_id = r.u32()?;
        let room_id = r.opt_u32()?;
        let condition = SpaceConditionKind::from_u8(r.u8()?)?;
        let floor_area_m2 = r.f64()?;
        let volume_m3 = r.f64()?;
        let occupant_count = r.f64()?;
        let lighting_w_m2 = r.f64()?;
        let equipment_w_m2 = r.f64()?;
        let outdoor_air_l_s_person = r.f64()?;
        let heating_setpoint_c = r.f64()?;
        let cooling_setpoint_c = r.f64()?;
        let infiltration_ach = r.f64()?;
        let n_surf = r.count("rcbp.envelope_surfaces", MAX_ENVELOPE_SURFACES_PER_SPACE)?;
        let mut envelope_surfaces = Vec::with_capacity(n_surf);
        for _ in 0..n_surf {
            envelope_surfaces.push(ThermalEnvelopeSurfaceSpec {
                kind: EnvelopeSurfaceKind::from_u8(r.u8()?)?,
                area_m2: r.f64()?,
                u_value_w_m2k: r.f64()?,
                shgc: r.opt_f64()?,
                azimuth_deg: r.f64()?,
                tilt_deg: r.f64()?,
            });
        }
        let bbox_min_m = [r.f64()?, r.f64()?, r.f64()?];
        let bbox_max_m = [r.f64()?, r.f64()?, r.f64()?];
        let partition_id = r.opt_u32()?;
        energy_spaces.push(EnergySpaceSpec {
            id,
            name,
            number,
            level_id,
            room_id,
            condition,
            floor_area_m2,
            volume_m3,
            occupant_count,
            lighting_w_m2,
            equipment_w_m2,
            outdoor_air_l_s_person,
            heating_setpoint_c,
            cooling_setpoint_c,
            infiltration_ach,
            envelope_surfaces,
            bbox_min_m,
            bbox_max_m,
            partition_id,
        });
    }

    // 2. HVAC zones
    let n_zones = r.count("rcbp.hvac_zones", MAX_HVAC_ZONES)?;
    let mut hvac_zones = Vec::with_capacity(n_zones);
    for _ in 0..n_zones {
        hvac_zones.push(HvacZoneSpec {
            id: r.u32()?,
            name: r.string()?,
            service_kind: HvacServiceKind::from_u8(r.u8()?)?,
            space_ids: r.vec_u32("rcbp.zone_spaces", MAX_ZONE_SPACES)?,
            design_supply_airflow_l_s: r.f64()?,
            cooling_capacity_w: r.f64()?,
            heating_capacity_w: r.f64()?,
            partition_id: r.opt_u32()?,
        });
    }

    // 3. Area schemes
    let n_schemes = r.count("rcbp.area_schemes", MAX_AREA_SCHEMES)?;
    let mut area_schemes = Vec::with_capacity(n_schemes);
    for _ in 0..n_schemes {
        area_schemes.push(AreaSchemeSpec {
            id: r.u32()?,
            name: r.string()?,
            kind: AreaSchemeKind::from_u8(r.u8()?)?,
            description: r.string()?,
        });
    }

    // 4. Areas
    let n_areas = r.count("rcbp.areas", MAX_AREAS)?;
    let mut areas = Vec::with_capacity(n_areas);
    for _ in 0..n_areas {
        let id = r.u32()?;
        let scheme_id = r.u32()?;
        let level_id = r.u32()?;
        let name = r.string()?;
        let number = r.string()?;
        let occupancy = OccupancyGroup::from_u8(r.u8()?)?;
        let custom_load_factor_m2_per_person = r.opt_f64()?;
        let n_pts = r.count("rcbp.area_vertices", MAX_AREA_VERTICES)?;
        let mut boundary_m = Vec::with_capacity(n_pts);
        for _ in 0..n_pts {
            boundary_m.push([r.f64()?, r.f64()?]);
        }
        let elevation_m = r.f64()?;
        let partition_id = r.opt_u32()?;
        areas.push(AreaSpec {
            id,
            scheme_id,
            level_id,
            name,
            number,
            occupancy,
            custom_load_factor_m2_per_person,
            boundary_m,
            elevation_m,
            partition_id,
        });
    }

    // 5. Color fill schemes
    let n_cf = r.count("rcbp.color_fill_schemes", MAX_COLOR_FILL_SCHEMES)?;
    let mut color_fill_schemes = Vec::with_capacity(n_cf);
    for _ in 0..n_cf {
        let id = r.u32()?;
        let name = r.string()?;
        let category = CategoryId::from_i64(r.i64()?);
        let parameter_name = r.string()?;
        let n_sw = r.count("rcbp.color_swatches", MAX_COLOR_SWATCHES)?;
        let mut swatches = Vec::with_capacity(n_sw);
        for _ in 0..n_sw {
            let label = r.string()?;
            let match_value = r.string()?;
            let rgb = r.take(3)?;
            swatches.push(ColorFillSwatchSpec { label, match_value, color_rgb: [rgb[0], rgb[1], rgb[2]] });
        }
        color_fill_schemes.push(ColorFillSchemeSpec { id, name, category, parameter_name, swatches });
    }

    // 6. Model group types
    let n_gt = r.count("rcbp.model_group_types", MAX_MODEL_GROUP_TYPES)?;
    let mut model_group_types = Vec::with_capacity(n_gt);
    for _ in 0..n_gt {
        model_group_types.push(ModelGroupTypeSpec {
            id: r.u32()?,
            name: r.string()?,
            member_ids: r.vec_u32("rcbp.group_members", MAX_GROUP_MEMBERS)?,
        });
    }

    // 7. Model group instances
    let n_gi = r.count("rcbp.model_group_instances", MAX_MODEL_GROUP_INSTANCES)?;
    let mut model_group_instances = Vec::with_capacity(n_gi);
    for _ in 0..n_gi {
        let id = r.u32()?;
        let group_type_id = r.u32()?;
        let level_id = r.u32()?;
        let axes = [[r.f64()?, r.f64()?, r.f64()?], [r.f64()?, r.f64()?, r.f64()?], [r.f64()?, r.f64()?, r.f64()?]];
        let origin_m = [r.f64()?, r.f64()?, r.f64()?];
        let partition_id = r.opt_u32()?;
        model_group_instances.push(ModelGroupInstanceSpec {
            id,
            group_type_id,
            level_id,
            transform: Transform3D { axes, origin_m },
            partition_id,
        });
    }

    // 8. Assemblies
    let n_asm = r.count("rcbp.assemblies", MAX_ASSEMBLIES)?;
    let mut assemblies = Vec::with_capacity(n_asm);
    for _ in 0..n_asm {
        assemblies.push(AssemblySpec {
            id: r.u32()?,
            name: r.string()?,
            assembly_code: r.string()?,
            member_ids: r.vec_u32("rcbp.assembly_members", MAX_ASSEMBLY_MEMBERS)?,
            origin_m: [r.f64()?, r.f64()?, r.f64()?],
            estimated_mass_kg: r.f64()?,
            sheet_id: r.opt_u32()?,
            partition_id: r.opt_u32()?,
        });
    }

    // 9. Detail components
    let n_dc = r.count("rcbp.detail_components", MAX_DETAIL_COMPONENTS)?;
    let mut detail_components = Vec::with_capacity(n_dc);
    for _ in 0..n_dc {
        detail_components.push(DetailComponentSpec {
            id: r.u32()?,
            view_id: r.u32()?,
            family_name: r.string()?,
            type_name: r.string()?,
            origin_m: [r.f64()?, r.f64()?],
            width_m: r.f64()?,
            height_m: r.f64()?,
            rotation_deg: r.f64()?,
            mirrored: r.bool()?,
            draw_order: r.i32()?,
            partition_id: r.opt_u32()?,
        });
    }

    // 10. Structural steel connections
    let n_sc = r.count("rcbp.structural_connections", MAX_STRUCTURAL_CONNECTIONS)?;
    let mut structural_connections = Vec::with_capacity(n_sc);
    for _ in 0..n_sc {
        structural_connections.push(StructuralConnectionSpec {
            id: r.u32()?,
            name: r.string()?,
            kind: SteelConnectionKind::from_u8(r.u8()?)?,
            primary_member_id: r.u32()?,
            secondary_member_id: r.opt_u32()?,
            origin_m: [r.f64()?, r.f64()?, r.f64()?],
            bolt_grade: BoltGrade::from_u8(r.u8()?)?,
            bolt_diameter_mm: r.f64()?,
            bolt_count: r.u16()?,
            plate_thickness_mm: r.f64()?,
            weld_size_mm: r.f64()?,
            design_shear_kn: r.f64()?,
            design_tension_kn: r.f64()?,
            partition_id: r.opt_u32()?,
        });
    }

    if r.pos != raw.len() {
        return Err(WriteError::InvalidField("rcbp", format!("trailing {} bytes in BuildingPerformanceCatalog", raw.len() - r.pos)));
    }

    let cat = BuildingPerformanceCatalog {
        energy_spaces,
        hvac_zones,
        area_schemes,
        areas,
        color_fill_schemes,
        model_group_types,
        model_group_instances,
        assemblies,
        detail_components,
        structural_connections,
    };
    validate_building_performance_catalog(&cat)?;
    Ok(cat)
}
