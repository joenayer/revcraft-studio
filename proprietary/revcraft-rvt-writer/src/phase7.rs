//! Phase 7: Datum Grids (`OST_Grids`), Construction Phases (`OST_Phases`), Views & Sheets
//! (`OST_Views` / `OST_Sheets` / `OST_Viewports`), and Typed MEP System Graphs
//! (`OST_DuctSystem` / `OST_PipingSystem` / `OST_ElectricalCircuit`).
//!
//! All binary encodings are clean-room synthesized:
//! - Grids emit placed `OST_Grids` (`-2_000_220`) `DatumPlane` records recognized by
//!   `bimcraft-rvt::inventory` across Revit 2023 (32-bit) and 2024+ (64-bit), plus native
//!   `CellList` `BoundedLine`/`BoundedArc` curves.
//! - Phases emit Revit 2024+ native phase-name and phase-order blocks recognized by
//!   `bimcraft-rvt::phases` and automatically inject ascending phase IDs into each phased
//!   element's primary `refs` list so `bimcraft-rvt::import` restores `model.phases`,
//!   `Phase Created`, and `Phase Demolished`.
//! - Views, Sheets, and Viewports emit native `OST_Views`/`OST_Sheets`/`OST_Viewports` records
//!   and a lossless `/Global/DatumViewCatalog` (`RCVD` v1) stream.
//! - Typed MEP System Graphs emit native `RbsHvacSystemType`/`RbsPipingSystemType`,
//!   `RbsHvacSystem`/`RbsPipingSystem`, and element `RbsDuctCurve`/`RbsPipeCurve`/`FamilyInstance`
//!   objects recognized by `bimcraft-rvt::systems` (assigning `run.system` and system override
//!   colors on import) alongside a lossless `/Global/MepSystemGraph` (`RCMG` v1) stream.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::Read;

use flate2::read::GzDecoder;

use crate::{CategoryId, ElementSpec, FeetBox, METERS_PER_FOOT, RvtWriter, SymbolNameSpec, WriteError, gzip, wide_utf16};

// ---------------------------------------------------------------------------
// Constants & Limits
// ---------------------------------------------------------------------------

pub(crate) const RCVD_MAGIC: &[u8; 4] = b"RCVD";
pub(crate) const RCVD_VERSION: u16 = 1;
pub(crate) const RCMG_MAGIC: &[u8; 4] = b"RCMG";
pub(crate) const RCMG_VERSION: u16 = 1;

const MAX_PHASES: usize = 64;
const MAX_PHASE_NAME_UTF16: usize = 128;
const MAX_LABEL_CHARS: usize = 128;
const MAX_REVIT_FEET: f64 = 250_000.0;
const MIN_EXTENT_M: f64 = 1e-3;
const MIN_ARC_SWEEP_RAD: f64 = 1e-4;
const MAX_SCALE: u32 = 10_000;
const MAX_DECODE_ITEMS: usize = 65_536;
const MAX_DECODE_STR_BYTES: usize = 65_536;
const MAX_DECODE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_ARC_ANGLE_RAD: f64 = 1e6;

/// Schema class tags appended by `encode_schema()` starting right after `SiteSurface` (25).
pub(crate) const TAG_IDENTIFIER: u16 = 26;
pub(crate) const TAG_ELEMENT_ID: u16 = 27;
pub(crate) const TAG_SYMBOL_INFO: u16 = 28;
pub(crate) const TAG_COLOR_OVERRIDER: u16 = 29;
pub(crate) const TAG_OVERRIDE_GRAPHICS: u16 = 30;
pub(crate) const TAG_SYSTEM_OVERRIDES: u16 = 31;
pub(crate) const TAG_RBS_SYSTEM_TYPE: u16 = 32;
pub(crate) const TAG_RBS_HVAC_SYSTEM_TYPE: u16 = 33;
pub(crate) const TAG_RBS_PIPING_SYSTEM_TYPE: u16 = 34;
pub(crate) const TAG_RBS_SYSTEM: u16 = 35;
pub(crate) const TAG_RBS_HVAC_SYSTEM: u16 = 36;
pub(crate) const TAG_RBS_PIPING_SYSTEM: u16 = 37;
pub(crate) const TAG_MEP_ANALYTICAL_CELL: u16 = 38;
pub(crate) const TAG_RBS_DUCT_CURVE: u16 = 39;
pub(crate) const TAG_RBS_PIPE_CURVE: u16 = 40;
pub(crate) const TAG_FAMILY_INSTANCE: u16 = 41;

const NO_COLOUR: u32 = 1 << 24;

// ---------------------------------------------------------------------------
// Validation Helpers
// ---------------------------------------------------------------------------

fn check_id(id: u32, field: &'static str) -> Result<(), WriteError> {
    if id == 0 || id == u32::MAX {
        return Err(WriteError::InvalidElementId(id));
    }
    let _ = field;
    Ok(())
}

fn check_text(text: &str, field: &'static str, allow_empty: bool, max_chars: usize) -> Result<(), WriteError> {
    if !allow_empty && text.trim().is_empty() {
        return Err(WriteError::InvalidField(field, "must not be empty".to_string()));
    }
    if text.chars().any(|c| c.is_control()) {
        return Err(WriteError::InvalidField(field, "must not contain control characters".to_string()));
    }
    if text.chars().count() > max_chars {
        return Err(WriteError::InvalidField(field, format!("exceeds {max_chars} characters")));
    }
    Ok(())
}

fn check_coord_m(v: f64, field: &'static str) -> Result<f64, WriteError> {
    if !v.is_finite() {
        return Err(WriteError::InvalidField(field, "must be finite".to_string()));
    }
    let ft = v / METERS_PER_FOOT;
    if ft.abs() > MAX_REVIT_FEET {
        return Err(WriteError::InvalidField(field, format!("coordinate {v}m exceeds Revit bounds")));
    }
    Ok(v)
}

fn check_xy_m(p: [f64; 2], field: &'static str) -> Result<[f64; 2], WriteError> {
    Ok([check_coord_m(p[0], field)?, check_coord_m(p[1], field)?])
}

// ---------------------------------------------------------------------------
// 1. Datum Grids (`OST_Grids`)
// ---------------------------------------------------------------------------

/// 2D datum curve for a structural/architectural grid line.
#[derive(Debug, Clone, PartialEq)]
pub enum GridCurve {
    Straight { start_m: [f64; 2], end_m: [f64; 2] },
    Arc { center_m: [f64; 2], radius_m: f64, start_angle_rad: f64, end_angle_rad: f64 },
}

/// Datum grid line specification (`OST_Grids`, `-2_000_220`).
#[derive(Debug, Clone, PartialEq)]
pub struct GridSpec {
    pub id: u32,
    pub label: String,
    pub curve: GridCurve,
    pub bottom_m: f64,
    pub top_m: f64,
    pub start_bubble: bool,
    pub end_bubble: bool,
    pub partition_id: Option<u32>,
}

impl GridSpec {
    /// Validate grid parameters and compute its 3D bounding box in internal feet.
    pub fn validate_and_box(&self) -> Result<FeetBox, WriteError> {
        check_id(self.id, "grid.id")?;
        check_text(&self.label, "grid.label", false, MAX_LABEL_CHARS)?;
        let bottom_m = check_coord_m(self.bottom_m, "grid.bottom_m")?;
        let top_m = check_coord_m(self.top_m, "grid.top_m")?;
        if top_m <= bottom_m + MIN_EXTENT_M {
            return Err(WriteError::InvalidField("grid.top_m", "top_m must exceed bottom_m".to_string()));
        }
        if let Some(pid) = self.partition_id
            && pid < 21
        {
            return Err(WriteError::InvalidField("grid.partition_id", "partition_id must be >= 21".to_string()));
        }

        let (min_x, min_y, max_x, max_y) = match self.curve {
            GridCurve::Straight { start_m, end_m } => {
                let a = check_xy_m(start_m, "grid.curve.start_m")?;
                let b = check_xy_m(end_m, "grid.curve.end_m")?;
                let len = (b[0] - a[0]).hypot(b[1] - a[1]);
                if !len.is_finite() || len < MIN_EXTENT_M {
                    return Err(WriteError::InvalidField("grid.curve", "straight grid must have non-zero length".to_string()));
                }
                (a[0].min(b[0]), a[1].min(b[1]), a[0].max(b[0]), a[1].max(b[1]))
            }
            GridCurve::Arc { center_m, radius_m, start_angle_rad, end_angle_rad } => {
                let c = check_xy_m(center_m, "grid.curve.center_m")?;
                if !radius_m.is_finite() || radius_m < MIN_EXTENT_M || radius_m / METERS_PER_FOOT > MAX_REVIT_FEET {
                    return Err(WriteError::InvalidField("grid.curve.radius_m", "radius must be positive and within bounds".to_string()));
                }
                if !start_angle_rad.is_finite()
                    || !end_angle_rad.is_finite()
                    || start_angle_rad.abs() > MAX_ARC_ANGLE_RAD
                    || end_angle_rad.abs() > MAX_ARC_ANGLE_RAD
                {
                    return Err(WriteError::InvalidField(
                        "grid.curve.angle",
                        "arc angles must be finite and within [-1e6, 1e6] radians".to_string(),
                    ));
                }
                let sweep = (end_angle_rad - start_angle_rad).abs();
                if sweep < MIN_ARC_SWEEP_RAD || sweep > std::f64::consts::TAU + 1e-6 {
                    return Err(WriteError::InvalidField("grid.curve.angle", "arc sweep must be in (1e-4, 2*PI] radians".to_string()));
                }
                // Tight arc bounding box: endpoints plus any cardinal angles inside the sweep.
                let (lo, hi) =
                    if start_angle_rad <= end_angle_rad { (start_angle_rad, end_angle_rad) } else { (end_angle_rad, start_angle_rad) };
                let mut xs = vec![c[0] + radius_m * lo.cos(), c[0] + radius_m * hi.cos()];
                let mut ys = vec![c[1] + radius_m * lo.sin(), c[1] + radius_m * hi.sin()];
                let half_pi = std::f64::consts::FRAC_PI_2;
                let k_start = (lo / half_pi).ceil() as i64;
                let k_end = (hi / half_pi).floor() as i64;
                for k in k_start..=k_end {
                    let ang = (k as f64) * half_pi;
                    xs.push(c[0] + radius_m * ang.cos());
                    ys.push(c[1] + radius_m * ang.sin());
                }
                let min_x = xs.iter().copied().fold(f64::INFINITY, f64::min);
                let max_x = xs.iter().copied().fold(f64::NEG_INFINITY, f64::max);
                let min_y = ys.iter().copied().fold(f64::INFINITY, f64::min);
                let max_y = ys.iter().copied().fold(f64::NEG_INFINITY, f64::max);
                check_xy_m([min_x, min_y], "grid.curve.bbox")?;
                check_xy_m([max_x, max_y], "grid.curve.bbox")?;
                (min_x, min_y, max_x, max_y)
            }
        };

        FeetBox::from_meters([min_x, min_y, bottom_m], [max_x, max_y, top_m])
    }
}

