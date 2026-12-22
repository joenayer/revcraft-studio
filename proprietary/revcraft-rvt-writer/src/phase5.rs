//! Phase 5 clean-room `.rvt` native MEP element streams (`OST_DuctCurves`, `OST_CableTray`,
//! `OST_PipeCurves`) and direct `bimcraft_core::model::Model -> RvtWriter` end-to-end export bridge.
//!
//! All binary record layouts are synthesized purely in Rust from public specifications and
//! round-trip cleanly through `bimcraft-rvt::import` across Revit 2023 (32-bit) and 2024–2026+ (64-bit).

use std::collections::BTreeMap;

use bimcraft_core::geom::P2;
use bimcraft_core::ids::Guid;
use bimcraft_core::model::{Element, Function, Justify, Layer, Model, Opening, Run};

use crate::phase3::{
    CompoundLayerSpec, LayerFunction, ProjectAtomSpec, WallCurve, WallOrientationSpec, check_coord_meters, encode_element_data_header,
    encode_wall_curve,
};
use crate::phase4::{BeamSpec, ColumnSpec, FoundationSpec, HostedOpeningSpec, OpeningKind, SketchedSlabSpec, SlabKind, check_box_meters};
use crate::{CategoryId, ElementSpec, FeetBox, LevelSpec, METERS_PER_FOOT, MaterialSpec, RvtWriter, WriteError};

fn check_element_id(id: u32) -> Result<(), WriteError> {
    if id == 0 || id == u32::MAX {
        return Err(WriteError::InvalidElementId(id));
    }
    Ok(())
}

const MM_PER_METER: f64 = 1_000.0;
const MIN_RUN_LENGTH_M: f64 = 1e-3;
const MIN_SECTION_FEET: f64 = 1e-3;
const MAX_DUCT_SECTION_FEET: f64 = 30.0;
const MAX_PIPE_DIAMETER_FEET: f64 = 20.0;

// ---------------------------------------------------------------------------
// Native MEP Duct / Cable Tray Spec (`OST_DuctCurves` / `OST_CableTray`)
// ---------------------------------------------------------------------------

/// Specification for a straight HVAC duct (`OST_DuctCurves`) or cable tray (`OST_CableTray`).
///
/// Encoded with a `CellList` element-data block containing:
/// - 48 bytes of header padding
/// - `width_ft: f64` at byte offset `48`
/// - `height_ft: f64` at byte offset `56` (equal to `width_ft` for round ducts)
/// - `BoundedLine` location curve along the centerline from `start_m` to `end_m`
#[derive(Debug, Clone, PartialEq)]
pub struct DuctSpec {
    pub id: u32,
    pub level_id: u32,
    /// `true` emits `OST_CableTray` (`-2_008_130`); `false` emits `OST_DuctCurves` (`-2_008_000`).
    pub cable_tray: bool,
    /// `true` for a round duct (requires `width_m == height_m` and `cable_tray == false`).
    pub round: bool,
    /// Start centerline coordinate `[x, y, z]` in meters.
    pub start_m: [f64; 3],
    /// End centerline coordinate `[x, y, z]` in meters.
    pub end_m: [f64; 3],
    /// Section width (or diameter if `round == true`) in meters.
    pub width_m: f64,
    /// Section height (equal to `width_m` if `round == true`) in meters.
    pub height_m: f64,
}

impl DuctSpec {
    /// Validates the duct/cable-tray spec and computes its 3D bounding box.
    pub fn validate_and_box(&self) -> Result<FeetBox, WriteError> {
        check_element_id(self.id)?;
        check_element_id(self.level_id)?;
        if self.id == self.level_id {
            return Err(WriteError::DuplicateElementId(self.id));
        }
        if self.cable_tray && self.round {
            return Err(WriteError::InvalidField("duct.round", "cable trays cannot be marked round".into()));
        }
        for c in self.start_m.into_iter().chain(self.end_m) {
            check_coord_meters(c, "duct.endpoint")?;
        }
        let dx = self.end_m[0] - self.start_m[0];
        let dy = self.end_m[1] - self.start_m[1];
        let dz = self.end_m[2] - self.start_m[2];
        let len_m = (dx * dx + dy * dy + dz * dz).sqrt();
        if !len_m.is_finite() || len_m < MIN_RUN_LENGTH_M {
            return Err(WriteError::InvalidField("duct.length_m", "duct/cable tray length must be finite and >= 0.001 m".into()));
        }
        if !self.width_m.is_finite() || !self.height_m.is_finite() {
            return Err(WriteError::InvalidField("duct.section", "width_m and height_m must be finite".into()));
        }
        let w_ft = self.width_m / METERS_PER_FOOT;
        let h_ft = self.height_m / METERS_PER_FOOT;
        if w_ft <= MIN_SECTION_FEET || w_ft > MAX_DUCT_SECTION_FEET || h_ft <= MIN_SECTION_FEET || h_ft > MAX_DUCT_SECTION_FEET {
            return Err(WriteError::InvalidField("duct.section", "width and height must be in (0.001 ft, 30.0 ft]".into()));
        }
        if self.round && (self.width_m - self.height_m).abs() >= 1e-9 {
            return Err(WriteError::InvalidField("duct.round", "round duct requires width_m == height_m".into()));
        }
        if !self.round && !self.cable_tray && (self.width_m - self.height_m).abs() < 1e-9 {
            return Err(WriteError::InvalidField(
                "duct.round",
                "square duct with width_m == height_m is interpreted as round by Revit; set round=true or use distinct dimensions".into(),
            ));
        }
        let half_w = 0.5 * self.width_m;
        let half_h = 0.5 * self.height_m;
        check_box_meters(
            [
                self.start_m[0].min(self.end_m[0]) - half_w,
                self.start_m[1].min(self.end_m[1]) - half_w,
                self.start_m[2].min(self.end_m[2]) - half_h,
            ],
            [
                self.start_m[0].max(self.end_m[0]) + half_w,
                self.start_m[1].max(self.end_m[1]) + half_w,
                self.start_m[2].max(self.end_m[2]) + half_h,
            ],
            "duct.bbox",
        )
    }
}

/// Encodes a `DuctSpec` `CellList` data block readable by `bimcraft-rvt::ducts`.
pub(crate) fn encode_duct_data(spec: &DuctSpec, wide: bool) -> Vec<u8> {
    let mut out = encode_element_data_header(spec.id, wide);
    out.extend_from_slice(&[0u8; 48]);
    let w_ft = spec.width_m / METERS_PER_FOOT;
    let h_ft = spec.height_m / METERS_PER_FOOT;
    out.extend_from_slice(&w_ft.to_le_bytes());
    out.extend_from_slice(&h_ft.to_le_bytes());
    out.extend_from_slice(&encode_wall_curve(&WallCurve::Line { start_m: spec.start_m, end_m: spec.end_m }));
    out
}

// ---------------------------------------------------------------------------
// Native MEP Pipe Spec (`OST_PipeCurves`)
// ---------------------------------------------------------------------------

