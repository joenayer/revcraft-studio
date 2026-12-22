//! Phase 6: Sloped/Extruded Roofs (`Roof` class), Curtain Walls (`OST_CurtainWallMullions` /
//! `OST_CurtainWallPanels`), Stairs & Railings (`OST_StairsRuns` / `OST_StairsLandings` /
//! `OST_Stairs` / `OST_Railings`), and MEP Fittings & Equipment (`OST_PipeFitting`,
//! `OST_DuctFitting`, `OST_CableTrayFitting`, `OST_AirTerminal`, `OST_Sprinklers`,
//! `OST_MechanicalEquipment`, `OST_ElectricalEquipment`, `OST_PlumbingFixtures`) with native
//! multi-port `CellList` Connector records.
//!
//! All encodings are 100% clean-room and verified end-to-end against `bimcraft-rvt::import()`.

use std::collections::BTreeSet;

use crate::phase3::{WallCurve, encode_element_data_header};
use crate::phase4::{SketchLineSpec, SymbolNameSpec, check_box_meters};
use crate::{CategoryId, ElementSpec, FeetBox, METERS_PER_FOOT, RvtWriter, WriteError};

fn check_element_id(id: u32) -> Result<(), WriteError> {
    if id == 0 || id == u32::MAX {
        return Err(WriteError::InvalidElementId(id));
    }
    Ok(())
}

/// Revit schema class tag for `Roof` (extruded/sloped roof) in `/Formats/Latest`.
pub(crate) const ROOF_CLASS_TAG: u16 = 22;

const MAX_ROOF_PROFILE_POINTS: usize = 256;
const MAX_CURTAIN_BAYS: usize = 64;
const MAX_CURTAIN_TRANSOMS: usize = 16;
const MAX_STAIR_PARTS: usize = 16;
const MAX_CONNECTORS: usize = 16;
const MIN_EXTENT_M: f64 = 1e-3;
const MAX_REVIT_FEET: f64 = 250_000.0;

fn check_point_meters(p: [f64; 3], field: &'static str) -> Result<[f64; 3], WriteError> {
    let mut ft = [0.0; 3];
    for i in 0..3 {
        if !p[i].is_finite() {
            return Err(WriteError::InvalidField(field, "coordinates must be finite".into()));
        }
        let v = p[i] / METERS_PER_FOOT;
        if !v.is_finite() || v.abs() > MAX_REVIT_FEET {
            return Err(WriteError::InvalidField(field, format!("coordinate {v} ft exceeds Revit bounds (+/- {MAX_REVIT_FEET} ft)")));
        }
        ft[i] = v;
    }
    Ok(ft)
}

/// Computes the perpendicular-offset underside profile `(along_m, z_m)` from a top profile and thickness (meters).
/// Matches `bimcraft-rvt::roofs::underside()` so extruded roofs pass exact bounding-box verification.
pub(crate) fn roof_underside_m(top: &[[f64; 2]], thickness_m: f64) -> Result<Vec<[f64; 2]>, WriteError> {
    if top.len() < 2 || top.len() > MAX_ROOF_PROFILE_POINTS {
        return Err(WriteError::InvalidField(
            "extruded_roof.profile_top_m",
            format!("profile must have 2..={MAX_ROOF_PROFILE_POINTS} points"),
        ));
    }
    if !thickness_m.is_finite() || thickness_m < 0.005 || thickness_m > 5.0 {
        return Err(WriteError::InvalidField("extruded_roof.thickness_m", "must be in [0.005, 5.0] m".into()));
    }
    for p in top {
        if !p[0].is_finite() || !p[1].is_finite() {
            return Err(WriteError::InvalidField("extruded_roof.profile_top_m", "coordinates must be finite".into()));
        }
    }
    let mut slopes = Vec::with_capacity(top.len() - 1);
    let mut drops = Vec::with_capacity(top.len() - 1);
    for w in top.windows(2) {
        let dx = w[1][0] - w[0][0];
        if dx < 0.002 {
            return Err(WriteError::InvalidField(
                "extruded_roof.profile_top_m",
                "profile points must strictly increase along the plan line (>= 2 mm)".into(),
            ));
        }
        let m = (w[1][1] - w[0][1]) / dx;
        if !m.is_finite() || m.abs() > 20.0 {
            return Err(WriteError::InvalidField("extruded_roof.profile_top_m", "roof slope exceeds valid range".into()));
        }
        slopes.push(m);
        drops.push(thickness_m * m.hypot(1.0));
    }
    let mut out = Vec::with_capacity(top.len());
    out.push([top[0][0], top[0][1] - drops[0]]);
    for k in 1..top.len() - 1 {
        let (m0, m1, d0, d1) = (slopes[k - 1], slopes[k], drops[k - 1], drops[k]);
        let denom = m0 - m1;
        let shift = if denom.abs() <= 1e-9 { 0.0 } else { (d0 - d1) / denom };
        out.push([top[k][0] + shift, top[k][1] + m0 * shift - d0]);
    }
    let last = top.len() - 1;
    out.push([top[last][0], top[last][1] - drops[last - 1]]);
    if out.windows(2).any(|w| {
        let dx = w[1][0] - w[0][0];
        !dx.is_finite() || dx < MIN_EXTENT_M || !w[0][1].is_finite() || !w[1][1].is_finite()
    }) {
        return Err(WriteError::InvalidField(
            "extruded_roof.thickness_m",
            "roof thickness is too large for the profile segment lengths".into(),
        ));
    }
    Ok(out)
}

