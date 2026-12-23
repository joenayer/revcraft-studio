//! Phase 15: Scan-to-BIM Point Clouds (`E57` / `LAS 1.4` spatial voxel index + model deviation
//! tolerance analysis), Structural & MEP Fabrication Spools / Cut Lists, Phased Demolition &
//! Renovation Delta Schedules, Clash-Free Coordination Views, and lossless
//! `/Global/FabricationScanCatalog` (`RCFS` v1).

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;

use flate2::read::GzDecoder;

use crate::phase8::Transform3D;
use crate::{CategoryId, METERS_PER_FOOT, RvtWriter, WriteError, gzip};

const RCFS_MAGIC: &[u8; 4] = b"RCFS";
const RCFS_VERSION: u32 = 1;

type ElementPhaseIndexMap = BTreeMap<u32, (usize, Option<usize>)>;

/// Maximum decompressed byte size for `/Global/FabricationScanCatalog` (16 MiB).
pub const MAX_FABRICATION_SCAN_CATALOG_DECOMPRESSED_BYTES: usize = 16 * 1024 * 1024;

const MAX_POINT_CLOUDS: usize = 256;
const MAX_POINTS_PER_SCAN: usize = 65_536;
const MAX_FABRICATION_SPOOLS: usize = 8_192;
const MAX_MEMBERS_PER_SPOOL: usize = 4_096;
const MAX_COORDINATION_VIEWS: usize = 1_024;
const MAX_CATEGORIES_PER_COORD_VIEW: usize = 64;
const MAX_STR_LEN: usize = 4_096;

fn check_clean_nonempty(field: &'static str, s: &str) -> Result<(), WriteError> {
    if s.trim().is_empty() {
        return Err(WriteError::InvalidField(field, "must not be empty".to_string()));
    }
    if s.len() > MAX_STR_LEN {
        return Err(WriteError::InvalidField(field, format!("length {} exceeds max {MAX_STR_LEN}", s.len())));
    }
    if s.bytes().any(|b| b == 0 || b == b'\r' || b == b'\n') {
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

fn check_safe_rel_path(field: &'static str, path: &str, allowed_exts: &[&str]) -> Result<(), WriteError> {
    check_clean_nonempty(field, path)?;
    if path.starts_with('/') || path.starts_with('\\') || path.contains('\\') {
        return Err(WriteError::InvalidField(field, "must be a relative forward-slash path".to_string()));
    }
    if path.as_bytes().get(1) == Some(&b':') {
        return Err(WriteError::InvalidField(field, "must not contain a Windows drive prefix".to_string()));
    }
    if path.split('/').any(|seg| seg.is_empty() || seg == "." || seg == "..") {
        return Err(WriteError::InvalidField(field, "must not contain empty, '.', or '..' path segments".to_string()));
    }
    let lower = path.to_ascii_lowercase();
    if !allowed_exts.iter().any(|ext| lower.ends_with(ext)) {
        return Err(WriteError::InvalidField(field, format!("path `{path}` must end with one of {}", allowed_exts.join(", "))));
    }
    Ok(())
}

fn escape_md_cell(s: &str) -> String {
    s.replace('|', "\\|").replace(['\r', '\n'], " ")
}

fn escape_csv_cell(s: &str) -> String {
    let trimmed = s.trim_start();
    let needs_prefix = matches!(s.as_bytes().first(), Some(b'\t' | b'\r'))
        || matches!(trimmed.as_bytes().first(), Some(b'=' | b'+' | b'-' | b'@' | b'\t' | b'\r'));
    let safe = if needs_prefix { format!("'{s}") } else { s.to_string() };
    if safe.contains([',', '"', '\n', '\r']) { format!("\"{}\"", safe.replace('"', "\"\"")) } else { safe }
}

// =========================================================================
// 1. Scan-to-BIM Point Clouds (E57 / LAS 1.4 Spatial Voxel Index & Deviation)
// =========================================================================

/// Supported clean-room point-cloud container formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PointCloudFormat {
    /// ASTM E2807 `.e57` terrestrial laser scan.
    E57,
    /// ASPRS LAS 1.4 `.las` / `.laz` lidar scan.
    Las14,
}

impl PointCloudFormat {
    const fn tag(self) -> u8 {
        match self {
            Self::E57 => 0,
            Self::Las14 => 1,
        }
    }

    fn from_tag(tag: u8) -> Result<Self, WriteError> {
        match tag {
            0 => Ok(Self::E57),
            1 => Ok(Self::Las14),
            _ => Err(WriteError::InvalidField("point_cloud.format", format!("unknown format tag {tag}"))),
        }
    }

    fn allowed_extensions(self) -> &'static [&'static str] {
        match self {
            Self::E57 => &[".e57"],
            Self::Las14 => &[".las", ".laz"],
        }
    }
}

/// Single 3D point sample in scanner local coordinates (meters).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PointCloudSample {
    pub position_m: [f64; 3],
    pub intensity: u16,
    /// ASPRS classification code (e.g. `2` = Ground, `6` = Building, `1` = Unclassified).
    pub classification: u8,
}

/// Registered Scan-to-BIM point cloud specification (`OST_PointClouds` `-2_006_110`).
#[derive(Debug, Clone, PartialEq)]
pub struct PointCloudScanSpec {
    pub id: u32,
    pub name: String,
    pub format: PointCloudFormat,
    /// Relative path to the external `.e57` or `.las`/`.laz` capture file.
    pub source_path: String,
    /// Orthonormal rigid registration transform from scan coordinates to project coordinates (meters).
    pub registration: Transform3D,
    /// Spatial voxel grid cell size in meters, in `(0.01, 10.0]`.
    pub voxel_size_m: f64,
    pub samples: Vec<PointCloudSample>,
}

/// Spatial voxel index summary for a registered point cloud.
#[derive(Debug, Clone, PartialEq)]
pub struct VoxelIndexSummary {
    pub scan_id: u32,
    pub voxel_size_m: f64,
    pub total_points: usize,
    pub occupied_voxels: usize,
    pub max_points_per_voxel: usize,
    pub world_min_m: [f64; 3],
    pub world_max_m: [f64; 3],
    pub voxel_counts: BTreeMap<(i64, i64, i64), usize>,
}

impl PointCloudScanSpec {
    /// Build a deterministic spatial voxel index in project coordinates (meters).
    pub fn build_voxel_index(&self) -> Result<VoxelIndexSummary, WriteError> {
        validate_point_cloud_scan(self)?;
        let mut voxel_counts: BTreeMap<(i64, i64, i64), usize> = BTreeMap::new();
        let mut world_min_m = [f64::INFINITY; 3];
        let mut world_max_m = [f64::NEG_INFINITY; 3];
        let inv = 1.0 / self.voxel_size_m;

        const MAX_SAFE_VOXEL_COORD: f64 = 9.0e15;
        for (idx, s) in self.samples.iter().enumerate() {
            let wp = self.registration.transform_point_m(s.position_m);
            let mut coords = [0i64; 3];
            for k in 0..3 {
                if !wp[k].is_finite() {
                    return Err(WriteError::InvalidField(
                        "point_cloud.samples",
                        format!("transformed sample {idx} axis {k} is not finite"),
                    ));
                }
                world_min_m[k] = world_min_m[k].min(wp[k]);
                world_max_m[k] = world_max_m[k].max(wp[k]);
                let scaled = (wp[k] * inv).floor();
                if !scaled.is_finite() || !(-MAX_SAFE_VOXEL_COORD..=MAX_SAFE_VOXEL_COORD).contains(&scaled) {
                    return Err(WriteError::InvalidField(
                        "point_cloud.samples",
                        format!("sample {idx} axis {k} voxel index {scaled} exceeds safe i64 range"),
                    ));
                }
                coords[k] = scaled as i64;
            }
            let key = (coords[0], coords[1], coords[2]);
            *voxel_counts.entry(key).or_insert(0) += 1;
        }
        let max_points_per_voxel = voxel_counts.values().copied().max().unwrap_or(0);
        Ok(VoxelIndexSummary {
            scan_id: self.id,
            voxel_size_m: self.voxel_size_m,
            total_points: self.samples.len(),
            occupied_voxels: voxel_counts.len(),
            max_points_per_voxel,
            world_min_m,
            world_max_m,
            voxel_counts,
        })
    }
}