/// Specification for a straight round pipe (`OST_PipeCurves`).
///
/// Encoded with:
/// - Exact cylinder 3D bounding box so outside diameter `d` is recovered cleanly along all non-collinear axes
/// - `CellList` element-data block containing two connector records (connector `0` at `start_m`, connector `1` at `end_m`)
#[derive(Debug, Clone, PartialEq)]
pub struct PipeSpec {
    pub id: u32,
    pub level_id: u32,
    /// Connector 0 centerline origin `[x, y, z]` in meters.
    pub start_m: [f64; 3],
    /// Connector 1 centerline origin `[x, y, z]` in meters.
    pub end_m: [f64; 3],
    /// Outside pipe diameter in meters (`diameter_ft` in `(0.001 ft, 20.0 ft)`).
    pub diameter_m: f64,
}

impl PipeSpec {
    /// Validates the pipe spec and computes its exact cylinder bounding box.
    pub fn validate_and_box(&self) -> Result<FeetBox, WriteError> {
        check_element_id(self.id)?;
        check_element_id(self.level_id)?;
        if self.id == self.level_id {
            return Err(WriteError::DuplicateElementId(self.id));
        }
        for c in self.start_m.into_iter().chain(self.end_m) {
            check_coord_meters(c, "pipe.endpoint")?;
        }
        let dx = self.end_m[0] - self.start_m[0];
        let dy = self.end_m[1] - self.start_m[1];
        let dz = self.end_m[2] - self.start_m[2];
        let len_m = (dx * dx + dy * dy + dz * dz).sqrt();
        if !len_m.is_finite() || len_m < MIN_RUN_LENGTH_M {
            return Err(WriteError::InvalidField("pipe.length_m", "pipe length must be finite and >= 0.001 m".into()));
        }
        if !self.diameter_m.is_finite() {
            return Err(WriteError::InvalidField("pipe.diameter_m", "diameter_m must be finite".into()));
        }
        let d_ft = self.diameter_m / METERS_PER_FOOT;
        if d_ft <= MIN_SECTION_FEET || d_ft >= MAX_PIPE_DIAMETER_FEET {
            return Err(WriteError::InvalidField("pipe.diameter_m", "pipe diameter must be in (0.001 ft, 20.0 ft)".into()));
        }
        let u = [dx / len_m, dy / len_m, dz / len_m];
        let mut min_m = [0.0; 3];
        let mut max_m = [0.0; 3];
        for k in 0..3 {
            let pad = 0.5 * self.diameter_m * (1.0 - u[k] * u[k]).max(0.0).sqrt();
            min_m[k] = self.start_m[k].min(self.end_m[k]) - pad;
            max_m[k] = self.start_m[k].max(self.end_m[k]) + pad;
        }
        check_box_meters(min_m, max_m, "pipe.bbox")
    }
}

/// Encodes a `PipeSpec` `CellList` data block (connectors 0 and 1) readable by `bimcraft-rvt::pipes`.
pub(crate) fn encode_pipe_data(spec: &PipeSpec, wide: bool) -> Vec<u8> {
    let mut out = encode_element_data_header(spec.id, wide);
    for (idx, pt_m) in [(0u32, spec.start_m), (1u32, spec.end_m)] {
        out.extend_from_slice(&1u32.to_le_bytes());
        for c in pt_m {
            out.extend_from_slice(&(c / METERS_PER_FOOT).to_le_bytes());
        }
        out.extend_from_slice(&0.0f64.to_le_bytes());
        out.extend_from_slice(&3u32.to_le_bytes());
        out.extend_from_slice(&idx.to_le_bytes());
        out.extend_from_slice(&[0xff; 4]);
    }
    out
}

// ---------------------------------------------------------------------------
// Direct `bimcraft_core::model::Model -> RvtWriter` Export Bridge
// ---------------------------------------------------------------------------

/// Configuration options for exporting a [`bimcraft_core::model::Model`] to a native `.rvt` file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelExportOptions {
    /// Target Revit release year (e.g., `2023`, `2024`, `2025`, `2026`).
    pub release_year: u32,
    /// Revit locale token (e.g., `"ENU"`).
    pub locale: String,
    /// When `true`, shards elements across discipline partitions:
    /// - `/Partitions/21`: Architectural (levels, types, materials, walls, doors, windows, floors, ceilings, roofs, rooms, arch columns)
    /// - `/Partitions/22`: Structural (structural columns, beams, footings)
    /// - `/Partitions/23`: MEP (ducts, cable trays, pipes)
    pub shard_by_discipline: bool,
    /// Emit `/ProjectInformation` ZIP containing Atom project metadata.
    pub include_project_atom: bool,
    /// Optional RFC-3339 timestamp for `/ProjectInformation` Atom `<updated>` (defaults to `"2026-12-22T00:00:00Z"`).
    pub updated: Option<String>,
    /// Emit `/RevitPreview4.0` synthetic PNG thumbnail.
    pub include_preview_png: bool,
}

impl Default for ModelExportOptions {
    fn default() -> Self {
        Self {
            release_year: 2026,
            locale: "ENU".to_string(),
            shard_by_discipline: true,
            include_project_atom: true,
            updated: None,
            include_preview_png: true,
        }
    }
}

/// Summary report returned by [`export_model_to_rvt`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ModelExportReport {
    pub levels: usize,
    pub materials: usize,
    pub wall_types: usize,
    pub floor_types: usize,
    pub ceiling_types: usize,
    pub roof_types: usize,
    pub walls: usize,
    pub doors: usize,
    pub windows: usize,
    pub floors: usize,
    pub ceilings: usize,
    pub roofs: usize,
    pub rooms: usize,
    pub columns: usize,
    pub structural_columns: usize,
    pub beams: usize,
    pub footings: usize,
    pub ducts: usize,
    pub cable_trays: usize,
    pub pipes: usize,
    pub stairs: usize,
    pub railings: usize,
    /// Human-readable descriptions of any model elements that were skipped (unsupported category or degenerate geometry).
    pub skipped: Vec<String>,
    /// Non-fatal export diagnostics (for example, square rectangular ducts coerced to round for Revit compatibility).
    pub warnings: Vec<String>,
}

struct IdAlloc {
    next: u32,
}

impl IdAlloc {
    fn new(start: u32) -> Self {
        Self { next: start.max(1) }
    }

    fn alloc(&mut self) -> Result<u32, WriteError> {
        let id = self.next;
        check_element_id(id)?;
        self.next = id.checked_add(1).ok_or(WriteError::InvalidElementId(u32::MAX))?;
        Ok(id)
    }

    fn alloc_range(&mut self, count: u32) -> Result<u32, WriteError> {
        if count == 0 {
            return Err(WriteError::InvalidField("id_alloc.count", "range count must be >= 1".into()));
        }
        let start = self.next;
        let end = start.checked_add(count).ok_or(WriteError::InvalidElementId(u32::MAX))?;
        if end == u32::MAX {
            return Err(WriteError::InvalidElementId(u32::MAX));
        }
        check_element_id(start)?;
        self.next = end;
        Ok(start)
    }
}