/// Inverts an underside profile `(along_m, z_m)` into the top-surface profile `(along_m, z_m)`
/// for a given perpendicular `thickness_m` (used when exporting `bimcraft_core::model::Extrusion`).
pub(crate) fn roof_top_from_underside_m(under: &[[f64; 2]], thickness_m: f64) -> Result<Vec<[f64; 2]>, WriteError> {
    if under.len() < 2 || under.len() > MAX_ROOF_PROFILE_POINTS {
        return Err(WriteError::InvalidField("extruded_roof.profile", format!("profile must have 2..={MAX_ROOF_PROFILE_POINTS} points")));
    }
    if !thickness_m.is_finite() || thickness_m < 0.005 || thickness_m > 5.0 {
        return Err(WriteError::InvalidField("extruded_roof.thickness_m", "must be in [0.005, 5.0] m".into()));
    }
    for p in under {
        if !p[0].is_finite() || !p[1].is_finite() {
            return Err(WriteError::InvalidField("extruded_roof.profile", "coordinates must be finite".into()));
        }
    }
    let mut slopes = Vec::with_capacity(under.len() - 1);
    let mut lifts = Vec::with_capacity(under.len() - 1);
    for w in under.windows(2) {
        let dx = w[1][0] - w[0][0];
        if !dx.is_finite() || dx < 0.002 {
            return Err(WriteError::InvalidField("extruded_roof.profile", "underside profile must strictly increase".into()));
        }
        let m = (w[1][1] - w[0][1]) / dx;
        if !m.is_finite() || m.abs() > 20.0 {
            return Err(WriteError::InvalidField("extruded_roof.profile", "roof slope exceeds valid range".into()));
        }
        slopes.push(m);
        lifts.push(thickness_m * m.hypot(1.0));
    }
    let mut top = Vec::with_capacity(under.len());
    top.push([under[0][0], under[0][1] + lifts[0]]);
    for k in 1..under.len() - 1 {
        let (m0, m1, l0, l1) = (slopes[k - 1], slopes[k], lifts[k - 1], lifts[k]);
        let denom = m0 - m1;
        let shift = if denom.abs() <= 1e-9 { 0.0 } else { (l1 - l0) / denom };
        top.push([under[k][0] + shift, under[k][1] + m0 * shift + l0]);
    }
    let last = under.len() - 1;
    top.push([under[last][0], under[last][1] + lifts[last - 1]]);
    if top.windows(2).any(|w| {
        let dx = w[1][0] - w[0][0];
        !dx.is_finite() || dx < 0.002 || !w[0][1].is_finite() || !w[1][1].is_finite()
    }) {
        return Err(WriteError::InvalidField("extruded_roof.profile", "inverted top profile collapsed".into()));
    }
    Ok(top)
}

// ---------------------------------------------------------------------------
// 1. Sloped / Extruded Roof (`Roof` class, `OST_Roofs`)
// ---------------------------------------------------------------------------

/// Specification for a clean-room Revit extruded/sloped roof (`OST_Roofs`, class `Roof`).
///
/// The open chain `profile_top_m` (`[(along_m, z_m), ...]`) defines the top surface of the roof
/// in the upright plane from `line_start_m` to `line_end_m` (axis-aligned in plan), extruded from
/// `extrude_from_m` to `extrude_to_m` along the left normal `[-u.y, u.x]`.
#[derive(Debug, Clone, PartialEq)]
pub struct ExtrudedRoofSpec {
    pub id: u32,
    pub level_id: u32,
    pub type_id: u32,
    pub thickness_m: f64,
    pub line_start_m: [f64; 2],
    pub line_end_m: [f64; 2],
    pub profile_top_m: Vec<[f64; 2]>,
    pub extrude_from_m: f64,
    pub extrude_to_m: f64,
    pub sketch_line_start_id: u32,
}