/// Per-element Scan-to-BIM surface deviation metrics.
#[derive(Debug, Clone, PartialEq)]
pub struct ScanDeviationRow {
    pub element_id: u32,
    pub category: CategoryId,
    pub sample_count: usize,
    pub mean_deviation_m: f64,
    pub rms_deviation_m: f64,
    pub max_deviation_m: f64,
    pub out_of_tolerance_count: usize,
    pub within_tolerance: bool,
}

/// Full Scan-to-BIM tolerance compliance report for a point cloud scan.
#[derive(Debug, Clone, PartialEq)]
pub struct ScanDeviationReport {
    pub scan_id: u32,
    pub scan_name: String,
    pub tolerance_m: f64,
    pub voxel_summary: VoxelIndexSummary,
    pub rows: Vec<ScanDeviationRow>,
    pub unmatched_points: usize,
    pub total_out_of_tolerance_points: usize,
    pub all_within_tolerance: bool,
}

impl ScanDeviationReport {
    pub fn to_csv(&self) -> String {
        let mut out = String::from("ElementId,Category,Samples,MeanDeviation_m,RmsDeviation_m,MaxDeviation_m,OutOfTolerance,Status\n");
        for r in &self.rows {
            out.push_str(&format!(
                "{},{},{},{:.4},{:.4},{:.4},{},{}\n",
                r.element_id,
                escape_csv_cell(&format!("{:?}", r.category)),
                r.sample_count,
                r.mean_deviation_m,
                r.rms_deviation_m,
                r.max_deviation_m,
                r.out_of_tolerance_count,
                if r.within_tolerance { "PASS" } else { "FAIL" }
            ));
        }
        out
    }

    pub fn to_markdown(&self) -> String {
        let mut out = format!(
            "### Scan-to-BIM Deviation Report: {} (Tolerance: {:.4} m)\n\n\
             | ElementId | Category | Samples | Mean (m) | RMS (m) | Max (m) | Out of Tol | Status |\n\
             |---:|---|---:|---:|---:|---:|---:|---|\n",
            escape_md_cell(&self.scan_name),
            self.tolerance_m
        );
        for r in &self.rows {
            out.push_str(&format!(
                "| {} | {} | {} | {:.4} | {:.4} | {:.4} | {} | {} |\n",
                r.element_id,
                escape_md_cell(&format!("{:?}", r.category)),
                r.sample_count,
                r.mean_deviation_m,
                r.rms_deviation_m,
                r.max_deviation_m,
                r.out_of_tolerance_count,
                if r.within_tolerance { "PASS" } else { "FAIL" }
            ));
        }
        out
    }
}

// =========================================================================
// 2. Structural & MEP Fabrication Spools and Cut Lists
// =========================================================================

/// Discipline for a fabrication spool assembly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FabricationDiscipline {
    StructuralSteel,
    Piping,
    Ductwork,
    Conduit,
}

impl FabricationDiscipline {
    const fn tag(self) -> u8 {
        match self {
            Self::StructuralSteel => 0,
            Self::Piping => 1,
            Self::Ductwork => 2,
            Self::Conduit => 3,
        }
    }

    fn from_tag(tag: u8) -> Result<Self, WriteError> {
        match tag {
            0 => Ok(Self::StructuralSteel),
            1 => Ok(Self::Piping),
            2 => Ok(Self::Ductwork),
            3 => Ok(Self::Conduit),
            _ => Err(WriteError::InvalidField("fabrication_spool.discipline", format!("unknown discipline tag {tag}"))),
        }
    }
}

/// Shop/field fabrication lifecycle status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FabricationStatus {
    Detailing,
    IssuedForFab,
    InShop,
    Shipped,
    Erected,
}

impl FabricationStatus {
    const fn tag(self) -> u8 {
        match self {
            Self::Detailing => 0,
            Self::IssuedForFab => 1,
            Self::InShop => 2,
            Self::Shipped => 3,
            Self::Erected => 4,
        }
    }

    fn from_tag(tag: u8) -> Result<Self, WriteError> {
        match tag {
            0 => Ok(Self::Detailing),
            1 => Ok(Self::IssuedForFab),
            2 => Ok(Self::InShop),
            3 => Ok(Self::Shipped),
            4 => Ok(Self::Erected),
            _ => Err(WriteError::InvalidField("fabrication_spool.status", format!("unknown status tag {tag}"))),
        }
    }
}

/// Structural or MEP shop-fabrication spool assembly.
#[derive(Debug, Clone, PartialEq)]
pub struct FabricationSpoolSpec {
    pub id: u32,
    pub spool_code: String,
    pub name: String,
    pub discipline: FabricationDiscipline,
    pub status: FabricationStatus,
    pub material_grade: String,
    pub member_element_ids: Vec<u32>,
    pub shop_weld_count: u32,
    pub field_weld_count: u32,
    /// Linear unit weight (kg/m) for cut-list mass roll-up, in `(0.0, 10_000.0]`.
    pub unit_weight_kg_per_m: f64,
}

/// Individual piece entry in a fabrication cut list.
#[derive(Debug, Clone, PartialEq)]
pub struct CutListPiece {
    pub element_id: u32,
    pub category: CategoryId,
    pub cut_length_m: f64,
    pub section_width_m: f64,
    pub section_depth_m: f64,
    pub piece_mass_kg: f64,
}

/// Generated cut list for a single fabrication spool.
#[derive(Debug, Clone, PartialEq)]
pub struct FabricationCutList {
    pub spool_id: u32,
    pub spool_code: String,
    pub name: String,
    pub discipline: FabricationDiscipline,
    pub status: FabricationStatus,
    pub material_grade: String,
    pub pieces: Vec<CutListPiece>,
    pub total_length_m: f64,
    pub total_mass_kg: f64,
    pub shop_weld_count: u32,
    pub field_weld_count: u32,
}

/// Project-wide fabrication cut-list roll-up across all spools.
#[derive(Debug, Clone, PartialEq)]
pub struct FabricationCutListReport {
    pub spools: Vec<FabricationCutList>,
    pub total_pieces: usize,
    pub total_length_m: f64,
    pub total_mass_kg: f64,
    pub total_shop_welds: u64,
    pub total_field_welds: u64,
}

impl FabricationCutListReport {
    pub fn to_csv(&self) -> String {
        let mut out = String::from(
            "SpoolCode,SpoolName,Discipline,Status,MaterialGrade,ElementId,Category,CutLength_m,Width_m,Depth_m,PieceMass_kg\n",
        );
        for sp in &self.spools {
            for p in &sp.pieces {
                out.push_str(&format!(
                    "{},{},{},{},{},{},{},{:.4},{:.4},{:.4},{:.3}\n",
                    escape_csv_cell(&sp.spool_code),
                    escape_csv_cell(&sp.name),
                    escape_csv_cell(&format!("{:?}", sp.discipline)),
                    escape_csv_cell(&format!("{:?}", sp.status)),
                    escape_csv_cell(&sp.material_grade),
                    p.element_id,
                    escape_csv_cell(&format!("{:?}", p.category)),
                    p.cut_length_m,
                    p.section_width_m,
                    p.section_depth_m,
                    p.piece_mass_kg
                ));
            }
        }
        out
    }