fn sanitize_label(s: &str, fallback: &str) -> String {
    let cleaned: String = s
        .chars()
        .filter(|&c| !c.is_control() && !('\u{e000}'..='\u{f8ff}').contains(&c) && !('\u{fff0}'..='\u{ffff}').contains(&c))
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return fallback.to_string();
    }
    // Enforce the 128 UTF-16 code-unit ceiling shared with SymbolNameSpec::validate().
    let mut out = String::new();
    let mut utf16_len = 0usize;
    for ch in trimmed.chars() {
        let cu = ch.len_utf16();
        if utf16_len + cu > 128 {
            break;
        }
        out.push(ch);
        utf16_len += cu;
    }
    let out_trimmed = out.trim();
    if out_trimmed.is_empty() { fallback.to_string() } else { out_trimmed.to_string() }
}

fn map_layer_function(f: Function) -> LayerFunction {
    match f {
        Function::Structure => LayerFunction::Structure,
        Function::Substrate => LayerFunction::Substrate,
        Function::Thermal => LayerFunction::Thermal,
        Function::Membrane => LayerFunction::Membrane,
        Function::Finish => LayerFunction::Finish1,
    }
}

fn map_compound_layers(layers: &[Layer], fallback_thickness_mm: f64, mat_ids: &BTreeMap<String, u32>) -> Vec<CompoundLayerSpec> {
    let mut out = Vec::new();
    for l in layers {
        let func = map_layer_function(l.function);
        let width_m = (l.thickness / MM_PER_METER).max(0.0);
        if width_m == 0.0 && !matches!(func, LayerFunction::Membrane | LayerFunction::StructuralDeck) {
            continue;
        }
        let material_id = if l.material.is_empty() { None } else { mat_ids.get(&l.material).copied() };
        out.push(CompoundLayerSpec { width_m, material_id, function: func });
    }
    if out.is_empty() {
        let t_m =
            if fallback_thickness_mm.is_finite() && fallback_thickness_mm > 0.0 { fallback_thickness_mm / MM_PER_METER } else { 0.20 };
        out.push(CompoundLayerSpec { width_m: t_m, material_id: None, function: LayerFunction::Structure });
    }
    out
}

fn p2_to_m(p: P2) -> [f64; 2] {
    [p.0 / MM_PER_METER, p.1 / MM_PER_METER]
}

fn justify_center_z(level_elev_m: f64, offset_mm: f64, depth_m: f64, justify: Justify) -> f64 {
    let base = level_elev_m + offset_mm / MM_PER_METER;
    match justify {
        Justify::Centre => base,
        Justify::Top => base - 0.5 * depth_m,
        Justify::Bottom => base + 0.5 * depth_m,
    }
}

fn justify_top_z(level_elev_m: f64, offset_mm: f64, depth_m: f64, justify: Justify) -> f64 {
    let base = level_elev_m + offset_mm / MM_PER_METER;
    match justify {
        Justify::Top => base,
        Justify::Centre => base + 0.5 * depth_m,
        Justify::Bottom => base + depth_m,
    }
}

/// Computes `WallCurve::Arc` parameters from chord endpoints (meters) and BIMCraft's `arc` sweep angle (degrees).
///
/// Positive `arc` sweeps counter-clockwise from `start` to `end` (bulging to the right of the chord).
fn arc_wall_curve(start_m: [f64; 2], end_m: [f64; 2], z_m: f64, arc_deg: f64) -> Option<WallCurve> {
    if !arc_deg.is_finite() || arc_deg.abs() < 1e-6 || arc_deg.abs() >= 359.0 {
        return None;
    }
    let dx = end_m[0] - start_m[0];
    let dy = end_m[1] - start_m[1];
    let chord = (dx * dx + dy * dy).sqrt();
    if chord < MIN_RUN_LENGTH_M {
        return None;
    }
    let sweep = arc_deg.to_radians();
    let half = 0.5 * sweep.abs();
    let radius = chord / (2.0 * half.sin());
    if !radius.is_finite() || radius < MIN_RUN_LENGTH_M {
        return None;
    }
    let mid = [0.5 * (start_m[0] + end_m[0]), 0.5 * (start_m[1] + end_m[1])];
    let h = radius * half.cos();
    // Left normal to start->end is (-dy/chord, dx/chord); for CCW sweep (+), center lies to the left when sweep < pi.
    let sign = if sweep > 0.0 { 1.0 } else { -1.0 };
    let cx = mid[0] + sign * (-dy / chord) * h;
    let cy = mid[1] + sign * (dx / chord) * h;
    let a0 = (start_m[1] - cy).atan2(start_m[0] - cx);
    let ccw = sweep > 0.0;
    let (start_angle_rad, end_angle_rad) = if ccw {
        (a0, a0 + sweep)
    } else {
        // For clockwise arcs, y_axis is [0, -1, 0], so angle is negated around X.
        let a0_cw = (-(start_m[1] - cy)).atan2(start_m[0] - cx);
        (a0_cw, a0_cw + sweep.abs())
    };
    Some(WallCurve::Arc { centre_m: [cx, cy, z_m], radius_m: radius, start_angle_rad, end_angle_rad, ccw })
}

struct ExportedWallMeta {
    rvt_id: u32,
    start_m: [f64; 2],
    end_m: [f64; 2],
    base_z_m: f64,
    thickness_m: f64,
    is_curved: bool,
}