impl ExtrudedRoofSpec {
    pub fn validate_and_build(&self) -> Result<(FeetBox, Vec<SketchLineSpec>), WriteError> {
        check_element_id(self.id)?;
        check_element_id(self.level_id)?;
        check_element_id(self.type_id)?;
        if self.id == self.level_id || self.id == self.type_id {
            return Err(WriteError::DuplicateElementId(self.id));
        }
        if self.level_id == self.type_id {
            return Err(WriteError::DuplicateElementId(self.level_id));
        }
        if !self.line_start_m[0].is_finite()
            || !self.line_start_m[1].is_finite()
            || !self.line_end_m[0].is_finite()
            || !self.line_end_m[1].is_finite()
            || !self.extrude_from_m.is_finite()
            || !self.extrude_to_m.is_finite()
        {
            return Err(WriteError::InvalidField("extruded_roof.line", "coordinates must be finite".into()));
        }
        if self.extrude_to_m - self.extrude_from_m < 0.01 {
            return Err(WriteError::InvalidField("extruded_roof.extrude", "extrude_to_m must exceed extrude_from_m by >= 10 mm".into()));
        }
        let dx = self.line_end_m[0] - self.line_start_m[0];
        let dy = self.line_end_m[1] - self.line_start_m[1];
        let run = dx.hypot(dy);
        if run < 0.01 {
            return Err(WriteError::InvalidField("extruded_roof.line", "plan line must be >= 10 mm".into()));
        }
        if dx.abs().min(dy.abs()) > 1e-6 {
            return Err(WriteError::InvalidField(
                "extruded_roof.line",
                "profile plane must be axis-aligned (East or North) for Revit box verification".into(),
            ));
        }
        // Normalize direction to East (+X) or North (+Y) to match `bimcraft-rvt::roofs::extruded`.
        // Reversing `u` also negates the left normal `n = [-u.y, u.x]`, so `(extrude_from_m, extrude_to_m)`
        // must be negated and swapped to keep the roof footprint on the exact same side of the line.
        let reversed = dx < -1e-6 || (dx.abs() <= 1e-6 && dy < 0.0);
        let (first, u, mut profile, extrude_from_m, extrude_to_m) = if reversed {
            let rev_u = [-dx / run, -dy / run];
            let rev_prof: Vec<[f64; 2]> = self.profile_top_m.iter().rev().map(|p| [run - p[0], p[1]]).collect();
            (self.line_end_m, rev_u, rev_prof, -self.extrude_to_m, -self.extrude_from_m)
        } else {
            (self.line_start_m, [dx / run, dy / run], self.profile_top_m.clone(), self.extrude_from_m, self.extrude_to_m)
        };
        if profile.len() < 2 {
            return Err(WriteError::InvalidField("extruded_roof.profile_top_m", "must have >= 2 points".into()));
        }
        if profile[0][0].abs() > 1e-4 || (profile[profile.len() - 1][0] - run).abs() > 1e-4 {
            return Err(WriteError::InvalidField(
                "extruded_roof.profile_top_m",
                "profile must span from along=0.0 to along=line_length".into(),
            ));
        }
        profile[0][0] = 0.0;
        if let Some(last) = profile.last_mut() {
            last[0] = run;
        }
        let under = roof_underside_m(&profile, self.thickness_m)?;
        let z0 = under.iter().map(|p| p[1]).fold(f64::INFINITY, f64::min);
        let z1 = profile.iter().map(|p| p[1]).fold(f64::NEG_INFINITY, f64::max);

        let n = [-u[1], u[0]];
        let corners_2d = [
            [first[0] + n[0] * extrude_from_m, first[1] + n[1] * extrude_from_m],
            [first[0] + n[0] * extrude_to_m, first[1] + n[1] * extrude_to_m],
            [first[0] + u[0] * run + n[0] * extrude_from_m, first[1] + u[1] * run + n[1] * extrude_from_m],
            [first[0] + u[0] * run + n[0] * extrude_to_m, first[1] + u[1] * run + n[1] * extrude_to_m],
        ];
        let mut min_x = f64::INFINITY;
        let mut min_y = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut max_y = f64::NEG_INFINITY;
        for c in corners_2d {
            min_x = min_x.min(c[0]);
            min_y = min_y.min(c[1]);
            max_x = max_x.max(c[0]);
            max_y = max_y.max(c[1]);
        }
        let bbox = check_box_meters([min_x, min_y, z0], [max_x, max_y, z1], "extruded_roof.bbox")?;

        let seg_count = profile.len() - 1;
        let mut sketch_lines = Vec::with_capacity(seg_count);
        for (i, w) in profile.windows(2).enumerate() {
            let sid = self.sketch_line_start_id.checked_add(i as u32).ok_or(WriteError::InvalidElementId(u32::MAX))?;
            check_element_id(sid)?;
            if sid == self.id || sid == self.level_id || sid == self.type_id {
                return Err(WriteError::DuplicateElementId(sid));
            }
            let p0 = [first[0] + u[0] * w[0][0], first[1] + u[1] * w[0][0], w[0][1]];
            let p1 = [first[0] + u[0] * w[1][0], first[1] + u[1] * w[1][0], w[1][1]];
            check_point_meters(p0, "extruded_roof.profile_top_m")?;
            check_point_meters(p1, "extruded_roof.profile_top_m")?;
            let sl_min = [p0[0].min(p1[0]), p0[1].min(p1[1]), p0[2].min(p1[2])];
            let sl_max = [p0[0].max(p1[0]), p0[1].max(p1[1]), p0[2].max(p1[2])];
            let sl_box = FeetBox::from_meters(sl_min, sl_max)?;
            sketch_lines.push(SketchLineSpec {
                id: sid,
                owner_id: self.id,
                level_id: self.level_id,
                bbox: sl_box,
                curve: WallCurve::Line { start_m: p0, end_m: p1 },
            });
        }
        Ok((bbox, sketch_lines))
    }
}

// ---------------------------------------------------------------------------
// 2. Curtain Wall Assembly (`OST_CurtainWallMullions` + `OST_CurtainWallPanels`)
// ---------------------------------------------------------------------------

/// Specification for a clean-room Revit curtain wall assembly (vertical mullions, horizontal
/// transoms, and glazed curtain panels along an axis-aligned line).
#[derive(Debug, Clone, PartialEq)]
pub struct CurtainWallSpec {
    /// Starting `ElementId` for emitted mullions and panels (sequentially allocated).
    pub id_start: u32,
    pub level_id: u32,
    pub level_elevation_m: f64,
    pub start_m: [f64; 2],
    pub end_m: [f64; 2],
    pub height_m: f64,
    pub base_offset_m: f64,
    pub bay_count: usize,
    pub transom_count: usize,
    pub mullion_width_m: f64,
    pub mullion_depth_m: f64,
    pub panel_thickness_m: f64,
    pub mullion_symbol_id: u32,
    pub panel_symbol_id: u32,
    pub mullion_type_name: String,
    pub panel_type_name: String,
}

/// IDs allocated when adding a curtain wall assembly to an [`RvtWriter`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CurtainWallIds {
    pub mullion_ids: Vec<u32>,
    pub panel_ids: Vec<u32>,
    pub next_free_id: u32,
}

impl CurtainWallSpec {
    pub fn total_element_count(&self) -> usize {
        let verticals = self.bay_count + 1;
        let horizontals = self.bay_count * (self.transom_count + 2);
        let panels = self.bay_count * (self.transom_count + 1);
        verticals + horizontals + panels
    }