    pub fn to_markdown(&self) -> String {
        let mut out = String::from(
            "### Fabrication Spool Cut-List Summary\n\n\
             | Spool | Discipline | Status | Grade | Pieces | Length (m) | Mass (kg) | Shop Welds | Field Welds |\n\
             |---|---|---|---|---:|---:|---:|---:|---:|\n",
        );
        for sp in &self.spools {
            out.push_str(&format!(
                "| {} | {:?} | {:?} | {} | {} | {:.3} | {:.2} | {} | {} |\n",
                escape_md_cell(&sp.spool_code),
                sp.discipline,
                sp.status,
                escape_md_cell(&sp.material_grade),
                sp.pieces.len(),
                sp.total_length_m,
                sp.total_mass_kg,
                sp.shop_weld_count,
                sp.field_weld_count
            ));
        }
        out
    }
}

// =========================================================================
// 3. Phased Demolition / Renovation Delta Schedules & Coordination Views
// =========================================================================

/// Revit 4-state Phase Status classification for an element in a target phase.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenovationPhaseStatus {
    Existing,
    NewConstruction,
    Demolished,
    Temporary,
}

/// Per-category demolition & renovation delta roll-up.
#[derive(Debug, Clone, PartialEq)]
pub struct RenovationCategoryDelta {
    pub category: String,
    pub existing_count: usize,
    pub new_count: usize,
    pub demolished_count: usize,
    pub temporary_count: usize,
    pub net_count_delta: i64,
    pub new_volume_m3: f64,
    pub demolished_volume_m3: f64,
    pub net_volume_delta_m3: f64,
}

/// Complete phased demolition / renovation delta schedule for a target phase.
#[derive(Debug, Clone, PartialEq)]
pub struct PhasedRenovationDeltaReport {
    pub target_phase_id: u32,
    pub target_phase_name: String,
    pub rows: Vec<RenovationCategoryDelta>,
    pub total_existing: usize,
    pub total_new: usize,
    pub total_demolished: usize,
    pub total_temporary: usize,
    pub total_net_count_delta: i64,
    pub total_net_volume_delta_m3: f64,
}

impl PhasedRenovationDeltaReport {
    pub fn to_csv(&self) -> String {
        let mut out = String::from(
            "Phase,Category,Existing,New,Demolished,Temporary,NetCountDelta,NewVolume_m3,DemolishedVolume_m3,NetVolumeDelta_m3\n",
        );
        for r in &self.rows {
            out.push_str(&format!(
                "{},{},{},{},{},{},{},{:.4},{:.4},{:.4}\n",
                escape_csv_cell(&self.target_phase_name),
                escape_csv_cell(&r.category),
                r.existing_count,
                r.new_count,
                r.demolished_count,
                r.temporary_count,
                r.net_count_delta,
                r.new_volume_m3,
                r.demolished_volume_m3,
                r.net_volume_delta_m3
            ));
        }
        out
    }

    pub fn to_markdown(&self) -> String {
        let mut out = format!(
            "### Phased Renovation Delta Schedule: {}\n\n\
             | Category | Existing | New | Demolished | Temporary | Net Count | Net Vol (m³) |\n\
             |---|---:|---:|---:|---:|---:|---:|\n",
            escape_md_cell(&self.target_phase_name)
        );
        for r in &self.rows {
            out.push_str(&format!(
                "| {} | {} | {} | {} | {} | {:+} | {:+.3} |\n",
                escape_md_cell(&r.category),
                r.existing_count,
                r.new_count,
                r.demolished_count,
                r.temporary_count,
                r.net_count_delta,
                r.net_volume_delta_m3
            ));
        }
        out
    }
}

/// Multi-discipline clash-free coordination view configuration.
#[derive(Debug, Clone, PartialEq)]
pub struct CoordinationViewSpec {
    pub id: u32,
    pub name: String,
    /// Backing `ViewSpec::id`.
    pub view_id: u32,
    /// Optional target `PhaseSpec::id` (active non-demolished elements in this phase).
    pub phase_id: Option<u32>,
    /// Required clearance tolerance in meters (`0.0..=2.0`).
    pub clearance_tolerance_m: f64,
    /// Disciplines/categories included in this coordination check.
    pub discipline_categories: Vec<CategoryId>,
}

/// Single cross-category clash detected inside a coordination view.
#[derive(Debug, Clone, PartialEq)]
pub struct CoordinationClashFinding {
    pub element_a: u32,
    pub category_a: CategoryId,
    pub element_b: u32,
    pub category_b: CategoryId,
    pub overlap_volume_m3: f64,
    pub centroid_m: [f64; 3],
}

/// Result of evaluating a [`CoordinationViewSpec`] for clash-free clearance.
#[derive(Debug, Clone, PartialEq)]
pub struct CoordinationViewReport {
    pub coord_view_id: u32,
    pub name: String,
    pub view_id: u32,
    pub checked_elements: usize,
    pub clearance_tolerance_m: f64,
    pub findings: Vec<CoordinationClashFinding>,
    pub clash_free: bool,
}

impl CoordinationViewReport {
    pub fn to_markdown(&self) -> String {
        let mut out = format!(
            "### Coordination View Check: {} (Tolerance: {:.3} m — {})\n\n",
            escape_md_cell(&self.name),
            self.clearance_tolerance_m,
            if self.clash_free { "CLASH-FREE" } else { "CLASHES DETECTED" }
        );
        if self.findings.is_empty() {
            out.push_str("No cross-category clashes detected.\n");
        } else {
            out.push_str("| Elem A | Cat A | Elem B | Cat B | Overlap (m³) |\n|---:|---|---:|---|---:|\n");
            for f in &self.findings {
                out.push_str(&format!(
                    "| {} | {:?} | {} | {:?} | {:.5} |\n",
                    f.element_a, f.category_a, f.element_b, f.category_b, f.overlap_volume_m3
                ));
            }
        }
        out
    }
}

// =========================================================================
// 4. Lossless Catalog & Validation (`/Global/FabricationScanCatalog`, `RCFS` v1)
// =========================================================================

/// Lossless Phase 15 catalog stored in `/Global/FabricationScanCatalog` (`RCFS` v1).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FabricationScanCatalog {
    pub point_clouds: Vec<PointCloudScanSpec>,
    pub fabrication_spools: Vec<FabricationSpoolSpec>,
    pub coordination_views: Vec<CoordinationViewSpec>,
}

impl FabricationScanCatalog {
    pub fn is_empty(&self) -> bool {
        self.point_clouds.is_empty() && self.fabrication_spools.is_empty() && self.coordination_views.is_empty()
    }
}