/// Exports a [`bimcraft_core::model::Model`] directly into clean-room `.rvt` bytes plus a [`ModelExportReport`].
///
/// Supported categories:
/// - Levels, Materials, Compound Types (Walls, Floors, Ceilings, Roofs)
/// - Straight and Arc Walls
/// - Hosted Doors and Windows (sharing family symbols per type)
/// - Sketched Floors (with voids), Ceilings (with voids), and Footprint Roofs (with voids/courtyards)
/// - Rooms (with number & name identity blocks)
/// - Architectural Columns, Structural Columns, Structural Framing Beams, and Isolated Footings
/// - MEP Ducts (rectangular & round), Cable Trays, and Round Pipes
pub fn export_model_to_rvt(model: &Model, options: &ModelExportOptions) -> Result<(Vec<u8>, ModelExportReport), WriteError> {
    let mut report = ModelExportReport::default();
    let mut ids = IdAlloc::new(100);
    let project_name = sanitize_label(&model.name, "RevCraft Model");

    let mut writer = RvtWriter::new_project(options.release_year, format!("{project_name}.rvt"));
    writer.info.locale = sanitize_label(&options.locale, "ENU");
    writer.include_preview = options.include_preview_png;
    if options.include_project_atom {
        let updated =
            options.updated.as_deref().map(|u| sanitize_label(u, "2026-12-22T00:00:00Z")).unwrap_or_else(|| "2026-12-22T00:00:00Z".into());
        writer.with_project_atom(ProjectAtomSpec {
            title: project_name.clone(),
            updated,
            product_version: options.release_year.to_string(),
            categories: vec!["Revit Project".into()],
        });
    } else {
        writer.project_atom = None;
    }

    // 1. Levels (sorted deterministically by elevation, then name, then BIMCraft Id).
    let mut level_entries: Vec<(bimcraft_core::model::Id, Guid, String, f64)> = model
        .elements
        .iter()
        .filter_map(|(&id, elem)| match elem {
            Element::Level(l) => Some((id, model.guid(id), sanitize_label(&l.name, "Level"), l.elevation / MM_PER_METER)),
            _ => None,
        })
        .collect();
    level_entries.sort_by(|a, b| a.3.total_cmp(&b.3).then_with(|| a.2.cmp(&b.2)).then_with(|| a.0.cmp(&b.0)));

    let mut level_map: BTreeMap<Guid, (u32, f64)> = BTreeMap::new();
    let mut fallback_level: Option<(u32, f64)> = None;
    for (_, guid, name, elev_m) in level_entries {
        let rvt_id = ids.alloc()?;
        writer.add_level(LevelSpec { id: rvt_id, name, elevation_feet: elev_m / METERS_PER_FOOT, building_story: true });
        level_map.insert(guid, (rvt_id, elev_m));
        if fallback_level.is_none() {
            fallback_level = Some((rvt_id, elev_m));
        }
        report.levels += 1;
    }
    if fallback_level.is_none() {
        let rvt_id = ids.alloc()?;
        writer.add_level(LevelSpec { id: rvt_id, name: "Level 1".into(), elevation_feet: 0.0, building_story: true });
        fallback_level = Some((rvt_id, 0.0));
        report.levels += 1;
    }
    let default_level = fallback_level.expect("fallback level ensured");
    let resolve_level = |g: Guid| -> (u32, f64) { level_map.get(&g).copied().unwrap_or(default_level) };

    // 2. Materials (sorted by name).
    let mut mat_ids: BTreeMap<String, u32> = BTreeMap::new();
    for mat_name in model.materials.keys() {
        let clean = sanitize_label(mat_name, "Material");
        if mat_ids.contains_key(mat_name) {
            continue;
        }
        let rvt_id = ids.alloc()?;
        writer.add_material(MaterialSpec { id: rvt_id, name: clean, rgb: Some([180, 180, 180]), transparency: 0.0 });
        mat_ids.insert(mat_name.clone(), rvt_id);
        report.materials += 1;
    }

    // 3. Compound Types (Wall, Floor, Ceiling, Roof).
    let mut wall_type_ids: BTreeMap<String, (u32, f64)> = BTreeMap::new();
    for (name, wt) in &model.types.wall {
        let rvt_id = ids.alloc()?;
        let layers = map_compound_layers(&wt.layers, wt.thickness, &mat_ids);
        let total_m: f64 = layers.iter().map(|l| l.width_m).sum();
        let clean = sanitize_label(name, "Wall Type");
        writer.add_compound_type(rvt_id, CategoryId::Wall, clean, layers);
        wall_type_ids.insert(name.clone(), (rvt_id, total_m.max(0.01)));
        report.wall_types += 1;
    }

    let mut floor_type_ids: BTreeMap<String, (u32, f64)> = BTreeMap::new();
    for (name, ft) in &model.types.floor {
        let rvt_id = ids.alloc()?;
        let layers = map_compound_layers(&ft.layers, ft.thickness, &mat_ids);
        let total_m: f64 = layers.iter().map(|l| l.width_m).sum();
        let clean = sanitize_label(name, "Floor Type");
        writer.add_compound_type(rvt_id, CategoryId::Floor, clean, layers);
        floor_type_ids.insert(name.clone(), (rvt_id, total_m.max(0.01)));
        report.floor_types += 1;
    }

    let mut ceiling_type_ids: BTreeMap<String, (u32, f64)> = BTreeMap::new();
    for (name, ct) in &model.types.ceiling {
        let rvt_id = ids.alloc()?;
        let layers = map_compound_layers(&ct.layers, ct.thickness, &mat_ids);
        let total_m: f64 = layers.iter().map(|l| l.width_m).sum();
        let clean = sanitize_label(name, "Ceiling Type");
        writer.add_compound_type(rvt_id, CategoryId::Ceiling, clean, layers);
        ceiling_type_ids.insert(name.clone(), (rvt_id, total_m.max(0.01)));
        report.ceiling_types += 1;
    }

    let mut roof_type_ids: BTreeMap<String, (u32, f64)> = BTreeMap::new();
    for (name, rt) in &model.types.roof {
        let rvt_id = ids.alloc()?;
        let layers = map_compound_layers(&rt.layers, rt.thickness, &mat_ids);
        let total_m: f64 = layers.iter().map(|l| l.width_m).sum();
        let clean = sanitize_label(name, "Roof Type");
        writer.add_compound_type(rvt_id, CategoryId::Roof, clean, layers);
        roof_type_ids.insert(name.clone(), (rvt_id, total_m.max(0.01)));
        report.roof_types += 1;
    }

    // Ensure fallback types exist if any element references an unlisted type name.
    let ensure_slab_type = |writer: &mut RvtWriter,
                            map: &mut BTreeMap<String, (u32, f64)>,
                            cat: CategoryId,
                            name: &str,
                            default_t_m: f64,
                            ids: &mut IdAlloc|
     -> Result<(u32, f64), WriteError> {
        if let Some(&v) = map.get(name) {
            return Ok(v);
        }
        let rvt_id = ids.alloc()?;
        let clean = sanitize_label(name, "Generic Slab");
        writer.add_compound_type(
            rvt_id,
            cat,
            clean,
            vec![CompoundLayerSpec { width_m: default_t_m, material_id: None, function: LayerFunction::Structure }],
        );
        map.insert(name.to_string(), (rvt_id, default_t_m));
        Ok((rvt_id, default_t_m))
    };

    // Collect elements sorted by BIMCraft Id for deterministic export.
    let mut sorted_ids: Vec<bimcraft_core::model::Id> = model.elements.keys().copied().collect();
    sorted_ids.sort();

    // 4. Walls first (so hosted Doors & Windows can resolve their host wall metadata).
    let mut wall_meta: BTreeMap<Guid, ExportedWallMeta> = BTreeMap::new();
    for &bid in &sorted_ids {
        let Some(Element::Wall(w)) = model.elements.get(bid) else { continue };
        let (lvl_id, lvl_elev_m) = resolve_level(w.level);
        let (type_id, thickness_m) = ensure_slab_type(&mut writer, &mut wall_type_ids, CategoryId::Wall, &w.type_name, 0.20, &mut ids)?;
        let start_2d = p2_to_m(w.start);
        let end_2d = p2_to_m(w.end);
        let base_z_m = lvl_elev_m + w.base_offset / MM_PER_METER;
        let top_z_m = if let Some(top_g) = w.top_level {
            let (_, top_elev_m) = resolve_level(top_g);
            let t = top_elev_m + w.top_offset / MM_PER_METER;
            if t > base_z_m + 1e-3 { t } else { base_z_m + (w.height / MM_PER_METER).max(2.7) }
        } else {
            base_z_m + (w.height / MM_PER_METER).max(0.1)
        };
        let is_curved = w.arc.abs() >= 1e-6;
        let curve = if is_curved {
            match arc_wall_curve(start_2d, end_2d, base_z_m, w.arc) {
                Some(c) => c,
                None => {
                    report.skipped.push(format!("Wall {bid}: degenerate arc geometry"));
                    continue;
                }
            }
        } else {
            let dx = end_2d[0] - start_2d[0];
            let dy = end_2d[1] - start_2d[1];
            if (dx * dx + dy * dy).sqrt() < MIN_RUN_LENGTH_M {
                report.skipped.push(format!("Wall {bid}: zero-length wall"));
                continue;
            }
            WallCurve::Line { start_m: [start_2d[0], start_2d[1], base_z_m], end_m: [end_2d[0], end_2d[1], base_z_m] }
        };
        let half_t = 0.5 * thickness_m;
        let (min_x, max_x, min_y, max_y) = match &curve {
            WallCurve::Line { .. } => {
                (start_2d[0].min(end_2d[0]), start_2d[0].max(end_2d[0]), start_2d[1].min(end_2d[1]), start_2d[1].max(end_2d[1]))
            }
            WallCurve::Arc { centre_m, radius_m, start_angle_rad, end_angle_rad, ccw } => {
                let mut x0 = start_2d[0].min(end_2d[0]);
                let mut x1 = start_2d[0].max(end_2d[0]);
                let mut y0 = start_2d[1].min(end_2d[1]);
                let mut y1 = start_2d[1].max(end_2d[1]);
                let y_sign = if *ccw { 1.0 } else { -1.0 };
                let step = std::f64::consts::FRAC_PI_2;
                let k_start = (start_angle_rad / step).ceil() as i64;
                let k_end = (end_angle_rad / step).floor() as i64;
                for k in k_start..=k_end {
                    let theta = (k as f64) * step;
                    let px = centre_m[0] + radius_m * theta.cos();
                    let py = centre_m[1] + y_sign * radius_m * theta.sin();
                    x0 = x0.min(px);
                    x1 = x1.max(px);
                    y0 = y0.min(py);
                    y1 = y1.max(py);
                }
                (x0, x1, y0, y1)
            }
        };
        let bbox =
            match check_box_meters([min_x - half_t, min_y - half_t, base_z_m], [max_x + half_t, max_y + half_t, top_z_m], "wall.bbox") {
                Ok(b) => b,
                Err(e) => {
                    report.skipped.push(format!("Wall {bid}: {e}"));
                    continue;
                }
            };
        let rvt_id = ids.alloc()?;
        writer.add_element(ElementSpec {
            id: rvt_id,
            category: CategoryId::Wall,
            placed: true,
            bbox,
            refs: vec![u64::from(lvl_id), u64::from(type_id)],
        });
        writer.add_wall_geometry(rvt_id, curve, WallOrientationSpec { location_line: 0, flip: false });
        wall_meta.insert(model.guid(bid), ExportedWallMeta { rvt_id, start_m: start_2d, end_m: end_2d, base_z_m, thickness_m, is_curved });
        report.walls += 1;
    }

    // Shared symbol ID registries so identical opening / column types reuse a single Revit FamilySymbol.
    let mut opening_symbols: BTreeMap<(bool, String), u32> = BTreeMap::new();
    let mut column_symbols: BTreeMap<(bool, String), u32> = BTreeMap::new();
    // Cache enclosed wall-region faces per level so multi-room levels only run planar face extraction once.
    let mut level_faces: BTreeMap<Guid, Vec<Vec<P2>>> = BTreeMap::new();

    // 5. All remaining elements in deterministic BIMCraft Id order.
    for &bid in &sorted_ids {
        let Some(elem) = model.elements.get(bid) else { continue };
        match elem {
            Element::Level(_) | Element::Wall(_) => {}
            Element::Door(op) => {
                export_opening(bid, op, OpeningKind::Door, model, &wall_meta, &mut opening_symbols, &mut ids, &mut writer, &mut report)?;
            }
            Element::Window(op) => {
                export_opening(bid, op, OpeningKind::Window, model, &wall_meta, &mut opening_symbols, &mut ids, &mut writer, &mut report)?;
            }
            Element::Floor(fl) => {
                let (lvl_id, lvl_elev_m) = resolve_level(fl.level);
                let (type_id, thickness_m) =
                    ensure_slab_type(&mut writer, &mut floor_type_ids, CategoryId::Floor, &fl.type_name, 0.20, &mut ids)?;
                let outer_m: Vec<[f64; 2]> = fl.boundary.iter().copied().map(p2_to_m).collect();
                let voids_m: Vec<Vec<[f64; 2]>> = fl.openings.iter().map(|v| v.iter().copied().map(p2_to_m).collect()).collect();
                let edge_count: usize = outer_m.len() + voids_m.iter().map(Vec::len).sum::<usize>();
                if outer_m.len() < 3 || edge_count == 0 {
                    report.skipped.push(format!("Floor {bid}: boundary has fewer than 3 vertices"));
                    continue;
                }
                let rvt_id = ids.alloc()?;
                let sketch_start = ids.alloc_range(edge_count as u32)?;
                let spec = SketchedSlabSpec {
                    id: rvt_id,
                    kind: SlabKind::Floor,
                    level_id: lvl_id,
                    level_elevation_m: lvl_elev_m,
                    type_id,
                    thickness_m,
                    offset_m: fl.offset / MM_PER_METER,
                    outer_m,
                    voids_m,
                    sketch_line_start_id: sketch_start,
                };
                match writer.add_sketched_slab(spec) {
                    Ok(_) => report.floors += 1,
                    Err(e) => report.skipped.push(format!("Floor {bid}: {e}")),
                }
            }
            Element::Ceiling(cl) => {
                let (lvl_id, lvl_elev_m) = resolve_level(cl.level);
                let (type_id, thickness_m) =
                    ensure_slab_type(&mut writer, &mut ceiling_type_ids, CategoryId::Ceiling, &cl.type_name, 0.05, &mut ids)?;
                let outer_m: Vec<[f64; 2]> = cl.boundary.iter().copied().map(p2_to_m).collect();
                let voids_m: Vec<Vec<[f64; 2]>> = cl.openings.iter().map(|v| v.iter().copied().map(p2_to_m).collect()).collect();
                let edge_count: usize = outer_m.len() + voids_m.iter().map(Vec::len).sum::<usize>();
                if outer_m.len() < 3 || edge_count == 0 {
                    report.skipped.push(format!("Ceiling {bid}: boundary has fewer than 3 vertices"));
                    continue;
                }
                let rvt_id = ids.alloc()?;
                let sketch_start = ids.alloc_range(edge_count as u32)?;
                let spec = SketchedSlabSpec {
                    id: rvt_id,
                    kind: SlabKind::Ceiling,
                    level_id: lvl_id,
                    level_elevation_m: lvl_elev_m,
                    type_id,
                    thickness_m,
                    offset_m: cl.offset / MM_PER_METER,
                    outer_m,
                    voids_m,
                    sketch_line_start_id: sketch_start,
                };
                match writer.add_sketched_slab(spec) {
                    Ok(_) => report.ceilings += 1,
                    Err(e) => report.skipped.push(format!("Ceiling {bid}: {e}")),
                }
            }
            Element::Roof(rf) => {
                let (lvl_id, lvl_elev_m) = resolve_level(rf.level);
                let (type_id, thickness_m) =
                    ensure_slab_type(&mut writer, &mut roof_type_ids, CategoryId::Roof, &rf.type_name, 0.25, &mut ids)?;
                if let Some(ref ext) = rf.extrusion {
                    let line_start_m = p2_to_m(ext.line[0]);
                    let line_end_m = p2_to_m(ext.line[1]);
                    let z_base_m = lvl_elev_m + rf.offset / MM_PER_METER;
                    let under_m: Vec<[f64; 2]> = ext.profile.iter().map(|p| [p.0 / MM_PER_METER, z_base_m + p.1 / MM_PER_METER]).collect();
                    match crate::phase6::roof_top_from_underside_m(&under_m, thickness_m) {
                        Ok(profile_top_m) => {
                            let segs = profile_top_m.len().saturating_sub(1);
                            let rvt_id = ids.alloc()?;
                            let sketch_start = ids.alloc_range(segs as u32)?;
                            let spec = crate::phase6::ExtrudedRoofSpec {
                                id: rvt_id,
                                level_id: lvl_id,
                                type_id,
                                thickness_m,
                                line_start_m,
                                line_end_m,
                                profile_top_m,
                                extrude_from_m: ext.from / MM_PER_METER,
                                extrude_to_m: ext.to / MM_PER_METER,
                                sketch_line_start_id: sketch_start,
                            };
                            match writer.add_extruded_roof(spec) {
                                Ok(_) => report.roofs += 1,
                                Err(e) => report.skipped.push(format!("Roof {bid}: {e}")),
                            }
                        }
                        Err(e) => report.skipped.push(format!("Roof {bid}: {e}")),
                    }
                    continue;
                }
                if rf.boundary.len() < 3 {
                    report.skipped.push(format!("Roof {bid}: boundary has fewer than 3 vertices"));
                    continue;
                }
                let outer_m: Vec<[f64; 2]> = rf.boundary.iter().copied().map(p2_to_m).collect();
                let mut voids_m: Vec<Vec<[f64; 2]>> = rf.openings.iter().map(|v| v.iter().copied().map(p2_to_m).collect()).collect();
                voids_m.extend(rf.courtyards.iter().map(|v| v.iter().copied().map(p2_to_m).collect()));
                let edge_count: usize = outer_m.len() + voids_m.iter().map(Vec::len).sum::<usize>();
                let rvt_id = ids.alloc()?;
                let sketch_start = ids.alloc_range(edge_count as u32)?;
                let spec = SketchedSlabSpec {
                    id: rvt_id,
                    kind: SlabKind::ProfileRoof,
                    level_id: lvl_id,
                    level_elevation_m: lvl_elev_m,
                    type_id,
                    thickness_m,
                    offset_m: rf.offset / MM_PER_METER,
                    outer_m,
                    voids_m,
                    sketch_line_start_id: sketch_start,
                };
                match writer.add_sketched_slab(spec) {
                    Ok(_) => report.roofs += 1,
                    Err(e) => report.skipped.push(format!("Roof {bid}: {e}")),
                }
            }
            Element::Room(rm) => {
                let (lvl_id, lvl_elev_m) = resolve_level(rm.level);
                let pt = p2_to_m(rm.point);
                let z0 = lvl_elev_m + rm.base_offset / MM_PER_METER;
                let z1 = if let Some(top_g) = rm.top_level {
                    let (_, top_elev) = resolve_level(top_g);
                    (top_elev + rm.limit_offset / MM_PER_METER).max(z0 + 0.5)
                } else {
                    z0 + (rm.limit_offset / MM_PER_METER).max(2.5)
                };
                // Compute the real enclosed wall-region bounding box (in meters) using per-level cached faces
                // so Revit / bimcraft-rvt can verify the room's spatial extents against its enclosing walls.
                let faces = level_faces
                    .entry(rm.level)
                    .or_insert_with(|| bimcraft_core::geom::faces(&model.bounding_lines(rm.level), bimcraft_core::model::TOL));
                let (min_xy, max_xy) = if let Some(reg) = bimcraft_core::geom::region_in(faces, rm.point, bimcraft_core::model::TOL) {
                    let mut min_x = f64::INFINITY;
                    let mut min_y = f64::INFINITY;
                    let mut max_x = f64::NEG_INFINITY;
                    let mut max_y = f64::NEG_INFINITY;
                    for q in &reg.outer {
                        let [qx, qy] = p2_to_m(*q);
                        min_x = min_x.min(qx);
                        min_y = min_y.min(qy);
                        max_x = max_x.max(qx);
                        max_y = max_y.max(qy);
                    }
                    if min_x.is_finite() && max_x > min_x && max_y > min_y {
                        ([min_x, min_y], [max_x, max_y])
                    } else {
                        ([pt[0] - 0.5, pt[1] - 0.5], [pt[0] + 0.5, pt[1] + 0.5])
                    }
                } else {
                    ([pt[0] - 0.5, pt[1] - 0.5], [pt[0] + 0.5, pt[1] + 0.5])
                };
                let bbox = match check_box_meters([min_xy[0], min_xy[1], z0], [max_xy[0], max_xy[1], z1], "room.bbox") {
                    Ok(b) => b,
                    Err(e) => {
                        report.skipped.push(format!("Room {bid}: {e}"));
                        continue;
                    }
                };
                let rvt_id = ids.alloc()?;
                writer.add_element(ElementSpec {
                    id: rvt_id,
                    category: CategoryId::Room,
                    placed: true,
                    bbox,
                    refs: vec![u64::from(lvl_id)],
                });
                writer.add_room_identity(rvt_id, sanitize_label(&rm.number, &bid.to_string()), sanitize_label(&rm.name, "Room"));
                report.rooms += 1;
            }
            Element::Column(col) | Element::StructuralColumn(col) => {
                let structural = matches!(elem, Element::StructuralColumn(_));
                let (lvl_id, lvl_elev_m) = resolve_level(col.level);
                let top_level_id = col.top_level.map(|g| resolve_level(g).0).filter(|&tid| tid != lvl_id);
                let ctype = if structural {
                    model.types.structural_column.get(&col.type_name).or_else(|| model.types.column.get(&col.type_name))
                } else {
                    model.types.column.get(&col.type_name)
                };
                let width_m = ctype.map_or(0.30, |t| (t.width / MM_PER_METER).max(0.05));
                let depth_m = ctype.map_or(0.30, |t| (t.depth / MM_PER_METER).max(0.05));
                let base_offset_m = col.base_offset / MM_PER_METER;
                let height_m = if let Some(top_g) = col.top_level {
                    let (_, top_elev) = resolve_level(top_g);
                    let h = (top_elev + col.top_offset / MM_PER_METER) - (lvl_elev_m + base_offset_m);
                    if h > 0.05 { h } else { (col.height / MM_PER_METER).max(3.0) }
                } else {
                    (col.height / MM_PER_METER).max(3.0)
                };
                let clean_type = sanitize_label(&col.type_name, if structural { "Structural Column" } else { "Column" });
                let sym_key = (structural, clean_type.clone());
                let sym_id = match column_symbols.get(&sym_key).copied() {
                    Some(id) => id,
                    None => {
                        let id = ids.alloc()?;
                        column_symbols.insert(sym_key, id);
                        id
                    }
                };
                let rvt_id = ids.alloc()?;
                let spec = ColumnSpec {
                    id: rvt_id,
                    structural,
                    base_level_id: lvl_id,
                    base_level_elevation_m: lvl_elev_m,
                    top_level_id,
                    center_m: p2_to_m(col.at),
                    width_m,
                    depth_m,
                    height_m,
                    base_offset_m,
                    symbol_id: Some(sym_id),
                    type_name: Some(clean_type),
                };
                match writer.add_column(spec) {
                    Ok(_) => {
                        if structural {
                            if options.shard_by_discipline {
                                writer.assign_partition(rvt_id, 22);
                            }
                            report.structural_columns += 1;
                        } else {
                            report.columns += 1;
                        }
                    }
                    Err(e) => report.skipped.push(format!("Column {bid}: {e}")),
                }
            }
            Element::Footing(ft) => {
                let (lvl_id, lvl_elev_m) = resolve_level(ft.level);
                let ftype = model.types.footing.get(&ft.type_name);
                let width_m = ftype.map_or(1.20, |t| (t.width / MM_PER_METER).max(0.10));
                let depth_m = ftype.map_or(1.20, |t| (t.depth / MM_PER_METER).max(0.10));
                let thickness_m = (ft.height / MM_PER_METER).max(0.30);
                let top_z_m = lvl_elev_m + ft.base_offset / MM_PER_METER;
                let rvt_id = ids.alloc()?;
                let spec =
                    FoundationSpec { id: rvt_id, level_id: lvl_id, center_m: p2_to_m(ft.at), width_m, depth_m, thickness_m, top_z_m };
                match writer.add_foundation(spec) {
                    Ok(_) => {
                        if options.shard_by_discipline {
                            writer.assign_partition(rvt_id, 22);
                        }
                        report.footings += 1;
                    }
                    Err(e) => report.skipped.push(format!("Footing {bid}: {e}")),
                }
            }
            Element::Beam(run) => {
                let (lvl_id, lvl_elev_m) = resolve_level(run.level);
                let rtype = model.types.runs.get("beam").and_then(|m| m.get(&run.type_name));
                let width_m = rtype.map_or(0.25, |t| (t.width / MM_PER_METER).max(0.05));
                let depth_m = rtype.map_or(0.45, |t| (t.depth / MM_PER_METER).max(0.05));
                let top_z_m = justify_top_z(lvl_elev_m, run.offset, depth_m, run.justify);
                let rvt_id = ids.alloc()?;
                let spec = BeamSpec {
                    id: rvt_id,
                    level_id: lvl_id,
                    start_m: p2_to_m(run.start),
                    end_m: p2_to_m(run.end),
                    width_m,
                    depth_m,
                    top_z_m,
                };
                match writer.add_beam(spec) {
                    Ok(_) => {
                        if options.shard_by_discipline {
                            writer.assign_partition(rvt_id, 22);
                        }
                        report.beams += 1;
                    }
                    Err(e) => report.skipped.push(format!("Beam {bid}: {e}")),
                }
            }
            Element::Duct(run) => {
                export_duct_or_tray(bid, run, false, model, &resolve_level, options, &mut ids, &mut writer, &mut report)?;
            }
            Element::CableTray(run) => {
                export_duct_or_tray(bid, run, true, model, &resolve_level, options, &mut ids, &mut writer, &mut report)?;
            }
            Element::Pipe(run) => {
                let (lvl_id, lvl_elev_m) = resolve_level(run.level);
                let rtype = model.types.runs.get("pipe").and_then(|m| m.get(&run.type_name));
                let diameter_m = rtype.map_or(0.05, |t| (t.width / MM_PER_METER).max(0.005));
                let s2 = p2_to_m(run.start);
                let e2 = p2_to_m(run.end);
                let z0 = justify_center_z(lvl_elev_m, run.offset, diameter_m, run.justify);
                let z1 = justify_center_z(lvl_elev_m, run.end_offset.unwrap_or(run.offset), diameter_m, run.justify);
                let rvt_id = ids.alloc()?;
                let spec = PipeSpec { id: rvt_id, level_id: lvl_id, start_m: [s2[0], s2[1], z0], end_m: [e2[0], e2[1], z1], diameter_m };
                match writer.add_pipe(spec) {
                    Ok(_) => {
                        if options.shard_by_discipline {
                            writer.assign_partition(rvt_id, 23);
                        }
                        report.pipes += 1;
                    }
                    Err(e) => report.skipped.push(format!("Pipe {bid}: {e}")),
                }
            }
            Element::Stair(st) => {
                let (lvl_id, lvl_elev_m) = resolve_level(st.level);
                // In `bimcraft_core::model::Stair`, `base_offset` and `top_offset` are downward offsets below
                // their respective levels (negative = above).
                let z0 = lvl_elev_m - st.base_offset / MM_PER_METER;
                let h_m = if let Some(top_g) = st.top_level {
                    let (_, top_elev) = resolve_level(top_g);
                    ((top_elev - st.top_offset / MM_PER_METER) - z0).max(0.5)
                } else if st.height > 0.0 {
                    (st.height / MM_PER_METER).max(0.5)
                } else {
                    2.7
                };
                let riser_m = (st.riser / MM_PER_METER).clamp(0.10, 0.25);
                let tread_m = (st.tread / MM_PER_METER).clamp(0.20, 0.45);
                let risers = (h_m / riser_m).round().max(2.0);
                let run_len_m = (risers - 1.0) * tread_m;
                let width_m = (st.width / MM_PER_METER).clamp(0.6, 10.0);
                let s2 = p2_to_m(st.start);
                let ang = st.angle.to_radians();
                let (ux, uy) = (ang.cos(), ang.sin());
                let (nx, ny) = (-uy, ux);
                let half_w = 0.5 * width_m;
                let pts = [
                    [s2[0] - nx * half_w, s2[1] - ny * half_w],
                    [s2[0] + nx * half_w, s2[1] + ny * half_w],
                    [s2[0] + ux * run_len_m - nx * half_w, s2[1] + uy * run_len_m - ny * half_w],
                    [s2[0] + ux * run_len_m + nx * half_w, s2[1] + uy * run_len_m + ny * half_w],
                ];
                let min_x = pts.iter().map(|p| p[0]).fold(f64::INFINITY, f64::min);
                let max_x = pts.iter().map(|p| p[0]).fold(f64::NEG_INFINITY, f64::max);
                let min_y = pts.iter().map(|p| p[1]).fold(f64::INFINITY, f64::min);
                let max_y = pts.iter().map(|p| p[1]).fold(f64::NEG_INFINITY, f64::max);
                let stair_id = ids.alloc()?;
                let run_id = ids.alloc()?;
                let spec = crate::phase6::StairSpec {
                    id: stair_id,
                    level_id: lvl_id,
                    runs: vec![crate::phase6::StairPartSpec { id: run_id, min_m: [min_x, min_y, z0], max_m: [max_x, max_y, z0 + h_m] }],
                    landings: Vec::new(),
                    symbol_id: None,
                    type_name: None,
                };
                match writer.add_stair(spec) {
                    Ok(_) => report.stairs += 1,
                    Err(e) => report.skipped.push(format!("Stair {bid}: {e}")),
                }
            }
            Element::Railing(rl) => {
                let (lvl_id, lvl_elev_m) = resolve_level(rl.level);
                let z0 = lvl_elev_m + rl.base_offset / MM_PER_METER;
                if rl.path.len() < 2 {
                    report.skipped.push(format!("Railing {bid}: path has fewer than 2 points"));
                    continue;
                }
                let mut seg_errors = Vec::new();
                for w in rl.path.windows(2) {
                    let s2 = p2_to_m(w[0]);
                    let e2 = p2_to_m(w[1]);
                    let rvt_id = ids.alloc()?;
                    let spec = crate::phase6::RailingSpec {
                        id: rvt_id,
                        level_id: lvl_id,
                        start_m: [s2[0], s2[1], z0],
                        end_m: [e2[0], e2[1], z0],
                        height_m: 1.05,
                        thickness_m: 0.06,
                        symbol_id: None,
                        type_name: None,
                    };
                    match writer.add_railing(spec) {
                        Ok(_) => {
                            report.railings += 1;
                        }
                        Err(e) => seg_errors.push(format!("Railing {bid} segment: {e}")),
                    }
                }
                report.skipped.extend(seg_errors);
            }
            other => {
                let dbg = format!("{other:?}");
                let kind = dbg.split(['(', ' ', '{']).next().unwrap_or("Element");
                report.skipped.push(format!("{kind} {bid}: category not yet exported to RVT"));
            }
        }
    }

    let bytes = writer.to_bytes()?;
    Ok((bytes, report))
}