    pub fn validate(&self) -> Result<(), WriteError> {
        check_element_id(self.id_start)?;
        check_element_id(self.level_id)?;
        check_element_id(self.mullion_symbol_id)?;
        check_element_id(self.panel_symbol_id)?;
        if self.mullion_symbol_id == self.panel_symbol_id
            || self.mullion_symbol_id == self.level_id
            || self.panel_symbol_id == self.level_id
        {
            return Err(WriteError::DuplicateElementId(self.mullion_symbol_id));
        }
        if self.bay_count == 0 || self.bay_count > MAX_CURTAIN_BAYS {
            return Err(WriteError::InvalidField("curtain_wall.bay_count", format!("must be in 1..={MAX_CURTAIN_BAYS}")));
        }
        if self.transom_count > MAX_CURTAIN_TRANSOMS {
            return Err(WriteError::InvalidField("curtain_wall.transom_count", format!("must be <= {MAX_CURTAIN_TRANSOMS}")));
        }
        if !self.level_elevation_m.is_finite()
            || !self.height_m.is_finite()
            || !self.base_offset_m.is_finite()
            || !self.mullion_width_m.is_finite()
            || !self.mullion_depth_m.is_finite()
            || !self.panel_thickness_m.is_finite()
            || !self.start_m[0].is_finite()
            || !self.start_m[1].is_finite()
            || !self.end_m[0].is_finite()
            || !self.end_m[1].is_finite()
        {
            return Err(WriteError::InvalidField("curtain_wall", "all numeric fields must be finite".into()));
        }
        if self.height_m < 0.5 || self.height_m > 200.0 {
            return Err(WriteError::InvalidField("curtain_wall.height_m", "must be in [0.5, 200.0] m".into()));
        }
        if self.mullion_width_m < 0.02 || self.mullion_width_m > 0.5 || self.mullion_depth_m < 0.04 || self.mullion_depth_m > 1.0 {
            return Err(WriteError::InvalidField("curtain_wall.mullion", "mullion width/depth out of range".into()));
        }
        if self.panel_thickness_m < 0.006 || self.panel_thickness_m > 0.25 {
            return Err(WriteError::InvalidField("curtain_wall.panel_thickness_m", "must be in [0.006, 0.25] m".into()));
        }
        let z_base = self.level_elevation_m + self.base_offset_m;
        let z_top = z_base + self.height_m;
        let half_md = 0.5 * self.mullion_depth_m;
        check_point_meters([self.start_m[0] - half_md, self.start_m[1] - half_md, z_base], "curtain_wall.bounds")?;
        check_point_meters([self.start_m[0] + half_md, self.start_m[1] + half_md, z_top], "curtain_wall.bounds")?;
        check_point_meters([self.end_m[0] - half_md, self.end_m[1] - half_md, z_base], "curtain_wall.bounds")?;
        check_point_meters([self.end_m[0] + half_md, self.end_m[1] + half_md, z_top], "curtain_wall.bounds")?;
        let dx = self.end_m[0] - self.start_m[0];
        let dy = self.end_m[1] - self.start_m[1];
        let len = dx.hypot(dy);
        if len < 0.5 {
            return Err(WriteError::InvalidField("curtain_wall.length", "curtain wall must be >= 0.5 m".into()));
        }
        if dx.abs().min(dy.abs()) > 1e-6 {
            return Err(WriteError::InvalidField("curtain_wall.line", "curtain wall must be axis-aligned (X or Y)".into()));
        }
        let bay_w = len / (self.bay_count as f64);
        let clear_w = bay_w - self.mullion_width_m;
        if clear_w < 3.0 * self.mullion_depth_m || clear_w < 3.0 * self.panel_thickness_m {
            return Err(WriteError::InvalidField(
                "curtain_wall.bay_count",
                "clear bay width must be >= 3x mullion depth and >= 3x panel thickness for Revit Path boxes".into(),
            ));
        }
        if self.height_m < 4.0 * self.mullion_depth_m.max(self.mullion_width_m) {
            return Err(WriteError::InvalidField(
                "curtain_wall.height_m",
                "curtain wall height must be >= 4x mullion section for vertical mullion Path boxes".into(),
            ));
        }
        let row_h = self.height_m / ((self.transom_count + 1) as f64);
        if row_h <= self.mullion_width_m + 0.05 {
            return Err(WriteError::InvalidField("curtain_wall.transom_count", "row height too small for transom mullions".into()));
        }
        SymbolNameSpec {
            symbol_id: self.mullion_symbol_id,
            category: CategoryId::CurtainWallMullion,
            name: self.mullion_type_name.clone(),
        }
        .validate()?;
        SymbolNameSpec { symbol_id: self.panel_symbol_id, category: CategoryId::CurtainPanel, name: self.panel_type_name.clone() }
            .validate()?;

        let count = self.total_element_count() as u32;
        let end_id = self.id_start.checked_add(count).ok_or(WriteError::InvalidElementId(u32::MAX))?;
        if end_id == u32::MAX {
            return Err(WriteError::InvalidElementId(u32::MAX));
        }
        for reserved in [self.level_id, self.mullion_symbol_id, self.panel_symbol_id] {
            if reserved >= self.id_start && reserved < end_id {
                return Err(WriteError::DuplicateElementId(reserved));
            }
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// 3. Stairs & Railings (`OST_StairsRuns` / `OST_StairsLandings` / `OST_Stairs` / `OST_Railings`)
// ---------------------------------------------------------------------------

/// A single stair flight/run or landing envelope box.
#[derive(Debug, Clone, PartialEq)]
pub struct StairPartSpec {
    pub id: u32,
    pub min_m: [f64; 3],
    pub max_m: [f64; 3],
}

/// Specification for a clean-room Revit stair assembly (`OST_Stairs` enclosing `OST_StairsRuns`
/// and optional `OST_StairsLandings`).
#[derive(Debug, Clone, PartialEq)]
pub struct StairSpec {
    pub id: u32,
    pub level_id: u32,
    pub runs: Vec<StairPartSpec>,
    pub landings: Vec<StairPartSpec>,
    pub symbol_id: Option<u32>,
    pub type_name: Option<String>,
}

/// Validated bounding boxes for a stair assembly: `(whole_box, run_boxes, landing_boxes)`.
pub type ValidatedStairBoxes = (FeetBox, Vec<(u32, FeetBox)>, Vec<(u32, FeetBox)>);

impl StairSpec {
    pub fn validate_and_boxes(&self) -> Result<ValidatedStairBoxes, WriteError> {
        check_element_id(self.id)?;
        check_element_id(self.level_id)?;
        if self.runs.is_empty() || self.runs.len() > MAX_STAIR_PARTS {
            return Err(WriteError::InvalidField("stair.runs", format!("must have 1..={MAX_STAIR_PARTS} runs")));
        }
        if self.landings.len() > MAX_STAIR_PARTS {
            return Err(WriteError::InvalidField("stair.landings", format!("must have <= {MAX_STAIR_PARTS} landings")));
        }
        let mut seen = BTreeSet::new();
        seen.insert(self.id);
        if !seen.insert(self.level_id) {
            return Err(WriteError::DuplicateElementId(self.level_id));
        }
        if let Some(sid) = self.symbol_id {
            check_element_id(sid)?;
            if !seen.insert(sid) {
                return Err(WriteError::DuplicateElementId(sid));
            }
            if let Some(ref tn) = self.type_name {
                SymbolNameSpec { symbol_id: sid, category: CategoryId::Stair, name: tn.clone() }.validate()?;
            }
        } else if self.type_name.is_some() {
            return Err(WriteError::InvalidField("stair.type_name", "type_name requires symbol_id to be set".into()));
        }
        let mut umin = [f64::INFINITY; 3];
        let mut umax = [f64::NEG_INFINITY; 3];
        let mut run_boxes = Vec::with_capacity(self.runs.len());
        for r in &self.runs {
            check_element_id(r.id)?;
            if !seen.insert(r.id) {
                return Err(WriteError::DuplicateElementId(r.id));
            }
            let b = check_box_meters(r.min_m, r.max_m, "stair.run.bbox")?;
            for k in 0..3 {
                umin[k] = umin[k].min(r.min_m[k]);
                umax[k] = umax[k].max(r.max_m[k]);
            }
            run_boxes.push((r.id, b));
        }
        let mut landing_boxes = Vec::with_capacity(self.landings.len());
        for l in &self.landings {
            check_element_id(l.id)?;
            if !seen.insert(l.id) {
                return Err(WriteError::DuplicateElementId(l.id));
            }
            let b = check_box_meters(l.min_m, l.max_m, "stair.landing.bbox")?;
            for k in 0..3 {
                umin[k] = umin[k].min(l.min_m[k]);
                umax[k] = umax[k].max(l.max_m[k]);
            }
            landing_boxes.push((l.id, b));
        }
        let whole_box = check_box_meters(umin, umax, "stair.bbox")?;
        Ok((whole_box, run_boxes, landing_boxes))
    }
}

/// Specification for a clean-room Revit axis-aligned railing segment (`OST_Railings`, `-2_000_126`).
#[derive(Debug, Clone, PartialEq)]
pub struct RailingSpec {
    pub id: u32,
    pub level_id: u32,
    pub start_m: [f64; 3],
    pub end_m: [f64; 3],
    pub height_m: f64,
    pub thickness_m: f64,
    pub symbol_id: Option<u32>,
    pub type_name: Option<String>,
}

impl RailingSpec {
    pub fn validate_and_box(&self) -> Result<FeetBox, WriteError> {
        check_element_id(self.id)?;
        check_element_id(self.level_id)?;
        if self.id == self.level_id {
            return Err(WriteError::DuplicateElementId(self.id));
        }
        if let Some(sid) = self.symbol_id {
            check_element_id(sid)?;
            if sid == self.id || sid == self.level_id {
                return Err(WriteError::DuplicateElementId(sid));
            }
            if let Some(ref tn) = self.type_name {
                SymbolNameSpec { symbol_id: sid, category: CategoryId::Railing, name: tn.clone() }.validate()?;
            }
        } else if self.type_name.is_some() {
            return Err(WriteError::InvalidField("railing.type_name", "type_name requires symbol_id to be set".into()));
        }
        check_point_meters(self.start_m, "railing.start_m")?;
        check_point_meters(self.end_m, "railing.end_m")?;
        if !self.height_m.is_finite() || self.height_m < 0.3 || self.height_m > 3.0 {
            return Err(WriteError::InvalidField("railing.height_m", "must be in [0.3, 3.0] m".into()));
        }
        if !self.thickness_m.is_finite() || self.thickness_m < 0.02 || self.thickness_m > 0.30 {
            return Err(WriteError::InvalidField("railing.thickness_m", "must be in [0.02, 0.30] m".into()));
        }
        let dx = (self.end_m[0] - self.start_m[0]).abs();
        let dy = (self.end_m[1] - self.start_m[1]).abs();
        let len = dx.hypot(dy);
        if dx.min(dy) > 1e-6 {
            return Err(WriteError::InvalidField("railing.line", "railing segment must be axis-aligned (X or Y)".into()));
        }
        if len < 3.0 * self.thickness_m {
            return Err(WriteError::InvalidField("railing.length", "railing length must be >= 3x thickness".into()));
        }
        let half_t = 0.5 * self.thickness_m;
        let (x0, x1, y0, y1) = if dx >= dy {
            (self.start_m[0].min(self.end_m[0]), self.start_m[0].max(self.end_m[0]), self.start_m[1] - half_t, self.start_m[1] + half_t)
        } else {
            (self.start_m[0] - half_t, self.start_m[0] + half_t, self.start_m[1].min(self.end_m[1]), self.start_m[1].max(self.end_m[1]))
        };
        let z0 = self.start_m[2].min(self.end_m[2]);
        let z1 = self.start_m[2].max(self.end_m[2]) + self.height_m;
        check_box_meters([x0, y0, z0], [x1, y1, z1], "railing.bbox")
    }
}

// ---------------------------------------------------------------------------
// 4. MEP Fittings & Equipment with Multi-Port Connectors
// ---------------------------------------------------------------------------

/// Built-in Revit MEP fitting / equipment / fixture category.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MepFittingKind {
    PipeFitting,
    DuctFitting,
    CableTrayFitting,
    AirTerminal,
    Sprinkler,
    MechanicalEquipment,
    ElectricalEquipment,
    PlumbingFixture,
}

impl MepFittingKind {
    pub const fn category(self) -> CategoryId {
        match self {
            Self::PipeFitting => CategoryId::PipeFitting,
            Self::DuctFitting => CategoryId::DuctFitting,
            Self::CableTrayFitting => CategoryId::CableTrayFitting,
            Self::AirTerminal => CategoryId::AirTerminal,
            Self::Sprinkler => CategoryId::Sprinkler,
            Self::MechanicalEquipment => CategoryId::MechanicalEquipment,
            Self::ElectricalEquipment => CategoryId::ElectricalEquipment,
            Self::PlumbingFixture => CategoryId::PlumbingFixture,
        }
    }
}

/// Specification for a clean-room MEP fitting, terminal, fixture, or equipment item with
/// optional multi-port `CellList` Connector origin records (`0..N`).
#[derive(Debug, Clone, PartialEq)]
pub struct MepFittingSpec {
    pub id: u32,
    pub kind: MepFittingKind,
    pub level_id: u32,
    pub min_m: [f64; 3],
    pub max_m: [f64; 3],
    /// Connector port origins in meters (e.g., 2 ports for an elbow, 3 for a tee, 1+ for equipment).
    pub connectors_m: Vec<[f64; 3]>,
    pub symbol_id: Option<u32>,
    pub type_name: Option<String>,
}

impl MepFittingSpec {
    pub fn validate_and_box(&self) -> Result<FeetBox, WriteError> {
        check_element_id(self.id)?;
        check_element_id(self.level_id)?;
        if self.id == self.level_id {
            return Err(WriteError::DuplicateElementId(self.id));
        }
        if self.connectors_m.len() > MAX_CONNECTORS {
            return Err(WriteError::InvalidField("mep_fitting.connectors_m", format!("must have <= {MAX_CONNECTORS} connectors")));
        }
        for &c in &self.connectors_m {
            check_point_meters(c, "mep_fitting.connectors_m")?;
        }
        if let Some(sid) = self.symbol_id {
            check_element_id(sid)?;
            if sid == self.id || sid == self.level_id {
                return Err(WriteError::DuplicateElementId(sid));
            }
            if let Some(ref tn) = self.type_name {
                SymbolNameSpec { symbol_id: sid, category: self.kind.category(), name: tn.clone() }.validate()?;
            }
        } else if self.type_name.is_some() {
            return Err(WriteError::InvalidField("mep_fitting.type_name", "type_name requires symbol_id to be set".into()));
        }
        check_box_meters(self.min_m, self.max_m, "mep_fitting.bbox")
    }
}

/// Encode an MEP fitting/equipment `CellList` data block containing Connector `0..N` origin records.
pub(crate) fn encode_mep_fitting_data(spec: &MepFittingSpec, wide: bool) -> Vec<u8> {
    if spec.connectors_m.is_empty() {
        return Vec::new();
    }
    let mut out = encode_element_data_header(spec.id, wide);
    for (idx, pt) in spec.connectors_m.iter().enumerate() {
        out.extend_from_slice(&1u32.to_le_bytes());
        for &c in pt {
            out.extend_from_slice(&(c / METERS_PER_FOOT).to_le_bytes());
        }
        out.extend_from_slice(&0.0f64.to_le_bytes());
        out.extend_from_slice(&3u32.to_le_bytes());
        out.extend_from_slice(&(idx as u32).to_le_bytes());
        out.extend_from_slice(&[0xff; 4]);
    }
    out
}

// ---------------------------------------------------------------------------
// RvtWriter Phase 6 Builder Methods
// ---------------------------------------------------------------------------

impl RvtWriter {
    /// Validate a shared unplaced family symbol without mutating `self`, returning the
    /// optional element/symbol-name entries to commit once all builder checks pass.
    fn plan_shared_symbol(
        &self,
        field: &'static str,
        sid: u32,
        category: CategoryId,
        type_name: Option<&str>,
        stub_max_m: [f64; 3],
    ) -> Result<(Option<ElementSpec>, Option<SymbolNameSpec>), WriteError> {
        let pending_el = if let Some(existing) = self.elements.iter().find(|e| e.id == sid) {
            if existing.placed || existing.category != category {
                return Err(WriteError::InvalidField(field, format!("id {sid} already exists with incompatible placement or category")));
            }
            None
        } else {
            Some(ElementSpec { id: sid, category, placed: false, bbox: FeetBox::from_meters([0.0, 0.0, 0.0], stub_max_m)?, refs: vec![] })
        };
        let pending_name = if let Some(tn) = type_name {
            if let Some(existing) = self.symbol_names.iter().find(|s| s.symbol_id == sid) {
                if existing.category != category || existing.name != tn {
                    return Err(WriteError::InvalidField(
                        field,
                        format!("symbol {sid} already registered as '{}' ({:?})", existing.name, existing.category),
                    ));
                }
                None
            } else {
                Some(SymbolNameSpec { symbol_id: sid, category, name: tn.to_owned() })
            }
        } else {
            None
        };
        Ok((pending_el, pending_name))
    }

    fn commit_shared_symbol(&mut self, plan: (Option<ElementSpec>, Option<SymbolNameSpec>)) {
        if let Some(el) = plan.0 {
            self.add_element(el);
        }
        if let Some(sn) = plan.1 {
            self.symbol_names.push(sn);
        }
    }

    /// Add a sloped/extruded roof (`OST_Roofs`, class `Roof`) with its open-chain 3D profile sketch lines.
    pub fn add_extruded_roof(&mut self, spec: ExtrudedRoofSpec) -> Result<&mut Self, WriteError> {
        let (bbox, sketch_lines) = spec.validate_and_build()?;
        self.add_element(ElementSpec {
            id: spec.id,
            category: CategoryId::Roof,
            placed: true,
            bbox,
            refs: vec![u64::from(spec.level_id), u64::from(spec.type_id)],
        });
        self.class_tag_overrides.push((spec.id, ROOF_CLASS_TAG));
        self.required_level_refs.push((spec.id, spec.level_id));
        self.required_type_refs.push((spec.id, spec.type_id));
        self.sketch_lines.extend(sketch_lines);
        Ok(self)
    }

    /// Add a complete axis-aligned curtain wall assembly (vertical mullions, horizontal transoms,
    /// and glazed panels) with shared family symbols. Atomic: on any error `self` is unchanged.
    pub fn add_curtain_wall(&mut self, spec: CurtainWallSpec) -> Result<CurtainWallIds, WriteError> {
        spec.validate()?;
        let dx = spec.end_m[0] - spec.start_m[0];
        let dy = spec.end_m[1] - spec.start_m[1];
        let along_x = dx.abs() >= dy.abs();
        let len = dx.hypot(dy);
        let dir = if along_x { dx.signum() } else { dy.signum() };
        let z_base = spec.level_elevation_m + spec.base_offset_m;
        let z_top = z_base + spec.height_m;
        let half_md = 0.5 * spec.mullion_depth_m;
        let half_mw = 0.5 * spec.mullion_width_m;
        let half_pt = 0.5 * spec.panel_thickness_m;

        // Pre-validate both shared symbols before mutating `self`.
        let mullion_sym = self.plan_shared_symbol(
            "curtain_wall.symbol_id",
            spec.mullion_symbol_id,
            CategoryId::CurtainWallMullion,
            Some(&spec.mullion_type_name),
            [0.1, 0.1, 0.1],
        )?;
        let panel_sym = self.plan_shared_symbol(
            "curtain_wall.symbol_id",
            spec.panel_symbol_id,
            CategoryId::CurtainPanel,
            Some(&spec.panel_type_name),
            [0.1, 0.1, 0.1],
        )?;

        let make_box = |a0: f64, a1: f64, half_across: f64, z0: f64, z1: f64| -> Result<FeetBox, WriteError> {
            let (p0, p1) = if along_x {
                let x0 = (spec.start_m[0] + dir * a0).min(spec.start_m[0] + dir * a1);
                let x1 = (spec.start_m[0] + dir * a0).max(spec.start_m[0] + dir * a1);
                ([x0, spec.start_m[1] - half_across, z0], [x1, spec.start_m[1] + half_across, z1])
            } else {
                let y0 = (spec.start_m[1] + dir * a0).min(spec.start_m[1] + dir * a1);
                let y1 = (spec.start_m[1] + dir * a0).max(spec.start_m[1] + dir * a1);
                ([spec.start_m[0] - half_across, y0, z0], [spec.start_m[0] + half_across, y1, z1])
            };
            check_box_meters(p0, p1, "curtain_wall.part")
        };

        let mut next_id = spec.id_start;
        let mut mullion_ids = Vec::new();
        let mut panel_ids = Vec::new();
        let mut pending_elements = Vec::new();
        let bay_w = len / (spec.bay_count as f64);
        let rows = spec.transom_count + 1;
        let row_h = spec.height_m / (rows as f64);

        // 1. Vertical mullions (bay_count + 1)
        for i in 0..=spec.bay_count {
            let center = (i as f64) * bay_w;
            let a0 = (center - half_mw).max(0.0);
            let a1 = (center + half_mw).min(len);
            let bbox = make_box(a0, a1, half_md, z_base, z_top)?;
            let id = next_id;
            next_id += 1;
            pending_elements.push(ElementSpec {
                id,
                category: CategoryId::CurtainWallMullion,
                placed: true,
                bbox,
                refs: vec![u64::from(spec.level_id), u64::from(spec.mullion_symbol_id)],
            });
            mullion_ids.push(id);
        }

        // 2. Horizontal transoms (sill, interior transoms, head) per bay
        for b in 0..spec.bay_count {
            let a0 = (b as f64) * bay_w + half_mw;
            let a1 = ((b + 1) as f64) * bay_w - half_mw;
            for t in 0..=rows {
                let zc = z_base + (t as f64) * row_h;
                let z0 = (zc - half_mw).max(z_base);
                let z1 = (zc + half_mw).min(z_top);
                let bbox = make_box(a0, a1, half_md, z0, z1)?;
                let id = next_id;
                next_id += 1;
                pending_elements.push(ElementSpec {
                    id,
                    category: CategoryId::CurtainWallMullion,
                    placed: true,
                    bbox,
                    refs: vec![u64::from(spec.level_id), u64::from(spec.mullion_symbol_id)],
                });
                mullion_ids.push(id);
            }
        }

        // 3. Glazed curtain panels per bay & row
        for b in 0..spec.bay_count {
            let a0 = (b as f64) * bay_w + half_mw;
            let a1 = ((b + 1) as f64) * bay_w - half_mw;
            for r in 0..rows {
                let z0 = z_base + (r as f64) * row_h + half_mw;
                let z1 = z_base + ((r + 1) as f64) * row_h - half_mw;
                let bbox = make_box(a0, a1, half_pt, z0, z1)?;
                let id = next_id;
                next_id += 1;
                pending_elements.push(ElementSpec {
                    id,
                    category: CategoryId::CurtainPanel,
                    placed: true,
                    bbox,
                    refs: vec![u64::from(spec.level_id), u64::from(spec.panel_symbol_id)],
                });
                panel_ids.push(id);
            }
        }

        // All checks & boxes succeeded — commit atomically.
        self.commit_shared_symbol(mullion_sym);
        self.commit_shared_symbol(panel_sym);
        for el in pending_elements {
            let id = el.id;
            self.add_element(el);
            self.required_level_refs.push((id, spec.level_id));
        }

        Ok(CurtainWallIds { mullion_ids, panel_ids, next_free_id: next_id })
    }

    /// Add a stair assembly (`OST_Stairs` plus `OST_StairsRuns` and optional `OST_StairsLandings`).
    pub fn add_stair(&mut self, spec: StairSpec) -> Result<&mut Self, WriteError> {
        let (whole_box, run_boxes, landing_boxes) = spec.validate_and_boxes()?;
        let mut refs = vec![u64::from(spec.level_id)];
        let sym_plan = if let Some(sid) = spec.symbol_id {
            let plan = self.plan_shared_symbol("stair.symbol_id", sid, CategoryId::Stair, spec.type_name.as_deref(), [1.0, 1.0, 1.0])?;
            refs.push(u64::from(sid));
            Some(plan)
        } else {
            None
        };
        if let Some(plan) = sym_plan {
            self.commit_shared_symbol(plan);
        }
        for (rid, rbox) in run_boxes {
            self.add_element(ElementSpec {
                id: rid,
                category: CategoryId::StairRun,
                placed: true,
                bbox: rbox,
                refs: vec![u64::from(spec.level_id), u64::from(spec.id)],
            });
            self.required_level_refs.push((rid, spec.level_id));
        }
        for (lid, lbox) in landing_boxes {
            self.add_element(ElementSpec {
                id: lid,
                category: CategoryId::StairLanding,
                placed: true,
                bbox: lbox,
                refs: vec![u64::from(spec.level_id), u64::from(spec.id)],
            });
            self.required_level_refs.push((lid, spec.level_id));
        }
        self.add_element(ElementSpec { id: spec.id, category: CategoryId::Stair, placed: true, bbox: whole_box, refs });
        self.required_level_refs.push((spec.id, spec.level_id));
        Ok(self)
    }

    /// Add an axis-aligned railing segment (`OST_Railings`).
    pub fn add_railing(&mut self, spec: RailingSpec) -> Result<&mut Self, WriteError> {
        let bbox = spec.validate_and_box()?;
        let mut refs = vec![u64::from(spec.level_id)];
        let sym_plan = if let Some(sid) = spec.symbol_id {
            let plan =
                self.plan_shared_symbol("railing.symbol_id", sid, CategoryId::Railing, spec.type_name.as_deref(), [0.1, 0.1, 1.0])?;
            refs.push(u64::from(sid));
            Some(plan)
        } else {
            None
        };
        if let Some(plan) = sym_plan {
            self.commit_shared_symbol(plan);
        }
        self.add_element(ElementSpec { id: spec.id, category: CategoryId::Railing, placed: true, bbox, refs });
        self.required_level_refs.push((spec.id, spec.level_id));
        Ok(self)
    }

    /// Add an MEP fitting, terminal, fixture, or equipment item with optional multi-port connectors.
    pub fn add_mep_fitting(&mut self, spec: MepFittingSpec) -> Result<&mut Self, WriteError> {
        let bbox = spec.validate_and_box()?;
        let cat = spec.kind.category();
        let mut refs = vec![u64::from(spec.level_id)];
        let sym_plan = if let Some(sid) = spec.symbol_id {
            let plan = self.plan_shared_symbol("mep_fitting.symbol_id", sid, cat, spec.type_name.as_deref(), [0.2, 0.2, 0.2])?;
            refs.push(u64::from(sid));
            Some(plan)
        } else {
            None
        };
        if let Some(plan) = sym_plan {
            self.commit_shared_symbol(plan);
        }
        self.add_element(ElementSpec { id: spec.id, category: cat, placed: true, bbox, refs });
        self.required_level_refs.push((spec.id, spec.level_id));
        self.mep_fittings.push(spec);
        Ok(self)
    }
}