fn validate_point_cloud_scan(pc: &PointCloudScanSpec) -> Result<(), WriteError> {
    check_elem_id("point_cloud.id", pc.id)?;
    check_clean_nonempty("point_cloud.name", &pc.name)?;
    check_safe_rel_path("point_cloud.source_path", &pc.source_path, pc.format.allowed_extensions())?;
    pc.registration.validate()?;
    if !pc.voxel_size_m.is_finite() || pc.voxel_size_m <= 0.01 || pc.voxel_size_m > 10.0 {
        return Err(WriteError::InvalidField(
            "point_cloud.voxel_size_m",
            format!("voxel size {} must be finite in (0.01, 10.0]", pc.voxel_size_m),
        ));
    }
    if pc.samples.is_empty() || pc.samples.len() > MAX_POINTS_PER_SCAN {
        return Err(WriteError::InvalidField(
            "point_cloud.samples",
            format!("sample count {} must be in 1..={MAX_POINTS_PER_SCAN}", pc.samples.len()),
        ));
    }
    for (idx, s) in pc.samples.iter().enumerate() {
        if !s.position_m.iter().all(|v| v.is_finite()) {
            return Err(WriteError::InvalidField("point_cloud.samples", format!("sample {idx} has non-finite coordinate")));
        }
    }
    Ok(())
}

/// Validate semantic invariants of a standalone [`FabricationScanCatalog`].
pub fn validate_fabrication_scan_catalog(cat: &FabricationScanCatalog) -> Result<(), WriteError> {
    if cat.point_clouds.len() > MAX_POINT_CLOUDS {
        return Err(WriteError::InvalidField(
            "fabrication_scan_catalog.point_clouds",
            format!("count {} exceeds max {MAX_POINT_CLOUDS}", cat.point_clouds.len()),
        ));
    }
    if cat.fabrication_spools.len() > MAX_FABRICATION_SPOOLS {
        return Err(WriteError::InvalidField(
            "fabrication_scan_catalog.fabrication_spools",
            format!("count {} exceeds max {MAX_FABRICATION_SPOOLS}", cat.fabrication_spools.len()),
        ));
    }
    if cat.coordination_views.len() > MAX_COORDINATION_VIEWS {
        return Err(WriteError::InvalidField(
            "fabrication_scan_catalog.coordination_views",
            format!("count {} exceeds max {MAX_COORDINATION_VIEWS}", cat.coordination_views.len()),
        ));
    }

    let mut seen_ids = BTreeSet::new();
    for pc in &cat.point_clouds {
        validate_point_cloud_scan(pc)?;
        if !seen_ids.insert(pc.id) {
            return Err(WriteError::DuplicateElementId(pc.id));
        }
    }

    let mut seen_codes = BTreeSet::new();
    for sp in &cat.fabrication_spools {
        check_elem_id("fabrication_spool.id", sp.id)?;
        if !seen_ids.insert(sp.id) {
            return Err(WriteError::DuplicateElementId(sp.id));
        }
        check_clean_nonempty("fabrication_spool.spool_code", &sp.spool_code)?;
        if !seen_codes.insert(sp.spool_code.as_str()) {
            return Err(WriteError::InvalidField("fabrication_spool.spool_code", format!("duplicate spool code `{}`", sp.spool_code)));
        }
        check_clean_nonempty("fabrication_spool.name", &sp.name)?;
        check_clean_nonempty("fabrication_spool.material_grade", &sp.material_grade)?;
        if !sp.unit_weight_kg_per_m.is_finite() || sp.unit_weight_kg_per_m <= 0.0 || sp.unit_weight_kg_per_m > 10_000.0 {
            return Err(WriteError::InvalidField(
                "fabrication_spool.unit_weight_kg_per_m",
                format!("unit weight {} must be finite in (0.0, 10000.0]", sp.unit_weight_kg_per_m),
            ));
        }
        if sp.member_element_ids.is_empty() || sp.member_element_ids.len() > MAX_MEMBERS_PER_SPOOL {
            return Err(WriteError::InvalidField(
                "fabrication_spool.member_element_ids",
                format!("member count {} must be in 1..={MAX_MEMBERS_PER_SPOOL}", sp.member_element_ids.len()),
            ));
        }
        let mut seen_members = BTreeSet::new();
        for &mid in &sp.member_element_ids {
            check_elem_id("fabrication_spool.member_element_ids", mid)?;
            if !seen_members.insert(mid) {
                return Err(WriteError::InvalidField("fabrication_spool.member_element_ids", format!("duplicate member element id {mid}")));
            }
        }
    }

    for cv in &cat.coordination_views {
        check_elem_id("coordination_view.id", cv.id)?;
        if !seen_ids.insert(cv.id) {
            return Err(WriteError::DuplicateElementId(cv.id));
        }
        check_clean_nonempty("coordination_view.name", &cv.name)?;
        check_elem_id("coordination_view.view_id", cv.view_id)?;
        if let Some(pid) = cv.phase_id {
            check_elem_id("coordination_view.phase_id", pid)?;
        }
        if !cv.clearance_tolerance_m.is_finite() || !(0.0..=2.0).contains(&cv.clearance_tolerance_m) {
            return Err(WriteError::InvalidField(
                "coordination_view.clearance_tolerance_m",
                format!("clearance tolerance {} must be finite in [0.0, 2.0]", cv.clearance_tolerance_m),
            ));
        }
        if cv.discipline_categories.is_empty() || cv.discipline_categories.len() > MAX_CATEGORIES_PER_COORD_VIEW {
            return Err(WriteError::InvalidField(
                "coordination_view.discipline_categories",
                format!("category count {} must be in 1..={MAX_CATEGORIES_PER_COORD_VIEW}", cv.discipline_categories.len()),
            ));
        }
        let mut seen_cats = BTreeSet::new();
        for &cat_id in &cv.discipline_categories {
            if !seen_cats.insert(cat_id.as_i64()) {
                return Err(WriteError::InvalidField(
                    "coordination_view.discipline_categories",
                    format!("duplicate category {:?}", cat_id),
                ));
            }
        }
    }

    Ok(())
}

// =========================================================================
// 5. RvtWriter Phase 15 Integration & Live Analyzers
// =========================================================================

fn element_aabb_m(elem: &crate::ElementSpec) -> ([f64; 3], [f64; 3]) {
    let min_m = [elem.bbox.min[0] * METERS_PER_FOOT, elem.bbox.min[1] * METERS_PER_FOOT, elem.bbox.min[2] * METERS_PER_FOOT];
    let max_m = [elem.bbox.max[0] * METERS_PER_FOOT, elem.bbox.max[1] * METERS_PER_FOOT, elem.bbox.max[2] * METERS_PER_FOOT];
    (min_m, max_m)
}

/// Unsigned distance from point `p` to the surface boundary of axis-aligned box `[min, max]`.
fn point_to_aabb_surface_distance_m(p: [f64; 3], min: [f64; 3], max: [f64; 3]) -> f64 {
    let mut sq = 0.0;
    let mut inside = true;
    for k in 0..3 {
        if p[k] < min[k] {
            let d = min[k] - p[k];
            sq += d * d;
            inside = false;
        } else if p[k] > max[k] {
            let d = p[k] - max[k];
            sq += d * d;
            inside = false;
        }
    }
    if !inside {
        return sq.sqrt();
    }
    // Point is inside the AABB: distance to the nearest boundary face.
    let mut nearest = f64::INFINITY;
    for k in 0..3 {
        nearest = nearest.min((p[k] - min[k]).abs()).min((max[k] - p[k]).abs());
    }
    nearest
}

impl RvtWriter {
    /// Register a Scan-to-BIM point cloud (`E57` / `LAS 1.4`) in the project.
    pub fn add_point_cloud_scan(&mut self, scan: PointCloudScanSpec) -> &mut Self {
        self.point_clouds.push(scan);
        self
    }

    /// Add a Structural or MEP fabrication spool assembly.
    pub fn add_fabrication_spool(&mut self, spool: FabricationSpoolSpec) -> &mut Self {
        self.fabrication_spools.push(spool);
        self
    }