#[allow(clippy::too_many_arguments)]
fn export_opening(
    bid: bimcraft_core::model::Id,
    op: &Opening,
    kind: OpeningKind,
    model: &Model,
    wall_meta: &BTreeMap<Guid, ExportedWallMeta>,
    opening_symbols: &mut BTreeMap<(bool, String), u32>,
    ids: &mut IdAlloc,
    writer: &mut RvtWriter,
    report: &mut ModelExportReport,
) -> Result<(), WriteError> {
    let label = if kind == OpeningKind::Door { "Door" } else { "Window" };
    let Some(meta) = wall_meta.get(&op.host) else {
        report.skipped.push(format!("{label} {bid}: host wall not exported"));
        return Ok(());
    };
    if meta.is_curved {
        report.skipped.push(format!("{label} {bid}: curved-wall hosted opening not yet supported"));
        return Ok(());
    }
    let otype = if kind == OpeningKind::Door { model.types.door.get(&op.type_name) } else { model.types.window.get(&op.type_name) };
    let width_m = otype.map_or(if kind == OpeningKind::Door { 0.90 } else { 1.20 }, |t| (t.width / MM_PER_METER).max(0.10));
    let height_m = otype.map_or(if kind == OpeningKind::Door { 2.10 } else { 1.20 }, |t| (t.height / MM_PER_METER).max(0.10));
    let sill_m = (op.sill / MM_PER_METER).max(0.0);
    let clean_type = sanitize_label(&op.type_name, label);
    let sym_key = (kind == OpeningKind::Door, clean_type.clone());
    let symbol_id = match opening_symbols.get(&sym_key).copied() {
        Some(id) => id,
        None => {
            let id = ids.alloc()?;
            opening_symbols.insert(sym_key, id);
            id
        }
    };
    let rvt_id = ids.alloc()?;
    let spec = HostedOpeningSpec {
        id: rvt_id,
        kind,
        host_wall_id: meta.rvt_id,
        symbol_id,
        type_name: clean_type,
        wall_start_m: meta.start_m,
        wall_end_m: meta.end_m,
        wall_base_z_m: meta.base_z_m,
        wall_thickness_m: meta.thickness_m,
        offset_along_wall_m: op.offset / MM_PER_METER,
        width_m,
        height_m,
        sill_m,
    };
    match writer.add_hosted_opening(spec) {
        Ok(_) => {
            if kind == OpeningKind::Door {
                report.doors += 1;
            } else {
                report.windows += 1;
            }
        }
        Err(e) => report.skipped.push(format!("{label} {bid}: {e}")),
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn export_duct_or_tray<F: Fn(Guid) -> (u32, f64)>(
    bid: bimcraft_core::model::Id,
    run: &Run,
    cable_tray: bool,
    model: &Model,
    resolve_level: &F,
    options: &ModelExportOptions,
    ids: &mut IdAlloc,
    writer: &mut RvtWriter,
    report: &mut ModelExportReport,
) -> Result<(), WriteError> {
    let key = if cable_tray { "cabletray" } else { "duct" };
    let label = if cable_tray { "CableTray" } else { "Duct" };
    let (lvl_id, lvl_elev_m) = resolve_level(run.level);
    let rtype = model.types.runs.get(key).and_then(|m| m.get(&run.type_name));
    let width_m = rtype.map_or(0.30, |t| (t.width / MM_PER_METER).max(0.01));
    let mut height_m = rtype.map_or(0.20, |t| (t.depth / MM_PER_METER).max(0.01));
    let explicit_round = rtype.is_some_and(|t| t.round);
    let square_coerced = !cable_tray && !explicit_round && (width_m - height_m).abs() < 1e-9;
    let round = if cable_tray { false } else { explicit_round || square_coerced };
    if square_coerced {
        report.warnings.push(format!(
            "Duct {bid}: square rectangular section ({:.0}x{:.0}mm) coerced to round for Revit compatibility",
            width_m * MM_PER_METER,
            height_m * MM_PER_METER
        ));
    }
    if round {
        height_m = width_m;
    }
    let s2 = p2_to_m(run.start);
    let e2 = p2_to_m(run.end);
    let z0 = justify_center_z(lvl_elev_m, run.offset, height_m, run.justify);
    let z1 = justify_center_z(lvl_elev_m, run.end_offset.unwrap_or(run.offset), height_m, run.justify);
    let rvt_id = ids.alloc()?;
    let spec = DuctSpec {
        id: rvt_id,
        level_id: lvl_id,
        cable_tray,
        round,
        start_m: [s2[0], s2[1], z0],
        end_m: [e2[0], e2[1], z1],
        width_m,
        height_m,
    };
    match writer.add_duct(spec) {
        Ok(_) => {
            if options.shard_by_discipline {
                writer.assign_partition(rvt_id, 23);
            }
            if cable_tray {
                report.cable_trays += 1;
            } else {
                report.ducts += 1;
            }
        }
        Err(e) => report.skipped.push(format!("{label} {bid}: {e}")),
    }
    Ok(())
}