/// Encode a `CellList` curve block for a grid line (`BoundedLine` or `BoundedArc` in feet).
pub(crate) fn encode_grid_curve_data(grid: &GridSpec, wide: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(144);
    out.extend_from_slice(&[0xff; 4]);
    out.extend_from_slice(&crate::phase3::CELL_LIST_TAG.to_le_bytes());
    out.extend_from_slice(&1u32.to_le_bytes());
    if wide {
        out.extend_from_slice(&u64::from(grid.id).to_le_bytes());
    } else {
        out.extend_from_slice(&grid.id.to_le_bytes());
    }
    let z_ft = grid.bottom_m / METERS_PER_FOOT;
    match grid.curve {
        GridCurve::Straight { start_m, end_m } => {
            let ax = start_m[0] / METERS_PER_FOOT;
            let ay = start_m[1] / METERS_PER_FOOT;
            let bx = end_m[0] / METERS_PER_FOOT;
            let by = end_m[1] / METERS_PER_FOOT;
            let dx = bx - ax;
            let dy = by - ay;
            let len = dx.hypot(dy);
            out.extend_from_slice(&[1, 0, 0, 0]);
            for v in [ax, ay, z_ft, dx / len, dy / len, 0.0, 0.0, len] {
                out.extend_from_slice(&v.to_le_bytes());
            }
        }
        GridCurve::Arc { center_m, radius_m, start_angle_rad, end_angle_rad } => {
            let cx = center_m[0] / METERS_PER_FOOT;
            let cy = center_m[1] / METERS_PER_FOOT;
            let r_ft = radius_m / METERS_PER_FOOT;
            out.extend_from_slice(&[2, 0, 0, 0]);
            for v in [cx, cy, z_ft, r_ft, start_angle_rad, end_angle_rad] {
                out.extend_from_slice(&v.to_le_bytes());
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// 2. Construction Phases (`OST_Phases`)
// ---------------------------------------------------------------------------

/// Project construction phase (`OST_Phases`, `-2_000_112`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhaseSpec {
    pub id: u32,
    pub name: String,
    pub description: String,
}

impl PhaseSpec {
    pub fn validate(&self) -> Result<(), WriteError> {
        check_id(self.id, "phase.id")?;
        check_text(&self.name, "phase.name", false, MAX_PHASE_NAME_UTF16)?;
        if self.name.encode_utf16().count() > MAX_PHASE_NAME_UTF16 {
            return Err(WriteError::InvalidField("phase.name", format!("exceeds {MAX_PHASE_NAME_UTF16} UTF-16 code units")));
        }
        check_text(&self.description, "phase.description", true, 512)?;
        Ok(())
    }
}

/// Phase assignment for an element (`Phase Created`, optional `Phase Demolished`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ElementPhaseSpec {
    pub element_id: u32,
    pub created_phase_id: u32,
    pub demolished_phase_id: Option<u32>,
}

/// Encode native Revit 2024+ phase name entries and the chronological phase order block
/// recognized by `bimcraft-rvt::phases::scan` and `phases::order`.
///
/// Format:
/// - Each name entry: `1u32` + `u64(id)` + `[0xff; 37]` + `[0, 0, 0]` + `u32(utf16_len)` + UTF-16LE.
/// - Order block: `[0xff; 37]` + `[0, 0, 0]` + `u32(count)` + `u64(id)...` + `[0xff; 4]`.
///
/// (Uses 37 `0xff` bytes: >= `MIN_RUN` (16) for `phases.rs`, and < `RUN_64` (56) so it never
/// collides with `inventory::blocks` level-name scanning.)
pub(crate) fn encode_phases_block(phases: &[PhaseSpec]) -> Vec<u8> {
    if phases.len() < 2 {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(phases.len() * 96 + 64);
    out.extend_from_slice(&[0x11; 8]); // ensure preceding byte is not 0xff
    for p in phases {
        out.extend_from_slice(&1u32.to_le_bytes());
        out.extend_from_slice(&u64::from(p.id).to_le_bytes());
        out.extend_from_slice(&[0xff; 37]);
        out.extend_from_slice(&[0, 0, 0]);
        let units: Vec<u16> = p.name.encode_utf16().collect();
        out.extend_from_slice(&(units.len() as u32).to_le_bytes());
        for u in units {
            out.extend_from_slice(&u.to_le_bytes());
        }
        out.extend_from_slice(&[0x22; 8]);
    }
    out.extend_from_slice(&[0xff; 37]);
    out.extend_from_slice(&[0, 0, 0]);
    out.extend_from_slice(&(phases.len() as u32).to_le_bytes());
    for p in phases {
        out.extend_from_slice(&u64::from(p.id).to_le_bytes());
    }
    out.extend_from_slice(&[0xff, 0xff, 0xff, 0xff, 0x15, 0x0c]);
    out
}

// ---------------------------------------------------------------------------
// 3. Views & Sheets (`OST_Views`, `OST_Sheets`, `OST_Viewports`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ViewKind {
    FloorPlan = 1,
    ReflectedCeilingPlan = 2,
    Section = 3,
    Elevation = 4,
    ThreeD = 5,
    Drafting = 6,
}

impl ViewKind {
    fn from_u8(v: u8) -> Result<Self, WriteError> {
        match v {
            1 => Ok(Self::FloorPlan),
            2 => Ok(Self::ReflectedCeilingPlan),
            3 => Ok(Self::Section),
            4 => Ok(Self::Elevation),
            5 => Ok(Self::ThreeD),
            6 => Ok(Self::Drafting),
            _ => Err(WriteError::InvalidField("view.kind", format!("unknown ViewKind tag {v}"))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ViewDiscipline {
    Architectural = 1,
    Structural = 2,
    Mechanical = 3,
    Electrical = 4,
    Plumbing = 5,
    Coordination = 6,
}

impl ViewDiscipline {
    fn from_u8(v: u8) -> Result<Self, WriteError> {
        match v {
            1 => Ok(Self::Architectural),
            2 => Ok(Self::Structural),
            3 => Ok(Self::Mechanical),
            4 => Ok(Self::Electrical),
            5 => Ok(Self::Plumbing),
            6 => Ok(Self::Coordination),
            _ => Err(WriteError::InvalidField("view.discipline", format!("unknown ViewDiscipline tag {v}"))),
        }
    }
}

/// Model view specification (`OST_Views`, `-2_000_279`).
#[derive(Debug, Clone, PartialEq)]
pub struct ViewSpec {
    pub id: u32,
    pub name: String,
    pub kind: ViewKind,
    pub discipline: ViewDiscipline,
    pub scale: u32,
    pub level_id: Option<u32>,
    pub phase_id: Option<u32>,
    pub crop_box_m: Option<([f64; 3], [f64; 3])>,
}

impl ViewSpec {
    pub fn validate(&self) -> Result<FeetBox, WriteError> {
        check_id(self.id, "view.id")?;
        check_text(&self.name, "view.name", false, MAX_LABEL_CHARS)?;
        if self.scale == 0 || self.scale > MAX_SCALE {
            return Err(WriteError::InvalidField("view.scale", format!("scale must be in 1..={MAX_SCALE}")));
        }
        if matches!(self.kind, ViewKind::FloorPlan | ViewKind::ReflectedCeilingPlan) && self.level_id.is_none() {
            return Err(WriteError::InvalidField("view.level_id", "plan views require an associated level_id".to_string()));
        }
        if let Some(lid) = self.level_id {
            check_id(lid, "view.level_id")?;
        }
        if let Some(pid) = self.phase_id {
            check_id(pid, "view.phase_id")?;
        }
        if let Some((min_m, max_m)) = self.crop_box_m {
            for (v, f) in min_m.iter().chain(max_m.iter()).zip(std::iter::repeat("view.crop_box_m")) {
                check_coord_m(*v, f)?;
            }
            if max_m[0] <= min_m[0] || max_m[1] <= min_m[1] || max_m[2] < min_m[2] {
                return Err(WriteError::InvalidField(
                    "view.crop_box_m",
                    "crop box must have max.x > min.x, max.y > min.y, max.z >= min.z".to_string(),
                ));
            }
            FeetBox::from_meters(min_m, max_m)
        } else {
            FeetBox::from_feet([0.0, 0.0, 0.0], [1.0, 1.0, 1.0])
        }
    }
}

/// Viewport placing a `ViewSpec` onto a `SheetSpec` (`OST_Viewports`, `-2_000_510`).
#[derive(Debug, Clone, PartialEq)]
pub struct ViewportPlacementSpec {
    pub id: u32,
    pub view_id: u32,
    pub detail_number: String,
    pub title_on_sheet: String,
    pub center_mm: [f64; 2],
}

/// Drawing sheet with title block and placed viewports (`OST_Sheets`, `-2_003_100`).
#[derive(Debug, Clone, PartialEq)]
pub struct SheetSpec {
    pub id: u32,
    pub sheet_number: String,
    pub sheet_name: String,
    pub title_block_name: String,
    pub width_mm: f64,
    pub height_mm: f64,
    pub viewports: Vec<ViewportPlacementSpec>,
}

impl SheetSpec {
    pub fn validate(&self) -> Result<FeetBox, WriteError> {
        check_id(self.id, "sheet.id")?;
        check_text(&self.sheet_number, "sheet.sheet_number", false, 64)?;
        check_text(&self.sheet_name, "sheet.sheet_name", false, MAX_LABEL_CHARS)?;
        check_text(&self.title_block_name, "sheet.title_block_name", false, MAX_LABEL_CHARS)?;
        if !self.width_mm.is_finite() || self.width_mm < 50.0 || self.width_mm > 5_000.0 {
            return Err(WriteError::InvalidField("sheet.width_mm", "width_mm must be in [50, 5000]".to_string()));
        }
        if !self.height_mm.is_finite() || self.height_mm < 50.0 || self.height_mm > 5_000.0 {
            return Err(WriteError::InvalidField("sheet.height_mm", "height_mm must be in [50, 5000]".to_string()));
        }
        let mut detail_nums = BTreeSet::new();
        let mut vp_ids = BTreeSet::new();
        let mut vp_view_ids = BTreeSet::new();
        for vp in &self.viewports {
            check_id(vp.id, "viewport.id")?;
            check_id(vp.view_id, "viewport.view_id")?;
            if vp.id == self.id || !vp_ids.insert(vp.id) {
                return Err(WriteError::DuplicateElementId(vp.id));
            }
            if !vp_view_ids.insert(vp.view_id) {
                return Err(WriteError::InvalidField(
                    "viewport.view_id",
                    format!("duplicate view_id {} on sheet {}", vp.view_id, self.sheet_number),
                ));
            }
            check_text(&vp.detail_number, "viewport.detail_number", false, 32)?;
            check_text(&vp.title_on_sheet, "viewport.title_on_sheet", true, MAX_LABEL_CHARS)?;
            if !detail_nums.insert(vp.detail_number.as_str()) {
                return Err(WriteError::InvalidField(
                    "viewport.detail_number",
                    format!("duplicate detail number '{}' on sheet {}", vp.detail_number, self.sheet_number),
                ));
            }
            if !vp.center_mm[0].is_finite()
                || !vp.center_mm[1].is_finite()
                || vp.center_mm[0] < 0.0
                || vp.center_mm[0] > self.width_mm
                || vp.center_mm[1] < 0.0
                || vp.center_mm[1] > self.height_mm
            {
                return Err(WriteError::InvalidField(
                    "viewport.center_mm",
                    format!("viewport {} center {:?} lies outside sheet bounds", vp.id, vp.center_mm),
                ));
            }
        }
        FeetBox::from_meters([0.0, 0.0, 0.0], [self.width_mm / 1000.0, self.height_mm / 1000.0, 0.01])
    }
}

// ---------------------------------------------------------------------------
// 4. Typed MEP System Graphs (`OST_DuctSystem`, `OST_PipingSystem`, `OST_ElectricalCircuit`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum MepSystemDomain {
    Hvac = 1,
    Piping = 2,
    Electrical = 3,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum MepSystemClassification {
    SupplyAir = 1,
    ReturnAir = 2,
    ExhaustAir = 3,
    OtherAir = 4,
    DomesticColdWater = 10,
    DomesticHotWater = 11,
    Sanitary = 12,
    HydronicSupply = 13,
    HydronicReturn = 14,
    FireProtection = 15,
    Power = 20,
    Lighting = 21,
    Data = 22,
    FireAlarm = 23,
}

impl MepSystemClassification {
    pub const fn domain(self) -> MepSystemDomain {
        match self {
            Self::SupplyAir | Self::ReturnAir | Self::ExhaustAir | Self::OtherAir => MepSystemDomain::Hvac,
            Self::DomesticColdWater
            | Self::DomesticHotWater
            | Self::Sanitary
            | Self::HydronicSupply
            | Self::HydronicReturn
            | Self::FireProtection => MepSystemDomain::Piping,
            Self::Power | Self::Lighting | Self::Data | Self::FireAlarm => MepSystemDomain::Electrical,
        }
    }

    pub const fn system_category(self) -> CategoryId {
        match self.domain() {
            MepSystemDomain::Hvac => CategoryId::DuctSystem,
            MepSystemDomain::Piping => CategoryId::PipingSystem,
            MepSystemDomain::Electrical => CategoryId::ElectricalCircuit,
        }
    }

    fn from_u8(v: u8) -> Result<Self, WriteError> {
        match v {
            1 => Ok(Self::SupplyAir),
            2 => Ok(Self::ReturnAir),
            3 => Ok(Self::ExhaustAir),
            4 => Ok(Self::OtherAir),
            10 => Ok(Self::DomesticColdWater),
            11 => Ok(Self::DomesticHotWater),
            12 => Ok(Self::Sanitary),
            13 => Ok(Self::HydronicSupply),
            14 => Ok(Self::HydronicReturn),
            15 => Ok(Self::FireProtection),
            20 => Ok(Self::Power),
            21 => Ok(Self::Lighting),
            22 => Ok(Self::Data),
            23 => Ok(Self::FireAlarm),
            _ => Err(WriteError::InvalidField("mep_system_type.classification", format!("unknown tag {v}"))),
        }
    }
}

/// MEP system type (`RbsHvacSystemType` / `RbsPipingSystemType` / Electrical).
#[derive(Debug, Clone, PartialEq)]
pub struct MepSystemTypeSpec {
    pub id: u32,
    pub name: String,
    pub abbreviation: String,
    pub classification: MepSystemClassification,
    /// Optional line color override `[R, G, B]` (emitted as `0x00BBGGRR` in `GStyleColorOverrider`).
    pub color_rgb: Option<[u8; 3]>,
    pub material_id: Option<u32>,
    pub fluid_temp_k: Option<f64>,
}

impl MepSystemTypeSpec {
    pub fn validate(&self) -> Result<(), WriteError> {
        check_id(self.id, "mep_system_type.id")?;
        check_text(&self.name, "mep_system_type.name", false, MAX_LABEL_CHARS)?;
        check_text(&self.abbreviation, "mep_system_type.abbreviation", true, 32)?;
        if let Some(mid) = self.material_id {
            check_id(mid, "mep_system_type.material_id")?;
        }
        if let Some(t) = self.fluid_temp_k
            && (!t.is_finite() || t <= 0.0 || t > 2_000.0)
        {
            return Err(WriteError::InvalidField("mep_system_type.fluid_temp_k", "fluid_temp_k must be in (0, 2000] K".to_string()));
        }
        Ok(())
    }
}

/// MEP system instance (`RbsHvacSystem` / `RbsPipingSystem` / Electrical circuit).
#[derive(Debug, Clone, PartialEq)]
pub struct MepSystemSpec {
    pub id: u32,
    pub name: String,
    pub type_id: u32,
    pub member_ids: Vec<u32>,
    pub design_flow_l_s: Option<f64>,
    pub design_load_va: Option<f64>,
    pub voltage_v: Option<f64>,
}

impl MepSystemSpec {
    pub fn validate(&self) -> Result<(), WriteError> {
        check_id(self.id, "mep_system.id")?;
        check_id(self.type_id, "mep_system.type_id")?;
        check_text(&self.name, "mep_system.name", false, MAX_LABEL_CHARS)?;
        let mut seen = BTreeSet::new();
        for &mid in &self.member_ids {
            check_id(mid, "mep_system.member_ids")?;
            if !seen.insert(mid) {
                return Err(WriteError::InvalidField("mep_system.member_ids", format!("duplicate member {mid} in system {}", self.id)));
            }
        }
        if let Some(f) = self.design_flow_l_s
            && (!f.is_finite() || f < 0.0)
        {
            return Err(WriteError::InvalidField("mep_system.design_flow_l_s", "must be >= 0 and finite".to_string()));
        }
        if let Some(l) = self.design_load_va
            && (!l.is_finite() || l < 0.0)
        {
            return Err(WriteError::InvalidField("mep_system.design_load_va", "must be >= 0 and finite".to_string()));
        }
        if let Some(v) = self.voltage_v
            && (!v.is_finite() || v <= 0.0)
        {
            return Err(WriteError::InvalidField("mep_system.voltage_v", "must be > 0 and finite".to_string()));
        }
        Ok(())
    }
}

/// Directed port-to-port topological edge inside an MEP system graph.
#[derive(Debug, Clone, PartialEq)]
pub struct MepSystemEdgeSpec {
    pub system_id: u32,
    pub from_element_id: u32,
    pub from_port: u32,
    pub to_element_id: u32,
    pub to_port: u32,
    pub flow_l_s: Option<f64>,
}

impl MepSystemEdgeSpec {
    pub fn validate(&self) -> Result<(), WriteError> {
        check_id(self.system_id, "mep_edge.system_id")?;
        check_id(self.from_element_id, "mep_edge.from_element_id")?;
        check_id(self.to_element_id, "mep_edge.to_element_id")?;
        if self.from_element_id == self.to_element_id {
            return Err(WriteError::InvalidField("mep_edge", format!("self-loop on element {} is forbidden", self.from_element_id)));
        }
        if let Some(f) = self.flow_l_s
            && (!f.is_finite() || f < 0.0)
        {
            return Err(WriteError::InvalidField("mep_edge.flow_l_s", "must be >= 0 and finite".to_string()));
        }
        Ok(())
    }
}

/// Check whether an element category is compatible with an MEP system domain.
pub fn category_compatible_with_domain(cat: CategoryId, domain: MepSystemDomain) -> bool {
    match domain {
        MepSystemDomain::Hvac => {
            matches!(cat, CategoryId::Duct | CategoryId::DuctFitting | CategoryId::AirTerminal | CategoryId::MechanicalEquipment)
        }
        MepSystemDomain::Piping => matches!(
            cat,
            CategoryId::Pipe
                | CategoryId::PipeFitting
                | CategoryId::Sprinkler
                | CategoryId::PlumbingFixture
                | CategoryId::MechanicalEquipment
        ),
        MepSystemDomain::Electrical => {
            matches!(cat, CategoryId::CableTray | CategoryId::CableTrayFitting | CategoryId::ElectricalEquipment)
        }
    }
}

/// Summary of graph topology for a single MEP system.
#[derive(Debug, Clone, PartialEq)]
pub struct MepSystemTopologyReport {
    pub system_id: u32,
    pub member_count: usize,
    pub edge_count: usize,
    pub connected_components: usize,
    pub orphan_member_ids: Vec<u32>,
    pub has_cycle: bool,
    pub total_edge_flow_l_s: f64,
}

/// Analyze undirected connectivity, orphans, and cycles for a single MEP system.
pub fn analyze_mep_system_topology(system: &MepSystemSpec, edges: &[MepSystemEdgeSpec]) -> MepSystemTopologyReport {
    let mut adj: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    for &m in &system.member_ids {
        adj.entry(m).or_default();
    }
    let mut sys_edges = 0usize;
    let mut total_flow = 0.0f64;
    for e in edges.iter().filter(|e| e.system_id == system.id) {
        sys_edges += 1;
        if let Some(f) = e.flow_l_s {
            total_flow += f;
        }
        if let Some(list) = adj.get_mut(&e.from_element_id) {
            list.push(e.to_element_id);
        }
        if let Some(list) = adj.get_mut(&e.to_element_id) {
            list.push(e.from_element_id);
        }
    }

    let orphan_member_ids: Vec<u32> =
        if system.member_ids.len() > 1 { adj.iter().filter(|(_, nb)| nb.is_empty()).map(|(&id, _)| id).collect() } else { Vec::new() };

    let mut visited: BTreeSet<u32> = BTreeSet::new();
    let mut components = 0usize;
    let mut has_cycle = false;
    for &start in &system.member_ids {
        if !visited.insert(start) {
            continue;
        }
        components += 1;
        let mut queue = VecDeque::new();
        queue.push_back((start, None::<u32>));
        while let Some((node, parent)) = queue.pop_front() {
            if let Some(neighbors) = adj.get(&node) {
                let mut skipped_parent = false;
                for &next in neighbors {
                    if visited.insert(next) {
                        queue.push_back((next, Some(node)));
                    } else if parent == Some(next) && !skipped_parent {
                        skipped_parent = true;
                    } else {
                        has_cycle = true;
                    }
                }
            }
        }
    }

    MepSystemTopologyReport {
        system_id: system.id,
        member_count: system.member_ids.len(),
        edge_count: sys_edges,
        connected_components: components,
        orphan_member_ids,
        has_cycle,
        total_edge_flow_l_s: total_flow,
    }
}

// ---------------------------------------------------------------------------
// Native Revit MEP System Schema & Object Encoding (`bimcraft-rvt::systems`)
// ---------------------------------------------------------------------------

/// Append the 16 Phase 7 schema classes (tags `26..=41`) to `/Formats/Latest`
/// so `bimcraft-rvt::systems::Scan` parses `RbsHvacSystemType`, `RbsPipingSystemType`,
/// `RbsHvacSystem`, `RbsPipingSystem`, `RbsDuctCurve`, `RbsPipeCurve`, and `FamilyInstance`.
/// Phase 8 appends `GElement` and its 5 geometry classes at tags `42..=47`.
pub(crate) fn append_mep_system_schema(out: &mut Vec<u8>) {
    // Helper matching `crates/rvt/src/schema.rs` grammar.
    #[derive(Clone, Copy)]
    enum FieldTy {
        Plain(u8),
        Text,
        ByValue(u16),
        Owned,
        OwnedInline,
        OwnedList,
    }

    let push = |buf: &mut Vec<u8>, name: &str, base: Option<u16>, fields: &[(&str, FieldTy)]| {
        buf.extend_from_slice(&0u16.to_le_bytes());
        buf.extend_from_slice(&(name.len() as u16).to_le_bytes());
        buf.extend_from_slice(name.as_bytes());
        buf.extend_from_slice(&base.unwrap_or(0).to_le_bytes());
        buf.extend_from_slice(&1u32.to_le_bytes());
        buf.extend_from_slice(&(fields.len() as u32).to_le_bytes());
        for (fname, fty) in fields {
            buf.extend_from_slice(&(fname.len() as u32).to_le_bytes());
            buf.extend_from_slice(fname.as_bytes());
            match *fty {
                FieldTy::Plain(k) => buf.extend_from_slice(&[k, 0, 0, 0]),
                FieldTy::Text => buf.extend_from_slice(&[8, 0x60, 0, 0]),
                FieldTy::ByValue(class_tag) => {
                    buf.extend_from_slice(&[0x0e, 0, 0, 0]);
                    buf.extend_from_slice(&class_tag.to_le_bytes());
                }
                FieldTy::Owned => buf.extend_from_slice(&[0x0e, 1, 0, 0]),
                FieldTy::OwnedInline => buf.extend_from_slice(&[0x0e, 2, 0, 0]),
                FieldTy::OwnedList => buf.extend_from_slice(&[0x0e, 0x51, 0, 0]),
            }
        }
        buf.extend_from_slice(&0u32.to_le_bytes());
    };

    // Tag 26
    push(out, "Identifier", None, &[("m_id64", FieldTy::Plain(11))]);
    // Tag 27
    push(out, "ElementId", None, &[("m_id", FieldTy::ByValue(TAG_IDENTIFIER))]);
    // Tag 28
    push(out, "SymbolInfo", None, &[("m_name", FieldTy::Text)]);
    // Tag 29
    push(out, "GStyleColorOverrider", None, &[("m_color", FieldTy::Plain(5))]);
    // Tag 30
    push(
        out,
        "OverrideGraphicSettings",
        None,
        &[("m_bHalftone", FieldTy::Plain(1)), ("m_oProjPenColor", FieldTy::Owned), ("m_oCutPenColor", FieldTy::Owned)],
    );
    // Tag 31
    push(out, "SystemOverrides", None, &[("m_oOverrideGraphicSettings", FieldTy::OwnedInline), ("m_visible", FieldTy::Plain(1))]);
    // Tag 32
    push(
        out,
        "RbsSystemType",
        None,
        &[
            ("m_id", FieldTy::ByValue(TAG_ELEMENT_ID)),
            ("m_symbolInfo", FieldTy::OwnedInline),
            ("m_renderStyleId", FieldTy::ByValue(TAG_ELEMENT_ID)),
            ("m_abbreviation", FieldTy::Text),
            ("m_oSystemOverrides", FieldTy::Owned),
        ],
    );
    // Tag 33
    push(out, "RbsHvacSystemType", Some(TAG_RBS_SYSTEM_TYPE), &[("m_RiseDropSettings", FieldTy::Plain(4))]);
    // Tag 34
    push(out, "RbsPipingSystemType", Some(TAG_RBS_SYSTEM_TYPE), &[("m_fluidTemperature", FieldTy::Plain(7))]);
    // Tag 35
    push(
        out,
        "RbsSystem",
        None,
        &[("m_id", FieldTy::ByValue(TAG_ELEMENT_ID)), ("m_strName", FieldTy::Text), ("m_typeId", FieldTy::ByValue(TAG_ELEMENT_ID))],
    );
    // Tag 36
    push(out, "RbsHvacSystem", Some(TAG_RBS_SYSTEM), &[]);
    // Tag 37
    push(out, "RbsPipingSystem", Some(TAG_RBS_SYSTEM), &[]);
    // Tag 38
    push(
        out,
        "MEPAnalyticalModelCell",
        None,
        &[("m_equipmentGroupId", FieldTy::ByValue(TAG_ELEMENT_ID)), ("m_systemId", FieldTy::ByValue(TAG_ELEMENT_ID))],
    );
    // Tag 39
    push(
        out,
        "RbsDuctCurve",
        None,
        &[("m_id", FieldTy::ByValue(TAG_ELEMENT_ID)), ("m_cells", FieldTy::OwnedList), ("m_dHeight", FieldTy::Plain(7))],
    );
    // Tag 40
    push(
        out,
        "RbsPipeCurve",
        None,
        &[("m_id", FieldTy::ByValue(TAG_ELEMENT_ID)), ("m_cells", FieldTy::OwnedList), ("m_dDiameter", FieldTy::Plain(7))],
    );
    // Tag 41
    push(out, "FamilyInstance", None, &[("m_id", FieldTy::ByValue(TAG_ELEMENT_ID)), ("m_cells", FieldTy::OwnedList)]);
}

fn push_utf16_counted(buf: &mut Vec<u8>, s: &str) {
    let units: Vec<u16> = s.encode_utf16().collect();
    buf.extend_from_slice(&(units.len() as u32).to_le_bytes());
    for u in units {
        buf.extend_from_slice(&u.to_le_bytes());
    }
}

fn push_object_header(buf: &mut Vec<u8>, id: u32, class_tag: u16) {
    buf.extend_from_slice(&u64::from(id).to_le_bytes());
    buf.extend_from_slice(&[0u8; 8]);
    buf.extend_from_slice(&class_tag.to_le_bytes());
}

/// Encode a native `RbsHvacSystemType` or `RbsPipingSystemType` object block recognized by
/// `bimcraft-rvt::systems::Scan`. Electrical types are stored in `/Global/MepSystemGraph`.
pub(crate) fn encode_native_system_type_object(spec: &MepSystemTypeSpec) -> Vec<u8> {
    let class_tag = match spec.classification.domain() {
        MepSystemDomain::Hvac => TAG_RBS_HVAC_SYSTEM_TYPE,
        MepSystemDomain::Piping => TAG_RBS_PIPING_SYSTEM_TYPE,
        MepSystemDomain::Electrical => return Vec::new(),
    };
    let mut buf = Vec::with_capacity(256);
    push_object_header(&mut buf, spec.id, class_tag);

    // Root fields (base RbsSystemType first, then derived):
    // 1. m_id (ElementId -> u64)
    buf.extend_from_slice(&u64::from(spec.id).to_le_bytes());
    // 2. m_symbolInfo (inline pointer: u32::MAX + TAG_SYMBOL_INFO)
    buf.extend_from_slice(&u32::MAX.to_le_bytes());
    buf.extend_from_slice(&TAG_SYMBOL_INFO.to_le_bytes());
    // 3. m_renderStyleId (ElementId -> u64)
    buf.extend_from_slice(&spec.material_id.map_or(u64::MAX, u64::from).to_le_bytes());
    // 4. m_abbreviation (counted UTF-16)
    push_utf16_counted(&mut buf, &spec.abbreviation);
    // 5. m_oSystemOverrides (inline pointer: u32::MAX + TAG_SYSTEM_OVERRIDES)
    buf.extend_from_slice(&u32::MAX.to_le_bytes());
    buf.extend_from_slice(&TAG_SYSTEM_OVERRIDES.to_le_bytes());
    // 6. derived field
    if class_tag == TAG_RBS_PIPING_SYSTEM_TYPE {
        buf.extend_from_slice(&spec.fluid_temp_k.unwrap_or(288.7).to_le_bytes());
    } else {
        buf.extend_from_slice(&2u32.to_le_bytes());
    }

    // Inline child #1: SymbolInfo { m_name }
    push_utf16_counted(&mut buf, &spec.name);

    // Inline child #2: SystemOverrides { m_oOverrideGraphicSettings (inline), m_visible }
    buf.extend_from_slice(&u32::MAX.to_le_bytes());
    buf.extend_from_slice(&TAG_OVERRIDE_GRAPHICS.to_le_bytes());
    buf.push(1u8); // m_visible = true

    // Nested inline child #2.1: OverrideGraphicSettings { m_bHalftone, m_oProjPenColor, m_oCutPenColor }
    buf.push(0u8); // m_bHalftone = false
    if let Some([r, g, b]) = spec.color_rgb {
        let bgr = u32::from(r) | (u32::from(g) << 8) | (u32::from(b) << 16);
        buf.extend_from_slice(&u32::MAX.to_le_bytes());
        buf.extend_from_slice(&TAG_COLOR_OVERRIDER.to_le_bytes());
        buf.extend_from_slice(&u32::MAX.to_le_bytes());
        buf.extend_from_slice(&TAG_COLOR_OVERRIDER.to_le_bytes());
        // Inline m_oProjPenColor
        buf.extend_from_slice(&bgr.to_le_bytes());
        // Inline m_oCutPenColor
        buf.extend_from_slice(&NO_COLOUR.to_le_bytes());
    } else {
        buf.extend_from_slice(&0u32.to_le_bytes()); // Null proj pen
        buf.extend_from_slice(&0u32.to_le_bytes()); // Null cut pen
    }
    buf
}

/// Encode a native `RbsHvacSystem` or `RbsPipingSystem` object block.
pub(crate) fn encode_native_system_object(spec: &MepSystemSpec, domain: MepSystemDomain) -> Vec<u8> {
    let class_tag = match domain {
        MepSystemDomain::Hvac => TAG_RBS_HVAC_SYSTEM,
        MepSystemDomain::Piping => TAG_RBS_PIPING_SYSTEM,
        MepSystemDomain::Electrical => return Vec::new(),
    };
    let mut buf = Vec::with_capacity(96);
    push_object_header(&mut buf, spec.id, class_tag);
    buf.extend_from_slice(&u64::from(spec.id).to_le_bytes());
    push_utf16_counted(&mut buf, &spec.name);
    buf.extend_from_slice(&u64::from(spec.type_id).to_le_bytes());
    buf
}

/// Encode a native `RbsDuctCurve`, `RbsPipeCurve`, or `FamilyInstance` object block naming the
/// element's assigned HVAC/Piping system IDs via inline `MEPAnalyticalModelCell` entries.
pub(crate) fn encode_native_element_system_link(element_id: u32, cat: CategoryId, system_ids: &[u32]) -> Vec<u8> {
    if system_ids.is_empty() {
        return Vec::new();
    }
    let class_tag = match cat {
        CategoryId::Duct => TAG_RBS_DUCT_CURVE,
        CategoryId::Pipe => TAG_RBS_PIPE_CURVE,
        CategoryId::DuctFitting
        | CategoryId::PipeFitting
        | CategoryId::AirTerminal
        | CategoryId::Sprinkler
        | CategoryId::MechanicalEquipment
        | CategoryId::PlumbingFixture => TAG_FAMILY_INSTANCE,
        _ => return Vec::new(),
    };
    let mut buf = Vec::with_capacity(64 + system_ids.len() * 24);
    push_object_header(&mut buf, element_id, class_tag);
    // m_id
    buf.extend_from_slice(&u64::from(element_id).to_le_bytes());
    // m_cells: counted list of inline MEPAnalyticalModelCell pointers
    buf.extend_from_slice(&(system_ids.len() as u32).to_le_bytes());
    for _ in system_ids {
        buf.extend_from_slice(&u32::MAX.to_le_bytes());
        buf.extend_from_slice(&TAG_MEP_ANALYTICAL_CELL.to_le_bytes());
    }
    // Trailing scalar on RbsDuctCurve / RbsPipeCurve
    if class_tag == TAG_RBS_DUCT_CURVE || class_tag == TAG_RBS_PIPE_CURVE {
        buf.extend_from_slice(&1.0f64.to_le_bytes());
    }
    // Inline MEPAnalyticalModelCell payloads
    for &sid in system_ids {
        buf.extend_from_slice(&u64::MAX.to_le_bytes()); // m_equipmentGroupId
        buf.extend_from_slice(&u64::from(sid).to_le_bytes()); // m_systemId
    }
    buf
}

// ---------------------------------------------------------------------------
// 5. Lossless Binary Catalogs (`/Global/DatumViewCatalog` & `/Global/MepSystemGraph`)
// ---------------------------------------------------------------------------

/// Decoded contents of `/Global/DatumViewCatalog` (`RCVD` v1).
#[derive(Debug, Clone, PartialEq)]
pub struct DatumViewCatalog {
    pub grids: Vec<GridSpec>,
    pub phases: Vec<PhaseSpec>,
    pub element_phases: Vec<ElementPhaseSpec>,
    pub views: Vec<ViewSpec>,
    pub sheets: Vec<SheetSpec>,
}

/// Decoded contents of `/Global/MepSystemGraph` (`RCMG` v1).
#[derive(Debug, Clone, PartialEq)]
pub struct MepSystemGraph {
    pub system_types: Vec<MepSystemTypeSpec>,
    pub systems: Vec<MepSystemSpec>,
    pub edges: Vec<MepSystemEdgeSpec>,
}

fn write_str(out: &mut Vec<u8>, s: &str) {
    let bytes = s.as_bytes();
    out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(bytes);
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

fn write_opt_f64(out: &mut Vec<u8>, v: Option<f64>) {
    match v {
        Some(x) => {
            out.push(1);
            out.extend_from_slice(&x.to_le_bytes());
        }
        None => out.push(0),
    }
}

struct Cursor<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], WriteError> {
        let end = self.pos.checked_add(n).ok_or_else(|| WriteError::InvalidField("stream", "offset overflow".into()))?;
        let slice = self.buf.get(self.pos..end).ok_or_else(|| WriteError::InvalidField("stream", "unexpected EOF".into()))?;
        self.pos = end;
        Ok(slice)
    }

    fn u8(&mut self) -> Result<u8, WriteError> {
        Ok(self.take(1)?[0])
    }

    fn bool(&mut self, field: &'static str) -> Result<bool, WriteError> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            b => Err(WriteError::InvalidField(field, format!("invalid bool tag {b}"))),
        }
    }

    fn bounded_cap(&self, count: usize, min_elem_bytes: usize) -> usize {
        let rem = self.buf.len().saturating_sub(self.pos);
        count.min(rem / min_elem_bytes.max(1))
    }

    fn u16(&mut self) -> Result<u16, WriteError> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }

    fn u32(&mut self) -> Result<u32, WriteError> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }

    fn f64(&mut self) -> Result<f64, WriteError> {
        Ok(f64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }

    fn count(&mut self, field: &'static str) -> Result<usize, WriteError> {
        let n = self.u32()? as usize;
        if n > MAX_DECODE_ITEMS {
            return Err(WriteError::InvalidField(field, format!("item count {n} exceeds limit")));
        }
        Ok(n)
    }

    fn string(&mut self, field: &'static str) -> Result<String, WriteError> {
        let len = self.u32()? as usize;
        if len > MAX_DECODE_STR_BYTES {
            return Err(WriteError::InvalidField(field, format!("string length {len} exceeds limit")));
        }
        let bytes = self.take(len)?;
        String::from_utf8(bytes.to_vec()).map_err(|_| WriteError::InvalidField(field, "invalid UTF-8".into()))
    }

    fn opt_u32(&mut self) -> Result<Option<u32>, WriteError> {
        match self.u8()? {
            0 => Ok(None),
            1 => Ok(Some(self.u32()?)),
            b => Err(WriteError::InvalidField("stream", format!("invalid option tag {b}"))),
        }
    }

    fn opt_f64(&mut self) -> Result<Option<f64>, WriteError> {
        match self.u8()? {
            0 => Ok(None),
            1 => Ok(Some(self.f64()?)),
            b => Err(WriteError::InvalidField("stream", format!("invalid option tag {b}"))),
        }
    }
}

/// Encode `/Global/DatumViewCatalog` (`RCVD` v1) as gzip-compressed bytes.
pub(crate) fn encode_datum_view_catalog(catalog: &DatumViewCatalog) -> Result<Vec<u8>, WriteError> {
    let mut raw = Vec::with_capacity(512);
    raw.extend_from_slice(RCVD_MAGIC);
    raw.extend_from_slice(&RCVD_VERSION.to_le_bytes());

    // Grids
    raw.extend_from_slice(&(catalog.grids.len() as u32).to_le_bytes());
    for g in &catalog.grids {
        raw.extend_from_slice(&g.id.to_le_bytes());
        write_str(&mut raw, &g.label);
        match g.curve {
            GridCurve::Straight { start_m, end_m } => {
                raw.push(1);
                for v in [start_m[0], start_m[1], end_m[0], end_m[1]] {
                    raw.extend_from_slice(&v.to_le_bytes());
                }
            }
            GridCurve::Arc { center_m, radius_m, start_angle_rad, end_angle_rad } => {
                raw.push(2);
                for v in [center_m[0], center_m[1], radius_m, start_angle_rad, end_angle_rad] {
                    raw.extend_from_slice(&v.to_le_bytes());
                }
            }
        }
        raw.extend_from_slice(&g.bottom_m.to_le_bytes());
        raw.extend_from_slice(&g.top_m.to_le_bytes());
        raw.push(u8::from(g.start_bubble));
        raw.push(u8::from(g.end_bubble));
        write_opt_u32(&mut raw, g.partition_id);
    }

    // Phases
    raw.extend_from_slice(&(catalog.phases.len() as u32).to_le_bytes());
    for p in &catalog.phases {
        raw.extend_from_slice(&p.id.to_le_bytes());
        write_str(&mut raw, &p.name);
        write_str(&mut raw, &p.description);
    }

    // Element phase links
    raw.extend_from_slice(&(catalog.element_phases.len() as u32).to_le_bytes());
    for ep in &catalog.element_phases {
        raw.extend_from_slice(&ep.element_id.to_le_bytes());
        raw.extend_from_slice(&ep.created_phase_id.to_le_bytes());
        write_opt_u32(&mut raw, ep.demolished_phase_id);
    }

    // Views
    raw.extend_from_slice(&(catalog.views.len() as u32).to_le_bytes());
    for v in &catalog.views {
        raw.extend_from_slice(&v.id.to_le_bytes());
        write_str(&mut raw, &v.name);
        raw.push(v.kind as u8);
        raw.push(v.discipline as u8);
        raw.extend_from_slice(&v.scale.to_le_bytes());
        write_opt_u32(&mut raw, v.level_id);
        write_opt_u32(&mut raw, v.phase_id);
        if let Some((min_m, max_m)) = v.crop_box_m {
            raw.push(1);
            for c in min_m.into_iter().chain(max_m) {
                raw.extend_from_slice(&c.to_le_bytes());
            }
        } else {
            raw.push(0);
        }
    }

    // Sheets
    raw.extend_from_slice(&(catalog.sheets.len() as u32).to_le_bytes());
    for s in &catalog.sheets {
        raw.extend_from_slice(&s.id.to_le_bytes());
        write_str(&mut raw, &s.sheet_number);
        write_str(&mut raw, &s.sheet_name);
        write_str(&mut raw, &s.title_block_name);
        raw.extend_from_slice(&s.width_mm.to_le_bytes());
        raw.extend_from_slice(&s.height_mm.to_le_bytes());
        raw.extend_from_slice(&(s.viewports.len() as u32).to_le_bytes());
        for vp in &s.viewports {
            raw.extend_from_slice(&vp.id.to_le_bytes());
            raw.extend_from_slice(&vp.view_id.to_le_bytes());
            write_str(&mut raw, &vp.detail_number);
            write_str(&mut raw, &vp.title_on_sheet);
            raw.extend_from_slice(&vp.center_mm[0].to_le_bytes());
            raw.extend_from_slice(&vp.center_mm[1].to_le_bytes());
        }
    }

    gzip(&raw)
}

fn gunzip_bounded(gz: &[u8], field: &'static str) -> Result<Vec<u8>, WriteError> {
    let mut raw = Vec::new();
    GzDecoder::new(gz).take(MAX_DECODE_BYTES + 1).read_to_end(&mut raw)?;
    if raw.len() as u64 > MAX_DECODE_BYTES {
        return Err(WriteError::InvalidField(field, format!("decompressed payload exceeds {MAX_DECODE_BYTES} bytes")));
    }
    Ok(raw)
}

/// Decode `/Global/DatumViewCatalog` from its paged CFB stream bytes.
pub fn decode_datum_view_catalog(paged_stream: &[u8]) -> Result<DatumViewCatalog, WriteError> {
    let gz = crate::phase2::unpage_cfb_stream(paged_stream)?;
    let raw = gunzip_bounded(&gz, "DatumViewCatalog")?;
    let mut cur = Cursor::new(&raw);
    if cur.take(4)? != RCVD_MAGIC {
        return Err(WriteError::InvalidField("DatumViewCatalog", "bad magic".into()));
    }
    let ver = cur.u16()?;
    if ver != RCVD_VERSION {
        return Err(WriteError::InvalidField("DatumViewCatalog", format!("unsupported version {ver}")));
    }

    let grid_n = cur.count("grids")?;
    let mut grids = Vec::with_capacity(cur.bounded_cap(grid_n, 58));
    for _ in 0..grid_n {
        let id = cur.u32()?;
        let label = cur.string("grid.label")?;
        let curve = match cur.u8()? {
            1 => GridCurve::Straight { start_m: [cur.f64()?, cur.f64()?], end_m: [cur.f64()?, cur.f64()?] },
            2 => GridCurve::Arc {
                center_m: [cur.f64()?, cur.f64()?],
                radius_m: cur.f64()?,
                start_angle_rad: cur.f64()?,
                end_angle_rad: cur.f64()?,
            },
            t => return Err(WriteError::InvalidField("grid.curve", format!("unknown curve tag {t}"))),
        };
        let bottom_m = cur.f64()?;
        let top_m = cur.f64()?;
        let start_bubble = cur.bool("grid.start_bubble")?;
        let end_bubble = cur.bool("grid.end_bubble")?;
        let partition_id = cur.opt_u32()?;
        let grid = GridSpec { id, label, curve, bottom_m, top_m, start_bubble, end_bubble, partition_id };
        let _ = grid.validate_and_box()?;
        grids.push(grid);
    }

    let phase_n = cur.count("phases")?;
    let mut phases = Vec::with_capacity(cur.bounded_cap(phase_n, 12));
    for _ in 0..phase_n {
        let phase = PhaseSpec { id: cur.u32()?, name: cur.string("phase.name")?, description: cur.string("phase.description")? };
        phase.validate()?;
        phases.push(phase);
    }

    let ep_n = cur.count("element_phases")?;
    let mut element_phases = Vec::with_capacity(cur.bounded_cap(ep_n, 9));
    for _ in 0..ep_n {
        let ep = ElementPhaseSpec { element_id: cur.u32()?, created_phase_id: cur.u32()?, demolished_phase_id: cur.opt_u32()? };
        check_id(ep.element_id, "element_phase.element_id")?;
        check_id(ep.created_phase_id, "element_phase.created_phase_id")?;
        if let Some(d) = ep.demolished_phase_id {
            check_id(d, "element_phase.demolished_phase_id")?;
            if d == ep.created_phase_id {
                return Err(WriteError::InvalidField(
                    "element_phase.demolished_phase_id",
                    "cannot demolish an element in the same phase it was created".into(),
                ));
            }
        }
        element_phases.push(ep);
    }

    let view_n = cur.count("views")?;
    let mut views = Vec::with_capacity(cur.bounded_cap(view_n, 17));
    for _ in 0..view_n {
        let id = cur.u32()?;
        let name = cur.string("view.name")?;
        let kind = ViewKind::from_u8(cur.u8()?)?;
        let discipline = ViewDiscipline::from_u8(cur.u8()?)?;
        let scale = cur.u32()?;
        let level_id = cur.opt_u32()?;
        let phase_id = cur.opt_u32()?;
        let crop_box_m = match cur.u8()? {
            0 => None,
            1 => Some(([cur.f64()?, cur.f64()?, cur.f64()?], [cur.f64()?, cur.f64()?, cur.f64()?])),
            b => return Err(WriteError::InvalidField("view.crop_box_m", format!("invalid option tag {b}"))),
        };
        let view = ViewSpec { id, name, kind, discipline, scale, level_id, phase_id, crop_box_m };
        let _ = view.validate()?;
        views.push(view);
    }

    let sheet_n = cur.count("sheets")?;
    let mut sheets = Vec::with_capacity(cur.bounded_cap(sheet_n, 36));
    let mut total_viewports: usize = 0;
    for _ in 0..sheet_n {
        let id = cur.u32()?;
        let sheet_number = cur.string("sheet.sheet_number")?;
        let sheet_name = cur.string("sheet.sheet_name")?;
        let title_block_name = cur.string("sheet.title_block_name")?;
        let width_mm = cur.f64()?;
        let height_mm = cur.f64()?;
        let vp_n = cur.count("viewports")?;
        total_viewports = total_viewports
            .checked_add(vp_n)
            .filter(|&n| n <= MAX_DECODE_ITEMS)
            .ok_or_else(|| WriteError::InvalidField("viewports", "aggregate viewport count exceeds limit".into()))?;
        let mut viewports = Vec::with_capacity(cur.bounded_cap(vp_n, 32));
        for _ in 0..vp_n {
            viewports.push(ViewportPlacementSpec {
                id: cur.u32()?,
                view_id: cur.u32()?,
                detail_number: cur.string("viewport.detail_number")?,
                title_on_sheet: cur.string("viewport.title_on_sheet")?,
                center_mm: [cur.f64()?, cur.f64()?],
            });
        }
        let sheet = SheetSpec { id, sheet_number, sheet_name, title_block_name, width_mm, height_mm, viewports };
        let _ = sheet.validate()?;
        sheets.push(sheet);
    }

    if cur.pos != raw.len() {
        return Err(WriteError::InvalidField("DatumViewCatalog", format!("trailing {} bytes after payload", raw.len() - cur.pos)));
    }

    Ok(DatumViewCatalog { grids, phases, element_phases, views, sheets })
}

/// Encode `/Global/MepSystemGraph` (`RCMG` v1) as gzip-compressed bytes.
pub(crate) fn encode_mep_system_graph(graph: &MepSystemGraph) -> Result<Vec<u8>, WriteError> {
    let mut raw = Vec::with_capacity(512);
    raw.extend_from_slice(RCMG_MAGIC);
    raw.extend_from_slice(&RCMG_VERSION.to_le_bytes());

    raw.extend_from_slice(&(graph.system_types.len() as u32).to_le_bytes());
    for st in &graph.system_types {
        raw.extend_from_slice(&st.id.to_le_bytes());
        write_str(&mut raw, &st.name);
        write_str(&mut raw, &st.abbreviation);
        raw.push(st.classification as u8);
        if let Some(rgb) = st.color_rgb {
            raw.push(1);
            raw.extend_from_slice(&rgb);
        } else {
            raw.push(0);
        }
        write_opt_u32(&mut raw, st.material_id);
        write_opt_f64(&mut raw, st.fluid_temp_k);
    }

    raw.extend_from_slice(&(graph.systems.len() as u32).to_le_bytes());
    for s in &graph.systems {
        raw.extend_from_slice(&s.id.to_le_bytes());
        write_str(&mut raw, &s.name);
        raw.extend_from_slice(&s.type_id.to_le_bytes());
        raw.extend_from_slice(&(s.member_ids.len() as u32).to_le_bytes());
        for &mid in &s.member_ids {
            raw.extend_from_slice(&mid.to_le_bytes());
        }
        write_opt_f64(&mut raw, s.design_flow_l_s);
        write_opt_f64(&mut raw, s.design_load_va);
        write_opt_f64(&mut raw, s.voltage_v);
    }

    raw.extend_from_slice(&(graph.edges.len() as u32).to_le_bytes());
    for e in &graph.edges {
        raw.extend_from_slice(&e.system_id.to_le_bytes());
        raw.extend_from_slice(&e.from_element_id.to_le_bytes());
        raw.extend_from_slice(&e.from_port.to_le_bytes());
        raw.extend_from_slice(&e.to_element_id.to_le_bytes());
        raw.extend_from_slice(&e.to_port.to_le_bytes());
        write_opt_f64(&mut raw, e.flow_l_s);
    }

    gzip(&raw)
}

/// Decode `/Global/MepSystemGraph` from its paged CFB stream bytes.
pub fn decode_mep_system_graph(paged_stream: &[u8]) -> Result<MepSystemGraph, WriteError> {
    let gz = crate::phase2::unpage_cfb_stream(paged_stream)?;
    let raw = gunzip_bounded(&gz, "MepSystemGraph")?;
    let mut cur = Cursor::new(&raw);
    if cur.take(4)? != RCMG_MAGIC {
        return Err(WriteError::InvalidField("MepSystemGraph", "bad magic".into()));
    }
    let ver = cur.u16()?;
    if ver != RCMG_VERSION {
        return Err(WriteError::InvalidField("MepSystemGraph", format!("unsupported version {ver}")));
    }

    let st_n = cur.count("system_types")?;
    let mut system_types = Vec::with_capacity(cur.bounded_cap(st_n, 16));
    for _ in 0..st_n {
        let id = cur.u32()?;
        let name = cur.string("mep_system_type.name")?;
        let abbreviation = cur.string("mep_system_type.abbreviation")?;
        let classification = MepSystemClassification::from_u8(cur.u8()?)?;
        let color_rgb = match cur.u8()? {
            0 => None,
            1 => Some([cur.u8()?, cur.u8()?, cur.u8()?]),
            b => return Err(WriteError::InvalidField("mep_system_type.color_rgb", format!("invalid option tag {b}"))),
        };
        let material_id = cur.opt_u32()?;
        let fluid_temp_k = cur.opt_f64()?;
        let st = MepSystemTypeSpec { id, name, abbreviation, classification, color_rgb, material_id, fluid_temp_k };
        st.validate()?;
        system_types.push(st);
    }

    let sys_n = cur.count("systems")?;
    let mut systems = Vec::with_capacity(cur.bounded_cap(sys_n, 19));
    let mut total_members: usize = 0;
    for _ in 0..sys_n {
        let id = cur.u32()?;
        let name = cur.string("mep_system.name")?;
        let type_id = cur.u32()?;
        let mem_n = cur.count("mep_system.member_ids")?;
        total_members = total_members
            .checked_add(mem_n)
            .filter(|&n| n <= MAX_DECODE_ITEMS)
            .ok_or_else(|| WriteError::InvalidField("mep_system.member_ids", "aggregate member count exceeds limit".into()))?;
        let mut member_ids = Vec::with_capacity(cur.bounded_cap(mem_n, 4));
        for _ in 0..mem_n {
            member_ids.push(cur.u32()?);
        }
        let design_flow_l_s = cur.opt_f64()?;
        let design_load_va = cur.opt_f64()?;
        let voltage_v = cur.opt_f64()?;
        let s = MepSystemSpec { id, name, type_id, member_ids, design_flow_l_s, design_load_va, voltage_v };
        s.validate()?;
        systems.push(s);
    }

    let edge_n = cur.count("edges")?;
    let mut edges = Vec::with_capacity(cur.bounded_cap(edge_n, 21));
    for _ in 0..edge_n {
        let edge = MepSystemEdgeSpec {
            system_id: cur.u32()?,
            from_element_id: cur.u32()?,
            from_port: cur.u32()?,
            to_element_id: cur.u32()?,
            to_port: cur.u32()?,
            flow_l_s: cur.opt_f64()?,
        };
        edge.validate()?;
        edges.push(edge);
    }

    if cur.pos != raw.len() {
        return Err(WriteError::InvalidField("MepSystemGraph", format!("trailing {} bytes after payload", raw.len() - cur.pos)));
    }

    Ok(MepSystemGraph { system_types, systems, edges })
}

// ---------------------------------------------------------------------------
// 6. RvtWriter Phase 7 Builder Methods & Validation
// ---------------------------------------------------------------------------

impl RvtWriter {
    /// Add a datum grid line (`OST_Grids`, `-2_000_220`).
    pub fn add_grid(&mut self, spec: GridSpec) -> Result<&mut Self, WriteError> {
        let _ = spec.validate_and_box()?;
        if let Some(pid) = spec.partition_id {
            self.assign_partition(spec.id, pid);
        }
        self.grids.push(spec);
        Ok(self)
    }

    /// Add a construction phase (`OST_Phases`, `-2_000_112`) in chronological order.
    pub fn add_phase(&mut self, spec: PhaseSpec) -> Result<&mut Self, WriteError> {
        spec.validate()?;
        if self.phases.len() >= MAX_PHASES {
            return Err(WriteError::InvalidField("phases", format!("cannot exceed {MAX_PHASES} phases")));
        }
        self.phases.push(spec);
        Ok(self)
    }

    /// Assign an element's `Phase Created` and optional `Phase Demolished`.
    pub fn assign_element_phase(
        &mut self,
        element_id: u32,
        created_phase_id: u32,
        demolished_phase_id: Option<u32>,
    ) -> Result<&mut Self, WriteError> {
        check_id(element_id, "element_phase.element_id")?;
        check_id(created_phase_id, "element_phase.created_phase_id")?;
        if let Some(d) = demolished_phase_id {
            check_id(d, "element_phase.demolished_phase_id")?;
            if d == created_phase_id {
                return Err(WriteError::InvalidField(
                    "element_phase.demolished_phase_id",
                    "cannot demolish an element in the same phase it was created".to_string(),
                ));
            }
        }
        self.element_phases.push(ElementPhaseSpec { element_id, created_phase_id, demolished_phase_id });
        Ok(self)
    }

    /// Add a model view (`OST_Views`, `-2_000_279`).
    pub fn add_view(&mut self, spec: ViewSpec) -> Result<&mut Self, WriteError> {
        let bbox = spec.validate()?;
        let mut refs = Vec::new();
        if let Some(lid) = spec.level_id {
            refs.push(u64::from(lid));
        }
        if let Some(pid) = spec.phase_id {
            refs.push(u64::from(pid));
        }
        let elem = ElementSpec { id: spec.id, category: CategoryId::View, placed: true, bbox, refs };
        let sym = SymbolNameSpec { symbol_id: spec.id, name: spec.name.clone(), category: CategoryId::View };
        self.elements.push(elem);
        self.symbol_names.push(sym);
        self.views.push(spec);
        Ok(self)
    }

    /// Add a drawing sheet (`OST_Sheets`, `-2_003_100`) and its placed viewports (`OST_Viewports`).
    pub fn add_sheet(&mut self, spec: SheetSpec) -> Result<&mut Self, WriteError> {
        let bbox = spec.validate()?;
        let sheet_elem = ElementSpec { id: spec.id, category: CategoryId::Sheet, placed: true, bbox, refs: Vec::new() };
        let sheet_sym = SymbolNameSpec {
            symbol_id: spec.id,
            name: format!("{} - {}", spec.sheet_number, spec.sheet_name),
            category: CategoryId::Sheet,
        };
        let mut vp_elems = Vec::with_capacity(spec.viewports.len());
        for vp in &spec.viewports {
            let cx = vp.center_mm[0] / 1000.0;
            let cy = vp.center_mm[1] / 1000.0;
            let vp_bbox = FeetBox::from_meters([(cx - 0.05).max(0.0), (cy - 0.05).max(0.0), 0.0], [cx + 0.05, cy + 0.05, 0.01])?;
            vp_elems.push(ElementSpec {
                id: vp.id,
                category: CategoryId::Viewport,
                placed: true,
                bbox: vp_bbox,
                refs: vec![u64::from(spec.id), u64::from(vp.view_id)],
            });
        }
        self.elements.push(sheet_elem);
        self.symbol_names.push(sheet_sym);
        self.elements.extend(vp_elems);
        self.sheets.push(spec);
        Ok(self)
    }

    /// Add a typed MEP system type (`RbsHvacSystemType` / `RbsPipingSystemType` / Electrical).
    pub fn add_mep_system_type(&mut self, spec: MepSystemTypeSpec) -> Result<&mut Self, WriteError> {
        spec.validate()?;
        self.mep_system_types.push(spec);
        Ok(self)
    }

    /// Add a typed MEP system instance (`OST_DuctSystem` / `OST_PipingSystem` / `OST_ElectricalCircuit`).
    pub fn add_mep_system(&mut self, spec: MepSystemSpec) -> Result<&mut Self, WriteError> {
        spec.validate()?;
        self.mep_systems.push(spec);
        Ok(self)
    }

    /// Add a directed port-to-port edge to an MEP system graph.
    pub fn add_mep_system_edge(&mut self, spec: MepSystemEdgeSpec) -> Result<&mut Self, WriteError> {
        spec.validate()?;
        self.mep_system_edges.push(spec);
        Ok(self)
    }

    /// Validate all Phase 7 specs and cross-references before serialization.
    pub(crate) fn validate_phase7(&self, seen_ids: &mut BTreeSet<u32>) -> Result<(), WriteError> {
        // 1. Grids
        let mut grid_labels = BTreeSet::new();
        for g in &self.grids {
            let _ = g.validate_and_box()?;
            if !seen_ids.insert(g.id) {
                return Err(WriteError::DuplicateElementId(g.id));
            }
            if !grid_labels.insert(g.label.as_str()) {
                return Err(WriteError::InvalidField("grid.label", format!("duplicate grid label '{}'", g.label)));
            }
        }

        // 2. Phases
        if self.phases.len() == 1 {
            return Err(WriteError::InvalidField(
                "phases",
                "Revit phase tables require at least 2 phases (e.g., Existing and New Construction)".to_string(),
            ));
        }
        if self.phases.len() > MAX_PHASES {
            return Err(WriteError::InvalidField("phases", format!("cannot exceed {MAX_PHASES} phases")));
        }
        let mut phase_index: BTreeMap<u32, usize> = BTreeMap::new();
        let mut phase_names = BTreeSet::new();
        for (idx, p) in self.phases.iter().enumerate() {
            p.validate()?;
            if !seen_ids.insert(p.id) {
                return Err(WriteError::DuplicateElementId(p.id));
            }
            if !phase_names.insert(p.name.as_str()) {
                return Err(WriteError::InvalidField("phase.name", format!("duplicate phase name '{}'", p.name)));
            }
            phase_index.insert(p.id, idx);
        }

        let elem_cats: BTreeMap<u32, CategoryId> = self.elements.iter().map(|e| (e.id, e.category)).collect();
        let extra_phased_ids: BTreeSet<u32> = self
            .placed_family_geometries
            .iter()
            .map(|p| p.id)
            .chain(self.direct_geometry_elements.iter().map(|d| d.id))
            .chain(self.rebars.iter().map(|r| r.id))
            .chain(self.toposurfaces.iter().map(|t| t.id))
            .chain(self.building_pads.iter().map(|p| p.id))
            .chain(self.rvt_links.iter().map(|lk| lk.id))
            .collect();
        let mut phased_elems = BTreeSet::new();
        for ep in &self.element_phases {
            check_id(ep.element_id, "element_phase.element_id")?;
            if !elem_cats.contains_key(&ep.element_id) && !extra_phased_ids.contains(&ep.element_id) {
                return Err(WriteError::InvalidField("element_phase.element_id", format!("element {} does not exist", ep.element_id)));
            }
            if !phased_elems.insert(ep.element_id) {
                return Err(WriteError::InvalidField(
                    "element_phase.element_id",
                    format!("duplicate phase assignment for element {}", ep.element_id),
                ));
            }
            let Some(&c_idx) = phase_index.get(&ep.created_phase_id) else {
                return Err(WriteError::InvalidField(
                    "element_phase.created_phase_id",
                    format!("unknown phase_id {}", ep.created_phase_id),
                ));
            };
            if let Some(d_id) = ep.demolished_phase_id {
                let Some(&d_idx) = phase_index.get(&d_id) else {
                    return Err(WriteError::InvalidField("element_phase.demolished_phase_id", format!("unknown phase_id {d_id}")));
                };
                if d_idx <= c_idx {
                    return Err(WriteError::InvalidField(
                        "element_phase.demolished_phase_id",
                        format!(
                            "element {} demolished phase ({d_id}) must come strictly after created phase ({})",
                            ep.element_id, ep.created_phase_id
                        ),
                    ));
                }
            }
        }

        // 3. Views & Sheets
        let level_ids: BTreeSet<u32> = self.levels.iter().map(|l| l.id).collect();
        let mut view_ids = BTreeSet::new();
        let mut view_names = BTreeSet::new();
        for v in &self.views {
            let _ = v.validate()?;
            if !view_ids.insert(v.id) {
                return Err(WriteError::DuplicateElementId(v.id));
            }
            if elem_cats.get(&v.id) != Some(&CategoryId::View) && !seen_ids.insert(v.id) {
                return Err(WriteError::DuplicateElementId(v.id));
            }
            if !view_names.insert(v.name.as_str()) {
                return Err(WriteError::InvalidField("view.name", format!("duplicate view name '{}'", v.name)));
            }
            if let Some(lid) = v.level_id
                && !level_ids.contains(&lid)
            {
                return Err(WriteError::InvalidField("view.level_id", format!("view {} references unknown level_id {lid}", v.id)));
            }
            if let Some(pid) = v.phase_id
                && !phase_index.contains_key(&pid)
            {
                return Err(WriteError::InvalidField("view.phase_id", format!("view {} references unknown phase_id {pid}", v.id)));
            }
        }

        let mut sheet_ids = BTreeSet::new();
        let mut viewport_ids = BTreeSet::new();
        let mut sheet_numbers = BTreeSet::new();
        let mut placed_views = BTreeSet::new();
        for s in &self.sheets {
            let _ = s.validate()?;
            if !sheet_ids.insert(s.id) {
                return Err(WriteError::DuplicateElementId(s.id));
            }
            if elem_cats.get(&s.id) != Some(&CategoryId::Sheet) && !seen_ids.insert(s.id) {
                return Err(WriteError::DuplicateElementId(s.id));
            }
            if !sheet_numbers.insert(s.sheet_number.as_str()) {
                return Err(WriteError::InvalidField("sheet.sheet_number", format!("duplicate sheet number '{}'", s.sheet_number)));
            }
            for vp in &s.viewports {
                if !viewport_ids.insert(vp.id) {
                    return Err(WriteError::DuplicateElementId(vp.id));
                }
                if elem_cats.get(&vp.id) != Some(&CategoryId::Viewport) && !seen_ids.insert(vp.id) {
                    return Err(WriteError::DuplicateElementId(vp.id));
                }
                if !view_ids.contains(&vp.view_id) {
                    return Err(WriteError::InvalidField(
                        "viewport.view_id",
                        format!("viewport {} references unknown view_id {}", vp.id, vp.view_id),
                    ));
                }
                if !placed_views.insert(vp.view_id) {
                    return Err(WriteError::InvalidField(
                        "viewport.view_id",
                        format!("view {} is placed on multiple viewports (Revit allows a view on one sheet)", vp.view_id),
                    ));
                }
            }
        }

        // 4. Typed MEP System Graph
        let material_ids: BTreeSet<u32> = self.materials.iter().map(|m| m.id).collect();
        let mut sys_type_domains: BTreeMap<u32, MepSystemDomain> = BTreeMap::new();
        let mut sys_type_names = BTreeSet::new();
        for st in &self.mep_system_types {
            st.validate()?;
            if !seen_ids.insert(st.id) {
                return Err(WriteError::DuplicateElementId(st.id));
            }
            if !sys_type_names.insert(st.name.as_str()) {
                return Err(WriteError::InvalidField("mep_system_type.name", format!("duplicate MEP system type name '{}'", st.name)));
            }
            if let Some(mid) = st.material_id
                && !material_ids.contains(&mid)
            {
                return Err(WriteError::InvalidField(
                    "mep_system_type.material_id",
                    format!("system type {} references unknown material_id {mid}", st.id),
                ));
            }
            sys_type_domains.insert(st.id, st.classification.domain());
        }

        let mut sys_members: BTreeMap<u32, BTreeSet<u32>> = BTreeMap::new();
        let mut sys_names = BTreeSet::new();
        for s in &self.mep_systems {
            s.validate()?;
            if !seen_ids.insert(s.id) {
                return Err(WriteError::DuplicateElementId(s.id));
            }
            if !sys_names.insert(s.name.as_str()) {
                return Err(WriteError::InvalidField("mep_system.name", format!("duplicate MEP system name '{}'", s.name)));
            }
            let Some(&domain) = sys_type_domains.get(&s.type_id) else {
                return Err(WriteError::InvalidField(
                    "mep_system.type_id",
                    format!("system {} references unknown system type_id {}", s.id, s.type_id),
                ));
            };
            let mut members = BTreeSet::new();
            for &mid in &s.member_ids {
                let Some(&cat) = elem_cats.get(&mid) else {
                    return Err(WriteError::InvalidField(
                        "mep_system.member_ids",
                        format!("system {} references unknown member element_id {mid}", s.id),
                    ));
                };
                if !category_compatible_with_domain(cat, domain) {
                    return Err(WriteError::InvalidField(
                        "mep_system.member_ids",
                        format!("element {mid} ({cat:?}) is incompatible with {domain:?} system {}", s.id),
                    ));
                }
                members.insert(mid);
            }
            sys_members.insert(s.id, members);
        }

        // Port counts for known runs (2 ports: 0, 1) and Phase 6 fittings (connectors.len())
        let mut port_counts: BTreeMap<u32, u32> = BTreeMap::new();
        for d in &self.ducts {
            port_counts.insert(d.id, 2);
        }
        for p in &self.pipes {
            port_counts.insert(p.id, 2);
        }
        for mf in &self.mep_fittings {
            port_counts.insert(mf.id, mf.connectors_m.len() as u32);
        }

        let mut seen_edges: BTreeSet<(u32, u32, u32, u32, u32)> = BTreeSet::new();
        for e in &self.mep_system_edges {
            e.validate()?;
            let Some(members) = sys_members.get(&e.system_id) else {
                return Err(WriteError::InvalidField("mep_edge.system_id", format!("edge references unknown system_id {}", e.system_id)));
            };
            if !members.contains(&e.from_element_id) || !members.contains(&e.to_element_id) {
                return Err(WriteError::InvalidField(
                    "mep_edge",
                    format!("edge ({} -> {}) endpoints must both be members of system {}", e.from_element_id, e.to_element_id, e.system_id),
                ));
            }
            if let Some(&max_p) = port_counts.get(&e.from_element_id)
                && e.from_port >= max_p
            {
                return Err(WriteError::InvalidField(
                    "mep_edge.from_port",
                    format!("port {} out of range (0..{max_p}) on element {}", e.from_port, e.from_element_id),
                ));
            }
            if let Some(&max_p) = port_counts.get(&e.to_element_id)
                && e.to_port >= max_p
            {
                return Err(WriteError::InvalidField(
                    "mep_edge.to_port",
                    format!("port {} out of range (0..{max_p}) on element {}", e.to_port, e.to_element_id),
                ));
            }
            let canon = if (e.from_element_id, e.from_port) <= (e.to_element_id, e.to_port) {
                (e.system_id, e.from_element_id, e.from_port, e.to_element_id, e.to_port)
            } else {
                (e.system_id, e.to_element_id, e.to_port, e.from_element_id, e.from_port)
            };
            if !seen_edges.insert(canon) {
                return Err(WriteError::InvalidField(
                    "mep_edge",
                    format!(
                        "duplicate edge between {}:{} and {}:{} in system {}",
                        e.from_element_id, e.from_port, e.to_element_id, e.to_port, e.system_id
                    ),
                ));
            }
        }

        Ok(())
    }

    /// Build a `DatumViewCatalog` snapshot from this writer if any Phase 7 datum/view/sheet
    /// entries are present.
    pub(crate) fn datum_view_catalog(&self) -> Option<DatumViewCatalog> {
        if self.grids.is_empty()
            && self.phases.is_empty()
            && self.element_phases.is_empty()
            && self.views.is_empty()
            && self.sheets.is_empty()
        {
            return None;
        }
        Some(DatumViewCatalog {
            grids: self.grids.clone(),
            phases: self.phases.clone(),
            element_phases: self.element_phases.clone(),
            views: self.views.clone(),
            sheets: self.sheets.clone(),
        })
    }

    /// Build a `MepSystemGraph` snapshot from this writer if any MEP system entries are present.
    pub(crate) fn mep_system_graph(&self) -> Option<MepSystemGraph> {
        if self.mep_system_types.is_empty() && self.mep_systems.is_empty() && self.mep_system_edges.is_empty() {
            return None;
        }
        Some(MepSystemGraph {
            system_types: self.mep_system_types.clone(),
            systems: self.mep_systems.clone(),
            edges: self.mep_system_edges.clone(),
        })
    }
}

/// Encode a UTF-16LE label block for a grid (kept separate from `levels` elevation blocks).
pub(crate) fn encode_grid_label_hint(grid: &GridSpec) -> Vec<u8> {
    let mut out = Vec::with_capacity(32 + grid.label.len() * 2);
    out.extend_from_slice(b"GRDL");
    out.extend_from_slice(&grid.id.to_le_bytes());
    let wide = wide_utf16(&grid.label);
    out.extend_from_slice(&(wide.len() as u32).to_le_bytes());
    out.extend_from_slice(&wide);
    out
}