    /// Add a multi-discipline clash-free coordination view configuration.
    pub fn add_coordination_view(&mut self, view: CoordinationViewSpec) -> &mut Self {
        self.coordination_views.push(view);
        self
    }

    /// Build the lossless Phase 15 [`FabricationScanCatalog`] if any Phase 15 items exist.
    pub fn fabrication_scan_catalog(&self) -> Option<FabricationScanCatalog> {
        let cat = FabricationScanCatalog {
            point_clouds: self.point_clouds.clone(),
            fabrication_spools: self.fabrication_spools.clone(),
            coordination_views: self.coordination_views.clone(),
        };
        if cat.is_empty() { None } else { Some(cat) }
    }

    pub(crate) fn validate_phase15(&self, ids: &mut BTreeSet<u32>) -> Result<(), WriteError> {
        if let Some(cat) = self.fabrication_scan_catalog() {
            validate_fabrication_scan_catalog(&cat)?;
        }
        let elem_ids: BTreeSet<u32> = self.elements.iter().map(|e| e.id).collect();
        let view_ids: BTreeSet<u32> = self.views.iter().map(|v| v.id).collect();
        let phase_ids: BTreeSet<u32> = self.phases.iter().map(|p| p.id).collect();

        for pc in &self.point_clouds {
            if !ids.insert(pc.id) {
                return Err(WriteError::DuplicateElementId(pc.id));
            }
        }
        for sp in &self.fabrication_spools {
            if !ids.insert(sp.id) {
                return Err(WriteError::DuplicateElementId(sp.id));
            }
            for &mid in &sp.member_element_ids {
                if !elem_ids.contains(&mid) {
                    return Err(WriteError::InvalidField(
                        "fabrication_spool.member_element_ids",
                        format!("member element id {mid} does not exist in project"),
                    ));
                }
            }
        }
        for cv in &self.coordination_views {
            if !ids.insert(cv.id) {
                return Err(WriteError::DuplicateElementId(cv.id));
            }
            if !view_ids.contains(&cv.view_id) {
                return Err(WriteError::InvalidField(
                    "coordination_view.view_id",
                    format!("view id {} does not exist in project", cv.view_id),
                ));
            }
            if let Some(pid) = cv.phase_id
                && !phase_ids.contains(&pid)
            {
                return Err(WriteError::InvalidField("coordination_view.phase_id", format!("phase id {pid} does not exist in project")));
            }
        }
        Ok(())
    }

    /// Analyze Scan-to-BIM point cloud surface deviations against placed model elements.
    pub fn analyze_scan_deviations(&self, scan_id: u32, tolerance_m: f64) -> Result<ScanDeviationReport, WriteError> {
        if !tolerance_m.is_finite() || tolerance_m <= 0.0 || tolerance_m > 10.0 {
            return Err(WriteError::InvalidField(
                "scan_deviation.tolerance_m",
                format!("tolerance {tolerance_m} must be finite in (0.0, 10.0]"),
            ));
        }
        let scan = self
            .point_clouds
            .iter()
            .find(|p| p.id == scan_id)
            .ok_or_else(|| WriteError::InvalidField("scan_id", format!("point cloud scan {scan_id} not found")))?;
        let voxel_summary = scan.build_voxel_index()?;

        let candidates: Vec<(u32, CategoryId, [f64; 3], [f64; 3])> = self
            .elements
            .iter()
            .filter(|e| e.placed)
            .map(|e| {
                let (mn, mx) = element_aabb_m(e);
                (e.id, e.category, mn, mx)
            })
            .collect();

        let assoc_radius = (tolerance_m * 10.0).max(0.5);
        let mut per_elem: BTreeMap<u32, (CategoryId, Vec<f64>)> = BTreeMap::new();
        let mut unmatched_points = 0usize;

        for s in &scan.samples {
            let wp = scan.registration.transform_point_m(s.position_m);
            let mut best: Option<(u32, CategoryId, f64)> = None;
            for &(eid, cat, mn, mx) in &candidates {
                let d = point_to_aabb_surface_distance_m(wp, mn, mx);
                if d <= assoc_radius && best.is_none_or(|(_, _, bd)| d < bd) {
                    best = Some((eid, cat, d));
                }
            }
            if let Some((eid, cat, d)) = best {
                per_elem.entry(eid).or_insert_with(|| (cat, Vec::new())).1.push(d);
            } else {
                unmatched_points += 1;
            }
        }

        let mut rows = Vec::with_capacity(per_elem.len());
        let mut total_out_of_tolerance_points = 0usize;
        for (element_id, (category, dists)) in per_elem {
            let n = dists.len();
            let sum: f64 = dists.iter().sum();
            let sum_sq: f64 = dists.iter().map(|d| d * d).sum();
            let max_dev = dists.iter().copied().fold(0.0_f64, f64::max);
            let out_tol = dists.iter().filter(|&&d| d > tolerance_m).count();
            total_out_of_tolerance_points += out_tol;
            rows.push(ScanDeviationRow {
                element_id,
                category,
                sample_count: n,
                mean_deviation_m: sum / (n as f64),
                rms_deviation_m: (sum_sq / (n as f64)).sqrt(),
                max_deviation_m: max_dev,
                out_of_tolerance_count: out_tol,
                within_tolerance: out_tol == 0,
            });
        }

        let all_within_tolerance = total_out_of_tolerance_points == 0 && !rows.is_empty();
        Ok(ScanDeviationReport {
            scan_id: scan.id,
            scan_name: scan.name.clone(),
            tolerance_m,
            voxel_summary,
            rows,
            unmatched_points,
            total_out_of_tolerance_points,
            all_within_tolerance,
        })
    }

    fn build_fabrication_cut_list(
        &self,
        spool: &FabricationSpoolSpec,
        elem_map: &BTreeMap<u32, &crate::ElementSpec>,
    ) -> Result<FabricationCutList, WriteError> {
        let mut pieces = Vec::with_capacity(spool.member_element_ids.len());
        let mut total_length_m = 0.0;
        let mut total_mass_kg = 0.0;

        for &mid in &spool.member_element_ids {
            let elem = elem_map.get(&mid).ok_or_else(|| {
                WriteError::InvalidField("fabrication_spool.member_element_ids", format!("member element id {mid} not found"))
            })?;
            let (mn, mx) = element_aabb_m(elem);
            let mut dims = [(mx[0] - mn[0]).max(0.0), (mx[1] - mn[1]).max(0.0), (mx[2] - mn[2]).max(0.0)];
            dims.sort_by(|a, b| b.total_cmp(a));
            let cut_length_m = dims[0];
            let section_width_m = dims[1];
            let section_depth_m = dims[2];
            let piece_mass_kg = cut_length_m * spool.unit_weight_kg_per_m;
            total_length_m += cut_length_m;
            total_mass_kg += piece_mass_kg;
            pieces.push(CutListPiece {
                element_id: elem.id,
                category: elem.category,
                cut_length_m,
                section_width_m,
                section_depth_m,
                piece_mass_kg,
            });
        }

        Ok(FabricationCutList {
            spool_id: spool.id,
            spool_code: spool.spool_code.clone(),
            name: spool.name.clone(),
            discipline: spool.discipline,
            status: spool.status,
            material_grade: spool.material_grade.clone(),
            pieces,
            total_length_m,
            total_mass_kg,
            shop_weld_count: spool.shop_weld_count,
            field_weld_count: spool.field_weld_count,
        })
    }

    /// Generate a deterministic fabrication cut list for a single spool.
    pub fn generate_fabrication_cut_list(&self, spool_id: u32) -> Result<FabricationCutList, WriteError> {
        let spool = self
            .fabrication_spools
            .iter()
            .find(|s| s.id == spool_id)
            .ok_or_else(|| WriteError::InvalidField("spool_id", format!("fabrication spool {spool_id} not found")))?;
        if let Some(cat) = self.fabrication_scan_catalog() {
            validate_fabrication_scan_catalog(&cat)?;
        }
        let elem_map: BTreeMap<u32, &crate::ElementSpec> = self.elements.iter().map(|e| (e.id, e)).collect();
        self.build_fabrication_cut_list(spool, &elem_map)
    }

    /// Generate a project-wide fabrication cut-list report across all spools.
    pub fn evaluate_all_fabrication_cut_lists(&self) -> Result<FabricationCutListReport, WriteError> {
        if let Some(cat) = self.fabrication_scan_catalog() {
            validate_fabrication_scan_catalog(&cat)?;
        }
        let elem_map: BTreeMap<u32, &crate::ElementSpec> = self.elements.iter().map(|e| (e.id, e)).collect();
        let mut spools = Vec::with_capacity(self.fabrication_spools.len());
        let mut total_pieces = 0usize;
        let mut total_length_m = 0.0;
        let mut total_mass_kg = 0.0;
        let mut total_shop_welds = 0u64;
        let mut total_field_welds = 0u64;

        for sp in &self.fabrication_spools {
            let cl = self.build_fabrication_cut_list(sp, &elem_map)?;
            total_pieces += cl.pieces.len();
            total_length_m += cl.total_length_m;
            total_mass_kg += cl.total_mass_kg;
            total_shop_welds += u64::from(cl.shop_weld_count);
            total_field_welds += u64::from(cl.field_weld_count);
            spools.push(cl);
        }

        Ok(FabricationCutListReport { spools, total_pieces, total_length_m, total_mass_kg, total_shop_welds, total_field_welds })
    }

    fn build_phase_maps(&self) -> (BTreeMap<u32, usize>, ElementPhaseIndexMap) {
        let phase_index: BTreeMap<u32, usize> = self.phases.iter().enumerate().map(|(idx, p)| (p.id, idx)).collect();
        let elem_phase_map: ElementPhaseIndexMap = self
            .element_phases
            .iter()
            .filter_map(|ep| {
                let c_idx = *phase_index.get(&ep.created_phase_id)?;
                let d_idx = ep.demolished_phase_id.and_then(|d| phase_index.get(&d).copied());
                Some((ep.element_id, (c_idx, d_idx)))
            })
            .collect();
        (phase_index, elem_phase_map)
    }

    /// Evaluate Revit's 4-state Phased Demolition / Renovation Delta Schedule for `target_phase_id`.
    pub fn evaluate_phased_renovation_delta(&self, target_phase_id: u32) -> Result<PhasedRenovationDeltaReport, WriteError> {
        let (phase_index, elem_phase_map) = self.build_phase_maps();
        let target_idx = *phase_index
            .get(&target_phase_id)
            .ok_or_else(|| WriteError::InvalidField("target_phase_id", format!("phase id {target_phase_id} not found")))?;
        let target_phase_name = self.phases[target_idx].name.clone();

        let mut by_cat: BTreeMap<String, RenovationCategoryDelta> = BTreeMap::new();
        for elem in self.elements.iter().filter(|e| e.placed) {
            let (c_idx, d_idx) = elem_phase_map.get(&elem.id).copied().unwrap_or((0, None));
            let status = classify_phase_status(c_idx, d_idx, target_idx);
            let Some(status) = status else { continue };

            let (mn, mx) = element_aabb_m(elem);
            let vol = (mx[0] - mn[0]).max(0.0) * (mx[1] - mn[1]).max(0.0) * (mx[2] - mn[2]).max(0.0);
            let cat_name = format!("{:?}", elem.category);
            let entry = by_cat.entry(cat_name.clone()).or_insert_with(|| RenovationCategoryDelta {
                category: cat_name,
                existing_count: 0,
                new_count: 0,
                demolished_count: 0,
                temporary_count: 0,
                net_count_delta: 0,
                new_volume_m3: 0.0,
                demolished_volume_m3: 0.0,
                net_volume_delta_m3: 0.0,
            });
            match status {
                RenovationPhaseStatus::Existing => entry.existing_count += 1,
                RenovationPhaseStatus::NewConstruction => {
                    entry.new_count += 1;
                    entry.new_volume_m3 += vol;
                }
                RenovationPhaseStatus::Demolished => {
                    entry.demolished_count += 1;
                    entry.demolished_volume_m3 += vol;
                }
                RenovationPhaseStatus::Temporary => entry.temporary_count += 1,
            }
        }

        let mut rows = Vec::with_capacity(by_cat.len());
        let mut total_existing = 0usize;
        let mut total_new = 0usize;
        let mut total_demolished = 0usize;
        let mut total_temporary = 0usize;
        let mut total_net_count_delta = 0i64;
        let mut total_net_volume_delta_m3 = 0.0;

        for mut row in by_cat.into_values() {
            row.net_count_delta = (row.new_count as i64) - (row.demolished_count as i64);
            row.net_volume_delta_m3 = row.new_volume_m3 - row.demolished_volume_m3;
            total_existing += row.existing_count;
            total_new += row.new_count;
            total_demolished += row.demolished_count;
            total_temporary += row.temporary_count;
            total_net_count_delta += row.net_count_delta;
            total_net_volume_delta_m3 += row.net_volume_delta_m3;
            rows.push(row);
        }

        Ok(PhasedRenovationDeltaReport {
            target_phase_id,
            target_phase_name,
            rows,
            total_existing,
            total_new,
            total_demolished,
            total_temporary,
            total_net_count_delta,
            total_net_volume_delta_m3,
        })
    }

    /// Evaluate a multi-discipline [`CoordinationViewSpec`] for clash-free clearance.
    pub fn evaluate_coordination_view(&self, coord_view_id: u32) -> Result<CoordinationViewReport, WriteError> {
        let cv = self
            .coordination_views
            .iter()
            .find(|c| c.id == coord_view_id)
            .ok_or_else(|| WriteError::InvalidField("coord_view_id", format!("coordination view {coord_view_id} not found")))?;
        if let Some(cat) = self.fabrication_scan_catalog() {
            validate_fabrication_scan_catalog(&cat)?;
        }

        let allowed_cats: BTreeSet<i64> = cv.discipline_categories.iter().map(|c| c.as_i64()).collect();
        let (phase_index, elem_phase_map) = self.build_phase_maps();
        let target_idx = match cv.phase_id {
            Some(pid) => Some(
                *phase_index
                    .get(&pid)
                    .ok_or_else(|| WriteError::InvalidField("coordination_view.phase_id", format!("phase id {pid} not found")))?,
            ),
            None => None,
        };

        // Hosted opening <-> host wall pairs are intentional penetrations, not clashes.
        let mut hosted_pairs: BTreeSet<(u32, u32)> = BTreeSet::new();
        for &(opening, host) in &self.hosted_opening_hosts {
            hosted_pairs.insert((opening.min(host), opening.max(host)));
        }

        let mut active: Vec<(u32, CategoryId, [f64; 3], [f64; 3])> = Vec::new();
        for elem in self.elements.iter().filter(|e| e.placed && allowed_cats.contains(&e.category.as_i64())) {
            if let Some(t_idx) = target_idx {
                let (c_idx, d_idx) = elem_phase_map.get(&elem.id).copied().unwrap_or((0, None));
                match classify_phase_status(c_idx, d_idx, t_idx) {
                    Some(RenovationPhaseStatus::Existing | RenovationPhaseStatus::NewConstruction) => {}
                    _ => continue,
                }
            }
            let (mn, mx) = element_aabb_m(elem);
            active.push((elem.id, elem.category, mn, mx));
        }

        let half_tol = cv.clearance_tolerance_m * 0.5;
        let mut findings = Vec::new();
        for i in 0..active.len() {
            for j in (i + 1)..active.len() {
                let (id_a, cat_a, mn_a, mx_a) = active[i];
                let (id_b, cat_b, mn_b, mx_b) = active[j];
                if cat_a == cat_b {
                    continue;
                }
                if hosted_pairs.contains(&(id_a.min(id_b), id_a.max(id_b))) {
                    continue;
                }
                let ox_min = (mn_a[0] - half_tol).max(mn_b[0] - half_tol);
                let ox_max = (mx_a[0] + half_tol).min(mx_b[0] + half_tol);
                let oy_min = (mn_a[1] - half_tol).max(mn_b[1] - half_tol);
                let oy_max = (mx_a[1] + half_tol).min(mx_b[1] + half_tol);
                let oz_min = (mn_a[2] - half_tol).max(mn_b[2] - half_tol);
                let oz_max = (mx_a[2] + half_tol).min(mx_b[2] + half_tol);
                let dx = ox_max - ox_min;
                let dy = oy_max - oy_min;
                let dz = oz_max - oz_min;
                if dx > 1e-6 && dy > 1e-6 && dz > 1e-6 {
                    findings.push(CoordinationClashFinding {
                        element_a: id_a,
                        category_a: cat_a,
                        element_b: id_b,
                        category_b: cat_b,
                        overlap_volume_m3: dx * dy * dz,
                        centroid_m: [(ox_min + ox_max) * 0.5, (oy_min + oy_max) * 0.5, (oz_min + oz_max) * 0.5],
                    });
                }
            }
        }

        let clash_free = findings.is_empty();
        Ok(CoordinationViewReport {
            coord_view_id: cv.id,
            name: cv.name.clone(),
            view_id: cv.view_id,
            checked_elements: active.len(),
            clearance_tolerance_m: cv.clearance_tolerance_m,
            findings,
            clash_free,
        })
    }
}

fn classify_phase_status(created_idx: usize, demolished_idx: Option<usize>, target_idx: usize) -> Option<RenovationPhaseStatus> {
    if created_idx > target_idx {
        return None;
    }
    if let Some(d_idx) = demolished_idx
        && d_idx < target_idx
    {
        return None;
    }
    match (created_idx == target_idx, demolished_idx == Some(target_idx)) {
        (false, false) => Some(RenovationPhaseStatus::Existing),
        (true, false) => Some(RenovationPhaseStatus::NewConstruction),
        (false, true) => Some(RenovationPhaseStatus::Demolished),
        (true, true) => Some(RenovationPhaseStatus::Temporary),
    }
}

// =========================================================================
// 6. Binary Codec for `/Global/FabricationScanCatalog` (`RCFS` v1)
// =========================================================================

fn push_u8(out: &mut Vec<u8>, v: u8) {
    out.push(v);
}

fn push_u16(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn push_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn push_i64(out: &mut Vec<u8>, v: i64) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn push_f64(out: &mut Vec<u8>, v: f64) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn push_str(out: &mut Vec<u8>, s: &str) -> Result<(), WriteError> {
    let bytes = s.as_bytes();
    if bytes.len() > MAX_STR_LEN {
        return Err(WriteError::InvalidField("rcfs.str", format!("string length {} exceeds max {MAX_STR_LEN}", bytes.len())));
    }
    push_u32(out, bytes.len() as u32);
    out.extend_from_slice(bytes);
    Ok(())
}

struct RcfsReader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> RcfsReader<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], WriteError> {
        if self.buf.len().saturating_sub(self.pos) < n {
            return Err(WriteError::InvalidField("rcfs", "unexpected EOF in FabricationScanCatalog".to_string()));
        }
        let slice = &self.buf[self.pos..self.pos + n];
        self.pos += n;
        Ok(slice)
    }

    fn read_u8(&mut self) -> Result<u8, WriteError> {
        Ok(self.take(1)?[0])
    }

    fn read_u16(&mut self) -> Result<u16, WriteError> {
        let mut a = [0u8; 2];
        a.copy_from_slice(self.take(2)?);
        Ok(u16::from_le_bytes(a))
    }

    fn read_u32(&mut self) -> Result<u32, WriteError> {
        let mut a = [0u8; 4];
        a.copy_from_slice(self.take(4)?);
        Ok(u32::from_le_bytes(a))
    }

    fn read_i64(&mut self) -> Result<i64, WriteError> {
        let mut a = [0u8; 8];
        a.copy_from_slice(self.take(8)?);
        Ok(i64::from_le_bytes(a))
    }

    fn read_f64(&mut self) -> Result<f64, WriteError> {
        let mut a = [0u8; 8];
        a.copy_from_slice(self.take(8)?);
        Ok(f64::from_le_bytes(a))
    }

    fn read_str(&mut self) -> Result<String, WriteError> {
        let len = self.read_u32()? as usize;
        if len > MAX_STR_LEN {
            return Err(WriteError::InvalidField("rcfs.str", format!("string length {len} exceeds max {MAX_STR_LEN}")));
        }
        let raw = self.take(len)?;
        std::str::from_utf8(raw).map(|s| s.to_string()).map_err(|e| WriteError::InvalidField("rcfs.str", format!("invalid UTF-8: {e}")))
    }
}

/// Encode a [`FabricationScanCatalog`] into gzip-compressed `RCFS` v1 bytes.
pub fn encode_fabrication_scan_catalog(cat: &FabricationScanCatalog) -> Result<Vec<u8>, WriteError> {
    validate_fabrication_scan_catalog(cat)?;
    let mut raw = Vec::new();
    raw.extend_from_slice(RCFS_MAGIC);
    push_u32(&mut raw, RCFS_VERSION);

    push_u32(&mut raw, cat.point_clouds.len() as u32);
    for pc in &cat.point_clouds {
        push_u32(&mut raw, pc.id);
        push_str(&mut raw, &pc.name)?;
        push_u8(&mut raw, pc.format.tag());
        push_str(&mut raw, &pc.source_path)?;
        for v in pc.registration.origin_m {
            push_f64(&mut raw, v);
        }
        for axis in pc.registration.axes {
            for v in axis {
                push_f64(&mut raw, v);
            }
        }
        push_f64(&mut raw, pc.voxel_size_m);
        push_u32(&mut raw, pc.samples.len() as u32);
        for s in &pc.samples {
            for v in s.position_m {
                push_f64(&mut raw, v);
            }
            push_u16(&mut raw, s.intensity);
            push_u8(&mut raw, s.classification);
        }
    }

    push_u32(&mut raw, cat.fabrication_spools.len() as u32);
    for sp in &cat.fabrication_spools {
        push_u32(&mut raw, sp.id);
        push_str(&mut raw, &sp.spool_code)?;
        push_str(&mut raw, &sp.name)?;
        push_u8(&mut raw, sp.discipline.tag());
        push_u8(&mut raw, sp.status.tag());
        push_str(&mut raw, &sp.material_grade)?;
        push_u32(&mut raw, sp.member_element_ids.len() as u32);
        for &mid in &sp.member_element_ids {
            push_u32(&mut raw, mid);
        }
        push_u32(&mut raw, sp.shop_weld_count);
        push_u32(&mut raw, sp.field_weld_count);
        push_f64(&mut raw, sp.unit_weight_kg_per_m);
    }

    push_u32(&mut raw, cat.coordination_views.len() as u32);
    for cv in &cat.coordination_views {
        push_u32(&mut raw, cv.id);
        push_str(&mut raw, &cv.name)?;
        push_u32(&mut raw, cv.view_id);
        match cv.phase_id {
            Some(pid) => {
                push_u8(&mut raw, 1);
                push_u32(&mut raw, pid);
            }
            None => push_u8(&mut raw, 0),
        }
        push_f64(&mut raw, cv.clearance_tolerance_m);
        push_u32(&mut raw, cv.discipline_categories.len() as u32);
        for &c in &cv.discipline_categories {
            push_i64(&mut raw, c.as_i64());
        }
    }

    if raw.len() > MAX_FABRICATION_SCAN_CATALOG_DECOMPRESSED_BYTES {
        return Err(WriteError::InvalidField(
            "rcfs",
            format!("decompressed FabricationScanCatalog size {} exceeds max {MAX_FABRICATION_SCAN_CATALOG_DECOMPRESSED_BYTES}", raw.len()),
        ));
    }
    gzip(&raw)
}

/// Decode gzip-compressed `RCFS` v1 bytes into a validated [`FabricationScanCatalog`].
pub fn decode_fabrication_scan_catalog(gz_bytes: &[u8]) -> Result<FabricationScanCatalog, WriteError> {
    let mut dec = GzDecoder::new(gz_bytes).take((MAX_FABRICATION_SCAN_CATALOG_DECOMPRESSED_BYTES + 1) as u64);
    let mut raw = Vec::new();
    dec.read_to_end(&mut raw)?;
    if raw.len() > MAX_FABRICATION_SCAN_CATALOG_DECOMPRESSED_BYTES {
        return Err(WriteError::InvalidField(
            "rcfs",
            format!("FabricationScanCatalog exceeds max {MAX_FABRICATION_SCAN_CATALOG_DECOMPRESSED_BYTES} bytes"),
        ));
    }

    let mut r = RcfsReader::new(&raw);
    let magic = r.take(4)?;
    if magic != RCFS_MAGIC {
        return Err(WriteError::InvalidField("rcfs", "invalid RCFS magic header".to_string()));
    }
    let version = r.read_u32()?;
    if version != RCFS_VERSION {
        return Err(WriteError::InvalidField("rcfs", format!("unsupported RCFS version {version}")));
    }

    let pc_count = r.read_u32()? as usize;
    if pc_count > MAX_POINT_CLOUDS {
        return Err(WriteError::InvalidField("rcfs.point_clouds", format!("count {pc_count} exceeds max {MAX_POINT_CLOUDS}")));
    }
    let mut point_clouds = Vec::with_capacity(pc_count);
    for _ in 0..pc_count {
        let id = r.read_u32()?;
        let name = r.read_str()?;
        let format = PointCloudFormat::from_tag(r.read_u8()?)?;
        let source_path = r.read_str()?;
        let origin_m = [r.read_f64()?, r.read_f64()?, r.read_f64()?];
        let axes = [
            [r.read_f64()?, r.read_f64()?, r.read_f64()?],
            [r.read_f64()?, r.read_f64()?, r.read_f64()?],
            [r.read_f64()?, r.read_f64()?, r.read_f64()?],
        ];
        let voxel_size_m = r.read_f64()?;
        let s_count = r.read_u32()? as usize;
        if s_count > MAX_POINTS_PER_SCAN {
            return Err(WriteError::InvalidField("rcfs.samples", format!("count {s_count} exceeds max {MAX_POINTS_PER_SCAN}")));
        }
        let mut samples = Vec::with_capacity(s_count);
        for _ in 0..s_count {
            let position_m = [r.read_f64()?, r.read_f64()?, r.read_f64()?];
            let intensity = r.read_u16()?;
            let classification = r.read_u8()?;
            samples.push(PointCloudSample { position_m, intensity, classification });
        }
        point_clouds.push(PointCloudScanSpec {
            id,
            name,
            format,
            source_path,
            registration: Transform3D { origin_m, axes },
            voxel_size_m,
            samples,
        });
    }

    let sp_count = r.read_u32()? as usize;
    if sp_count > MAX_FABRICATION_SPOOLS {
        return Err(WriteError::InvalidField("rcfs.fabrication_spools", format!("count {sp_count} exceeds max {MAX_FABRICATION_SPOOLS}")));
    }
    let mut fabrication_spools = Vec::with_capacity(sp_count);
    for _ in 0..sp_count {
        let id = r.read_u32()?;
        let spool_code = r.read_str()?;
        let name = r.read_str()?;
        let discipline = FabricationDiscipline::from_tag(r.read_u8()?)?;
        let status = FabricationStatus::from_tag(r.read_u8()?)?;
        let material_grade = r.read_str()?;
        let m_count = r.read_u32()? as usize;
        if m_count > MAX_MEMBERS_PER_SPOOL {
            return Err(WriteError::InvalidField(
                "rcfs.member_element_ids",
                format!("count {m_count} exceeds max {MAX_MEMBERS_PER_SPOOL}"),
            ));
        }
        let mut member_element_ids = Vec::with_capacity(m_count);
        for _ in 0..m_count {
            member_element_ids.push(r.read_u32()?);
        }
        let shop_weld_count = r.read_u32()?;
        let field_weld_count = r.read_u32()?;
        let unit_weight_kg_per_m = r.read_f64()?;
        fabrication_spools.push(FabricationSpoolSpec {
            id,
            spool_code,
            name,
            discipline,
            status,
            material_grade,
            member_element_ids,
            shop_weld_count,
            field_weld_count,
            unit_weight_kg_per_m,
        });
    }

    let cv_count = r.read_u32()? as usize;
    if cv_count > MAX_COORDINATION_VIEWS {
        return Err(WriteError::InvalidField("rcfs.coordination_views", format!("count {cv_count} exceeds max {MAX_COORDINATION_VIEWS}")));
    }
    let mut coordination_views = Vec::with_capacity(cv_count);
    for _ in 0..cv_count {
        let id = r.read_u32()?;
        let name = r.read_str()?;
        let view_id = r.read_u32()?;
        let phase_id = match r.read_u8()? {
            0 => None,
            1 => Some(r.read_u32()?),
            other => {
                return Err(WriteError::InvalidField("rcfs.phase_id", format!("invalid option tag {other}")));
            }
        };
        let clearance_tolerance_m = r.read_f64()?;
        let c_count = r.read_u32()? as usize;
        if c_count > MAX_CATEGORIES_PER_COORD_VIEW {
            return Err(WriteError::InvalidField(
                "rcfs.discipline_categories",
                format!("count {c_count} exceeds max {MAX_CATEGORIES_PER_COORD_VIEW}"),
            ));
        }
        let mut discipline_categories = Vec::with_capacity(c_count);
        for _ in 0..c_count {
            discipline_categories.push(CategoryId::from_i64(r.read_i64()?));
        }
        coordination_views.push(CoordinationViewSpec { id, name, view_id, phase_id, clearance_tolerance_m, discipline_categories });
    }

    if r.pos != raw.len() {
        return Err(WriteError::InvalidField("rcfs", format!("trailing {} bytes in FabricationScanCatalog", raw.len() - r.pos)));
    }

    let cat = FabricationScanCatalog { point_clouds, fabrication_spools, coordination_views };
    validate_fabrication_scan_catalog(&cat)?;
    Ok(cat)
}
