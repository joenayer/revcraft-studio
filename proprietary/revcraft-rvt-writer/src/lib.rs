//! Clean-room pure-Rust `.rvt` project and `.rfa` family binary container writer.
//!
//! Produces valid MS-CFB (OLE2 Compound File Binary) containers containing:
//! - `/BasicFileInfo` (binary head + UTF-16LE `Key: value` metadata lines)
//! - `/Formats/Latest` (paged gzip class schema table)
//! - `/Global/ElemTable` (paged global element ID table)
//! - `/Global/FamilyGeometryCatalog` (paged gzip `RCFG` v1 3D family geometry catalog, Phase 8)
//! - `/Global/AnnotationScheduleCatalog` (paged gzip `RCAS` v1 schedules, tags & dimensions, Phase 9)
//! - `/Global/SiteRebarLinkCatalog` (paged gzip `RCSR` v1 rebar, site toposurface, design options, coordinates & links, Phase 10)
//! - `/Global/DetailRevisionCatalog` (paged gzip `RCDR` v1 view templates, filters, filled regions, detail lines, keynotes & revisions, Phase 11)
//! - `/Global/EngineeringFamilyCatalog` (paged gzip `RCEF` v1 parametric family formulas/constraints, MEP hydraulics & panel schedules, structural analytical model/loads & native titleblocks, Phase 12)
//! - `/Global/BuildingPerformanceCatalog` (paged gzip `RCBP` v1 energy/gbXML spaces & HVAC zones, areas/color-fill/egress, model groups & assemblies, 2D detail components & steel connections, Phase 13)
//! - `/Global/InterchangeQtoCatalog` (paged gzip `RCIQ` v1 4D CPM construction sequencing & 5D QTO cost takeoff, plus live IFC4 STEP, COBie 2.4, SVG 1.1 sheet & DXF R12 plan exporters, Phase 14)
//! - `/Global/FabricationScanCatalog` (paged gzip `RCFS` v1 Scan-to-BIM E57/LAS point clouds, structural/MEP fabrication spools & cut lists, phased demolition/renovation deltas & clash-free coordination views, Phase 15)
//! - `/Partitions/21+` (paged gzip partitions with 64-bit [2024+] or 32-bit [<=2023] records & native `GElement` 3D meshes)
//! - `/RevitPreview4.0` (clean-room generated PNG thumbnail)
//! - `/TransmissionData` (clean-room UTF-16LE XML manifest)
//!
//! Zero Autodesk templates, families, icons, or proprietary code are bundled or copied.

#![forbid(unsafe_code)]

pub mod phase10;
pub mod phase11;
pub mod phase12;
pub mod phase13;
pub mod phase14;
pub mod phase15;
pub mod phase16;
pub mod phase2;
pub mod phase3;
pub mod phase4;
pub mod phase5;
pub mod phase6;
pub mod phase7;
pub mod phase8;
pub mod phase9;
pub use phase2::{
    FamilyTypeSpec, ParameterEntry, ParameterGroup, ParameterValue, PartAtomSpec, SolidPrimitive, decode_global_history,
    decode_parameter_set, decode_partition_table, format_ms_dtyp_guid, format_revit_unique_id, parse_uuid_to_ms_dtyp, unpage_cfb_stream,
};
pub use phase3::{
    CompoundLayerSpec, CompoundTypeData, FamilyTypeCatalog, GeometryBody, GeometryEntry, LayerFunction, ProjectAtomSpec, RoomIdentitySpec,
    TypeCatalogColumn, TypeCatalogParamType, TypeCatalogRow, WallCurve, WallGeometrySpec, WallOrientationSpec, decode_geometry_table,
    decode_type_catalog_csv, decode_type_catalog_stream, encode_geometry_table, encode_project_information_zip, encode_type_catalog_stream,
};
pub use phase4::{
    BeamSpec, ColumnSpec, FoundationSpec, HostedOpeningSpec, OpeningKind, SketchLineSpec, SketchedSlabSpec, SlabKind, SymbolNameSpec,
};
pub use phase5::{DuctSpec, ModelExportOptions, ModelExportReport, PipeSpec, export_model_to_rvt};
pub use phase6::{
    CurtainWallIds, CurtainWallSpec, ExtrudedRoofSpec, MepFittingKind, MepFittingSpec, RailingSpec, StairPartSpec, StairSpec,
};
pub use phase7::{
    DatumViewCatalog, ElementPhaseSpec, GridCurve, GridSpec, MepSystemClassification, MepSystemDomain, MepSystemEdgeSpec, MepSystemGraph,
    MepSystemSpec, MepSystemTopologyReport, MepSystemTypeSpec, PhaseSpec, SheetSpec, ViewDiscipline, ViewKind, ViewSpec,
    ViewportPlacementSpec, analyze_mep_system_topology, category_compatible_with_domain, decode_datum_view_catalog,
    decode_mep_system_graph,
};
pub use phase8::{
    DirectGeometryElementSpec, FamilyGeometryCatalog, FamilyGeometrySymbolSpec, FamilyMeshPartSpec, NestedInstanceSpec,
    PlacedFamilyGeometrySpec, Transform3D, decode_family_geometry_catalog, encode_family_geometry_catalog,
};
pub use phase9::{
    AnnotationScheduleCatalog, AnnotationTagSpec, DimensionKind, DimensionReferenceSpec, DimensionSegmentSpec, DimensionSpec,
    EvaluatedSchedule, MAX_ANNOTATION_SCHEDULE_CATALOG_DECOMPRESSED_BYTES, ScheduleAggregate, ScheduleFieldSpec, ScheduleFilterOp,
    ScheduleFilterSpec, ScheduleSortSpec, ScheduleSpec, TagLeaderStyle, TagOrientation, decode_annotation_schedule_catalog,
    encode_annotation_schedule_catalog, tag_category_compatible_with_host, validate_annotation_schedule_catalog,
};
pub use phase10::{
    BuildingPadSpec, DesignOptionSetSpec, DesignOptionSpec, ElementDesignOptionSpec, LinkPositioning,
    MAX_SITE_REBAR_LINK_CATALOG_DECOMPRESSED_BYTES, ProjectCoordinatesSpec, RebarBarTypeSpec, RebarHookSpec, RebarLayoutRule, RebarSpec,
    RvtLinkSpec, SiteRebarLinkCatalog, ToposurfaceSpec, compute_pad_cut_fill_m3, decode_site_rebar_link_catalog,
    encode_site_rebar_link_catalog, rebar_host_category_supported, validate_site_rebar_link_catalog,
};
pub use phase11::{
    CategoryGraphicOverrideSpec, DetailLevel, DetailLineSpec, DetailLineStyle, DetailRevisionCatalog, EffectiveElementGraphics,
    FillPatternKind, FilledRegionSpec, GraphicOverrideSpec, KeynoteEntrySpec, KeynoteNumbering, KeynoteTagSpec,
    MAX_DETAIL_REVISION_CATALOG_DECOMPRESSED_BYTES, RevisionCloudSpec, RevisionNumberType, RevisionSpec, SheetRevisionRow,
    SheetRevisionSchedule, ViewFilterRuleOp, ViewFilterRuleSpec, ViewFilterSpec, ViewTemplateSpec, VisualStyle,
    decode_detail_revision_catalog, encode_detail_revision_catalog, validate_detail_revision_catalog,
};
pub use phase12::{
    AnalyticalMemberSpec, AnalyticalNodeSpec, BoundarySupportKind, ConstraintCheckResult, DrawingList, DrawingListRow,
    ElectricalCircuitLoadSpec, ElectricalCircuitRow, ElectricalPanelSchedule, EndReleaseKind, EngineeringFamilyCatalog,
    FamilyConstraintKind, FamilyConstraintSpec, FamilyFormulaEvaluation, FamilyFormulaSpec, LoadCaseCategory, LoadCaseResultant,
    LoadCaseSpec, MAX_ENGINEERING_FAMILY_CATALOG_DECOMPRESSED_BYTES, MepFittingHydraulicKind, MepFittingHydraulicSpec, MepHydraulicSummary,
    PaperSizeSpec, StructuralLoadKind, StructuralLoadSpec, StructuralLoadSummary, TitleBlockSpec, decode_engineering_family_catalog,
    encode_engineering_family_catalog, validate_engineering_family_catalog,
};
pub use phase13::{
    AreaEgressRow, AreaSchemeKind, AreaSchemeSpec, AreaSpec, AssemblySpec, BoltGrade, BuildingPerformanceCatalog, ColorFillSchemeSpec,
    ColorFillSwatchSpec, DetailComponentSpec, EnergyPerformanceReport, EnergySpaceSpec, EnvelopeSurfaceKind, HvacServiceKind, HvacZoneSpec,
    LifeSafetyEgressReport, MAX_BUILDING_PERFORMANCE_CATALOG_DECOMPRESSED_BYTES, ModelGroupInstanceSpec, ModelGroupTypeSpec,
    OccupancyGroup, SpaceConditionKind, SpaceEnergySummary, SteelConnectionCheckRow, SteelConnectionKind, SteelConnectionReport,
    StructuralConnectionSpec, ThermalEnvelopeSurfaceSpec, ZoneEnergySummary, decode_building_performance_catalog,
    encode_building_performance_catalog, validate_building_performance_catalog,
};
pub use phase14::{
    Cobie24Bundle, CostRateSpec, CpmTaskRow, Ifc4ExportResult, InterchangeQtoCatalog, MAX_INTERCHANGE_QTO_CATALOG_DECOMPRESSED_BYTES,
    Project4D5DReport, QtoCostLineItem, QtoUnit, ScheduleTask4DSpec, decode_interchange_qto_catalog, deterministic_ifc_guid,
    encode_interchange_qto_catalog, validate_interchange_qto_catalog,
};
pub use phase15::{
    CoordinationClashFinding, CoordinationViewReport, CoordinationViewSpec, CutListPiece, FabricationCutList, FabricationCutListReport,
    FabricationDiscipline, FabricationScanCatalog, FabricationSpoolSpec, FabricationStatus,
    MAX_FABRICATION_SCAN_CATALOG_DECOMPRESSED_BYTES, PhasedRenovationDeltaReport, PointCloudFormat, PointCloudSample, PointCloudScanSpec,
    RenovationCategoryDelta, RenovationPhaseStatus, ScanDeviationReport, ScanDeviationRow, VoxelIndexSummary,
    decode_fabrication_scan_catalog, encode_fabrication_scan_catalog, validate_fabrication_scan_catalog,
};
pub use phase16::{
    ElementTransformRecord, Ifc4RevCraftElementMeta, MAX_ARC_SAGITTA_M, MAX_CANTILEVER_M, MAX_IFC4_METADATA_BYTES, MAX_SLOPE_DEG,
    MAX_TRANSFORM_CATALOG_DECOMPRESSED_BYTES, RvtRoundTripElement, RvtRoundTripModel, decode_element_transform_catalog,
    encode_element_transform_catalog, extract_ifc4_revcraft_metadata, read_rvt_roundtrip, tessellate_cantilevered_slab_m,
    tessellate_curved_wall_m, tessellate_sloped_element_m, triangles_to_trimesh,
};

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io::{Cursor, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use flate2::{Compression, Crc, write::DeflateEncoder, write::ZlibEncoder};

static TEMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Meters-to-feet conversion factor (`1 ft = 0.3048 m`).
pub const METERS_PER_FOOT: f64 = 0.3048;

/// Revit paged-stream payload and stored chunk sizes.
pub const PAGE_PAYLOAD: usize = 32_768;
pub const PAGE_STORED: usize = 32_784;

const OUTLINE_TAG: u16 = 12;
const PARENTS_TAG: u16 = 13;
const HEADER_TAG: u16 = 14;
const PLANE_TAG: u16 = 15;
const MATERIAL_TAG: u16 = 18;

const KIND_PLACED: u32 = 0xffff_ef7f;
const KIND_SYMBOL: u32 = 0xffff_8000;
const KIND_TYPE: u32 = 0xffff_8080;
const KIND_MATERIAL: u32 = 0xffff_8020;

/// Built-in Revit category IDs (signed 64-bit).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CategoryId {
    Level,
    Wall,
    Door,
    Window,
    Floor,
    Ceiling,
    Roof,
    SketchLines,
    Column,
    StructuralColumn,
    Room,
    Beam,
    StructuralFoundation,
    Duct,
    CableTray,
    Pipe,
    CurtainPanel,
    CurtainWallMullion,
    Stair,
    StairRun,
    StairLanding,
    StairSupport,
    Railing,
    PipeFitting,
    DuctFitting,
    CableTrayFitting,
    AirTerminal,
    Sprinkler,
    MechanicalEquipment,
    ElectricalEquipment,
    PlumbingFixture,
    Grid,
    Phase,
    View,
    Sheet,
    Viewport,
    DuctSystem,
    PipingSystem,
    ElectricalCircuit,
    Material,
    GenericModel,
    Furniture,
    Casework,
    LightingFixture,
    Schedule,
    Dimension,
    WallTag,
    DoorTag,
    WindowTag,
    RoomTag,
    FurnitureTag,
    GenericModelTag,
    DuctTag,
    PipeTag,
    Rebar,
    Topography,
    BuildingPad,
    DesignOptionSet,
    DesignOption,
    ProjectBasePoint,
    SharedBasePoint,
    RvtLink,
    DetailLine,
    FilledRegion,
    MaskingRegion,
    DetailComponent,
    KeynoteTag,
    Revision,
    RevisionCloud,
    RevisionCloudTag,
    AnalyticalMember,
    AnalyticalNode,
    BoundaryCondition,
    LoadCase,
    StructuralLoad,
    TitleBlock,
    MepSpace,
    HvacZone,
    Area,
    AreaScheme,
    ModelGroup,
    Assembly,
    StructuralConnection,
    PointCloud,
    FabricationPipework,
    FabricationDuctwork,
    Custom(i64),
}

impl CategoryId {
    pub const fn as_i64(self) -> i64 {
        match self {
            Self::Level => -2_000_240,
            Self::Wall => -2_000_011,
            Self::Door => -2_000_023,
            Self::Window => -2_000_014,
            Self::Floor => -2_000_032,
            Self::Ceiling => -2_000_038,
            Self::Roof => -2_000_035,
            Self::SketchLines => -2_000_045,
            Self::Column => -2_000_100,
            Self::StructuralColumn => -2_001_330,
            Self::Room => -2_000_160,
            Self::Beam => -2_001_320,
            Self::StructuralFoundation => -2_001_300,
            Self::Duct => -2_008_000,
            Self::CableTray => -2_008_130,
            Self::Pipe => -2_008_044,
            Self::CurtainPanel => -2_000_170,
            Self::CurtainWallMullion => -2_000_171,
            Self::Stair => -2_000_120,
            Self::StairRun => -2_000_919,
            Self::StairLanding => -2_000_920,
            Self::StairSupport => -2_000_123,
            Self::Railing => -2_000_126,
            Self::PipeFitting => -2_008_049,
            Self::DuctFitting => -2_008_010,
            Self::CableTrayFitting => -2_008_126,
            Self::AirTerminal => -2_008_013,
            Self::Sprinkler => -2_008_099,
            Self::MechanicalEquipment => -2_001_140,
            Self::ElectricalEquipment => -2_001_040,
            Self::PlumbingFixture => -2_001_160,
            Self::Grid => -2_000_220,
            Self::Phase => -2_000_112,
            Self::View => -2_000_279,
            Self::Sheet => -2_003_100,
            Self::Viewport => -2_000_510,
            Self::DuctSystem => -2_008_015,
            Self::PipingSystem => -2_008_043,
            Self::ElectricalCircuit => -2_008_037,
            Self::Material => -2_000_700,
            Self::GenericModel => -2_000_151,
            Self::Furniture => -2_000_080,
            Self::Casework => -2_001_000,
            Self::LightingFixture => -2_001_120,
            Self::Schedule => -2_000_573,
            Self::Dimension => -2_000_260,
            Self::WallTag => -2_005_011,
            Self::DoorTag => -2_000_460,
            Self::WindowTag => -2_000_450,
            Self::RoomTag => -2_000_480,
            Self::FurnitureTag => -2_005_006,
            Self::GenericModelTag => -2_005_013,
            Self::DuctTag => -2_008_003,
            Self::PipeTag => -2_008_047,
            Self::Rebar => -2_009_000,
            Self::Topography => -2_001_340,
            Self::BuildingPad => -2_001_263,
            Self::DesignOptionSet => -2_006_112,
            Self::DesignOption => -2_006_114,
            Self::ProjectBasePoint => -2_001_271,
            Self::SharedBasePoint => -2_001_272,
            Self::RvtLink => -2_001_352,
            Self::DetailLine => -2_000_051,
            Self::FilledRegion => -2_000_190,
            Self::MaskingRegion => -2_000_194,
            Self::DetailComponent => -2_002_000,
            Self::KeynoteTag => -2_005_029,
            Self::Revision => -2_006_070,
            Self::RevisionCloud => -2_006_060,
            Self::RevisionCloudTag => -2_006_080,
            Self::AnalyticalMember => -2_009_600,
            Self::AnalyticalNode => -2_009_601,
            Self::BoundaryCondition => -2_009_602,
            Self::LoadCase => -2_009_603,
            Self::StructuralLoad => -2_009_604,
            Self::TitleBlock => -2_000_280,
            Self::MepSpace => -2_003_600,
            Self::HvacZone => -2_008_107,
            Self::Area => -2_003_200,
            Self::AreaScheme => -2_003_201,
            Self::ModelGroup => -2_000_095,
            Self::Assembly => -2_000_267,
            Self::StructuralConnection => -2_009_030,
            Self::PointCloud => -2_006_110,
            Self::FabricationPipework => -2_008_208,
            Self::FabricationDuctwork => -2_008_203,
            Self::Custom(id) => id,
        }
    }

    pub const fn from_i64(raw: i64) -> Self {
        match raw {
            -2_000_240 => Self::Level,
            -2_000_011 => Self::Wall,
            -2_000_023 => Self::Door,
            -2_000_014 => Self::Window,
            -2_000_032 => Self::Floor,
            -2_000_038 => Self::Ceiling,
            -2_000_035 => Self::Roof,
            -2_000_045 => Self::SketchLines,
            -2_000_100 => Self::Column,
            -2_001_330 => Self::StructuralColumn,
            -2_000_160 => Self::Room,
            -2_001_320 => Self::Beam,
            -2_001_300 => Self::StructuralFoundation,
            -2_008_000 => Self::Duct,
            -2_008_130 => Self::CableTray,
            -2_008_044 => Self::Pipe,
            -2_000_170 => Self::CurtainPanel,
            -2_000_171 => Self::CurtainWallMullion,
            -2_000_120 => Self::Stair,
            -2_000_919 => Self::StairRun,
            -2_000_920 => Self::StairLanding,
            -2_000_123 => Self::StairSupport,
            -2_000_126 => Self::Railing,
            -2_008_049 => Self::PipeFitting,
            -2_008_010 => Self::DuctFitting,
            -2_008_126 => Self::CableTrayFitting,
            -2_008_013 => Self::AirTerminal,
            -2_008_099 => Self::Sprinkler,
            -2_001_140 => Self::MechanicalEquipment,
            -2_001_040 => Self::ElectricalEquipment,
            -2_001_160 => Self::PlumbingFixture,
            -2_000_220 => Self::Grid,
            -2_000_112 => Self::Phase,
            -2_000_279 => Self::View,
            -2_003_100 => Self::Sheet,
            -2_000_510 => Self::Viewport,
            -2_008_015 => Self::DuctSystem,
            -2_008_043 => Self::PipingSystem,
            -2_008_037 => Self::ElectricalCircuit,
            -2_000_700 => Self::Material,
            -2_000_151 => Self::GenericModel,
            -2_000_080 => Self::Furniture,
            -2_001_000 => Self::Casework,
            -2_001_120 => Self::LightingFixture,
            -2_000_573 => Self::Schedule,
            -2_000_260 => Self::Dimension,
            -2_005_011 => Self::WallTag,
            -2_000_460 => Self::DoorTag,
            -2_000_450 => Self::WindowTag,
            -2_000_480 => Self::RoomTag,
            -2_005_006 => Self::FurnitureTag,
            -2_005_013 => Self::GenericModelTag,
            -2_008_003 => Self::DuctTag,
            -2_008_047 => Self::PipeTag,
            -2_009_000 => Self::Rebar,
            -2_001_340 => Self::Topography,
            -2_001_263 => Self::BuildingPad,
            -2_006_112 => Self::DesignOptionSet,
            -2_006_114 => Self::DesignOption,
            -2_001_271 => Self::ProjectBasePoint,
            -2_001_272 => Self::SharedBasePoint,
            -2_001_352 => Self::RvtLink,
            -2_000_051 => Self::DetailLine,
            -2_000_190 => Self::FilledRegion,
            -2_000_194 => Self::MaskingRegion,
            -2_002_000 => Self::DetailComponent,
            -2_005_029 => Self::KeynoteTag,
            -2_006_070 => Self::Revision,
            -2_006_060 => Self::RevisionCloud,
            -2_006_080 => Self::RevisionCloudTag,
            -2_009_600 => Self::AnalyticalMember,
            -2_009_601 => Self::AnalyticalNode,
            -2_009_602 => Self::BoundaryCondition,
            -2_009_603 => Self::LoadCase,
            -2_009_604 => Self::StructuralLoad,
            -2_000_280 => Self::TitleBlock,
            -2_003_600 => Self::MepSpace,
            -2_008_107 => Self::HvacZone,
            -2_003_200 => Self::Area,
            -2_003_201 => Self::AreaScheme,
            -2_000_095 => Self::ModelGroup,
            -2_000_267 => Self::Assembly,
            -2_009_030 => Self::StructuralConnection,
            -2_006_110 => Self::PointCloud,
            -2_008_208 => Self::FabricationPipework,
            -2_008_203 => Self::FabricationDuctwork,
            other => Self::Custom(other),
        }
    }
}

/// Document container kind (`.rvt` project or `.rfa` family).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocumentKind {
    ProjectRvt,
    FamilyRfa,
}

/// Errors returned by the clean-room `.rvt`/`.rfa` writer.
#[derive(Debug)]
pub enum WriteError {
    InvalidRelease(u32),
    DuplicateElementId(u32),
    InvalidElementId(u32),
    EmptyField(&'static str),
    InvalidField(&'static str, String),
    InvalidBounds(String),
    Io(std::io::Error),
}

impl fmt::Display for WriteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidRelease(r) => write!(f, "release year {r} out of supported range 2016..=2030"),
            Self::DuplicateElementId(id) => write!(f, "duplicate element id {id}"),
            Self::InvalidElementId(id) => write!(f, "invalid element id {id} (must be in 1..u32::MAX)"),
            Self::EmptyField(name) => write!(f, "required field `{name}` must not be empty"),
            Self::InvalidField(name, why) => write!(f, "invalid field `{name}`: {why}"),
            Self::InvalidBounds(msg) => write!(f, "invalid bounding box: {msg}"),
            Self::Io(err) => write!(f, "I/O error: {err}"),
        }
    }
}

impl std::error::Error for WriteError {}

impl From<std::io::Error> for WriteError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err)
    }
}

/// Axis-aligned bounding box in internal feet `[min_x, min_y, min_z, max_x, max_y, max_z]`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FeetBox {
    pub min: [f64; 3],
    pub max: [f64; 3],
}

impl FeetBox {
    /// Construct a bounding box from metric coordinates (`[x, y, z]` in meters).
    pub fn from_meters(min_m: [f64; 3], max_m: [f64; 3]) -> Result<Self, WriteError> {
        let min = [min_m[0] / METERS_PER_FOOT, min_m[1] / METERS_PER_FOOT, min_m[2] / METERS_PER_FOOT];
        let max = [max_m[0] / METERS_PER_FOOT, max_m[1] / METERS_PER_FOOT, max_m[2] / METERS_PER_FOOT];
        Self::from_feet(min, max)
    }

    /// Construct and validate a bounding box in internal feet.
    pub fn from_feet(min: [f64; 3], max: [f64; 3]) -> Result<Self, WriteError> {
        for i in 0..3 {
            if !min[i].is_finite() || !max[i].is_finite() {
                return Err(WriteError::InvalidBounds("non-finite coordinate".to_string()));
            }
            if max[i] < min[i] {
                return Err(WriteError::InvalidBounds(format!("axis {i} inverted: min={} > max={}", min[i], max[i])));
            }
        }
        Ok(Self { min, max })
    }

    fn to_array(self) -> [f64; 6] {
        [self.min[0], self.min[1], self.min[2], self.max[0], self.max[1], self.max[2]]
    }
}

/// Level record (`-2_000_240`).
#[derive(Debug, Clone)]
pub struct LevelSpec {
    pub id: u32,
    pub name: String,
    pub elevation_feet: f64,
    pub building_story: bool,
}

impl LevelSpec {
    pub fn from_meters(id: u32, name: impl Into<String>, elevation_m: f64) -> Result<Self, WriteError> {
        if !elevation_m.is_finite() {
            return Err(WriteError::InvalidBounds("non-finite level elevation".to_string()));
        }
        Ok(Self { id, name: name.into(), elevation_feet: elevation_m / METERS_PER_FOOT, building_story: true })
    }
}

/// Placed element or family symbol record.
#[derive(Debug, Clone)]
pub struct ElementSpec {
    pub id: u32,
    pub category: CategoryId,
    pub placed: bool,
    pub bbox: FeetBox,
    pub refs: Vec<u64>,
}

/// Element type record (`KIND_TYPE`).
#[derive(Debug, Clone)]
pub struct TypeSpec {
    pub id: u32,
    pub category: CategoryId,
}

/// Material record with optional RGB shading color and transparency (`0.0..=1.0`).
#[derive(Debug, Clone)]
pub struct MaterialSpec {
    pub id: u32,
    pub name: String,
    pub rgb: Option<[u8; 3]>,
    pub transparency: f32,
}

/// Metadata written to `/BasicFileInfo`.
#[derive(Debug, Clone)]
pub struct BasicInfoSpec {
    pub release: u32,
    pub build: String,
    pub guid: String,
    pub locale: String,
    pub worksharing: String,
    pub username: String,
    pub central_model_path: String,
    pub last_save_path: String,
    pub author: String,
    pub client_app: String,
    pub increments: u32,
}

impl BasicInfoSpec {
    pub fn new(release: u32, kind: DocumentKind, save_path: impl Into<String>) -> Self {
        let default_build = match release {
            2025 => "20240312_1515(x64)",
            2026 => "20250310_1515(x64)",
            2023 => "20220304_1515(x64)",
            _ => "20230308_1635(x64)",
        };
        let guid = match kind {
            DocumentKind::ProjectRvt => "7f21c8a4-3b9e-4d12-9a44-1c5e8b7d2026",
            DocumentKind::FamilyRfa => "4c92a1e0-8f31-4b77-a205-9d1f3e6c2026",
        };
        Self {
            release,
            build: default_build.to_string(),
            guid: guid.to_string(),
            locale: "ENU".to_string(),
            worksharing: "Not enabled".to_string(),
            username: String::new(),
            central_model_path: String::new(),
            last_save_path: save_path.into(),
            author: "RevCraft Studio Clean-Room Writer".to_string(),
            client_app: "RevCraftStudio".to_string(),
            increments: 1,
        }
    }
}

/// Clean-room builder for `.rvt` project and `.rfa` family binary containers.
#[derive(Debug, Clone)]
pub struct RvtWriter {
    pub kind: DocumentKind,
    pub info: BasicInfoSpec,
    pub levels: Vec<LevelSpec>,
    pub elements: Vec<ElementSpec>,
    pub types: Vec<TypeSpec>,
    pub materials: Vec<MaterialSpec>,
    pub worksets: Vec<String>,
    pub history_episodes: Vec<String>,
    pub parameters: Vec<ParameterEntry>,
    pub part_atom: Option<PartAtomSpec>,
    pub compound_types: Vec<CompoundTypeData>,
    pub wall_geometries: Vec<WallGeometrySpec>,
    pub room_identities: Vec<RoomIdentitySpec>,
    pub geometry_entries: Vec<GeometryEntry>,
    pub family_type_catalog: Option<FamilyTypeCatalog>,
    pub project_atom: Option<ProjectAtomSpec>,
    pub symbol_names: Vec<SymbolNameSpec>,
    pub sketch_lines: Vec<SketchLineSpec>,
    pub ducts: Vec<DuctSpec>,
    pub pipes: Vec<PipeSpec>,
    pub mep_fittings: Vec<MepFittingSpec>,
    pub grids: Vec<GridSpec>,
    pub phases: Vec<PhaseSpec>,
    pub element_phases: Vec<ElementPhaseSpec>,
    pub views: Vec<ViewSpec>,
    pub sheets: Vec<SheetSpec>,
    pub mep_system_types: Vec<MepSystemTypeSpec>,
    pub mep_systems: Vec<MepSystemSpec>,
    pub mep_system_edges: Vec<MepSystemEdgeSpec>,
    pub family_geometry_symbols: Vec<FamilyGeometrySymbolSpec>,
    pub placed_family_geometries: Vec<PlacedFamilyGeometrySpec>,
    pub direct_geometry_elements: Vec<DirectGeometryElementSpec>,
    pub schedules: Vec<ScheduleSpec>,
    pub annotation_tags: Vec<AnnotationTagSpec>,
    pub dimensions: Vec<DimensionSpec>,
    pub rebar_bar_types: Vec<RebarBarTypeSpec>,
    pub rebars: Vec<RebarSpec>,
    pub toposurfaces: Vec<ToposurfaceSpec>,
    pub building_pads: Vec<BuildingPadSpec>,
    pub design_option_sets: Vec<DesignOptionSetSpec>,
    pub design_options: Vec<DesignOptionSpec>,
    pub element_design_options: Vec<ElementDesignOptionSpec>,
    pub project_coordinates: Option<ProjectCoordinatesSpec>,
    pub rvt_links: Vec<RvtLinkSpec>,
    pub view_filters: Vec<ViewFilterSpec>,
    pub view_templates: Vec<ViewTemplateSpec>,
    pub filled_regions: Vec<FilledRegionSpec>,
    pub detail_lines: Vec<DetailLineSpec>,
    pub keynote_entries: Vec<KeynoteEntrySpec>,
    pub keynote_tags: Vec<KeynoteTagSpec>,
    pub revisions: Vec<RevisionSpec>,
    pub revision_clouds: Vec<RevisionCloudSpec>,
    pub family_formulas: Vec<FamilyFormulaSpec>,
    pub family_constraints: Vec<FamilyConstraintSpec>,
    pub mep_fitting_hydraulics: Vec<MepFittingHydraulicSpec>,
    pub electrical_circuit_loads: Vec<ElectricalCircuitLoadSpec>,
    pub analytical_nodes: Vec<AnalyticalNodeSpec>,
    pub analytical_members: Vec<AnalyticalMemberSpec>,
    pub load_cases: Vec<LoadCaseSpec>,
    pub structural_loads: Vec<StructuralLoadSpec>,
    pub title_blocks: Vec<TitleBlockSpec>,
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
    pub cost_rates: Vec<CostRateSpec>,
    pub schedule_tasks_4d: Vec<ScheduleTask4DSpec>,
    pub point_clouds: Vec<PointCloudScanSpec>,
    pub fabrication_spools: Vec<FabricationSpoolSpec>,
    pub coordination_views: Vec<CoordinationViewSpec>,
    pub class_tag_overrides: Vec<(u32, u16)>,
    pub partition_assignments: Vec<(u32, u32)>,
    hosted_opening_hosts: Vec<(u32, u32)>,
    pub required_level_refs: Vec<(u32, u32)>,
    pub required_type_refs: Vec<(u32, u32)>,
    /// Optional IFC4 `IfcRoofTypeEnum` override per roof element ID (`FLAT_ROOF`, `GABLE_ROOF`, `HIP_ROOF`).
    pub roof_predefined_types: BTreeMap<u32, String>,
    /// Phase 16: Clean-room per-element transforms, architectural shape parameters & material bindings.
    pub element_transforms: Vec<ElementTransformRecord>,
    pub include_preview: bool,
    pub include_transmission_data: bool,
}

impl RvtWriter {
    /// Start a new `.rvt` project container targeting `release` (e.g., `2024` or `2023`).
    pub fn new_project(release: u32, save_path: impl Into<String>) -> Self {
        let path_str = save_path.into();
        let info = BasicInfoSpec::new(release, DocumentKind::ProjectRvt, path_str.clone());
        let default_episode = info.guid.clone();
        let stem = path_str.rsplit(['/', '\\']).next().unwrap_or("RevCraftProject").trim_end_matches(".rvt").to_string();
        Self {
            kind: DocumentKind::ProjectRvt,
            info,
            levels: Vec::new(),
            elements: Vec::new(),
            types: Vec::new(),
            materials: Vec::new(),
            worksets: vec!["Shared Levels & Grids".to_string(), "Workset1".to_string()],
            history_episodes: vec![default_episode],
            parameters: Vec::new(),
            part_atom: None,
            compound_types: Vec::new(),
            wall_geometries: Vec::new(),
            room_identities: Vec::new(),
            geometry_entries: Vec::new(),
            family_type_catalog: None,
            project_atom: Some(ProjectAtomSpec {
                title: if stem.is_empty() { "RevCraftProject".to_string() } else { stem },
                updated: "2026-12-22T00:00:00Z".to_string(),
                product_version: release.to_string(),
                categories: vec!["Revit Project".to_string()],
            }),
            symbol_names: Vec::new(),
            sketch_lines: Vec::new(),
            ducts: Vec::new(),
            pipes: Vec::new(),
            mep_fittings: Vec::new(),
            grids: Vec::new(),
            phases: Vec::new(),
            element_phases: Vec::new(),
            views: Vec::new(),
            sheets: Vec::new(),
            mep_system_types: Vec::new(),
            mep_systems: Vec::new(),
            mep_system_edges: Vec::new(),
            family_geometry_symbols: Vec::new(),
            placed_family_geometries: Vec::new(),
            direct_geometry_elements: Vec::new(),
            schedules: Vec::new(),
            annotation_tags: Vec::new(),
            dimensions: Vec::new(),
            rebar_bar_types: Vec::new(),
            rebars: Vec::new(),
            toposurfaces: Vec::new(),
            building_pads: Vec::new(),
            design_option_sets: Vec::new(),
            design_options: Vec::new(),
            element_design_options: Vec::new(),
            project_coordinates: None,
            rvt_links: Vec::new(),
            view_filters: Vec::new(),
            view_templates: Vec::new(),
            filled_regions: Vec::new(),
            detail_lines: Vec::new(),
            keynote_entries: Vec::new(),
            keynote_tags: Vec::new(),
            revisions: Vec::new(),
            revision_clouds: Vec::new(),
            family_formulas: Vec::new(),
            family_constraints: Vec::new(),
            mep_fitting_hydraulics: Vec::new(),
            electrical_circuit_loads: Vec::new(),
            analytical_nodes: Vec::new(),
            analytical_members: Vec::new(),
            load_cases: Vec::new(),
            structural_loads: Vec::new(),
            title_blocks: Vec::new(),
            energy_spaces: Vec::new(),
            hvac_zones: Vec::new(),
            area_schemes: Vec::new(),
            areas: Vec::new(),
            color_fill_schemes: Vec::new(),
            model_group_types: Vec::new(),
            model_group_instances: Vec::new(),
            assemblies: Vec::new(),
            detail_components: Vec::new(),
            structural_connections: Vec::new(),
            cost_rates: Vec::new(),
            schedule_tasks_4d: Vec::new(),
            point_clouds: Vec::new(),
            fabrication_spools: Vec::new(),
            coordination_views: Vec::new(),
            class_tag_overrides: Vec::new(),
            partition_assignments: Vec::new(),
            hosted_opening_hosts: Vec::new(),
            required_level_refs: Vec::new(),
            required_type_refs: Vec::new(),
            roof_predefined_types: BTreeMap::new(),
            element_transforms: Vec::new(),
            include_preview: true,
            include_transmission_data: true,
        }
    }

    /// Start a new `.rfa` family container targeting `release` (e.g., `2024`).
    pub fn new_family(release: u32, family_path: impl Into<String>, category: CategoryId, bounds: FeetBox) -> Self {
        let path_str = family_path.into();
        let info = BasicInfoSpec::new(release, DocumentKind::FamilyRfa, path_str.clone());
        let default_episode = info.guid.clone();
        let stem = path_str.rsplit(['/', '\\']).next().unwrap_or("RevCraftFamily").trim_end_matches(".rfa").to_string();
        let width_m = ((bounds.max[0] - bounds.min[0]) * METERS_PER_FOOT).max(0.01);
        let depth_m = ((bounds.max[1] - bounds.min[1]) * METERS_PER_FOOT).max(0.01);
        let height_m = ((bounds.max[2] - bounds.min[2]) * METERS_PER_FOOT).max(0.01);
        let mut writer = Self {
            kind: DocumentKind::FamilyRfa,
            info,
            levels: vec![LevelSpec { id: 1001, name: "Ref. Level".to_string(), elevation_feet: 0.0, building_story: false }],
            elements: vec![ElementSpec {
                id: 2001,
                category,
                placed: false, // Family symbol definition
                bbox: bounds,
                refs: vec![1001],
            }],
            types: vec![TypeSpec { id: 1501, category }],
            materials: Vec::new(),
            worksets: vec!["Family Geometry".to_string()],
            history_episodes: vec![default_episode],
            parameters: Vec::new(),
            part_atom: Some(PartAtomSpec {
                title: if stem.is_empty() { "RevCraftFamily".to_string() } else { stem },
                category: format!("{category:?}"),
                updated: Some("2026-12-22T00:00:00Z".to_string()),
                product_version: Some(release.to_string()),
                omniclass: None,
                family_types: vec![FamilyTypeSpec {
                    name: "Standard".to_string(),
                    parameters: vec![
                        ("Width".to_string(), "length".to_string(), format!("{width_m:.4} m")),
                        ("Depth".to_string(), "length".to_string(), format!("{depth_m:.4} m")),
                        ("Height".to_string(), "length".to_string(), format!("{height_m:.4} m")),
                    ],
                }],
                solids: vec![SolidPrimitive::Extrusion { id: "body-1".to_string(), width_m, depth_m, height_m }],
            }),
            compound_types: Vec::new(),
            wall_geometries: Vec::new(),
            room_identities: Vec::new(),
            geometry_entries: Vec::new(),
            family_type_catalog: None,
            project_atom: None,
            symbol_names: Vec::new(),
            sketch_lines: Vec::new(),
            ducts: Vec::new(),
            pipes: Vec::new(),
            mep_fittings: Vec::new(),
            grids: Vec::new(),
            phases: Vec::new(),
            element_phases: Vec::new(),
            views: Vec::new(),
            sheets: Vec::new(),
            mep_system_types: Vec::new(),
            mep_systems: Vec::new(),
            mep_system_edges: Vec::new(),
            family_geometry_symbols: Vec::new(),
            placed_family_geometries: Vec::new(),
            direct_geometry_elements: Vec::new(),
            schedules: Vec::new(),
            annotation_tags: Vec::new(),
            dimensions: Vec::new(),
            rebar_bar_types: Vec::new(),
            rebars: Vec::new(),
            toposurfaces: Vec::new(),
            building_pads: Vec::new(),
            design_option_sets: Vec::new(),
            design_options: Vec::new(),
            element_design_options: Vec::new(),
            project_coordinates: None,
            rvt_links: Vec::new(),
            view_filters: Vec::new(),
            view_templates: Vec::new(),
            filled_regions: Vec::new(),
            detail_lines: Vec::new(),
            keynote_entries: Vec::new(),
            keynote_tags: Vec::new(),
            revisions: Vec::new(),
            revision_clouds: Vec::new(),
            family_formulas: Vec::new(),
            family_constraints: Vec::new(),
            mep_fitting_hydraulics: Vec::new(),
            electrical_circuit_loads: Vec::new(),
            analytical_nodes: Vec::new(),
            analytical_members: Vec::new(),
            load_cases: Vec::new(),
            structural_loads: Vec::new(),
            title_blocks: Vec::new(),
            energy_spaces: Vec::new(),
            hvac_zones: Vec::new(),
            area_schemes: Vec::new(),
            areas: Vec::new(),
            color_fill_schemes: Vec::new(),
            model_group_types: Vec::new(),
            model_group_instances: Vec::new(),
            assemblies: Vec::new(),
            detail_components: Vec::new(),
            structural_connections: Vec::new(),
            cost_rates: Vec::new(),
            schedule_tasks_4d: Vec::new(),
            point_clouds: Vec::new(),
            fabrication_spools: Vec::new(),
            coordination_views: Vec::new(),
            class_tag_overrides: Vec::new(),
            partition_assignments: Vec::new(),
            hosted_opening_hosts: Vec::new(),
            required_level_refs: Vec::new(),
            required_type_refs: Vec::new(),
            roof_predefined_types: BTreeMap::new(),
            element_transforms: Vec::new(),
            include_preview: true,
            include_transmission_data: true,
        };
        writer.info.worksharing = "Not enabled".to_string();
        writer
    }

    pub fn add_level(&mut self, level: LevelSpec) -> &mut Self {
        self.levels.push(level);
        self
    }

    pub fn add_element(&mut self, elem: ElementSpec) -> &mut Self {
        self.elements.push(elem);
        self
    }

    pub fn add_type(&mut self, ty: TypeSpec) -> &mut Self {
        self.types.push(ty);
        self
    }

    pub fn add_material(&mut self, mat: MaterialSpec) -> &mut Self {
        self.materials.push(mat);
        self
    }

    pub fn add_workset(&mut self, name: impl Into<String>) -> &mut Self {
        let ws = name.into();
        let trimmed = ws.trim();
        if !self.worksets.iter().any(|existing| existing.trim() == trimmed) {
            self.worksets.push(ws);
        }
        self
    }

    pub fn add_history_episode(&mut self, uuid: impl Into<String>) -> &mut Self {
        self.history_episodes.push(uuid.into());
        self
    }

    pub fn add_parameter(&mut self, param: ParameterEntry) -> &mut Self {
        self.parameters.push(param);
        self
    }

    pub fn with_part_atom(&mut self, spec: PartAtomSpec) -> &mut Self {
        self.part_atom = Some(spec);
        self
    }

    pub fn add_compound_type(
        &mut self,
        id: u32,
        category: CategoryId,
        name: impl Into<String>,
        layers: Vec<CompoundLayerSpec>,
    ) -> &mut Self {
        self.types.push(TypeSpec { id, category });
        self.compound_types.push(CompoundTypeData { type_id: id, name: name.into(), layers });
        self
    }

    pub fn add_wall_geometry(&mut self, element_id: u32, curve: WallCurve, orientation: WallOrientationSpec) -> &mut Self {
        self.wall_geometries.push(WallGeometrySpec { element_id, curve, orientation });
        self
    }

    pub fn add_room_identity(&mut self, element_id: u32, number: impl Into<String>, name: impl Into<String>) -> &mut Self {
        self.room_identities.push(RoomIdentitySpec { element_id, number: number.into(), name: name.into() });
        self
    }

    pub fn add_geometry_entry(&mut self, entry: GeometryEntry) -> &mut Self {
        self.geometry_entries.push(entry);
        self
    }

    pub fn with_family_type_catalog(&mut self, catalog: FamilyTypeCatalog) -> &mut Self {
        self.family_type_catalog = Some(catalog);
        self
    }

    pub fn with_project_atom(&mut self, spec: ProjectAtomSpec) -> &mut Self {
        self.project_atom = Some(spec);
        self
    }

    pub fn add_symbol_name(&mut self, spec: SymbolNameSpec) -> &mut Self {
        self.symbol_names.push(spec);
        self
    }

    pub fn add_sketch_line(&mut self, spec: SketchLineSpec) -> &mut Self {
        self.sketch_lines.push(spec);
        self
    }

    /// Assign an element or sketch line to a specific partition stream (`/Partitions/<partition_id>`, `>= 21`).
    pub fn assign_partition(&mut self, element_id: u32, partition_id: u32) -> &mut Self {
        self.partition_assignments.push((element_id, partition_id));
        self
    }

    /// Add a hosted Door or Window along a straight wall, creating its unplaced family symbol
    /// (if not already present), partition name entry, and placed opening element record.
    pub fn add_hosted_opening(&mut self, spec: HostedOpeningSpec) -> Result<&mut Self, WriteError> {
        let (placed_box, symbol_box) = spec.validate_and_boxes()?;
        let cat = spec.kind.category();
        if let Some(existing) = self.elements.iter().find(|e| e.id == spec.symbol_id) {
            if existing.placed || existing.category != cat {
                return Err(WriteError::InvalidField(
                    "opening.symbol_id",
                    format!("id {} already exists with incompatible placement or category", spec.symbol_id),
                ));
            }
        } else {
            self.elements.push(ElementSpec { id: spec.symbol_id, category: cat, placed: false, bbox: symbol_box, refs: Vec::new() });
        }
        if let Some(existing) = self.symbol_names.iter().find(|s| s.symbol_id == spec.symbol_id) {
            if existing.category != cat || existing.name != spec.type_name {
                return Err(WriteError::InvalidField(
                    "opening.symbol_id",
                    format!("symbol {} already registered as '{}' ({:?})", spec.symbol_id, existing.name, existing.category),
                ));
            }
        } else {
            self.symbol_names.push(SymbolNameSpec { symbol_id: spec.symbol_id, category: cat, name: spec.type_name });
        }
        self.elements.push(ElementSpec {
            id: spec.id,
            category: cat,
            placed: true,
            bbox: placed_box,
            refs: vec![u64::from(spec.host_wall_id), u64::from(spec.symbol_id)],
        });
        self.hosted_opening_hosts.push((spec.id, spec.host_wall_id));
        Ok(self)
    }

    /// Add a sketched Floor, Ceiling, or Footprint Roof with closed outer + void `OST_SketchLines`.
    pub fn add_sketched_slab(&mut self, spec: SketchedSlabSpec) -> Result<&mut Self, WriteError> {
        let (slab_box, lines) = spec.validate_and_build()?;
        let cat = spec.kind.category();
        self.elements.push(ElementSpec {
            id: spec.id,
            category: cat,
            placed: true,
            bbox: slab_box,
            refs: vec![u64::from(spec.level_id), u64::from(spec.type_id)],
        });
        self.required_level_refs.push((spec.id, spec.level_id));
        self.required_type_refs.push((spec.id, spec.type_id));
        if spec.kind == SlabKind::ProfileRoof {
            self.class_tag_overrides.push((spec.id, phase4::PROFILE_ROOF_TAG));
        }
        self.sketch_lines.extend(lines);
        Ok(self)
    }

    /// Add an Architectural or Structural Column with optional named family symbol.
    pub fn add_column(&mut self, spec: ColumnSpec) -> Result<&mut Self, WriteError> {
        let (placed_box, symbol_box) = spec.validate_and_boxes()?;
        let cat = if spec.structural { CategoryId::StructuralColumn } else { CategoryId::Column };
        let mut refs = vec![u64::from(spec.base_level_id)];
        self.required_level_refs.push((spec.id, spec.base_level_id));
        if let Some(top) = spec.top_level_id {
            refs.push(u64::from(top));
            self.required_level_refs.push((spec.id, top));
        }
        if let (Some(sid), Some(sbox), Some(name)) = (spec.symbol_id, symbol_box, spec.type_name) {
            if let Some(existing) = self.elements.iter().find(|e| e.id == sid) {
                if existing.placed || existing.category != cat {
                    return Err(WriteError::InvalidField(
                        "column.symbol_id",
                        format!("id {sid} already exists with incompatible placement or category"),
                    ));
                }
            } else {
                self.elements.push(ElementSpec { id: sid, category: cat, placed: false, bbox: sbox, refs: Vec::new() });
            }
            if let Some(existing) = self.symbol_names.iter().find(|s| s.symbol_id == sid) {
                if existing.category != cat || existing.name != name {
                    return Err(WriteError::InvalidField(
                        "column.symbol_id",
                        format!("symbol {sid} already registered as '{}' ({:?})", existing.name, existing.category),
                    ));
                }
            } else {
                self.symbol_names.push(SymbolNameSpec { symbol_id: sid, category: cat, name });
            }
            refs.push(u64::from(sid));
        }
        self.elements.push(ElementSpec { id: spec.id, category: cat, placed: true, bbox: placed_box, refs });
        Ok(self)
    }

    /// Add a horizontal axis-aligned structural framing beam (`OST_StructuralFraming`).
    pub fn add_beam(&mut self, spec: BeamSpec) -> Result<&mut Self, WriteError> {
        let bbox = spec.validate_and_box()?;
        self.elements.push(ElementSpec {
            id: spec.id,
            category: CategoryId::Beam,
            placed: true,
            bbox,
            refs: vec![u64::from(spec.level_id)],
        });
        self.required_level_refs.push((spec.id, spec.level_id));
        Ok(self)
    }

    /// Add an isolated structural foundation footing (`OST_StructuralFoundation`).
    pub fn add_foundation(&mut self, spec: FoundationSpec) -> Result<&mut Self, WriteError> {
        let bbox = spec.validate_and_box()?;
        self.elements.push(ElementSpec {
            id: spec.id,
            category: CategoryId::StructuralFoundation,
            placed: true,
            bbox,
            refs: vec![u64::from(spec.level_id)],
        });
        self.required_level_refs.push((spec.id, spec.level_id));
        Ok(self)
    }

    /// Add a straight HVAC duct (`OST_DuctCurves`) or cable tray (`OST_CableTray`) with native
    /// `CellList` section dimensions and `BoundedLine` location curve.
    pub fn add_duct(&mut self, spec: DuctSpec) -> Result<&mut Self, WriteError> {
        let bbox = spec.validate_and_box()?;
        let category = if spec.cable_tray { CategoryId::CableTray } else { CategoryId::Duct };
        self.elements.push(ElementSpec { id: spec.id, category, placed: true, bbox, refs: vec![u64::from(spec.level_id)] });
        self.required_level_refs.push((spec.id, spec.level_id));
        self.ducts.push(spec);
        Ok(self)
    }

    /// Add a straight round pipe (`OST_PipeCurves`) with exact cylinder bounding box and native
    /// `CellList` two-connector data block.
    pub fn add_pipe(&mut self, spec: PipeSpec) -> Result<&mut Self, WriteError> {
        let bbox = spec.validate_and_box()?;
        self.elements.push(ElementSpec {
            id: spec.id,
            category: CategoryId::Pipe,
            placed: true,
            bbox,
            refs: vec![u64::from(spec.level_id)],
        });
        self.required_level_refs.push((spec.id, spec.level_id));
        self.pipes.push(spec);
        Ok(self)
    }

    /// Register a reusable 3D family symbol with triangulated mesh parts and/or nested child symbols (Phase 8).
    pub fn add_family_geometry_symbol(&mut self, spec: FamilyGeometrySymbolSpec) -> &mut Self {
        self.family_geometry_symbols.push(spec);
        self
    }

    /// Place a 3D instance of a registered [`FamilyGeometrySymbolSpec`] on a level with full 3D placement (Phase 8).
    pub fn add_placed_family_geometry(&mut self, spec: PlacedFamilyGeometrySpec) -> &mut Self {
        self.placed_family_geometries.push(spec);
        self
    }

    /// Add a direct-body 3D element whose `GElement` owns `GPolyMesh` solids directly in world coordinates (Phase 8).
    pub fn add_direct_geometry_element(&mut self, spec: DirectGeometryElementSpec) -> &mut Self {
        self.direct_geometry_elements.push(spec);
        self
    }

    /// Build the lossless Phase 8 [`FamilyGeometryCatalog`] if any Phase 8 geometry items were added.
    pub fn family_geometry_catalog(&self) -> Option<FamilyGeometryCatalog> {
        if self.family_geometry_symbols.is_empty() && self.placed_family_geometries.is_empty() && self.direct_geometry_elements.is_empty() {
            return None;
        }
        Some(FamilyGeometryCatalog {
            symbols: self.family_geometry_symbols.clone(),
            placed: self.placed_family_geometries.clone(),
            direct: self.direct_geometry_elements.clone(),
        })
    }

    pub fn with_worksharing(&mut self, central_path: impl Into<String>, username: impl Into<String>) -> &mut Self {
        self.info.worksharing = "Central".to_string();
        self.info.central_model_path = central_path.into();
        self.info.username = username.into();
        self
    }

    fn is_wide(&self) -> bool {
        self.info.release >= 2024
    }

    /// Validate all fields, bounds, and ElementId uniqueness before serializing.
    pub fn validate(&self) -> Result<(), WriteError> {
        self.validate_internal().map(|_| ())
    }

    fn validate_internal(&self) -> Result<BTreeMap<u32, [f64; 6]>, WriteError> {
        if !(2016..=2030).contains(&self.info.release) {
            return Err(WriteError::InvalidRelease(self.info.release));
        }
        if self.info.guid.trim().is_empty() {
            return Err(WriteError::EmptyField("guid"));
        }
        if self.info.last_save_path.trim().is_empty() {
            return Err(WriteError::EmptyField("last_save_path"));
        }
        for (fname, val) in [
            ("worksharing", &self.info.worksharing),
            ("username", &self.info.username),
            ("central_model_path", &self.info.central_model_path),
            ("build", &self.info.build),
            ("last_save_path", &self.info.last_save_path),
            ("locale", &self.info.locale),
            ("guid", &self.info.guid),
            ("author", &self.info.author),
            ("client_app", &self.info.client_app),
        ] {
            if val.contains('\r') || val.contains('\n') || val.contains('\0') {
                return Err(WriteError::InvalidField(fname, "must not contain CR, LF, or NUL".to_string()));
            }
        }
        let mut ids = BTreeSet::new();
        let mut check_id = |id: u32| -> Result<(), WriteError> {
            if id == 0 || id == u32::MAX {
                return Err(WriteError::InvalidElementId(id));
            }
            if !ids.insert(id) {
                return Err(WriteError::DuplicateElementId(id));
            }
            Ok(())
        };
        for l in &self.levels {
            check_id(l.id)?;
            if l.name.trim().is_empty() {
                return Err(WriteError::EmptyField("level.name"));
            }
            if !l.elevation_feet.is_finite() {
                return Err(WriteError::InvalidBounds("non-finite level elevation".to_string()));
            }
        }
        for e in &self.elements {
            check_id(e.id)?;
            let _ = FeetBox::from_feet(e.bbox.min, e.bbox.max)?;
            if !self.is_wide() {
                for &r in &e.refs {
                    if r > u64::from(u32::MAX) {
                        return Err(WriteError::InvalidField(
                            "element.refs",
                            format!("reference id {r} exceeds 32-bit ElementId limit for release {}", self.info.release),
                        ));
                    }
                }
            }
        }
        for t in &self.types {
            check_id(t.id)?;
        }
        for m in &self.materials {
            check_id(m.id)?;
            if m.name.trim().is_empty() {
                return Err(WriteError::EmptyField("material.name"));
            }
            if !m.transparency.is_finite() || !(0.0..=1.0).contains(&m.transparency) {
                return Err(WriteError::InvalidBounds("material transparency out of 0..=1".to_string()));
            }
        }
        for sl in &self.sketch_lines {
            check_id(sl.id)?;
            sl.validate()?;
            let _ = FeetBox::from_feet(sl.bbox.min, sl.bbox.max)?;
        }
        for ep in &self.history_episodes {
            let _ = phase2::parse_uuid_to_ms_dtyp(ep)?;
        }
        for ws in &self.worksets {
            if ws.trim().is_empty() || ws.contains('\r') || ws.contains('\n') || ws.contains('\0') {
                return Err(WriteError::InvalidField("workset", "must be non-empty without CR, LF, or NUL".to_string()));
            }
        }
        for p in &self.parameters {
            p.validate()?;
            if !ids.contains(&p.element_id) {
                return Err(WriteError::InvalidField("parameter.element_id", format!("references unknown element id {}", p.element_id)));
            }
            if let ParameterValue::ElementRef(target_id) = p.value
                && !ids.contains(&target_id)
            {
                return Err(WriteError::InvalidField(
                    "parameter.value",
                    format!("ElementRef references unknown target element id {target_id}"),
                ));
            }
        }
        if let Some(ref pa) = self.part_atom {
            pa.validate()?;
        }
        let type_ids: BTreeSet<u32> = self.types.iter().map(|t| t.id).collect();
        let mat_ids: BTreeSet<u32> = self.materials.iter().map(|m| m.id).collect();
        let elem_ids: BTreeSet<u32> = self.elements.iter().map(|e| e.id).collect();
        let mut seen_compound = BTreeSet::new();
        for ct in &self.compound_types {
            ct.validate()?;
            if !type_ids.contains(&ct.type_id) {
                return Err(WriteError::InvalidField("compound_type.type_id", format!("references unknown type id {}", ct.type_id)));
            }
            if !seen_compound.insert(ct.type_id) {
                return Err(WriteError::DuplicateElementId(ct.type_id));
            }
            for layer in &ct.layers {
                if let Some(mid) = layer.material_id
                    && !mat_ids.contains(&mid)
                {
                    return Err(WriteError::InvalidField("layer.material_id", format!("references unknown material id {mid}")));
                }
            }
        }
        let mut seen_wall_geom = BTreeSet::new();
        for wg in &self.wall_geometries {
            wg.validate()?;
            if !elem_ids.contains(&wg.element_id) {
                return Err(WriteError::InvalidField(
                    "wall_geometry.element_id",
                    format!("references unknown element id {}", wg.element_id),
                ));
            }
            if !seen_wall_geom.insert(wg.element_id) {
                return Err(WriteError::DuplicateElementId(wg.element_id));
            }
        }
        let mut seen_rooms = BTreeSet::new();
        for ri in &self.room_identities {
            ri.validate()?;
            if !elem_ids.contains(&ri.element_id) {
                return Err(WriteError::InvalidField(
                    "room_identity.element_id",
                    format!("references unknown element id {}", ri.element_id),
                ));
            }
            if !seen_rooms.insert(ri.element_id) {
                return Err(WriteError::DuplicateElementId(ri.element_id));
            }
        }
        for ge in &self.geometry_entries {
            ge.validate()?;
            if !ids.contains(&ge.element_id) {
                return Err(WriteError::InvalidField("geometry.element_id", format!("references unknown element id {}", ge.element_id)));
            }
            if let Some(mid) = ge.material_id
                && !mat_ids.contains(&mid)
            {
                return Err(WriteError::InvalidField("geometry.material_id", format!("references unknown material id {mid}")));
            }
        }
        if let Some(ref cat) = self.family_type_catalog {
            cat.validate()?;
        }
        if let Some(ref patom) = self.project_atom {
            patom.validate()?;
        }
        let mut seen_sym_names = BTreeSet::new();
        for sn in &self.symbol_names {
            sn.validate()?;
            if !elem_ids.contains(&sn.symbol_id) {
                return Err(WriteError::InvalidField("symbol_name.symbol_id", format!("references unknown element id {}", sn.symbol_id)));
            }
            if !seen_sym_names.insert(sn.symbol_id) {
                return Err(WriteError::DuplicateElementId(sn.symbol_id));
            }
        }
        let level_ids: BTreeSet<u32> = self.levels.iter().map(|l| l.id).collect();
        let sketch_ids: BTreeSet<u32> = self.sketch_lines.iter().map(|sl| sl.id).collect();
        for sl in &self.sketch_lines {
            if !elem_ids.contains(&sl.owner_id) {
                return Err(WriteError::InvalidField(
                    "sketch_line.owner_id",
                    format!("references unknown owner element id {}", sl.owner_id),
                ));
            }
            if !level_ids.contains(&sl.level_id) {
                return Err(WriteError::InvalidField("sketch_line.level_id", format!("references unknown level id {}", sl.level_id)));
            }
        }
        for &(opening_id, host_wall_id) in &self.hosted_opening_hosts {
            let is_wall = self.elements.iter().any(|e| e.id == host_wall_id && e.category == CategoryId::Wall && e.placed);
            if !is_wall {
                return Err(WriteError::InvalidField(
                    "opening.host_wall_id",
                    format!("opening {opening_id} references unknown or non-wall host_wall_id {host_wall_id}"),
                ));
            }
        }
        for &(eid, lid) in &self.required_level_refs {
            if !level_ids.contains(&lid) {
                return Err(WriteError::InvalidField("element.level_id", format!("element {eid} references unknown level id {lid}")));
            }
        }
        for &(eid, tid) in &self.required_type_refs {
            if !type_ids.contains(&tid) {
                return Err(WriteError::InvalidField("element.type_id", format!("element {eid} references unknown type id {tid}")));
            }
        }
        let mut seen_tags = BTreeSet::new();
        for &(eid, _) in &self.class_tag_overrides {
            if !elem_ids.contains(&eid) {
                return Err(WriteError::InvalidField("class_tag_override", format!("references unknown element id {eid}")));
            }
            if !seen_tags.insert(eid) {
                return Err(WriteError::DuplicateElementId(eid));
            }
        }
        let mut seen_mep_ids = BTreeSet::new();
        for d in &self.ducts {
            d.validate_and_box()?;
            if !seen_mep_ids.insert(d.id) {
                return Err(WriteError::DuplicateElementId(d.id));
            }
            if !elem_ids.contains(&d.id) {
                return Err(WriteError::InvalidField("duct.id", format!("references unknown element id {}", d.id)));
            }
            if !level_ids.contains(&d.level_id) {
                return Err(WriteError::InvalidField("duct.level_id", format!("references unknown level id {}", d.level_id)));
            }
        }
        for p in &self.pipes {
            p.validate_and_box()?;
            if !seen_mep_ids.insert(p.id) {
                return Err(WriteError::DuplicateElementId(p.id));
            }
            if !elem_ids.contains(&p.id) {
                return Err(WriteError::InvalidField("pipe.id", format!("references unknown element id {}", p.id)));
            }
            if !level_ids.contains(&p.level_id) {
                return Err(WriteError::InvalidField("pipe.level_id", format!("references unknown level id {}", p.level_id)));
            }
        }
        for mf in &self.mep_fittings {
            mf.validate_and_box()?;
            if !seen_mep_ids.insert(mf.id) {
                return Err(WriteError::DuplicateElementId(mf.id));
            }
            if !elem_ids.contains(&mf.id) {
                return Err(WriteError::InvalidField("mep_fitting.id", format!("references unknown element id {}", mf.id)));
            }
            if !level_ids.contains(&mf.level_id) {
                return Err(WriteError::InvalidField("mep_fitting.level_id", format!("references unknown level id {}", mf.level_id)));
            }
        }
        self.validate_phase7(&mut ids)?;
        // Phase 8: Native GElement family symbols, placed instances, and direct-body elements.
        let mat_ids: BTreeSet<u32> = self.materials.iter().map(|m| m.id).collect();
        for s in &self.family_geometry_symbols {
            if !ids.insert(s.symbol_id) {
                return Err(WriteError::DuplicateElementId(s.symbol_id));
            }
            if let Some(pid) = s.partition_id
                && pid < 21
            {
                return Err(WriteError::InvalidField("family_geometry_symbol.partition_id", format!("partition id {pid} must be >= 21")));
            }
        }
        for p in &self.placed_family_geometries {
            if !ids.insert(p.id) {
                return Err(WriteError::DuplicateElementId(p.id));
            }
            if let Some(pid) = p.partition_id
                && pid < 21
            {
                return Err(WriteError::InvalidField("placed_family_geometry.partition_id", format!("partition id {pid} must be >= 21")));
            }
        }
        for d in &self.direct_geometry_elements {
            if !ids.insert(d.id) {
                return Err(WriteError::DuplicateElementId(d.id));
            }
            if let Some(pid) = d.partition_id
                && pid < 21
            {
                return Err(WriteError::InvalidField("direct_geometry_element.partition_id", format!("partition id {pid} must be >= 21")));
            }
        }
        let symbol_boxes = phase8::validate_phase8_elements(
            &self.family_geometry_symbols,
            &self.placed_family_geometries,
            &self.direct_geometry_elements,
            &level_ids,
            &mat_ids,
        )?;
        self.validate_phase9(&mut ids)?;
        self.validate_phase10(&mut ids)?;
        self.validate_phase11(&mut ids)?;
        self.validate_phase12(&mut ids)?;
        self.validate_phase13(&mut ids)?;
        self.validate_phase14(&mut ids)?;
        self.validate_phase15(&mut ids)?;
        let grid_ids: BTreeSet<u32> = self.grids.iter().map(|g| g.id).collect();
        let mut seen_part = BTreeSet::new();
        for &(eid, pid) in &self.partition_assignments {
            if !elem_ids.contains(&eid) && !sketch_ids.contains(&eid) && !grid_ids.contains(&eid) {
                return Err(WriteError::InvalidField(
                    "partition_assignment",
                    format!(
                        "id {eid} is not a shardable element, grid, or sketch line (levels, types, and materials live in partition 21)"
                    ),
                ));
            }
            if pid < 21 {
                return Err(WriteError::InvalidField("partition_assignment", format!("partition id {pid} must be >= 21")));
            }
            if !seen_part.insert(eid) {
                return Err(WriteError::DuplicateElementId(eid));
            }
        }
        Ok(symbol_boxes)
    }

    /// Serialize the complete MS-CFB `.rvt` or `.rfa` file into bytes.
    pub fn to_bytes(&self) -> Result<Vec<u8>, WriteError> {
        let symbol_boxes = self.validate_internal()?;
        let basic = encode_basic_file_info(&self.info);
        let formats = paged(&gzip(&encode_schema())?);
        let elem_table = paged(&encode_global(&self.encode_element_table())?);
        let partitions = self.encode_partitions(&symbol_boxes)?;

        let mut file = cfb::CompoundFile::create(Cursor::new(Vec::new()))?;
        file.create_stream("/BasicFileInfo")?.write_all(&basic)?;
        let contents = encode_contents_stream(&self.info)?;
        file.create_stream("/Contents")?.write_all(&contents)?;

        file.create_storage("/Formats")?;
        file.create_stream("/Formats/Latest")?.write_all(&formats)?;

        file.create_storage("/Global")?;
        let global_latest = paged(&self.encode_global_latest()?);
        file.create_stream("/Global/Latest")?.write_all(&global_latest)?;
        let doc_inc = paged(&self.encode_document_increment_table()?);
        file.create_stream("/Global/DocumentIncrementTable")?.write_all(&doc_inc)?;
        let content_docs = paged(&self.encode_content_documents()?);
        file.create_stream("/Global/ContentDocuments")?.write_all(&content_docs)?;
        file.create_stream("/Global/ElemTable")?.write_all(&elem_table)?;
        if !self.history_episodes.is_empty() {
            let hist = paged(&phase2::encode_global_history(&self.history_episodes)?);
            file.create_stream("/Global/History")?.write_all(&hist)?;
        }
        if !self.worksets.is_empty() {
            let pt = paged(&phase2::encode_partition_table(self.kind, &self.worksets)?);
            file.create_stream("/Global/PartitionTable")?.write_all(&pt)?;
        }
        if !self.parameters.is_empty() {
            let ps = paged(&phase2::encode_parameter_set(&self.parameters)?);
            file.create_stream("/Global/ParameterSet")?.write_all(&ps)?;
        }
        let (effective_transforms, effective_geoms) = self.build_effective_transforms_and_geometry();
        if !effective_geoms.is_empty() {
            let gt = paged(&phase3::encode_geometry_table(&effective_geoms)?);
            file.create_stream("/Global/GeometryTable")?.write_all(&gt)?;
        }
        if !effective_transforms.is_empty() {
            let tc = paged(&phase16::encode_element_transform_catalog(&effective_transforms)?);
            file.create_stream("/Global/ElementTransformCatalog")?.write_all(&tc)?;
        }
        if let Some(ref catalog) = self.family_type_catalog {
            let cat_stream = paged(&phase3::encode_type_catalog_stream(catalog)?);
            file.create_stream("/Global/FamilyTypeCatalog")?.write_all(&cat_stream)?;
        }
        if let Some(ref dv_cat) = self.datum_view_catalog() {
            let dv_stream = paged(&phase7::encode_datum_view_catalog(dv_cat)?);
            file.create_stream("/Global/DatumViewCatalog")?.write_all(&dv_stream)?;
        }
        if let Some(ref mep_graph) = self.mep_system_graph() {
            let mg_stream = paged(&phase7::encode_mep_system_graph(mep_graph)?);
            file.create_stream("/Global/MepSystemGraph")?.write_all(&mg_stream)?;
        }
        if let Some(ref fg_cat) = self.family_geometry_catalog() {
            let fg_stream = paged(&phase8::encode_family_geometry_catalog(fg_cat)?);
            file.create_stream("/Global/FamilyGeometryCatalog")?.write_all(&fg_stream)?;
        }
        if let Some(ref as_cat) = self.annotation_schedule_catalog() {
            let as_stream = paged(&phase9::encode_annotation_schedule_catalog(as_cat)?);
            file.create_stream("/Global/AnnotationScheduleCatalog")?.write_all(&as_stream)?;
        }
        if let Some(ref srl_cat) = self.site_rebar_link_catalog() {
            let srl_stream = paged(&phase10::encode_site_rebar_link_catalog(srl_cat)?);
            file.create_stream("/Global/SiteRebarLinkCatalog")?.write_all(&srl_stream)?;
        }
        if let Some(ref dr_cat) = self.detail_revision_catalog() {
            let dr_stream = paged(&phase11::encode_detail_revision_catalog(dr_cat)?);
            file.create_stream("/Global/DetailRevisionCatalog")?.write_all(&dr_stream)?;
        }
        if let Some(ref ef_cat) = self.engineering_family_catalog() {
            let ef_stream = paged(&phase12::encode_engineering_family_catalog(ef_cat)?);
            file.create_stream("/Global/EngineeringFamilyCatalog")?.write_all(&ef_stream)?;
        }
        if let Some(ref bp_cat) = self.building_performance_catalog() {
            let bp_stream = paged(&phase13::encode_building_performance_catalog(bp_cat)?);
            file.create_stream("/Global/BuildingPerformanceCatalog")?.write_all(&bp_stream)?;
        }
        if let Some(ref iq_cat) = self.interchange_qto_catalog() {
            let iq_stream = paged(&phase14::encode_interchange_qto_catalog(iq_cat)?);
            file.create_stream("/Global/InterchangeQtoCatalog")?.write_all(&iq_stream)?;
        }
        if let Some(ref fs_cat) = self.fabrication_scan_catalog() {
            let fs_stream = paged(&phase15::encode_fabrication_scan_catalog(fs_cat)?);
            file.create_stream("/Global/FabricationScanCatalog")?.write_all(&fs_stream)?;
        }

        file.create_storage("/Partitions")?;
        for (pid, payload) in &partitions {
            file.create_stream(format!("/Partitions/{pid}"))?.write_all(payload)?;
        }

        if let Some(ref pa) = self.part_atom {
            let xml = phase2::encode_part_atom_xml(pa)?;
            file.create_stream("/PartAtom")?.write_all(&xml)?;
        }
        if let Some(ref patom) = self.project_atom {
            let xml = patom.to_xml()?;
            let zip_bytes = phase3::encode_project_information_zip(&xml)?;
            file.create_stream("/ProjectInformation")?.write_all(&zip_bytes)?;
        }
        if self.include_preview {
            let preview = encode_revit_preview_stream(16, 16)?;
            file.create_stream("/RevitPreview4.0")?.write_all(&preview)?;
        }
        if self.include_transmission_data {
            let xml = encode_transmission_data(&self.info.guid, self.kind);
            file.create_stream("/TransmissionData")?.write_all(&xml)?;
        }

        file.flush()?;
        Ok(file.into_inner().into_inner())
    }

    /// Write the serialized `.rvt` or `.rfa` container atomically to `path`
    /// (temp file in same directory + `sync_all` + `rename`).
    pub fn write_to_path(&self, path: &Path) -> Result<usize, WriteError> {
        let bytes = self.to_bytes()?;
        write_bytes_atomically(path, &bytes)
    }

    /// Returns the maximum element/entity ID currently used across ALL ID-bearing collections
    /// on this `RvtWriter` (0 if empty). Callers allocating new IDs should always start above
    /// `max_used_id()` to prevent cross-collection duplicate ID collisions on `.rvt` export.
    pub fn max_used_id(&self) -> u32 {
        let mut max_id: u32 = 0;
        for id in self
            .elements
            .iter()
            .map(|e| e.id)
            .chain(self.levels.iter().map(|l| l.id))
            .chain(self.types.iter().map(|t| t.id))
            .chain(self.materials.iter().map(|m| m.id))
            .chain(self.sketch_lines.iter().map(|sl| sl.id))
            .chain(self.grids.iter().map(|g| g.id))
            .chain(self.phases.iter().map(|p| p.id))
            .chain(self.mep_system_types.iter().map(|st| st.id))
            .chain(self.mep_systems.iter().map(|s| s.id))
            .chain(self.views.iter().map(|v| v.id))
            .chain(self.sheets.iter().map(|s| s.id))
            .chain(self.sheets.iter().flat_map(|s| s.viewports.iter().map(|vp| vp.id)))
            .chain(self.family_geometry_symbols.iter().map(|s| s.symbol_id))
            .chain(self.placed_family_geometries.iter().map(|p| p.id))
            .chain(self.direct_geometry_elements.iter().map(|d| d.id))
            .chain(self.schedules.iter().map(|s| s.id))
            .chain(self.annotation_tags.iter().map(|t| t.id))
            .chain(self.dimensions.iter().map(|d| d.id))
            .chain(self.rebar_bar_types.iter().map(|bt| bt.id))
            .chain(self.rebars.iter().map(|r| r.id))
            .chain(self.toposurfaces.iter().map(|t| t.id))
            .chain(self.building_pads.iter().map(|p| p.id))
            .chain(self.design_option_sets.iter().map(|s| s.id))
            .chain(self.design_options.iter().map(|o| o.id))
            .chain(self.rvt_links.iter().flat_map(|lk| [lk.id, lk.link_type_id]))
            .chain(self.view_filters.iter().map(|f| f.id))
            .chain(self.view_templates.iter().map(|t| t.id))
            .chain(self.filled_regions.iter().map(|fr| fr.id))
            .chain(self.detail_lines.iter().map(|dl| dl.id))
            .chain(self.keynote_tags.iter().map(|kt| kt.id))
            .chain(self.revisions.iter().map(|r| r.id))
            .chain(self.revision_clouds.iter().map(|rc| rc.id))
            .chain(self.revision_clouds.iter().filter_map(|rc| rc.tag_id))
            .chain(self.family_constraints.iter().map(|c| c.id))
            .chain(self.electrical_circuit_loads.iter().map(|e| e.id))
            .chain(self.analytical_nodes.iter().map(|n| n.id))
            .chain(self.analytical_members.iter().map(|m| m.id))
            .chain(self.load_cases.iter().map(|lc| lc.id))
            .chain(self.structural_loads.iter().map(|sl| sl.id))
            .chain(self.title_blocks.iter().map(|tb| tb.id))
            .chain(self.energy_spaces.iter().map(|sp| sp.id))
            .chain(self.hvac_zones.iter().map(|z| z.id))
            .chain(self.area_schemes.iter().map(|sc| sc.id))
            .chain(self.areas.iter().map(|a| a.id))
            .chain(self.color_fill_schemes.iter().map(|cf| cf.id))
            .chain(self.model_group_types.iter().map(|gt| gt.id))
            .chain(self.model_group_instances.iter().map(|gi| gi.id))
            .chain(self.assemblies.iter().map(|asm| asm.id))
            .chain(self.detail_components.iter().map(|dc| dc.id))
            .chain(self.structural_connections.iter().map(|sc| sc.id))
            .chain(self.cost_rates.iter().map(|cr| cr.id))
            .chain(self.schedule_tasks_4d.iter().map(|t| t.id))
            .chain(self.point_clouds.iter().map(|pc| pc.id))
            .chain(self.fabrication_spools.iter().map(|sp| sp.id))
            .chain(self.coordination_views.iter().map(|cv| cv.id))
            .chain(self.ducts.iter().map(|d| d.id))
            .chain(self.pipes.iter().map(|p| p.id))
            .chain(self.mep_fittings.iter().map(|mf| mf.id))
            .chain(self.symbol_names.iter().map(|sn| sn.symbol_id))
            .chain(self.compound_types.iter().map(|ct| ct.type_id))
        {
            if id > max_id {
                max_id = id;
            }
        }
        if let Some(ref pc) = self.project_coordinates {
            max_id = max_id.max(pc.project_base_point_id).max(pc.survey_point_id);
        }
        max_id
    }

    fn encode_global_latest(&self) -> Result<Vec<u8>, WriteError> {
        let mut raw = Vec::new();
        raw.extend_from_slice(b"RGLB");
        raw.extend_from_slice(&self.info.release.to_le_bytes());
        raw.extend_from_slice(&self.info.increments.to_le_bytes());
        raw.extend_from_slice(&(self.elements.len() as u32).to_le_bytes());
        raw.extend_from_slice(&(self.levels.len() as u32).to_le_bytes());
        raw.extend_from_slice(&(self.worksets.len() as u32).to_le_bytes());
        let mut out = Vec::new();
        out.extend_from_slice(&5u64.to_le_bytes());
        out.extend_from_slice(&gzip(&raw)?);
        Ok(out)
    }

    fn encode_document_increment_table(&self) -> Result<Vec<u8>, WriteError> {
        let mut raw = Vec::new();
        raw.extend_from_slice(b"RDIT");
        raw.extend_from_slice(&self.info.increments.to_le_bytes());
        let guid_w = wide_utf16(&self.info.guid);
        raw.extend_from_slice(&(self.info.guid.encode_utf16().count() as u32).to_le_bytes());
        raw.extend_from_slice(&guid_w);
        let mut out = Vec::new();
        out.extend_from_slice(&1u64.to_le_bytes());
        out.extend_from_slice(&gzip(&raw)?);
        Ok(out)
    }

    fn encode_content_documents(&self) -> Result<Vec<u8>, WriteError> {
        let mut raw = Vec::new();
        raw.extend_from_slice(b"RCDS");
        raw.extend_from_slice(&(self.rvt_links.len() as u32).to_le_bytes());
        raw.extend_from_slice(&(self.family_geometry_symbols.len() as u32).to_le_bytes());
        let mut out = Vec::new();
        out.extend_from_slice(&1u64.to_le_bytes());
        out.extend_from_slice(&gzip(&raw)?);
        Ok(out)
    }

    fn encode_element_table(&self) -> Vec<u8> {
        let mut ids: Vec<u32> = Vec::new();
        ids.extend(self.elements.iter().map(|e| e.id));
        ids.extend(self.levels.iter().map(|l| l.id));
        ids.extend(self.types.iter().map(|t| t.id));
        ids.extend(self.compound_types.iter().map(|ct| ct.type_id));
        ids.extend(self.materials.iter().map(|m| m.id));
        ids.extend(self.sketch_lines.iter().map(|sl| sl.id));
        ids.extend(self.grids.iter().map(|g| g.id));
        ids.extend(self.phases.iter().map(|p| p.id));
        ids.extend(self.mep_system_types.iter().map(|st| st.id));
        ids.extend(self.mep_systems.iter().map(|s| s.id));
        ids.extend(self.family_geometry_symbols.iter().map(|s| s.symbol_id));
        ids.extend(self.placed_family_geometries.iter().map(|p| p.id));
        ids.extend(self.direct_geometry_elements.iter().map(|d| d.id));
        ids.extend(self.schedules.iter().map(|s| s.id));
        ids.extend(self.annotation_tags.iter().map(|t| t.id));
        ids.extend(self.dimensions.iter().map(|d| d.id));
        ids.extend(self.rebar_bar_types.iter().map(|bt| bt.id));
        ids.extend(self.rebars.iter().map(|r| r.id));
        ids.extend(self.toposurfaces.iter().map(|t| t.id));
        ids.extend(self.building_pads.iter().map(|p| p.id));
        ids.extend(self.design_option_sets.iter().map(|s| s.id));
        ids.extend(self.design_options.iter().map(|o| o.id));
        if let Some(ref pc) = self.project_coordinates {
            ids.push(pc.project_base_point_id);
            ids.push(pc.survey_point_id);
        }
        for lk in &self.rvt_links {
            ids.push(lk.id);
            ids.push(lk.link_type_id);
        }
        ids.extend(self.view_filters.iter().map(|f| f.id));
        ids.extend(self.view_templates.iter().map(|t| t.id));
        ids.extend(self.filled_regions.iter().map(|fr| fr.id));
        ids.extend(self.detail_lines.iter().map(|dl| dl.id));
        ids.extend(self.keynote_tags.iter().map(|kt| kt.id));
        ids.extend(self.revisions.iter().map(|r| r.id));
        for rc in &self.revision_clouds {
            ids.push(rc.id);
            if let Some(tid) = rc.tag_id {
                ids.push(tid);
            }
        }
        ids.extend(self.family_constraints.iter().map(|c| c.id));
        ids.extend(self.electrical_circuit_loads.iter().map(|e| e.id));
        ids.extend(self.analytical_nodes.iter().map(|n| n.id));
        ids.extend(self.analytical_members.iter().map(|m| m.id));
        ids.extend(self.load_cases.iter().map(|lc| lc.id));
        ids.extend(self.structural_loads.iter().map(|sl| sl.id));
        ids.extend(self.title_blocks.iter().map(|tb| tb.id));
        ids.extend(self.energy_spaces.iter().map(|sp| sp.id));
        ids.extend(self.hvac_zones.iter().map(|z| z.id));
        ids.extend(self.area_schemes.iter().map(|sc| sc.id));
        ids.extend(self.areas.iter().map(|a| a.id));
        ids.extend(self.color_fill_schemes.iter().map(|cf| cf.id));
        ids.extend(self.model_group_types.iter().map(|gt| gt.id));
        ids.extend(self.model_group_instances.iter().map(|gi| gi.id));
        ids.extend(self.assemblies.iter().map(|asm| asm.id));
        ids.extend(self.detail_components.iter().map(|dc| dc.id));
        ids.extend(self.structural_connections.iter().map(|sc| sc.id));
        // Pad with 5 deterministic non-colliding sentinel IDs so table record stride inference is unambiguous.
        let existing: BTreeSet<u32> = ids.iter().copied().collect();
        let mut added_sentinels = 0usize;
        let mut candidate: u32 = 900_001;
        while added_sentinels < 5 {
            if candidate != 0 && candidate != u32::MAX && !existing.contains(&candidate) {
                ids.push(candidate);
                added_sentinels += 1;
            }
            candidate = candidate.wrapping_add(1);
        }
        ids.sort_unstable();
        ids.dedup();

        let mut out = vec![0xaa, 0x05];
        out.extend_from_slice(&(ids.len() as u32).to_le_bytes());
        for id in &ids {
            if self.is_wide() {
                out.extend_from_slice(&u64::from(*id).to_le_bytes());
                out.extend_from_slice(&[0; 12]);
                out.extend_from_slice(&u64::from(*id).to_le_bytes());
                out.extend_from_slice(&u64::MAX.to_le_bytes());
                out.extend_from_slice(&[0; 4]);
            } else {
                out.extend_from_slice(&id.to_le_bytes());
                out.extend_from_slice(&id.to_le_bytes());
                out.extend_from_slice(&[0; 16]);
                out.extend_from_slice(&u32::MAX.to_le_bytes());
            }
        }
        out.extend_from_slice(&[0; 19]);
        out
    }

    fn encode_partitions(&self, symbol_boxes: &BTreeMap<u32, [f64; 6]>) -> Result<Vec<(u32, Vec<u8>)>, WriteError> {
        let wide = self.is_wide();
        let part_map: BTreeMap<u32, u32> = self.partition_assignments.iter().copied().collect();
        let tag_map: BTreeMap<u32, u16> = self.class_tag_overrides.iter().copied().collect();
        let part_of = |id: u32| part_map.get(&id).copied().unwrap_or(21);
        let sketch_part_of = |sl: &SketchLineSpec| part_map.get(&sl.id).or_else(|| part_map.get(&sl.owner_id)).copied().unwrap_or(21);

        let mut buckets: BTreeMap<u32, Vec<u8>> = BTreeMap::new();
        buckets.entry(21).or_default();

        let mut phase_refs_map: BTreeMap<u32, Vec<u64>> = BTreeMap::new();
        for ep in &self.element_phases {
            let mut pr = vec![u64::from(ep.created_phase_id)];
            if let Some(d) = ep.demolished_phase_id {
                pr.push(u64::from(d));
            }
            pr.sort_unstable();
            pr.dedup();
            phase_refs_map.insert(ep.element_id, pr);
        }

        for e in &self.elements {
            let out = buckets.entry(part_of(e.id)).or_default();
            let class_tag = tag_map.get(&e.id).copied().unwrap_or(100);
            let mut elem_owned;
            let elem_ref = if let Some(extra_phases) = phase_refs_map.get(&e.id) {
                elem_owned = e.clone();
                elem_owned.refs.extend_from_slice(extra_phases);
                elem_owned.refs.sort_unstable();
                elem_owned.refs.dedup();
                &elem_owned
            } else {
                e
            };
            if wide {
                out.extend_from_slice(&encode_record64(elem_ref, &[], class_tag));
            } else {
                out.extend_from_slice(&encode_record32(elem_ref, &[], class_tag));
                out.extend_from_slice(&[0x44; 5]);
            }
        }
        for sl in &self.sketch_lines {
            let out = buckets.entry(sketch_part_of(sl)).or_default();
            let elem = ElementSpec {
                id: sl.id,
                category: CategoryId::SketchLines,
                placed: true,
                bbox: sl.bbox,
                refs: vec![u64::from(sl.level_id)],
            };
            let refs2 = [u64::from(sl.owner_id)];
            if wide {
                out.extend_from_slice(&encode_record64(&elem, &refs2, 100));
            } else {
                out.extend_from_slice(&encode_record32(&elem, &refs2, 100));
                out.extend_from_slice(&[0x44; 5]);
            }
        }
        for l in &self.levels {
            let out = buckets.entry(21).or_default();
            if wide {
                out.extend_from_slice(&encode_level64(l));
            } else {
                out.extend_from_slice(&encode_level32(l));
                out.extend_from_slice(&[0x44; 3]);
            }
        }
        for t in &self.types {
            let out = buckets.entry(21).or_default();
            if wide {
                out.extend_from_slice(&encode_type64(t));
            } else {
                out.extend_from_slice(&encode_type32(t));
                out.extend_from_slice(&[0x44; 3]);
            }
        }
        for m in &self.materials {
            let out = buckets.entry(21).or_default();
            let mat_type = TypeSpec { id: m.id, category: CategoryId::Material };
            if wide {
                out.extend_from_slice(&encode_type64(&mat_type));
            } else {
                out.extend_from_slice(&encode_type32(&mat_type));
                out.extend_from_slice(&[0x44; 3]);
            }
        }
        for m in &self.materials {
            buckets.entry(21).or_default().extend_from_slice(&encode_material_object(m, wide));
        }
        for ct in &self.compound_types {
            buckets.entry(21).or_default().extend_from_slice(&phase3::encode_compound_type_data(ct, self.info.release));
        }
        for wg in &self.wall_geometries {
            buckets.entry(part_of(wg.element_id)).or_default().extend_from_slice(&phase3::encode_wall_geometry_data(wg, self.info.release));
        }
        for sl in &self.sketch_lines {
            buckets.entry(sketch_part_of(sl)).or_default().extend_from_slice(&phase4::encode_sketch_line_data(sl, wide));
        }
        for d in &self.ducts {
            buckets.entry(part_of(d.id)).or_default().extend_from_slice(&phase5::encode_duct_data(d, wide));
        }
        for p in &self.pipes {
            buckets.entry(part_of(p.id)).or_default().extend_from_slice(&phase5::encode_pipe_data(p, wide));
        }
        for mf in &self.mep_fittings {
            let data = phase6::encode_mep_fitting_data(mf, wide);
            if !data.is_empty() {
                buckets.entry(part_of(mf.id)).or_default().extend_from_slice(&data);
            }
        }
        for ri in &self.room_identities {
            buckets.entry(part_of(ri.element_id)).or_default().extend_from_slice(&phase3::encode_room_identity_data(ri, wide));
        }
        for sn in &self.symbol_names {
            buckets.entry(part_of(sn.symbol_id)).or_default().extend_from_slice(&phase4::encode_symbol_name_entry(sn, wide));
        }
        for l in &self.levels {
            buckets.entry(21).or_default().extend_from_slice(&encode_level_name_block(l, wide));
        }
        for g in &self.grids {
            let out = buckets.entry(part_of(g.id)).or_default();
            if let Ok(bbox) = g.validate_and_box() {
                let grid_el = ElementSpec { id: g.id, category: CategoryId::Grid, placed: true, bbox, refs: Vec::new() };
                if wide {
                    out.extend_from_slice(&encode_record64(&grid_el, &[], PLANE_TAG));
                } else {
                    out.extend_from_slice(&encode_record32(&grid_el, &[], PLANE_TAG));
                    out.extend_from_slice(&[0x44; 3]);
                }
            }
            out.extend_from_slice(&phase7::encode_grid_curve_data(g, wide));
            out.extend_from_slice(&phase7::encode_grid_label_hint(g));
        }
        if wide && self.phases.len() >= 2 {
            buckets.entry(21).or_default().extend_from_slice(&phase7::encode_phases_block(&self.phases));
        }
        if wide && !self.mep_systems.is_empty() {
            let type_domains: BTreeMap<u32, MepSystemDomain> =
                self.mep_system_types.iter().map(|st| (st.id, st.classification.domain())).collect();
            let elem_cats: BTreeMap<u32, CategoryId> = self.elements.iter().map(|e| (e.id, e.category)).collect();
            for st in &self.mep_system_types {
                let block = phase7::encode_native_system_type_object(st);
                if !block.is_empty() {
                    buckets.entry(21).or_default().extend_from_slice(&block);
                }
            }
            let mut elem_to_systems: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
            for s in &self.mep_systems {
                if let Some(&domain) = type_domains.get(&s.type_id) {
                    let block = phase7::encode_native_system_object(s, domain);
                    if !block.is_empty() {
                        buckets.entry(21).or_default().extend_from_slice(&block);
                    }
                    if matches!(domain, MepSystemDomain::Hvac | MepSystemDomain::Piping) {
                        for &mid in &s.member_ids {
                            elem_to_systems.entry(mid).or_default().push(s.id);
                        }
                    }
                }
            }
            for (eid, sids) in elem_to_systems {
                if let Some(&cat) = elem_cats.get(&eid) {
                    let block = phase7::encode_native_element_system_link(eid, cat, &sids);
                    if !block.is_empty() {
                        buckets.entry(part_of(eid)).or_default().extend_from_slice(&block);
                    }
                }
            }
        }

        // Phase 8: Native GElement family geometry symbols, placed instances, and direct-body elements.
        if !self.family_geometry_symbols.is_empty()
            || !self.placed_family_geometries.is_empty()
            || !self.direct_geometry_elements.is_empty()
        {
            let symbol_cats: BTreeMap<u32, CategoryId> = self.family_geometry_symbols.iter().map(|s| (s.symbol_id, s.category)).collect();

            for sym in &self.family_geometry_symbols {
                let sym_part = sym.partition_id.unwrap_or(21);
                let out = buckets.entry(sym_part).or_default();
                let local_box = symbol_boxes.get(&sym.symbol_id).copied().unwrap_or([0.0; 6]);
                let local_feet =
                    FeetBox::from_feet([local_box[0], local_box[1], local_box[2]], [local_box[3], local_box[4], local_box[5]])?;
                let sym_rec = ElementSpec { id: sym.symbol_id, category: sym.category, placed: false, bbox: local_feet, refs: Vec::new() };
                if wide {
                    out.extend_from_slice(&encode_record64(&sym_rec, &[], 100));
                } else {
                    out.extend_from_slice(&encode_record32(&sym_rec, &[], 100));
                    out.extend_from_slice(&[0x44; 5]);
                }
                let sn = SymbolNameSpec {
                    symbol_id: sym.symbol_id,
                    category: sym.category,
                    name: format!("{}: {}", sym.family_name, sym.type_name),
                };
                out.extend_from_slice(&phase4::encode_symbol_name_entry(&sn, wide));
                if wide {
                    out.extend_from_slice(&phase8::encode_symbol_gelement(sym, local_box));
                }
            }

            for placed in &self.placed_family_geometries {
                if let (Some(&local_box), Some(&cat)) = (symbol_boxes.get(&placed.symbol_id), symbol_cats.get(&placed.symbol_id)) {
                    // `bimcraft-rvt::generic::fits` compares `r.bbox` against `placed_box(symbol.whole, placed.transform)`
                    // to recognize shared instancing (`own: false`).
                    let world_box_arr = placed.transform.transform_box_ft(local_box);
                    let world_box = FeetBox::from_feet(
                        [world_box_arr[0], world_box_arr[1], world_box_arr[2]],
                        [world_box_arr[3], world_box_arr[4], world_box_arr[5]],
                    )?;
                    let mut refs = vec![u64::from(placed.level_id), u64::from(placed.symbol_id)];
                    if let Some(extra_phases) = phase_refs_map.get(&placed.id) {
                        refs.extend_from_slice(extra_phases);
                        refs.sort_unstable();
                        refs.dedup();
                    }
                    let elem = ElementSpec { id: placed.id, category: cat, placed: true, bbox: world_box, refs };
                    let out = buckets.entry(placed.partition_id.unwrap_or(21)).or_default();
                    if wide {
                        out.extend_from_slice(&encode_record64(&elem, &[], 100));
                        out.extend_from_slice(&phase8::encode_placed_gelement(placed, world_box_arr));
                    } else {
                        out.extend_from_slice(&encode_record32(&elem, &[], 100));
                        out.extend_from_slice(&[0x44; 5]);
                    }
                }
            }

            for direct in &self.direct_geometry_elements {
                let world_box = phase8::direct_element_bounds(direct)?;
                let world_box_arr = world_box.to_array();
                let mut refs = vec![u64::from(direct.level_id)];
                if let Some(extra_phases) = phase_refs_map.get(&direct.id) {
                    refs.extend_from_slice(extra_phases);
                    refs.sort_unstable();
                    refs.dedup();
                }
                let elem = ElementSpec { id: direct.id, category: direct.category, placed: true, bbox: world_box, refs };
                let out = buckets.entry(direct.partition_id.unwrap_or(21)).or_default();
                if wide {
                    out.extend_from_slice(&encode_record64(&elem, &[], 100));
                    out.extend_from_slice(&phase8::encode_direct_gelement(direct, world_box_arr));
                } else {
                    out.extend_from_slice(&encode_record32(&elem, &[], 100));
                    out.extend_from_slice(&[0x44; 5]);
                }
            }
        }

        // Phase 9: Schedules (`OST_Schedules`), Annotation Tags (`OST_*Tags`), and Dimensions (`OST_Dimensions`).
        for s in &self.schedules {
            let out = buckets.entry(s.partition_id.unwrap_or(21)).or_default();
            let bbox = FeetBox::from_feet([0.0, 0.0, 0.0], [1.0, 1.0, 1.0])?;
            let elem = ElementSpec { id: s.id, category: CategoryId::Schedule, placed: false, bbox, refs: Vec::new() };
            if wide {
                out.extend_from_slice(&encode_record64(&elem, &[], 100));
            } else {
                out.extend_from_slice(&encode_record32(&elem, &[], 100));
                out.extend_from_slice(&[0x44; 5]);
            }
            let sn = SymbolNameSpec { symbol_id: s.id, category: CategoryId::Schedule, name: s.name.clone() };
            out.extend_from_slice(&phase4::encode_symbol_name_entry(&sn, wide));
        }
        for t in &self.annotation_tags {
            let out = buckets.entry(t.partition_id.unwrap_or(21)).or_default();
            let bbox = t.bounds_ft()?;
            let mut refs = vec![u64::from(t.view_id), u64::from(t.host_element_id)];
            refs.sort_unstable();
            refs.dedup();
            let elem = ElementSpec { id: t.id, category: t.tag_category, placed: true, bbox, refs };
            if wide {
                out.extend_from_slice(&encode_record64(&elem, &[], 100));
            } else {
                out.extend_from_slice(&encode_record32(&elem, &[], 100));
                out.extend_from_slice(&[0x44; 5]);
            }
        }
        for d in &self.dimensions {
            let out = buckets.entry(d.partition_id.unwrap_or(21)).or_default();
            let bbox = d.bounds_ft()?;
            let mut refs = Vec::with_capacity(d.references.len() + 1);
            refs.push(u64::from(d.view_id));
            for r in &d.references {
                refs.push(u64::from(r.element_id));
            }
            refs.sort_unstable();
            refs.dedup();
            let elem = ElementSpec { id: d.id, category: CategoryId::Dimension, placed: true, bbox, refs };
            if wide {
                out.extend_from_slice(&encode_record64(&elem, &[], 100));
            } else {
                out.extend_from_slice(&encode_record32(&elem, &[], 100));
                out.extend_from_slice(&[0x44; 5]);
            }
        }

        // Phase 10: Structural Rebar (`OST_Rebar`), Toposurface (`OST_Topography`), Building Pads
        // (`OST_BuildingPad`), Design Options (`OST_DesignOptionSets`/`OST_DesignOptions`),
        // Project Coordinates (`OST_ProjectBasePoint`/`OST_SharedBasePoint`), and Linked Models (`OST_RvtLinks`).
        let bar_diam_map: BTreeMap<u32, f64> = self.rebar_bar_types.iter().map(|bt| (bt.id, bt.bar_diameter_mm)).collect();
        let level_elev_m_map: BTreeMap<u32, f64> = self.levels.iter().map(|l| (l.id, l.elevation_feet * METERS_PER_FOOT)).collect();
        for bt in &self.rebar_bar_types {
            let out = buckets.entry(22).or_default();
            let bbox = FeetBox::from_feet([0.0, 0.0, 0.0], [1.0, 1.0, 1.0])?;
            let elem = ElementSpec { id: bt.id, category: CategoryId::Rebar, placed: false, bbox, refs: Vec::new() };
            if wide {
                out.extend_from_slice(&encode_record64(&elem, &[], 100));
            } else {
                out.extend_from_slice(&encode_record32(&elem, &[], 100));
                out.extend_from_slice(&[0x44; 5]);
            }
            let sn = SymbolNameSpec { symbol_id: bt.id, category: CategoryId::Rebar, name: format!("Rebar Bar: {}", bt.name) };
            out.extend_from_slice(&phase4::encode_symbol_name_entry(&sn, wide));
        }
        for r in &self.rebars {
            let diam_mm = bar_diam_map.get(&r.bar_type_id).copied().unwrap_or(16.0);
            let bbox = r.bounds_ft(diam_mm)?;
            let mut refs = vec![u64::from(r.host_element_id), u64::from(r.bar_type_id)];
            if let Some(extra_phases) = phase_refs_map.get(&r.id) {
                refs.extend_from_slice(extra_phases);
            }
            refs.sort_unstable();
            refs.dedup();
            let elem = ElementSpec { id: r.id, category: CategoryId::Rebar, placed: true, bbox, refs };
            let out = buckets.entry(r.partition_id.unwrap_or(22)).or_default();
            if wide {
                out.extend_from_slice(&encode_record64(&elem, &[], 100));
            } else {
                out.extend_from_slice(&encode_record32(&elem, &[], 100));
                out.extend_from_slice(&[0x44; 5]);
            }
        }
        for t in &self.toposurfaces {
            let bbox = t.bounds_ft()?;
            let mut refs = Vec::new();
            if let Some(mid) = t.material_id {
                refs.push(u64::from(mid));
            }
            if let Some(extra_phases) = phase_refs_map.get(&t.id) {
                refs.extend_from_slice(extra_phases);
            }
            refs.sort_unstable();
            refs.dedup();
            let elem = ElementSpec { id: t.id, category: CategoryId::Topography, placed: true, bbox, refs };
            let out = buckets.entry(t.partition_id.unwrap_or(21)).or_default();
            if wide {
                out.extend_from_slice(&encode_record64(&elem, &[], 100));
            } else {
                out.extend_from_slice(&encode_record32(&elem, &[], 100));
                out.extend_from_slice(&[0x44; 5]);
            }
        }
        for pad in &self.building_pads {
            let level_elev_m = level_elev_m_map.get(&pad.level_id).copied().unwrap_or(0.0);
            let bbox = pad.bounds_ft(level_elev_m)?;
            let mut refs = vec![u64::from(pad.toposurface_id), u64::from(pad.level_id)];
            if let Some(mid) = pad.material_id {
                refs.push(u64::from(mid));
            }
            if let Some(extra_phases) = phase_refs_map.get(&pad.id) {
                refs.extend_from_slice(extra_phases);
            }
            refs.sort_unstable();
            refs.dedup();
            let elem = ElementSpec { id: pad.id, category: CategoryId::BuildingPad, placed: true, bbox, refs };
            let out = buckets.entry(pad.partition_id.unwrap_or(21)).or_default();
            if wide {
                out.extend_from_slice(&encode_record64(&elem, &[], 100));
            } else {
                out.extend_from_slice(&encode_record32(&elem, &[], 100));
                out.extend_from_slice(&[0x44; 5]);
            }
        }
        for s in &self.design_option_sets {
            let out = buckets.entry(21).or_default();
            let bbox = FeetBox::from_feet([0.0, 0.0, 0.0], [1.0, 1.0, 1.0])?;
            let elem = ElementSpec { id: s.id, category: CategoryId::DesignOptionSet, placed: false, bbox, refs: Vec::new() };
            if wide {
                out.extend_from_slice(&encode_record64(&elem, &[], 100));
            } else {
                out.extend_from_slice(&encode_record32(&elem, &[], 100));
                out.extend_from_slice(&[0x44; 5]);
            }
        }
        for o in &self.design_options {
            let out = buckets.entry(21).or_default();
            let bbox = FeetBox::from_feet([0.0, 0.0, 0.0], [1.0, 1.0, 1.0])?;
            let elem = ElementSpec { id: o.id, category: CategoryId::DesignOption, placed: false, bbox, refs: vec![u64::from(o.set_id)] };
            if wide {
                out.extend_from_slice(&encode_record64(&elem, &[], 100));
            } else {
                out.extend_from_slice(&encode_record32(&elem, &[], 100));
                out.extend_from_slice(&[0x44; 5]);
            }
        }
        if let Some(ref pc) = self.project_coordinates {
            let out = buckets.entry(21).or_default();
            let pbp_bbox = FeetBox::from_meters(
                [pc.project_base_point_m[0] - 0.5, pc.project_base_point_m[1] - 0.5, pc.project_base_point_m[2] - 0.5],
                [pc.project_base_point_m[0] + 0.5, pc.project_base_point_m[1] + 0.5, pc.project_base_point_m[2] + 0.5],
            )?;
            let pbp_el = ElementSpec {
                id: pc.project_base_point_id,
                category: CategoryId::ProjectBasePoint,
                placed: true,
                bbox: pbp_bbox,
                refs: Vec::new(),
            };
            let sp_bbox = FeetBox::from_meters(
                [pc.survey_point_m[0] - 0.5, pc.survey_point_m[1] - 0.5, pc.survey_point_m[2] - 0.5],
                [pc.survey_point_m[0] + 0.5, pc.survey_point_m[1] + 0.5, pc.survey_point_m[2] + 0.5],
            )?;
            let sp_el = ElementSpec {
                id: pc.survey_point_id,
                category: CategoryId::SharedBasePoint,
                placed: true,
                bbox: sp_bbox,
                refs: Vec::new(),
            };
            for el in [&pbp_el, &sp_el] {
                if wide {
                    out.extend_from_slice(&encode_record64(el, &[], 100));
                } else {
                    out.extend_from_slice(&encode_record32(el, &[], 100));
                    out.extend_from_slice(&[0x44; 5]);
                }
            }
        }
        let mut emitted_link_types: BTreeSet<u32> = BTreeSet::new();
        for lk in &self.rvt_links {
            if emitted_link_types.insert(lk.link_type_id) {
                let type_out = buckets.entry(21).or_default();
                let type_bbox = FeetBox::from_meters(
                    [lk.local_bounds_m[0], lk.local_bounds_m[1], lk.local_bounds_m[2]],
                    [lk.local_bounds_m[3], lk.local_bounds_m[4], lk.local_bounds_m[5]],
                )?;
                let type_el =
                    ElementSpec { id: lk.link_type_id, category: CategoryId::RvtLink, placed: false, bbox: type_bbox, refs: Vec::new() };
                if wide {
                    type_out.extend_from_slice(&encode_record64(&type_el, &[], 100));
                } else {
                    type_out.extend_from_slice(&encode_record32(&type_el, &[], 100));
                    type_out.extend_from_slice(&[0x44; 5]);
                }
                let sn = SymbolNameSpec { symbol_id: lk.link_type_id, category: CategoryId::RvtLink, name: lk.name.clone() };
                type_out.extend_from_slice(&phase4::encode_symbol_name_entry(&sn, wide));
            }
            let part = lk.partition_id.unwrap_or(21);
            let out = buckets.entry(part).or_default();
            let world_bbox = lk.world_bounds_ft()?;
            let mut refs = vec![u64::from(lk.link_type_id)];
            if let Some(extra_phases) = phase_refs_map.get(&lk.id) {
                refs.extend_from_slice(extra_phases);
            }
            refs.sort_unstable();
            refs.dedup();
            let inst_el = ElementSpec { id: lk.id, category: CategoryId::RvtLink, placed: true, bbox: world_bbox, refs };
            if wide {
                out.extend_from_slice(&encode_record64(&inst_el, &[], 100));
            } else {
                out.extend_from_slice(&encode_record32(&inst_el, &[], 100));
                out.extend_from_slice(&[0x44; 5]);
            }
        }

        // Phase 11: 2D Filled/Masking Regions, Detail Lines, Keynote Tags, Revisions & Revision Clouds/Tags.
        for fr in &self.filled_regions {
            let part = fr.partition_id.unwrap_or(21);
            let out = buckets.entry(part).or_default();
            let el =
                ElementSpec { id: fr.id, category: fr.category(), placed: true, bbox: fr.bounds_ft()?, refs: vec![u64::from(fr.view_id)] };
            if wide {
                out.extend_from_slice(&encode_record64(&el, &[], 100));
            } else {
                out.extend_from_slice(&encode_record32(&el, &[], 100));
                out.extend_from_slice(&[0x44; 5]);
            }
        }
        for dl in &self.detail_lines {
            let part = dl.partition_id.unwrap_or(21);
            let out = buckets.entry(part).or_default();
            let el = ElementSpec {
                id: dl.id,
                category: CategoryId::DetailLine,
                placed: true,
                bbox: dl.bounds_ft()?,
                refs: vec![u64::from(dl.view_id)],
            };
            if wide {
                out.extend_from_slice(&encode_record64(&el, &[], 100));
            } else {
                out.extend_from_slice(&encode_record32(&el, &[], 100));
                out.extend_from_slice(&[0x44; 5]);
            }
        }
        for kt in &self.keynote_tags {
            let part = kt.partition_id.unwrap_or(21);
            let out = buckets.entry(part).or_default();
            let mut refs = vec![u64::from(kt.view_id)];
            if let Some(hid) = kt.host_element_id {
                refs.push(u64::from(hid));
            }
            refs.sort_unstable();
            refs.dedup();
            let el = ElementSpec { id: kt.id, category: CategoryId::KeynoteTag, placed: true, bbox: kt.bounds_ft()?, refs };
            if wide {
                out.extend_from_slice(&encode_record64(&el, &[], 100));
            } else {
                out.extend_from_slice(&encode_record32(&el, &[], 100));
                out.extend_from_slice(&[0x44; 5]);
            }
        }
        for rev in &self.revisions {
            let out = buckets.entry(21).or_default();
            let el = ElementSpec {
                id: rev.id,
                category: CategoryId::Revision,
                placed: false,
                bbox: FeetBox::from_feet([0.0, 0.0, 0.0], [1.0, 1.0, 1.0])?,
                refs: Vec::new(),
            };
            if wide {
                out.extend_from_slice(&encode_record64(&el, &[], 100));
            } else {
                out.extend_from_slice(&encode_record32(&el, &[], 100));
                out.extend_from_slice(&[0x44; 5]);
            }
        }
        for rc in &self.revision_clouds {
            let part = rc.partition_id.unwrap_or(21);
            let out = buckets.entry(part).or_default();
            let mut refs = vec![u64::from(rc.revision_id), u64::from(rc.view_or_sheet_id)];
            refs.sort_unstable();
            refs.dedup();
            let bbox = rc.bounds_ft()?;
            let el = ElementSpec { id: rc.id, category: CategoryId::RevisionCloud, placed: true, bbox, refs };
            if wide {
                out.extend_from_slice(&encode_record64(&el, &[], 100));
            } else {
                out.extend_from_slice(&encode_record32(&el, &[], 100));
                out.extend_from_slice(&[0x44; 5]);
            }
            if let Some(tid) = rc.tag_id {
                let mut trefs = vec![u64::from(rc.id), u64::from(rc.view_or_sheet_id)];
                trefs.sort_unstable();
                trefs.dedup();
                let tel = ElementSpec { id: tid, category: CategoryId::RevisionCloudTag, placed: true, bbox, refs: trefs };
                if wide {
                    out.extend_from_slice(&encode_record64(&tel, &[], 100));
                } else {
                    out.extend_from_slice(&encode_record32(&tel, &[], 100));
                    out.extend_from_slice(&[0x44; 5]);
                }
            }
        }

        // Phase 12: Family Constraints, Electrical Circuit Loads, Structural Analytical Nodes/Members/LoadCases/Loads, and Native Titleblocks.
        for c in &self.family_constraints {
            let part = c.partition_id.unwrap_or(21);
            let out = buckets.entry(part).or_default();
            let mut refs: Vec<u64> = c.target_element_ids.iter().map(|&id| u64::from(id)).collect();
            refs.sort_unstable();
            refs.dedup();
            let el = ElementSpec {
                id: c.id,
                category: CategoryId::Dimension,
                placed: false,
                bbox: FeetBox::from_feet([0.0, 0.0, 0.0], [1.0, 1.0, 1.0])?,
                refs,
            };
            if wide {
                out.extend_from_slice(&encode_record64(&el, &[], 100));
            } else {
                out.extend_from_slice(&encode_record32(&el, &[], 100));
                out.extend_from_slice(&[0x44; 5]);
            }
        }
        for ec in &self.electrical_circuit_loads {
            let part = ec.partition_id.unwrap_or(23);
            let out = buckets.entry(part).or_default();
            let refs = ec.system_id.map(|sid| vec![u64::from(sid)]).unwrap_or_default();
            let el = ElementSpec {
                id: ec.id,
                category: CategoryId::ElectricalCircuit,
                placed: false,
                bbox: FeetBox::from_feet([0.0, 0.0, 0.0], [1.0, 1.0, 1.0])?,
                refs,
            };
            if wide {
                out.extend_from_slice(&encode_record64(&el, &[], 100));
            } else {
                out.extend_from_slice(&encode_record32(&el, &[], 100));
                out.extend_from_slice(&[0x44; 5]);
            }
        }
        for n in &self.analytical_nodes {
            let part = n.partition_id.unwrap_or(22);
            let out = buckets.entry(part).or_default();
            let el = ElementSpec { id: n.id, category: CategoryId::AnalyticalNode, placed: true, bbox: n.bounds_ft()?, refs: Vec::new() };
            if wide {
                out.extend_from_slice(&encode_record64(&el, &[], 100));
            } else {
                out.extend_from_slice(&encode_record32(&el, &[], 100));
                out.extend_from_slice(&[0x44; 5]);
            }
        }
        for m in &self.analytical_members {
            let part = m.partition_id.unwrap_or(22);
            let out = buckets.entry(part).or_default();
            let mut refs = vec![u64::from(m.start_node_id), u64::from(m.end_node_id)];
            if let Some(pid) = m.physical_element_id {
                refs.push(u64::from(pid));
            }
            refs.sort_unstable();
            refs.dedup();
            let el = ElementSpec {
                id: m.id,
                category: CategoryId::AnalyticalMember,
                placed: true,
                bbox: self.analytical_member_bounds_ft(m)?,
                refs,
            };
            if wide {
                out.extend_from_slice(&encode_record64(&el, &[], 100));
            } else {
                out.extend_from_slice(&encode_record32(&el, &[], 100));
                out.extend_from_slice(&[0x44; 5]);
            }
        }
        for lc in &self.load_cases {
            let out = buckets.entry(22).or_default();
            let el = ElementSpec {
                id: lc.id,
                category: CategoryId::LoadCase,
                placed: false,
                bbox: FeetBox::from_feet([0.0, 0.0, 0.0], [1.0, 1.0, 1.0])?,
                refs: Vec::new(),
            };
            if wide {
                out.extend_from_slice(&encode_record64(&el, &[], 100));
            } else {
                out.extend_from_slice(&encode_record32(&el, &[], 100));
                out.extend_from_slice(&[0x44; 5]);
            }
        }
        for sl in &self.structural_loads {
            let part = sl.partition_id.unwrap_or(22);
            let out = buckets.entry(part).or_default();
            let mut refs = vec![u64::from(sl.load_case_id), u64::from(sl.target_id)];
            refs.sort_unstable();
            refs.dedup();
            let el = ElementSpec {
                id: sl.id,
                category: CategoryId::StructuralLoad,
                placed: true,
                bbox: self.structural_load_bounds_ft(sl)?,
                refs,
            };
            if wide {
                out.extend_from_slice(&encode_record64(&el, &[], 100));
            } else {
                out.extend_from_slice(&encode_record32(&el, &[], 100));
                out.extend_from_slice(&[0x44; 5]);
            }
        }
        for tb in &self.title_blocks {
            let part = tb.partition_id.unwrap_or(21);
            let out = buckets.entry(part).or_default();
            let el = ElementSpec {
                id: tb.id,
                category: CategoryId::TitleBlock,
                placed: true,
                bbox: tb.bounds_ft()?,
                refs: vec![u64::from(tb.sheet_id)],
            };
            if wide {
                out.extend_from_slice(&encode_record64(&el, &[], 100));
            } else {
                out.extend_from_slice(&encode_record32(&el, &[], 100));
                out.extend_from_slice(&[0x44; 5]);
            }
        }
        for sp in &self.energy_spaces {
            let part = sp.partition_id.unwrap_or(23);
            let out = buckets.entry(part).or_default();
            let mut refs = vec![u64::from(sp.level_id)];
            if let Some(rid) = sp.room_id {
                refs.push(u64::from(rid));
            }
            refs.sort_unstable();
            refs.dedup();
            let el = ElementSpec { id: sp.id, category: CategoryId::MepSpace, placed: true, bbox: sp.bounds_ft()?, refs };
            if wide {
                out.extend_from_slice(&encode_record64(&el, &[], 100));
            } else {
                out.extend_from_slice(&encode_record32(&el, &[], 100));
                out.extend_from_slice(&[0x44; 5]);
            }
        }
        for z in &self.hvac_zones {
            let part = z.partition_id.unwrap_or(23);
            let out = buckets.entry(part).or_default();
            let mut refs: Vec<u64> = z.space_ids.iter().map(|&id| u64::from(id)).collect();
            refs.sort_unstable();
            refs.dedup();
            let el = ElementSpec {
                id: z.id,
                category: CategoryId::HvacZone,
                placed: false,
                bbox: FeetBox::from_feet([0.0, 0.0, 0.0], [1.0, 1.0, 1.0])?,
                refs,
            };
            if wide {
                out.extend_from_slice(&encode_record64(&el, &[], 100));
            } else {
                out.extend_from_slice(&encode_record32(&el, &[], 100));
                out.extend_from_slice(&[0x44; 5]);
            }
        }
        for sc in &self.area_schemes {
            let out = buckets.entry(21).or_default();
            let el = ElementSpec {
                id: sc.id,
                category: CategoryId::AreaScheme,
                placed: false,
                bbox: FeetBox::from_feet([0.0, 0.0, 0.0], [1.0, 1.0, 1.0])?,
                refs: Vec::new(),
            };
            if wide {
                out.extend_from_slice(&encode_record64(&el, &[], 100));
            } else {
                out.extend_from_slice(&encode_record32(&el, &[], 100));
                out.extend_from_slice(&[0x44; 5]);
            }
        }
        for a in &self.areas {
            let part = a.partition_id.unwrap_or(21);
            let out = buckets.entry(part).or_default();
            let mut refs = vec![u64::from(a.scheme_id), u64::from(a.level_id)];
            refs.sort_unstable();
            refs.dedup();
            let el = ElementSpec { id: a.id, category: CategoryId::Area, placed: true, bbox: a.bounds_ft()?, refs };
            if wide {
                out.extend_from_slice(&encode_record64(&el, &[], 100));
            } else {
                out.extend_from_slice(&encode_record32(&el, &[], 100));
                out.extend_from_slice(&[0x44; 5]);
            }
        }
        for gi in &self.model_group_instances {
            let part = gi.partition_id.unwrap_or(21);
            let out = buckets.entry(part).or_default();
            let mut refs = vec![u64::from(gi.group_type_id), u64::from(gi.level_id)];
            refs.sort_unstable();
            refs.dedup();
            let el = ElementSpec { id: gi.id, category: CategoryId::ModelGroup, placed: true, bbox: gi.bounds_ft()?, refs };
            if wide {
                out.extend_from_slice(&encode_record64(&el, &[], 100));
            } else {
                out.extend_from_slice(&encode_record32(&el, &[], 100));
                out.extend_from_slice(&[0x44; 5]);
            }
        }
        for asm in &self.assemblies {
            let part = asm.partition_id.unwrap_or(22);
            let out = buckets.entry(part).or_default();
            let mut refs: Vec<u64> = asm.member_ids.iter().map(|&id| u64::from(id)).collect();
            if let Some(sid) = asm.sheet_id {
                refs.push(u64::from(sid));
            }
            refs.sort_unstable();
            refs.dedup();
            let el = ElementSpec { id: asm.id, category: CategoryId::Assembly, placed: true, bbox: asm.bounds_ft()?, refs };
            if wide {
                out.extend_from_slice(&encode_record64(&el, &[], 100));
            } else {
                out.extend_from_slice(&encode_record32(&el, &[], 100));
                out.extend_from_slice(&[0x44; 5]);
            }
        }
        for dc in &self.detail_components {
            let part = dc.partition_id.unwrap_or(21);
            let out = buckets.entry(part).or_default();
            let el = ElementSpec {
                id: dc.id,
                category: CategoryId::DetailComponent,
                placed: true,
                bbox: dc.bounds_ft()?,
                refs: vec![u64::from(dc.view_id)],
            };
            if wide {
                out.extend_from_slice(&encode_record64(&el, &[], 100));
            } else {
                out.extend_from_slice(&encode_record32(&el, &[], 100));
                out.extend_from_slice(&[0x44; 5]);
            }
        }
        for sc in &self.structural_connections {
            let part = sc.partition_id.unwrap_or(22);
            let out = buckets.entry(part).or_default();
            let mut refs = vec![u64::from(sc.primary_member_id)];
            if let Some(sec) = sc.secondary_member_id {
                refs.push(u64::from(sec));
            }
            refs.sort_unstable();
            refs.dedup();
            let el = ElementSpec { id: sc.id, category: CategoryId::StructuralConnection, placed: true, bbox: sc.bounds_ft()?, refs };
            if wide {
                out.extend_from_slice(&encode_record64(&el, &[], 100));
            } else {
                out.extend_from_slice(&encode_record32(&el, &[], 100));
                out.extend_from_slice(&[0x44; 5]);
            }
        }

        let mut encoded = Vec::with_capacity(buckets.len());
        for (pid, raw) in buckets {
            encoded.push((pid, paged(&encode_partition(&[&raw])?)));
        }
        Ok(encoded)
    }
}

pub(crate) fn wide_utf16(text: &str) -> Vec<u8> {
    text.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

fn encode_basic_file_info(info: &BasicInfoSpec) -> Vec<u8> {
    let mut out = vec![0x0e, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    for field in [info.release.to_string(), info.build.clone(), info.last_save_path.clone()] {
        out.extend_from_slice(&(field.encode_utf16().count() as u32).to_le_bytes());
        out.extend_from_slice(&wide_utf16(&field));
    }
    let lines: Vec<Vec<u8>> = vec![
        wide_utf16(&format!("Worksharing: {}", info.worksharing)),
        wide_utf16(&format!("Username: {}", info.username)),
        wide_utf16(&format!("Central Model Path: {}", info.central_model_path)),
        wide_utf16(&format!("Format: {}", info.release)),
        wide_utf16(&format!("Build: {}", info.build)),
        wide_utf16(&format!("Last Save Path: {}", info.last_save_path)),
        wide_utf16("Open Workset Default: 3"),
        wide_utf16(&format!("Locale when saved: {}", info.locale)),
        wide_utf16(&format!("Unique Document GUID: {}", info.guid)),
        wide_utf16(&format!("Unique Document Increments: {}", info.increments)),
        wide_utf16("IsSingleUserCloudModel: False"),
        wide_utf16(&format!("Author: {}", info.author)),
        wide_utf16(&format!("ClientAppName: {}", info.client_app)),
    ];

    for line in lines {
        out.extend_from_slice(&line);
        out.extend_from_slice(&[0x0d, 0, 0x0a, 0]);
    }
    out
}

/// Clean-room Revit 2026 `/Contents` stream (`0x05221962` chunk framing + GZIP@24 with UTF-16LE `GLOBAL` & build).
fn encode_contents_stream(info: &BasicInfoSpec) -> Result<Vec<u8>, WriteError> {
    let mut raw = Vec::new();
    raw.extend_from_slice(&0x0000_053eu32.to_le_bytes());
    raw.extend_from_slice(&[0u8; 10]);
    let global_u16 = wide_utf16("GLOBAL");
    raw.extend_from_slice(&6u32.to_le_bytes());
    raw.extend_from_slice(&global_u16);
    let build_u16 = wide_utf16(&info.build);
    raw.extend_from_slice(&(info.build.encode_utf16().count() as u32).to_le_bytes());
    raw.extend_from_slice(&build_u16);
    let gz = gzip(&raw)?;
    let mut out = Vec::with_capacity(24 + gz.len());
    out.extend_from_slice(&0x0522_1962u32.to_le_bytes());
    out.extend_from_slice(&28u32.to_le_bytes());
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0x0522_1962u32.to_le_bytes());
    out.extend_from_slice(&(gz.len() as u32).to_le_bytes());
    out.extend_from_slice(&gz);
    Ok(out)
}

fn encode_schema() -> Vec<u8> {
    let mut out = Vec::new();
    let push_class = |buf: &mut Vec<u8>, name: &str, fields: &[(&str, u8, u8)]| {
        buf.extend_from_slice(&0u16.to_le_bytes());
        buf.extend_from_slice(&(name.len() as u16).to_le_bytes());
        buf.extend_from_slice(name.as_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes()); // no base
        buf.extend_from_slice(&1u32.to_le_bytes()); // version
        buf.extend_from_slice(&(fields.len() as u32).to_le_bytes());
        for (fname, kind, modifier) in fields {
            buf.extend_from_slice(&(fname.len() as u32).to_le_bytes());
            buf.extend_from_slice(fname.as_bytes());
            if *modifier == 0 {
                buf.extend_from_slice(&u32::from(*kind).to_le_bytes());
            } else {
                buf.extend_from_slice(&[*kind, *modifier, 0, 0]);
            }
        }
        buf.extend_from_slice(&0u32.to_le_bytes());
    };

    push_class(&mut out, "Outline", &[("m_min", 5, 0)]);
    push_class(&mut out, "ElementParents", &[("m_ids", 5, 0)]);
    push_class(&mut out, "ElementHeader", &[]);
    push_class(&mut out, "Plane", &[("m_origin", 5, 0)]);
    push_class(&mut out, "CellList", &[("m_cells", 5, 0)]);
    push_class(&mut out, "VerticalRegionsStructure", &[("m_layers", 5, 0)]);
    push_class(&mut out, "Material", &[("m_name", 8, 0x60), ("m_transparency", 6, 0), ("m_color", 5, 0)]);
    push_class(&mut out, "PhysicalParamSet", &[("m_set", 5, 0)]);
    push_class(&mut out, "PatternHelper", &[("m_pattern", 5, 0)]);
    push_class(&mut out, "ProfileRoof", &[("m_sketch", 5, 0)]);
    push_class(&mut out, "Roof", &[("m_extrusion", 5, 0)]);
    push_class(&mut out, "ElementGroup", &[("m_members", 5, 0)]);
    push_class(&mut out, "Toposolid", &[("m_surface", 5, 0)]);
    push_class(&mut out, "SiteSurface", &[("m_points", 5, 0)]);
    phase7::append_mep_system_schema(&mut out);
    phase8::append_gelement_schema(&mut out);
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

fn marker() -> [u8; 8] {
    let mut m = [0xff; 8];
    m[..2].copy_from_slice(&OUTLINE_TAG.to_le_bytes());
    m[6..].copy_from_slice(&PARENTS_TAG.to_le_bytes());
    m
}

fn encode_bbox(b: &[f64; 6]) -> Vec<u8> {
    b.iter().flat_map(|v| v.to_le_bytes()).collect()
}

fn encode_refs_pair(refs: &[u64], refs2: &[u64], wide: bool) -> Vec<u8> {
    let mut f = Vec::new();
    f.extend_from_slice(&(refs.len() as u32).to_le_bytes());
    for v in refs {
        if wide {
            f.extend_from_slice(&v.to_le_bytes());
        } else {
            f.extend_from_slice(&(*v as u32).to_le_bytes());
        }
    }
    if !refs2.is_empty() {
        f.extend_from_slice(&(refs2.len() as u32).to_le_bytes());
        for v in refs2 {
            if wide {
                f.extend_from_slice(&v.to_le_bytes());
            } else {
                f.extend_from_slice(&(*v as u32).to_le_bytes());
            }
        }
        f.extend_from_slice(&0u32.to_le_bytes());
    } else if !refs.is_empty() || !wide {
        // In 64-bit (2024+) mode, `bimcraft-rvt::records::list_at` stops when `refs` is empty,
        // so empty `refs` + empty `refs2` omits the second zero count (4 bytes total instead of 8).
        f.extend_from_slice(&0u32.to_le_bytes());
    }
    f
}

fn encode_frame64(raw_id: u64, category: i64, placed: bool, bbox: [f64; 6], refs: &[u64], refs2: &[u64], class_tag: u16) -> Vec<u8> {
    let mut f = Vec::new();
    f.extend_from_slice(&raw_id.to_le_bytes());
    f.extend_from_slice(&0x8cu32.to_le_bytes());
    let constant = PARENTS_TAG.wrapping_sub(12);
    f.extend_from_slice(&constant.to_le_bytes());
    f.extend_from_slice(&0u16.to_le_bytes());
    f.extend_from_slice(&0u16.to_le_bytes());
    f.extend_from_slice(&category.to_le_bytes());
    f.extend_from_slice(&[0xff; 16]);
    f.extend_from_slice(&[0xff; 8]);
    f.extend_from_slice(&u64::MAX.to_le_bytes());
    f.extend_from_slice(&[0xff; 8]);
    f.extend_from_slice(&(if placed { KIND_PLACED } else { KIND_SYMBOL }).to_le_bytes());
    f.extend_from_slice(&0u32.to_le_bytes());
    f.extend_from_slice(&class_tag.to_le_bytes());
    f.extend_from_slice(&[0xff; 4]);
    f.extend_from_slice(&marker());
    f.extend_from_slice(&encode_bbox(&bbox));
    f.extend_from_slice(&encode_refs_pair(refs, refs2, true));
    f
}

fn encode_record64(e: &ElementSpec, refs2: &[u64], class_tag: u16) -> Vec<u8> {
    let mut f = encode_frame64(e.id.into(), e.category.as_i64(), e.placed, e.bbox.to_array(), &e.refs, refs2, class_tag);
    let size = f.len() as u32;
    f[8..12].copy_from_slice(&size.to_le_bytes());
    f.extend_from_slice(&[0; 8]);
    f.extend_from_slice(&0u32.to_le_bytes());
    f.extend_from_slice(&size.to_le_bytes());
    f
}

fn encode_level64(l: &LevelSpec) -> Vec<u8> {
    let mut f = encode_frame64(l.id.into(), CategoryId::Level.as_i64(), true, [0.0; 6], &[], &[], 100);
    f.truncate(0x50);
    f.extend_from_slice(&marker()[2..]);
    f.extend_from_slice(&2u16.to_le_bytes());
    f.extend_from_slice(&[0; 8]);
    let size = f.len() as u32;
    f[8..12].copy_from_slice(&size.to_le_bytes());
    f.extend_from_slice(&[0; 8]);
    f.extend_from_slice(&0u32.to_le_bytes());
    f.extend_from_slice(&size.to_le_bytes());
    f
}

fn encode_type64(t: &TypeSpec) -> Vec<u8> {
    let kind_word = if t.category == CategoryId::Material { KIND_MATERIAL } else { KIND_TYPE };
    let mut f = encode_frame64(t.id.into(), t.category.as_i64(), true, [0.0; 6], &[], &[], 100);
    f.truncate(0x50);
    f[0x42..0x46].copy_from_slice(&kind_word.to_le_bytes());
    f.extend_from_slice(&marker()[2..]);
    f.extend_from_slice(&2u32.to_le_bytes());
    f.extend_from_slice(&0u64.to_le_bytes());
    f.extend_from_slice(&u64::from(t.id).to_le_bytes());
    let size = f.len() as u32;
    f[8..12].copy_from_slice(&size.to_le_bytes());
    f.extend_from_slice(&[0; 8]);
    f.extend_from_slice(&0u32.to_le_bytes());
    f.extend_from_slice(&size.to_le_bytes());
    f
}

fn encode_record32(e: &ElementSpec, refs2: &[u64], class_tag: u16) -> Vec<u8> {
    let mut f = Vec::new();
    f.extend_from_slice(&e.id.to_le_bytes());
    f.extend_from_slice(&0u32.to_le_bytes());
    f.extend_from_slice(&HEADER_TAG.to_le_bytes());
    f.extend_from_slice(&0u32.to_le_bytes());
    f.extend_from_slice(&e.category.as_i64().to_le_bytes());
    f.extend_from_slice(&[0xff; 8]);
    f.extend_from_slice(&u32::MAX.to_le_bytes());
    f.extend_from_slice(&[0xff; 4]);
    f.extend_from_slice(&(if e.placed { KIND_PLACED } else { KIND_SYMBOL }).to_le_bytes());
    f.extend_from_slice(&0u32.to_le_bytes());
    f.extend_from_slice(&class_tag.to_le_bytes());
    f.extend_from_slice(&[0xff; 4]);
    f.extend_from_slice(&marker());
    f.extend_from_slice(&encode_bbox(&e.bbox.to_array()));
    f.extend_from_slice(&encode_refs_pair(&e.refs, refs2, false));
    let size = f.len() as u32;
    f[4..8].copy_from_slice(&size.to_le_bytes());
    f
}

fn encode_level32(l: &LevelSpec) -> Vec<u8> {
    let mut f = Vec::new();
    f.extend_from_slice(&l.id.to_le_bytes());
    f.extend_from_slice(&66u32.to_le_bytes());
    f.extend_from_slice(&HEADER_TAG.to_le_bytes());
    f.extend_from_slice(&0u32.to_le_bytes());
    f.extend_from_slice(&CategoryId::Level.as_i64().to_le_bytes());
    f.extend_from_slice(&[0; 8]);
    f.extend_from_slice(&u32::MAX.to_le_bytes());
    f.extend_from_slice(&[0xff; 4]);
    f.extend_from_slice(&KIND_PLACED.to_le_bytes());
    f.extend_from_slice(&[0; 10]);
    f.extend_from_slice(&marker()[2..]);
    f.extend_from_slice(&[0; 8]);
    f
}

fn encode_type32(t: &TypeSpec) -> Vec<u8> {
    let kind_word = if t.category == CategoryId::Material { KIND_MATERIAL } else { KIND_TYPE };
    let mut f = Vec::new();
    f.extend_from_slice(&t.id.to_le_bytes());
    f.extend_from_slice(&66u32.to_le_bytes());
    f.extend_from_slice(&HEADER_TAG.to_le_bytes());
    f.extend_from_slice(&0u32.to_le_bytes());
    f.extend_from_slice(&t.category.as_i64().to_le_bytes());
    f.extend_from_slice(&[0; 8]);
    f.extend_from_slice(&u32::MAX.to_le_bytes());
    f.extend_from_slice(&[0xff; 4]);
    f.extend_from_slice(&kind_word.to_le_bytes());
    f.extend_from_slice(&[0; 10]);
    f.extend_from_slice(&marker()[2..]);
    f.extend_from_slice(&2u32.to_le_bytes());
    f.extend_from_slice(&0u32.to_le_bytes());
    f.extend_from_slice(&t.id.to_le_bytes());
    f
}

fn encode_level_name_block(l: &LevelSpec, wide: bool) -> Vec<u8> {
    let mut b = vec![0x11; 7];
    if wide {
        b.extend_from_slice(&u64::from(l.id).to_le_bytes());
        b.extend_from_slice(&[0xff; 56]);
    } else {
        b.extend_from_slice(&l.id.to_le_bytes());
        b.extend_from_slice(&[0xff; 28]);
    }
    b.extend_from_slice(&[0, 0, 0]);
    b.extend_from_slice(&(l.name.encode_utf16().count() as u32).to_le_bytes());
    b.extend_from_slice(&wide_utf16(&l.name));
    b.extend_from_slice(if wide { &[0xff; 8][..] } else { &[0xff; 4][..] });
    b.extend_from_slice(&[0, 1]);
    b.extend_from_slice(&0.0f64.to_le_bytes());
    if wide {
        b.extend_from_slice(&u64::from(l.id).to_le_bytes());
    } else {
        b.extend_from_slice(&l.id.to_le_bytes());
    }
    b.push(u8::from(l.building_story));
    b.extend_from_slice(&[0x22; 10]);
    b.extend_from_slice(&[5, 0, 0, 0]);
    b.extend_from_slice(&PLANE_TAG.to_le_bytes());
    let filler: Vec<u8> = (0..49u8).map(|i| 0x30 + i).collect();
    b.extend_from_slice(&filler);
    let feet = l.elevation_feet.to_le_bytes();
    b.extend_from_slice(&feet);
    b.extend_from_slice(&[0x55; 100]);
    b.extend_from_slice(&filler[25..]);
    b.extend_from_slice(&feet);
    b.extend_from_slice(&[0x66; 0x300]);
    b
}

fn encode_material_object(m: &MaterialSpec, wide: bool) -> Vec<u8> {
    let mut b = vec![1, 0, 0, 0];
    if wide {
        b.extend_from_slice(&u64::from(m.id).to_le_bytes());
        // TAG_AFTER_ID_64 = 0x47 bytes past id_at (id itself is 8 bytes -> 0x47 - 8 = 63 bytes)
        b.extend_from_slice(&[0u8; 0x47 - 8]);
    } else {
        b.extend_from_slice(&m.id.to_le_bytes());
        // TAG_AFTER_ID_32 = 0x27 bytes past id_at, ending with [0, 0, 0, 0xff, 0xff, 0xff, 0xff]
        b.extend_from_slice(&[0u8; 0x27 - 4 - 7]);
        b.extend_from_slice(&[0, 0, 0, 0xff, 0xff, 0xff, 0xff]);
    }
    b.extend_from_slice(&MATERIAL_TAG.to_le_bytes());
    b.extend_from_slice(&0u32.to_le_bytes());
    b.extend_from_slice(&0u32.to_le_bytes());
    b.extend_from_slice(&(m.name.encode_utf16().count() as u32).to_le_bytes());
    b.extend_from_slice(&wide_utf16(&m.name));
    b.extend_from_slice(&m.transparency.to_le_bytes());
    let rgb = m.rgb.unwrap_or([200, 200, 200]);
    let color: u32 = u32::from(rgb[0]) | (u32::from(rgb[1]) << 8) | (u32::from(rgb[2]) << 16);
    b.extend_from_slice(&color.to_le_bytes());
    b
}

pub(crate) fn gzip(data: &[u8]) -> Result<Vec<u8>, WriteError> {
    let mut out = vec![0x1f, 0x8b, 0x08, 0, 0, 0, 0, 0, 0, 0x0b];
    let mut deflate = DeflateEncoder::new(&mut out, Compression::fast());
    deflate.write_all(data)?;
    deflate.finish()?;
    let mut crc = Crc::new();
    crc.update(data);
    out.extend_from_slice(&crc.sum().to_le_bytes());
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    Ok(out)
}

fn encode_global(data: &[u8]) -> Result<Vec<u8>, WriteError> {
    let mut out = vec![1, 0, 0, 0, 0, 0, 0, 0];
    out.extend_from_slice(&gzip(data)?);
    Ok(out)
}

fn encode_partition(chunks: &[&[u8]]) -> Result<Vec<u8>, WriteError> {
    let total_uncompressed: u32 = chunks.iter().map(|c| c.len() as u32).fold(0u32, u32::saturating_add);
    let mut out = Vec::with_capacity(44 + chunks.len() * 64);
    out.extend_from_slice(&9u64.to_le_bytes());
    out.extend_from_slice(&(chunks.len() as u32).to_le_bytes());
    out.extend_from_slice(&total_uncompressed.to_le_bytes());
    out.resize(44, 0u8);
    for (i, chunk) in chunks.iter().enumerate() {
        out.extend_from_slice(&gzip(chunk)?);
        if i + 1 < chunks.len() {
            out.extend_from_slice(&[0u8; 32]);
        }
    }
    Ok(out)
}

fn paged(payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + payload.len() / PAGE_PAYLOAD * (PAGE_STORED - PAGE_PAYLOAD));
    for (page_idx, chunk) in payload.chunks(PAGE_PAYLOAD).enumerate() {
        out.extend_from_slice(chunk);
        if chunk.len() == PAGE_PAYLOAD {
            let mut crc = Crc::new();
            crc.update(chunk);
            out.extend_from_slice(&(page_idx as u32).to_le_bytes());
            out.extend_from_slice(&(PAGE_PAYLOAD as u32).to_le_bytes());
            out.extend_from_slice(&crc.sum().to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
        }
    }
    out
}

/// Wraps the clean-room PNG thumbnail in a Revit 2026 `0x05221962` `FilePreview`/`ARasterImage`
/// header + `u32 png_len` prefix + 40-byte image metrics trailer for `/RevitPreview4.0`.
fn encode_revit_preview_stream(width: u32, height: u32) -> Result<Vec<u8>, WriteError> {
    let w = width.clamp(1, 64);
    let h = height.clamp(1, 64);
    let png = encode_clean_room_preview_png(w, h)?;
    let mut out = Vec::with_capacity(240 + png.len() + 40);
    let push_ascii_field = |buf: &mut Vec<u8>, name: &str, kind: [u8; 4]| {
        buf.extend_from_slice(&(name.len() as u32).to_le_bytes());
        buf.extend_from_slice(name.as_bytes());
        buf.extend_from_slice(&kind);
    };
    out.extend_from_slice(&0x0522_1962u32.to_le_bytes());
    out.extend_from_slice(&28u32.to_le_bytes());
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0x0522_1962u32.to_le_bytes());
    out.extend_from_slice(&[0x0c, 0x80, 0x00, 0x00]);
    out.extend_from_slice(&(11u16).to_le_bytes());
    out.extend_from_slice(b"FilePreview");
    out.extend_from_slice(&[0, 0, 7, 0, 0, 0, 1, 0, 0, 0]);
    push_ascii_field(&mut out, "m_pAImage", [0x0e, 0x01, 0x00, 0x00]);
    out.extend_from_slice(&[0, 0, 0, 0, 0xff, 0xff, 0xff, 0xff, 0x0d, 0x80, 0x00, 0x00]);
    out.extend_from_slice(&(12u16).to_le_bytes());
    out.extend_from_slice(b"ARasterImage");
    out.extend_from_slice(&[0, 0, 3, 0, 0, 0, 7, 0, 0, 0]);
    push_ascii_field(&mut out, "m_compressedImage", [0x02, 0x50, 0x00, 0x00]);
    push_ascii_field(&mut out, "m_dpiX", [0x07, 0x00, 0x00, 0x00]);
    push_ascii_field(&mut out, "m_dpiY", [0x07, 0x00, 0x00, 0x00]);
    push_ascii_field(&mut out, "m_widthInFeet", [0x07, 0x00, 0x00, 0x00]);
    push_ascii_field(&mut out, "m_heightInFeet", [0x07, 0x00, 0x00, 0x00]);
    push_ascii_field(&mut out, "m_width", [0x04, 0x00, 0x00, 0x00]);
    push_ascii_field(&mut out, "m_height", [0x04, 0x00, 0x00, 0x00]);
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&(png.len() as u32).to_le_bytes());
    out.extend_from_slice(&png);
    let dpi: f64 = 96.0;
    let w_ft = f64::from(w) / (dpi * 12.0);
    let h_ft = f64::from(h) / (dpi * 12.0);
    out.extend_from_slice(&dpi.to_le_bytes());
    out.extend_from_slice(&dpi.to_le_bytes());
    out.extend_from_slice(&w_ft.to_le_bytes());
    out.extend_from_slice(&h_ft.to_le_bytes());
    out.extend_from_slice(&w.to_le_bytes());
    out.extend_from_slice(&h.to_le_bytes());
    Ok(out)
}

/// Generates a minimal, clean-room PNG thumbnail (solid slate-blue tile, zero external assets).
fn encode_clean_room_preview_png(width: u32, height: u32) -> Result<Vec<u8>, WriteError> {
    fn push_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(kind);
        out.extend_from_slice(data);
        let mut crc = Crc::new();
        crc.update(kind);
        crc.update(data);
        out.extend_from_slice(&crc.sum().to_be_bytes());
    }
    let w = width.clamp(1, 64);
    let h = height.clamp(1, 64);
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&w.to_be_bytes());
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    let mut row = Vec::with_capacity(1 + (w as usize) * 3);
    row.push(0);
    for _ in 0..w {
        row.extend_from_slice(&[42, 74, 112]);
    }
    let mut raw = Vec::with_capacity((h as usize) * row.len());
    for _ in 0..h {
        raw.extend_from_slice(&row);
    }
    let mut z = ZlibEncoder::new(Vec::new(), Compression::default());
    z.write_all(&raw)?;
    let idat = z.finish()?;
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    push_chunk(&mut out, b"IHDR", &ihdr);
    push_chunk(&mut out, b"IDAT", &idat);
    push_chunk(&mut out, b"IEND", &[]);
    Ok(out)
}

pub(crate) fn xml_escape_attr(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

/// Clean-room Revit 2026 UTF-16LE XML manifest for `/TransmissionData` (4-byte LE char count prefix, no BOM, `version="5"`).
fn encode_transmission_data(guid: &str, kind: DocumentKind) -> Vec<u8> {
    let kind_str = match kind {
        DocumentKind::ProjectRvt => "Project",
        DocumentKind::FamilyRfa => "Family",
    };
    let escaped_guid = xml_escape_attr(guid);
    let xml = format!(
        "<?xml version=\"1.0\"?>\r\n<TransmissionData isTransmitted=\"false\" userData=\"\" version=\"5\" documentKind=\"{kind_str}\" documentGuid=\"{escaped_guid}\"/>\r\n"
    );
    let utf16_units = xml.encode_utf16().count() as u32;
    let mut out = Vec::with_capacity(4 + (utf16_units as usize) * 2);
    out.extend_from_slice(&utf16_units.to_le_bytes());
    out.extend_from_slice(&wide_utf16(&xml));
    out
}

pub(crate) fn write_bytes_atomically(path: &Path, bytes: &[u8]) -> Result<usize, WriteError> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    let seq = TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("revcraft");
    let tmp_name = format!(".{file_name}.tmp.{}.{seq}", std::process::id());
    let tmp_path = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(tmp_name),
        _ => std::path::PathBuf::from(tmp_name),
    };
    let write_res = (|| -> std::io::Result<()> {
        let mut f = std::fs::File::create(&tmp_path)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(WriteError::Io(err));
    }
    if let Err(err) = std::fs::rename(&tmp_path, path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(WriteError::Io(err));
    }
    Ok(bytes.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use bimcraft_rvt::{Limits, Revit};

    #[test]
    fn rvt_2024_project_round_trips_through_bimcraft_rvt_reader_and_cfb() {
        let mut writer = RvtWriter::new_project(2024, "C:\\Projects\\BrooklynStudio.rvt");
        writer
            .with_worksharing("revcraft://central/brooklyn-studio", "joel")
            .add_level(LevelSpec::from_meters(100, "Level 1", 0.0).unwrap())
            .add_level(LevelSpec::from_meters(101, "Level 2", 3.6).unwrap())
            .add_type(TypeSpec { id: 200, category: CategoryId::Wall })
            .add_material(MaterialSpec {
                id: 300,
                name: "Cast-in-Place Concrete".to_string(),
                rgb: Some([170, 175, 180]),
                transparency: 0.0,
            })
            .add_element(ElementSpec {
                id: 400,
                category: CategoryId::Wall,
                placed: true,
                bbox: FeetBox::from_meters([0.0, 0.0, 0.0], [6.0, 0.2, 3.6]).unwrap(),
                refs: vec![100, 200],
            })
            .add_element(ElementSpec {
                id: 401,
                category: CategoryId::Column,
                placed: true,
                bbox: FeetBox::from_meters([5.8, 0.0, 0.0], [6.2, 0.4, 3.6]).unwrap(),
                refs: vec![100],
            });

        let bytes = writer.to_bytes().unwrap();

        // 1. Validate OLE2/MS-CFB container streams directly
        let cfb_doc = cfb::CompoundFile::open(Cursor::new(&bytes)).unwrap();
        assert!(cfb_doc.exists("/BasicFileInfo"));
        assert!(cfb_doc.exists("/Formats/Latest"));
        assert!(cfb_doc.exists("/Global/ElemTable"));
        assert!(cfb_doc.exists("/Partitions/21"));
        assert!(cfb_doc.exists("/RevitPreview4.0"));
        assert!(cfb_doc.exists("/TransmissionData"));

        // 2. Round-trip through BIMCraft's independent read-only bimcraft-rvt reader
        let mut rvt = Revit::from_bytes(bytes.clone(), Limits::default()).unwrap();
        let info_bytes = rvt.read_stream(bimcraft_rvt::BASIC_FILE_INFO).unwrap();
        let info = bimcraft_rvt::info::BasicFileInfo::parse(&info_bytes).unwrap();
        assert_eq!(info.release, 2024);
        assert_eq!(info.username.as_deref(), Some("joel"));
        assert_eq!(info.central_model_path.as_deref(), Some("revcraft://central/brooklyn-studio"));
        assert_eq!(info.guid.as_deref(), Some("7f21c8a4-3b9e-4d12-9a44-1c5e8b7d2026"));

        let inv = rvt.inventory().unwrap();
        assert_eq!(inv.levels.len(), 2);
        assert_eq!(inv.levels[0].name, "Level 1");
        assert!((inv.levels[1].elevation_feet - (3.6 / METERS_PER_FOOT)).abs() < 1e-6);
        assert!(inv.elements.iter().any(|e| e.id == 400 && e.category == CategoryId::Wall.as_i64()));
        assert!(inv.elements.iter().any(|e| e.id == 401 && e.category == CategoryId::Column.as_i64()));
    }

    #[test]
    fn rfa_family_container_and_legacy_2023_rvt_round_trip_cleanly() {
        let bounds = FeetBox::from_meters([-0.5, -0.5, 0.0], [0.5, 0.5, 2.1]).unwrap();
        let family = RvtWriter::new_family(2024, "C:\\Families\\RevCraft_Door_900x2100.rfa", CategoryId::Door, bounds);
        let rfa_bytes = family.to_bytes().unwrap();

        let mut rfa = Revit::from_bytes(rfa_bytes, Limits::default()).unwrap();
        let rfa_info_bytes = rfa.read_stream(bimcraft_rvt::BASIC_FILE_INFO).unwrap();
        let rfa_info = bimcraft_rvt::info::BasicFileInfo::parse(&rfa_info_bytes).unwrap();
        assert_eq!(rfa_info.release, 2024);
        assert!(rfa_info.last_save_path.as_deref().unwrap_or("").ends_with(".rfa"));
        let rfa_inv = rfa.inventory().unwrap();
        assert_eq!(rfa_inv.levels.len(), 1);
        assert_eq!(rfa_inv.levels[0].name, "Ref. Level");
        assert!(rfa_inv.elements.iter().any(|e| e.id == 2001 && e.category == CategoryId::Door.as_i64()));

        // Legacy 2023 32-bit ElementId encoding
        let mut legacy = RvtWriter::new_project(2023, "C:\\Projects\\Legacy2023.rvt");
        legacy.add_level(LevelSpec::from_meters(10, "Ground", 0.0).unwrap()).add_element(ElementSpec {
            id: 20,
            category: CategoryId::Beam,
            placed: true,
            bbox: FeetBox::from_meters([0.0, 0.0, 3.0], [5.0, 0.3, 3.5]).unwrap(),
            refs: vec![10],
        });
        let leg_bytes = legacy.to_bytes().unwrap();
        let mut leg_rvt = Revit::from_bytes(leg_bytes, Limits::default()).unwrap();
        let leg_info_bytes = leg_rvt.read_stream(bimcraft_rvt::BASIC_FILE_INFO).unwrap();
        assert_eq!(bimcraft_rvt::info::BasicFileInfo::parse(&leg_info_bytes).unwrap().release, 2023);
        let leg_inv = leg_rvt.inventory().unwrap();
        assert_eq!(leg_inv.levels.len(), 1);
        assert!(leg_inv.elements.iter().any(|e| e.id == 20 && e.category == CategoryId::Beam.as_i64()));
    }

    #[test]
    fn writer_rejects_invalid_inputs_and_duplicate_ids() {
        let mut bad_release = RvtWriter::new_project(1999, "bad.rvt");
        assert!(matches!(bad_release.to_bytes(), Err(WriteError::InvalidRelease(1999))));

        bad_release.info.release = 2024;
        bad_release.add_level(LevelSpec::from_meters(10, "L1", 0.0).unwrap()).add_level(LevelSpec::from_meters(10, "L2", 3.0).unwrap());
        assert!(matches!(bad_release.to_bytes(), Err(WriteError::DuplicateElementId(10))));

        assert!(FeetBox::from_meters([5.0, 0.0, 0.0], [1.0, 1.0, 1.0]).is_err());
        assert!(FeetBox::from_meters([f64::NAN, 0.0, 0.0], [1.0, 1.0, 1.0]).is_err());

        // Reject u32::MAX ElementId and CR/LF metadata injection
        let mut bad_max = RvtWriter::new_project(2024, "max.rvt");
        bad_max.add_level(LevelSpec::from_meters(u32::MAX, "Bad", 0.0).unwrap());
        assert!(matches!(bad_max.to_bytes(), Err(WriteError::InvalidElementId(u32::MAX))));

        let mut bad_meta = RvtWriter::new_project(2024, "meta.rvt");
        bad_meta.info.username = "alice\r\nFormat: 2016".to_string();
        assert!(matches!(bad_meta.to_bytes(), Err(WriteError::InvalidField("username", _))));

        // Reject >u32::MAX ref IDs in legacy 32-bit <=2023 releases
        let mut bad_ref = RvtWriter::new_project(2023, "ref.rvt");
        bad_ref.add_element(ElementSpec {
            id: 10,
            category: CategoryId::Wall,
            placed: true,
            bbox: FeetBox::from_meters([0.0, 0.0, 0.0], [1.0, 1.0, 1.0]).unwrap(),
            refs: vec![u64::from(u32::MAX) + 1],
        });
        assert!(matches!(bad_ref.to_bytes(), Err(WriteError::InvalidField("element.refs", _))));
    }

    #[test]
    fn preview_png_transmission_xml_paged_stream_legacy_multi_ref_and_atomic_write() {
        let mut w = RvtWriter::new_project(2023, "C:\\Projects\\Hardened2023.rvt");
        w.info.guid = "guid-\"<>&'-test".to_string();
        w.add_level(LevelSpec::from_meters(10, "L1", 0.0).unwrap())
            .add_material(MaterialSpec { id: 30, name: "Brick Façade — 赤".to_string(), rgb: Some([180, 90, 70]), transparency: 0.1 })
            .add_element(ElementSpec {
                id: 20,
                category: CategoryId::Wall,
                placed: true,
                bbox: FeetBox::from_meters([0.0, 0.0, 0.0], [4.0, 0.2, 3.0]).unwrap(),
                refs: vec![10, 30, 40], // refs.len() != 1 exercises patched encode_record32 size
            })
            .add_element(ElementSpec {
                id: 21,
                category: CategoryId::Column,
                placed: true,
                bbox: FeetBox::from_meters([1.0, 1.0, 0.0], [1.4, 1.4, 3.0]).unwrap(),
                refs: vec![], // refs.len() == 0
            });

        let dir = tempfile::tempdir().unwrap();
        let out_path = dir.path().join("hardened_2023.rvt");
        let written = w.write_to_path(&out_path).unwrap();
        assert!(written > 0);

        let mut rvt = Revit::open(&out_path, Limits::default()).unwrap();
        // Verify /RevitPreview4.0 decodes as a valid PNG via bimcraft_rvt::preview
        let preview_bytes = rvt.read_stream("RevitPreview4.0").unwrap();
        let png_slice = bimcraft_rvt::preview::find(&preview_bytes).expect("valid PNG in /RevitPreview4.0");
        assert!(png_slice.png.starts_with(b"\x89PNG\r\n\x1a\n"));

        // Verify /TransmissionData UTF-16LE XML escapes special chars properly (u32 char count prefix, no BOM, version="5")
        let td_bytes = rvt.read_stream("TransmissionData").unwrap();
        let td_chars = u32::from_le_bytes([td_bytes[0], td_bytes[1], td_bytes[2], td_bytes[3]]) as usize;
        assert_eq!(td_bytes.len(), 4 + td_chars * 2);
        let u16s: Vec<u16> = td_bytes[4..].as_chunks::<2>().0.iter().map(|&c| u16::from_le_bytes(c)).collect();
        let xml = String::from_utf16(&u16s).unwrap();
        assert!(xml.contains("version=\"5\""));
        assert!(xml.contains("documentGuid=\"guid-&quot;&lt;&gt;&amp;&apos;-test\""));

        // Verify 32-bit multi-ref and zero-ref elements round-trip cleanly
        let inv = rvt.inventory().unwrap();
        assert!(inv.elements.iter().any(|e| e.id == 20 && e.category == CategoryId::Wall.as_i64()));
        assert!(inv.elements.iter().any(|e| e.id == 21 && e.category == CategoryId::Column.as_i64()));

        // Verify paged() interleaves deterministic 16-byte page trailers (page_idx, payload_len, crc32, 0)
        let big = vec![0x42u8; PAGE_PAYLOAD * 2 + 123];
        let p = paged(&big);
        assert_eq!(p.len(), PAGE_STORED * 2 + 123);
        assert_eq!(&p[PAGE_PAYLOAD..PAGE_PAYLOAD + 4], &0u32.to_le_bytes());
        assert_eq!(&p[PAGE_PAYLOAD + 4..PAGE_PAYLOAD + 8], &(PAGE_PAYLOAD as u32).to_le_bytes());
        assert_eq!(&p[PAGE_STORED + PAGE_PAYLOAD..PAGE_STORED + PAGE_PAYLOAD + 4], &1u32.to_le_bytes());
        assert_ne!(&p[PAGE_PAYLOAD..PAGE_STORED], &[0xa5; 16]);
    }

    #[test]
    fn phase2_history_guids_partition_table_parameter_set_and_rfa_part_atom_round_trip() {
        let mut proj = RvtWriter::new_project(2024, "C:\\Projects\\Phase2Tower.rvt");
        proj.add_workset("Architecture")
            .add_workset("Structure")
            .add_history_episode("12345678-9abc-4def-8123-456789abcdef")
            .add_level(LevelSpec::from_meters(100, "Level 1", 0.0).unwrap())
            .add_element(ElementSpec {
                id: 400,
                category: CategoryId::Wall,
                placed: true,
                bbox: FeetBox::from_meters([0.0, 0.0, 0.0], [8.0, 0.25, 3.6]).unwrap(),
                refs: vec![100],
            })
            .add_parameter(ParameterEntry {
                element_id: 400,
                name: "Fire Rating".to_string(),
                group: ParameterGroup::IdentityData,
                value: ParameterValue::Text("2HR".to_string()),
                is_shared: true,
                shared_guid: Some("a1b2c3d4-e5f6-4789-abcd-0123456789ef".to_string()),
            })
            .add_parameter(ParameterEntry {
                element_id: 400,
                name: "Unconnected Height".to_string(),
                group: ParameterGroup::Dimensions,
                value: ParameterValue::LengthMeters(3.6),
                is_shared: false,
                shared_guid: None,
            })
            .add_parameter(ParameterEntry {
                element_id: 400,
                name: "Area".to_string(),
                group: ParameterGroup::Dimensions,
                value: ParameterValue::AreaSqMeters(28.8),
                is_shared: false,
                shared_guid: None,
            })
            .add_parameter(ParameterEntry {
                element_id: 400,
                name: "Volume".to_string(),
                group: ParameterGroup::Dimensions,
                value: ParameterValue::VolumeCuMeters(7.2),
                is_shared: false,
                shared_guid: None,
            })
            .add_parameter(ParameterEntry {
                element_id: 400,
                name: "Structural".to_string(),
                group: ParameterGroup::Structural,
                value: ParameterValue::YesNo(true),
                is_shared: false,
                shared_guid: None,
            })
            .add_parameter(ParameterEntry {
                element_id: 400,
                name: "Base Constraint".to_string(),
                group: ParameterGroup::Constraints,
                value: ParameterValue::ElementRef(100),
                is_shared: false,
                shared_guid: None,
            })
            .add_parameter(ParameterEntry {
                element_id: 400,
                name: "Sequence".to_string(),
                group: ParameterGroup::Other,
                value: ParameterValue::Integer(42),
                is_shared: false,
                shared_guid: None,
            })
            .add_parameter(ParameterEntry {
                element_id: 400,
                name: "U-Value".to_string(),
                group: ParameterGroup::Mechanical,
                value: ParameterValue::Number(0.28),
                is_shared: false,
                shared_guid: None,
            });

        let bytes = proj.to_bytes().unwrap();
        let mut rvt = Revit::from_bytes(bytes, Limits::default()).unwrap();

        // 1. /Global/History MS-DTYP mixed-endian GUID round-trip + UniqueId synthesis
        let hist_bytes = rvt.read_stream("Global/History").unwrap();
        let guids = decode_global_history(&hist_bytes).unwrap();
        assert_eq!(guids.len(), 2);
        assert_eq!(guids[1], "12345678-9abc-4def-8123-456789abcdef");
        assert_eq!(format_revit_unique_id(&guids[1], 400), "12345678-9abc-4def-8123-456789abcdef-00000190");
        // Verify raw MS-DTYP byte order directly
        let ms = parse_uuid_to_ms_dtyp("12345678-9abc-4def-8123-456789abcdef").unwrap();
        assert_eq!(&ms[0..4], &[0x78, 0x56, 0x34, 0x12]); // Data1 LE
        assert_eq!(&ms[4..6], &[0xbc, 0x9a]); // Data2 LE
        assert_eq!(&ms[6..8], &[0xef, 0x4d]); // Data3 LE
        assert_eq!(&ms[8..10], &[0x81, 0x23]); // Data4 BE
        assert_eq!(format_ms_dtyp_guid(&ms), "12345678-9abc-4def-8123-456789abcdef");

        // 2. /Global/PartitionTable worksets round-trip
        let pt_bytes = rvt.read_stream("Global/PartitionTable").unwrap();
        let ws = decode_partition_table(&pt_bytes).unwrap();
        assert!(ws.contains(&"Shared Levels & Grids".to_string()));
        assert!(ws.contains(&"Architecture".to_string()));
        assert!(ws.contains(&"Structure".to_string()));

        // 3. /Global/ParameterSet all 8 typed variants round-trip with SI-to-feet fidelity
        let ps_bytes = rvt.read_stream("Global/ParameterSet").unwrap();
        let decoded = decode_parameter_set(&ps_bytes).unwrap();
        assert_eq!(decoded.len(), 8);
        assert_eq!(decoded[0].name, "Fire Rating");
        assert_eq!(decoded[0].shared_guid.as_deref(), Some("a1b2c3d4-e5f6-4789-abcd-0123456789ef"));
        assert_eq!(decoded[0].value, ParameterValue::Text("2HR".to_string()));
        match decoded[1].value {
            ParameterValue::LengthMeters(m) => assert!((m - 3.6).abs() < 1e-9),
            ref other => panic!("expected LengthMeters, got {other:?}"),
        }
        match decoded[2].value {
            ParameterValue::AreaSqMeters(a) => assert!((a - 28.8).abs() < 1e-9),
            ref other => panic!("expected AreaSqMeters, got {other:?}"),
        }
        match decoded[3].value {
            ParameterValue::VolumeCuMeters(v) => assert!((v - 7.2).abs() < 1e-9),
            ref other => panic!("expected VolumeCuMeters, got {other:?}"),
        }
        assert_eq!(decoded[4].value, ParameterValue::YesNo(true));
        assert_eq!(decoded[5].value, ParameterValue::ElementRef(100));
        assert_eq!(decoded[6].value, ParameterValue::Integer(42));
        assert_eq!(decoded[7].value, ParameterValue::Number(0.28));

        // 4. .rfa /PartAtom with all 4 solid primitives (Extrusion, Sweep, Revolve, Blend)
        let bounds = FeetBox::from_meters([-0.6, -0.6, 0.0], [0.6, 0.6, 2.4]).unwrap();
        let mut fam = RvtWriter::new_family(2024, "C:\\Families\\ParametricColumn.rfa", CategoryId::Column, bounds);
        fam.with_part_atom(PartAtomSpec {
            title: "ParametricColumn".to_string(),
            category: "Structural Columns".to_string(),
            updated: Some("2026-12-22T00:00:00Z".to_string()),
            product_version: Some("2024".to_string()),
            omniclass: Some("23.15.10.11".to_string()),
            family_types: vec![
                FamilyTypeSpec {
                    name: "300x300".to_string(),
                    parameters: vec![("b".to_string(), "length".to_string(), "0.3000 m".to_string())],
                },
                FamilyTypeSpec {
                    name: "450x450".to_string(),
                    parameters: vec![("b".to_string(), "length".to_string(), "0.4500 m".to_string())],
                },
            ],
            solids: vec![
                SolidPrimitive::Extrusion { id: "shaft".to_string(), width_m: 0.3, depth_m: 0.3, height_m: 2.4 },
                SolidPrimitive::Sweep { id: "collar".to_string(), radius_m: 0.05, length_m: 1.2 },
                SolidPrimitive::Revolve { id: "cap".to_string(), radius_m: 0.25, height_m: 0.15, angle_deg: 360.0 },
                SolidPrimitive::Blend { id: "pedestal".to_string(), bottom_width_m: 0.5, top_width_m: 0.3, height_m: 0.3 },
            ],
        });
        let rfa_bytes = fam.to_bytes().unwrap();
        let mut rfa = Revit::from_bytes(rfa_bytes, Limits::default()).unwrap();
        let pa_xml = String::from_utf8(rfa.read_stream("PartAtom").unwrap()).unwrap();
        assert!(pa_xml.contains("<title>ParametricColumn</title>"));
        assert!(pa_xml.contains("<title>300x300</title>"));
        assert!(pa_xml.contains("<title>450x450</title>"));
        assert!(pa_xml.contains("displayName=\"b\""));
        assert!(pa_xml.contains("<Extrusion id=\"shaft\""));
        assert!(pa_xml.contains("<Sweep id=\"collar\""));
        assert!(pa_xml.contains("<Revolve id=\"cap\""));
        assert!(pa_xml.contains("<Blend id=\"pedestal\""));

        // 5. Phase 2 validation rejections (orphan parameter element_id, bad UUID, invalid solid)
        let mut bad_param = RvtWriter::new_project(2024, "bad_param.rvt");
        bad_param.add_parameter(ParameterEntry {
            element_id: 999, // not in project
            name: "Mark".to_string(),
            group: ParameterGroup::IdentityData,
            value: ParameterValue::Text("W1".to_string()),
            is_shared: false,
            shared_guid: None,
        });
        assert!(matches!(bad_param.to_bytes(), Err(WriteError::InvalidField("parameter.element_id", _))));

        let mut bad_uuid = RvtWriter::new_project(2024, "bad_uuid.rvt");
        bad_uuid.add_history_episode("not-a-valid-uuid");
        assert!(matches!(bad_uuid.to_bytes(), Err(WriteError::InvalidField("uuid", _))));

        let bad_solid = SolidPrimitive::Revolve { id: "bad".to_string(), radius_m: 0.5, height_m: 1.0, angle_deg: 400.0 };
        assert!(matches!(bad_solid.validate(), Err(WriteError::InvalidField("revolve.angle_deg", _))));
    }

    #[test]
    fn phase2_multipage_cfb_stream_round_trip() {
        let mut proj = RvtWriter::new_project(2024, "C:\\Projects\\MultiPagePhase2.rvt");
        proj.add_level(LevelSpec::from_meters(100, "Level 1", 0.0).unwrap())
            .add_element(ElementSpec {
                id: 400,
                category: CategoryId::Wall,
                placed: true,
                bbox: FeetBox::from_meters([0.0, 0.0, 0.0], [5.0, 0.2, 3.0]).unwrap(),
                refs: vec![100],
            })
            // Whitespace-only duplicate should be normalized & deduplicated.
            .add_workset("  Architecture  ")
            .add_workset("Architecture");

        // Build high-entropy ASCII text parameters so compressed gzip size genuinely exceeds 32,768 bytes (PAGE_PAYLOAD).
        let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
        let mut next_u8 = || -> u8 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            b'!' + ((state % 90) as u8)
        };
        for i in 0..80 {
            let mut payload = String::with_capacity(700);
            for _ in 0..700 {
                payload.push(next_u8() as char);
            }
            proj.add_parameter(ParameterEntry {
                element_id: 400,
                name: format!("Payload_{i:03}"),
                group: ParameterGroup::IdentityData,
                value: ParameterValue::Text(payload),
                is_shared: false,
                shared_guid: None,
            });
        }

        let bytes = proj.to_bytes().unwrap();
        let mut rvt = Revit::from_bytes(bytes, Limits::default()).unwrap();
        let ps_stream = rvt.read_stream("Global/ParameterSet").unwrap();
        assert!(ps_stream.len() > PAGE_STORED, "expected multi-page CFB stream (> {PAGE_STORED} bytes), got {}", ps_stream.len());
        let decoded = decode_parameter_set(&ps_stream).unwrap();
        assert_eq!(decoded.len(), 80);
        assert_eq!(decoded[0].name, "Payload_000");
        assert_eq!(decoded[79].name, "Payload_079");

        // Verify workset dedup worked.
        let pt_stream = rvt.read_stream("Global/PartitionTable").unwrap();
        let ws = decode_partition_table(&pt_stream).unwrap();
        assert_eq!(ws.iter().filter(|w| w.as_str() == "Architecture").count(), 1);
    }

    #[test]
    fn phase2_adversarial_malformed_inputs_rejected() {
        // 1. Leading '+' sign in UUID must be rejected.
        assert!(matches!(parse_uuid_to_ms_dtyp("+1234567-9abc-4def-8123-456789abcdef"), Err(WriteError::InvalidField("uuid", _))));

        // 2. Dangling ElementRef target must be rejected in RvtWriter::validate().
        let mut dangling = RvtWriter::new_project(2024, "dangling.rvt");
        dangling
            .add_level(LevelSpec::from_meters(100, "L1", 0.0).unwrap())
            .add_element(ElementSpec {
                id: 400,
                category: CategoryId::Wall,
                placed: true,
                bbox: FeetBox::from_meters([0.0, 0.0, 0.0], [2.0, 0.2, 3.0]).unwrap(),
                refs: vec![100],
            })
            .add_parameter(ParameterEntry {
                element_id: 400,
                name: "Host".to_string(),
                group: ParameterGroup::Constraints,
                value: ParameterValue::ElementRef(999), // does not exist
                is_shared: false,
                shared_guid: None,
            });
        assert!(matches!(dangling.to_bytes(), Err(WriteError::InvalidField("parameter.value", _))));

        // 3. Illegal XML 1.0 control char in PartAtom must be rejected.
        let bad_atom = PartAtomSpec {
            title: "Col\x07umn".to_string(),
            category: "Columns".to_string(),
            updated: None,
            product_version: None,
            omniclass: None,
            family_types: vec![],
            solids: vec![],
        };
        assert!(matches!(bad_atom.validate(), Err(WriteError::InvalidField("part_atom.title", _))));

        // 4. Corrupted gzip CRC32 trailer must be rejected.
        let valid_gz = phase2::encode_global_history(&["12345678-9abc-4def-8123-456789abcdef".to_string()]).unwrap();
        let mut bad_crc = valid_gz.clone();
        let last = bad_crc.len() - 5;
        bad_crc[last] ^= 0xff;
        assert!(matches!(decode_global_history(&bad_crc), Err(WriteError::InvalidField("gzip", _))));

        // 5. Trailing garbage byte after valid gzip member must be rejected.
        let mut trailing_gz = valid_gz.clone();
        trailing_gz.push(0x00);
        assert!(matches!(decode_global_history(&trailing_gz), Err(WriteError::InvalidField("gzip", _))));

        // 6. Non-0/1 boolean byte in RCPS stream must be rejected.
        let mut bad_bool_raw = Vec::new();
        bad_bool_raw.extend_from_slice(b"RCPS");
        bad_bool_raw.extend_from_slice(&1u16.to_le_bytes());
        bad_bool_raw.extend_from_slice(&1u32.to_le_bytes());
        bad_bool_raw.extend_from_slice(&400u32.to_le_bytes()); // element_id
        bad_bool_raw.push(1); // Dimensions
        bad_bool_raw.push(2); // invalid bool byte for is_shared
        bad_bool_raw.push(0); // has_guid
        bad_bool_raw.extend_from_slice(&4u16.to_le_bytes());
        bad_bool_raw.extend_from_slice(b"Mark");
        bad_bool_raw.push(7); // YesNo
        bad_bool_raw.push(1);
        let bad_bool_gz = gzip(&bad_bool_raw).unwrap();
        assert!(matches!(decode_parameter_set(&bad_bool_gz), Err(WriteError::InvalidField("ParameterSet", _))));

        // 7. Trailing bytes after RCPS entries must be rejected.
        let mut trailing_rcps_raw = bad_bool_raw.clone();
        trailing_rcps_raw[15] = 0; // valid is_shared = false
        trailing_rcps_raw.push(0x99); // trailing garbage
        let trailing_rcps_gz = gzip(&trailing_rcps_raw).unwrap();
        assert!(matches!(decode_parameter_set(&trailing_rcps_gz), Err(WriteError::InvalidField("ParameterSet", _))));

        // 8. NaN float inside RCPS stream must be rejected via entry.validate().
        let mut nan_raw = Vec::new();
        nan_raw.extend_from_slice(b"RCPS");
        nan_raw.extend_from_slice(&1u16.to_le_bytes());
        nan_raw.extend_from_slice(&1u32.to_le_bytes());
        nan_raw.extend_from_slice(&400u32.to_le_bytes());
        nan_raw.push(1); // Dimensions
        nan_raw.push(0); // is_shared
        nan_raw.push(0); // has_guid
        nan_raw.extend_from_slice(&1u16.to_le_bytes());
        nan_raw.extend_from_slice(b"X");
        nan_raw.push(3); // Number
        nan_raw.extend_from_slice(&f64::NAN.to_le_bytes());
        let nan_gz = gzip(&nan_raw).unwrap();
        assert!(matches!(decode_parameter_set(&nan_gz), Err(WriteError::InvalidField("parameter.value", _))));

        // 9. Truncated 16-byte page trailer in paged CFB stream must fail closed.
        let truncated_paged = vec![0u8; PAGE_PAYLOAD + 4];
        assert!(matches!(unpage_cfb_stream(&truncated_paged), Err(WriteError::InvalidField("paged_stream", _))));
        assert!(matches!(decode_global_history(&truncated_paged), Err(WriteError::InvalidField("paged_stream", _))));
    }

    #[test]
    fn phase3_native_geometry_compound_walls_rooms_and_full_bimcraft_import() {
        for release in [2023u32, 2024, 2026] {
            let mut proj = RvtWriter::new_project(release, format!("C:\\Projects\\Studio_{release}.rvt"));
            proj.add_level(LevelSpec::from_meters(100, "Level 1", 0.0).unwrap())
                .add_level(LevelSpec::from_meters(101, "Level 2", 3.6).unwrap())
                .add_material(MaterialSpec {
                    id: 300,
                    name: "Cast-in-Place Concrete".to_string(),
                    rgb: Some([170, 175, 180]),
                    transparency: 0.0,
                })
                .add_material(MaterialSpec { id: 301, name: "Rigid Insulation".to_string(), rgb: Some([230, 190, 120]), transparency: 0.0 })
                .add_material(MaterialSpec {
                    id: 302,
                    name: "Gypsum Wall Board".to_string(),
                    rgb: Some([245, 245, 240]),
                    transparency: 0.0,
                })
                .add_compound_type(
                    200,
                    CategoryId::Wall,
                    "Exterior - Insulated Concrete 300mm",
                    vec![
                        CompoundLayerSpec { width_m: 0.20, material_id: Some(300), function: LayerFunction::Structure },
                        CompoundLayerSpec { width_m: 0.08, material_id: Some(301), function: LayerFunction::Thermal },
                        CompoundLayerSpec { width_m: 0.02, material_id: Some(302), function: LayerFunction::Finish1 },
                    ],
                );

            // 4 enclosed straight walls forming a 6m x 4m room + 1 curved arc wall outside
            let wall_specs = [
                (400u32, [0.0, 0.0, 0.0], [6.0, 0.0, 0.0], [-0.15, -0.15, 0.0], [6.15, 0.15, 3.6]),
                (401u32, [6.0, 0.0, 0.0], [6.0, 4.0, 0.0], [5.85, -0.15, 0.0], [6.15, 4.15, 3.6]),
                (402u32, [6.0, 4.0, 0.0], [0.0, 4.0, 0.0], [-0.15, 3.85, 0.0], [6.15, 4.15, 3.6]),
                (403u32, [0.0, 4.0, 0.0], [0.0, 0.0, 0.0], [-0.15, -0.15, 0.0], [0.15, 4.15, 3.6]),
            ];
            for (id, start, end, bmin, bmax) in wall_specs {
                proj.add_element(ElementSpec {
                    id,
                    category: CategoryId::Wall,
                    placed: true,
                    bbox: FeetBox::from_meters(bmin, bmax).unwrap(),
                    refs: vec![100, 101, 200],
                })
                .add_wall_geometry(id, WallCurve::Line { start_m: start, end_m: end }, WallOrientationSpec::default());
            }
            // Curved arc wall (90-degree quarter-circle of radius 2.0m centered at (10, 0, 0))
            proj.add_element(ElementSpec {
                id: 404,
                category: CategoryId::Wall,
                placed: true,
                bbox: FeetBox::from_meters([9.85, -0.15, 0.0], [12.15, 2.15, 3.6]).unwrap(),
                refs: vec![100, 101, 200],
            })
            .add_wall_geometry(
                404,
                WallCurve::Arc {
                    centre_m: [10.0, 0.0, 0.0],
                    radius_m: 2.0,
                    start_angle_rad: 0.0,
                    end_angle_rad: std::f64::consts::FRAC_PI_2,
                    ccw: true,
                },
                WallOrientationSpec { location_line: 0, flip: false },
            )
            // Room inside the 6m x 4m enclosure
            .add_element(ElementSpec {
                id: 500,
                category: CategoryId::Room,
                placed: true,
                bbox: FeetBox::from_meters([0.15, 0.15, 0.0], [5.85, 3.85, 3.6]).unwrap(),
                refs: vec![100],
            })
            .add_room_identity(500, "101", "Living Studio");

            let bytes = proj.to_bytes().unwrap();

            // 1. Verify /ProjectInformation ZIP Atom entry via bimcraft-rvt
            let mut rvt = Revit::from_bytes(bytes.clone(), Limits::default()).unwrap();
            let atom = rvt.document_atom().unwrap().expect("expected /ProjectInformation Atom");
            assert_eq!(atom.title.as_deref(), Some(format!("Studio_{release}").as_str()));
            assert_eq!(atom.product_version.as_deref(), Some(release.to_string().as_str()));
            assert_eq!(atom.categories, vec!["Revit Project".to_string()]);

            // 2. Full end-to-end bimcraft_rvt::import() through Model::check!
            let imported = bimcraft_rvt::import(&bytes, &format!("Studio_{release}.rvt")).unwrap();
            let walls: Vec<_> = imported
                .model
                .elements
                .values()
                .filter_map(|e| match e {
                    bimcraft_core::model::Element::Wall(w) => Some(w),
                    _ => None,
                })
                .collect();
            assert_eq!(walls.len(), 5, "release {release}: expected 5 imported walls (4 straight + 1 arc), skipped={:?}", imported.skipped);
            let wall_type = imported
                .model
                .types
                .wall
                .get("Exterior - Insulated Concrete 300mm")
                .expect("compound wall type should be imported by name");
            assert_eq!(wall_type.layers.len(), 3);
            assert!((wall_type.layers[0].thickness - 200.0).abs() < 0.01);
            assert_eq!(wall_type.layers[0].material, "Cast-in-Place Concrete");
            assert!((wall_type.layers[1].thickness - 80.0).abs() < 0.01);
            assert_eq!(wall_type.layers[1].material, "Rigid Insulation");
            assert!((wall_type.layers[2].thickness - 20.0).abs() < 0.01);
            assert_eq!(wall_type.layers[2].material, "Gypsum Wall Board");

            // Verify curved wall arc angle (~90 deg)
            assert!(walls.iter().any(|w| (w.arc - 90.0).abs() < 0.01), "expected 90-deg curved wall");

            // Verify enclosed room imported with exact ROOM_NUMBER and ROOM_NAME
            let rooms: Vec<_> = imported
                .model
                .elements
                .values()
                .filter_map(|e| match e {
                    bimcraft_core::model::Element::Room(r) => Some(r),
                    _ => None,
                })
                .collect();
            assert_eq!(rooms.len(), 1, "release {release}: expected 1 imported room, skipped={:?}", imported.skipped);
            assert_eq!(rooms[0].number, "101");
            assert_eq!(rooms[0].name, "Living Studio");
        }
    }

    #[test]
    fn phase3_family_type_catalog_and_omniclass_partatom_round_trip() {
        let bounds = FeetBox::from_meters([-0.45, -0.05, 0.0], [0.45, 0.05, 2.10]).unwrap();
        let mut fam = RvtWriter::new_family(2024, "C:\\Families\\SingleFlushDoor.rfa", CategoryId::Door, bounds);
        let catalog = FamilyTypeCatalog {
            columns: vec![
                TypeCatalogColumn::new("Width", TypeCatalogParamType::Length, Some("MILLIMETERS")),
                TypeCatalogColumn::new("Height", TypeCatalogParamType::Length, Some("MILLIMETERS")),
                TypeCatalogColumn::new("Fire Rating", TypeCatalogParamType::Other, None),
            ],
            rows: vec![
                TypeCatalogRow {
                    type_name: "0915 x 2134mm".to_string(),
                    values: vec!["915".to_string(), "2134".to_string(), "60 min".to_string()],
                },
                TypeCatalogRow {
                    type_name: "1000 x 2134mm, \"Heavy Duty\"".to_string(),
                    values: vec!["1000".to_string(), "2134".to_string(), "90 min, UL".to_string()],
                },
            ],
        };
        fam.with_part_atom(PartAtomSpec {
            title: "SingleFlushDoor".to_string(),
            category: "Doors".to_string(),
            updated: Some("2026-12-22T07:30:00Z".to_string()),
            product_version: Some("2024".to_string()),
            omniclass: Some("23.30.10.11.11".to_string()),
            family_types: vec![FamilyTypeSpec {
                name: "0915 x 2134mm".to_string(),
                parameters: vec![("Width".to_string(), "length".to_string(), "0.9150 m".to_string())],
            }],
            solids: vec![SolidPrimitive::Extrusion { id: "leaf".to_string(), width_m: 0.915, depth_m: 0.045, height_m: 2.134 }],
        })
        .with_family_type_catalog(catalog.clone());

        let bytes = fam.to_bytes().unwrap();
        let mut rfa = Revit::from_bytes(bytes, Limits::default()).unwrap();

        // 1. Verify /PartAtom parses through bimcraft-rvt::Revit::document_atom() including OmniClass
        let atom = rfa.document_atom().unwrap().expect("expected /PartAtom");
        assert_eq!(atom.title.as_deref(), Some("SingleFlushDoor"));
        assert_eq!(atom.updated.as_deref(), Some("2026-12-22T07:30:00Z"));
        assert_eq!(atom.product_version.as_deref(), Some("2024"));
        assert_eq!(atom.omniclass.as_deref(), Some("23.30.10.11.11"));
        assert!(atom.categories.contains(&"Doors".to_string()));

        // 2. Verify /Global/FamilyTypeCatalog embedded stream round-trip
        let cat_stream = rfa.read_stream("Global/FamilyTypeCatalog").unwrap();
        let decoded = decode_type_catalog_stream(&cat_stream).unwrap();
        assert_eq!(decoded, catalog);

        // 3. Verify companion .txt file write & RFC-4180 CSV round-trip
        let dir = tempfile::tempdir().unwrap();
        let txt_path = dir.path().join("SingleFlushDoor.txt");
        let written = catalog.write_txt_to_path(&txt_path).unwrap();
        assert!(written > 0);
        let csv_text = std::fs::read_to_string(&txt_path).unwrap();
        assert!(csv_text.starts_with(",Width##LENGTH##MILLIMETERS,Height##LENGTH##MILLIMETERS,Fire Rating##OTHER##\r\n"));
        assert_eq!(decode_type_catalog_csv(&csv_text).unwrap(), catalog);
    }

    #[test]
    fn phase3_geometry_table_and_negative_validations() {
        let mut proj = RvtWriter::new_project(2024, "C:\\Projects\\GeomTable.rvt");
        proj.add_level(LevelSpec::from_meters(100, "Level 1", 0.0).unwrap())
            .add_material(MaterialSpec {
                id: 300,
                name: "Architectural Concrete".to_string(),
                rgb: Some([180, 180, 180]),
                transparency: 0.0,
            })
            .add_element(ElementSpec {
                id: 400,
                category: CategoryId::Floor,
                placed: true,
                bbox: FeetBox::from_meters([0.0, 0.0, -0.2], [6.0, 4.0, 0.0]).unwrap(),
                refs: vec![100],
            })
            .add_element(ElementSpec {
                id: 401,
                category: CategoryId::GenericModel,
                placed: true,
                bbox: FeetBox::from_meters([0.0, 0.0, 0.0], [1.0, 1.0, 1.0]).unwrap(),
                refs: vec![100],
            })
            .add_geometry_entry(GeometryEntry {
                element_id: 400,
                material_id: Some(300),
                body: GeometryBody::SketchLoop {
                    elevation_m: 0.0,
                    outer_m: vec![[0.0, 0.0], [6.0, 0.0], [6.0, 4.0], [0.0, 4.0]],
                    voids_m: vec![vec![[2.0, 1.0], [3.0, 1.0], [3.0, 2.0], [2.0, 2.0]]],
                },
            })
            .add_geometry_entry(GeometryEntry {
                element_id: 401,
                material_id: None,
                body: GeometryBody::TriMesh {
                    vertices_m: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
                    triangles: vec![[0, 1, 2], [0, 1, 3], [1, 2, 3], [2, 0, 3]],
                },
            })
            .add_geometry_entry(GeometryEntry {
                element_id: 401,
                material_id: Some(300),
                body: GeometryBody::Solid(SolidPrimitive::Extrusion {
                    id: "block-1".to_string(),
                    width_m: 1.0,
                    depth_m: 1.0,
                    height_m: 1.0,
                }),
            });

        let bytes = proj.to_bytes().unwrap();
        let mut rvt = Revit::from_bytes(bytes, Limits::default()).unwrap();
        let gt_stream = rvt.read_stream("Global/GeometryTable").unwrap();
        let decoded = decode_geometry_table(&gt_stream).unwrap();
        assert_eq!(decoded.len(), 3);
        assert_eq!(decoded[0].element_id, 400);
        assert_eq!(decoded[0].material_id, Some(300));
        match &decoded[0].body {
            GeometryBody::SketchLoop { elevation_m, outer_m, voids_m } => {
                assert!(elevation_m.abs() < 1e-9);
                assert_eq!(outer_m.len(), 4);
                assert_eq!(voids_m.len(), 1);
                assert!((outer_m[2][0] - 6.0).abs() < 1e-9);
            }
            other => panic!("expected SketchLoop, got {other:?}"),
        }
        match &decoded[1].body {
            GeometryBody::TriMesh { vertices_m, triangles } => {
                assert_eq!(vertices_m.len(), 4);
                assert_eq!(triangles.len(), 4);
                assert!((vertices_m[3][2] - 1.0).abs() < 1e-9);
            }
            other => panic!("expected TriMesh, got {other:?}"),
        }

        // Negative validations
        let bad_mesh = GeometryBody::TriMesh {
            vertices_m: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            triangles: vec![[0, 1, 1]], // degenerate repeated vertex
        };
        assert!(matches!(bad_mesh.validate(), Err(WriteError::InvalidField("mesh.triangles", _))));

        let oob_mesh =
            GeometryBody::TriMesh { vertices_m: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]], triangles: vec![[0, 1, 9]] };
        assert!(matches!(oob_mesh.validate(), Err(WriteError::InvalidField("mesh.triangles", _))));

        let bad_oc = PartAtomSpec {
            title: "Bad".to_string(),
            category: "Doors".to_string(),
            updated: None,
            product_version: None,
            omniclass: Some("not-omniclass".to_string()),
            family_types: vec![],
            solids: vec![],
        };
        assert!(matches!(bad_oc.validate(), Err(WriteError::InvalidField("part_atom.omniclass", _))));
        for malformed_oc in [".", "..", "23.", ".30", "23..30"] {
            let mut spec = bad_oc.clone();
            spec.omniclass = Some(malformed_oc.to_string());
            assert!(
                matches!(spec.validate(), Err(WriteError::InvalidField("part_atom.omniclass", _))),
                "expected OmniClass `{malformed_oc}` to be rejected"
            );
        }

        // Huge coordinates that would overflow feet conversion must be rejected in validate()
        let huge_sketch =
            GeometryBody::SketchLoop { elevation_m: 0.0, outer_m: vec![[0.0, 0.0], [f64::MAX, 0.0], [1.0, 1.0]], voids_m: vec![] };
        assert!(matches!(huge_sketch.validate(), Err(WriteError::InvalidField("sketch.outer_m", _))));
        let huge_mesh =
            GeometryBody::TriMesh { vertices_m: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1e9, 0.0]], triangles: vec![[0, 1, 2]] };
        assert!(matches!(huge_mesh.validate(), Err(WriteError::InvalidField("mesh.vertices_m", _))));

        // Truncated GeometryTable declaring huge vertex count must fail fast without pre-allocating
        let mut crafted = Vec::new();
        crafted.extend_from_slice(b"RCGM");
        crafted.extend_from_slice(&1u16.to_le_bytes());
        crafted.extend_from_slice(&1u32.to_le_bytes());
        crafted.extend_from_slice(&401u32.to_le_bytes());
        crafted.push(0); // no material
        crafted.push(3); // TriMesh
        crafted.extend_from_slice(&100_000u32.to_le_bytes()); // declared 100k vertices, 0 bytes follow
        let crafted_gz = gzip(&crafted).unwrap();
        assert!(matches!(decode_geometry_table(&crafted_gz), Err(WriteError::InvalidField("GeometryTable", _))));

        // Strict RFC-4180 CSV quoting negative checks
        assert!(matches!(
            decode_type_catalog_csv(",Width##BOGUS##MM\r\nT1,900\r\n"),
            Err(WriteError::InvalidField("FamilyTypeCatalog", _))
        ));
        for bad_csv in [
            ",Width##LENGTH##MILLIMETERS\r\n\"foo\"bar,900\r\n",
            ",Width##LENGTH##MILLIMETERS\r\nfoo\"bar,900\r\n",
            ",Width##LENGTH##MILLIMETERS\r\n\"unterminated,900\r\n",
        ] {
            assert!(
                matches!(decode_type_catalog_csv(bad_csv), Err(WriteError::InvalidField("FamilyTypeCatalog", _))),
                "expected malformed CSV `{bad_csv}` to be rejected"
            );
        }

        // Atomic .txt overwrite leaves no temp files behind
        let dir = tempfile::tempdir().unwrap();
        let txt_path = dir.path().join("AtomicDoor.txt");
        std::fs::write(&txt_path, "stale content").unwrap();
        let cat = FamilyTypeCatalog {
            columns: vec![TypeCatalogColumn::new("Width", TypeCatalogParamType::Length, Some("MILLIMETERS"))],
            rows: vec![TypeCatalogRow { type_name: "T1".to_string(), values: vec!["900".to_string()] }],
        };
        cat.write_txt_to_path(&txt_path).unwrap();
        let entries: Vec<_> = std::fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(entries.len(), 1);
        assert_eq!(decode_type_catalog_csv(&std::fs::read_to_string(&txt_path).unwrap()).unwrap(), cat);
    }

    #[test]
    fn phase4_multi_discipline_building_roundtrips_through_bimcraft_import() {
        for year in [2023u32, 2024u32, 2026u32] {
            let mut proj = RvtWriter::new_project(year, format!("C:\\Projects\\Phase4_{year}.rvt"));
            proj.add_level(LevelSpec::from_meters(100, "Level 1", 0.0).unwrap())
                .add_level(LevelSpec::from_meters(101, "Level 2", 3.6).unwrap())
                .add_material(MaterialSpec {
                    id: 300,
                    name: "Concrete Cast-in-Place".to_string(),
                    rgb: Some([180, 180, 175]),
                    transparency: 0.0,
                })
                .add_material(MaterialSpec {
                    id: 301,
                    name: "Gypsum Ceiling Board".to_string(),
                    rgb: Some([242, 242, 240]),
                    transparency: 0.0,
                })
                .add_material(MaterialSpec {
                    id: 302,
                    name: "Standing Seam Metal".to_string(),
                    rgb: Some([120, 128, 136]),
                    transparency: 0.0,
                })
                .add_compound_type(
                    200,
                    CategoryId::Wall,
                    "Exterior Wall 250mm",
                    vec![CompoundLayerSpec { width_m: 0.25, function: LayerFunction::Structure, material_id: Some(300) }],
                )
                .add_compound_type(
                    201,
                    CategoryId::Floor,
                    "Concrete Slab 200mm",
                    vec![CompoundLayerSpec { width_m: 0.20, function: LayerFunction::Structure, material_id: Some(300) }],
                )
                .add_compound_type(
                    202,
                    CategoryId::Ceiling,
                    "GWB Ceiling 50mm",
                    vec![CompoundLayerSpec { width_m: 0.05, function: LayerFunction::Finish1, material_id: Some(301) }],
                )
                .add_compound_type(
                    203,
                    CategoryId::Roof,
                    "Metal Roof 300mm",
                    vec![CompoundLayerSpec { width_m: 0.30, function: LayerFunction::Structure, material_id: Some(302) }],
                );

            let wall_specs = [
                (400u32, [0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [-0.125, -0.125, 0.0], [10.125, 0.125, 3.6]),
                (401u32, [10.0, 0.0, 0.0], [10.0, 8.0, 0.0], [9.875, -0.125, 0.0], [10.125, 8.125, 3.6]),
                (402u32, [10.0, 8.0, 0.0], [0.0, 8.0, 0.0], [-0.125, 7.875, 0.0], [10.125, 8.125, 3.6]),
                (403u32, [0.0, 8.0, 0.0], [0.0, 0.0, 0.0], [-0.125, -0.125, 0.0], [0.125, 8.125, 3.6]),
            ];
            for (id, start, end, bmin, bmax) in wall_specs {
                proj.add_element(ElementSpec {
                    id,
                    category: CategoryId::Wall,
                    placed: true,
                    bbox: FeetBox::from_meters(bmin, bmax).unwrap(),
                    refs: vec![100, 101, 200],
                })
                .add_wall_geometry(id, WallCurve::Line { start_m: start, end_m: end }, WallOrientationSpec::default());
            }

            proj.add_hosted_opening(HostedOpeningSpec {
                id: 500,
                kind: OpeningKind::Door,
                host_wall_id: 400,
                symbol_id: 501,
                type_name: "915 x 2134mm Entry".to_string(),
                wall_start_m: [0.0, 0.0],
                wall_end_m: [10.0, 0.0],
                wall_base_z_m: 0.0,
                wall_thickness_m: 0.25,
                offset_along_wall_m: 3.0,
                width_m: 0.915,
                height_m: 2.134,
                sill_m: 0.0,
            })
            .unwrap()
            .add_hosted_opening(HostedOpeningSpec {
                id: 510,
                kind: OpeningKind::Window,
                host_wall_id: 401,
                symbol_id: 511,
                type_name: "1200 x 1500mm Fixed".to_string(),
                wall_start_m: [10.0, 0.0],
                wall_end_m: [10.0, 8.0],
                wall_base_z_m: 0.0,
                wall_thickness_m: 0.25,
                offset_along_wall_m: 4.0,
                width_m: 1.2,
                height_m: 1.5,
                sill_m: 0.9,
            })
            .unwrap()
            .add_sketched_slab(SketchedSlabSpec {
                id: 600,
                kind: SlabKind::Floor,
                level_id: 100,
                level_elevation_m: 0.0,
                type_id: 201,
                thickness_m: 0.20,
                offset_m: 0.0,
                outer_m: vec![[0.0, 0.0], [10.0, 0.0], [10.0, 8.0], [0.0, 8.0]],
                voids_m: vec![vec![[4.0, 3.0], [6.0, 3.0], [6.0, 5.0], [4.0, 5.0]]],
                sketch_line_start_id: 610,
            })
            .unwrap()
            .add_sketched_slab(SketchedSlabSpec {
                id: 630,
                kind: SlabKind::Ceiling,
                level_id: 100,
                level_elevation_m: 0.0,
                type_id: 202,
                thickness_m: 0.05,
                offset_m: 2.8,
                outer_m: vec![[0.2, 0.2], [9.8, 0.2], [9.8, 7.8], [0.2, 7.8]],
                voids_m: vec![],
                sketch_line_start_id: 640,
            })
            .unwrap()
            .add_sketched_slab(SketchedSlabSpec {
                id: 660,
                kind: SlabKind::ProfileRoof,
                level_id: 101,
                level_elevation_m: 3.6,
                type_id: 203,
                thickness_m: 0.30,
                offset_m: 0.0,
                outer_m: vec![[-0.5, -0.5], [10.5, -0.5], [10.5, 8.5], [-0.5, 8.5]],
                voids_m: vec![],
                sketch_line_start_id: 670,
            })
            .unwrap()
            .add_column(ColumnSpec {
                id: 700,
                structural: false,
                base_level_id: 100,
                base_level_elevation_m: 0.0,
                top_level_id: Some(101),
                center_m: [2.0, 4.0],
                width_m: 0.40,
                depth_m: 0.40,
                height_m: 3.6,
                base_offset_m: 0.0,
                symbol_id: Some(701),
                type_name: Some("400 x 400mm Concrete".to_string()),
            })
            .unwrap()
            .add_column(ColumnSpec {
                id: 710,
                structural: true,
                base_level_id: 100,
                base_level_elevation_m: 0.0,
                top_level_id: Some(101),
                center_m: [8.0, 4.0],
                width_m: 0.30,
                depth_m: 0.30,
                height_m: 3.6,
                base_offset_m: 0.0,
                symbol_id: Some(711),
                type_name: Some("W310x97 Steel".to_string()),
            })
            .unwrap()
            .add_beam(BeamSpec {
                id: 720,
                level_id: 101,
                start_m: [2.0, 4.0],
                end_m: [8.0, 4.0],
                width_m: 0.25,
                depth_m: 0.45,
                top_z_m: 3.6,
            })
            .unwrap()
            .add_foundation(FoundationSpec {
                id: 730,
                level_id: 100,
                center_m: [8.0, 4.0],
                width_m: 1.5,
                depth_m: 1.5,
                thickness_m: 0.5,
                top_z_m: 0.0,
            })
            .unwrap()
            // Shard structural elements AND Ceiling 630 into /Partitions/22;
            // Ceiling 630's sketch lines (640..643) must automatically inherit /Partitions/22.
            .assign_partition(630, 22)
            .assign_partition(710, 22)
            .assign_partition(711, 22)
            .assign_partition(720, 22)
            .assign_partition(730, 22);

            let bytes = proj.to_bytes().unwrap();

            // Verify both /Partitions/21 and /Partitions/22 exist AND that sharded IDs live exclusively in /Partitions/22
            let mut rvt = Revit::from_bytes(bytes.clone(), Limits::default()).unwrap();
            let p21_raw = rvt.read_stream("Partitions/21").expect("missing /Partitions/21");
            let p22_raw = rvt.read_stream("Partitions/22").expect("missing /Partitions/22");
            let p21_bytes = bimcraft_rvt::gzip::inflate_members(&p21_raw, 16 * 1024 * 1024).unwrap().bytes;
            let p22_bytes = bimcraft_rvt::gzip::inflate_members(&p22_raw, 16 * 1024 * 1024).unwrap().bytes;
            let wide = year >= 2024;
            let has_record = |buf: &[u8], id: u32, cat: CategoryId| -> bool {
                let cat_le = cat.as_i64().to_le_bytes();
                if wide {
                    let id_le = u64::from(id).to_le_bytes();
                    let tag_le = PARENTS_TAG.wrapping_sub(12).to_le_bytes();
                    buf.windows(26).any(|w| w[0..8] == id_le && w[12..14] == tag_le && w[14..18] == [0, 0, 0, 0] && w[18..26] == cat_le)
                } else {
                    let id_le = id.to_le_bytes();
                    let hdr_le = HEADER_TAG.to_le_bytes();
                    buf.windows(22).any(|w| w[0..4] == id_le && w[8..10] == hdr_le && w[10..14] == [0, 0, 0, 0] && w[14..22] == cat_le)
                }
            };
            for (sharded_id, cat) in [
                (630u32, CategoryId::Ceiling),
                (640, CategoryId::SketchLines),
                (641, CategoryId::SketchLines),
                (642, CategoryId::SketchLines),
                (643, CategoryId::SketchLines),
                (710, CategoryId::StructuralColumn),
                (711, CategoryId::StructuralColumn),
                (720, CategoryId::Beam),
                (730, CategoryId::StructuralFoundation),
            ] {
                assert!(has_record(&p22_bytes, sharded_id, cat), "year {year}: expected id {sharded_id} ({cat:?}) in /Partitions/22");
                assert!(
                    !has_record(&p21_bytes, sharded_id, cat),
                    "year {year}: id {sharded_id} ({cat:?}) must not be duplicated in /Partitions/21"
                );
            }
            // Spot-check that non-sharded elements (Wall 200, Floor 600, Floor sketch 610, Arch Column 700) stayed in /Partitions/21
            for (default_id, cat) in
                [(200u32, CategoryId::Wall), (600, CategoryId::Floor), (610, CategoryId::SketchLines), (700, CategoryId::Column)]
            {
                assert!(has_record(&p21_bytes, default_id, cat), "year {year}: expected id {default_id} ({cat:?}) in /Partitions/21");
                assert!(!has_record(&p22_bytes, default_id, cat), "year {year}: id {default_id} ({cat:?}) must not be in /Partitions/22");
            }

            let imported = bimcraft_rvt::import(&bytes, &format!("Phase4_{year}.rvt")).unwrap();
            let elems = &imported.model.elements;

            let levels = elems.values().filter(|e| matches!(e, bimcraft_core::model::Element::Level(_))).count();
            let walls = elems.values().filter(|e| matches!(e, bimcraft_core::model::Element::Wall(_))).count();
            let doors: Vec<_> = elems
                .values()
                .filter_map(|e| match e {
                    bimcraft_core::model::Element::Door(d) => Some(d),
                    _ => None,
                })
                .collect();
            let windows: Vec<_> = elems
                .values()
                .filter_map(|e| match e {
                    bimcraft_core::model::Element::Window(w) => Some(w),
                    _ => None,
                })
                .collect();
            let floors: Vec<_> = elems
                .values()
                .filter_map(|e| match e {
                    bimcraft_core::model::Element::Floor(f) => Some(f),
                    _ => None,
                })
                .collect();
            let ceilings: Vec<_> = elems
                .values()
                .filter_map(|e| match e {
                    bimcraft_core::model::Element::Ceiling(c) => Some(c),
                    _ => None,
                })
                .collect();
            let roofs: Vec<_> = elems
                .values()
                .filter_map(|e| match e {
                    bimcraft_core::model::Element::Roof(r) => Some(r),
                    _ => None,
                })
                .collect();
            let arch_cols: Vec<_> = elems
                .values()
                .filter_map(|e| match e {
                    bimcraft_core::model::Element::Column(c) => Some(c),
                    _ => None,
                })
                .collect();
            let struct_cols: Vec<_> = elems
                .values()
                .filter_map(|e| match e {
                    bimcraft_core::model::Element::StructuralColumn(c) => Some(c),
                    _ => None,
                })
                .collect();
            let beams: Vec<_> = elems
                .values()
                .filter_map(|e| match e {
                    bimcraft_core::model::Element::Beam(b) => Some(b),
                    _ => None,
                })
                .collect();
            let footings: Vec<_> = elems
                .values()
                .filter_map(|e| match e {
                    bimcraft_core::model::Element::Footing(f) => Some(f),
                    _ => None,
                })
                .collect();

            assert_eq!(levels, 2, "year {year}: levels, skipped={:?}", imported.skipped);
            assert_eq!(walls, 4, "year {year}: walls, skipped={:?}", imported.skipped);
            assert_eq!(doors.len(), 1, "year {year}: doors, skipped={:?}", imported.skipped);
            assert_eq!(windows.len(), 1, "year {year}: windows, skipped={:?}", imported.skipped);
            assert_eq!(floors.len(), 1, "year {year}: floors, skipped={:?}", imported.skipped);
            assert_eq!(ceilings.len(), 1, "year {year}: ceilings, skipped={:?}", imported.skipped);
            assert_eq!(roofs.len(), 1, "year {year}: roofs, skipped={:?}", imported.skipped);
            assert_eq!(arch_cols.len(), 1, "year {year}: arch columns, skipped={:?}", imported.skipped);
            assert_eq!(struct_cols.len(), 1, "year {year}: struct columns, skipped={:?}", imported.skipped);
            assert_eq!(beams.len(), 1, "year {year}: beams, skipped={:?}", imported.skipped);
            assert_eq!(footings.len(), 1, "year {year}: footings, skipped={:?}", imported.skipped);

            // Hosted Door & Window: type name, offset, sill, and imported opening type dimensions
            assert_eq!(doors[0].type_name, "915 x 2134mm Entry", "year {year}: door type_name");
            assert!((doors[0].offset - 3000.0).abs() < 50.0, "year {year}: door offset {}", doors[0].offset);
            let door_ty = imported.model.types.door.get("915 x 2134mm Entry").expect("door type");
            assert!((door_ty.width - 915.0).abs() < 20.0, "year {year}: door width {}", door_ty.width);
            assert!((door_ty.height - 2134.0).abs() < 20.0, "year {year}: door height {}", door_ty.height);

            assert_eq!(windows[0].type_name, "1200 x 1500mm Fixed", "year {year}: window type_name");
            assert!((windows[0].offset - 4000.0).abs() < 50.0, "year {year}: window offset {}", windows[0].offset);
            assert!((windows[0].sill - 900.0).abs() < 50.0, "year {year}: window sill {}", windows[0].sill);
            let win_ty = imported.model.types.window.get("1200 x 1500mm Fixed").expect("window type");
            assert!((win_ty.width - 1200.0).abs() < 20.0, "year {year}: win width {}", win_ty.width);
            assert!((win_ty.height - 1500.0).abs() < 20.0, "year {year}: win height {}", win_ty.height);

            // Floor outer loop (10m x 8m) + interior void (4..6m x 3..5m)
            let bbox_2d = |pts: &[bimcraft_core::geom::P2]| -> (f64, f64, f64, f64) {
                let min_x = pts.iter().map(|p| p.0).fold(f64::INFINITY, f64::min);
                let max_x = pts.iter().map(|p| p.0).fold(f64::NEG_INFINITY, f64::max);
                let min_y = pts.iter().map(|p| p.1).fold(f64::INFINITY, f64::min);
                let max_y = pts.iter().map(|p| p.1).fold(f64::NEG_INFINITY, f64::max);
                (min_x, max_x, min_y, max_y)
            };
            assert_eq!(floors[0].boundary.len(), 4, "year {year}: floor outer loop");
            let (fx0, fx1, fy0, fy1) = bbox_2d(&floors[0].boundary);
            assert!((fx0 - 0.0).abs() < 5.0 && (fx1 - 10_000.0).abs() < 5.0 && (fy0 - 0.0).abs() < 5.0 && (fy1 - 8000.0).abs() < 5.0);
            assert_eq!(floors[0].openings.len(), 1, "year {year}: floor void loop");
            let (vx0, vx1, vy0, vy1) = bbox_2d(&floors[0].openings[0]);
            assert!((vx0 - 4000.0).abs() < 5.0 && (vx1 - 6000.0).abs() < 5.0 && (vy0 - 3000.0).abs() < 5.0 && (vy1 - 5000.0).abs() < 5.0);

            // Ceiling boundary (0.2..9.8m x 0.2..7.8m) and Roof footprint (-0.5..10.5m x -0.5..8.5m)
            assert_eq!(ceilings[0].boundary.len(), 4, "year {year}: ceiling boundary");
            let (cx0, cx1, cy0, cy1) = bbox_2d(&ceilings[0].boundary);
            assert!((cx0 - 200.0).abs() < 5.0 && (cx1 - 9800.0).abs() < 5.0 && (cy0 - 200.0).abs() < 5.0 && (cy1 - 7800.0).abs() < 5.0);

            assert_eq!(roofs[0].boundary.len(), 4, "year {year}: roof footprint");
            let (rx0, rx1, ry0, ry1) = bbox_2d(&roofs[0].boundary);
            assert!((rx0 - -500.0).abs() < 5.0 && (rx1 - 10_500.0).abs() < 5.0 && (ry0 - -500.0).abs() < 5.0 && (ry1 - 8500.0).abs() < 5.0);

            // Columns: type name + exact center coordinates (2m, 4m) and (8m, 4m)
            assert_eq!(arch_cols[0].type_name, "400 x 400mm Concrete", "year {year}: arch col type");
            assert!((arch_cols[0].at.0 - 2000.0).abs() < 5.0 && (arch_cols[0].at.1 - 4000.0).abs() < 5.0);
            assert_eq!(struct_cols[0].type_name, "W310x97 Steel", "year {year}: struct col type");
            assert!((struct_cols[0].at.0 - 8000.0).abs() < 5.0 && (struct_cols[0].at.1 - 4000.0).abs() < 5.0);

            // Beam: 6.0m span along X from (2000, 4000) to (8000, 4000)
            let beam_len = (beams[0].end.0 - beams[0].start.0).hypot(beams[0].end.1 - beams[0].start.1);
            assert!((beam_len - 6000.0).abs() < 10.0, "year {year}: beam length {beam_len}");
            assert!((beams[0].start.1 - 4000.0).abs() < 10.0 && (beams[0].end.1 - 4000.0).abs() < 10.0);

            // Footing: center (8000, 4000) and thickness 500mm
            assert!((footings[0].at.0 - 8000.0).abs() < 5.0 && (footings[0].at.1 - 4000.0).abs() < 5.0);
            assert!((footings[0].height - 500.0).abs() < 50.0, "year {year}: footing thickness {}", footings[0].height);
        }
    }

    #[test]
    fn phase4_negative_validation_rejects_malformed_specs() {
        let bad_opening = HostedOpeningSpec {
            id: 500,
            kind: OpeningKind::Door,
            host_wall_id: 400,
            symbol_id: 501,
            type_name: "Door".to_string(),
            wall_start_m: [0.0, 0.0],
            wall_end_m: [1.0, 0.0],
            wall_base_z_m: 0.0,
            wall_thickness_m: 0.2,
            offset_along_wall_m: 0.5,
            width_m: 1.5,
            height_m: 2.1,
            sill_m: 0.0,
        };
        assert!(matches!(bad_opening.validate_and_boxes(), Err(WriteError::InvalidField("opening", _))));

        let past_end = HostedOpeningSpec { wall_end_m: [5.0, 0.0], offset_along_wall_m: 4.8, width_m: 1.0, ..bad_opening.clone() };
        assert!(matches!(past_end.validate_and_boxes(), Err(WriteError::InvalidField("opening.offset_along_wall_m", _))));

        // Opening wall_thickness_m / sill_m exceeding MAX_REVIT_FEET rejected
        let huge_thick = HostedOpeningSpec {
            wall_end_m: [5.0, 0.0],
            width_m: 1.0,
            offset_along_wall_m: 2.5,
            wall_thickness_m: 100_000.0,
            ..bad_opening.clone()
        };
        assert!(matches!(huge_thick.validate_and_boxes(), Err(WriteError::InvalidField("opening.wall_thickness_m", _))));
        let huge_sill =
            HostedOpeningSpec { wall_end_m: [5.0, 0.0], width_m: 1.0, offset_along_wall_m: 2.5, sill_m: 100_000.0, ..bad_opening.clone() };
        assert!(matches!(huge_sill.validate_and_boxes(), Err(WriteError::InvalidField("opening.sill_m", _))));

        // Degenerate zero-area slab loop, void outside outer loop, out-of-range thickness, and sketch ID collision
        let bad_slab = SketchedSlabSpec {
            id: 600,
            kind: SlabKind::Floor,
            level_id: 100,
            level_elevation_m: 0.0,
            type_id: 201,
            thickness_m: 0.2,
            offset_m: 0.0,
            outer_m: vec![[0.0, 0.0], [2.0, 0.0], [4.0, 0.0]],
            voids_m: vec![],
            sketch_line_start_id: 610,
        };
        assert!(matches!(bad_slab.validate_and_build(), Err(WriteError::InvalidField("slab.outer_m", _))));

        let void_outside = SketchedSlabSpec {
            outer_m: vec![[0.0, 0.0], [10.0, 0.0], [10.0, 8.0], [0.0, 8.0]],
            voids_m: vec![vec![[20.0, 20.0], [22.0, 20.0], [22.0, 22.0], [20.0, 22.0]]],
            ..bad_slab.clone()
        };
        assert!(matches!(void_outside.validate_and_build(), Err(WriteError::InvalidField("slab.voids_m", _))));

        let bad_thick_slab =
            SketchedSlabSpec { outer_m: vec![[0.0, 0.0], [10.0, 0.0], [10.0, 8.0], [0.0, 8.0]], thickness_m: 25.0, ..bad_slab.clone() };
        assert!(matches!(bad_thick_slab.validate_and_build(), Err(WriteError::InvalidField("slab.thickness_m", _))));

        let colliding_sketch_id = SketchedSlabSpec {
            outer_m: vec![[0.0, 0.0], [10.0, 0.0], [10.0, 8.0], [0.0, 8.0]],
            sketch_line_start_id: 599, // overlaps slab id 600
            ..bad_slab
        };
        assert!(matches!(colliding_sketch_id.validate_and_build(), Err(WriteError::DuplicateElementId(600))));

        // Beam aspect ratio, diagonal span, id == level_id, and negative MAX_REVIT_FEET bound
        let stubby_beam =
            BeamSpec { id: 720, level_id: 101, start_m: [0.0, 0.0], end_m: [1.0, 0.0], width_m: 0.5, depth_m: 0.4, top_z_m: 3.0 };
        assert!(matches!(stubby_beam.validate_and_box(), Err(WriteError::InvalidField("beam", _))));
        let diag_beam = BeamSpec { end_m: [6.0, 6.0], width_m: 0.25, ..stubby_beam.clone() };
        assert!(matches!(diag_beam.validate_and_box(), Err(WriteError::InvalidField("beam", _))));
        let same_id_beam = BeamSpec { id: 101, end_m: [6.0, 0.0], width_m: 0.25, ..stubby_beam.clone() };
        assert!(matches!(same_id_beam.validate_and_box(), Err(WriteError::InvalidField("beam", _))));
        let neg_oob_beam = BeamSpec { start_m: [0.0, -76_200.0], end_m: [6.0, -76_200.0], width_m: 0.5, depth_m: 0.4, ..stubby_beam };
        assert!(matches!(neg_oob_beam.validate_and_box(), Err(WriteError::InvalidField("beam.bbox", _))));

        // Column mismatched symbol/name, top_level == base_level, symbol_id == id, and MAX_REVIT_FEET box
        let bad_col = ColumnSpec {
            id: 700,
            structural: true,
            base_level_id: 100,
            base_level_elevation_m: 0.0,
            top_level_id: None,
            center_m: [1.0, 1.0],
            width_m: 0.3,
            depth_m: 0.3,
            height_m: 3.0,
            base_offset_m: 0.0,
            symbol_id: Some(701),
            type_name: None,
        };
        assert!(matches!(bad_col.validate_and_boxes(), Err(WriteError::InvalidField("column", _))));
        let same_levels_col = ColumnSpec { top_level_id: Some(100), symbol_id: None, ..bad_col.clone() };
        assert!(matches!(same_levels_col.validate_and_boxes(), Err(WriteError::InvalidField("column.top_level_id", _))));
        let self_sym_col = ColumnSpec { symbol_id: Some(700), type_name: Some("C1".to_string()), ..bad_col.clone() };
        assert!(matches!(self_sym_col.validate_and_boxes(), Err(WriteError::InvalidField("column.symbol_id", _))));
        let oob_col = ColumnSpec { center_m: [76_199.0, 0.0], width_m: 10.0, symbol_id: None, ..bad_col };
        assert!(matches!(oob_col.validate_and_boxes(), Err(WriteError::InvalidField("column.bbox", _))));

        // Foundation negative validations (dims, id == level_id, MAX_REVIT_FEET)
        let bad_footing =
            FoundationSpec { id: 730, level_id: 100, center_m: [1.0, 1.0], width_m: 0.0, depth_m: 1.5, thickness_m: 0.5, top_z_m: 0.0 };
        assert!(matches!(bad_footing.validate_and_box(), Err(WriteError::InvalidField("foundation", _))));
        let self_lvl_footing = FoundationSpec { id: 100, width_m: 1.5, ..bad_footing.clone() };
        assert!(matches!(self_lvl_footing.validate_and_box(), Err(WriteError::InvalidField("foundation", _))));
        let oob_footing = FoundationSpec { center_m: [-76_199.5, 0.0], width_m: 4.0, ..bad_footing };
        assert!(matches!(oob_footing.validate_and_box(), Err(WriteError::InvalidField("foundation.bbox", _))));

        // Writer-level referential integrity, symbol collision, and partition sharding guards
        let mut dangling = RvtWriter::new_project(2026, "C:\\Projects\\Dangling.rvt");
        dangling.add_level(LevelSpec::from_meters(100, "L1", 0.0).unwrap());
        dangling
            .add_hosted_opening(HostedOpeningSpec {
                id: 500,
                kind: OpeningKind::Door,
                host_wall_id: 999, // does not exist
                symbol_id: 501,
                type_name: "Door A".to_string(),
                wall_start_m: [0.0, 0.0],
                wall_end_m: [5.0, 0.0],
                wall_base_z_m: 0.0,
                wall_thickness_m: 0.25,
                offset_along_wall_m: 2.5,
                width_m: 0.9,
                height_m: 2.1,
                sill_m: 0.0,
            })
            .unwrap();
        assert!(matches!(dangling.validate(), Err(WriteError::InvalidField("opening.host_wall_id", _))));

        // Conflicting symbol_id reuse (same symbol_id with different type_name) rejected immediately
        let sym_conflict = dangling.add_hosted_opening(HostedOpeningSpec {
            id: 502,
            kind: OpeningKind::Door,
            host_wall_id: 999,
            symbol_id: 501,
            type_name: "Door B (Conflict)".to_string(),
            wall_start_m: [0.0, 0.0],
            wall_end_m: [5.0, 0.0],
            wall_base_z_m: 0.0,
            wall_thickness_m: 0.25,
            offset_along_wall_m: 2.5,
            width_m: 0.9,
            height_m: 2.1,
            sill_m: 0.0,
        });
        assert!(matches!(sym_conflict, Err(WriteError::InvalidField("opening.symbol_id", _))));

        // Partition ID < 21 AND non-shardable level ID AND unknown ID rejected
        let mut bad_part = RvtWriter::new_project(2026, "C:\\Projects\\BadPart.rvt");
        bad_part
            .add_level(LevelSpec::from_meters(100, "L1", 0.0).unwrap())
            .add_element(ElementSpec {
                id: 400,
                category: CategoryId::Wall,
                placed: true,
                bbox: FeetBox::from_meters([0.0, 0.0, 0.0], [5.0, 0.2, 3.0]).unwrap(),
                refs: vec![100],
            })
            .assign_partition(400, 20);
        assert!(matches!(bad_part.validate(), Err(WriteError::InvalidField("partition_assignment", _))));

        let mut level_part = RvtWriter::new_project(2026, "C:\\Projects\\LevelPart.rvt");
        level_part.add_level(LevelSpec::from_meters(100, "L1", 0.0).unwrap()).assign_partition(100, 22);
        assert!(matches!(level_part.validate(), Err(WriteError::InvalidField("partition_assignment", _))));

        // SketchLine referencing unknown level_id rejected
        let mut bad_sl = RvtWriter::new_project(2026, "C:\\Projects\\BadSL.rvt");
        bad_sl
            .add_level(LevelSpec::from_meters(100, "L1", 0.0).unwrap())
            .add_element(ElementSpec {
                id: 600,
                category: CategoryId::Floor,
                placed: true,
                bbox: FeetBox::from_meters([0.0, 0.0, -0.2], [5.0, 5.0, 0.0]).unwrap(),
                refs: vec![100],
            })
            .add_sketch_line(SketchLineSpec {
                id: 610,
                owner_id: 600,
                level_id: 999, // unknown level
                bbox: FeetBox::from_meters([0.0, 0.0, 0.0], [5.0, 0.0, 0.0]).unwrap(),
                curve: WallCurve::Line { start_m: [0.0, 0.0, 0.0], end_m: [5.0, 0.0, 0.0] },
            });
        assert!(matches!(bad_sl.validate(), Err(WriteError::InvalidField("sketch_line.level_id", _))));
    }

    #[test]
    fn phase5_mep_ducts_cable_trays_and_pipes_roundtrip_across_releases() {
        for release in [2023u32, 2024, 2026] {
            let mut w = RvtWriter::new_project(release, "C:\\Projects\\Phase5Mep.rvt");
            w.add_level(LevelSpec::from_meters(100, "Level 1", 0.0).unwrap());

            // Rectangular supply duct (0.60 m x 0.30 m)
            w.add_duct(DuctSpec {
                id: 800,
                level_id: 100,
                cable_tray: false,
                round: false,
                start_m: [0.0, 2.0, 3.0],
                end_m: [10.0, 2.0, 3.0],
                width_m: 0.60,
                height_m: 0.30,
            })
            .unwrap()
            .assign_partition(800, 23);

            // Round exhaust duct (0.40 m diameter)
            w.add_duct(DuctSpec {
                id: 801,
                level_id: 100,
                cable_tray: false,
                round: true,
                start_m: [2.0, 0.0, 3.2],
                end_m: [2.0, 8.0, 3.2],
                width_m: 0.40,
                height_m: 0.40,
            })
            .unwrap()
            .assign_partition(801, 23);

            // Cable tray (0.30 m x 0.10 m)
            w.add_duct(DuctSpec {
                id: 802,
                level_id: 100,
                cable_tray: true,
                round: false,
                start_m: [0.0, 5.0, 2.8],
                end_m: [6.0, 5.0, 2.8],
                width_m: 0.30,
                height_m: 0.10,
            })
            .unwrap()
            .assign_partition(802, 23);

            // Horizontal domestic water pipe (0.10 m diameter)
            w.add_pipe(PipeSpec { id: 810, level_id: 100, start_m: [0.0, 1.0, 2.6], end_m: [8.0, 1.0, 2.6], diameter_m: 0.10 })
                .unwrap()
                .assign_partition(810, 23);

            // Sloped sanitary pipe (0.15 m diameter, dropping 0.30 m over 6.0 m)
            w.add_pipe(PipeSpec { id: 811, level_id: 100, start_m: [0.0, 3.0, 2.5], end_m: [6.0, 3.0, 2.2], diameter_m: 0.15 })
                .unwrap()
                .assign_partition(811, 23);

            let bytes = w.to_bytes().unwrap();

            // Verify /Partitions/23 stream was actually written in the MS-CFB container.
            let cfb_doc = cfb::CompoundFile::open(Cursor::new(&bytes)).unwrap();
            assert!(cfb_doc.exists("/Partitions/23"), "release {release}: missing /Partitions/23");

            let imported = bimcraft_rvt::import(&bytes, "Phase5Mep.rvt").unwrap_or_else(|e| panic!("release {release} import failed: {e}"));
            let mut ducts = Vec::new();
            let mut trays = Vec::new();
            let mut pipes = Vec::new();
            for el in imported.model.elements.values() {
                match el {
                    bimcraft_core::model::Element::Duct(r) => ducts.push(r),
                    bimcraft_core::model::Element::CableTray(r) => trays.push(r),
                    bimcraft_core::model::Element::Pipe(r) => pipes.push(r),
                    _ => {}
                }
            }
            assert_eq!(ducts.len(), 2, "release {release}: expected 2 ducts");
            assert_eq!(trays.len(), 1, "release {release}: expected 1 cable tray");
            assert_eq!(pipes.len(), 2, "release {release}: expected 2 pipes");

            let run_type = |cat: &str, r: &bimcraft_core::model::Run| {
                imported
                    .model
                    .types
                    .runs
                    .get(cat)
                    .and_then(|m| m.get(&r.type_name))
                    .unwrap_or_else(|| panic!("release {release}: missing {cat} run type {}", r.type_name))
            };

            let rect = ducts.iter().find(|d| !run_type("duct", d).round).expect("rectangular duct");
            let rect_ty = run_type("duct", rect);
            assert!((rect_ty.width - 600.0).abs() < 2.0, "release {release}: rect width {}", rect_ty.width);
            assert!((rect_ty.depth - 300.0).abs() < 2.0, "release {release}: rect depth {}", rect_ty.depth);
            assert!((rect.end.0 - rect.start.0).abs() > 9_900.0, "release {release}: rect length mm");

            let rnd = ducts.iter().find(|d| run_type("duct", d).round).expect("round duct");
            let rnd_ty = run_type("duct", rnd);
            assert!((rnd_ty.width - 400.0).abs() < 2.0, "release {release}: round dia {}", rnd_ty.width);
            assert!((rnd_ty.depth - 400.0).abs() < 2.0, "release {release}: round depth {}", rnd_ty.depth);

            let tray = trays[0];
            let tray_ty = run_type("cabletray", tray);
            assert!(!tray_ty.round, "release {release}: tray must not be round");
            assert!((tray_ty.width - 300.0).abs() < 2.0, "release {release}: tray width {}", tray_ty.width);
            assert!((tray_ty.depth - 100.0).abs() < 2.0, "release {release}: tray depth {}", tray_ty.depth);

            let horiz_pipe = pipes.iter().find(|p| (p.offset - p.end_offset.unwrap_or(p.offset)).abs() < 10.0).expect("horizontal pipe");
            let hp_ty = run_type("pipe", horiz_pipe);
            assert!(hp_ty.round);
            assert!((hp_ty.width - 100.0).abs() < 2.0, "release {release}: horiz pipe dia {}", hp_ty.width);
            assert!((horiz_pipe.offset - 2600.0).abs() < 10.0, "release {release}: horiz pipe z {}", horiz_pipe.offset);

            let sloped_pipe = pipes.iter().find(|p| (p.offset - p.end_offset.unwrap_or(p.offset)).abs() > 100.0).expect("sloped pipe");
            let sp_ty = run_type("pipe", sloped_pipe);
            assert!(sp_ty.round);
            assert!((sp_ty.width - 150.0).abs() < 2.0, "release {release}: sloped pipe dia {}", sp_ty.width);
            assert!((sloped_pipe.offset - 2500.0).abs() < 10.0);
            assert!((sloped_pipe.end_offset.unwrap() - 2200.0).abs() < 10.0);
        }
    }

    #[test]
    fn phase5_model_to_rvt_bridge_and_ifc_end_to_end_roundtrip() {
        use bimcraft_core::model::Element;

        // Build a rich multi-discipline seed model (Arch + Struct + MEP) via RvtWriter -> bimcraft_rvt::import
        // so every element matches exact bimcraft_core::Model invariants.
        let mut seed = RvtWriter::new_project(2026, "C:\\Projects\\SeedBuilding.rvt");
        seed.add_level(LevelSpec::from_meters(100, "Ground Floor", 0.0).unwrap())
            .add_level(LevelSpec::from_meters(101, "Level 2", 3.5).unwrap())
            .add_material(MaterialSpec { id: 200, name: "Concrete".into(), rgb: Some([170, 170, 170]), transparency: 0.0 })
            .add_material(MaterialSpec { id: 201, name: "Gypsum Board".into(), rgb: Some([240, 240, 240]), transparency: 0.0 })
            .add_compound_type(
                300,
                CategoryId::Wall,
                "Exterior 250mm",
                vec![
                    CompoundLayerSpec { width_m: 0.20, function: LayerFunction::Structure, material_id: Some(200) },
                    CompoundLayerSpec { width_m: 0.05, function: LayerFunction::Finish1, material_id: Some(201) },
                ],
            )
            .add_compound_type(
                301,
                CategoryId::Floor,
                "Slab 200mm",
                vec![CompoundLayerSpec { width_m: 0.20, function: LayerFunction::Structure, material_id: Some(200) }],
            )
            .add_compound_type(
                302,
                CategoryId::Ceiling,
                "Ceiling 50mm",
                vec![CompoundLayerSpec { width_m: 0.05, function: LayerFunction::Finish1, material_id: Some(201) }],
            )
            .add_compound_type(
                303,
                CategoryId::Roof,
                "Roof 250mm",
                vec![CompoundLayerSpec { width_m: 0.25, function: LayerFunction::Structure, material_id: Some(200) }],
            );

        // 4 straight walls + 1 arc wall
        let straight_walls: [(u32, [f64; 3], [f64; 3]); 4] = [
            (400u32, [0.0, 0.0, 0.0], [10.0, 0.0, 0.0]),
            (401, [10.0, 0.0, 0.0], [10.0, 8.0, 0.0]),
            (402, [10.0, 8.0, 0.0], [0.0, 8.0, 0.0]),
            (403, [0.0, 8.0, 0.0], [0.0, 0.0, 0.0]),
        ];
        for (id, s, e) in straight_walls {
            let min = [s[0].min(e[0]) - 0.125, s[1].min(e[1]) - 0.125, 0.0];
            let max = [s[0].max(e[0]) + 0.125, s[1].max(e[1]) + 0.125, 3.5];
            seed.add_element(ElementSpec {
                id,
                category: CategoryId::Wall,
                placed: true,
                bbox: FeetBox::from_meters(min, max).unwrap(),
                refs: vec![100, 300],
            })
            .add_wall_geometry(
                id,
                WallCurve::Line { start_m: s, end_m: e },
                WallOrientationSpec { location_line: 0, flip: false },
            );
        }
        seed.add_element(ElementSpec {
            id: 404,
            category: CategoryId::Wall,
            placed: true,
            bbox: FeetBox::from_meters([12.0, -0.5, 0.0], [16.0, 2.5, 3.5]).unwrap(),
            refs: vec![100, 300],
        })
        .add_wall_geometry(
            404,
            WallCurve::Arc {
                centre_m: [14.0, 0.0, 0.0],
                radius_m: 2.0,
                start_angle_rad: 0.0,
                end_angle_rad: std::f64::consts::PI,
                ccw: true,
            },
            WallOrientationSpec { location_line: 0, flip: false },
        );

        // Hosted door & window on wall 400
        seed.add_hosted_opening(HostedOpeningSpec {
            id: 500,
            kind: OpeningKind::Door,
            host_wall_id: 400,
            symbol_id: 501,
            type_name: "Single Flush 900x2100".into(),
            wall_start_m: [0.0, 0.0],
            wall_end_m: [10.0, 0.0],
            wall_base_z_m: 0.0,
            wall_thickness_m: 0.25,
            offset_along_wall_m: 2.5,
            width_m: 0.9,
            height_m: 2.1,
            sill_m: 0.0,
        })
        .unwrap()
        .add_hosted_opening(HostedOpeningSpec {
            id: 502,
            kind: OpeningKind::Window,
            host_wall_id: 400,
            symbol_id: 503,
            type_name: "Fixed 1200x1400".into(),
            wall_start_m: [0.0, 0.0],
            wall_end_m: [10.0, 0.0],
            wall_base_z_m: 0.0,
            wall_thickness_m: 0.25,
            offset_along_wall_m: 7.0,
            width_m: 1.2,
            height_m: 1.4,
            sill_m: 0.9,
        })
        .unwrap();

        // Floor with courtyard void, ceiling, roof, room
        seed.add_sketched_slab(SketchedSlabSpec {
            id: 600,
            kind: SlabKind::Floor,
            level_id: 100,
            level_elevation_m: 0.0,
            type_id: 301,
            thickness_m: 0.2,
            offset_m: 0.0,
            outer_m: vec![[0.0, 0.0], [10.0, 0.0], [10.0, 8.0], [0.0, 8.0]],
            voids_m: vec![vec![[4.0, 3.0], [6.0, 3.0], [6.0, 5.0], [4.0, 5.0]]],
            sketch_line_start_id: 610,
        })
        .unwrap()
        .add_sketched_slab(SketchedSlabSpec {
            id: 630,
            kind: SlabKind::Ceiling,
            level_id: 100,
            level_elevation_m: 0.0,
            type_id: 302,
            thickness_m: 0.05,
            offset_m: 2.8,
            outer_m: vec![[0.0, 0.0], [10.0, 0.0], [10.0, 8.0], [0.0, 8.0]],
            voids_m: vec![],
            sketch_line_start_id: 640,
        })
        .unwrap()
        .add_sketched_slab(SketchedSlabSpec {
            id: 660,
            kind: SlabKind::ProfileRoof,
            level_id: 101,
            level_elevation_m: 3.5,
            type_id: 303,
            thickness_m: 0.25,
            offset_m: 0.0,
            outer_m: vec![[-0.5, -0.5], [10.5, -0.5], [10.5, 8.5], [-0.5, 8.5]],
            voids_m: vec![],
            sketch_line_start_id: 670,
        })
        .unwrap()
        .add_element(ElementSpec {
            id: 690,
            category: CategoryId::Room,
            placed: true,
            bbox: FeetBox::from_meters([0.5, 0.5, 0.0], [9.5, 7.5, 3.0]).unwrap(),
            refs: vec![100],
        })
        .add_room_identity(690, "101", "Office 101");

        // Columns (arch + struct), beam, foundation
        seed.add_column(ColumnSpec {
            id: 700,
            structural: false,
            base_level_id: 100,
            base_level_elevation_m: 0.0,
            top_level_id: Some(101),
            center_m: [2.0, 2.0],
            width_m: 0.4,
            depth_m: 0.4,
            height_m: 3.5,
            base_offset_m: 0.0,
            symbol_id: Some(701),
            type_name: Some("Concrete 400x400".into()),
        })
        .unwrap()
        .add_column(ColumnSpec {
            id: 702,
            structural: true,
            base_level_id: 100,
            base_level_elevation_m: 0.0,
            top_level_id: Some(101),
            center_m: [8.0, 6.0],
            width_m: 0.4,
            depth_m: 0.4,
            height_m: 3.5,
            base_offset_m: 0.0,
            symbol_id: Some(703),
            type_name: Some("Concrete 400x400".into()),
        })
        .unwrap()
        .add_beam(BeamSpec { id: 710, level_id: 101, start_m: [2.0, 2.0], end_m: [8.0, 2.0], width_m: 0.3, depth_m: 0.5, top_z_m: 3.5 })
        .unwrap()
        .add_foundation(FoundationSpec {
            id: 720,
            level_id: 100,
            center_m: [2.0, 2.0],
            width_m: 1.5,
            depth_m: 1.5,
            thickness_m: 0.5,
            top_z_m: 0.0,
        })
        .unwrap();

        // MEP runs: rect duct, round duct, cable tray, sloped pipe
        seed.add_duct(DuctSpec {
            id: 800,
            level_id: 100,
            cable_tray: false,
            round: false,
            start_m: [1.0, 1.0, 3.1],
            end_m: [9.0, 1.0, 3.1],
            width_m: 0.5,
            height_m: 0.25,
        })
        .unwrap()
        .add_duct(DuctSpec {
            id: 801,
            level_id: 100,
            cable_tray: false,
            round: true,
            start_m: [1.0, 4.0, 3.2],
            end_m: [9.0, 4.0, 3.2],
            width_m: 0.35,
            height_m: 0.35,
        })
        .unwrap()
        .add_duct(DuctSpec {
            id: 802,
            level_id: 100,
            cable_tray: true,
            round: false,
            start_m: [1.0, 6.0, 2.9],
            end_m: [9.0, 6.0, 2.9],
            width_m: 0.3,
            height_m: 0.1,
        })
        .unwrap()
        .add_pipe(PipeSpec { id: 810, level_id: 100, start_m: [1.0, 2.0, 2.7], end_m: [9.0, 2.0, 2.5], diameter_m: 0.1 })
        .unwrap();

        let seed_bytes = seed.to_bytes().unwrap();
        let model = bimcraft_rvt::import(&seed_bytes, "SeedBuilding.rvt").unwrap().model;

        // 1. Direct bimcraft_core::Model -> clean-room .rvt -> bimcraft_rvt::import
        let opts = ModelExportOptions::default();
        let (rvt_bytes, report) = export_model_to_rvt(&model, &opts).unwrap();
        assert_eq!(report.levels, 2);
        assert_eq!(report.walls, 5);
        assert_eq!(report.doors, 1);
        assert_eq!(report.windows, 1);
        assert_eq!(report.floors, 1);
        assert_eq!(report.ceilings, 1);
        assert_eq!(report.roofs, 1);
        assert_eq!(report.rooms, 1);
        assert_eq!(report.columns + report.structural_columns, 2);
        assert_eq!(report.beams, 1);
        assert_eq!(report.footings, 1);
        assert_eq!(report.ducts, 2);
        assert_eq!(report.cable_trays, 1);
        assert_eq!(report.pipes, 1);
        assert!(report.skipped.is_empty(), "unexpected skipped: {:?}", report.skipped);

        let cfb_doc = cfb::CompoundFile::open(Cursor::new(&rvt_bytes)).unwrap();
        assert!(cfb_doc.exists("/Partitions/21"));
        assert!(cfb_doc.exists("/Partitions/22"));
        assert!(cfb_doc.exists("/Partitions/23"));

        let imported = bimcraft_rvt::import(&rvt_bytes, "ExportedBuilding.rvt").unwrap();
        let mut counts = [0usize; 14];
        for el in imported.model.elements.values() {
            match el {
                Element::Level(_) => counts[0] += 1,
                Element::Wall(_) => counts[1] += 1,
                Element::Door(_) => counts[2] += 1,
                Element::Window(_) => counts[3] += 1,
                Element::Floor(_) => counts[4] += 1,
                Element::Ceiling(_) => counts[5] += 1,
                Element::Roof(_) => counts[6] += 1,
                Element::Room(_) => counts[7] += 1,
                Element::Column(_) | Element::StructuralColumn(_) => counts[8] += 1,
                Element::Beam(_) => counts[9] += 1,
                Element::Footing(_) => counts[10] += 1,
                Element::Duct(_) => counts[11] += 1,
                Element::CableTray(_) => counts[12] += 1,
                Element::Pipe(_) => counts[13] += 1,
                _ => {}
            }
        }
        assert_eq!(counts, [2, 5, 1, 1, 1, 1, 1, 1, 2, 1, 1, 2, 1, 1]);

        // 2. End-to-end IFC4 -> bimcraft_core::import::ifc -> export_model_to_rvt -> bimcraft_rvt::import
        let ifc_step = bimcraft_core::ifc::export(&model);
        let ifc_imported = bimcraft_core::import::ifc(ifc_step.as_bytes(), "SeedBuilding.ifc").expect("IFC4 import");
        let (ifc_rvt_bytes, ifc_report) = export_model_to_rvt(&ifc_imported.model, &opts).unwrap();
        assert!(ifc_report.levels >= 2, "IFC levels: {}", ifc_report.levels);
        assert!(ifc_report.walls >= 4, "IFC walls: {}", ifc_report.walls);
        assert!(ifc_report.floors >= 1, "IFC floors: {}", ifc_report.floors);
        assert!(ifc_report.doors >= 1, "IFC doors: {}", ifc_report.doors);
        assert!(ifc_report.windows >= 1, "IFC windows: {}", ifc_report.windows);

        let ifc_rvt_back = bimcraft_rvt::import(&ifc_rvt_bytes, "FromIfc.rvt").expect("RVT import from IFC-derived model");
        let back_levels = ifc_rvt_back.model.elements.values().filter(|e| matches!(e, Element::Level(_))).count();
        let back_walls = ifc_rvt_back.model.elements.values().filter(|e| matches!(e, Element::Wall(_))).count();
        let back_floors = ifc_rvt_back.model.elements.values().filter(|e| matches!(e, Element::Floor(_))).count();
        let back_doors = ifc_rvt_back.model.elements.values().filter(|e| matches!(e, Element::Door(_))).count();
        let back_windows = ifc_rvt_back.model.elements.values().filter(|e| matches!(e, Element::Window(_))).count();
        let back_cols =
            ifc_rvt_back.model.elements.values().filter(|e| matches!(e, Element::Column(_) | Element::StructuralColumn(_))).count();
        let back_beams = ifc_rvt_back.model.elements.values().filter(|e| matches!(e, Element::Beam(_))).count();
        assert_eq!(back_levels, ifc_report.levels);
        assert_eq!(back_walls, ifc_report.walls);
        assert_eq!(back_floors, ifc_report.floors);
        assert_eq!(back_doors, ifc_report.doors);
        assert_eq!(back_windows, ifc_report.windows);
        assert_eq!(back_cols, ifc_report.columns + ifc_report.structural_columns);
        assert_eq!(back_beams, ifc_report.beams);
    }

    #[test]
    fn phase5_bridge_edge_cases_empty_non_sharded_legacy_2023_and_diagnostics() {
        use bimcraft_core::geom::P2;
        use bimcraft_core::model::{Element, Model};

        // 1. Truly empty/zero-level model synthesizes fallback Level 1 + respects custom `updated` timestamp
        //    and sanitizes control/PUA characters from the project title.
        let mut empty = Model::new("Empty\tProject\u{e001}");
        let all_ids: Vec<_> = empty.elements.iter().map(|(&id, _)| id).collect();
        for id in all_ids {
            empty.elements.remove(id);
        }
        let custom_opts = ModelExportOptions { updated: Some("2026-12-22T15:30:00Z".into()), ..ModelExportOptions::default() };
        let (empty_bytes, empty_report) = export_model_to_rvt(&empty, &custom_opts).unwrap();
        assert_eq!(empty_report.levels, 1);
        assert!(empty_report.skipped.is_empty());
        assert!(empty_report.warnings.is_empty());
        let mut revit_empty = Revit::from_bytes(empty_bytes.clone(), Limits::default()).unwrap();
        let atom = revit_empty.document_atom().unwrap().expect("ProjectInformation atom");
        assert_eq!(atom.updated.as_deref(), Some("2026-12-22T15:30:00Z"));
        assert_eq!(atom.title.as_deref(), Some("EmptyProject"));

        // 2. Seed a small model via RvtWriter -> bimcraft_rvt::import, then exercise:
        //    - missing-level GUID fallback
        //    - 180-deg arc wall cardinal extrema bounding box
        //    - diagonal (non-axis-aligned) beam skip diagnostic
        //    - square rectangular duct coerced to round with warning
        //    - non-sharded export (`shard_by_discipline: false`)
        let mut seed = RvtWriter::new_project(2026, "C:\\Projects\\EdgeCaseSeed.rvt");
        seed.add_level(LevelSpec::from_meters(100, "Ground", 0.0).unwrap())
            .add_compound_type(
                200,
                CategoryId::Wall,
                "W200",
                vec![CompoundLayerSpec { width_m: 0.20, function: LayerFunction::Structure, material_id: None }],
            )
            .add_element(ElementSpec {
                id: 400,
                category: CategoryId::Wall,
                placed: true,
                bbox: FeetBox::from_meters([-0.1, -0.1, 0.0], [6.1, 0.1, 3.0]).unwrap(),
                refs: vec![100, 200],
            })
            .add_wall_geometry(
                400,
                WallCurve::Line { start_m: [0.0, 0.0, 0.0], end_m: [6.0, 0.0, 0.0] },
                WallOrientationSpec { location_line: 0, flip: false },
            )
            .add_element(ElementSpec {
                id: 401,
                category: CategoryId::Wall,
                placed: true,
                bbox: FeetBox::from_meters([-0.1, -3.1, 0.0], [6.1, 0.1, 3.0]).unwrap(),
                refs: vec![100, 200],
            })
            .add_wall_geometry(
                401,
                WallCurve::Arc {
                    centre_m: [3.0, 0.0, 0.0],
                    radius_m: 3.0,
                    start_angle_rad: std::f64::consts::PI,
                    end_angle_rad: 2.0 * std::f64::consts::PI,
                    ccw: true,
                },
                WallOrientationSpec { location_line: 0, flip: false },
            )
            .add_beam(BeamSpec { id: 710, level_id: 100, start_m: [0.0, 0.0], end_m: [5.0, 0.0], width_m: 0.3, depth_m: 0.5, top_z_m: 3.0 })
            .unwrap()
            .add_duct(DuctSpec {
                id: 800,
                level_id: 100,
                cable_tray: false,
                round: false,
                start_m: [1.0, 1.0, 2.6],
                end_m: [5.0, 1.0, 2.6],
                width_m: 0.5,
                height_m: 0.3,
            })
            .unwrap();
        let seed_bytes = seed.to_bytes().unwrap();
        let mut model = bimcraft_rvt::import(&seed_bytes, "EdgeCaseSeed.rvt").unwrap().model;

        // Mutate: point first straight wall to a non-existent level GUID, make beam diagonal,
        // and make the rectangular duct type square (400x400, round=false).
        let bogus_level = bimcraft_core::model::Guid::from_u128(0xdead_beef_cafe_babe);
        let mut patched_straight_wall = false;
        let ids_in_model: Vec<_> = model.elements.iter().map(|(&id, _)| id).collect();
        for id in ids_in_model {
            if let Some(el) = model.elements.get_mut(id) {
                match el {
                    Element::Wall(w) if w.arc.abs() < 1e-6 && !patched_straight_wall => {
                        w.level = bogus_level;
                        patched_straight_wall = true;
                    }
                    Element::Beam(b) => {
                        b.start = P2(0.0, 0.0);
                        b.end = P2(5_000.0, 5_000.0);
                    }
                    _ => {}
                }
            }
        }
        assert!(patched_straight_wall);
        if let Some(duct_types) = model.types.runs.get_mut("duct") {
            for rt in duct_types.values_mut() {
                rt.width = 400.0;
                rt.depth = 400.0;
                rt.round = false;
            }
        }

        let non_sharded_opts = ModelExportOptions { shard_by_discipline: false, ..ModelExportOptions::default() };
        let (ns_bytes, ns_report) = export_model_to_rvt(&model, &non_sharded_opts).unwrap();
        assert_eq!(ns_report.walls, 2);
        assert_eq!(ns_report.beams, 0);
        assert_eq!(ns_report.ducts, 1);
        assert!(ns_report.skipped.iter().any(|s| s.contains("Beam")), "expected diagonal beam skip: {:?}", ns_report.skipped);
        assert!(
            ns_report.warnings.iter().any(|w| w.contains("coerced to round")),
            "expected square-duct warning: {:?}",
            ns_report.warnings
        );
        let ns_cfb = cfb::CompoundFile::open(Cursor::new(&ns_bytes)).unwrap();
        assert!(ns_cfb.exists("/Partitions/21"));
        assert!(!ns_cfb.exists("/Partitions/22"));
        assert!(!ns_cfb.exists("/Partitions/23"));

        let ns_imp = bimcraft_rvt::import(&ns_bytes, "NonSharded.rvt").unwrap();
        assert_eq!(ns_imp.model.elements.values().filter(|e| matches!(e, Element::Wall(_))).count(), 2);
        assert_eq!(ns_imp.model.elements.values().filter(|e| matches!(e, Element::Duct(_))).count(), 1);

        // 3. Legacy Revit 2023 (32-bit ElementId) via `export_model_to_rvt`
        let opts_2023 = ModelExportOptions { release_year: 2023, ..ModelExportOptions::default() };
        let (bytes_2023, rep_2023) = export_model_to_rvt(&model, &opts_2023).unwrap();
        assert_eq!(rep_2023.walls, 2);
        assert_eq!(rep_2023.ducts, 1);
        let imp_2023 = bimcraft_rvt::import(&bytes_2023, "Legacy2023.rvt").unwrap();
        assert_eq!(imp_2023.model.elements.values().filter(|e| matches!(e, Element::Wall(_))).count(), 2);
        assert_eq!(imp_2023.model.elements.values().filter(|e| matches!(e, Element::Duct(_))).count(), 1);

        // 4. RvtWriter::validate() catches directly-mutated invalid duct/pipe specs
        let mut w_bad = RvtWriter::new_project(2026, "C:\\Projects\\MutatedMep.rvt");
        w_bad.add_level(LevelSpec::from_meters(100, "L1", 0.0).unwrap());
        w_bad
            .add_duct(DuctSpec {
                id: 800,
                level_id: 100,
                cable_tray: false,
                round: false,
                start_m: [0.0, 0.0, 3.0],
                end_m: [5.0, 0.0, 3.0],
                width_m: 0.5,
                height_m: 0.3,
            })
            .unwrap();
        w_bad.ducts[0].width_m = f64::NAN;
        assert!(matches!(w_bad.validate(), Err(WriteError::InvalidField("duct.section", _))));
    }

    #[test]
    fn phase5_mep_negative_validation_rejects_malformed_specs() {
        let base_duct = DuctSpec {
            id: 800,
            level_id: 100,
            cable_tray: false,
            round: false,
            start_m: [0.0, 0.0, 3.0],
            end_m: [5.0, 0.0, 3.0],
            width_m: 0.5,
            height_m: 0.3,
        };
        assert!(matches!(DuctSpec { id: 100, ..base_duct.clone() }.validate_and_box(), Err(WriteError::DuplicateElementId(100))));
        assert!(matches!(
            DuctSpec { cable_tray: true, round: true, height_m: 0.5, ..base_duct.clone() }.validate_and_box(),
            Err(WriteError::InvalidField("duct.round", _))
        ));
        assert!(matches!(
            DuctSpec { width_m: 0.0, ..base_duct.clone() }.validate_and_box(),
            Err(WriteError::InvalidField("duct.section", _))
        ));
        assert!(matches!(
            DuctSpec { width_m: 10.0, ..base_duct.clone() }.validate_and_box(),
            Err(WriteError::InvalidField("duct.section", _))
        ));
        assert!(matches!(
            DuctSpec { end_m: [0.0, 0.0, 3.0], ..base_duct.clone() }.validate_and_box(),
            Err(WriteError::InvalidField("duct.length_m", _))
        ));
        assert!(matches!(
            DuctSpec { round: false, width_m: 0.4, height_m: 0.4, ..base_duct.clone() }.validate_and_box(),
            Err(WriteError::InvalidField("duct.round", _))
        ));
        assert!(matches!(
            DuctSpec { start_m: [76_201.0, 0.0, 3.0], end_m: [76_205.0, 0.0, 3.0], ..base_duct }.validate_and_box(),
            Err(WriteError::InvalidField("duct.endpoint", _))
        ));

        let base_pipe = PipeSpec { id: 810, level_id: 100, start_m: [0.0, 0.0, 2.5], end_m: [5.0, 0.0, 2.5], diameter_m: 0.1 };
        assert!(matches!(PipeSpec { id: 100, ..base_pipe.clone() }.validate_and_box(), Err(WriteError::DuplicateElementId(100))));
        assert!(matches!(
            PipeSpec { diameter_m: 0.0, ..base_pipe.clone() }.validate_and_box(),
            Err(WriteError::InvalidField("pipe.diameter_m", _))
        ));
        assert!(matches!(
            PipeSpec { diameter_m: 7.0, ..base_pipe.clone() }.validate_and_box(),
            Err(WriteError::InvalidField("pipe.diameter_m", _))
        ));
        assert!(matches!(
            PipeSpec { end_m: [0.0, 0.0, 2.5], ..base_pipe.clone() }.validate_and_box(),
            Err(WriteError::InvalidField("pipe.length_m", _))
        ));
        assert!(matches!(
            PipeSpec { start_m: [-76_201.0, 0.0, 2.5], end_m: [-76_205.0, 0.0, 2.5], ..base_pipe.clone() }.validate_and_box(),
            Err(WriteError::InvalidField("pipe.endpoint", _))
        ));

        // Dangling level_id rejected at writer validate()
        let mut w_duct = RvtWriter::new_project(2026, "C:\\Projects\\DanglingMep.rvt");
        w_duct.add_level(LevelSpec::from_meters(100, "L1", 0.0).unwrap());
        w_duct
            .add_duct(DuctSpec {
                id: 800,
                level_id: 999,
                cable_tray: false,
                round: false,
                start_m: [0.0, 0.0, 3.0],
                end_m: [5.0, 0.0, 3.0],
                width_m: 0.5,
                height_m: 0.3,
            })
            .unwrap();
        assert!(matches!(w_duct.validate(), Err(WriteError::InvalidField("element.level_id", _))));

        let mut w_pipe = RvtWriter::new_project(2026, "C:\\Projects\\DanglingPipe.rvt");
        w_pipe.add_level(LevelSpec::from_meters(100, "L1", 0.0).unwrap());
        w_pipe.add_pipe(PipeSpec { level_id: 999, ..base_pipe }).unwrap();
        assert!(matches!(w_pipe.validate(), Err(WriteError::InvalidField("element.level_id", _))));
    }

    #[test]
    fn phase6_curtain_walls_extruded_roofs_stairs_railings_and_mep_fittings_roundtrip_across_releases() {
        use bimcraft_core::family::Category;
        use bimcraft_core::model::Element;

        for year in [2023u32, 2024, 2026] {
            let mut w = RvtWriter::new_project(year, format!("C:\\Projects\\Phase6_{year}.rvt"));
            w.add_level(LevelSpec::from_meters(100, "Level 1", 0.0).unwrap())
                .add_level(LevelSpec::from_meters(101, "Level 2", 3.6).unwrap())
                .add_compound_type(
                    200,
                    CategoryId::Roof,
                    "Basic Roof - 250mm",
                    vec![CompoundLayerSpec { width_m: 0.25, material_id: None, function: LayerFunction::Structure }],
                );

            // 1a. Sloped gable extruded roof (+X plan line)
            w.add_extruded_roof(ExtrudedRoofSpec {
                id: 500,
                level_id: 101,
                type_id: 200,
                line_start_m: [0.0, 0.0],
                line_end_m: [10.0, 0.0],
                extrude_from_m: 0.0,
                extrude_to_m: 6.0,
                profile_top_m: vec![[0.0, 4.0], [5.0, 5.5], [10.0, 4.0]],
                thickness_m: 0.25,
                sketch_line_start_id: 510,
            })
            .unwrap();

            // 1b. Reversed-direction (-X) extruded roof verifying non-mirrored extrude bounds
            w.add_extruded_roof(ExtrudedRoofSpec {
                id: 550,
                level_id: 101,
                type_id: 200,
                line_start_m: [10.0, 12.0],
                line_end_m: [0.0, 12.0],
                extrude_from_m: 1.0,
                extrude_to_m: 5.0,
                profile_top_m: vec![[0.0, 4.0], [5.0, 5.2], [10.0, 4.0]],
                thickness_m: 0.25,
                sketch_line_start_id: 560,
            })
            .unwrap();

            // 2a. X-axis curtain wall (3 bays, 1 transom -> 13 mullions + 6 panels = 19 elements)
            let cw_ids = w
                .add_curtain_wall(CurtainWallSpec {
                    id_start: 600,
                    level_id: 100,
                    level_elevation_m: 0.0,
                    start_m: [0.0, 0.0],
                    end_m: [9.0, 0.0],
                    height_m: 3.6,
                    base_offset_m: 0.0,
                    bay_count: 3,
                    transom_count: 1,
                    mullion_width_m: 0.06,
                    mullion_depth_m: 0.14,
                    panel_thickness_m: 0.03,
                    mullion_symbol_id: 690,
                    mullion_type_name: "60x140mm Rectangular Mullion".into(),
                    panel_symbol_id: 691,
                    panel_type_name: "System Panel - Glazed".into(),
                })
                .unwrap();
            assert_eq!(cw_ids.mullion_ids.len(), 4 + 3 * 3);
            assert_eq!(cw_ids.panel_ids.len(), 6);

            // 2b. Y-axis curtain wall reusing shared symbols 690/691 (2 bays, 0 transoms -> 7 mullions + 2 panels = 9)
            let cw_y_ids = w
                .add_curtain_wall(CurtainWallSpec {
                    id_start: cw_ids.next_free_id,
                    level_id: 100,
                    level_elevation_m: 0.0,
                    start_m: [9.0, 0.0],
                    end_m: [9.0, 6.0],
                    height_m: 3.6,
                    base_offset_m: 0.0,
                    bay_count: 2,
                    transom_count: 0,
                    mullion_width_m: 0.06,
                    mullion_depth_m: 0.14,
                    panel_thickness_m: 0.03,
                    mullion_symbol_id: 690,
                    mullion_type_name: "60x140mm Rectangular Mullion".into(),
                    panel_symbol_id: 691,
                    panel_type_name: "System Panel - Glazed".into(),
                })
                .unwrap();
            assert_eq!(cw_y_ids.mullion_ids.len(), 3 + 2 * 2);
            assert_eq!(cw_y_ids.panel_ids.len(), 2);

            // 3. Multi-flight stair (2 runs + 1 landing)
            w.add_stair(StairSpec {
                id: 700,
                level_id: 100,
                runs: vec![
                    StairPartSpec { id: 701, min_m: [1.0, 1.0, 0.0], max_m: [4.0, 2.2, 1.8] },
                    StairPartSpec { id: 702, min_m: [1.0, 2.4, 1.8], max_m: [4.0, 3.6, 3.6] },
                ],
                landings: vec![StairPartSpec { id: 703, min_m: [4.0, 1.0, 1.65], max_m: [5.2, 3.6, 1.85] }],
                symbol_id: Some(790),
                type_name: Some("Monolithic Stair".into()),
            })
            .unwrap();

            // 4. Axis-aligned railings (X-axis and Y-axis reusing shared symbol 791)
            w.add_railing(RailingSpec {
                id: 750,
                level_id: 101,
                start_m: [1.0, 3.6, 3.6],
                end_m: [5.2, 3.6, 3.6],
                height_m: 1.05,
                thickness_m: 0.06,
                symbol_id: Some(791),
                type_name: Some("1050mm Glass Guardrail".into()),
            })
            .unwrap()
            .add_railing(RailingSpec {
                id: 751,
                level_id: 101,
                start_m: [5.2, 1.0, 3.6],
                end_m: [5.2, 3.6, 3.6],
                height_m: 1.05,
                thickness_m: 0.06,
                symbol_id: Some(791),
                type_name: Some("1050mm Glass Guardrail".into()),
            })
            .unwrap();

            // 5. All 8 MepFittingKind variants with multi-port connectors
            w.add_mep_fitting(MepFittingSpec {
                id: 800,
                kind: MepFittingKind::PipeFitting,
                level_id: 100,
                min_m: [2.0, 2.0, 2.8],
                max_m: [2.25, 2.25, 3.05],
                connectors_m: vec![[2.0, 2.125, 2.925], [2.125, 2.25, 2.925]],
                symbol_id: Some(890),
                type_name: Some("90 Deg Elbow - Copper".into()),
            })
            .unwrap()
            .add_mep_fitting(MepFittingSpec {
                id: 801,
                kind: MepFittingKind::DuctFitting,
                level_id: 100,
                min_m: [3.0, 2.0, 3.0],
                max_m: [3.6, 2.6, 3.4],
                connectors_m: vec![[3.0, 2.3, 3.2], [3.6, 2.3, 3.2], [3.3, 2.6, 3.2]],
                symbol_id: Some(891),
                type_name: Some("Rectangular Duct Tee".into()),
            })
            .unwrap()
            .add_mep_fitting(MepFittingSpec {
                id: 802,
                kind: MepFittingKind::MechanicalEquipment,
                level_id: 100,
                min_m: [6.0, 1.0, 0.0],
                max_m: [7.6, 2.2, 1.8],
                connectors_m: vec![[6.0, 1.6, 1.4], [7.6, 1.6, 1.4]],
                symbol_id: Some(892),
                type_name: Some("Rooftop AHU-01".into()),
            })
            .unwrap()
            .add_mep_fitting(MepFittingSpec {
                id: 803,
                kind: MepFittingKind::ElectricalEquipment,
                level_id: 100,
                min_m: [8.0, 0.2, 1.0],
                max_m: [8.6, 0.45, 2.1],
                connectors_m: vec![[8.3, 0.325, 2.1]],
                symbol_id: Some(893),
                type_name: Some("208V Distribution Panel".into()),
            })
            .unwrap()
            .add_mep_fitting(MepFittingSpec {
                id: 804,
                kind: MepFittingKind::PlumbingFixture,
                level_id: 100,
                min_m: [8.0, 4.0, 0.0],
                max_m: [8.6, 4.5, 0.85],
                connectors_m: vec![[8.3, 4.0, 0.5]],
                symbol_id: Some(894),
                type_name: Some("Lavatory Sink".into()),
            })
            .unwrap()
            .add_mep_fitting(MepFittingSpec {
                id: 805,
                kind: MepFittingKind::AirTerminal,
                level_id: 100,
                min_m: [4.0, 4.0, 2.7],
                max_m: [4.6, 4.6, 2.9],
                connectors_m: vec![[4.3, 4.3, 2.9]],
                symbol_id: Some(895),
                type_name: Some("600x600 Supply Diffuser".into()),
            })
            .unwrap()
            .add_mep_fitting(MepFittingSpec {
                id: 806,
                kind: MepFittingKind::Sprinkler,
                level_id: 100,
                min_m: [5.0, 4.0, 2.75],
                max_m: [5.15, 4.15, 2.9],
                connectors_m: vec![[5.075, 4.075, 2.9]],
                symbol_id: Some(896),
                type_name: Some("Pendent Fire Sprinkler".into()),
            })
            .unwrap()
            .add_mep_fitting(MepFittingSpec {
                id: 807,
                kind: MepFittingKind::CableTrayFitting,
                level_id: 100,
                min_m: [2.0, 5.0, 2.8],
                max_m: [2.4, 5.4, 2.95],
                connectors_m: vec![[2.0, 5.2, 2.875], [2.2, 5.4, 2.875]],
                symbol_id: Some(897),
                type_name: Some("90 Deg Cable Tray Bend".into()),
            })
            .unwrap();

            for mid in 800..=807 {
                w.assign_partition(mid, 23);
            }

            let bytes = w.to_bytes().unwrap();
            let imported = bimcraft_rvt::import(&bytes, "Phase6.rvt").unwrap();

            // Verify both extruded roofs (normal +X and reversed -X) imported with exact spans
            let mut roof_spans: Vec<f64> = imported
                .model
                .elements
                .values()
                .filter_map(|e| match e {
                    Element::Roof(r) => {
                        let ext = r.extrusion.as_ref().expect("extruded roof must decode extrusion");
                        assert_eq!(ext.profile.len(), 3, "year {year}: expected 3-point gable profile");
                        assert!(ext.to > ext.from, "year {year}: ext.to must exceed ext.from");
                        Some(ext.to - ext.from)
                    }
                    _ => None,
                })
                .collect();
            roof_spans.sort_by(|a, b| a.total_cmp(b));
            assert_eq!(roof_spans.len(), 2, "year {year}: expected 2 extruded roofs");
            assert!((roof_spans[0] - 4000.0).abs() < 50.0, "year {year}: reversed roof span={} mm", roof_spans[0]);
            assert!((roof_spans[1] - 6000.0).abs() < 50.0, "year {year}: primary roof span={} mm", roof_spans[1]);

            // Verify exact component counts across curtain walls, stairs, railings, and all 8 MEP kinds
            let mut curtain_count = 0usize;
            let mut stair_parts = 0usize;
            let mut railing_count = 0usize;
            let mut pipe_fitting_count = 0usize;
            let mut duct_fitting_count = 0usize;
            let mut equip_count = 0usize;
            let mut plumbing_count = 0usize;
            let mut terminal_sprinkler_tray_count = 0usize;
            for el in imported.model.elements.values() {
                if let Element::Component(c) = el {
                    let cat = imported.model.families.get(&c.family).map(|f| f.category);
                    let fam = c.family.as_str();
                    if fam.contains("Curtain") {
                        curtain_count += 1;
                    } else if fam.contains("Stair") {
                        stair_parts += 1;
                    } else if fam.contains("Railing") {
                        railing_count += 1;
                    } else if fam.contains("Duct") {
                        duct_fitting_count += 1;
                    } else if cat == Some(Category::PipeFitting) {
                        pipe_fitting_count += 1;
                    } else if cat == Some(Category::Equipment) || fam.contains("Mechanical Equipment") {
                        equip_count += 1;
                    } else if cat == Some(Category::Plumbing) {
                        plumbing_count += 1;
                    } else if fam.contains("Air Terminal") || fam.contains("Sprinkler") || fam.contains("Cable Tray") {
                        terminal_sprinkler_tray_count += 1;
                    }
                }
            }
            assert_eq!(curtain_count, 19 + 9, "year {year}: curtain_count={curtain_count}");
            assert_eq!(stair_parts, 3, "year {year}: stair_parts (2 runs + 1 landing)={stair_parts}");
            assert_eq!(railing_count, 2, "year {year}: railing_count={railing_count}");
            assert_eq!(pipe_fitting_count, 1, "year {year}: pipe_fitting_count={pipe_fitting_count}");
            assert_eq!(duct_fitting_count, 1, "year {year}: duct_fitting_count={duct_fitting_count}");
            assert_eq!(equip_count, 2, "year {year}: equip_count={equip_count}");
            assert_eq!(plumbing_count, 1, "year {year}: plumbing_count={plumbing_count}");
            assert_eq!(
                terminal_sprinkler_tray_count, 3,
                "year {year}: air_terminal+sprinkler+cable_tray_fitting={terminal_sprinkler_tray_count}"
            );

            // Verify Phase 5 -> Phase 6 Model bridge round-trips both extruded roofs across ALL releases
            let opts = ModelExportOptions { release_year: year, ..ModelExportOptions::default() };
            let (reexported, report) = export_model_to_rvt(&imported.model, &opts).unwrap();
            assert_eq!(report.roofs, 2, "year {year}: expected 2 roofs in Model export report");
            let reimported = bimcraft_rvt::import(&reexported, "Phase6Reexport.rvt").unwrap();
            let re_roofs: Vec<_> = reimported
                .model
                .elements
                .values()
                .filter_map(|e| match e {
                    Element::Roof(r) if r.extrusion.is_some() => Some(r),
                    _ => None,
                })
                .collect();
            assert_eq!(re_roofs.len(), 2, "year {year}: both extruded roofs must survive Model -> RVT -> Model");
        }
    }

    #[test]
    fn phase6_model_export_bridge_stairs_railings_and_binary_connectors() {
        use bimcraft_core::geom::P2;
        use bimcraft_core::model::{Element, Model, Railing, Stair, StairLine};
        use flate2::read::GzDecoder;
        use std::collections::BTreeMap;
        use std::io::{Cursor, Read};

        // 1. Direct bimcraft_core::Model with Element::Stair & Element::Railing -> export_model_to_rvt
        let mut model = Model::new("StairsRailings");
        let mut levels: Vec<(bimcraft_core::model::Guid, f64)> = model
            .elements
            .iter()
            .filter_map(|(&id, el)| match el {
                Element::Level(l) => Some((model.guid(id), l.elevation)),
                _ => None,
            })
            .collect();
        levels.sort_by(|a, b| a.1.total_cmp(&b.1));
        assert!(levels.len() >= 2, "Model::new must provide at least 2 levels");
        let l1_id = levels[0].0;
        let l2_id = levels[1].0;

        // Short 1.5m stair (no top_level) verifying no artificial 2.7m clamp
        let short_stair = Stair {
            type_name: "Short Mezzanine Stair".into(),
            level: l1_id,
            top_level: None,
            height: 1500.0,
            base_offset: 0.0,
            top_offset: 0.0,
            lock_going: true,
            unsketched: None,
            start: P2(1000.0, 1000.0),
            angle: 0.0,
            width: 1200.0,
            riser: 175.0,
            tread: 280.0,
            landings: vec![],
            line: StairLine::Centre,
            offset: 0.0,
            spiral: None,
            path: vec![],
            sketch: vec![],
            multistorey: false,
            edges: vec![],
            params: BTreeMap::new(),
        };
        // Full-story stair with downward base_offset (200mm below L1) and top_offset (300mm below L2)
        let full_stair = Stair {
            type_name: "Main Stair".into(),
            level: l1_id,
            top_level: Some(l2_id),
            height: 0.0,
            base_offset: 200.0,
            top_offset: 300.0,
            start: P2(6000.0, 1000.0),
            angle: 90.0,
            ..short_stair.clone()
        };
        let rail_x = Railing {
            type_name: "Guardrail 1050".into(),
            level: l2_id,
            path: vec![P2(0.0, 0.0), P2(4000.0, 0.0)],
            base_offset: 100.0,
            host: None,
            side: None,
            hosts: vec![],
            flip: false,
            params: BTreeMap::new(),
            parts: vec![],
        };
        let rail_y = Railing { path: vec![P2(4000.0, 0.0), P2(4000.0, 3000.0)], base_offset: 0.0, ..rail_x.clone() };
        model.insert(Element::Stair(short_stair));
        model.insert(Element::Stair(full_stair));
        model.insert(Element::Railing(rail_x));
        model.insert(Element::Railing(rail_y));

        let (bytes, report) = export_model_to_rvt(&model, &ModelExportOptions::default()).unwrap();
        assert_eq!(report.stairs, 2);
        assert_eq!(report.railings, 2);
        assert!(report.skipped.is_empty(), "unexpected skipped: {:?}", report.skipped);

        let imported = bimcraft_rvt::import(&bytes, "StairsRailings.rvt").unwrap();
        let stair_count =
            imported.model.elements.values().filter(|e| matches!(e, Element::Component(c) if c.family.contains("Stair"))).count();
        let railing_count =
            imported.model.elements.values().filter(|e| matches!(e, Element::Component(c) if c.family.contains("Railing"))).count();
        assert_eq!(stair_count, 2, "2 single-run stairs = 2 stair run components");
        assert_eq!(railing_count, 2, "2 axis-aligned railing segments");

        // 2. Binary /Partitions/23 verification of multi-port MEP Connector records across 32-bit & 64-bit
        for year in [2023u32, 2026u32] {
            let mut w = RvtWriter::new_project(year, "C:\\Projects\\Connectors.rvt");
            w.add_level(LevelSpec::from_meters(100, "L1", 0.0).unwrap());
            w.add_mep_fitting(MepFittingSpec {
                id: 800,
                kind: MepFittingKind::PipeFitting,
                level_id: 100,
                min_m: [2.0, 2.0, 2.8],
                max_m: [2.25, 2.25, 3.05],
                connectors_m: vec![[2.0, 2.125, 2.925], [2.125, 2.25, 2.925]],
                symbol_id: None,
                type_name: None,
            })
            .unwrap()
            .add_mep_fitting(MepFittingSpec {
                id: 801,
                kind: MepFittingKind::DuctFitting,
                level_id: 100,
                min_m: [3.0, 2.0, 3.0],
                max_m: [3.6, 2.6, 3.4],
                connectors_m: vec![[3.0, 2.3, 3.2], [3.6, 2.3, 3.2], [3.3, 2.6, 3.2]],
                symbol_id: None,
                type_name: None,
            })
            .unwrap();
            w.assign_partition(800, 23).assign_partition(801, 23);

            let rvt = w.to_bytes().unwrap();
            let mut cfb_doc = cfb::CompoundFile::open(Cursor::new(&rvt)).unwrap();
            let mut raw_stream = Vec::new();
            cfb_doc.open_stream("/Partitions/23").unwrap().read_to_end(&mut raw_stream).unwrap();
            // Strip Revit page trailers and inflate all gzip chunks after the 44-byte partition header
            let mut unpaged = Vec::new();
            for page in raw_stream.chunks(PAGE_STORED) {
                unpaged.extend_from_slice(&page[..page.len().min(PAGE_PAYLOAD)]);
            }
            let mut decompressed = Vec::new();
            let mut cursor = 44usize;
            while cursor + 3 <= unpaged.len() {
                if unpaged[cursor..cursor + 3] == [0x1f, 0x8b, 0x08] {
                    let mut gz = GzDecoder::new(&unpaged[cursor..]);
                    let mut chunk_out = Vec::new();
                    if gz.read_to_end(&mut chunk_out).is_ok() {
                        decompressed.extend_from_slice(&chunk_out);
                        let rem = gz.into_inner().len();
                        cursor += (unpaged.len() - cursor).saturating_sub(rem).max(1);
                        continue;
                    }
                }
                cursor += 1;
            }

            // Decode binary 48-byte Connector records ([1u32, x_ft, y_ft, z_ft, 0.0f64, 3u32, idx, 0xFFFFFFFF])
            let mut decoded_ports: Vec<(u32, [f64; 3])> = Vec::new();
            let mut pos = 0usize;
            while pos + 48 <= decompressed.len() {
                if decompressed[pos..pos + 4] == 1u32.to_le_bytes()
                    && decompressed[pos + 28..pos + 36] == 0.0f64.to_le_bytes()
                    && decompressed[pos + 36..pos + 40] == 3u32.to_le_bytes()
                    && decompressed[pos + 44..pos + 48] == [0xff; 4]
                {
                    let x = f64::from_le_bytes(decompressed[pos + 4..pos + 12].try_into().unwrap()) * METERS_PER_FOOT;
                    let y = f64::from_le_bytes(decompressed[pos + 12..pos + 20].try_into().unwrap()) * METERS_PER_FOOT;
                    let z = f64::from_le_bytes(decompressed[pos + 20..pos + 28].try_into().unwrap()) * METERS_PER_FOOT;
                    let idx = u32::from_le_bytes(decompressed[pos + 40..pos + 44].try_into().unwrap());
                    decoded_ports.push((idx, [x, y, z]));
                    pos += 48;
                } else {
                    pos += 1;
                }
            }
            assert_eq!(decoded_ports.len(), 5, "year {year}: expected 2 + 3 = 5 binary Connector records in /Partitions/23");
            let expected_ports =
                [(0u32, [2.0, 2.125, 2.925]), (1, [2.125, 2.25, 2.925]), (0, [3.0, 2.3, 3.2]), (1, [3.6, 2.3, 3.2]), (2, [3.3, 2.6, 3.2])];
            for (got, exp) in decoded_ports.iter().zip(expected_ports.iter()) {
                assert_eq!(got.0, exp.0, "year {year}: connector port index mismatch");
                for axis in 0..3 {
                    assert!((got.1[axis] - exp.1[axis]).abs() < 1e-6, "year {year}: connector coord mismatch");
                }
            }
        }
    }

    #[test]
    fn phase6_negative_validation_rejects_malformed_specs() {
        // 1. ExtrudedRoofSpec validation (diagonal, non-monotonic, near-collinear, NaN, thickness, level==type)
        let base_roof = ExtrudedRoofSpec {
            id: 500,
            level_id: 100,
            type_id: 200,
            line_start_m: [0.0, 0.0],
            line_end_m: [10.0, 0.0],
            extrude_from_m: 0.0,
            extrude_to_m: 6.0,
            profile_top_m: vec![[0.0, 4.0], [5.0, 5.5], [10.0, 4.0]],
            thickness_m: 0.25,
            sketch_line_start_id: 510,
        };
        assert!(matches!(
            ExtrudedRoofSpec { line_end_m: [5.0, 5.0], ..base_roof.clone() }.validate_and_build(),
            Err(WriteError::InvalidField(_, _))
        ));
        assert!(matches!(
            ExtrudedRoofSpec { profile_top_m: vec![[0.0, 4.0], [6.0, 5.0], [4.0, 4.0]], ..base_roof.clone() }.validate_and_build(),
            Err(WriteError::InvalidField(_, _))
        ));
        assert!(matches!(
            ExtrudedRoofSpec { profile_top_m: vec![[0.0, 4.0], [1e-12, 4.5], [10.0, 4.0]], ..base_roof.clone() }.validate_and_build(),
            Err(WriteError::InvalidField(_, _))
        ));
        assert!(matches!(
            ExtrudedRoofSpec { profile_top_m: vec![[0.0, 4.0], [f64::NAN, 5.0], [10.0, 4.0]], ..base_roof.clone() }.validate_and_build(),
            Err(WriteError::InvalidField(_, _))
        ));
        assert!(matches!(
            ExtrudedRoofSpec { thickness_m: 0.0, ..base_roof.clone() }.validate_and_build(),
            Err(WriteError::InvalidField("extruded_roof.thickness_m", _))
        ));
        assert!(matches!(
            ExtrudedRoofSpec { type_id: 100, ..base_roof.clone() }.validate_and_build(),
            Err(WriteError::DuplicateElementId(100))
        ));

        // 2. CurtainWallSpec validation (diagonal, bay_count, duplicate symbol, MAX_REVIT_FEET bounds)
        let base_cw = CurtainWallSpec {
            id_start: 600,
            level_id: 100,
            level_elevation_m: 0.0,
            start_m: [0.0, 0.0],
            end_m: [9.0, 0.0],
            height_m: 3.6,
            base_offset_m: 0.0,
            bay_count: 3,
            transom_count: 1,
            mullion_width_m: 0.06,
            mullion_depth_m: 0.14,
            panel_thickness_m: 0.03,
            mullion_symbol_id: 690,
            mullion_type_name: "Mullion".into(),
            panel_symbol_id: 691,
            panel_type_name: "Panel".into(),
        };
        assert!(matches!(
            CurtainWallSpec { end_m: [5.0, 5.0], ..base_cw.clone() }.validate(),
            Err(WriteError::InvalidField("curtain_wall.line", _))
        ));
        assert!(matches!(
            CurtainWallSpec { bay_count: 40, ..base_cw.clone() }.validate(),
            Err(WriteError::InvalidField("curtain_wall.bay_count", _))
        ));
        assert!(matches!(CurtainWallSpec { panel_symbol_id: 690, ..base_cw.clone() }.validate(), Err(WriteError::DuplicateElementId(690))));
        assert!(matches!(
            CurtainWallSpec { start_m: [0.0, 0.0], end_m: [1.0e7, 0.0], ..base_cw.clone() }.validate(),
            Err(WriteError::InvalidField(_, _))
        ));

        // 3. StairSpec & RailingSpec validation (including unpaired type_name without symbol_id)
        assert!(matches!(
            StairSpec { id: 700, level_id: 100, runs: vec![], landings: vec![], symbol_id: None, type_name: None }.validate_and_boxes(),
            Err(WriteError::InvalidField("stair.runs", _))
        ));
        assert!(matches!(
            StairSpec {
                id: 700,
                level_id: 100,
                runs: vec![StairPartSpec { id: 701, min_m: [0.0, 0.0, 0.0], max_m: [3.0, 1.2, 1.8] }],
                landings: vec![],
                symbol_id: None,
                type_name: Some("Orphan Type".into()),
            }
            .validate_and_boxes(),
            Err(WriteError::InvalidField("stair.type_name", _))
        ));
        assert!(matches!(
            RailingSpec {
                id: 750,
                level_id: 100,
                start_m: [0.0, 0.0, 0.0],
                end_m: [2.0, 2.0, 0.0],
                height_m: 1.0,
                thickness_m: 0.05,
                symbol_id: None,
                type_name: None,
            }
            .validate_and_box(),
            Err(WriteError::InvalidField(_, _))
        ));
        assert!(matches!(
            RailingSpec {
                id: 750,
                level_id: 100,
                start_m: [0.0, 0.0, 0.0],
                end_m: [2.0, 0.0, 0.0],
                height_m: 1.0,
                thickness_m: 0.05,
                symbol_id: None,
                type_name: Some("Orphan Railing".into()),
            }
            .validate_and_box(),
            Err(WriteError::InvalidField("railing.type_name", _))
        ));

        // 4. MepFittingSpec validation (too many connectors, NaN connector, unpaired type_name)
        let base_fit = MepFittingSpec {
            id: 800,
            kind: MepFittingKind::PipeFitting,
            level_id: 100,
            min_m: [0.0, 0.0, 2.0],
            max_m: [0.2, 0.2, 2.2],
            connectors_m: vec![[0.0, 0.1, 2.1]],
            symbol_id: None,
            type_name: None,
        };
        assert!(matches!(
            MepFittingSpec { connectors_m: vec![[0.0, 0.0, 2.0]; 17], ..base_fit.clone() }.validate_and_box(),
            Err(WriteError::InvalidField("mep_fitting.connectors_m", _))
        ));
        assert!(matches!(
            MepFittingSpec { connectors_m: vec![[f64::NAN, 0.0, 2.0]], ..base_fit.clone() }.validate_and_box(),
            Err(WriteError::InvalidField("mep_fitting.connectors_m", _))
        ));
        assert!(matches!(
            MepFittingSpec { type_name: Some("Orphan Fitting".into()), ..base_fit.clone() }.validate_and_box(),
            Err(WriteError::InvalidField("mep_fitting.type_name", _))
        ));

        // 5. Dangling level/type refs caught by RvtWriter::validate()
        let mut w_dangling = RvtWriter::new_project(2026, "C:\\Projects\\Dangling.rvt");
        w_dangling.add_level(LevelSpec::from_meters(999, "Other", 0.0).unwrap());
        w_dangling.add_extruded_roof(base_roof.clone()).unwrap();
        assert!(matches!(w_dangling.validate(), Err(WriteError::InvalidField("sketch_line.level_id", _))));

        let mut w_dangling_type = RvtWriter::new_project(2026, "C:\\Projects\\DanglingType.rvt");
        w_dangling_type.add_level(LevelSpec::from_meters(100, "L1", 0.0).unwrap());
        w_dangling_type.add_extruded_roof(base_roof).unwrap();
        assert!(matches!(w_dangling_type.validate(), Err(WriteError::InvalidField("element.type_id", _))));

        let mut w_dangling_fit = RvtWriter::new_project(2026, "C:\\Projects\\DanglingFit.rvt");
        w_dangling_fit.add_level(LevelSpec::from_meters(999, "Other", 0.0).unwrap());
        w_dangling_fit.add_mep_fitting(base_fit.clone()).unwrap();
        assert!(matches!(w_dangling_fit.validate(), Err(WriteError::InvalidField("element.level_id", _))));

        // 6. Atomicity & symbol collision guard on add_curtain_wall
        let mut w_atom = RvtWriter::new_project(2026, "C:\\Projects\\AtomicCw.rvt");
        w_atom.add_level(LevelSpec::from_meters(100, "L1", 0.0).unwrap());
        // Pre-occupy panel_symbol_id 691 with a placed element of another category
        w_atom.add_element(ElementSpec {
            id: 691,
            category: CategoryId::Wall,
            placed: true,
            bbox: FeetBox::from_meters([0.0, 0.0, 0.0], [1.0, 0.2, 3.0]).unwrap(),
            refs: vec![100],
        });
        let before_els = w_atom.elements.len();
        let before_syms = w_atom.symbol_names.len();
        assert!(matches!(w_atom.add_curtain_wall(base_cw), Err(WriteError::InvalidField("curtain_wall.symbol_id", _))));
        assert_eq!(w_atom.elements.len(), before_els, "failed add_curtain_wall must not mutate elements");
        assert_eq!(w_atom.symbol_names.len(), before_syms, "failed add_curtain_wall must not mutate symbol_names");

        // 7. Cross-collection ID collision between PipeSpec and MepFittingSpec caught by RvtWriter::validate()
        let mut w = RvtWriter::new_project(2026, "C:\\Projects\\MepCollision.rvt");
        w.add_level(LevelSpec::from_meters(100, "L1", 0.0).unwrap());
        w.add_pipe(PipeSpec { id: 800, level_id: 100, start_m: [0.0, 0.0, 2.5], end_m: [3.0, 0.0, 2.5], diameter_m: 0.1 }).unwrap();
        w.add_mep_fitting(base_fit).unwrap();
        assert!(matches!(w.validate(), Err(WriteError::DuplicateElementId(800))));
    }

    #[test]
    fn phase7_grids_phases_views_sheets_and_mep_systems_roundtrip_across_releases() {
        use bimcraft_core::model::Element;
        use std::io::Read;
        for &year in &[2024u32, 2023u32] {
            let mut w = RvtWriter::new_project(year, format!("C:\\Projects\\Phase7_{year}.rvt"));
            w.add_level(LevelSpec::from_meters(100, "Level 1", 0.0).unwrap());
            w.add_level(LevelSpec::from_meters(101, "Level 2", 4.0).unwrap());

            // 1. Datum Grids (straight + arc)
            w.add_grid(GridSpec {
                id: 1100,
                label: "A".into(),
                curve: GridCurve::Straight { start_m: [0.0, -1.0], end_m: [0.0, 11.0] },
                bottom_m: -1.0,
                top_m: 8.0,
                start_bubble: true,
                end_bubble: true,
                partition_id: None,
            })
            .unwrap();
            w.add_grid(GridSpec {
                id: 1101,
                label: "R1".into(),
                curve: GridCurve::Arc {
                    center_m: [0.0, 0.0],
                    radius_m: 6.0,
                    start_angle_rad: 0.0,
                    end_angle_rad: std::f64::consts::FRAC_PI_2,
                },
                bottom_m: -1.0,
                top_m: 8.0,
                start_bubble: false,
                end_bubble: true,
                partition_id: Some(21),
            })
            .unwrap();

            // 2. Construction Phases + phased architectural walls
            w.add_phase(PhaseSpec { id: 1200, name: "Existing".into(), description: "Existing shell".into() }).unwrap();
            w.add_phase(PhaseSpec { id: 1201, name: "New Construction".into(), description: "Main build".into() }).unwrap();
            w.add_phase(PhaseSpec { id: 1202, name: "Future".into(), description: "".into() }).unwrap();

            w.add_element(ElementSpec {
                id: 1300,
                category: CategoryId::Wall,
                placed: true,
                bbox: FeetBox::from_meters([0.0, -0.125, 0.0], [6.0, 0.125, 3.5]).unwrap(),
                refs: vec![100],
            })
            .add_wall_geometry(
                1300,
                WallCurve::Line { start_m: [0.0, 0.0, 0.0], end_m: [6.0, 0.0, 0.0] },
                WallOrientationSpec { location_line: 0, flip: false },
            );
            w.add_element(ElementSpec {
                id: 1301,
                category: CategoryId::Wall,
                placed: true,
                bbox: FeetBox::from_meters([0.0, 3.875, 0.0], [6.0, 4.125, 3.5]).unwrap(),
                refs: vec![100],
            })
            .add_wall_geometry(
                1301,
                WallCurve::Line { start_m: [0.0, 4.0, 0.0], end_m: [6.0, 4.0, 0.0] },
                WallOrientationSpec { location_line: 0, flip: false },
            );
            w.assign_element_phase(1300, 1200, Some(1201)).unwrap();
            w.assign_element_phase(1301, 1201, None).unwrap();

            // 3. Views, Sheets & Viewports
            w.add_view(ViewSpec {
                id: 1400,
                name: "Level 1 - Floor Plan".into(),
                kind: ViewKind::FloorPlan,
                discipline: ViewDiscipline::Architectural,
                scale: 100,
                level_id: Some(100),
                phase_id: Some(1201),
                crop_box_m: Some(([-2.0, -2.0, -0.5], [12.0, 12.0, 4.5])),
            })
            .unwrap();
            w.add_view(ViewSpec {
                id: 1401,
                name: "Section 1".into(),
                kind: ViewKind::Section,
                discipline: ViewDiscipline::Coordination,
                scale: 50,
                level_id: None,
                phase_id: Some(1201),
                crop_box_m: None,
            })
            .unwrap();
            w.add_sheet(SheetSpec {
                id: 1450,
                sheet_number: "A101".into(),
                sheet_name: "Ground Floor & Section".into(),
                title_block_name: "A1 Metric".into(),
                width_mm: 841.0,
                height_mm: 594.0,
                viewports: vec![
                    ViewportPlacementSpec {
                        id: 1460,
                        view_id: 1400,
                        detail_number: "1".into(),
                        title_on_sheet: "Level 1 Plan".into(),
                        center_mm: [280.0, 300.0],
                    },
                    ViewportPlacementSpec {
                        id: 1461,
                        view_id: 1401,
                        detail_number: "2".into(),
                        title_on_sheet: "Building Section".into(),
                        center_mm: [620.0, 300.0],
                    },
                ],
            })
            .unwrap();

            // 4. Typed MEP System Graphs (HVAC, Piping, Electrical)
            w.add_duct(DuctSpec {
                id: 1500,
                level_id: 100,
                cable_tray: false,
                start_m: [1.0, 2.0, 3.0],
                end_m: [5.0, 2.0, 3.0],
                width_m: 0.4,
                height_m: 0.25,
                round: false,
            })
            .unwrap();
            w.add_mep_fitting(MepFittingSpec {
                id: 1501,
                kind: MepFittingKind::MechanicalEquipment,
                level_id: 100,
                min_m: [0.0, 1.5, 2.5],
                max_m: [1.0, 2.5, 3.5],
                connectors_m: vec![[1.0, 2.0, 3.0]],
                symbol_id: Some(1590),
                type_name: Some("AHU-1".into()),
            })
            .unwrap();
            w.add_mep_fitting(MepFittingSpec {
                id: 1502,
                kind: MepFittingKind::AirTerminal,
                level_id: 100,
                min_m: [5.0, 1.75, 2.75],
                max_m: [5.5, 2.25, 3.25],
                connectors_m: vec![[5.0, 2.0, 3.0]],
                symbol_id: Some(1591),
                type_name: Some("Supply Diffuser".into()),
            })
            .unwrap();
            w.add_pipe(PipeSpec { id: 1510, level_id: 100, start_m: [1.0, 3.0, 2.6], end_m: [5.0, 3.0, 2.6], diameter_m: 0.08 }).unwrap();
            w.add_mep_fitting(MepFittingSpec {
                id: 1511,
                kind: MepFittingKind::PipeFitting,
                level_id: 100,
                min_m: [5.0, 2.9, 2.5],
                max_m: [5.2, 3.1, 2.7],
                connectors_m: vec![[5.0, 3.0, 2.6], [5.1, 3.1, 2.6]],
                symbol_id: None,
                type_name: None,
            })
            .unwrap();
            w.add_duct(DuctSpec {
                id: 1520,
                level_id: 100,
                cable_tray: true,
                round: false,
                start_m: [1.0, 1.0, 3.2],
                end_m: [5.0, 1.0, 3.2],
                width_m: 0.3,
                height_m: 0.1,
            })
            .unwrap();
            w.add_mep_fitting(MepFittingSpec {
                id: 1521,
                kind: MepFittingKind::ElectricalEquipment,
                level_id: 100,
                min_m: [0.2, 0.7, 1.0],
                max_m: [1.0, 1.3, 3.2],
                connectors_m: vec![[1.0, 1.0, 3.2]],
                symbol_id: None,
                type_name: None,
            })
            .unwrap();

            w.add_mep_system_type(MepSystemTypeSpec {
                id: 1600,
                name: "Supply Air".into(),
                abbreviation: "SA".into(),
                classification: MepSystemClassification::SupplyAir,
                color_rgb: Some([0, 128, 255]),
                material_id: None,
                fluid_temp_k: Some(287.15),
            })
            .unwrap();
            w.add_mep_system_type(MepSystemTypeSpec {
                id: 1601,
                name: "Domestic Hot Water".into(),
                abbreviation: "DHW".into(),
                classification: MepSystemClassification::DomesticHotWater,
                color_rgb: Some([220, 40, 40]),
                material_id: None,
                fluid_temp_k: Some(333.15),
            })
            .unwrap();
            w.add_mep_system_type(MepSystemTypeSpec {
                id: 1602,
                name: "Power 480V".into(),
                abbreviation: "PWR".into(),
                classification: MepSystemClassification::Power,
                color_rgb: None,
                material_id: None,
                fluid_temp_k: None,
            })
            .unwrap();

            let hvac_sys = MepSystemSpec {
                id: 1700,
                name: "SA-1".into(),
                type_id: 1600,
                member_ids: vec![1501, 1500, 1502],
                design_flow_l_s: Some(450.0),
                design_load_va: None,
                voltage_v: None,
            };
            w.add_mep_system(hvac_sys.clone()).unwrap();
            w.add_mep_system(MepSystemSpec {
                id: 1701,
                name: "DHW-1".into(),
                type_id: 1601,
                member_ids: vec![1510, 1511],
                design_flow_l_s: Some(12.5),
                design_load_va: None,
                voltage_v: None,
            })
            .unwrap();
            w.add_mep_system(MepSystemSpec {
                id: 1702,
                name: "LP-1".into(),
                type_id: 1602,
                member_ids: vec![1521, 1520],
                design_flow_l_s: None,
                design_load_va: Some(15_000.0),
                voltage_v: Some(480.0),
            })
            .unwrap();

            let hvac_edges = vec![
                MepSystemEdgeSpec {
                    system_id: 1700,
                    from_element_id: 1501,
                    from_port: 0,
                    to_element_id: 1500,
                    to_port: 0,
                    flow_l_s: Some(450.0),
                },
                MepSystemEdgeSpec {
                    system_id: 1700,
                    from_element_id: 1500,
                    from_port: 1,
                    to_element_id: 1502,
                    to_port: 0,
                    flow_l_s: Some(450.0),
                },
            ];
            for e in &hvac_edges {
                w.add_mep_system_edge(e.clone()).unwrap();
            }
            w.add_mep_system_edge(MepSystemEdgeSpec {
                system_id: 1701,
                from_element_id: 1510,
                from_port: 1,
                to_element_id: 1511,
                to_port: 0,
                flow_l_s: Some(12.5),
            })
            .unwrap();
            w.add_mep_system_edge(MepSystemEdgeSpec {
                system_id: 1702,
                from_element_id: 1521,
                from_port: 0,
                to_element_id: 1520,
                to_port: 0,
                flow_l_s: None,
            })
            .unwrap();

            // Topology analysis check
            let topo = analyze_mep_system_topology(&hvac_sys, &hvac_edges);
            assert_eq!(topo.member_count, 3);
            assert_eq!(topo.edge_count, 2);
            assert_eq!(topo.connected_components, 1);
            assert!(topo.orphan_member_ids.is_empty());
            assert!(!topo.has_cycle);
            assert!((topo.total_edge_flow_l_s - 900.0).abs() < 1e-9);

            let bytes = w.to_bytes().expect("Phase 7 build must succeed");
            let mut rvt =
                bimcraft_rvt::Revit::from_bytes(bytes.clone(), bimcraft_rvt::Limits::default()).expect("open generated Phase 7 rvt");
            let inv = rvt.inventory().expect("inventory");
            let grid_count = inv.elements.iter().filter(|e| e.category == CategoryId::Grid.as_i64()).count();
            assert_eq!(grid_count, 2, "year {year}: expected 2 OST_Grids elements in inventory");

            // Lossless /Global/DatumViewCatalog & /Global/MepSystemGraph round-trip
            let mut cfb_doc = cfb::CompoundFile::open(Cursor::new(&bytes)).expect("open CFB");
            let mut rcvd_stream = Vec::new();
            cfb_doc.open_stream("/Global/DatumViewCatalog").expect("open DatumViewCatalog").read_to_end(&mut rcvd_stream).unwrap();
            let catalog = decode_datum_view_catalog(&rcvd_stream).expect("decode DatumViewCatalog");
            assert_eq!(catalog.grids.len(), 2);
            assert_eq!(catalog.grids[0].label, "A");
            assert_eq!(catalog.grids[1].label, "R1");
            assert_eq!(catalog.phases.len(), 3);
            assert_eq!(catalog.element_phases.len(), 2);
            assert_eq!(catalog.views.len(), 2);
            assert_eq!(catalog.sheets.len(), 1);
            assert_eq!(catalog.sheets[0].viewports.len(), 2);

            let mut rcmg_stream = Vec::new();
            cfb_doc.open_stream("/Global/MepSystemGraph").expect("open MepSystemGraph").read_to_end(&mut rcmg_stream).unwrap();
            let graph = decode_mep_system_graph(&rcmg_stream).expect("decode MepSystemGraph");
            assert_eq!(graph.system_types.len(), 3);
            assert_eq!(graph.systems.len(), 3);
            assert_eq!(graph.edges.len(), 4);

            // Full bimcraft_rvt::import verification (native phases + MEP systems are 2024+ 64-bit in bimcraft-rvt)
            let imported = bimcraft_rvt::import(&bytes, &format!("Phase7_{year}.rvt")).expect("bimcraft_rvt::import");
            let ducts: Vec<_> =
                imported.model.elements.values().filter_map(|e| if let Element::Duct(d) = e { Some(d) } else { None }).collect();
            let pipes: Vec<_> =
                imported.model.elements.values().filter_map(|e| if let Element::Pipe(p) = e { Some(p) } else { None }).collect();
            assert_eq!(ducts.len(), 1, "year {year}: expected 1 duct");
            assert_eq!(pipes.len(), 1, "year {year}: expected 1 pipe");

            if year >= 2024 {
                assert_eq!(
                    imported.model.phases,
                    vec!["Existing".to_string(), "New Construction".to_string(), "Future".to_string()],
                    "year {year}: native phases must round-trip into model.phases"
                );

                // Check walls carry Phase Created / Phase Demolished
                let mut found_demolished = false;
                let mut found_new = false;
                for el in imported.model.elements.values() {
                    if let Element::Wall(wall) = el {
                        let created = wall.params.get("Phase Created").and_then(|v| v.as_str());
                        let demolished = wall.params.get("Phase Demolished").and_then(|v| v.as_str());
                        // First phase ("Existing") is default so bimcraft-rvt omits Phase Created on walls
                        if created.is_none() && demolished == Some("New Construction") {
                            found_demolished = true;
                        }
                        if created == Some("New Construction") && demolished.is_none() {
                            found_new = true;
                        }
                    }
                }
                assert!(found_demolished, "year {year}: expected Existing->New Construction phased wall");
                assert!(found_new, "year {year}: expected New Construction phased wall");

                // Check native MEP systems and override colors round-tripped on ducts and pipes
                assert_eq!(ducts[0].system, "SA-1", "year {year}: duct system");
                assert_eq!(pipes[0].system, "DHW-1", "year {year}: pipe system");
                assert!(
                    imported.model.materials.contains_key("Supply Air") || imported.model.materials.contains_key("Domestic Hot Water"),
                    "year {year}: expected MEP system override color/material entry in imported.model.materials"
                );
            }
        }

        // Verify MEP topology analyzer handles 2-cycles (parallel multi-edges), 3-cycles,
        // disconnected components, and orphan members.
        let sys_two_cycle = MepSystemSpec {
            id: 2001,
            name: "TwoCycle".into(),
            type_id: 1600,
            member_ids: vec![10, 11],
            design_flow_l_s: None,
            design_load_va: None,
            voltage_v: None,
        };
        let two_cycle_edges = vec![
            MepSystemEdgeSpec { system_id: 2001, from_element_id: 10, from_port: 0, to_element_id: 11, to_port: 0, flow_l_s: Some(1.5) },
            MepSystemEdgeSpec { system_id: 2001, from_element_id: 10, from_port: 1, to_element_id: 11, to_port: 1, flow_l_s: Some(1.5) },
        ];
        let rep_2 = analyze_mep_system_topology(&sys_two_cycle, &two_cycle_edges);
        assert!(rep_2.has_cycle, "parallel multi-edges between two nodes must be detected as a 2-cycle");
        assert_eq!(rep_2.connected_components, 1);
        assert!(rep_2.orphan_member_ids.is_empty());

        let sys_three_cycle_plus_orphan = MepSystemSpec {
            id: 2002,
            name: "ThreeCycleOrphan".into(),
            type_id: 1600,
            member_ids: vec![20, 21, 22, 23],
            design_flow_l_s: None,
            design_load_va: None,
            voltage_v: None,
        };
        let three_cycle_edges = vec![
            MepSystemEdgeSpec { system_id: 2002, from_element_id: 20, from_port: 0, to_element_id: 21, to_port: 0, flow_l_s: Some(2.0) },
            MepSystemEdgeSpec { system_id: 2002, from_element_id: 21, from_port: 1, to_element_id: 22, to_port: 0, flow_l_s: Some(2.0) },
            MepSystemEdgeSpec { system_id: 2002, from_element_id: 22, from_port: 1, to_element_id: 20, to_port: 1, flow_l_s: Some(2.0) },
        ];
        let rep_3 = analyze_mep_system_topology(&sys_three_cycle_plus_orphan, &three_cycle_edges);
        assert!(rep_3.has_cycle, "3-node ring must be detected as a cycle");
        assert_eq!(rep_3.connected_components, 2);
        assert_eq!(rep_3.orphan_member_ids, vec![23]);
        assert!((rep_3.total_edge_flow_l_s - 6.0).abs() < 1e-9);
    }

    #[test]
    fn phase7_negative_validation_rejects_malformed_specs() {
        // 1. GridSpec validation
        assert!(matches!(
            GridSpec {
                id: 1100,
                label: "A".into(),
                curve: GridCurve::Straight { start_m: [0.0, 0.0], end_m: [0.0, 0.0] },
                bottom_m: 0.0,
                top_m: 5.0,
                start_bubble: true,
                end_bubble: true,
                partition_id: None,
            }
            .validate_and_box(),
            Err(WriteError::InvalidField("grid.curve", _))
        ));
        assert!(matches!(
            GridSpec {
                id: 1100,
                label: "A".into(),
                curve: GridCurve::Arc { center_m: [0.0, 0.0], radius_m: 5.0, start_angle_rad: 0.0, end_angle_rad: 0.0 },
                bottom_m: 0.0,
                top_m: 5.0,
                start_bubble: true,
                end_bubble: true,
                partition_id: None,
            }
            .validate_and_box(),
            Err(WriteError::InvalidField("grid.curve.angle", _))
        ));
        assert!(matches!(
            GridSpec {
                id: 1100,
                label: "A".into(),
                curve: GridCurve::Straight { start_m: [0.0, 0.0], end_m: [5.0, 0.0] },
                bottom_m: 0.0,
                top_m: 5.0,
                start_bubble: true,
                end_bubble: true,
                partition_id: Some(20),
            }
            .validate_and_box(),
            Err(WriteError::InvalidField("grid.partition_id", _))
        ));

        // 2. Phase ordering & demolition validation
        let mut w_phase = RvtWriter::new_project(2026, "C:\\Projects\\BadPhase.rvt");
        w_phase.add_level(LevelSpec::from_meters(100, "L1", 0.0).unwrap());
        w_phase.add_phase(PhaseSpec { id: 1200, name: "Existing".into(), description: "".into() }).unwrap();
        w_phase.add_phase(PhaseSpec { id: 1201, name: "New".into(), description: "".into() }).unwrap();
        w_phase
            .add_element(ElementSpec {
                id: 1300,
                category: CategoryId::Wall,
                placed: true,
                bbox: FeetBox::from_meters([0.0, -0.1, 0.0], [4.0, 0.1, 3.0]).unwrap(),
                refs: vec![100],
            })
            .add_wall_geometry(
                1300,
                WallCurve::Line { start_m: [0.0, 0.0, 0.0], end_m: [4.0, 0.0, 0.0] },
                WallOrientationSpec { location_line: 0, flip: false },
            );
        // Demolished before created must fail on validate()
        w_phase.assign_element_phase(1300, 1201, Some(1200)).unwrap();
        assert!(matches!(w_phase.validate(), Err(WriteError::InvalidField("element_phase.demolished_phase_id", _))));

        // 3. View / Sheet / Viewport validation
        assert!(matches!(
            ViewSpec {
                id: 1400,
                name: "Missing Level Plan".into(),
                kind: ViewKind::FloorPlan,
                discipline: ViewDiscipline::Architectural,
                scale: 100,
                level_id: None,
                phase_id: None,
                crop_box_m: None,
            }
            .validate(),
            Err(WriteError::InvalidField("view.level_id", _))
        ));
        assert!(matches!(
            SheetSpec {
                id: 1450,
                sheet_number: "A101".into(),
                sheet_name: "Out of bounds".into(),
                title_block_name: "A1".into(),
                width_mm: 841.0,
                height_mm: 594.0,
                viewports: vec![ViewportPlacementSpec {
                    id: 1460,
                    view_id: 1400,
                    detail_number: "1".into(),
                    title_on_sheet: "OOB".into(),
                    center_mm: [900.0, 300.0],
                }],
            }
            .validate(),
            Err(WriteError::InvalidField("viewport.center_mm", _))
        ));

        // Duplicate view_id across two sheets (Revit 1-sheet-per-view rule)
        let mut w_dup_vp = RvtWriter::new_project(2026, "C:\\Projects\\DupVp.rvt");
        w_dup_vp.add_level(LevelSpec::from_meters(100, "L1", 0.0).unwrap());
        w_dup_vp
            .add_view(ViewSpec {
                id: 1400,
                name: "Plan".into(),
                kind: ViewKind::FloorPlan,
                discipline: ViewDiscipline::Architectural,
                scale: 100,
                level_id: Some(100),
                phase_id: None,
                crop_box_m: None,
            })
            .unwrap();
        w_dup_vp
            .add_sheet(SheetSpec {
                id: 1450,
                sheet_number: "A101".into(),
                sheet_name: "S1".into(),
                title_block_name: "A1".into(),
                width_mm: 841.0,
                height_mm: 594.0,
                viewports: vec![ViewportPlacementSpec {
                    id: 1460,
                    view_id: 1400,
                    detail_number: "1".into(),
                    title_on_sheet: "P1".into(),
                    center_mm: [400.0, 300.0],
                }],
            })
            .unwrap();
        w_dup_vp
            .add_sheet(SheetSpec {
                id: 1451,
                sheet_number: "A102".into(),
                sheet_name: "S2".into(),
                title_block_name: "A1".into(),
                width_mm: 841.0,
                height_mm: 594.0,
                viewports: vec![ViewportPlacementSpec {
                    id: 1461,
                    view_id: 1400,
                    detail_number: "1".into(),
                    title_on_sheet: "P1 Dup".into(),
                    center_mm: [400.0, 300.0],
                }],
            })
            .unwrap();
        assert!(matches!(w_dup_vp.validate(), Err(WriteError::InvalidField("viewport.view_id", _))));

        // 4. MEP System domain mismatch & self-loop rejection
        assert!(matches!(
            MepSystemEdgeSpec { system_id: 1700, from_element_id: 1500, from_port: 0, to_element_id: 1500, to_port: 1, flow_l_s: None }
                .validate(),
            Err(WriteError::InvalidField("mep_edge", _))
        ));

        let mut w_mep_bad = RvtWriter::new_project(2026, "C:\\Projects\\BadMep.rvt");
        w_mep_bad.add_level(LevelSpec::from_meters(100, "L1", 0.0).unwrap());
        w_mep_bad
            .add_pipe(PipeSpec { id: 1510, level_id: 100, start_m: [0.0, 0.0, 2.5], end_m: [3.0, 0.0, 2.5], diameter_m: 0.1 })
            .unwrap();
        w_mep_bad
            .add_mep_system_type(MepSystemTypeSpec {
                id: 1600,
                name: "Supply Air".into(),
                abbreviation: "SA".into(),
                classification: MepSystemClassification::SupplyAir,
                color_rgb: None,
                material_id: None,
                fluid_temp_k: None,
            })
            .unwrap();
        w_mep_bad
            .add_mep_system(MepSystemSpec {
                id: 1700,
                name: "SA-1".into(),
                type_id: 1600,
                member_ids: vec![1510], // Pipe inside HVAC system!
                design_flow_l_s: None,
                design_load_va: None,
                voltage_v: None,
            })
            .unwrap();
        assert!(matches!(w_mep_bad.validate(), Err(WriteError::InvalidField("mep_system.member_ids", _))));

        // 5. Expanded Phase 7 validation rejections (huge arc angles, duplicates, cross-collection IDs, ports)
        assert!(matches!(
            GridSpec {
                id: 1100,
                label: "HugeArc".into(),
                curve: GridCurve::Arc { center_m: [0.0, 0.0], radius_m: 5.0, start_angle_rad: 1e19, end_angle_rad: 1e19 + 1.0 },
                bottom_m: 0.0,
                top_m: 5.0,
                start_bubble: true,
                end_bubble: true,
                partition_id: None,
            }
            .validate_and_box(),
            Err(WriteError::InvalidField("grid.curve.angle", _))
        ));

        // Duplicate grid labels
        let mut w_dup_grid = RvtWriter::new_project(2026, "C:\\Projects\\DupGrid.rvt");
        w_dup_grid
            .add_grid(GridSpec {
                id: 1101,
                label: "A".into(),
                curve: GridCurve::Straight { start_m: [0.0, 0.0], end_m: [0.0, 5.0] },
                bottom_m: 0.0,
                top_m: 5.0,
                start_bubble: true,
                end_bubble: true,
                partition_id: None,
            })
            .unwrap();
        w_dup_grid
            .add_grid(GridSpec {
                id: 1102,
                label: "A".into(),
                curve: GridCurve::Straight { start_m: [5.0, 0.0], end_m: [5.0, 5.0] },
                bottom_m: 0.0,
                top_m: 5.0,
                start_bubble: true,
                end_bubble: true,
                partition_id: None,
            })
            .unwrap();
        assert!(matches!(w_dup_grid.validate(), Err(WriteError::InvalidField("grid.label", _))));

        // Single-phase rejection & duplicate phase names & demolished == created
        let mut w_one_phase = RvtWriter::new_project(2026, "C:\\Projects\\OnePhase.rvt");
        w_one_phase.add_phase(PhaseSpec { id: 1200, name: "Only".into(), description: "".into() }).unwrap();
        assert!(matches!(w_one_phase.validate(), Err(WriteError::InvalidField("phases", _))));
        w_one_phase.add_phase(PhaseSpec { id: 1201, name: "Only".into(), description: "".into() }).unwrap();
        assert!(matches!(w_one_phase.validate(), Err(WriteError::InvalidField("phase.name", _))));
        assert!(matches!(
            w_one_phase.assign_element_phase(1300, 1200, Some(1200)),
            Err(WriteError::InvalidField("element_phase.demolished_phase_id", _))
        ));

        // Duplicate viewport ID / view_id / detail number within a single SheetSpec
        assert!(matches!(
            SheetSpec {
                id: 1450,
                sheet_number: "A101".into(),
                sheet_name: "DupVpId".into(),
                title_block_name: "A1".into(),
                width_mm: 841.0,
                height_mm: 594.0,
                viewports: vec![
                    ViewportPlacementSpec {
                        id: 1460,
                        view_id: 1400,
                        detail_number: "1".into(),
                        title_on_sheet: "A".into(),
                        center_mm: [200.0, 200.0]
                    },
                    ViewportPlacementSpec {
                        id: 1460,
                        view_id: 1401,
                        detail_number: "2".into(),
                        title_on_sheet: "B".into(),
                        center_mm: [400.0, 200.0]
                    },
                ],
            }
            .validate(),
            Err(WriteError::DuplicateElementId(1460))
        ));
        assert!(matches!(
            SheetSpec {
                id: 1450,
                sheet_number: "A101".into(),
                sheet_name: "DupViewId".into(),
                title_block_name: "A1".into(),
                width_mm: 841.0,
                height_mm: 594.0,
                viewports: vec![
                    ViewportPlacementSpec {
                        id: 1460,
                        view_id: 1400,
                        detail_number: "1".into(),
                        title_on_sheet: "A".into(),
                        center_mm: [200.0, 200.0]
                    },
                    ViewportPlacementSpec {
                        id: 1461,
                        view_id: 1400,
                        detail_number: "2".into(),
                        title_on_sheet: "B".into(),
                        center_mm: [400.0, 200.0]
                    },
                ],
            }
            .validate(),
            Err(WriteError::InvalidField("viewport.view_id", _))
        ));
        assert!(matches!(
            SheetSpec {
                id: 1450,
                sheet_number: "A101".into(),
                sheet_name: "DupDetail".into(),
                title_block_name: "A1".into(),
                width_mm: 841.0,
                height_mm: 594.0,
                viewports: vec![
                    ViewportPlacementSpec {
                        id: 1460,
                        view_id: 1400,
                        detail_number: "1".into(),
                        title_on_sheet: "A".into(),
                        center_mm: [200.0, 200.0]
                    },
                    ViewportPlacementSpec {
                        id: 1461,
                        view_id: 1401,
                        detail_number: "1".into(),
                        title_on_sheet: "B".into(),
                        center_mm: [400.0, 200.0]
                    },
                ],
            }
            .validate(),
            Err(WriteError::InvalidField("viewport.detail_number", _))
        ));

        // Direct pub field mutation colliding View ID with existing Grid ID
        let mut w_cross_id = RvtWriter::new_project(2026, "C:\\Projects\\CrossId.rvt");
        w_cross_id
            .add_grid(GridSpec {
                id: 1900,
                label: "G1".into(),
                curve: GridCurve::Straight { start_m: [0.0, 0.0], end_m: [5.0, 0.0] },
                bottom_m: 0.0,
                top_m: 5.0,
                start_bubble: true,
                end_bubble: true,
                partition_id: None,
            })
            .unwrap();
        w_cross_id.views.push(ViewSpec {
            id: 1900,
            name: "3D Collision".into(),
            kind: ViewKind::ThreeD,
            discipline: ViewDiscipline::Architectural,
            scale: 100,
            level_id: None,
            phase_id: None,
            crop_box_m: None,
        });
        assert!(matches!(w_cross_id.validate(), Err(WriteError::DuplicateElementId(1900))));

        // MEP port out-of-bounds & duplicate edges
        let mut w_mep_port = RvtWriter::new_project(2026, "C:\\Projects\\BadPort.rvt");
        w_mep_port.add_level(LevelSpec::from_meters(100, "L1", 0.0).unwrap());
        w_mep_port
            .add_pipe(PipeSpec { id: 1510, level_id: 100, start_m: [0.0, 0.0, 2.5], end_m: [3.0, 0.0, 2.5], diameter_m: 0.1 })
            .unwrap();
        w_mep_port
            .add_pipe(PipeSpec { id: 1511, level_id: 100, start_m: [3.0, 0.0, 2.5], end_m: [6.0, 0.0, 2.5], diameter_m: 0.1 })
            .unwrap();
        w_mep_port
            .add_mep_system_type(MepSystemTypeSpec {
                id: 1600,
                name: "DHW".into(),
                abbreviation: "DHW".into(),
                classification: MepSystemClassification::DomesticHotWater,
                color_rgb: None,
                material_id: None,
                fluid_temp_k: None,
            })
            .unwrap();
        w_mep_port
            .add_mep_system(MepSystemSpec {
                id: 1700,
                name: "DHW-1".into(),
                type_id: 1600,
                member_ids: vec![1510, 1511],
                design_flow_l_s: None,
                design_load_va: None,
                voltage_v: None,
            })
            .unwrap();
        w_mep_port
            .add_mep_system_edge(MepSystemEdgeSpec {
                system_id: 1700,
                from_element_id: 1510,
                from_port: 2, // Pipe only has ports 0..2
                to_element_id: 1511,
                to_port: 0,
                flow_l_s: None,
            })
            .unwrap();
        assert!(matches!(w_mep_port.validate(), Err(WriteError::InvalidField("mep_edge.from_port", _))));

        // 6. Corrupted & hostile binary catalog streams rejected (trailing bytes, bad bool, bad version, gzip bomb)
        assert!(decode_datum_view_catalog(&[0xde, 0xad, 0xbe, 0xef]).is_err());
        assert!(decode_mep_system_graph(&[0xde, 0xad, 0xbe, 0xef]).is_err());

        let page_raw = |raw: &[u8]| -> Vec<u8> {
            let gz = crate::gzip(raw).unwrap();
            crate::paged(&gz)
        };

        // Trailing bytes on empty RCVD & RCMG
        let mut rcvd_trailing = b"RCVD".to_vec();
        rcvd_trailing.extend_from_slice(&1u16.to_le_bytes());
        rcvd_trailing.extend_from_slice(&[0u8; 20]); // 5 empty u32 counts
        rcvd_trailing.push(0x99); // trailing byte
        assert!(matches!(decode_datum_view_catalog(&page_raw(&rcvd_trailing)), Err(WriteError::InvalidField("DatumViewCatalog", _))));

        let mut rcmg_trailing = b"RCMG".to_vec();
        rcmg_trailing.extend_from_slice(&1u16.to_le_bytes());
        rcmg_trailing.extend_from_slice(&[0u8; 12]); // 3 empty u32 counts
        rcmg_trailing.push(0x99);
        assert!(matches!(decode_mep_system_graph(&page_raw(&rcmg_trailing)), Err(WriteError::InvalidField("MepSystemGraph", _))));

        // Bad version on RCVD
        let mut rcvd_bad_ver = b"RCVD".to_vec();
        rcvd_bad_ver.extend_from_slice(&99u16.to_le_bytes());
        assert!(matches!(decode_datum_view_catalog(&page_raw(&rcvd_bad_ver)), Err(WriteError::InvalidField("DatumViewCatalog", _))));

        // Invalid bool tag (2) in RCVD GridSpec.start_bubble
        let mut rcvd_bad_bool = b"RCVD".to_vec();
        rcvd_bad_bool.extend_from_slice(&1u16.to_le_bytes());
        rcvd_bad_bool.extend_from_slice(&1u32.to_le_bytes()); // 1 grid
        rcvd_bad_bool.extend_from_slice(&1100u32.to_le_bytes()); // id
        rcvd_bad_bool.extend_from_slice(&1u32.to_le_bytes()); // label len
        rcvd_bad_bool.push(b'A'); // label
        rcvd_bad_bool.push(1); // straight
        for v in [0.0f64, 0.0, 5.0, 0.0, 0.0, 4.0] {
            rcvd_bad_bool.extend_from_slice(&v.to_le_bytes());
        }
        rcvd_bad_bool.push(2); // INVALID bool tag!
        rcvd_bad_bool.push(1);
        rcvd_bad_bool.push(0); // partition_id None
        rcvd_bad_bool.extend_from_slice(&[0u8; 16]); // remaining 4 counts
        assert!(matches!(decode_datum_view_catalog(&page_raw(&rcvd_bad_bool)), Err(WriteError::InvalidField("grid.start_bubble", _))));

        // Gzip decompression bomb (> 16 MiB) rejected without OOM
        let bomb_raw = vec![0u8; 17 * 1024 * 1024];
        let bomb_paged = page_raw(&bomb_raw);
        assert!(matches!(decode_datum_view_catalog(&bomb_paged), Err(WriteError::InvalidField("DatumViewCatalog", _))));
        assert!(matches!(decode_mep_system_graph(&bomb_paged), Err(WriteError::InvalidField("MepSystemGraph", _))));
    }

    #[test]
    fn phase8_native_gelement_family_meshes_materials_3d_instances_and_nested_families_roundtrip() {
        for release in [2023u32, 2024, 2025, 2026] {
            let mut w = RvtWriter::new_project(release, format!("C:\\Projects\\Phase8_{release}.rvt"));
            w.add_level(LevelSpec::from_meters(100, "Level 1", 0.0).unwrap());

            // Real named materials for per-mesh material resolution.
            w.add_material(MaterialSpec { id: 201, name: "Oak Wood".into(), rgb: Some([165, 118, 72]), transparency: 0.0 })
                .add_material(MaterialSpec { id: 202, name: "Brushed Steel".into(), rgb: Some([188, 192, 196]), transparency: 0.0 })
                .add_material(MaterialSpec { id: 203, name: "Cast Concrete".into(), rgb: Some([152, 154, 150]), transparency: 0.0 });

            // Nested child symbol: cylindrical steel desk leg (0.04m radius, 0.72m tall).
            let leg_mesh = FamilyMeshPartSpec::cylinder_m([0.0, 0.0], 0.04, 0.0, 0.72, 12, Some(202)).unwrap();
            w.add_family_geometry_symbol(FamilyGeometrySymbolSpec {
                symbol_id: 5001,
                family_name: "Desk Leg".into(),
                type_name: "Steel 720mm".into(),
                category: CategoryId::Furniture,
                parts: vec![leg_mesh],
                nested: Vec::new(),
                partition_id: None,
            });

            // Parent composite symbol: concave L-shaped oak desktop + 2 nested steel legs.
            let l_ring = [[0.0, 0.0], [1.8, 0.0], [1.8, 0.9], [0.8, 0.9], [0.8, 1.5], [0.0, 1.5]];
            let desktop = FamilyMeshPartSpec::extruded_polygon_m(&l_ring, 0.72, 0.76, Some(201)).unwrap();
            w.add_family_geometry_symbol(FamilyGeometrySymbolSpec {
                symbol_id: 5002,
                family_name: "Executive Desk".into(),
                type_name: "L-1800x1500".into(),
                category: CategoryId::Furniture,
                parts: vec![desktop],
                nested: vec![
                    NestedInstanceSpec { symbol_id: 5001, transform: Transform3D::translate_m([0.1, 0.1, 0.0]) },
                    NestedInstanceSpec { symbol_id: 5001, transform: Transform3D::translate_m([1.7, 0.8, 0.0]) },
                ],
                partition_id: Some(22),
            });

            // Placed Instance 1: rotated 45 deg in plan.
            let t_rot = Transform3D::from_yaw_deg_m([2.0, 3.0, 0.0], 45.0, false).unwrap();
            w.add_placed_family_geometry(PlacedFamilyGeometrySpec {
                id: 6001,
                symbol_id: 5002,
                level_id: 100,
                transform: t_rot,
                partition_id: Some(22),
            });

            // Placed Instance 2: mirrored + rotated -30 deg in plan.
            let t_mirror = Transform3D::from_yaw_deg_m([7.0, 3.0, 0.0], -30.0, true).unwrap();
            w.add_placed_family_geometry(PlacedFamilyGeometrySpec {
                id: 6002,
                symbol_id: 5002,
                level_id: 100,
                transform: t_mirror,
                partition_id: None,
            });

            // Placed Instance 3: tilted 30 deg around X-axis (3D non-upright placement).
            let tilt_rad = 30.0_f64.to_radians();
            let (ts, tc) = tilt_rad.sin_cos();
            let t_tilt = Transform3D::from_axes_origin_m([[1.0, 0.0, 0.0], [0.0, tc, ts], [0.0, -ts, tc]], [12.0, 3.0, 0.5]).unwrap();
            w.add_placed_family_geometry(PlacedFamilyGeometrySpec {
                id: 6003,
                symbol_id: 5002,
                level_id: 100,
                transform: t_tilt,
                partition_id: None,
            });

            // Direct-body element: custom plinth + concrete cap directly at world coords.
            let plinth = FamilyMeshPartSpec::box_m([16.0, 1.0, 0.0], [17.5, 2.2, 0.8], Some(203)).unwrap();
            let cap = FamilyMeshPartSpec::box_m([15.9, 0.9, 0.8], [17.6, 2.3, 0.95], Some(201)).unwrap();
            w.add_direct_geometry_element(DirectGeometryElementSpec {
                id: 6004,
                category: CategoryId::GenericModel,
                level_id: 100,
                parts: vec![plinth, cap],
                partition_id: None,
            });

            let bytes = w.to_bytes().expect("Phase 8 to_bytes failed");

            // 1. Lossless /Global/FamilyGeometryCatalog round-trip across ALL releases (2023..=2026).
            use std::io::Read as _;
            let mut cfb = cfb::CompoundFile::open(Cursor::new(&bytes)).expect("open CFB");
            let mut paged_fg = Vec::new();
            cfb.open_stream("/Global/FamilyGeometryCatalog")
                .expect("missing /Global/FamilyGeometryCatalog")
                .read_to_end(&mut paged_fg)
                .unwrap();
            let raw_gz = unpage_cfb_stream(&paged_fg).unwrap();
            let decoded = decode_family_geometry_catalog(&raw_gz).expect("decode RCFG");
            assert_eq!(decoded, w.family_geometry_catalog().unwrap(), "release {release}: lossless RCFG round-trip");
            assert_eq!(decoded.symbols.len(), 2, "release {release}");
            assert_eq!(decoded.placed.len(), 3, "release {release}");
            assert_eq!(decoded.direct.len(), 1, "release {release}");
            assert_eq!(decoded.symbols[1].nested.len(), 2, "release {release}");
            // Verify sharded /Partitions/22 stream exists and is non-empty.
            let mut part22 = Vec::new();
            cfb.open_stream("/Partitions/22").expect("missing sharded /Partitions/22 stream").read_to_end(&mut part22).unwrap();
            assert!(!part22.is_empty(), "release {release}: /Partitions/22 should be non-empty");

            // 2. Native bimcraft-rvt::import verification.
            let report = bimcraft_rvt::import(&bytes, &format!("Phase8_{release}.rvt")).expect("bimcraft-rvt::import failed");
            assert!(
                report.model.elements.len() >= 4,
                "release {release}: expected >= 4 imported components, got {}",
                report.model.elements.len()
            );

            if release >= 2024 {
                // Verify real 3D mesh forms + per-mesh materials on Executive Desk family!
                let desk_fam =
                    report.model.families.values().find(|f| f.types.keys().any(|t| t.contains("Executive Desk"))).unwrap_or_else(|| {
                        panic!(
                            "release {release}: missing Executive Desk type; families={:?}",
                            report.model.families.iter().map(|(k, f)| (k, f.types.keys().collect::<Vec<_>>())).collect::<Vec<_>>()
                        )
                    });
                let mesh_forms: Vec<_> = desk_fam.forms.iter().filter(|f| !f.mesh.is_empty()).collect();
                assert!(
                    mesh_forms.len() >= 2,
                    "release {release}: expected >= 2 material-split mesh forms (Oak Wood + Brushed Steel), got {}",
                    mesh_forms.len()
                );
                let mats: BTreeSet<&str> = mesh_forms.iter().map(|f| f.material.as_str()).collect();
                assert!(mats.contains("Oak Wood"), "release {release}: missing Oak Wood material in {mats:?}");
                assert!(mats.contains("Brushed Steel"), "release {release}: missing Brushed Steel material in {mats:?}");

                // Total triangles = L-desktop (4 top + 4 bottom + 12 side = 20) + 2 legs * (10 top + 10 bottom + 24 side = 44) = 108!
                let total_tris: usize = mesh_forms.iter().map(|f| f.mesh.len()).sum();
                assert_eq!(total_tris, 108, "release {release}: expected 108 composed triangles (desktop + 2 nested legs)");

                // Verify rotated, mirrored, and tilted components came through with real 3D poses!
                let comps: Vec<_> = report
                    .model
                    .elements
                    .values()
                    .filter_map(|e| match e {
                        bimcraft_core::model::Element::Component(c) => Some(c),
                        _ => None,
                    })
                    .collect();
                assert!(
                    comps.iter().any(|c| (c.angle - 45.0).abs() < 0.05 && !c.mirrored && c.tilt.is_none()),
                    "release {release}: missing 45-deg rotated component in {comps:?}"
                );
                assert!(
                    comps.iter().any(|c| (c.angle + 30.0).abs() < 0.05 && c.mirrored && c.tilt.is_none()),
                    "release {release}: missing -30-deg mirrored component in {comps:?}"
                );
                assert!(comps.iter().any(|c| c.tilt.is_some()), "release {release}: missing 3D tilted component in {comps:?}");

                // Verify direct-body GenericModel imported with 24 triangles (2 boxes x 12 tris) split across Cast Concrete & Oak Wood.
                let direct_fam = report
                    .model
                    .families
                    .values()
                    .find(|f| {
                        let m: BTreeSet<&str> = f.forms.iter().filter(|fm| !fm.mesh.is_empty()).map(|fm| fm.material.as_str()).collect();
                        m.contains("Cast Concrete") && m.contains("Oak Wood")
                    })
                    .unwrap_or_else(|| panic!("release {release}: missing direct-body GenericModel mesh family"));
                let direct_tris: usize = direct_fam.forms.iter().map(|f| f.mesh.len()).sum();
                assert_eq!(direct_tris, 24, "release {release}: expected 24 direct-body triangles");
            }
        }
    }

    #[test]
    fn phase8_negative_validation_and_rcfg_adversarial_rejection() {
        // 1. Transform3D validation
        assert!(Transform3D::from_yaw_deg_m([f64::NAN, 0.0, 0.0], 0.0, false).is_err());
        assert!(Transform3D::from_yaw_deg_m([0.0, 0.0, 0.0], f64::INFINITY, false).is_err());
        // Non-unit axis (scaled by 2)
        assert!(Transform3D::from_axes_origin_m([[2.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]], [0.0; 3]).is_err());
        // Non-orthogonal axes
        assert!(Transform3D::from_axes_origin_m([[1.0, 0.0, 0.0], [0.5, 0.8660254, 0.0], [0.0, 0.0, 1.0]], [0.0; 3]).is_err());

        // 2. Mesh part validation
        assert!(FamilyMeshPartSpec::box_m([1.0, 0.0, 0.0], [1.0, 1.0, 1.0], None).is_err());
        assert!(FamilyMeshPartSpec::box_m([0.0, 0.0, f64::NAN], [1.0, 1.0, 1.0], None).is_err());
        assert!(FamilyMeshPartSpec::extruded_polygon_m(&[[0.0, 0.0], [1.0, 0.0]], 0.0, 1.0, None).is_err());
        assert!(FamilyMeshPartSpec::extruded_polygon_m(&[[0.0, 0.0], [1.0, 0.0], [2.0, 0.0]], 0.0, 1.0, None).is_err());
        assert!(FamilyMeshPartSpec::cylinder_m([0.0, 0.0], 0.5, 0.0, 1.0, 2, None).is_err());
        assert!(FamilyMeshPartSpec::cylinder_m([0.0, 0.0], -0.1, 0.0, 1.0, 8, None).is_err());
        // Out-of-bounds triangle index
        let bad_idx = FamilyMeshPartSpec {
            vertices_m: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            triangles: vec![[0, 1, 9]],
            material_id: None,
        };
        assert!(bad_idx.validate().is_err());
        // Zero-area (collinear) triangle
        let zero_area = FamilyMeshPartSpec {
            vertices_m: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [2.0, 0.0, 0.0]],
            triangles: vec![[0, 1, 2]],
            material_id: None,
        };
        assert!(zero_area.validate().is_err());

        // 3. Writer-level cross-validation: cycle detection, max nesting depth, unknown material/level/symbol, duplicate IDs
        let base_writer = || {
            let mut w = RvtWriter::new_project(2025, "C:\\Projects\\Phase8Neg.rvt");
            w.add_level(LevelSpec::from_meters(100, "L1", 0.0).unwrap());
            w
        };
        let unit_box = FamilyMeshPartSpec::box_m([0.0, 0.0, 0.0], [1.0, 1.0, 1.0], None).unwrap();

        // Unknown material_id
        {
            let mut w = base_writer();
            let bad_mat = FamilyMeshPartSpec::box_m([0.0, 0.0, 0.0], [1.0, 1.0, 1.0], Some(999)).unwrap();
            w.add_family_geometry_symbol(FamilyGeometrySymbolSpec {
                symbol_id: 5001,
                family_name: "F".into(),
                type_name: "T".into(),
                category: CategoryId::Furniture,
                parts: vec![bad_mat],
                nested: Vec::new(),
                partition_id: None,
            });
            assert!(w.validate().is_err());
        }

        // Cyclic nested symbols (5001 -> 5002 -> 5001)
        {
            let mut w = base_writer();
            w.add_family_geometry_symbol(FamilyGeometrySymbolSpec {
                symbol_id: 5001,
                family_name: "F".into(),
                type_name: "A".into(),
                category: CategoryId::Furniture,
                parts: vec![unit_box.clone()],
                nested: vec![NestedInstanceSpec { symbol_id: 5002, transform: Transform3D::identity() }],
                partition_id: None,
            })
            .add_family_geometry_symbol(FamilyGeometrySymbolSpec {
                symbol_id: 5002,
                family_name: "F".into(),
                type_name: "B".into(),
                category: CategoryId::Furniture,
                parts: vec![unit_box.clone()],
                nested: vec![NestedInstanceSpec { symbol_id: 5001, transform: Transform3D::identity() }],
                partition_id: None,
            });
            assert!(w.validate().is_err());
        }

        // Exceeding MAX_NESTING_DEPTH (9 nested hops > 8)
        {
            let mut w = base_writer();
            for i in 0..10u32 {
                let nested = if i < 9 {
                    vec![NestedInstanceSpec { symbol_id: 5100 + i + 1, transform: Transform3D::identity() }]
                } else {
                    Vec::new()
                };
                w.add_family_geometry_symbol(FamilyGeometrySymbolSpec {
                    symbol_id: 5100 + i,
                    family_name: "Deep".into(),
                    type_name: format!("L{i}"),
                    category: CategoryId::Furniture,
                    parts: if i == 9 { vec![unit_box.clone()] } else { Vec::new() },
                    nested,
                    partition_id: None,
                });
            }
            assert!(w.validate().is_err());
        }

        // Unknown symbol_id / unknown level_id / duplicate id / partition < 21
        {
            let mut w = base_writer();
            w.add_placed_family_geometry(PlacedFamilyGeometrySpec {
                id: 6001,
                symbol_id: 9999,
                level_id: 100,
                transform: Transform3D::identity(),
                partition_id: None,
            });
            assert!(w.validate().is_err());
        }
        {
            let mut w = base_writer();
            w.add_family_geometry_symbol(FamilyGeometrySymbolSpec {
                symbol_id: 5001,
                family_name: "F".into(),
                type_name: "T".into(),
                category: CategoryId::Furniture,
                parts: vec![unit_box.clone()],
                nested: Vec::new(),
                partition_id: Some(5), // invalid < 21
            });
            assert!(w.validate().is_err());
        }

        // 4. Adversarial RCFG decoder rejections
        let bad_magic = gzip(b"NOPE\x01\x00\x00\x00").unwrap();
        assert!(decode_family_geometry_catalog(&bad_magic).is_err());

        let bad_ver = gzip(b"RCFG\x63\x00\x00\x00").unwrap();
        assert!(decode_family_geometry_catalog(&bad_ver).is_err());

        let mut trailing = b"RCFG".to_vec();
        trailing.extend_from_slice(&1u32.to_le_bytes());
        trailing.extend_from_slice(&[0u8; 12]); // 0 symbols, 0 placed, 0 direct
        trailing.push(0xAA); // trailing garbage byte
        assert!(decode_family_geometry_catalog(&gzip(&trailing).unwrap()).is_err());

        // Gzip decompression bomb (> 16 MiB)
        let bomb_gz = gzip(&vec![0u8; 17 * 1024 * 1024]).unwrap();
        assert!(decode_family_geometry_catalog(&bomb_gz).is_err());

        // Self-intersecting bowtie polygon rejected; interior consecutive duplicate vertices deduplicated cleanly
        let bowtie = [[0.0, 0.0], [2.0, 2.0], [2.0, 0.0], [0.0, 2.0]];
        assert!(FamilyMeshPartSpec::extruded_polygon_m(&bowtie, 0.0, 1.0, None).is_err());
        let interior_dups = [[0.0, 0.0], [0.0, 0.0], [2.0, 0.0], [2.0, 1.0], [2.0, 1.0], [0.0, 1.0], [0.0, 0.0]];
        let deduped = FamilyMeshPartSpec::extruded_polygon_m(&interior_dups, 0.0, 1.0, None).expect("interior dup dedup");
        assert_eq!(deduped.vertices_m.len(), 8);

        // Duplicate ID across symbols / placed / direct
        {
            let mut w = base_writer();
            w.add_family_geometry_symbol(FamilyGeometrySymbolSpec {
                symbol_id: 5001,
                family_name: "F".into(),
                type_name: "T".into(),
                category: CategoryId::Furniture,
                parts: vec![unit_box.clone()],
                nested: Vec::new(),
                partition_id: None,
            })
            .add_direct_geometry_element(DirectGeometryElementSpec {
                id: 5001,
                category: CategoryId::GenericModel,
                level_id: 100,
                parts: vec![unit_box.clone()],
                partition_id: None,
            });
            assert!(w.validate().is_err());
        }

        // Adversarial RCFG payloads: bad option tag, invalid UTF-8, NaN float, empty family_name, partition_id < 21, symbol_id == 0, cycle, missing placed target
        let make_rcfg_hdr = |syms: u32| {
            let mut b = b"RCFG".to_vec();
            b.extend_from_slice(&1u32.to_le_bytes());
            b.extend_from_slice(&syms.to_le_bytes());
            b
        };
        // Bad option tag (2) on symbol partition_id
        {
            let mut b = make_rcfg_hdr(1);
            b.extend_from_slice(&5001u32.to_le_bytes());
            b.extend_from_slice(&1u32.to_le_bytes());
            b.push(b'F');
            b.extend_from_slice(&1u32.to_le_bytes());
            b.push(b'T');
            b.extend_from_slice(&CategoryId::Furniture.as_i64().to_le_bytes());
            b.push(2); // invalid option tag
            assert!(decode_family_geometry_catalog(&gzip(&b).unwrap()).is_err());
        }
        // Invalid UTF-8 in family_name
        {
            let mut b = make_rcfg_hdr(1);
            b.extend_from_slice(&5001u32.to_le_bytes());
            b.extend_from_slice(&2u32.to_le_bytes());
            b.extend_from_slice(&[0xFF, 0xFE]);
            assert!(decode_family_geometry_catalog(&gzip(&b).unwrap()).is_err());
        }
        // NaN float in direct mesh vertex
        {
            let mut b = make_rcfg_hdr(0);
            b.extend_from_slice(&0u32.to_le_bytes()); // 0 placed
            b.extend_from_slice(&1u32.to_le_bytes()); // 1 direct
            b.extend_from_slice(&6001u32.to_le_bytes());
            b.extend_from_slice(&CategoryId::GenericModel.as_i64().to_le_bytes());
            b.extend_from_slice(&100u32.to_le_bytes());
            b.push(0); // partition_id = None
            b.extend_from_slice(&1u32.to_le_bytes()); // 1 part
            b.push(0); // material_id = None
            b.extend_from_slice(&3u32.to_le_bytes()); // 3 verts
            b.extend_from_slice(&f64::NAN.to_le_bytes());
            b.extend_from_slice(&[0u8; 8 * 8]);
            assert!(decode_family_geometry_catalog(&gzip(&b).unwrap()).is_err());
        }
        // Semantic RCFG rejection: empty family_name, partition_id < 21, symbol_id == 0, unknown placed symbol_id
        {
            let bad_cat = FamilyGeometryCatalog {
                symbols: vec![FamilyGeometrySymbolSpec {
                    symbol_id: 0,
                    family_name: "F".into(),
                    type_name: "T".into(),
                    category: CategoryId::Furniture,
                    parts: vec![unit_box.clone()],
                    nested: Vec::new(),
                    partition_id: None,
                }],
                placed: Vec::new(),
                direct: Vec::new(),
            };
            assert!(encode_family_geometry_catalog(&bad_cat).is_err());

            // Construct raw valid-syntax RCFG with partition_id = Some(5) and verify decoder rejects it!
            let mut b = make_rcfg_hdr(0);
            b.extend_from_slice(&0u32.to_le_bytes());
            b.extend_from_slice(&1u32.to_le_bytes());
            b.extend_from_slice(&6001u32.to_le_bytes());
            b.extend_from_slice(&CategoryId::GenericModel.as_i64().to_le_bytes());
            b.extend_from_slice(&100u32.to_le_bytes());
            b.push(1);
            b.extend_from_slice(&5u32.to_le_bytes()); // invalid partition_id < 21
            b.extend_from_slice(&1u32.to_le_bytes()); // 1 part
            b.push(0); // material_id None
            b.extend_from_slice(&(unit_box.vertices_m.len() as u32).to_le_bytes());
            for v in &unit_box.vertices_m {
                for c in v {
                    b.extend_from_slice(&c.to_le_bytes());
                }
            }
            b.extend_from_slice(&(unit_box.triangles.len() as u32).to_le_bytes());
            for t in &unit_box.triangles {
                for i in t {
                    b.extend_from_slice(&i.to_le_bytes());
                }
            }
            assert!(decode_family_geometry_catalog(&gzip(&b).unwrap()).is_err());
        }
    }

    #[test]
    fn phase8_multilevel_rotated_nested_aabb_and_element_phases_roundtrip() {
        // 1. Transform3D::compose & is_mirrored unit checks
        let r45 = Transform3D::from_yaw_deg_m([0.0, 0.0, 0.0], 45.0, false).unwrap();
        let r90 = r45.compose(&r45);
        assert!(!r45.is_mirrored());
        assert!(!r90.is_mirrored());
        let p = r90.transform_point_m([1.0, 0.0, 0.0]);
        assert!(p[0].abs() < 1e-12 && (p[1] - 1.0).abs() < 1e-12 && p[2].abs() < 1e-12);
        let mir = Transform3D::from_yaw_deg_m([1.0, 2.0, 0.0], 30.0, true).unwrap();
        assert!(mir.is_mirrored());
        let double_mir = mir.compose(&mir);
        assert!(!double_mir.is_mirrored());

        // 2. 3-level nested hierarchy (45° + 45° = 90° net rotation) with nested-only parent (`parts: []`).
        //    Exact tight AABB of a 2.0 x 0.2 x 0.2 m bar rotated 45°+45°=90° must be 0.2 x 2.0 x 0.2 m
        //    (NOT over-inflated to ~2.19 x 2.19 m from nested AABB-of-AABB!).
        let leaf_bar = FamilyMeshPartSpec::box_m([-1.0, -0.1, 0.0], [1.0, 0.1, 0.2], Some(201)).unwrap();
        let mut w = RvtWriter::new_project(2025, "C:\\Projects\\Phase8NestedPhased.rvt");
        w.add_level(LevelSpec::from_meters(100, "Level 1", 0.0).unwrap())
            .add_material(MaterialSpec { id: 201, name: "Anodized Aluminum".into(), rgb: Some([180, 190, 200]), transparency: 0.0 })
            .add_phase(PhaseSpec { id: 301, name: "Existing".into(), description: "".into() })
            .unwrap()
            .add_phase(PhaseSpec { id: 302, name: "New Construction".into(), description: "".into() })
            .unwrap()
            .add_family_geometry_symbol(FamilyGeometrySymbolSpec {
                symbol_id: 5001,
                family_name: "BarLeaf".into(),
                type_name: "2m".into(),
                category: CategoryId::Furniture,
                parts: vec![leaf_bar],
                nested: Vec::new(),
                partition_id: None,
            })
            .add_family_geometry_symbol(FamilyGeometrySymbolSpec {
                symbol_id: 5002,
                family_name: "MidAssembly".into(),
                type_name: "Rot45".into(),
                category: CategoryId::Furniture,
                parts: Vec::new(), // nested-only symbol!
                nested: vec![NestedInstanceSpec { symbol_id: 5001, transform: r45 }],
                partition_id: None,
            })
            .add_family_geometry_symbol(FamilyGeometrySymbolSpec {
                symbol_id: 5003,
                family_name: "TopAssembly".into(),
                type_name: "Rot90".into(),
                category: CategoryId::Furniture,
                parts: Vec::new(), // nested-only symbol!
                nested: vec![NestedInstanceSpec { symbol_id: 5002, transform: r45 }],
                partition_id: None,
            })
            .add_placed_family_geometry(PlacedFamilyGeometrySpec {
                id: 6001,
                symbol_id: 5003,
                level_id: 100,
                transform: Transform3D::translate_m([5.0, 3.0, 0.0]),
                partition_id: None,
            })
            .add_direct_geometry_element(DirectGeometryElementSpec {
                id: 6002,
                category: CategoryId::GenericModel,
                level_id: 100,
                parts: vec![FamilyMeshPartSpec::box_m([10.0, 0.0, 0.0], [11.0, 1.0, 1.0], Some(201)).unwrap()],
                partition_id: None,
            })
            .assign_element_phase(6001, 301, Some(302))
            .unwrap()
            .assign_element_phase(6002, 302, None)
            .unwrap();

        let mat_ids: BTreeSet<u32> = [201].into_iter().collect();
        let sym_boxes = phase8::validate_and_resolve_symbol_boxes(&w.family_geometry_symbols, &mat_ids).unwrap();
        let top_box = sym_boxes[&5003];
        let dx_m = (top_box[3] - top_box[0]) * METERS_PER_FOOT;
        let dy_m = (top_box[4] - top_box[1]) * METERS_PER_FOOT;
        assert!((dx_m - 0.2).abs() < 1e-6, "expected tight dx=0.2m, got {dx_m}");
        assert!((dy_m - 2.0).abs() < 1e-6, "expected tight dy=2.0m, got {dy_m}");

        let bytes = w.to_bytes().expect("3-level nested + phased to_bytes");
        let report = bimcraft_rvt::import(&bytes, "Phase8NestedPhased.rvt").expect("bimcraft-rvt::import");
        assert_eq!(report.model.phases, vec!["Existing".to_string(), "New Construction".to_string()]);

        // Verify ElementPhaseSpec propagated onto both Phase 8 placed (6001) and direct (6002) elements!
        let mut saw_existing_demo = false;
        let mut saw_new_only = false;
        for elem in report.model.elements.values() {
            if let bimcraft_core::model::Element::Component(c) = elem {
                let created = c.params.get("Phase Created").and_then(|v| v.as_str());
                let demo = c.params.get("Phase Demolished").and_then(|v| v.as_str());
                // First phase ("Existing") is default so bimcraft-rvt omits Phase Created when created in phase 0
                if (created.is_none() || created == Some("Existing")) && demo == Some("New Construction") {
                    saw_existing_demo = true;
                }
                if created == Some("New Construction") && demo.is_none() {
                    saw_new_only = true;
                }
            }
        }
        assert!(saw_existing_demo, "Phase 8 placed element 6001 missing Existing/New Construction phases");
        assert!(saw_new_only, "Phase 8 direct element 6002 missing New Construction phase");
    }

    #[test]
    fn phase9_schedules_tags_and_dimensions_cross_release_roundtrip() {
        for release in [2023u32, 2024, 2025, 2026] {
            let mut w = RvtWriter::new_project(release, format!("C:\\Projects\\Phase9_{release}.rvt"));
            w.add_level(LevelSpec::from_meters(100, "Level 1", 0.0).unwrap())
                .add_material(MaterialSpec { id: 201, name: "Oak".into(), rgb: Some([160, 110, 60]), transparency: 0.0 })
                .add_phase(PhaseSpec { id: 301, name: "Existing".into(), description: "".into() })
                .unwrap()
                .add_phase(PhaseSpec { id: 302, name: "New Construction".into(), description: "".into() })
                .unwrap()
                .add_grid(GridSpec {
                    id: 401,
                    label: "A".into(),
                    curve: GridCurve::Straight { start_m: [0.0, 0.0], end_m: [0.0, 10.0] },
                    bottom_m: 0.0,
                    top_m: 4.0,
                    start_bubble: false,
                    end_bubble: true,
                    partition_id: None,
                })
                .unwrap()
                .add_grid(GridSpec {
                    id: 402,
                    label: "B".into(),
                    curve: GridCurve::Straight { start_m: [4.0, 0.0], end_m: [4.0, 10.0] },
                    bottom_m: 0.0,
                    top_m: 4.0,
                    start_bubble: false,
                    end_bubble: true,
                    partition_id: None,
                })
                .unwrap()
                .add_grid(GridSpec {
                    id: 403,
                    label: "C".into(),
                    curve: GridCurve::Straight { start_m: [8.0, 0.0], end_m: [8.0, 10.0] },
                    bottom_m: 0.0,
                    top_m: 4.0,
                    start_bubble: false,
                    end_bubble: true,
                    partition_id: None,
                })
                .unwrap()
                .add_view(ViewSpec {
                    id: 501,
                    name: "Level 1 Floor Plan".into(),
                    kind: ViewKind::FloorPlan,
                    discipline: ViewDiscipline::Architectural,
                    level_id: Some(100),
                    scale: 100,
                    crop_box_m: Some(([-2.0, -2.0, 0.0], [12.0, 12.0, 4.0])),
                    phase_id: Some(302),
                })
                .unwrap()
                .add_type(TypeSpec { id: 601, category: CategoryId::Wall })
                .add_element(ElementSpec {
                    id: 701,
                    category: CategoryId::Wall,
                    placed: true,
                    bbox: FeetBox::from_meters([0.0, 0.0, 0.0], [8.0, 0.2, 3.0]).unwrap(),
                    refs: vec![100, 601],
                })
                .add_hosted_opening(HostedOpeningSpec {
                    id: 801,
                    kind: OpeningKind::Door,
                    host_wall_id: 701,
                    symbol_id: 851,
                    type_name: "Single-Flush: 900 x 2100mm".into(),
                    wall_start_m: [0.0, 0.1],
                    wall_end_m: [8.0, 0.1],
                    wall_base_z_m: 0.0,
                    wall_thickness_m: 0.2,
                    offset_along_wall_m: 2.0,
                    width_m: 0.9,
                    height_m: 2.1,
                    sill_m: 0.0,
                })
                .unwrap()
                .add_hosted_opening(HostedOpeningSpec {
                    id: 802,
                    kind: OpeningKind::Door,
                    host_wall_id: 701,
                    symbol_id: 852,
                    type_name: "Single-Flush: 900 x 2100mm".into(),
                    wall_start_m: [0.0, 0.1],
                    wall_end_m: [8.0, 0.1],
                    wall_base_z_m: 0.0,
                    wall_thickness_m: 0.2,
                    offset_along_wall_m: 5.0,
                    width_m: 0.9,
                    height_m: 2.1,
                    sill_m: 0.0,
                })
                .unwrap()
                .add_hosted_opening(HostedOpeningSpec {
                    id: 803,
                    kind: OpeningKind::Door,
                    host_wall_id: 701,
                    symbol_id: 853,
                    type_name: "Double-Glass: 1800 x 2100mm".into(),
                    wall_start_m: [0.0, 0.1],
                    wall_end_m: [8.0, 0.1],
                    wall_base_z_m: 0.0,
                    wall_thickness_m: 0.2,
                    offset_along_wall_m: 6.8,
                    width_m: 1.8,
                    height_m: 2.1,
                    sill_m: 0.0,
                })
                .unwrap()
                .add_element(ElementSpec {
                    id: 901,
                    category: CategoryId::Room,
                    placed: true,
                    bbox: FeetBox::from_meters([0.0, 0.2, 0.0], [4.0, 5.2, 3.0]).unwrap(),
                    refs: vec![100],
                })
                .add_room_identity(901, "101", "Lobby")
                .add_element(ElementSpec {
                    id: 902,
                    category: CategoryId::Room,
                    placed: true,
                    bbox: FeetBox::from_meters([4.0, 0.2, 0.0], [8.0, 5.2, 3.0]).unwrap(),
                    refs: vec![100],
                })
                .add_room_identity(902, "102", "Conference")
                .assign_element_phase(801, 302, None)
                .unwrap()
                .assign_element_phase(802, 302, None)
                .unwrap()
                .assign_element_phase(803, 302, None)
                .unwrap()
                .assign_element_phase(901, 301, None)
                .unwrap()
                .assign_element_phase(902, 302, None)
                .unwrap()
                .add_parameter(ParameterEntry {
                    element_id: 801,
                    name: "Fire Rating".into(),
                    group: ParameterGroup::IdentityData,
                    value: ParameterValue::Text("60 min".into()),
                    is_shared: false,
                    shared_guid: None,
                })
                .add_parameter(ParameterEntry {
                    element_id: 802,
                    name: "Fire Rating".into(),
                    group: ParameterGroup::IdentityData,
                    value: ParameterValue::Text("60 min".into()),
                    is_shared: false,
                    shared_guid: None,
                })
                .add_parameter(ParameterEntry {
                    element_id: 803,
                    name: "Fire Rating".into(),
                    group: ParameterGroup::IdentityData,
                    value: ParameterValue::Text("90 min".into()),
                    is_shared: false,
                    shared_guid: None,
                })
                .add_family_geometry_symbol(FamilyGeometrySymbolSpec {
                    symbol_id: 1001,
                    family_name: "Desk".into(),
                    type_name: "1600x800".into(),
                    category: CategoryId::Furniture,
                    parts: vec![FamilyMeshPartSpec::box_m([0.0, 0.0, 0.0], [1.6, 0.8, 0.75], Some(201)).unwrap()],
                    nested: Vec::new(),
                    partition_id: None,
                })
                .add_placed_family_geometry(PlacedFamilyGeometrySpec {
                    id: 1002,
                    symbol_id: 1001,
                    level_id: 100,
                    transform: Transform3D::translate_m([1.0, 2.0, 0.0]),
                    partition_id: None,
                });

            // 1. Grouped Door Schedule with grand totals
            w.add_schedule(ScheduleSpec {
                id: 1101,
                name: "Door Schedule".into(),
                target_category: CategoryId::Door,
                fields: vec![
                    ScheduleFieldSpec {
                        key: "FamilyAndType".into(),
                        heading: "Type".into(),
                        aggregate: ScheduleAggregate::None,
                        hidden: false,
                        column_width_mm: Some(60.0),
                    },
                    ScheduleFieldSpec {
                        key: "Fire Rating".into(),
                        heading: "Fire Rating".into(),
                        aggregate: ScheduleAggregate::None,
                        hidden: false,
                        column_width_mm: Some(30.0),
                    },
                    ScheduleFieldSpec {
                        key: "Count".into(),
                        heading: "Qty".into(),
                        aggregate: ScheduleAggregate::Count,
                        hidden: false,
                        column_width_mm: Some(15.0),
                    },
                    ScheduleFieldSpec {
                        key: "Length_m".into(),
                        heading: "Total Width (m)".into(),
                        aggregate: ScheduleAggregate::Sum,
                        hidden: false,
                        column_width_mm: Some(25.0),
                    },
                ],
                filters: Vec::new(),
                sort_by: vec![ScheduleSortSpec {
                    field_key: "FamilyAndType".into(),
                    ascending: true,
                    show_header: false,
                    show_footer: false,
                    blank_line: false,
                }],
                itemize_every_instance: false,
                show_grand_totals: true,
                phase_id: Some(302),
                partition_id: None,
            })
            .unwrap();

            // 2. Itemized Room Schedule filtered by Area_m2 > 10
            w.add_schedule(ScheduleSpec {
                id: 1102,
                name: "Room Schedule".into(),
                target_category: CategoryId::Room,
                fields: vec![
                    ScheduleFieldSpec {
                        key: "RoomNumber".into(),
                        heading: "Number".into(),
                        aggregate: ScheduleAggregate::None,
                        hidden: false,
                        column_width_mm: None,
                    },
                    ScheduleFieldSpec {
                        key: "RoomName".into(),
                        heading: "Name".into(),
                        aggregate: ScheduleAggregate::None,
                        hidden: false,
                        column_width_mm: None,
                    },
                    ScheduleFieldSpec {
                        key: "Area_m2".into(),
                        heading: "Area (m2)".into(),
                        aggregate: ScheduleAggregate::Sum,
                        hidden: false,
                        column_width_mm: None,
                    },
                ],
                filters: vec![ScheduleFilterSpec { field_key: "Area_m2".into(), op: ScheduleFilterOp::GreaterThan, value: "10".into() }],
                sort_by: vec![ScheduleSortSpec {
                    field_key: "RoomNumber".into(),
                    ascending: true,
                    show_header: false,
                    show_footer: false,
                    blank_line: false,
                }],
                itemize_every_instance: true,
                show_grand_totals: true,
                phase_id: None,
                partition_id: Some(22),
            })
            .unwrap();

            // 3. Annotation Tags (DoorTag with AttachedEnd, RoomTag without leader, FurnitureTag with FreeEnd)
            w.add_annotation_tag(AnnotationTagSpec {
                id: 1201,
                view_id: 501,
                host_element_id: 801,
                tag_category: CategoryId::DoorTag,
                head_position_m: [2.0, -0.5, 0.0],
                orientation: TagOrientation::Horizontal,
                has_leader: true,
                leader_style: TagLeaderStyle::AttachedEnd,
                leader_elbow_m: Some([2.0, -0.2, 0.0]),
                leader_end_m: None,
                label_text: "D-101".into(),
                partition_id: None,
            })
            .unwrap()
            .add_annotation_tag(AnnotationTagSpec {
                id: 1202,
                view_id: 501,
                host_element_id: 901,
                tag_category: CategoryId::RoomTag,
                head_position_m: [2.0, 2.7, 0.0],
                orientation: TagOrientation::Horizontal,
                has_leader: false,
                leader_style: TagLeaderStyle::AttachedEnd,
                leader_elbow_m: None,
                leader_end_m: None,
                label_text: "101 Lobby".into(),
                partition_id: None,
            })
            .unwrap()
            .add_annotation_tag(AnnotationTagSpec {
                id: 1203,
                view_id: 501,
                host_element_id: 1002,
                tag_category: CategoryId::FurnitureTag,
                head_position_m: [3.2, 2.4, 0.0],
                orientation: TagOrientation::Model,
                has_leader: true,
                leader_style: TagLeaderStyle::FreeEnd,
                leader_elbow_m: Some([2.8, 2.4, 0.0]),
                leader_end_m: Some([2.6, 2.4, 0.0]),
                label_text: "F-01".into(),
                partition_id: None,
            })
            .unwrap();

            // 4. Dimensions: 3-grid 2-segment Aligned chain with EQ + SpotElevation
            let chain_dim = DimensionSpec {
                id: 1301,
                view_id: 501,
                kind: DimensionKind::Aligned,
                dimension_line_origin_m: [0.0, 10.8, 0.0],
                dimension_line_dir: [1.0, 0.0, 0.0],
                references: vec![
                    DimensionReferenceSpec { element_id: 401, point_m: [0.0, 10.0, 0.0] },
                    DimensionReferenceSpec { element_id: 402, point_m: [4.0, 10.0, 0.0] },
                    DimensionReferenceSpec { element_id: 403, point_m: [8.0, 10.0, 0.0] },
                ],
                segments: vec![
                    DimensionSegmentSpec {
                        value_override: None,
                        prefix: "".into(),
                        suffix: " m".into(),
                        above: "BAY 1".into(),
                        below: "".into(),
                        equality_display: true,
                    },
                    DimensionSegmentSpec {
                        value_override: None,
                        prefix: "".into(),
                        suffix: " m".into(),
                        above: "BAY 2".into(),
                        below: "".into(),
                        equality_display: true,
                    },
                ],
                measured_values: vec![4.0, 4.0],
                locked: true,
                partition_id: None,
            };
            let computed = DimensionSpec::compute_chain_distances_m(&chain_dim.references, chain_dim.dimension_line_dir).unwrap();
            assert_eq!(computed.len(), 2);
            assert!((computed[0] - 4.0).abs() < 1e-9 && (computed[1] - 4.0).abs() < 1e-9);
            w.add_dimension(chain_dim)
                .unwrap()
                .add_dimension(DimensionSpec {
                    id: 1302,
                    view_id: 501,
                    kind: DimensionKind::SpotElevation,
                    dimension_line_origin_m: [2.0, 2.0, 0.0],
                    dimension_line_dir: [1.0, 0.0, 0.0],
                    references: vec![DimensionReferenceSpec { element_id: 100, point_m: [2.0, 2.0, 0.0] }],
                    segments: vec![DimensionSegmentSpec {
                        value_override: Some("+0.000".into()),
                        prefix: "FFL ".into(),
                        suffix: "".into(),
                        above: "".into(),
                        below: "".into(),
                        equality_display: false,
                    }],
                    measured_values: vec![0.0],
                    locked: false,
                    partition_id: None,
                })
                .unwrap();

            // Verify live schedule evaluation before serialization
            let door_eval = w.evaluate_schedule(1101).unwrap();
            assert_eq!(door_eval.headers, vec!["Type", "Fire Rating", "Qty", "Total Width (m)"]);
            assert_eq!(door_eval.rows.len(), 2);
            assert_eq!(door_eval.rows[0], vec!["Double-Glass: 1800 x 2100mm", "90 min", "1", "1.800"]);
            assert_eq!(door_eval.rows[1], vec!["Single-Flush: 900 x 2100mm", "60 min", "2", "1.800"]);
            let totals = door_eval.grand_totals.as_ref().unwrap();
            assert_eq!(totals[2], "3");
            assert_eq!(totals[3], "3.600");
            let csv = door_eval.to_csv();
            assert!(csv.contains("Type,Fire Rating,Qty,Total Width (m)"));
            assert!(csv.contains("Grand Total (3),,3,3.600"));
            let md = door_eval.to_markdown();
            assert!(md.contains("| Type | Fire Rating | Qty | Total Width (m) |"));

            let room_eval = w.evaluate_schedule(1102).unwrap();
            assert_eq!(room_eval.rows.len(), 2);
            assert_eq!(room_eval.rows[0][0], "101");
            assert_eq!(room_eval.rows[0][1], "Lobby");
            assert_eq!(room_eval.rows[1][0], "102");
            assert_eq!(room_eval.grand_totals.as_ref().unwrap()[2], "40.000");

            // Serialize & round-trip through bimcraft-rvt + RCAS decoder
            let expected_cat = w.annotation_schedule_catalog().unwrap();
            let bytes = w.to_bytes().unwrap();

            let mut rvt = Revit::from_bytes(bytes.clone(), Limits::default()).unwrap();
            let inv = rvt.inventory().unwrap();
            let count_cat = |cat: CategoryId| inv.elements.iter().filter(|r| r.category == cat.as_i64()).count();
            assert!(count_cat(CategoryId::Schedule) >= 2);
            assert!(count_cat(CategoryId::DoorTag) >= 1);
            assert!(count_cat(CategoryId::RoomTag) >= 1);
            assert!(count_cat(CategoryId::FurnitureTag) >= 1);
            assert!(count_cat(CategoryId::Dimension) >= 2);

            let mut cfb_doc = cfb::CompoundFile::open(Cursor::new(&bytes)).unwrap();
            let mut paged_buf = Vec::new();
            std::io::Read::read_to_end(&mut cfb_doc.open_stream("/Global/AnnotationScheduleCatalog").unwrap(), &mut paged_buf).unwrap();
            let decoded_cat = decode_annotation_schedule_catalog(&unpage_cfb_stream(&paged_buf).unwrap()).unwrap();
            assert_eq!(decoded_cat, expected_cat);

            let report = bimcraft_rvt::import(&bytes, &format!("Phase9_{release}.rvt")).unwrap();
            assert!(!report.model.levels().is_empty());
        }
    }

    #[test]
    fn phase9_negative_and_adversarial_validation_tests() {
        let mut w = RvtWriter::new_project(2025, "C:\\Projects\\Phase9Neg.rvt");
        w.add_level(LevelSpec::from_meters(100, "Level 1", 0.0).unwrap())
            .add_view(ViewSpec {
                id: 501,
                name: "Plan".into(),
                kind: ViewKind::FloorPlan,
                discipline: ViewDiscipline::Architectural,
                level_id: Some(100),
                scale: 100,
                crop_box_m: None,
                phase_id: None,
            })
            .unwrap()
            .add_element(ElementSpec {
                id: 701,
                category: CategoryId::Wall,
                placed: true,
                bbox: FeetBox::from_meters([0.0, 0.0, 0.0], [5.0, 0.2, 3.0]).unwrap(),
                refs: vec![100],
            });

        // 1. Incompatible tag category (DoorTag on a Wall)
        let mut bad_tag = w.clone();
        bad_tag
            .add_annotation_tag(AnnotationTagSpec {
                id: 1201,
                view_id: 501,
                host_element_id: 701,
                tag_category: CategoryId::DoorTag,
                head_position_m: [1.0, 0.0, 0.0],
                orientation: TagOrientation::Horizontal,
                has_leader: false,
                leader_style: TagLeaderStyle::AttachedEnd,
                leader_elbow_m: None,
                leader_end_m: None,
                label_text: "D1".into(),
                partition_id: None,
            })
            .unwrap();
        assert!(bad_tag.validate().is_err());

        // 2. FreeEnd missing leader_end_m
        assert!(
            AnnotationTagSpec {
                id: 1202,
                view_id: 501,
                host_element_id: 701,
                tag_category: CategoryId::WallTag,
                head_position_m: [1.0, 0.0, 0.0],
                orientation: TagOrientation::Horizontal,
                has_leader: true,
                leader_style: TagLeaderStyle::FreeEnd,
                leader_elbow_m: None,
                leader_end_m: None,
                label_text: "W1".into(),
                partition_id: None,
            }
            .validate()
            .is_err()
        );

        // 3. has_leader == false with leader_elbow_m
        assert!(
            AnnotationTagSpec {
                id: 1203,
                view_id: 501,
                host_element_id: 701,
                tag_category: CategoryId::WallTag,
                head_position_m: [1.0, 0.0, 0.0],
                orientation: TagOrientation::Horizontal,
                has_leader: false,
                leader_style: TagLeaderStyle::AttachedEnd,
                leader_elbow_m: Some([0.5, 0.0, 0.0]),
                leader_end_m: None,
                label_text: "W1".into(),
                partition_id: None,
            }
            .validate()
            .is_err()
        );

        // 4. Non-unit dimension_line_dir
        assert!(
            DimensionSpec {
                id: 1301,
                view_id: 501,
                kind: DimensionKind::Aligned,
                dimension_line_origin_m: [0.0, 0.0, 0.0],
                dimension_line_dir: [2.0, 0.0, 0.0],
                references: vec![
                    DimensionReferenceSpec { element_id: 701, point_m: [0.0, 0.0, 0.0] },
                    DimensionReferenceSpec { element_id: 701, point_m: [5.0, 0.0, 0.0] },
                ],
                segments: vec![DimensionSegmentSpec {
                    value_override: None,
                    prefix: "".into(),
                    suffix: "".into(),
                    above: "".into(),
                    below: "".into(),
                    equality_display: false,
                }],
                measured_values: vec![5.0],
                locked: false,
                partition_id: None,
            }
            .validate()
            .is_err()
        );

        // 5. Angular dimension out of (0, 360]
        assert!(
            DimensionSpec {
                id: 1302,
                view_id: 501,
                kind: DimensionKind::Angular,
                dimension_line_origin_m: [0.0, 0.0, 0.0],
                dimension_line_dir: [1.0, 0.0, 0.0],
                references: vec![
                    DimensionReferenceSpec { element_id: 701, point_m: [0.0, 0.0, 0.0] },
                    DimensionReferenceSpec { element_id: 701, point_m: [1.0, 1.0, 0.0] },
                ],
                segments: vec![DimensionSegmentSpec {
                    value_override: None,
                    prefix: "".into(),
                    suffix: "".into(),
                    above: "".into(),
                    below: "".into(),
                    equality_display: false,
                }],
                measured_values: vec![400.0],
                locked: false,
                partition_id: None,
            }
            .validate()
            .is_err()
        );

        // 6. Unknown view_id / unknown host / unknown phase_id
        let mut bad_view = w.clone();
        bad_view
            .add_annotation_tag(AnnotationTagSpec {
                id: 1204,
                view_id: 9999,
                host_element_id: 701,
                tag_category: CategoryId::WallTag,
                head_position_m: [1.0, 0.0, 0.0],
                orientation: TagOrientation::Horizontal,
                has_leader: false,
                leader_style: TagLeaderStyle::AttachedEnd,
                leader_elbow_m: None,
                leader_end_m: None,
                label_text: "W1".into(),
                partition_id: None,
            })
            .unwrap();
        assert!(bad_view.validate().is_err());

        // 7. Adversarial RCAS decoder tests: bad magic, bad version, trailing bytes, gzip bomb
        let valid_cat = AnnotationScheduleCatalog { schedules: Vec::new(), tags: Vec::new(), dimensions: Vec::new() };
        let valid_gz = encode_annotation_schedule_catalog(&valid_cat).unwrap();
        assert_eq!(decode_annotation_schedule_catalog(&valid_gz).unwrap(), valid_cat);

        // Bad magic
        let mut bad_magic = b"NOPE".to_vec();
        bad_magic.extend_from_slice(&1u32.to_le_bytes());
        assert!(decode_annotation_schedule_catalog(&gzip(&bad_magic).unwrap()).is_err());

        // Bad version
        let mut bad_ver = b"RCAS".to_vec();
        bad_ver.extend_from_slice(&99u32.to_le_bytes());
        assert!(decode_annotation_schedule_catalog(&gzip(&bad_ver).unwrap()).is_err());

        // Trailing byte
        let mut trailing = b"RCAS".to_vec();
        trailing.extend_from_slice(&1u32.to_le_bytes());
        trailing.extend_from_slice(&0u32.to_le_bytes()); // schedules
        trailing.extend_from_slice(&0u32.to_le_bytes()); // tags
        trailing.extend_from_slice(&0u32.to_le_bytes()); // dimensions
        trailing.push(0xAA);
        assert!(decode_annotation_schedule_catalog(&gzip(&trailing).unwrap()).is_err());

        // Gzip bomb exceeding 16 MiB cap
        let bomb = vec![0u8; MAX_ANNOTATION_SCHEDULE_CATALOG_DECOMPRESSED_BYTES + 1024];
        let bomb_gz = gzip(&bomb).unwrap();
        assert!(decode_annotation_schedule_catalog(&bomb_gz).is_err());

        // 8. partition_id < 21 rejected on Schedule, AnnotationTag, and Dimension
        assert!(
            ScheduleSpec {
                id: 1401,
                name: "BadPart".into(),
                target_category: CategoryId::Wall,
                fields: vec![ScheduleFieldSpec {
                    key: "ElementId".into(),
                    heading: "Id".into(),
                    aggregate: ScheduleAggregate::None,
                    hidden: false,
                    column_width_mm: None,
                }],
                filters: Vec::new(),
                sort_by: Vec::new(),
                itemize_every_instance: true,
                show_grand_totals: false,
                phase_id: None,
                partition_id: Some(20),
            }
            .validate()
            .is_err()
        );
        assert!(
            AnnotationTagSpec {
                id: 1402,
                view_id: 501,
                host_element_id: 701,
                tag_category: CategoryId::WallTag,
                head_position_m: [0.0, 0.0, 0.0],
                orientation: TagOrientation::Horizontal,
                has_leader: false,
                leader_style: TagLeaderStyle::AttachedEnd,
                leader_elbow_m: None,
                leader_end_m: None,
                label_text: "W1".into(),
                partition_id: Some(19),
            }
            .validate()
            .is_err()
        );
        assert!(
            DimensionSpec {
                id: 1403,
                view_id: 501,
                kind: DimensionKind::SpotElevation,
                dimension_line_origin_m: [0.0, 0.0, 0.0],
                dimension_line_dir: [1.0, 0.0, 0.0],
                references: vec![DimensionReferenceSpec { element_id: 701, point_m: [0.0, 0.0, 0.0] }],
                segments: vec![DimensionSegmentSpec {
                    value_override: None,
                    prefix: "".into(),
                    suffix: "".into(),
                    above: "".into(),
                    below: "".into(),
                    equality_display: false,
                }],
                measured_values: vec![-1.25],
                locked: false,
                partition_id: Some(5),
            }
            .validate()
            .is_err()
        );

        // 9. Adversarial RCAS decoder tests: truncated, bad enum/bool/option tags, bad UTF-8, NaN float
        // Truncated header
        assert!(decode_annotation_schedule_catalog(&gzip(b"RCAS\x01\x00").unwrap()).is_err());

        // Helper to build a single-tag RCAS stream for targeted corruption
        let build_tag_rcas = |orient: u8, has_leader: u8, style: u8, elbow_opt: u8, label_bytes: &[u8], head_x: f64| -> Vec<u8> {
            let mut b = b"RCAS".to_vec();
            b.extend_from_slice(&1u32.to_le_bytes()); // version
            b.extend_from_slice(&0u32.to_le_bytes()); // 0 schedules
            b.extend_from_slice(&1u32.to_le_bytes()); // 1 tag
            b.extend_from_slice(&1201u32.to_le_bytes()); // id
            b.extend_from_slice(&501u32.to_le_bytes()); // view_id
            b.extend_from_slice(&701u32.to_le_bytes()); // host_element_id
            b.extend_from_slice(&CategoryId::WallTag.as_i64().to_le_bytes());
            b.extend_from_slice(&head_x.to_le_bytes());
            b.extend_from_slice(&0.0f64.to_le_bytes());
            b.extend_from_slice(&0.0f64.to_le_bytes());
            b.push(orient);
            b.push(has_leader);
            b.push(style);
            b.push(elbow_opt); // leader_elbow_m option tag
            b.push(0); // leader_end_m None
            b.extend_from_slice(&(label_bytes.len() as u32).to_le_bytes());
            b.extend_from_slice(label_bytes);
            b.push(0); // partition_id None
            b.extend_from_slice(&0u32.to_le_bytes()); // 0 dimensions
            b
        };
        assert!(decode_annotation_schedule_catalog(&gzip(&build_tag_rcas(0, 0, 0, 0, b"W1", 1.0)).unwrap()).is_ok());
        // Bad TagOrientation enum tag
        assert!(decode_annotation_schedule_catalog(&gzip(&build_tag_rcas(99, 0, 0, 0, b"W1", 1.0)).unwrap()).is_err());
        // Bad bool tag
        assert!(decode_annotation_schedule_catalog(&gzip(&build_tag_rcas(0, 2, 0, 0, b"W1", 1.0)).unwrap()).is_err());
        // Bad TagLeaderStyle enum tag
        assert!(decode_annotation_schedule_catalog(&gzip(&build_tag_rcas(0, 0, 77, 0, b"W1", 1.0)).unwrap()).is_err());
        // Bad Option tag
        assert!(decode_annotation_schedule_catalog(&gzip(&build_tag_rcas(0, 0, 0, 2, b"W1", 1.0)).unwrap()).is_err());
        // Invalid UTF-8 label bytes
        assert!(decode_annotation_schedule_catalog(&gzip(&build_tag_rcas(0, 0, 0, 0, &[0xff, 0xfe], 1.0)).unwrap()).is_err());
        // NaN float coordinate
        assert!(decode_annotation_schedule_catalog(&gzip(&build_tag_rcas(0, 0, 0, 0, b"W1", f64::NAN)).unwrap()).is_err());

        // Bad ScheduleAggregate & ScheduleFilterOp enum tags
        let build_sched_rcas = |agg: u8, flt_op: u8| -> Vec<u8> {
            let mut b = b"RCAS".to_vec();
            b.extend_from_slice(&1u32.to_le_bytes());
            b.extend_from_slice(&1u32.to_le_bytes()); // 1 schedule
            b.extend_from_slice(&1501u32.to_le_bytes());
            b.extend_from_slice(&1u32.to_le_bytes());
            b.push(b'S');
            b.extend_from_slice(&CategoryId::Wall.as_i64().to_le_bytes());
            b.extend_from_slice(&1u32.to_le_bytes()); // 1 field
            b.extend_from_slice(&9u32.to_le_bytes());
            b.extend_from_slice(b"ElementId");
            b.extend_from_slice(&2u32.to_le_bytes());
            b.extend_from_slice(b"Id");
            b.push(agg);
            b.push(0); // hidden
            b.push(0); // col_width None
            b.extend_from_slice(&1u32.to_le_bytes()); // 1 filter
            b.extend_from_slice(&9u32.to_le_bytes());
            b.extend_from_slice(b"ElementId");
            b.push(flt_op);
            b.extend_from_slice(&1u32.to_le_bytes());
            b.push(b'1');
            b.extend_from_slice(&0u32.to_le_bytes()); // 0 sorts
            b.push(1); // itemize
            b.push(0); // grand_totals
            b.push(0); // phase_id None
            b.push(0); // partition_id None
            b.extend_from_slice(&0u32.to_le_bytes()); // 0 tags
            b.extend_from_slice(&0u32.to_le_bytes()); // 0 dims
            b
        };
        assert!(decode_annotation_schedule_catalog(&gzip(&build_sched_rcas(0, 0)).unwrap()).is_ok());
        assert!(decode_annotation_schedule_catalog(&gzip(&build_sched_rcas(99, 0)).unwrap()).is_err());
        assert!(decode_annotation_schedule_catalog(&gzip(&build_sched_rcas(0, 99)).unwrap()).is_err());
    }

    #[test]
    fn phase9_filter_ops_aggregates_all_dim_kinds_and_csv_md_escaping() {
        let mut w = RvtWriter::new_project(2025, "C:\\Projects\\Phase9Full.rvt");
        w.add_level(LevelSpec::from_meters(100, "Level 1", 0.0).unwrap())
            .add_view(ViewSpec {
                id: 501,
                name: "Plan".into(),
                kind: ViewKind::FloorPlan,
                discipline: ViewDiscipline::Architectural,
                level_id: Some(100),
                scale: 100,
                crop_box_m: None,
                phase_id: None,
            })
            .unwrap()
            .add_element(ElementSpec {
                id: 701,
                category: CategoryId::Room,
                placed: true,
                bbox: FeetBox::from_meters([0.0, 0.0, 0.0], [2.0, 5.0, 3.0]).unwrap(), // 10 m2
                refs: vec![100],
            })
            .add_room_identity(701, "101", "A, \"Main\" | Hall")
            .add_element(ElementSpec {
                id: 702,
                category: CategoryId::Room,
                placed: true,
                bbox: FeetBox::from_meters([2.0, 0.0, 0.0], [6.0, 5.0, 3.0]).unwrap(), // 20 m2
                refs: vec![100],
            })
            .add_room_identity(702, "102", "=SUM(A1:A2)")
            .add_element(ElementSpec {
                id: 703,
                category: CategoryId::Room,
                placed: true,
                bbox: FeetBox::from_meters([6.0, 0.0, 0.0], [12.0, 5.0, 3.0]).unwrap(), // 30 m2
                refs: vec![100],
            })
            .add_room_identity(703, "103", "Storage")
            .add_parameter(ParameterEntry {
                element_id: 701,
                name: "Zone".into(),
                group: ParameterGroup::IdentityData,
                value: ParameterValue::Text("North".into()),
                is_shared: false,
                shared_guid: None,
            })
            .add_parameter(ParameterEntry {
                element_id: 702,
                name: "Zone".into(),
                group: ParameterGroup::IdentityData,
                value: ParameterValue::Text("North".into()),
                is_shared: false,
                shared_guid: None,
            });
        // Note: 703 intentionally has NO "Zone" parameter (blank cell)

        // 1. Numeric Equals ("10" == "10.000"), NotEquals, Contains, LessThan, GreaterOrEqual, LessOrEqual, blank-cell guard
        let make_sched = |id: u32, name: &str, filters: Vec<ScheduleFilterSpec>| ScheduleSpec {
            id,
            name: name.into(),
            target_category: CategoryId::Room,
            fields: vec![
                ScheduleFieldSpec {
                    key: "ElementId".into(),
                    heading: "Id".into(),
                    aggregate: ScheduleAggregate::None,
                    hidden: true,
                    column_width_mm: None,
                },
                ScheduleFieldSpec {
                    key: "Area_m2".into(),
                    heading: "Area".into(),
                    aggregate: ScheduleAggregate::Sum,
                    hidden: false,
                    column_width_mm: None,
                },
                ScheduleFieldSpec {
                    key: "Zone".into(),
                    heading: "Zone".into(),
                    aggregate: ScheduleAggregate::None,
                    hidden: false,
                    column_width_mm: None,
                },
                ScheduleFieldSpec {
                    key: "RoomName".into(),
                    heading: "Name".into(),
                    aggregate: ScheduleAggregate::None,
                    hidden: false,
                    column_width_mm: None,
                },
            ],
            filters,
            sort_by: vec![ScheduleSortSpec {
                field_key: "Area_m2".into(),
                ascending: true,
                show_header: false,
                show_footer: false,
                blank_line: false,
            }],
            itemize_every_instance: true,
            show_grand_totals: true,
            phase_id: None,
            partition_id: None,
        };

        w.add_schedule(make_sched(
            2001,
            "Eq10",
            vec![ScheduleFilterSpec { field_key: "Area_m2".into(), op: ScheduleFilterOp::Equals, value: "10".into() }],
        ))
        .unwrap();
        w.add_schedule(make_sched(
            2002,
            "Neq10",
            vec![ScheduleFilterSpec { field_key: "Area_m2".into(), op: ScheduleFilterOp::NotEquals, value: "10".into() }],
        ))
        .unwrap();
        w.add_schedule(make_sched(
            2003,
            "Contains",
            vec![ScheduleFilterSpec { field_key: "RoomName".into(), op: ScheduleFilterOp::Contains, value: "hall".into() }],
        ))
        .unwrap();
        w.add_schedule(make_sched(
            2004,
            "Gte20",
            vec![ScheduleFilterSpec { field_key: "Area_m2".into(), op: ScheduleFilterOp::GreaterOrEqual, value: "20".into() }],
        ))
        .unwrap();
        w.add_schedule(make_sched(
            2005,
            "Lte20",
            vec![ScheduleFilterSpec { field_key: "Area_m2".into(), op: ScheduleFilterOp::LessOrEqual, value: "20".into() }],
        ))
        .unwrap();
        w.add_schedule(make_sched(
            2006,
            "BlankLt",
            vec![ScheduleFilterSpec { field_key: "Zone".into(), op: ScheduleFilterOp::LessThan, value: "Z".into() }],
        ))
        .unwrap();
        w.add_schedule(make_sched(
            2007,
            "EmptySched",
            vec![ScheduleFilterSpec { field_key: "Area_m2".into(), op: ScheduleFilterOp::GreaterThan, value: "999".into() }],
        ))
        .unwrap();

        assert_eq!(w.evaluate_schedule(2001).unwrap().matched_element_count, 1);
        assert_eq!(w.evaluate_schedule(2002).unwrap().matched_element_count, 2);
        assert_eq!(w.evaluate_schedule(2003).unwrap().matched_element_count, 1);
        assert_eq!(w.evaluate_schedule(2004).unwrap().matched_element_count, 2);
        assert_eq!(w.evaluate_schedule(2005).unwrap().matched_element_count, 2);
        // Blank "Zone" on room 703 MUST NOT match `Zone < "Z"`
        assert_eq!(w.evaluate_schedule(2006).unwrap().matched_element_count, 2);

        // First visible col is aggregated (`Area`), so `"Grand Total (N)"` must land in col 1 (`Zone`)!
        let eq_eval = w.evaluate_schedule(2001).unwrap();
        let eq_tot = eq_eval.grand_totals.as_ref().unwrap();
        assert_eq!(eq_tot[0], "10.000");
        assert_eq!(eq_tot[1], "Grand Total (1)");

        // Empty schedule: Sum returns "" (not "0")
        let empty_eval = w.evaluate_schedule(2007).unwrap();
        assert_eq!(empty_eval.matched_element_count, 0);
        assert_eq!(empty_eval.grand_totals.as_ref().unwrap()[0], "");
        assert_eq!(empty_eval.grand_totals.as_ref().unwrap()[1], "Grand Total (0)");

        // 2. Hidden field excluded from grouping + Min & Max aggregates + CSV formula guard + Markdown pipe escaping
        w.add_schedule(ScheduleSpec {
            id: 2008,
            name: "Grouped | MinMax".into(),
            target_category: CategoryId::Room,
            fields: vec![
                ScheduleFieldSpec {
                    key: "ElementId".into(),
                    heading: "Id".into(),
                    aggregate: ScheduleAggregate::None,
                    hidden: true,
                    column_width_mm: None,
                },
                ScheduleFieldSpec {
                    key: "Zone".into(),
                    heading: "Zone".into(),
                    aggregate: ScheduleAggregate::None,
                    hidden: false,
                    column_width_mm: None,
                },
                ScheduleFieldSpec {
                    key: "Area_m2".into(),
                    heading: "Min Area".into(),
                    aggregate: ScheduleAggregate::Min,
                    hidden: false,
                    column_width_mm: None,
                },
                ScheduleFieldSpec {
                    key: "Length_m".into(),
                    heading: "Max Len".into(),
                    aggregate: ScheduleAggregate::Max,
                    hidden: false,
                    column_width_mm: None,
                },
            ],
            filters: vec![ScheduleFilterSpec { field_key: "Zone".into(), op: ScheduleFilterOp::Equals, value: "North".into() }],
            sort_by: Vec::new(),
            itemize_every_instance: false,
            show_grand_totals: true,
            phase_id: None,
            partition_id: None,
        })
        .unwrap();
        let grp_eval = w.evaluate_schedule(2008).unwrap();
        // Both North rooms collapse into 1 row even though hidden ElementId differs!
        assert_eq!(grp_eval.rows.len(), 1);
        assert_eq!(grp_eval.rows[0], vec!["North", "10.000", "5.000"]);

        // CSV quoting + formula injection neutralization + Markdown pipe escaping
        let all_eval = w.evaluate_schedule(2005).unwrap();
        let csv = all_eval.to_csv();
        assert!(csv.contains("\"A, \"\"Main\"\" | Hall\""));
        assert!(csv.contains("'=SUM(A1:A2)"));
        let md = all_eval.to_markdown();
        assert!(md.contains("A, \"Main\" \\| Hall"));

        // 3. All 7 DimensionKind variants (Aligned, Linear, Angular, Radial, Diameter, ArcLength, negative SpotElevation)
        let mk_seg = || DimensionSegmentSpec {
            value_override: None,
            prefix: "".into(),
            suffix: "".into(),
            above: "".into(),
            below: "".into(),
            equality_display: false,
        };
        let two_refs = vec![
            DimensionReferenceSpec { element_id: 701, point_m: [0.0, 0.0, 0.0] },
            DimensionReferenceSpec { element_id: 702, point_m: [2.0, 0.0, 0.0] },
        ];
        let one_ref = vec![DimensionReferenceSpec { element_id: 701, point_m: [0.0, 0.0, 0.0] }];
        for (id, kind, refs, val) in [
            (2101, DimensionKind::Aligned, two_refs.clone(), 2.0),
            (2102, DimensionKind::Linear, two_refs.clone(), 2.0),
            (2103, DimensionKind::Angular, two_refs.clone(), 90.0),
            (2104, DimensionKind::Radial, one_ref.clone(), 1.5),
            (2105, DimensionKind::Diameter, one_ref.clone(), 3.0),
            (2106, DimensionKind::ArcLength, two_refs.clone(), 2.5),
            (2107, DimensionKind::SpotElevation, one_ref.clone(), -1.25),
        ] {
            w.add_dimension(DimensionSpec {
                id,
                view_id: 501,
                kind,
                dimension_line_origin_m: [0.0, 0.0, 0.0],
                dimension_line_dir: [1.0, 0.0, 0.0],
                references: refs,
                segments: vec![mk_seg()],
                measured_values: vec![val],
                locked: false,
                partition_id: None,
            })
            .unwrap();
        }
        let bytes = w.to_bytes().unwrap();
        let mut cfb_doc = cfb::CompoundFile::open(Cursor::new(&bytes)).unwrap();
        let mut paged_buf = Vec::new();
        std::io::Read::read_to_end(&mut cfb_doc.open_stream("/Global/AnnotationScheduleCatalog").unwrap(), &mut paged_buf).unwrap();
        let decoded = decode_annotation_schedule_catalog(&unpage_cfb_stream(&paged_buf).unwrap()).unwrap();
        assert_eq!(decoded.dimensions.len(), 7);
        assert_eq!(decoded.dimensions[6].measured_values, vec![-1.25]);
    }

    #[test]
    fn phase10_rebar_topo_pad_design_options_coords_and_links_cross_release_roundtrip() {
        for release in [2023u32, 2024, 2025, 2026] {
            let mut w = RvtWriter::new_project(release, format!("C:\\Projects\\Phase10_{release}.rvt"));
            w.add_level(LevelSpec { id: 101, name: "Level 1".into(), elevation_feet: 0.0, building_story: true });
            w.add_material(MaterialSpec { id: 201, name: "Steel ASTM A615".into(), rgb: Some([120, 120, 128]), transparency: 0.0 });
            w.add_material(MaterialSpec { id: 202, name: "Site Earth".into(), rgb: Some([130, 105, 78]), transparency: 0.0 });
            w.add_phase(PhaseSpec { id: 301, name: "Existing".into(), description: String::new() }).unwrap();
            w.add_phase(PhaseSpec { id: 302, name: "New Construction".into(), description: String::new() }).unwrap();
            w.add_type(TypeSpec { id: 401, category: CategoryId::StructuralFoundation });
            w.add_element(ElementSpec {
                id: 501,
                category: CategoryId::StructuralFoundation,
                placed: true,
                bbox: FeetBox::from_meters([0.0, 0.0, -1.0], [4.0, 4.0, 0.0]).unwrap(),
                refs: vec![101, 401],
            });
            // Two alternative lobby walls in Design Option Set 901
            w.add_element(ElementSpec {
                id: 502,
                category: CategoryId::Wall,
                placed: true,
                bbox: FeetBox::from_meters([0.0, 0.0, 0.0], [6.0, 0.25, 3.0]).unwrap(),
                refs: vec![101],
            });
            w.add_element(ElementSpec {
                id: 503,
                category: CategoryId::Wall,
                placed: true,
                bbox: FeetBox::from_meters([0.0, 2.0, 0.0], [6.0, 2.25, 3.0]).unwrap(),
                refs: vec![101],
            });

            // 1. Structural Rebar
            let bt = RebarBarTypeSpec {
                id: 601,
                name: "#5 (16M)".into(),
                grade: "ASTM A615 Gr 60".into(),
                bar_diameter_mm: 16.0,
                standard_bend_diameter_mm: 96.0,
                standard_hook_bend_diameter_mm: 96.0,
                material_id: Some(201),
            };
            let rb = RebarSpec {
                id: 602,
                bar_type_id: 601,
                host_element_id: 501,
                centerline_pts_m: vec![[0.1, 0.1, -0.5], [3.9, 0.1, -0.5]],
                distribution_dir: [0.0, 1.0, 0.0],
                array_length_m: 3.8,
                layout: RebarLayoutRule::MaximumSpacing { spacing_mm: 200.0 },
                start_hook: Some(RebarHookSpec { angle_deg: 90.0, extension_mm: 200.0 }),
                end_hook: Some(RebarHookSpec { angle_deg: 90.0, extension_mm: 200.0 }),
                cover_mm: 75.0,
                partition_id: Some(22),
            };
            assert_eq!(rb.bar_count(), 20); // ceil(3800/200) + 1 = 20
            assert!((rb.single_bar_length_m() - 4.2).abs() < 1e-9);
            assert!((rb.total_length_m() - 84.0).abs() < 1e-9);
            let expected_mass = 84.0 * std::f64::consts::PI * 0.008 * 0.008 * 7850.0;
            assert!((rb.total_steel_mass_kg(16.0) - expected_mass).abs() < 1e-6);

            w.add_rebar_bar_type(bt);
            w.add_rebar(rb.clone());
            w.assign_element_phase(602, 302, None).unwrap();

            // 2. Site Toposurface (auto-triangulated tilted plane z = 0.1 * x) + Building Pad
            let topo = ToposurfaceSpec {
                id: 701,
                name: "Brooklyn Lot Survey".into(),
                points_m: vec![[0.0, 0.0, 0.0], [20.0, 0.0, 2.0], [20.0, 20.0, 2.0], [0.0, 20.0, 0.0], [10.0, 10.0, 1.0]],
                triangles: Vec::new(), // triggers Bowyer-Watson Delaunay
                material_id: Some(202),
                partition_id: Some(21),
            };
            let tris = topo.compute_triangles().unwrap();
            assert_eq!(tris.len(), 4);
            assert!((topo.projected_area_m2().unwrap() - 400.0).abs() < 1e-6);
            assert!((topo.surface_area_m2().unwrap() - 400.0 * (1.01_f64).sqrt()).abs() < 1e-6);
            assert!((topo.sample_elevation_m(10.0, 5.0).unwrap() - 1.0).abs() < 1e-6);
            assert!(topo.sample_elevation_m(-5.0, 5.0).is_none());

            // Explicit triangles + UTM-scale Bowyer-Watson scale-invariance check
            let explicit_topo = ToposurfaceSpec {
                id: 703,
                name: "Explicit TIN".into(),
                points_m: vec![[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [10.0, 10.0, 0.0], [0.0, 10.0, 0.0]],
                triangles: vec![[0, 1, 2], [0, 2, 3]],
                material_id: None,
                partition_id: None,
            };
            assert_eq!(explicit_topo.compute_triangles().unwrap(), vec![[0, 1, 2], [0, 2, 3]]);
            assert!((explicit_topo.surface_area_m2().unwrap() - 100.0).abs() < 1e-9);

            let utm_topo = ToposurfaceSpec {
                id: 704,
                name: "UTM Survey".into(),
                points_m: vec![
                    [300_000.0, 4_500_000.0, 10.0],
                    [300_020.0, 4_500_000.0, 12.0],
                    [300_020.0, 4_500_020.0, 12.0],
                    [300_000.0, 4_500_020.0, 10.0],
                    [300_010.0, 4_500_010.0, 11.0],
                ],
                triangles: Vec::new(),
                material_id: None,
                partition_id: None,
            };
            assert_eq!(utm_topo.compute_triangles().unwrap().len(), 4);
            assert!((utm_topo.sample_elevation_m(300_010.0, 4_500_005.0).unwrap() - 11.0).abs() < 1e-6);

            // Verify all RebarLayoutRule variants + exact-multiple float-epsilon behavior (0.3m / 100mm = 4 bars, not 5)
            let rb_single = RebarSpec { layout: RebarLayoutRule::Single, array_length_m: 0.0, ..rb.clone() };
            assert_eq!(rb_single.bar_count(), 1);
            assert_eq!(rb_single.effective_span_m(), 0.0);
            let rb_fixed = RebarSpec { layout: RebarLayoutRule::FixedNumber { count: 5 }, ..rb.clone() };
            assert_eq!(rb_fixed.bar_count(), 5);
            let rb_nws = RebarSpec { layout: RebarLayoutRule::NumberWithSpacing { count: 4, spacing_mm: 250.0 }, ..rb.clone() };
            assert_eq!(rb_nws.bar_count(), 4);
            assert!((rb_nws.effective_span_m() - 0.75).abs() < 1e-9);
            let rb_eps = RebarSpec { array_length_m: 0.3, layout: RebarLayoutRule::MaximumSpacing { spacing_mm: 100.0 }, ..rb.clone() };
            assert_eq!(rb_eps.bar_count(), 4);

            let pad = BuildingPadSpec {
                id: 702,
                name: "Main Building Pad".into(),
                toposurface_id: 701,
                level_id: 101,
                elevation_offset_m: 1.0,
                thickness_m: 0.5, // underside at z = 0.5 m
                boundary_xy_m: vec![[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0]],
                material_id: Some(202),
                partition_id: Some(21),
            };
            // On x in [0, 10], topo z = 0.1*x in [0, 1]; underside = 0.5 -> half cut (x in [5,10], avg dz 0.25 -> 12.5 m3),
            // half fill (x in [0,5], avg dz 0.25 -> 12.5 m3).
            let (cut_m3, fill_m3) = compute_pad_cut_fill_m3(&topo, &pad, 0.0).unwrap();
            assert!((cut_m3 - 12.5).abs() < 0.25, "cut={cut_m3}");
            assert!((fill_m3 - 12.5).abs() < 0.25, "fill={fill_m3}");

            w.add_toposurface(topo);
            w.add_building_pad(pad);

            // 3. Design Options
            w.add_design_option_set(DesignOptionSetSpec { id: 801, name: "Lobby Layout".into() });
            w.add_design_option(DesignOptionSpec { id: 802, set_id: 801, name: "Option A (Primary)".into(), is_primary: true });
            w.add_design_option(DesignOptionSpec { id: 803, set_id: 801, name: "Option B (Atrium)".into(), is_primary: false });
            w.assign_element_design_option(ElementDesignOptionSpec { element_id: 502, design_option_id: 802 });
            w.assign_element_design_option(ElementDesignOptionSpec { element_id: 503, design_option_id: 803 });

            let default_vis = w.elements_visible_for_design_options(&BTreeMap::new()).unwrap();
            assert!(default_vis.contains(&501)); // Main Model
            assert!(default_vis.contains(&502)); // Primary Option A
            assert!(!default_vis.contains(&503)); // Secondary Option B hidden

            let mut opt_b_map = BTreeMap::new();
            opt_b_map.insert(801, 803);
            let opt_b_vis = w.elements_visible_for_design_options(&opt_b_map).unwrap();
            assert!(opt_b_vis.contains(&501));
            assert!(!opt_b_vis.contains(&502));
            assert!(opt_b_vis.contains(&503));

            // 4. Project Coordinates + Shared/Internal inverse round-trip
            let coords = ProjectCoordinatesSpec {
                project_base_point_id: 901,
                survey_point_id: 902,
                project_base_point_m: [10.0, 20.0, 0.0],
                survey_point_m: [0.0, 0.0, 0.0],
                shared_origin_easting_m: 300_000.0,
                shared_origin_northing_m: 4_500_000.0,
                shared_origin_elevation_m: 12.5,
                angle_to_true_north_deg: 30.0,
                crs_epsg: Some(2263),
                site_name: "Brooklyn Survey".into(),
            };
            let sample_int = [12.34, -56.78, 9.5];
            let shared = coords.internal_to_shared_m(sample_int);
            let back = coords.shared_to_internal_m(shared);
            for k in 0..3 {
                assert!((back[k] - sample_int[k]).abs() < 1e-9);
            }
            w.set_project_coordinates(coords);

            // 5. Linked Revit Model
            let link = RvtLinkSpec {
                id: 1001,
                link_type_id: 1002,
                name: "Structural_Core.rvt".into(),
                relative_path: "links/Structural_Core.rvt".into(),
                positioning: LinkPositioning::BySharedCoordinates,
                transform: Transform3D::from_yaw_deg_m([5.0, 10.0, 0.0], 90.0, false).unwrap(),
                local_bounds_m: [0.0, 0.0, 0.0, 10.0, 4.0, 12.0],
                pinned: true,
                room_bounding: true,
                partition_id: Some(23),
            };
            w.add_rvt_link(link);

            let bytes = w.to_bytes().unwrap();

            // Verify bimcraft-rvt opens the container cleanly and sees the rebar + site + link categories
            let mut revit = Revit::from_bytes(bytes.clone(), Limits::default()).unwrap();
            let inv = revit.inventory().unwrap();
            let inv_ids: BTreeSet<u32> = inv.elements.iter().map(|e| e.id).collect();
            for expected_id in [602u32, 701, 702, 901, 902, 1001] {
                assert!(inv_ids.contains(&expected_id), "release {release}: missing element id {expected_id}");
            }
            assert!(
                inv.elements.iter().any(|e| e.id == 602 && e.category == CategoryId::Rebar.as_i64()),
                "release {release}: rebar category mismatch"
            );

            // Verify lossless /Global/SiteRebarLinkCatalog (RCSR v1) round-trip
            let mut cfb_doc = cfb::CompoundFile::open(Cursor::new(&bytes)).unwrap();
            let mut paged_buf = Vec::new();
            std::io::Read::read_to_end(&mut cfb_doc.open_stream("/Global/SiteRebarLinkCatalog").unwrap(), &mut paged_buf).unwrap();
            let decoded = decode_site_rebar_link_catalog(&unpage_cfb_stream(&paged_buf).unwrap()).unwrap();
            assert_eq!(decoded, w.site_rebar_link_catalog().unwrap());
        }
    }

    #[test]
    fn phase10_negative_and_adversarial_rcsr_validation_tests() {
        // 1. Rebar negative checks: bad host category, non-unit distribution_dir, zero array_length for FixedNumber, partition_id < 21
        let mut w = RvtWriter::new_project(2025, "C:\\Projects\\Neg10.rvt");
        w.add_level(LevelSpec { id: 101, name: "L1".into(), elevation_feet: 0.0, building_story: true });
        w.add_element(ElementSpec {
            id: 501,
            category: CategoryId::Room, // NOT rebar-hostable
            placed: true,
            bbox: FeetBox::from_meters([0.0, 0.0, 0.0], [4.0, 4.0, 3.0]).unwrap(),
            refs: vec![101],
        });
        w.add_rebar_bar_type(RebarBarTypeSpec {
            id: 601,
            name: "#4".into(),
            grade: "Gr 60".into(),
            bar_diameter_mm: 12.7,
            standard_bend_diameter_mm: 76.2,
            standard_hook_bend_diameter_mm: 76.2,
            material_id: None,
        });
        let base_rebar = RebarSpec {
            id: 602,
            bar_type_id: 601,
            host_element_id: 501,
            centerline_pts_m: vec![[0.0, 0.0, 0.0], [2.0, 0.0, 0.0]],
            distribution_dir: [0.0, 1.0, 0.0],
            array_length_m: 1.0,
            layout: RebarLayoutRule::FixedNumber { count: 4 },
            start_hook: None,
            end_hook: None,
            cover_mm: 40.0,
            partition_id: None,
        };
        assert!(RebarSpec { distribution_dir: [0.0, 2.0, 0.0], ..base_rebar.clone() }.validate().is_err());
        assert!(RebarSpec { array_length_m: 0.0, ..base_rebar.clone() }.validate().is_err());
        assert!(RebarSpec { partition_id: Some(20), ..base_rebar.clone() }.validate().is_err());
        w.add_rebar(base_rebar);
        assert!(w.to_bytes().is_err(), "Room must not host Rebar");

        // 2. Toposurface collinear points rejected; BuildingPad self-intersecting bowtie rejected
        let collinear_topo = ToposurfaceSpec {
            id: 701,
            name: "Collinear".into(),
            points_m: vec![[0.0, 0.0, 0.0], [5.0, 0.0, 1.0], [10.0, 0.0, 2.0]],
            triangles: Vec::new(),
            material_id: None,
            partition_id: None,
        };
        assert!(collinear_topo.validate().is_err());

        let bowtie_pad = BuildingPadSpec {
            id: 702,
            name: "Bowtie".into(),
            toposurface_id: 701,
            level_id: 101,
            elevation_offset_m: 0.0,
            thickness_m: 0.3,
            boundary_xy_m: vec![[0.0, 0.0], [4.0, 4.0], [4.0, 0.0], [0.0, 4.0]],
            material_id: None,
            partition_id: None,
        };
        assert!(bowtie_pad.validate().is_err());

        // 3. Design Option Set with empty options, 0 primaries, or 2 primaries rejected; invalid active_options rejected
        let empty_set = SiteRebarLinkCatalog {
            design_option_sets: vec![DesignOptionSetSpec { id: 801, name: "EmptySet".into() }],
            ..Default::default()
        };
        assert!(validate_site_rebar_link_catalog(&empty_set).is_err());

        let zero_primaries = SiteRebarLinkCatalog {
            design_option_sets: vec![DesignOptionSetSpec { id: 801, name: "Facade".into() }],
            design_options: vec![DesignOptionSpec { id: 802, set_id: 801, name: "A".into(), is_primary: false }],
            ..Default::default()
        };
        assert!(validate_site_rebar_link_catalog(&zero_primaries).is_err());

        let two_primaries = SiteRebarLinkCatalog {
            design_option_sets: vec![DesignOptionSetSpec { id: 801, name: "Facade".into() }],
            design_options: vec![
                DesignOptionSpec { id: 802, set_id: 801, name: "A".into(), is_primary: true },
                DesignOptionSpec { id: 803, set_id: 801, name: "B".into(), is_primary: true },
            ],
            ..Default::default()
        };
        assert!(validate_site_rebar_link_catalog(&two_primaries).is_err());

        let mut bad_vis_map = BTreeMap::new();
        bad_vis_map.insert(801, 999);
        assert!(w.elements_visible_for_design_options(&bad_vis_map).is_err());

        // 4. RvtLink path traversal (`../`), dot segment (`./`), URI scheme (`file://`), and absolute paths rejected
        let bad_link = RvtLinkSpec {
            id: 1001,
            link_type_id: 1002,
            name: "Evil.rvt".into(),
            relative_path: "../secret/Evil.rvt".into(),
            positioning: LinkPositioning::OriginToInternalOrigin,
            transform: Transform3D::identity(),
            local_bounds_m: [0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
            pinned: false,
            room_bounding: false,
            partition_id: None,
        };
        assert!(bad_link.validate().is_err());
        assert!(RvtLinkSpec { relative_path: "C:\\secret\\Evil.rvt".into(), ..bad_link.clone() }.validate().is_err());
        assert!(RvtLinkSpec { relative_path: "file:///etc/passwd".into(), ..bad_link.clone() }.validate().is_err());
        assert!(RvtLinkSpec { relative_path: "./links/Model.rvt".into(), ..bad_link.clone() }.validate().is_err());

        // 5. Adversarial RCSR binary decoder tests: bad magic, bad version, truncated, trailing byte,
        //    invalid bool, invalid Option tag, invalid UTF-8, invalid RebarLayoutRule/LinkPositioning enum tags,
        //    NaN float, and 16 MiB gzip bomb
        assert!(decode_site_rebar_link_catalog(&gzip(b"NOPE\x01\x00\x00\x00").unwrap()).is_err());
        assert!(decode_site_rebar_link_catalog(&gzip(b"RCSR\x02\x00\x00\x00").unwrap()).is_err());
        assert!(decode_site_rebar_link_catalog(&gzip(b"RCSR\x01\x00").unwrap()).is_err());

        let valid_cat = SiteRebarLinkCatalog {
            rebar_bar_types: vec![RebarBarTypeSpec {
                id: 601,
                name: "#5".into(),
                grade: "Gr 60".into(),
                bar_diameter_mm: 16.0,
                standard_bend_diameter_mm: 96.0,
                standard_hook_bend_diameter_mm: 96.0,
                material_id: None,
            }],
            rebars: vec![RebarSpec {
                id: 602,
                bar_type_id: 601,
                host_element_id: 501,
                centerline_pts_m: vec![[0.0, 0.0, 0.0], [2.0, 0.0, 0.0]],
                distribution_dir: [0.0, 1.0, 0.0],
                array_length_m: 1.0,
                layout: RebarLayoutRule::Single,
                start_hook: None,
                end_hook: None,
                cover_mm: 40.0,
                partition_id: None,
            }],
            design_option_sets: vec![DesignOptionSetSpec { id: 801, name: "Set1".into() }],
            design_options: vec![DesignOptionSpec { id: 802, set_id: 801, name: "Opt1".into(), is_primary: true }],
            rvt_links: vec![RvtLinkSpec { relative_path: "links/Core.rvt".into(), ..bad_link }],
            ..Default::default()
        };
        let valid_gz = encode_site_rebar_link_catalog(&valid_cat).unwrap();
        let mut raw_valid = Vec::new();
        std::io::Read::read_to_end(&mut flate2::read::GzDecoder::new(&valid_gz[..]), &mut raw_valid).unwrap();

        let mut with_trailing = raw_valid.clone();
        with_trailing.push(0xAA);
        assert!(decode_site_rebar_link_catalog(&gzip(&with_trailing).unwrap()).is_err());

        // Invalid bool tag on `is_primary` right after "Opt1"
        let opt1_pos = raw_valid.windows(4).position(|w| w == b"Opt1").unwrap();
        let mut bad_bool = raw_valid.clone();
        bad_bool[opt1_pos + 4] = 2;
        assert!(decode_site_rebar_link_catalog(&gzip(&bad_bool).unwrap()).is_err());

        // Invalid UTF-8 bytes in "Opt1"
        let mut bad_utf8 = raw_valid.clone();
        bad_utf8[opt1_pos] = 0xFF;
        assert!(decode_site_rebar_link_catalog(&gzip(&bad_utf8).unwrap()).is_err());

        // Invalid Option tag on `project_coordinates` (right after 4-byte element_design_options count = 0 after Opt1 + is_primary)
        let mut bad_opt = raw_valid.clone();
        bad_opt[opt1_pos + 5 + 4] = 2;
        assert!(decode_site_rebar_link_catalog(&gzip(&bad_opt).unwrap()).is_err());

        // Invalid LinkPositioning enum tag right after "links/Core.rvt"
        let link_pos = raw_valid.windows(14).position(|w| w == b"links/Core.rvt").unwrap();
        let mut bad_link_pos = raw_valid.clone();
        bad_link_pos[link_pos + 14] = 99;
        assert!(decode_site_rebar_link_catalog(&gzip(&bad_link_pos).unwrap()).is_err());

        // Invalid RebarLayoutRule tag + NaN bar_diameter_mm right after "Gr 60"
        let gr_pos = raw_valid.windows(5).position(|w| w == b"Gr 60").unwrap();
        let mut bad_nan = raw_valid.clone();
        bad_nan[gr_pos + 5..gr_pos + 13].copy_from_slice(&f64::NAN.to_le_bytes());
        assert!(decode_site_rebar_link_catalog(&gzip(&bad_nan).unwrap()).is_err());

        // RebarLayoutRule tag sits after: bar_type (3*8B floats + 1B None material_id) + 4B rebar count + 3*4B ids + 4B pt count + 2*24B pts + 24B dir + 8B array_len
        let layout_tag_pos = gr_pos + 5 + 24 + 1 + 4 + 12 + 4 + 48 + 24 + 8;
        let mut bad_layout = raw_valid;
        bad_layout[layout_tag_pos] = 99;
        assert!(decode_site_rebar_link_catalog(&gzip(&bad_layout).unwrap()).is_err());

        // 16 MiB + 1 byte gzip bomb rejected
        let bomb = vec![0u8; MAX_SITE_REBAR_LINK_CATALOG_DECOMPRESSED_BYTES + 1024];
        assert!(decode_site_rebar_link_catalog(&gzip(&bomb).unwrap()).is_err());
    }

    #[test]
    fn phase11_templates_filters_detailing_keynotes_revisions_cross_release_roundtrip() {
        for release in [2023u32, 2025] {
            let mut w = RvtWriter::new_project(release, "C:\\Projects\\Phase11.rvt");
            w.add_level(LevelSpec { id: 101, name: "Level 1".into(), elevation_feet: 0.0, building_story: true });
            w.add_element(ElementSpec {
                id: 501,
                category: CategoryId::Wall,
                placed: true,
                bbox: FeetBox::from_meters([0.0, 0.0, 0.0], [6.0, 0.2, 3.0]).unwrap(),
                refs: vec![101],
            });
            w.add_parameter(ParameterEntry {
                element_id: 501,
                name: "Fire Rating".into(),
                group: ParameterGroup::IdentityData,
                is_shared: false,
                shared_guid: None,
                value: ParameterValue::Text("2-Hour".into()),
            });
            w.add_view(ViewSpec {
                id: 401,
                name: "L1 Fire Plan".into(),
                kind: ViewKind::FloorPlan,
                discipline: ViewDiscipline::Architectural,
                scale: 100,
                level_id: Some(101),
                phase_id: None,
                crop_box_m: None,
            })
            .expect("add view");
            w.add_sheet(SheetSpec {
                id: 402,
                sheet_number: "A101".into(),
                sheet_name: "First Floor Plan".into(),
                title_block_name: "Arch D".into(),
                width_mm: 841.0,
                height_mm: 594.0,
                viewports: vec![ViewportPlacementSpec {
                    id: 403,
                    view_id: 401,
                    detail_number: "1".into(),
                    title_on_sheet: "L1 Fire Plan".into(),
                    center_mm: [400.0, 300.0],
                }],
            })
            .expect("add sheet");

            // 1. View Filters (all rule ops, AND/OR, multi-filter precedence) + View Template + Live Graphic Override Evaluation
            w.add_parameter(ParameterEntry {
                element_id: 501,
                name: "STC Rating".into(),
                group: ParameterGroup::IdentityData,
                is_shared: false,
                shared_guid: None,
                value: ParameterValue::Integer(55),
            });
            // Lower-priority filter hides, halftones, and sets 50% transparency using OR + Contains/LessThan
            w.add_view_filter(ViewFilterSpec {
                id: 1100,
                name: "Acoustic or Low STC Walls".into(),
                categories: vec![CategoryId::Wall],
                rules: vec![
                    ViewFilterRuleSpec { field_name: "STC Rating".into(), op: ViewFilterRuleOp::LessThan, value: "40".into() },
                    ViewFilterRuleSpec { field_name: "Fire Rating".into(), op: ViewFilterRuleOp::Contains, value: "hour".into() },
                ],
                match_all: false,
                overrides: GraphicOverrideSpec {
                    visible: Some(false),
                    halftone: Some(true),
                    transparency_pct: Some(50),
                    projection_line_color: Some([10, 10, 10]),
                    projection_line_weight: Some(2),
                    cut_line_color: None,
                    cut_line_weight: None,
                    surface_fill_pattern: Some("Gypsum".into()),
                    cut_fill_pattern: None,
                },
            });
            // Higher-priority filter matches AND across Equals, GreaterThan, NotEquals (on unset param) and
            // explicitly re-enables visible=true, clears halftone=false, resets transparency=0.
            w.add_view_filter(ViewFilterSpec {
                id: 1101,
                name: "2-Hour Fire Walls".into(),
                categories: vec![CategoryId::Wall],
                rules: vec![
                    ViewFilterRuleSpec { field_name: "Fire Rating".into(), op: ViewFilterRuleOp::Equals, value: " 2-hour ".into() },
                    ViewFilterRuleSpec { field_name: "STC Rating".into(), op: ViewFilterRuleOp::GreaterThan, value: "50".into() },
                    ViewFilterRuleSpec { field_name: "Demolished Note".into(), op: ViewFilterRuleOp::NotEquals, value: "Demo".into() },
                ],
                match_all: true,
                overrides: GraphicOverrideSpec {
                    visible: Some(true),
                    halftone: Some(false),
                    transparency_pct: Some(0),
                    projection_line_color: Some([220, 20, 20]),
                    projection_line_weight: Some(6),
                    cut_line_color: Some([200, 0, 0]),
                    cut_line_weight: Some(8),
                    surface_fill_pattern: None,
                    cut_fill_pattern: Some("Solid Fill".into()),
                },
            });
            w.add_view_template(ViewTemplateSpec {
                id: 1102,
                name: "Arch Fire Plan Template".into(),
                scale: 100,
                detail_level: DetailLevel::Fine,
                visual_style: VisualStyle::HiddenLine,
                category_overrides: vec![CategoryGraphicOverrideSpec {
                    category: CategoryId::Wall,
                    overrides: GraphicOverrideSpec { halftone: Some(true), projection_line_weight: Some(3), ..Default::default() },
                }],
                filter_ids: vec![1101, 1100], // 1101 has higher precedence than 1100
                applied_view_ids: vec![401],
            });
            let eff = w.resolve_element_graphics_in_view(401, 501).unwrap();
            assert_eq!(eff.template_id, Some(1102));
            assert_eq!(eff.detail_level, Some(DetailLevel::Fine));
            assert_eq!(eff.matched_filter_ids, vec![1101, 1100]);
            assert_eq!(eff.overrides.visible, Some(true)); // 1101 overrides 1100's Some(false)
            assert_eq!(eff.overrides.halftone, Some(false)); // 1101 clears 1100's Some(true)
            assert_eq!(eff.overrides.transparency_pct, Some(0)); // 1101 resets 1100's Some(50)
            assert_eq!(eff.overrides.cut_line_color, Some([200, 0, 0]));
            assert_eq!(eff.overrides.projection_line_weight, Some(6)); // 1101 overrides category weight 3 & 1100 weight 2
            assert_eq!(eff.overrides.surface_fill_pattern.as_deref(), Some("Gypsum")); // inherited from 1100 where 1101 is None

            // 2. Filled Region (with void) + Masking Region + Detail Line
            let fr = FilledRegionSpec {
                id: 1110,
                view_id: 401,
                name: "Concrete Hatch".into(),
                is_masking: false,
                pattern_kind: FillPatternKind::Drafting,
                pattern_name: "Diagonal Crosshatch".into(),
                foreground_color: [80, 80, 80],
                background_opaque: true,
                outer_loop_xy_m: vec![[0.0, 0.0], [4.0, 0.0], [4.0, 3.0], [0.0, 3.0]],
                void_loops_xy_m: vec![vec![[1.0, 1.0], [2.0, 1.0], [2.0, 2.0], [1.0, 2.0]]],
                partition_id: Some(21),
            };
            assert!((fr.net_area_m2() - 11.0).abs() < 1e-9);
            w.add_filled_region(fr);

            w.add_filled_region(FilledRegionSpec {
                id: 1111,
                view_id: 401,
                name: "Masking Box".into(),
                is_masking: true,
                pattern_kind: FillPatternKind::Solid,
                pattern_name: "Solid Fill".into(),
                foreground_color: [255, 255, 255],
                background_opaque: true,
                outer_loop_xy_m: vec![[5.0, 0.0], [6.0, 0.0], [6.0, 1.0], [5.0, 1.0]],
                void_loops_xy_m: Vec::new(),
                partition_id: Some(21),
            });

            let dl = DetailLineSpec {
                id: 1112,
                view_id: 401,
                start_xy_m: [0.0, 0.0],
                end_xy_m: [3.0, 4.0],
                style: DetailLineStyle::WideLines,
                line_weight: Some(5),
                color: Some([0, 0, 0]),
                partition_id: Some(21),
            };
            assert!((dl.length_m() - 5.0).abs() < 1e-9);
            w.add_detail_line(dl);

            // 3. Hierarchical Keynotes + Keynote Tag
            w.add_keynote_entry(KeynoteEntrySpec { key: "03 00 00".into(), text: "Concrete".into(), parent_key: None });
            w.add_keynote_entry(KeynoteEntrySpec {
                key: "03 30 00".into(),
                text: "Cast-in-Place Concrete".into(),
                parent_key: Some("03 00 00".into()),
            });
            w.add_keynote_tag(KeynoteTagSpec {
                id: 1120,
                view_id: 401,
                host_element_id: Some(501),
                keynote_key: "03 30 00".into(),
                head_xy_m: [2.0, 1.5],
                leader_end_xy_m: Some([1.0, 0.2]),
                numbering: KeynoteNumbering::ByKeynote,
                partition_id: Some(21),
            });

            // 4. Revisions + Revision Clouds (on View AND directly on Sheet) + Sheet Revision Schedule
            w.add_revision(RevisionSpec {
                id: 1130,
                sequence_number: 1,
                revision_number: "1".into(),
                date: "2026-12-01".into(),
                description: "Permit Issue".into(),
                issued_to: "DOB".into(),
                issued_by: "JM".into(),
                issued: true,
                number_type: RevisionNumberType::Numeric,
            });
            w.add_revision(RevisionSpec {
                id: 1131,
                sequence_number: 2,
                revision_number: "2".into(),
                date: "2026-12-22".into(),
                description: " =Addendum | Fire Wall".into(),
                issued_to: "GC".into(),
                issued_by: "JM".into(),
                issued: false,
                number_type: RevisionNumberType::Numeric,
            });
            w.add_revision_cloud(RevisionCloudSpec {
                id: 1132,
                revision_id: 1130,
                view_or_sheet_id: 401, // on view placed on sheet 402
                boundary_xy_m: vec![[0.0, 0.0], [2.0, 0.0], [2.0, 2.0], [0.0, 2.0]],
                mark: Some("R1-A".into()),
                comments: Some("Lobby update".into()),
                tag_id: Some(1133),
                partition_id: Some(21),
            });
            w.add_revision_cloud(RevisionCloudSpec {
                id: 1134,
                revision_id: 1131,
                view_or_sheet_id: 402, // directly on sheet 402
                boundary_xy_m: vec![[10.0, 10.0], [20.0, 10.0], [20.0, 20.0], [10.0, 20.0]],
                mark: None,
                comments: None,
                tag_id: None,
                partition_id: Some(21),
            });

            let sched = w.sheet_revision_schedule(402).unwrap();
            assert_eq!(sched.rows.len(), 2);
            assert_eq!(sched.rows[0].sequence_number, 1);
            assert_eq!(sched.rows[1].sequence_number, 2);
            let md = sched.to_markdown();
            assert!(md.contains("\\| Fire Wall"));
            let csv = sched.to_csv();
            assert!(csv.contains("' =Addendum | Fire Wall"));

            let bytes = w.to_bytes().unwrap();
            let mut revit = Revit::from_bytes(bytes.clone(), Limits::default()).unwrap();
            let inv = revit.inventory().unwrap();
            let inv_ids: BTreeSet<u32> = inv.elements.iter().map(|e| e.id).collect();
            for expected_id in [1110u32, 1111, 1112, 1120, 1130, 1132, 1133, 1134] {
                assert!(inv_ids.contains(&expected_id), "release {release}: missing Phase 11 id {expected_id}");
            }
            assert!(inv.elements.iter().any(|e| e.id == 1110 && e.category == CategoryId::FilledRegion.as_i64()));
            assert!(inv.elements.iter().any(|e| e.id == 1111 && e.category == CategoryId::MaskingRegion.as_i64()));
            assert!(inv.elements.iter().any(|e| e.id == 1112 && e.category == CategoryId::DetailLine.as_i64()));
            assert!(inv.elements.iter().any(|e| e.id == 1120 && e.category == CategoryId::KeynoteTag.as_i64()));
            assert!(inv.elements.iter().any(|e| e.id == 1130 && e.category == CategoryId::Revision.as_i64()));
            assert!(inv.elements.iter().any(|e| e.id == 1132 && e.category == CategoryId::RevisionCloud.as_i64()));
            assert!(inv.elements.iter().any(|e| e.id == 1133 && e.category == CategoryId::RevisionCloudTag.as_i64()));

            // Verify lossless /Global/DetailRevisionCatalog (RCDR v1) round-trip
            let mut cfb_doc = cfb::CompoundFile::open(Cursor::new(&bytes)).unwrap();
            let mut paged_buf = Vec::new();
            std::io::Read::read_to_end(&mut cfb_doc.open_stream("/Global/DetailRevisionCatalog").unwrap(), &mut paged_buf).unwrap();
            let decoded = decode_detail_revision_catalog(&unpage_cfb_stream(&paged_buf).unwrap()).unwrap();
            assert_eq!(decoded, w.detail_revision_catalog().unwrap());
        }
    }

    #[test]
    fn phase11_negative_and_adversarial_rcdr_validation_tests() {
        // 1. GraphicOverrideSpec transparency > 100, line_weight outside 1..=16, ASCII control chars rejected
        assert!(GraphicOverrideSpec { transparency_pct: Some(101), ..Default::default() }.validate().is_err());
        assert!(GraphicOverrideSpec { projection_line_weight: Some(0), ..Default::default() }.validate().is_err());
        assert!(GraphicOverrideSpec { cut_line_weight: Some(17), ..Default::default() }.validate().is_err());
        assert!(GraphicOverrideSpec { cut_fill_pattern: Some("Bad\x1b[31m".into()), ..Default::default() }.validate().is_err());
        assert!(GraphicOverrideSpec { surface_fill_pattern: Some("Tab\tChar".into()), ..Default::default() }.validate().is_err());
        assert!(GraphicOverrideSpec { surface_fill_pattern: Some("Del\x7fChar".into()), ..Default::default() }.validate().is_err());

        // Duplicate CategoryId in ViewFilterSpec rejected
        assert!(
            ViewFilterSpec {
                id: 1105,
                name: "DupCat".into(),
                categories: vec![CategoryId::Wall, CategoryId::Wall],
                rules: vec![ViewFilterRuleSpec { field_name: "Fire Rating".into(), op: ViewFilterRuleOp::Equals, value: "1".into() }],
                match_all: true,
                overrides: GraphicOverrideSpec::default(),
            }
            .validate()
            .is_err()
        );

        // 2. FilledRegion geometry: void outside outer loop, self-intersecting bowtie, figure-8 vertex-touching,
        //    concave L-shape void chord crossing outside, and overlapping pairwise void loops all rejected.
        let make_fr = |outer: Vec<[f64; 2]>, voids: Vec<Vec<[f64; 2]>>| FilledRegionSpec {
            id: 1110,
            view_id: 401,
            name: "Region".into(),
            is_masking: false,
            pattern_kind: FillPatternKind::Solid,
            pattern_name: "Solid".into(),
            foreground_color: [0, 0, 0],
            background_opaque: true,
            outer_loop_xy_m: outer,
            void_loops_xy_m: voids,
            partition_id: None,
        };
        assert!(
            make_fr(vec![[0.0, 0.0], [2.0, 0.0], [2.0, 2.0], [0.0, 2.0]], vec![vec![[1.5, 1.5], [3.0, 1.5], [3.0, 3.0], [1.5, 3.0]]])
                .validate()
                .is_err()
        );
        // Bowtie self-intersecting outer loop
        assert!(make_fr(vec![[0.0, 0.0], [2.0, 2.0], [2.0, 0.0], [0.0, 2.0]], Vec::new()).validate().is_err());
        // Figure-8 vertex-touching loop (shared vertex (1,1) on non-adjacent edges)
        assert!(make_fr(vec![[0.0, 0.0], [2.0, 0.0], [1.0, 1.0], [2.0, 2.0], [0.0, 2.0], [1.0, 1.0]], Vec::new()).validate().is_err());
        // Concave L-shape where all void vertices are inside, but void chord crosses the notch outside
        let l_outer = vec![[0.0, 0.0], [4.0, 0.0], [4.0, 1.0], [1.0, 1.0], [1.0, 4.0], [0.0, 4.0]];
        let notch_crossing_void = vec![[0.5, 3.5], [3.5, 0.5], [0.5, 0.5]];
        assert!(make_fr(l_outer, vec![notch_crossing_void]).validate().is_err());
        // Overlapping pairwise void loops
        let sq = vec![[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0]];
        let v1 = vec![[1.0, 1.0], [5.0, 1.0], [5.0, 5.0], [1.0, 5.0]];
        let v2 = vec![[4.0, 4.0], [8.0, 4.0], [8.0, 8.0], [4.0, 8.0]];
        assert!(make_fr(sq, vec![v1, v2]).validate().is_err());

        // 3. Zero-length DetailLine, invalid line_weight (0/17), and partition_id < 21 rejected
        let zero_dl = DetailLineSpec {
            id: 1112,
            view_id: 401,
            start_xy_m: [1.0, 1.0],
            end_xy_m: [1.0, 1.0],
            style: DetailLineStyle::ThinLines,
            line_weight: None,
            color: None,
            partition_id: None,
        };
        assert!(zero_dl.validate().is_err());
        assert!(DetailLineSpec { end_xy_m: [2.0, 1.0], partition_id: Some(20), ..zero_dl }.validate().is_err());
        assert!(DetailLineSpec { end_xy_m: [2.0, 1.0], line_weight: Some(0), ..zero_dl }.validate().is_err());
        assert!(DetailLineSpec { end_xy_m: [2.0, 1.0], line_weight: Some(17), ..zero_dl }.validate().is_err());

        // 4. Keynote cycle, self-parent, duplicate key, unknown keynote_key, unknown filter_id, multi-template view,
        //    duplicate revision sequence_number, and unknown revision_id / view_or_sheet_id rejected
        let cyclic_keynotes = DetailRevisionCatalog {
            keynote_entries: vec![
                KeynoteEntrySpec { key: "A".into(), text: "A".into(), parent_key: Some("B".into()) },
                KeynoteEntrySpec { key: "B".into(), text: "B".into(), parent_key: Some("A".into()) },
            ],
            ..Default::default()
        };
        assert!(validate_detail_revision_catalog(&cyclic_keynotes).is_err());
        assert!(KeynoteEntrySpec { key: "SELF".into(), text: "Self".into(), parent_key: Some("SELF".into()) }.validate().is_err());
        assert!(
            validate_detail_revision_catalog(&DetailRevisionCatalog {
                keynote_entries: vec![
                    KeynoteEntrySpec { key: "03".into(), text: "A".into(), parent_key: None },
                    KeynoteEntrySpec { key: "03".into(), text: "B".into(), parent_key: None },
                ],
                ..Default::default()
            })
            .is_err()
        );
        assert!(
            validate_detail_revision_catalog(&DetailRevisionCatalog {
                keynote_tags: vec![KeynoteTagSpec {
                    id: 1120,
                    view_id: 401,
                    host_element_id: None,
                    keynote_key: "MISSING".into(),
                    head_xy_m: [0.0, 0.0],
                    leader_end_xy_m: None,
                    numbering: KeynoteNumbering::ByKeynote,
                    partition_id: None,
                }],
                ..Default::default()
            })
            .is_err()
        );
        assert!(
            validate_detail_revision_catalog(&DetailRevisionCatalog {
                view_templates: vec![ViewTemplateSpec {
                    id: 1102,
                    name: "BadFilterRef".into(),
                    scale: 100,
                    detail_level: DetailLevel::Fine,
                    visual_style: VisualStyle::HiddenLine,
                    category_overrides: Vec::new(),
                    filter_ids: vec![9999],
                    applied_view_ids: vec![401],
                }],
                ..Default::default()
            })
            .is_err()
        );
        assert!(
            validate_detail_revision_catalog(&DetailRevisionCatalog {
                view_templates: vec![
                    ViewTemplateSpec {
                        id: 1102,
                        name: "T1".into(),
                        scale: 100,
                        detail_level: DetailLevel::Coarse,
                        visual_style: VisualStyle::Wireframe,
                        category_overrides: Vec::new(),
                        filter_ids: Vec::new(),
                        applied_view_ids: vec![401],
                    },
                    ViewTemplateSpec {
                        id: 1103,
                        name: "T2".into(),
                        scale: 50,
                        detail_level: DetailLevel::Medium,
                        visual_style: VisualStyle::Shaded,
                        category_overrides: Vec::new(),
                        filter_ids: Vec::new(),
                        applied_view_ids: vec![401],
                    },
                ],
                ..Default::default()
            })
            .is_err()
        );
        assert!(
            validate_detail_revision_catalog(&DetailRevisionCatalog {
                revision_clouds: vec![RevisionCloudSpec {
                    id: 1132,
                    revision_id: 9999,
                    view_or_sheet_id: 401,
                    boundary_xy_m: vec![[0.0, 0.0], [1.0, 0.0], [1.0, 1.0]],
                    mark: None,
                    comments: None,
                    tag_id: None,
                    partition_id: None,
                }],
                ..Default::default()
            })
            .is_err()
        );
        // Unknown view_or_sheet_id rejected on RvtWriter::to_bytes()
        let mut bad_cloud_writer = RvtWriter::new_project(2025, "BadCloud.rvt");
        bad_cloud_writer.add_level(LevelSpec { id: 101, name: "L1".into(), elevation_feet: 0.0, building_story: true });
        bad_cloud_writer.add_revision(RevisionSpec {
            id: 1130,
            sequence_number: 1,
            revision_number: "1".into(),
            date: "2026-12-22".into(),
            description: "R1".into(),
            issued_to: "".into(),
            issued_by: "".into(),
            issued: false,
            number_type: RevisionNumberType::Numeric,
        });
        bad_cloud_writer.add_revision_cloud(RevisionCloudSpec {
            id: 1132,
            revision_id: 1130,
            view_or_sheet_id: 8888, // unknown view/sheet
            boundary_xy_m: vec![[0.0, 0.0], [1.0, 0.0], [1.0, 1.0]],
            mark: None,
            comments: None,
            tag_id: None,
            partition_id: None,
        });
        assert!(bad_cloud_writer.to_bytes().is_err());

        let dup_rev_seq = DetailRevisionCatalog {
            revisions: vec![
                RevisionSpec {
                    id: 1130,
                    sequence_number: 1,
                    revision_number: "1".into(),
                    date: "2026-12-01".into(),
                    description: "A".into(),
                    issued_to: "".into(),
                    issued_by: "".into(),
                    issued: false,
                    number_type: RevisionNumberType::Numeric,
                },
                RevisionSpec {
                    id: 1131,
                    sequence_number: 1,
                    revision_number: "2".into(),
                    date: "2026-12-02".into(),
                    description: "B".into(),
                    issued_to: "".into(),
                    issued_by: "".into(),
                    issued: false,
                    number_type: RevisionNumberType::Numeric,
                },
            ],
            ..Default::default()
        };
        assert!(validate_detail_revision_catalog(&dup_rev_seq).is_err());

        // 5. Adversarial RCDR decoder checks: bad magic, bad version, truncated, trailing byte, bad bool/enum/Option/UTF-8, NaN, 16 MiB bomb
        assert!(decode_detail_revision_catalog(&gzip(b"NOPE\x01\x00\x00\x00").unwrap()).is_err());
        assert!(decode_detail_revision_catalog(&gzip(b"RCDR\x02\x00\x00\x00").unwrap()).is_err());
        assert!(decode_detail_revision_catalog(&gzip(b"RCDR\x01\x00").unwrap()).is_err());

        let valid_cat = DetailRevisionCatalog {
            view_templates: vec![ViewTemplateSpec {
                id: 1102,
                name: "VT1".into(),
                scale: 100,
                detail_level: DetailLevel::Fine,
                visual_style: VisualStyle::HiddenLine,
                category_overrides: Vec::new(),
                filter_ids: Vec::new(),
                applied_view_ids: vec![401],
            }],
            filled_regions: vec![make_fr(vec![[0.0, 0.0], [2.0, 0.0], [2.0, 2.0], [0.0, 2.0]], Vec::new())],
            detail_lines: vec![DetailLineSpec {
                id: 1112,
                view_id: 401,
                start_xy_m: [0.0, 0.0],
                end_xy_m: [2.0, 0.0],
                style: DetailLineStyle::Centerline,
                line_weight: Some(3),
                color: None,
                partition_id: None,
            }],
            keynote_entries: vec![KeynoteEntrySpec { key: "K1".into(), text: "Concrete".into(), parent_key: None }],
            keynote_tags: vec![KeynoteTagSpec {
                id: 1120,
                view_id: 401,
                host_element_id: None,
                keynote_key: "K1".into(),
                head_xy_m: [1.0, 1.0],
                leader_end_xy_m: None,
                numbering: KeynoteNumbering::BySheet,
                partition_id: None,
            }],
            revisions: vec![RevisionSpec {
                id: 1130,
                sequence_number: 1,
                revision_number: "REV1".into(),
                date: "2026-12-22".into(),
                description: "Issue".into(),
                issued_to: "".into(),
                issued_by: "".into(),
                issued: true,
                number_type: RevisionNumberType::Alphanumeric,
            }],
            ..Default::default()
        };
        let valid_gz = encode_detail_revision_catalog(&valid_cat).unwrap();
        let mut raw = Vec::new();
        std::io::Read::read_to_end(&mut flate2::read::GzDecoder::new(&valid_gz[..]), &mut raw).unwrap();

        let mut trailing = raw.clone();
        trailing.push(0xFF);
        assert!(decode_detail_revision_catalog(&gzip(&trailing).unwrap()).is_err());

        let rev_pos = raw.windows(4).position(|w| w == b"REV1").unwrap();
        let mut bad_utf8 = raw.clone();
        bad_utf8[rev_pos] = 0xFF;
        assert!(decode_detail_revision_catalog(&gzip(&bad_utf8).unwrap()).is_err());

        // Corrupt DetailLevel & VisualStyle right after "VT1" + scale(4B)
        let vt_pos = raw.windows(3).position(|w| w == b"VT1").unwrap();
        let mut bad_dl = raw.clone();
        bad_dl[vt_pos + 3 + 4] = 99;
        assert!(decode_detail_revision_catalog(&gzip(&bad_dl).unwrap()).is_err());
        let mut bad_vs = raw.clone();
        bad_vs[vt_pos + 3 + 5] = 99;
        assert!(decode_detail_revision_catalog(&gzip(&bad_vs).unwrap()).is_err());

        // Corrupt is_masking (bool_strict) & FillPatternKind right after "Region"
        let fr_pos = raw.windows(6).position(|w| w == b"Region").unwrap();
        let mut bad_bool = raw.clone();
        bad_bool[fr_pos + 6] = 2;
        assert!(decode_detail_revision_catalog(&gzip(&bad_bool).unwrap()).is_err());
        let mut bad_fpk = raw.clone();
        bad_fpk[fr_pos + 7] = 99;
        assert!(decode_detail_revision_catalog(&gzip(&bad_fpk).unwrap()).is_err());

        // Corrupt KeynoteNumbering right after "K1" tag head_xy_m(16B) + leader_end None(1B)
        let kt_pos = raw.windows(2).rposition(|w| w == b"K1").unwrap();
        let mut bad_kn = raw.clone();
        bad_kn[kt_pos + 2 + 16 + 1] = 99;
        assert!(decode_detail_revision_catalog(&gzip(&bad_kn).unwrap()).is_err());

        // Corrupt Revision issued (bool_strict) & RevisionNumberType right after "Issue" + issued_to(4B len=0) + issued_by(4B len=0)
        let issue_pos = raw.windows(5).position(|w| w == b"Issue").unwrap();
        let mut bad_issued = raw.clone();
        bad_issued[issue_pos + 5 + 8] = 2;
        assert!(decode_detail_revision_catalog(&gzip(&bad_issued).unwrap()).is_err());
        let mut bad_rnt = raw.clone();
        bad_rnt[issue_pos + 5 + 9] = 99;
        assert!(decode_detail_revision_catalog(&gzip(&bad_rnt).unwrap()).is_err());

        // Corrupt DetailLine NaN coordinate, style tag, and Option tag on a minimal catalog
        let min_cat = DetailRevisionCatalog { detail_lines: valid_cat.detail_lines, ..Default::default() };
        let min_gz = encode_detail_revision_catalog(&min_cat).unwrap();
        let mut min_raw = Vec::new();
        std::io::Read::read_to_end(&mut flate2::read::GzDecoder::new(&min_gz[..]), &mut min_raw).unwrap();
        let mut bad_nan = min_raw.clone();
        bad_nan[32..40].copy_from_slice(&f64::NAN.to_le_bytes());
        assert!(decode_detail_revision_catalog(&gzip(&bad_nan).unwrap()).is_err());
        let mut bad_style = min_raw.clone();
        bad_style[64] = 99;
        assert!(decode_detail_revision_catalog(&gzip(&bad_style).unwrap()).is_err());
        let mut bad_opt = min_raw;
        bad_opt[65] = 2;
        assert!(decode_detail_revision_catalog(&gzip(&bad_opt).unwrap()).is_err());

        let bomb = vec![0u8; MAX_DETAIL_REVISION_CATALOG_DECOMPRESSED_BYTES + 1024];
        assert!(decode_detail_revision_catalog(&gzip(&bomb).unwrap()).is_err());
    }

    #[test]
    fn phase12_parametric_mep_analytical_titleblock_cross_release_roundtrip() {
        for release in [2023u32, 2024, 2025, 2026] {
            let mut w = RvtWriter::new_project(release, "C:\\Projects\\Phase12.rvt");
            w.add_level(LevelSpec { id: 1001, name: "Level 1".to_string(), elevation_feet: 0.0, building_story: true });
            w.add_beam(BeamSpec {
                id: 2100,
                level_id: 1001,
                start_m: [0.0, 0.0],
                end_m: [6.0, 0.0],
                top_z_m: 3.0,
                width_m: 0.30,
                depth_m: 0.50,
            })
            .unwrap();
            // MEP fitting + system for hydraulic analysis
            w.add_mep_fitting(MepFittingSpec {
                id: 3100,
                level_id: 1001,
                kind: MepFittingKind::DuctFitting,
                min_m: [1.75, 1.75, 2.60],
                max_m: [2.25, 2.25, 3.00],
                connectors_m: vec![[1.75, 2.0, 2.8], [2.0, 2.25, 2.8]],
                symbol_id: Some(3101),
                type_name: Some("Rectangular Elbow 90 deg".to_string()),
            })
            .unwrap();
            w.add_mep_system_type(MepSystemTypeSpec {
                id: 3200,
                name: "Supply Air".to_string(),
                classification: MepSystemClassification::SupplyAir,
                abbreviation: "SA".to_string(),
                color_rgb: Some([0, 128, 255]),
                material_id: None,
                fluid_temp_k: None,
            })
            .unwrap();
            w.add_mep_system(MepSystemSpec {
                id: 3201,
                name: "SA-1".to_string(),
                type_id: 3200,
                member_ids: vec![3100],
                design_flow_l_s: Some(450.0),
                design_load_va: None,
                voltage_v: None,
            })
            .unwrap();
            w.add_mep_system_type(MepSystemTypeSpec {
                id: 3210,
                name: "Power 208V".to_string(),
                classification: MepSystemClassification::Power,
                abbreviation: "PWR".to_string(),
                color_rgb: Some([255, 140, 0]),
                material_id: None,
                fluid_temp_k: None,
            })
            .unwrap();
            w.add_mep_system(MepSystemSpec {
                id: 3211,
                name: "LP-1 Ckt 1".to_string(),
                type_id: 3210,
                member_ids: vec![],
                design_flow_l_s: None,
                design_load_va: Some(1800.0),
                voltage_v: Some(120.0),
            })
            .unwrap();
            // View, Sheet, Revision, Cloud for Drawing List join
            w.add_view(ViewSpec {
                id: 4100,
                name: "Level 1 Structural Plan".to_string(),
                kind: ViewKind::FloorPlan,
                discipline: ViewDiscipline::Structural,
                level_id: Some(1001),
                scale: 100,
                crop_box_m: Some(([0.0, 0.0, 0.0], [10.0, 10.0, 4.0])),
                phase_id: None,
            })
            .unwrap();
            w.add_sheet(SheetSpec {
                id: 4200,
                sheet_number: "S101".to_string(),
                sheet_name: "LEVEL 1 FRAMING PLAN".to_string(),
                width_mm: 914.4,
                height_mm: 609.6,
                title_block_name: "ARCH D 36x24".to_string(),
                viewports: vec![ViewportPlacementSpec {
                    id: 4201,
                    view_id: 4100,
                    detail_number: "1".to_string(),
                    center_mm: [450.0, 300.0],
                    title_on_sheet: "Level 1 Framing".to_string(),
                }],
            })
            .unwrap();
            w.add_revision(RevisionSpec {
                id: 4300,
                sequence_number: 1,
                revision_number: "1".to_string(),
                date: "2026-12-23".to_string(),
                description: "Issued for Permit".to_string(),
                issued_to: "DOB".to_string(),
                issued_by: "RevCraft".to_string(),
                issued: true,
                number_type: RevisionNumberType::Numeric,
            });
            w.add_revision_cloud(RevisionCloudSpec {
                id: 4301,
                revision_id: 4300,
                view_or_sheet_id: 4200,
                boundary_xy_m: vec![[0.1, 0.1], [0.4, 0.1], [0.4, 0.3], [0.1, 0.3]],
                comments: Some("Beam W18x35 added".to_string()),
                mark: Some("R1".to_string()),
                tag_id: None,
                partition_id: Some(21),
            });

            // 1. Parametric family formulas & constraints
            w.add_family_formula(FamilyFormulaSpec {
                parameter_name: "ClearWidth".to_string(),
                expression: "Width - 2 * FrameThickness".to_string(),
                unit_label: "m".to_string(),
            })
            .add_family_formula(FamilyFormulaSpec {
                parameter_name: "Area".to_string(),
                expression: "if(ClearWidth > 0.8, ClearWidth * Height, 0.8 * Height)".to_string(),
                unit_label: "m2".to_string(),
            })
            .add_family_formula(FamilyFormulaSpec {
                parameter_name: "DiagLength".to_string(),
                expression: "sqrt(ClearWidth ^ 2 + Height ^ 2)".to_string(),
                unit_label: "m".to_string(),
            })
            .add_family_constraint(FamilyConstraintSpec {
                id: 5001,
                name: "ADA Clear Width Min".to_string(),
                kind: FamilyConstraintKind::MinMaxBound,
                parameter_name: "ClearWidth".to_string(),
                target_element_ids: vec![],
                min_value: Some(0.813),
                max_value: Some(1.220),
                locked_value: None,
                locked: true,
                partition_id: Some(21),
            });

            // 2. MEP Fitting Hydraulics & Electrical Panel Schedule
            w.add_mep_fitting_hydraulic(MepFittingHydraulicSpec {
                fitting_id: 3100,
                system_id: 3201,
                kind: MepFittingHydraulicKind::Elbow90,
                loss_coefficient_k: 0.24,
                equivalent_length_m: 3.5,
                design_flow_lps: 450.0,
                velocity_mps: 6.2,
                pressure_drop_pa: 5.5,
                insulation_thickness_mm: 25.0,
                lining_thickness_mm: 0.0,
            })
            .add_electrical_circuit_load(ElectricalCircuitLoadSpec {
                id: 5101,
                system_id: Some(3211),
                panel_name: "LP-1".to_string(),
                circuit_number: "1".to_string(),
                description: "Receptacles Level 1".to_string(),
                voltage_v: 120.0,
                phases: 1,
                power_factor: 0.95,
                apparent_load_va: 1800.0,
                demand_factor: 1.0,
                breaker_rating_a: 20.0,
                wire_size_awg: "#12 AWG".to_string(),
                partition_id: Some(23),
            })
            .add_electrical_circuit_load(ElectricalCircuitLoadSpec {
                id: 5102,
                system_id: None,
                panel_name: "LP-1".to_string(),
                circuit_number: "2,4,6".to_string(),
                description: "RTU-1 Compressor".to_string(),
                voltage_v: 208.0,
                phases: 3,
                power_factor: 0.85,
                apparent_load_va: 15000.0,
                demand_factor: 1.0,
                breaker_rating_a: 50.0,
                wire_size_awg: "#6 AWG".to_string(),
                partition_id: Some(23),
            });

            // 3. Structural Analytical Model & Loads
            w.add_analytical_node(AnalyticalNodeSpec {
                id: 5201,
                position_m: [0.0, 0.0, 3.0],
                support: BoundarySupportKind::Pinned,
                translational_stiffness_kn_per_m: None,
                partition_id: Some(22),
            })
            .add_analytical_node(AnalyticalNodeSpec {
                id: 5202,
                position_m: [6.0, 0.0, 3.0],
                support: BoundarySupportKind::RollerX,
                translational_stiffness_kn_per_m: None,
                partition_id: Some(22),
            })
            .add_analytical_member(AnalyticalMemberSpec {
                id: 5210,
                physical_element_id: Some(2100),
                start_node_id: 5201,
                end_node_id: 5202,
                section_name: "W18x35".to_string(),
                area_cm2: 66.5,
                ix_cm4: 21200.0,
                iy_cm4: 637.0,
                elastic_modulus_mpa: 200_000.0,
                start_release: EndReleaseKind::Pinned,
                end_release: EndReleaseKind::Pinned,
                partition_id: Some(22),
            })
            .add_load_case(LoadCaseSpec { id: 5220, name: "DL1".to_string(), category: LoadCaseCategory::Dead, load_factor: 1.2 })
            .add_load_case(LoadCaseSpec { id: 5221, name: "LL1".to_string(), category: LoadCaseCategory::Live, load_factor: 1.6 })
            .add_structural_load(StructuralLoadSpec {
                id: 5230,
                load_case_id: 5220,
                target_id: 5210,
                kind: StructuralLoadKind::LineLoad,
                force_kn: [0.0, 0.0, -10.0], // -10 kN/m * 6m = -60 kN
                moment_knm: [0.0, 2.0, 0.0], // 2 kN*m/m * 6m = 12 kN*m
                partition_id: Some(22),
            })
            .add_structural_load(StructuralLoadSpec {
                id: 5231,
                load_case_id: 5221,
                target_id: 5202,
                kind: StructuralLoadKind::PointLoad,
                force_kn: [0.0, 0.0, -25.0], // -25 kN
                moment_knm: [0.0, 5.0, 0.0], // 5 kN*m
                partition_id: Some(22),
            });

            // 4. Native Sheet Titleblock
            w.add_title_block(TitleBlockSpec {
                id: 5300,
                sheet_id: 4200,
                family_name: "RevCraft Titleblock".to_string(),
                type_name: "ARCH D 36x24".to_string(),
                paper_size: PaperSizeSpec::ArchD,
                width_mm: 914.4,
                height_mm: 609.6,
                drawn_by: "J. Mayer".to_string(),
                checked_by: "A. Engineer".to_string(),
                designed_by: "RevCraft Team".to_string(),
                approved_by: "Principal".to_string(),
                issue_date: "2026-12-23".to_string(),
                project_number: "2026-012".to_string(),
                project_name: "Brooklyn Tower".to_string(),
                client_name: "Metro Dev".to_string(),
                scale_label: "1:100".to_string(),
                custom_parameters: vec![("PermitSet".to_string(), "Phase 12".to_string())],
                partition_id: Some(21),
            });

            // Live analyzer assertions
            let mut base = BTreeMap::new();
            base.insert("Width".to_string(), 1.00);
            base.insert("FrameThickness".to_string(), 0.05);
            base.insert("Height".to_string(), 2.10);
            let eval = w.evaluate_family_formulas(&base).unwrap();
            assert!((eval.values["ClearWidth"] - 0.90).abs() < 1e-9);
            assert!((eval.values["Area"] - 1.89).abs() < 1e-9);
            assert!((eval.values["DiagLength"] - (0.90f64.hypot(2.10))).abs() < 1e-9);
            assert!(eval.all_constraints_satisfied);

            let hyd = w.analyze_mep_hydraulics(3201).unwrap();
            assert_eq!(hyd.fitting_count, 1);
            assert!((hyd.total_pressure_drop_pa - 5.5).abs() < 1e-9);
            assert!(!hyd.velocity_exceeded);

            let panel = w.analyze_electrical_panel("LP-1").unwrap();
            assert_eq!(panel.rows.len(), 2);
            assert!((panel.total_connected_va - 16800.0).abs() < 1e-9);
            assert_eq!(panel.overloaded_circuit_count, 1); // 15000 / (sqrt(3)*208) = 41.63A > 0.8*50A (40A)
            assert!(panel.to_markdown().contains("RTU-1 Compressor"));
            assert!(panel.to_csv().contains("LP-1"));

            let loads = w.analyze_structural_loads().unwrap();
            assert_eq!(loads.node_count, 2);
            assert_eq!(loads.supported_node_count, 2);
            assert_eq!(loads.member_count, 1);
            assert!((loads.total_member_length_m - 6.0).abs() < 1e-9);
            assert!(loads.has_boundary_support);
            // Unfactored force: -60 + -25 = -85 kN; Factored: 1.2*(-60) + 1.6*(-25) = -112 kN
            assert!((loads.unfactored_total_force_kn[2] - (-85.0)).abs() < 1e-9);
            assert!((loads.factored_total_force_kn[2] - (-112.0)).abs() < 1e-9);
            // Unfactored moment: 2*6 + 5 = 17 kN*m; Factored: 1.2*12 + 1.6*5 = 14.4 + 8.0 = 22.4 kN*m
            assert!((loads.unfactored_total_moment_knm[1] - 17.0).abs() < 1e-9);
            assert!((loads.factored_total_moment_knm[1] - 22.4).abs() < 1e-9);

            let dl = w.drawing_list().unwrap();
            assert_eq!(dl.rows.len(), 1);
            assert_eq!(dl.rows[0].sheet_number, "S101");
            assert_eq!(dl.rows[0].latest_revision_number, "1");
            assert_eq!(dl.rows[0].viewport_count, 1);
            assert!(dl.to_markdown().contains("S101"));
            assert!(dl.to_csv().contains("S101"));

            // Serialize & round-trip through bimcraft-rvt + RCEF v1 binary decoder
            let bytes = w.to_bytes().unwrap();
            let mut revit = Revit::from_bytes(bytes.clone(), Limits::default()).unwrap();
            let inv = revit.inventory().unwrap();
            let inv_ids: BTreeSet<u32> = inv.elements.iter().map(|e| e.id).collect();
            for expected_id in [5001u32, 5101, 5102, 5201, 5202, 5210, 5220, 5221, 5230, 5231, 5300] {
                assert!(inv_ids.contains(&expected_id), "release {release}: missing Phase 12 id {expected_id}");
            }
            assert!(inv.elements.iter().any(|e| e.id == 5201 && e.category == CategoryId::AnalyticalNode.as_i64()));
            assert!(inv.elements.iter().any(|e| e.id == 5210 && e.category == CategoryId::AnalyticalMember.as_i64()));
            assert!(inv.elements.iter().any(|e| e.id == 5220 && e.category == CategoryId::LoadCase.as_i64()));
            assert!(inv.elements.iter().any(|e| e.id == 5230 && e.category == CategoryId::StructuralLoad.as_i64()));
            assert!(inv.elements.iter().any(|e| e.id == 5300 && e.category == CategoryId::TitleBlock.as_i64()));

            let mut cfb_doc = cfb::CompoundFile::open(Cursor::new(&bytes)).unwrap();
            let mut paged_buf = Vec::new();
            std::io::Read::read_to_end(&mut cfb_doc.open_stream("/Global/EngineeringFamilyCatalog").unwrap(), &mut paged_buf).unwrap();
            let decoded = decode_engineering_family_catalog(&unpage_cfb_stream(&paged_buf).unwrap()).unwrap();
            assert_eq!(decoded, w.engineering_family_catalog().unwrap());
        }
    }

    #[test]
    fn phase12_negative_and_adversarial_rcef_validation_tests() {
        // 1. Cyclic formula detection
        let mut w_cyc = RvtWriter::new_project(2024, "C:\\Projects\\Cyc.rvt");
        w_cyc
            .add_family_formula(FamilyFormulaSpec { parameter_name: "A".into(), expression: "B + 1".into(), unit_label: "".into() })
            .add_family_formula(FamilyFormulaSpec { parameter_name: "B".into(), expression: "A + 1".into(), unit_label: "".into() });
        assert!(w_cyc.evaluate_family_formulas(&BTreeMap::new()).is_err());

        // 2. Division by zero & negative sqrt rejected
        let mut w_div = RvtWriter::new_project(2024, "C:\\Projects\\Div.rvt");
        w_div.add_family_formula(FamilyFormulaSpec {
            parameter_name: "X".into(),
            expression: "10 / (2 - 2)".into(),
            unit_label: "".into(),
        });
        assert!(w_div.evaluate_family_formulas(&BTreeMap::new()).is_err());

        let mut w_sqrt = RvtWriter::new_project(2024, "C:\\Projects\\Sqrt.rvt");
        w_sqrt.add_family_formula(FamilyFormulaSpec { parameter_name: "X".into(), expression: "sqrt(-4)".into(), unit_label: "".into() });
        assert!(w_sqrt.evaluate_family_formulas(&BTreeMap::new()).is_err());

        // 3. Constraint violation detected
        let mut w_con = RvtWriter::new_project(2024, "C:\\Projects\\Con.rvt");
        w_con
            .add_family_formula(FamilyFormulaSpec { parameter_name: "W".into(), expression: "0.5".into(), unit_label: "m".into() })
            .add_family_constraint(FamilyConstraintSpec {
                id: 5001,
                name: "MinW".into(),
                kind: FamilyConstraintKind::MinMaxBound,
                parameter_name: "W".into(),
                target_element_ids: vec![],
                min_value: Some(0.8),
                max_value: Some(1.5),
                locked_value: None,
                locked: true,
                partition_id: None,
            });
        let eval = w_con.evaluate_family_formulas(&BTreeMap::new()).unwrap();
        assert!(!eval.all_constraints_satisfied);

        // 4. Degenerate analytical member (zero length / same node) & spring stiffness rules
        assert!(
            validate_engineering_family_catalog(&EngineeringFamilyCatalog {
                analytical_nodes: vec![AnalyticalNodeSpec {
                    id: 100,
                    position_m: [0.0, 0.0, 0.0],
                    support: BoundarySupportKind::Spring,
                    translational_stiffness_kn_per_m: None, // missing stiffness for Spring
                    partition_id: None,
                }],
                ..Default::default()
            })
            .is_err()
        );

        assert!(
            validate_engineering_family_catalog(&EngineeringFamilyCatalog {
                analytical_nodes: vec![
                    AnalyticalNodeSpec {
                        id: 100,
                        position_m: [0.0, 0.0, 0.0],
                        support: BoundarySupportKind::Pinned,
                        translational_stiffness_kn_per_m: None,
                        partition_id: None
                    },
                    AnalyticalNodeSpec {
                        id: 101,
                        position_m: [0.0, 0.0, 0.0],
                        support: BoundarySupportKind::Free,
                        translational_stiffness_kn_per_m: None,
                        partition_id: None
                    },
                ],
                analytical_members: vec![AnalyticalMemberSpec {
                    id: 102,
                    physical_element_id: None,
                    start_node_id: 100,
                    end_node_id: 101,
                    section_name: "W12x26".into(),
                    area_cm2: 49.0,
                    ix_cm4: 8500.0,
                    iy_cm4: 720.0,
                    elastic_modulus_mpa: 200_000.0,
                    start_release: EndReleaseKind::Pinned,
                    end_release: EndReleaseKind::Pinned,
                    partition_id: None,
                }],
                ..Default::default()
            })
            .is_err()
        );

        // 5. Duplicate titleblock on same sheet & invalid electrical phases
        assert!(
            validate_engineering_family_catalog(&EngineeringFamilyCatalog {
                title_blocks: vec![
                    TitleBlockSpec {
                        id: 300,
                        sheet_id: 4200,
                        family_name: "TB".into(),
                        type_name: "D".into(),
                        paper_size: PaperSizeSpec::ArchD,
                        width_mm: 914.4,
                        height_mm: 609.6,
                        drawn_by: "".into(),
                        checked_by: "".into(),
                        designed_by: "".into(),
                        approved_by: "".into(),
                        issue_date: "".into(),
                        project_number: "".into(),
                        project_name: "".into(),
                        client_name: "".into(),
                        scale_label: "1:100".into(),
                        custom_parameters: vec![],
                        partition_id: None,
                    },
                    TitleBlockSpec {
                        id: 301,
                        sheet_id: 4200,
                        family_name: "TB2".into(),
                        type_name: "D".into(),
                        paper_size: PaperSizeSpec::ArchD,
                        width_mm: 914.4,
                        height_mm: 609.6,
                        drawn_by: "".into(),
                        checked_by: "".into(),
                        designed_by: "".into(),
                        approved_by: "".into(),
                        issue_date: "".into(),
                        project_number: "".into(),
                        project_name: "".into(),
                        client_name: "".into(),
                        scale_label: "1:100".into(),
                        custom_parameters: vec![],
                        partition_id: None,
                    },
                ],
                ..Default::default()
            })
            .is_err()
        );

        assert!(
            validate_engineering_family_catalog(&EngineeringFamilyCatalog {
                electrical_circuit_loads: vec![ElectricalCircuitLoadSpec {
                    id: 200,
                    system_id: None,
                    panel_name: "LP-1".into(),
                    circuit_number: "1".into(),
                    description: "Bad Phase".into(),
                    voltage_v: 120.0,
                    phases: 2, // must be 1 or 3
                    power_factor: 0.9,
                    apparent_load_va: 1000.0,
                    demand_factor: 1.0,
                    breaker_rating_a: 20.0,
                    wire_size_awg: "#12".into(),
                    partition_id: None,
                }],
                ..Default::default()
            })
            .is_err()
        );

        // 6. Lazy if() branch safety + trig in degrees + CSV formula neutralization
        let mut w_trig = RvtWriter::new_family(
            2024,
            "C:\\Families\\ParametricWindow.rfa",
            CategoryId::Window,
            FeetBox::from_feet([0.0, 0.0, 0.0], [3.0, 0.5, 5.0]).unwrap(),
        );
        w_trig
            .add_family_formula(FamilyFormulaSpec {
                parameter_name: "SafeRatio".into(),
                expression: "if(Denom != 0, 10 / Denom, 0)".into(),
                unit_label: "".into(),
            })
            .add_family_formula(FamilyFormulaSpec {
                parameter_name: "Rise".into(),
                expression: "sin(30) * 2 + cos(60) * 2".into(),
                unit_label: "m".into(),
            });
        let mut base = BTreeMap::new();
        base.insert("Denom".to_string(), 0.0);
        let ev = w_trig.evaluate_family_formulas(&base).unwrap();
        assert!((ev.values["SafeRatio"] - 0.0).abs() < 1e-12);
        assert!((ev.values["Rise"] - 2.0).abs() < 1e-9);
        // .rfa family round-trip with EngineeringFamilyCatalog
        let rfa_bytes = w_trig.to_bytes().unwrap();
        let mut rfa_cfb = cfb::CompoundFile::open(Cursor::new(&rfa_bytes)).unwrap();
        let mut rfa_paged = Vec::new();
        std::io::Read::read_to_end(&mut rfa_cfb.open_stream("/Global/EngineeringFamilyCatalog").unwrap(), &mut rfa_paged).unwrap();
        assert_eq!(
            decode_engineering_family_catalog(&unpage_cfb_stream(&rfa_paged).unwrap()).unwrap(),
            w_trig.engineering_family_catalog().unwrap()
        );

        // 7. Adversarial RCEF binary decoder checks: magic, version, EOF, trailing byte, 16 MiB bomb
        assert!(decode_engineering_family_catalog(&gzip(b"NOPE\x01\x00\x00\x00").unwrap()).is_err());
        assert!(decode_engineering_family_catalog(&gzip(b"RCEF\x02\x00\x00\x00").unwrap()).is_err());
        assert!(decode_engineering_family_catalog(&gzip(b"RCEF\x01\x00").unwrap()).is_err());
        let valid_cat = w_trig.engineering_family_catalog().unwrap();
        let valid_gz = encode_engineering_family_catalog(&valid_cat).unwrap();
        let mut raw = Vec::new();
        std::io::Read::read_to_end(&mut flate2::read::GzDecoder::new(&valid_gz[..]), &mut raw).unwrap();
        let mut trailing = raw.clone();
        trailing.push(0xAA);
        assert!(decode_engineering_family_catalog(&gzip(&trailing).unwrap()).is_err());
        let bomb = vec![0u8; MAX_ENGINEERING_FAMILY_CATALOG_DECOMPRESSED_BYTES + 1024];
        assert!(decode_engineering_family_catalog(&gzip(&bomb).unwrap()).is_err());
    }

    #[test]
    fn phase12_formula_parser_and_constraint_edge_cases() {
        // Precedence, right-associative ^, unary +/-, boolean ops, math funcs, pi()
        let mut w = RvtWriter::new_project(2024, "C:\\Projects\\Formulas.rvt");
        w.add_family_formula(FamilyFormulaSpec {
            parameter_name: "Prec".into(),
            expression: "1 + 2 * 3 ^ 2".into(),
            unit_label: "".into(),
        })
        .add_family_formula(FamilyFormulaSpec { parameter_name: "PowRA".into(), expression: "2 ^ 3 ^ 2".into(), unit_label: "".into() })
        .add_family_formula(FamilyFormulaSpec {
            parameter_name: "Unary".into(),
            expression: "-3 + +5 - -(2 + 3)".into(),
            unit_label: "".into(),
        })
        .add_family_formula(FamilyFormulaSpec {
            parameter_name: "BoolAnd".into(),
            expression: "if(and(1 < 2, 3 >= 3, not(0)), 1, 0)".into(),
            unit_label: "".into(),
        })
        .add_family_formula(FamilyFormulaSpec {
            parameter_name: "BoolOr".into(),
            expression: "if(or(0, 2 == 2), 1, 0)".into(),
            unit_label: "".into(),
        })
        .add_family_formula(FamilyFormulaSpec { parameter_name: "BoolNot".into(), expression: "not(1)".into(), unit_label: "".into() })
        .add_family_formula(FamilyFormulaSpec {
            parameter_name: "MathMix".into(),
            expression: "round(2.6) + roundup(2.1) + rounddown(2.9) + abs(-7.5) + min(3, 1, 2) + max(3, 1, 2)".into(),
            unit_label: "".into(),
        })
        .add_family_formula(FamilyFormulaSpec { parameter_name: "PiVal".into(), expression: "pi()".into(), unit_label: "rad".into() })
        .add_family_constraint(FamilyConstraintSpec {
            id: 6001,
            name: "DimLockPass".into(),
            kind: FamilyConstraintKind::DimensionLock,
            parameter_name: "Prec".into(),
            target_element_ids: vec![1001, 1002],
            min_value: None,
            max_value: None,
            locked_value: Some(19.0),
            locked: true,
            partition_id: None,
        });
        let ev = w.evaluate_family_formulas(&BTreeMap::new()).unwrap();
        assert!((ev.values["Prec"] - 19.0).abs() < 1e-12);
        assert!((ev.values["PowRA"] - 512.0).abs() < 1e-12);
        assert!((ev.values["Unary"] - 7.0).abs() < 1e-12);
        assert!((ev.values["BoolAnd"] - 1.0).abs() < 1e-12);
        assert!((ev.values["BoolOr"] - 1.0).abs() < 1e-12);
        assert!((ev.values["BoolNot"] - 0.0).abs() < 1e-12);
        assert!((ev.values["MathMix"] - 19.5).abs() < 1e-12);
        assert!((ev.values["PiVal"] - std::f64::consts::PI).abs() < 1e-12);
        assert!(ev.all_constraints_satisfied);

        // DimensionLock fail
        let mut w_fail = RvtWriter::new_project(2024, "C:\\Projects\\DimLockFail.rvt");
        w_fail
            .add_family_formula(FamilyFormulaSpec { parameter_name: "W".into(), expression: "2.0".into(), unit_label: "m".into() })
            .add_family_constraint(FamilyConstraintSpec {
                id: 6002,
                name: "DimLockFail".into(),
                kind: FamilyConstraintKind::DimensionLock,
                parameter_name: "W".into(),
                target_element_ids: vec![],
                min_value: None,
                max_value: None,
                locked_value: Some(1.5),
                locked: true,
                partition_id: None,
            });
        let ev_fail = w_fail.evaluate_family_formulas(&BTreeMap::new()).unwrap();
        assert!(!ev_fail.all_constraints_satisfied);

        // Formula parser/evaluator negative edge cases
        for bad_expr in
            ["tan(90)", "UnknownVar + 1", "foo(1)", "sin(1, 2)", "1 + 2 3", "1 ! 2", "1e", &format!("{}{}", "(".repeat(40), ")".repeat(40))]
        {
            let mut wb = RvtWriter::new_project(2024, "C:\\Projects\\BadFormula.rvt");
            wb.add_family_formula(FamilyFormulaSpec {
                parameter_name: "X".into(),
                expression: bad_expr.to_string(),
                unit_label: "".into(),
            });
            assert!(wb.evaluate_family_formulas(&BTreeMap::new()).is_err(), "expected error for expr: {bad_expr}");
        }

        // Duplicate formula name & self-cycle A = A + 1
        let mut w_dup = RvtWriter::new_project(2024, "C:\\Projects\\DupFormula.rvt");
        w_dup
            .add_family_formula(FamilyFormulaSpec { parameter_name: "A".into(), expression: "1".into(), unit_label: "".into() })
            .add_family_formula(FamilyFormulaSpec { parameter_name: "A".into(), expression: "2".into(), unit_label: "".into() });
        assert!(w_dup.evaluate_family_formulas(&BTreeMap::new()).is_err());

        let mut w_self = RvtWriter::new_project(2024, "C:\\Projects\\SelfCycle.rvt");
        w_self.add_family_formula(FamilyFormulaSpec { parameter_name: "A".into(), expression: "A + 1".into(), unit_label: "".into() });
        assert!(w_self.evaluate_family_formulas(&BTreeMap::new()).is_err());

        // Constraint validation negatives & unevaluated param
        let bad_constraints = [
            // DimensionLock locked=true without locked_value
            FamilyConstraintSpec {
                id: 6010,
                name: "MissingLockVal".into(),
                kind: FamilyConstraintKind::DimensionLock,
                parameter_name: "W".into(),
                target_element_ids: vec![],
                min_value: None,
                max_value: None,
                locked_value: None,
                locked: true,
                partition_id: None,
            },
            // MinMaxBound with both bounds None
            FamilyConstraintSpec {
                id: 6011,
                name: "NoBounds".into(),
                kind: FamilyConstraintKind::MinMaxBound,
                parameter_name: "W".into(),
                target_element_ids: vec![],
                min_value: None,
                max_value: None,
                locked_value: None,
                locked: false,
                partition_id: None,
            },
            // min > max
            FamilyConstraintSpec {
                id: 6012,
                name: "MinGtMax".into(),
                kind: FamilyConstraintKind::MinMaxBound,
                parameter_name: "W".into(),
                target_element_ids: vec![],
                min_value: Some(5.0),
                max_value: Some(2.0),
                locked_value: None,
                locked: false,
                partition_id: None,
            },
            // Duplicate target_element_ids
            FamilyConstraintSpec {
                id: 6013,
                name: "DupTargets".into(),
                kind: FamilyConstraintKind::EqualityChain,
                parameter_name: "W".into(),
                target_element_ids: vec![101, 101],
                min_value: None,
                max_value: None,
                locked_value: None,
                locked: false,
                partition_id: None,
            },
            // Invalid target element id 0
            FamilyConstraintSpec {
                id: 6014,
                name: "ZeroTarget".into(),
                kind: FamilyConstraintKind::AlignmentLock,
                parameter_name: "W".into(),
                target_element_ids: vec![0],
                min_value: None,
                max_value: None,
                locked_value: None,
                locked: false,
                partition_id: None,
            },
        ];
        for c in bad_constraints {
            assert!(c.validate().is_err(), "expected constraint {} to fail validation", c.name);
        }

        // Constraint referencing unevaluated param
        let mut w_uneval = RvtWriter::new_project(2024, "C:\\Projects\\Uneval.rvt");
        w_uneval.add_family_constraint(FamilyConstraintSpec {
            id: 6015,
            name: "UnevalParam".into(),
            kind: FamilyConstraintKind::MinMaxBound,
            parameter_name: "MissingParam".into(),
            target_element_ids: vec![],
            min_value: Some(1.0),
            max_value: None,
            locked_value: None,
            locked: false,
            partition_id: None,
        });
        assert!(w_uneval.evaluate_family_formulas(&BTreeMap::new()).is_err());
    }

    #[test]
    fn phase12_mep_structural_titleblock_cross_ref_and_csv_tests() {
        let base_writer = || {
            let mut w = RvtWriter::new_project(2024, "C:\\Projects\\CrossRef.rvt");
            w.add_level(LevelSpec { id: 1001, name: "Level 1".into(), elevation_feet: 0.0, building_story: true });
            w.add_element(ElementSpec {
                id: 1101,
                category: CategoryId::Door,
                bbox: FeetBox::from_feet([6.0, 0.0, 0.0], [9.0, 1.0, 7.0]).unwrap(),
                refs: vec![1001],
                placed: true,
            });
            w.add_mep_fitting(MepFittingSpec {
                id: 3100,
                kind: MepFittingKind::DuctFitting,
                level_id: 1001,
                min_m: [1.0, 1.0, 2.5],
                max_m: [1.5, 1.5, 3.0],
                connectors_m: vec![[1.0, 1.25, 2.75]],
                symbol_id: None,
                type_name: None,
            })
            .unwrap();
            w.add_mep_fitting(MepFittingSpec {
                id: 3101,
                kind: MepFittingKind::PipeFitting,
                level_id: 1001,
                min_m: [2.0, 1.0, 2.5],
                max_m: [2.2, 1.2, 2.7],
                connectors_m: vec![[2.0, 1.1, 2.6]],
                symbol_id: None,
                type_name: None,
            })
            .unwrap();
            w.add_mep_system_type(MepSystemTypeSpec {
                id: 3200,
                name: "Supply Air".into(),
                abbreviation: "SA".into(),
                classification: MepSystemClassification::SupplyAir,
                color_rgb: None,
                material_id: None,
                fluid_temp_k: None,
            })
            .unwrap();
            w.add_mep_system(MepSystemSpec {
                id: 3201,
                name: "SA-1".into(),
                type_id: 3200,
                member_ids: vec![3100],
                design_flow_l_s: Some(300.0),
                design_load_va: None,
                voltage_v: None,
            })
            .unwrap();
            w.add_mep_system_type(MepSystemTypeSpec {
                id: 3202,
                name: "Domestic Cold Water".into(),
                abbreviation: "DCW".into(),
                classification: MepSystemClassification::DomesticColdWater,
                color_rgb: None,
                material_id: None,
                fluid_temp_k: None,
            })
            .unwrap();
            w.add_mep_system(MepSystemSpec {
                id: 3203,
                name: "DCW-1".into(),
                type_id: 3202,
                member_ids: vec![3101],
                design_flow_l_s: Some(12.0),
                design_load_va: None,
                voltage_v: None,
            })
            .unwrap();
            w.add_mep_system_type(MepSystemTypeSpec {
                id: 3210,
                name: "Power".into(),
                abbreviation: "PWR".into(),
                classification: MepSystemClassification::Power,
                color_rgb: None,
                material_id: None,
                fluid_temp_k: None,
            })
            .unwrap();
            w.add_mep_system(MepSystemSpec {
                id: 3211,
                name: "LP-1".into(),
                type_id: 3210,
                member_ids: vec![],
                design_flow_l_s: None,
                design_load_va: Some(1200.0),
                voltage_v: Some(120.0),
            })
            .unwrap();
            w.add_sheet(SheetSpec {
                id: 4200,
                sheet_number: "A101".into(),
                sheet_name: "FLOOR PLAN".into(),
                width_mm: 914.4,
                height_mm: 609.6,
                title_block_name: "Fallback TB".into(),
                viewports: vec![],
            })
            .unwrap();
            w
        };

        // 1. Piping velocity exceedance (> 2.4 m/s) + drawing_list fallback (no titleblock, no revisions)
        let mut w_pipe = base_writer();
        w_pipe.add_mep_fitting_hydraulic(MepFittingHydraulicSpec {
            fitting_id: 3101,
            system_id: 3203,
            kind: MepFittingHydraulicKind::Valve,
            loss_coefficient_k: 1.5,
            equivalent_length_m: 4.0,
            design_flow_lps: 12.0,
            velocity_mps: 3.1, // > 2.4 m/s piping limit
            pressure_drop_pa: 180.0,
            insulation_thickness_mm: 25.0,
            lining_thickness_mm: 0.0,
        });
        let pipe_hyd = w_pipe.analyze_mep_hydraulics(3203).unwrap();
        assert!(pipe_hyd.velocity_exceeded);
        assert!((pipe_hyd.velocity_limit_mps - 2.4).abs() < 1e-12);
        assert!(w_pipe.analyze_mep_hydraulics(3211).is_err()); // Electrical rejected
        assert!(w_pipe.analyze_mep_hydraulics(9999).is_err()); // Unknown system
        let dl_fallback = w_pipe.drawing_list().unwrap();
        assert_eq!(dl_fallback.rows.len(), 1);
        assert_eq!(dl_fallback.rows[0].title_block_name, "Fallback TB");
        assert_eq!(dl_fallback.rows[0].latest_revision_number, "");
        assert!(w_pipe.to_bytes().is_ok());

        // 2. validate_phase12() cross-reference failures via w.to_bytes()
        // 2a. Unknown fitting_id
        let mut w = base_writer();
        w.add_mep_fitting_hydraulic(MepFittingHydraulicSpec {
            fitting_id: 9999,
            system_id: 3201,
            kind: MepFittingHydraulicKind::Elbow90,
            loss_coefficient_k: 0.2,
            equivalent_length_m: 1.0,
            design_flow_lps: 10.0,
            velocity_mps: 2.0,
            pressure_drop_pa: 5.0,
            insulation_thickness_mm: 0.0,
            lining_thickness_mm: 0.0,
        });
        assert!(w.to_bytes().is_err());

        // 2b. Unknown system_id
        let mut w = base_writer();
        w.add_mep_fitting_hydraulic(MepFittingHydraulicSpec {
            fitting_id: 3100,
            system_id: 9999,
            kind: MepFittingHydraulicKind::Elbow90,
            loss_coefficient_k: 0.2,
            equivalent_length_m: 1.0,
            design_flow_lps: 10.0,
            velocity_mps: 2.0,
            pressure_drop_pa: 5.0,
            insulation_thickness_mm: 0.0,
            lining_thickness_mm: 0.0,
        });
        assert!(w.to_bytes().is_err());

        // 2c. Hydraulic bound to Electrical system
        let mut w = base_writer();
        w.add_mep_fitting_hydraulic(MepFittingHydraulicSpec {
            fitting_id: 3100,
            system_id: 3211,
            kind: MepFittingHydraulicKind::Elbow90,
            loss_coefficient_k: 0.2,
            equivalent_length_m: 1.0,
            design_flow_lps: 10.0,
            velocity_mps: 2.0,
            pressure_drop_pa: 5.0,
            insulation_thickness_mm: 0.0,
            lining_thickness_mm: 0.0,
        });
        assert!(w.to_bytes().is_err());

        // 2d. Discipline mismatch: PipeFitting bound to HVAC system
        let mut w = base_writer();
        w.add_mep_fitting_hydraulic(MepFittingHydraulicSpec {
            fitting_id: 3101,
            system_id: 3201,
            kind: MepFittingHydraulicKind::Elbow90,
            loss_coefficient_k: 0.2,
            equivalent_length_m: 1.0,
            design_flow_lps: 10.0,
            velocity_mps: 2.0,
            pressure_drop_pa: 5.0,
            insulation_thickness_mm: 0.0,
            lining_thickness_mm: 0.0,
        });
        assert!(w.to_bytes().is_err());

        // 2e. Fitting NOT in sys.member_ids
        let mut w = base_writer();
        w.add_mep_fitting(MepFittingSpec {
            id: 3102,
            kind: MepFittingKind::DuctFitting,
            level_id: 1001,
            min_m: [3.0, 1.0, 2.5],
            max_m: [3.5, 1.5, 3.0],
            connectors_m: vec![[3.0, 1.25, 2.75]],
            symbol_id: None,
            type_name: None,
        })
        .unwrap();
        w.add_mep_fitting_hydraulic(MepFittingHydraulicSpec {
            fitting_id: 3102,
            system_id: 3201,
            kind: MepFittingHydraulicKind::Elbow90,
            loss_coefficient_k: 0.2,
            equivalent_length_m: 1.0,
            design_flow_lps: 10.0,
            velocity_mps: 2.0,
            pressure_drop_pa: 5.0,
            insulation_thickness_mm: 0.0,
            lining_thickness_mm: 0.0,
        });
        assert!(w.to_bytes().is_err());

        // 2f. Electrical circuit bound to HVAC system
        let mut w = base_writer();
        w.add_electrical_circuit_load(ElectricalCircuitLoadSpec {
            id: 5101,
            system_id: Some(3201),
            panel_name: "LP-1".into(),
            circuit_number: "1".into(),
            description: "Wrong Sys".into(),
            voltage_v: 120.0,
            phases: 1,
            power_factor: 0.9,
            apparent_load_va: 1000.0,
            demand_factor: 1.0,
            breaker_rating_a: 20.0,
            wire_size_awg: "#12".into(),
            partition_id: None,
        });
        assert!(w.to_bytes().is_err());

        // 2g. AnalyticalMember physical_element_id unknown or non-structural (Door 1101)
        for bad_pid in [9999u32, 1101] {
            let mut w = base_writer();
            w.add_analytical_node(AnalyticalNodeSpec {
                id: 5201,
                position_m: [0.0, 0.0, 0.0],
                support: BoundarySupportKind::Pinned,
                translational_stiffness_kn_per_m: None,
                partition_id: None,
            })
            .add_analytical_node(AnalyticalNodeSpec {
                id: 5202,
                position_m: [4.0, 0.0, 0.0],
                support: BoundarySupportKind::RollerX,
                translational_stiffness_kn_per_m: None,
                partition_id: None,
            })
            .add_analytical_member(AnalyticalMemberSpec {
                id: 5210,
                physical_element_id: Some(bad_pid),
                start_node_id: 5201,
                end_node_id: 5202,
                section_name: "W14x22".into(),
                area_cm2: 41.9,
                ix_cm4: 8280.0,
                iy_cm4: 291.0,
                elastic_modulus_mpa: 200_000.0,
                start_release: EndReleaseKind::Pinned,
                end_release: EndReleaseKind::Pinned,
                partition_id: None,
            });
            assert!(w.to_bytes().is_err(), "expected bad physical_element_id {bad_pid} to fail");
        }

        // 2h. Unknown title_block.sheet_id & dimension mismatch > 1.0 mm
        for (sid, w_mm) in [(9999u32, 914.4), (4200, 916.5)] {
            let mut w = base_writer();
            w.add_title_block(TitleBlockSpec {
                id: 5300,
                sheet_id: sid,
                family_name: "TB".into(),
                type_name: "D".into(),
                paper_size: PaperSizeSpec::ArchD,
                width_mm: w_mm,
                height_mm: 609.6,
                drawn_by: "".into(),
                checked_by: "".into(),
                designed_by: "".into(),
                approved_by: "".into(),
                issue_date: "".into(),
                project_number: "".into(),
                project_name: "".into(),
                client_name: "".into(),
                scale_label: "1:100".into(),
                custom_parameters: vec![],
                partition_id: None,
            });
            assert!(w.to_bytes().is_err());
        }

        // 2i. Cross-collection duplicate ElementId (node reuses sheet id 4200)
        let mut w = base_writer();
        w.add_analytical_node(AnalyticalNodeSpec {
            id: 4200,
            position_m: [0.0, 0.0, 0.0],
            support: BoundarySupportKind::Pinned,
            translational_stiffness_kn_per_m: None,
            partition_id: None,
        });
        assert!(w.to_bytes().is_err());

        // 3. MEP insulation/lining caps, duplicate fitting_id, panel unknown/duplicate, CSV injection neutralization
        assert!(
            MepFittingHydraulicSpec {
                fitting_id: 3100,
                system_id: 3201,
                kind: MepFittingHydraulicKind::Elbow90,
                loss_coefficient_k: 0.2,
                equivalent_length_m: 1.0,
                design_flow_lps: 10.0,
                velocity_mps: 2.0,
                pressure_drop_pa: 5.0,
                insulation_thickness_mm: 501.0,
                lining_thickness_mm: 0.0,
            }
            .validate()
            .is_err()
        );
        assert!(
            MepFittingHydraulicSpec {
                fitting_id: 3100,
                system_id: 3201,
                kind: MepFittingHydraulicKind::Elbow90,
                loss_coefficient_k: 0.2,
                equivalent_length_m: 1.0,
                design_flow_lps: 10.0,
                velocity_mps: 2.0,
                pressure_drop_pa: 5.0,
                insulation_thickness_mm: 0.0,
                lining_thickness_mm: 201.0,
            }
            .validate()
            .is_err()
        );
        assert!(
            validate_engineering_family_catalog(&EngineeringFamilyCatalog {
                mep_fitting_hydraulics: vec![
                    MepFittingHydraulicSpec {
                        fitting_id: 3100,
                        system_id: 3201,
                        kind: MepFittingHydraulicKind::Elbow90,
                        loss_coefficient_k: 0.2,
                        equivalent_length_m: 1.0,
                        design_flow_lps: 10.0,
                        velocity_mps: 2.0,
                        pressure_drop_pa: 5.0,
                        insulation_thickness_mm: 0.0,
                        lining_thickness_mm: 0.0,
                    },
                    MepFittingHydraulicSpec {
                        fitting_id: 3100,
                        system_id: 3201,
                        kind: MepFittingHydraulicKind::Elbow45,
                        loss_coefficient_k: 0.1,
                        equivalent_length_m: 0.5,
                        design_flow_lps: 10.0,
                        velocity_mps: 2.0,
                        pressure_drop_pa: 2.5,
                        insulation_thickness_mm: 0.0,
                        lining_thickness_mm: 0.0,
                    },
                ],
                ..Default::default()
            })
            .is_err()
        );

        // CSV formula injection neutralization (=, +, -, @, leading space " =CMD()", commas/quotes)
        let mut w_csv = base_writer();
        for (idx, desc) in ["=SUM(A1:A2)", "+1+1", "-2*3", "@CMD", " =CMD()", "Load, \"Main\" A"].iter().enumerate() {
            w_csv.add_electrical_circuit_load(ElectricalCircuitLoadSpec {
                id: 5110 + idx as u32,
                system_id: None,
                panel_name: "LP-CSV".into(),
                circuit_number: format!("{}", idx + 1),
                description: (*desc).to_string(),
                voltage_v: 120.0,
                phases: 1,
                power_factor: 1.0,
                apparent_load_va: 1200.0,
                demand_factor: 1.0,
                breaker_rating_a: 20.0,
                wire_size_awg: "#12".into(),
                partition_id: None,
            });
        }
        assert!(w_csv.analyze_electrical_panel("NO-SUCH-PANEL").is_err());
        let csv_out = w_csv.analyze_electrical_panel("LP-CSV").unwrap().to_csv();
        assert!(csv_out.contains("'=SUM(A1:A2)"));
        assert!(csv_out.contains("'+1+1"));
        assert!(csv_out.contains("'-2*3"));
        assert!(csv_out.contains("'@CMD"));
        assert!(csv_out.contains("' =CMD()"));
        assert!(csv_out.contains("\"Load, \"\"Main\"\" A\""));

        // Duplicate (panel_name, circuit_number) rejected
        w_csv.add_electrical_circuit_load(ElectricalCircuitLoadSpec {
            id: 5199,
            system_id: None,
            panel_name: "LP-CSV".into(),
            circuit_number: "1".into(),
            description: "Dup".into(),
            voltage_v: 120.0,
            phases: 1,
            power_factor: 1.0,
            apparent_load_va: 600.0,
            demand_factor: 1.0,
            breaker_rating_a: 20.0,
            wire_size_awg: "#12".into(),
            partition_id: None,
        });
        assert!(w_csv.to_bytes().is_err());

        // 4. Structural analytical negative cases & finite overflow checks
        // Spring [0,0,0] / negative stiffness; non-Spring with Some(stiffness)
        assert!(
            AnalyticalNodeSpec {
                id: 1,
                position_m: [0.0; 3],
                support: BoundarySupportKind::Spring,
                translational_stiffness_kn_per_m: Some([0.0, 0.0, 0.0]),
                partition_id: None,
            }
            .validate()
            .is_err()
        );
        assert!(
            AnalyticalNodeSpec {
                id: 1,
                position_m: [0.0; 3],
                support: BoundarySupportKind::Spring,
                translational_stiffness_kn_per_m: Some([-1.0, 10.0, 10.0]),
                partition_id: None,
            }
            .validate()
            .is_err()
        );
        assert!(
            AnalyticalNodeSpec {
                id: 1,
                position_m: [0.0; 3],
                support: BoundarySupportKind::Pinned,
                translational_stiffness_kn_per_m: Some([10.0, 10.0, 10.0]),
                partition_id: None,
            }
            .validate()
            .is_err()
        );

        // LineLoad targeting node, PointLoad targeting member, unknown load_case_id, start==end, duplicate load_case.name
        let n1 = AnalyticalNodeSpec {
            id: 10,
            position_m: [0.0, 0.0, 0.0],
            support: BoundarySupportKind::Pinned,
            translational_stiffness_kn_per_m: None,
            partition_id: None,
        };
        let n2 = AnalyticalNodeSpec {
            id: 11,
            position_m: [5.0, 0.0, 0.0],
            support: BoundarySupportKind::RollerX,
            translational_stiffness_kn_per_m: None,
            partition_id: None,
        };
        let m1 = AnalyticalMemberSpec {
            id: 20,
            physical_element_id: None,
            start_node_id: 10,
            end_node_id: 11,
            section_name: "W12x26".into(),
            area_cm2: 49.0,
            ix_cm4: 8500.0,
            iy_cm4: 720.0,
            elastic_modulus_mpa: 200_000.0,
            start_release: EndReleaseKind::Pinned,
            end_release: EndReleaseKind::Pinned,
            partition_id: None,
        };
        let lc1 = LoadCaseSpec { id: 30, name: "DL".into(), category: LoadCaseCategory::Dead, load_factor: 1.2 };
        // LineLoad targeting node 10
        assert!(
            validate_engineering_family_catalog(&EngineeringFamilyCatalog {
                analytical_nodes: vec![n1.clone(), n2.clone()],
                analytical_members: vec![m1.clone()],
                load_cases: vec![lc1.clone()],
                structural_loads: vec![StructuralLoadSpec {
                    id: 40,
                    load_case_id: 30,
                    target_id: 10,
                    kind: StructuralLoadKind::LineLoad,
                    force_kn: [0.0, 0.0, -5.0],
                    moment_knm: [0.0; 3],
                    partition_id: None,
                }],
                ..Default::default()
            })
            .is_err()
        );
        // PointLoad targeting member 20
        assert!(
            validate_engineering_family_catalog(&EngineeringFamilyCatalog {
                analytical_nodes: vec![n1.clone(), n2.clone()],
                analytical_members: vec![m1.clone()],
                load_cases: vec![lc1.clone()],
                structural_loads: vec![StructuralLoadSpec {
                    id: 41,
                    load_case_id: 30,
                    target_id: 20,
                    kind: StructuralLoadKind::PointLoad,
                    force_kn: [0.0, 0.0, -5.0],
                    moment_knm: [0.0; 3],
                    partition_id: None,
                }],
                ..Default::default()
            })
            .is_err()
        );
        // Unknown load_case_id
        assert!(
            validate_engineering_family_catalog(&EngineeringFamilyCatalog {
                analytical_nodes: vec![n1.clone(), n2.clone()],
                analytical_members: vec![m1.clone()],
                load_cases: vec![lc1.clone()],
                structural_loads: vec![StructuralLoadSpec {
                    id: 42,
                    load_case_id: 999,
                    target_id: 10,
                    kind: StructuralLoadKind::PointLoad,
                    force_kn: [0.0, 0.0, -5.0],
                    moment_knm: [0.0; 3],
                    partition_id: None,
                }],
                ..Default::default()
            })
            .is_err()
        );
        // Unknown start_node_id / start == end
        assert!(
            validate_engineering_family_catalog(&EngineeringFamilyCatalog {
                analytical_nodes: vec![n1.clone()],
                analytical_members: vec![m1.clone()],
                ..Default::default()
            })
            .is_err()
        );
        let mut m_same = m1.clone();
        m_same.end_node_id = 10;
        assert!(m_same.validate().is_err());
        // Duplicate load_case.name
        assert!(
            validate_engineering_family_catalog(&EngineeringFamilyCatalog {
                load_cases: vec![
                    lc1.clone(),
                    LoadCaseSpec { id: 31, name: "DL".into(), category: LoadCaseCategory::Live, load_factor: 1.6 },
                ],
                ..Default::default()
            })
            .is_err()
        );

        // 5. Titleblock custom_parameters negative tests (empty key, duplicate key)
        for bad_cp in
            [vec![("".to_string(), "v".to_string())], vec![("K".to_string(), "1".to_string()), ("K".to_string(), "2".to_string())]]
        {
            assert!(
                TitleBlockSpec {
                    id: 5301,
                    sheet_id: 4200,
                    family_name: "TB".into(),
                    type_name: "D".into(),
                    paper_size: PaperSizeSpec::ArchD,
                    width_mm: 914.4,
                    height_mm: 609.6,
                    drawn_by: "".into(),
                    checked_by: "".into(),
                    designed_by: "".into(),
                    approved_by: "".into(),
                    issue_date: "".into(),
                    project_number: "".into(),
                    project_name: "".into(),
                    client_name: "".into(),
                    scale_label: "1:100".into(),
                    custom_parameters: bad_cp,
                    partition_id: None,
                }
                .validate()
                .is_err()
            );
        }

        // 6. Finite overflow fail-closed in electrical analyzer
        let mut w_ovf = RvtWriter::new_project(2024, "C:\\Projects\\Ovf.rvt");
        w_ovf.add_electrical_circuit_load(ElectricalCircuitLoadSpec {
            id: 5150,
            system_id: None,
            panel_name: "OVF".into(),
            circuit_number: "1".into(),
            description: "Huge".into(),
            voltage_v: 1e-308,
            phases: 1,
            power_factor: 1.0,
            apparent_load_va: f64::MAX / 2.0,
            demand_factor: 1.0,
            breaker_rating_a: 20.0,
            wire_size_awg: "#12".into(),
            partition_id: None,
        });
        assert!(w_ovf.analyze_electrical_panel("OVF").is_err());
    }

    #[test]
    fn phase12_adversarial_rcef_raw_byte_corruption_tests() {
        let decode_raw = |raw: &[u8]| decode_engineering_family_catalog(&gzip(raw).unwrap());

        // Helper to start a valid RCEF v1 header
        let hdr = || {
            let mut b = Vec::new();
            b.extend_from_slice(b"RCEF");
            b.extend_from_slice(&1u32.to_le_bytes());
            b
        };
        let push_zeros = |b: &mut Vec<u8>, n_u32: usize| {
            for _ in 0..n_u32 {
                b.extend_from_slice(&0u32.to_le_bytes());
            }
        };
        let push_s = |b: &mut Vec<u8>, s: &str| {
            b.extend_from_slice(&(s.len() as u32).to_le_bytes());
            b.extend_from_slice(s.as_bytes());
        };

        // 1. Invalid UTF-8 in formula string
        let mut b = hdr();
        b.extend_from_slice(&1u32.to_le_bytes()); // 1 formula
        b.extend_from_slice(&2u32.to_le_bytes());
        b.extend_from_slice(&[0xFF, 0xFE]); // invalid UTF-8
        assert!(decode_raw(&b).is_err());

        // 2. Oversized count cap (MAX_FORMULAS + 1 = 2049) & oversized string length cap (4097)
        let mut b = hdr();
        b.extend_from_slice(&2049u32.to_le_bytes());
        assert!(decode_raw(&b).is_err());

        let mut b = hdr();
        b.extend_from_slice(&1u32.to_le_bytes());
        b.extend_from_slice(&4097u32.to_le_bytes());
        assert!(decode_raw(&b).is_err());

        // 3. Invalid enum tag (99) on FamilyConstraintKind, invalid Option tag (2) on min_value, invalid bool (2) on locked
        for (bad_kind, bad_opt, bad_bool) in [(99u8, 0u8, 0u8), (0, 2, 0), (0, 0, 2)] {
            let mut b = hdr();
            push_zeros(&mut b, 1); // 0 formulas
            b.extend_from_slice(&1u32.to_le_bytes()); // 1 constraint
            b.extend_from_slice(&1u32.to_le_bytes()); // id
            push_s(&mut b, "C1");
            b.push(bad_kind);
            push_s(&mut b, "W");
            b.extend_from_slice(&0u32.to_le_bytes()); // 0 targets
            b.push(bad_opt); // min_value Option tag
            b.push(0); // max_value
            b.push(0); // locked_value
            b.push(bad_bool); // locked bool
            b.push(0); // partition_id
            push_zeros(&mut b, 7);
            assert!(decode_raw(&b).is_err());
        }

        // 4. Invalid MepFittingHydraulicKind tag (99) & raw f64::NAN
        for (bad_kind, val) in [(99u8, 1.0f64), (0, f64::NAN)] {
            let mut b = hdr();
            push_zeros(&mut b, 2); // formulas, constraints
            b.extend_from_slice(&1u32.to_le_bytes()); // 1 hydraulic
            b.extend_from_slice(&1u32.to_le_bytes()); // fitting_id
            b.extend_from_slice(&2u32.to_le_bytes()); // system_id
            b.push(bad_kind);
            for _ in 0..7 {
                b.extend_from_slice(&val.to_le_bytes());
            }
            push_zeros(&mut b, 6);
            assert!(decode_raw(&b).is_err());
        }

        // 5. Invalid BoundarySupportKind tag (99)
        let mut b = hdr();
        push_zeros(&mut b, 4); // formulas, constraints, hydraulics, circuits
        b.extend_from_slice(&1u32.to_le_bytes()); // 1 analytical node
        b.extend_from_slice(&1u32.to_le_bytes());
        for _ in 0..3 {
            b.extend_from_slice(&0.0f64.to_le_bytes());
        }
        b.push(99); // bad BoundarySupportKind
        b.push(0);
        b.push(0);
        push_zeros(&mut b, 4);
        assert!(decode_raw(&b).is_err());

        // 6. Invalid EndReleaseKind tag (99)
        let mut b = hdr();
        push_zeros(&mut b, 5); // up to members
        b.extend_from_slice(&1u32.to_le_bytes()); // 1 member
        b.extend_from_slice(&1u32.to_le_bytes());
        b.push(0); // physical_element_id
        b.extend_from_slice(&10u32.to_le_bytes());
        b.extend_from_slice(&11u32.to_le_bytes());
        push_s(&mut b, "W12");
        for _ in 0..4 {
            b.extend_from_slice(&1.0f64.to_le_bytes());
        }
        b.push(99); // bad start_release
        b.push(0);
        b.push(0);
        push_zeros(&mut b, 3);
        assert!(decode_raw(&b).is_err());

        // 7. Invalid LoadCaseCategory tag (99)
        let mut b = hdr();
        push_zeros(&mut b, 6); // up to load_cases
        b.extend_from_slice(&1u32.to_le_bytes());
        b.extend_from_slice(&1u32.to_le_bytes());
        push_s(&mut b, "DL");
        b.push(99); // bad LoadCaseCategory
        b.extend_from_slice(&1.2f64.to_le_bytes());
        push_zeros(&mut b, 2);
        assert!(decode_raw(&b).is_err());

        // 8. Invalid StructuralLoadKind tag (99)
        let mut b = hdr();
        push_zeros(&mut b, 7); // up to structural_loads
        b.extend_from_slice(&1u32.to_le_bytes());
        b.extend_from_slice(&1u32.to_le_bytes());
        b.extend_from_slice(&2u32.to_le_bytes());
        b.extend_from_slice(&3u32.to_le_bytes());
        b.push(99); // bad StructuralLoadKind
        for _ in 0..6 {
            b.extend_from_slice(&0.0f64.to_le_bytes());
        }
        b.push(0);
        push_zeros(&mut b, 1);
        assert!(decode_raw(&b).is_err());

        // 9. Invalid PaperSizeSpec tag (99)
        let mut b = hdr();
        push_zeros(&mut b, 8); // up to title_blocks
        b.extend_from_slice(&1u32.to_le_bytes());
        b.extend_from_slice(&1u32.to_le_bytes());
        b.extend_from_slice(&2u32.to_le_bytes());
        push_s(&mut b, "TB");
        push_s(&mut b, "D");
        b.push(99); // bad PaperSizeSpec
        b.extend_from_slice(&914.4f64.to_le_bytes());
        b.extend_from_slice(&609.6f64.to_le_bytes());
        for _ in 0..9 {
            push_s(&mut b, "x");
        }
        b.extend_from_slice(&0u32.to_le_bytes());
        b.push(0);
        assert!(decode_raw(&b).is_err());
    }

    #[test]
    fn phase13_energy_areas_groups_assemblies_details_connections_cross_release_roundtrip() {
        for release in [2023u32, 2024, 2026] {
            let mut w = RvtWriter::new_project(release, format!("C:\\Projects\\Phase13_{release}.rvt"));
            w.add_level(LevelSpec { id: 1001, name: "Level 1".to_string(), elevation_feet: 0.0, building_story: true });
            w.add_element(ElementSpec {
                id: 2001,
                category: CategoryId::Room,
                placed: true,
                bbox: FeetBox::from_feet([0.0, 0.0, 0.0], [32.8, 32.8, 10.0]).unwrap(),
                refs: vec![1001],
            });
            w.add_element(ElementSpec {
                id: 2002,
                category: CategoryId::StructuralColumn,
                placed: true,
                bbox: FeetBox::from_feet([0.0, 0.0, 0.0], [1.0, 1.0, 12.0]).unwrap(),
                refs: vec![1001],
            });
            w.add_element(ElementSpec {
                id: 2003,
                category: CategoryId::Beam,
                placed: true,
                bbox: FeetBox::from_feet([0.0, 0.0, 10.0], [20.0, 1.0, 12.0]).unwrap(),
                refs: vec![1001],
            });
            w.add_view(ViewSpec {
                id: 3001,
                name: "Level 1 Plan".to_string(),
                kind: ViewKind::FloorPlan,
                discipline: ViewDiscipline::Architectural,
                level_id: Some(1001),
                scale: 100,
                phase_id: None,
                crop_box_m: Some(([0.0, 0.0, 0.0], [30.0, 20.0, 4.0])),
            })
            .unwrap();
            w.add_sheet(SheetSpec {
                id: 3002,
                sheet_number: "S101".to_string(),
                sheet_name: "Steel Framing & Prefab".to_string(),
                width_mm: 914.4,
                height_mm: 609.6,
                title_block_name: "ARCH D".to_string(),
                viewports: Vec::new(),
            })
            .unwrap();

            // 1. Energy spaces + HVAC zone (1 conditioned LPD-compliant, 1 conditioned LPD-violating, 1 unconditioned plenum)
            w.add_energy_space(EnergySpaceSpec {
                id: 13001,
                name: "Open Office <North & East> \"A\" '1'".to_string(),
                number: "SP-101".to_string(),
                level_id: 1001,
                room_id: Some(2001),
                condition: SpaceConditionKind::Conditioned,
                floor_area_m2: 100.0,
                volume_m3: 320.0,
                occupant_count: 10.0,
                lighting_w_m2: 8.5,
                equipment_w_m2: 12.0,
                outdoor_air_l_s_person: 8.5,
                heating_setpoint_c: 20.0,
                cooling_setpoint_c: 24.0,
                infiltration_ach: 0.25,
                envelope_surfaces: vec![
                    ThermalEnvelopeSurfaceSpec {
                        kind: EnvelopeSurfaceKind::ExteriorWall,
                        area_m2: 40.0,
                        u_value_w_m2k: 0.35,
                        shgc: None,
                        azimuth_deg: 0.0,
                        tilt_deg: 90.0,
                    },
                    ThermalEnvelopeSurfaceSpec {
                        kind: EnvelopeSurfaceKind::Glazing,
                        area_m2: 20.0,
                        u_value_w_m2k: 1.80,
                        shgc: Some(0.38),
                        azimuth_deg: 90.0,
                        tilt_deg: 90.0,
                    },
                ],
                bbox_min_m: [0.0, 0.0, 0.0],
                bbox_max_m: [10.0, 10.0, 3.2],
                partition_id: Some(23),
            });
            w.add_energy_space(EnergySpaceSpec {
                id: 13002,
                name: "=Studio Lab".to_string(),
                number: "SP-102".to_string(),
                level_id: 1001,
                room_id: None,
                condition: SpaceConditionKind::Conditioned,
                floor_area_m2: 50.0,
                volume_m3: 160.0,
                occupant_count: 4.0,
                lighting_w_m2: 14.0, // exceeds 10.0 W/m2 limit
                equipment_w_m2: 10.0,
                outdoor_air_l_s_person: 7.5,
                heating_setpoint_c: 21.0,
                cooling_setpoint_c: 23.0,
                infiltration_ach: 0.3,
                envelope_surfaces: vec![ThermalEnvelopeSurfaceSpec {
                    kind: EnvelopeSurfaceKind::Roof,
                    area_m2: 50.0,
                    u_value_w_m2k: 0.22,
                    shgc: None,
                    azimuth_deg: 0.0,
                    tilt_deg: 0.0,
                }],
                bbox_min_m: [10.0, 0.0, 0.0],
                bbox_max_m: [15.0, 10.0, 3.2],
                partition_id: Some(23),
            });
            w.add_energy_space(EnergySpaceSpec {
                id: 13003,
                name: "Return Plenum".to_string(),
                number: "PL-101".to_string(),
                level_id: 1001,
                room_id: None,
                condition: SpaceConditionKind::Plenum,
                floor_area_m2: 150.0,
                volume_m3: 120.0,
                occupant_count: 0.0,
                lighting_w_m2: 0.0,
                equipment_w_m2: 0.0,
                outdoor_air_l_s_person: 0.0,
                heating_setpoint_c: 15.0,
                cooling_setpoint_c: 30.0,
                infiltration_ach: 0.1,
                envelope_surfaces: Vec::new(),
                bbox_min_m: [0.0, 0.0, 3.2],
                bbox_max_m: [15.0, 10.0, 4.0],
                partition_id: Some(23),
            });
            w.add_hvac_zone(HvacZoneSpec {
                id: 13010,
                name: "North VAV Zone".to_string(),
                service_kind: HvacServiceKind::Vav,
                space_ids: vec![13001, 13002],
                design_supply_airflow_l_s: 650.0,
                cooling_capacity_w: 3_000.0, // intentionally undersized to test flag
                heating_capacity_w: 15_000.0,
                partition_id: Some(23),
            });

            // 2. Area schemes, areas & color fill scheme
            w.add_area_scheme(AreaSchemeSpec {
                id: 13020,
                name: "Gross Building".to_string(),
                kind: AreaSchemeKind::GrossBuilding,
                description: "Exterior face gross".to_string(),
            });
            w.add_area_scheme(AreaSchemeSpec {
                id: 13021,
                name: "Rentable BOMA".to_string(),
                kind: AreaSchemeKind::RentableBoma,
                description: "BOMA 2017 rentable".to_string(),
            });
            w.add_area(AreaSpec {
                id: 13022,
                scheme_id: 13020,
                level_id: 1001,
                name: "Floor 1 Gross".to_string(),
                number: "G-100".to_string(),
                occupancy: OccupancyGroup::Business,
                custom_load_factor_m2_per_person: None,
                boundary_m: vec![[0.0, 0.0], [20.0, 0.0], [20.0, 10.0], [0.0, 10.0]],
                elevation_m: 0.0,
                partition_id: Some(21),
            });
            w.add_area(AreaSpec {
                id: 13023,
                scheme_id: 13021,
                level_id: 1001,
                name: "+Assembly Hall".to_string(),
                number: "R-101".to_string(),
                occupancy: OccupancyGroup::AssemblyUnconcentrated,
                custom_load_factor_m2_per_person: None,
                boundary_m: vec![[0.0, 0.0], [16.0, 0.0], [16.0, 10.0], [0.0, 10.0]],
                elevation_m: 0.0,
                partition_id: Some(21),
            });
            w.add_color_fill_scheme(ColorFillSchemeSpec {
                id: 13024,
                name: "Occupancy Fill".to_string(),
                category: CategoryId::Area,
                parameter_name: "Occupancy".to_string(),
                swatches: vec![
                    ColorFillSwatchSpec { label: "Business".to_string(), match_value: "Business".to_string(), color_rgb: [180, 210, 245] },
                    ColorFillSwatchSpec { label: "Assembly".to_string(), match_value: "Assembly".to_string(), color_rgb: [245, 200, 160] },
                ],
            });

            // 3. Model Group Type + Instance & Fabrication Assembly
            w.add_model_group_type(ModelGroupTypeSpec {
                id: 13030,
                name: "Typical Structural Bay".to_string(),
                member_ids: vec![2002, 2003],
            });
            w.add_model_group_instance(ModelGroupInstanceSpec {
                id: 13031,
                group_type_id: 13030,
                level_id: 1001,
                transform: Transform3D::from_yaw_deg_m([6.0, 0.0, 0.0], 90.0, false).unwrap(),
                partition_id: Some(21),
            });
            w.add_assembly(AssemblySpec {
                id: 13032,
                name: "Column-Beam Frame B1".to_string(),
                assembly_code: "ASM-S-001".to_string(),
                member_ids: vec![2002, 2003],
                origin_m: [0.0, 0.0, 0.0],
                estimated_mass_kg: 1_450.0,
                sheet_id: Some(3002),
                partition_id: Some(22),
            });

            // 4. 2D Detail Component & Structural Steel Connections (1 passing, 1 overstressed)
            w.add_detail_component(DetailComponentSpec {
                id: 13040,
                view_id: 3001,
                family_name: "W-Wide Flange Section".to_string(),
                type_name: "W18x50".to_string(),
                origin_m: [2.5, 4.0],
                width_m: 0.19,
                height_m: 0.457,
                rotation_deg: 0.0,
                mirrored: false,
                draw_order: 10,
                partition_id: Some(21),
            });
            w.add_structural_connection(StructuralConnectionSpec {
                id: 13050,
                name: "Shear Tab C1-B1".to_string(),
                kind: SteelConnectionKind::ShearTab,
                primary_member_id: 2002,
                secondary_member_id: Some(2003),
                origin_m: [0.2, 0.0, 3.0],
                bolt_grade: BoltGrade::A325,
                bolt_diameter_mm: 20.0,
                bolt_count: 4,
                plate_thickness_mm: 12.0,
                weld_size_mm: 8.0,
                design_shear_kn: 220.0,
                design_tension_kn: 40.0,
                partition_id: Some(22),
            });
            w.add_structural_connection(StructuralConnectionSpec {
                id: 13051,
                name: "Overloaded Moment EndPlate".to_string(),
                kind: SteelConnectionKind::MomentEndPlate,
                primary_member_id: 2002,
                secondary_member_id: Some(2003),
                origin_m: [0.2, 0.0, 3.5],
                bolt_grade: BoltGrade::A325,
                bolt_diameter_mm: 16.0,
                bolt_count: 2,
                plate_thickness_mm: 16.0,
                weld_size_mm: 10.0,
                design_shear_kn: 180.0,
                design_tension_kn: 160.0,
                partition_id: Some(22),
            });

            // Live Energy Analysis + gbXML 6.01
            let energy = w.analyze_energy_performance(-5.0, 35.0, 10.0).unwrap();
            assert_eq!(energy.spaces.len(), 3);
            assert!((energy.total_conditioned_area_m2 - 150.0).abs() < 1e-6);
            assert_eq!(energy.lpd_violations, 1);
            let s0 = &energy.spaces[0];
            assert!((s0.ua_w_k - 50.0).abs() < 1e-6); // 40*0.35 + 20*1.80 = 50 W/K
            assert!((s0.envelope_heating_w - 1250.0).abs() < 1e-6); // 50 * 25
            assert!((s0.envelope_cooling_w - 550.0).abs() < 1e-6); // 50 * 11
            assert!((s0.infiltration_heating_w - 670.0).abs() < 1e-6); // 0.335 * 0.25 * 320 * 25
            assert!((s0.ventilation_l_s - 85.0).abs() < 1e-6); // 10 * 8.5
            assert!((s0.ventilation_heating_w - 2562.75).abs() < 1e-6); // 1.206 * 85 * 25
            assert!((s0.internal_gains_w - 2800.0).abs() < 1e-6); // (8.5+12)*100 + 10*75
            assert!((s0.total_heating_load_w - 4482.75).abs() < 1e-6);
            assert!((s0.total_cooling_load_w - 4772.41).abs() < 1e-6);
            assert!((energy.spaces[2].total_heating_load_w).abs() < 1e-9); // Plenum unconditioned
            assert!((energy.spaces[2].total_cooling_load_w).abs() < 1e-9);
            assert_eq!(energy.zones.len(), 1);
            assert!(energy.zones[0].undersized_cooling);
            assert!(!energy.zones[0].undersized_heating);
            assert!(energy.to_csv().contains("'=Studio Lab"));
            assert!(energy.to_markdown().contains("FAIL"));

            let gbxml = w.export_gbxml().unwrap();
            assert!(gbxml.contains("<gbXML version=\"6.01\""));
            assert!(gbxml.contains("Open Office &lt;North &amp; East&gt; &quot;A&quot; &apos;1&apos;"));
            assert!(gbxml.contains("conditionType=\"Plenum\""));
            assert!(gbxml.contains("zoneIdRef=\"zone-13010\""));
            assert!(gbxml.contains("surfaceType=\"FixedWindow\""));
            assert!(gbxml.contains("<U-value unit=\"WPerSquareMeterK\">1.8000</U-value>"));
            assert!(gbxml.contains("<RectangularGeometry>"));
            assert!(gbxml.contains("<SolarHeatGain unit=\"Fraction\">0.380</SolarHeatGain>"));
            assert!(gbxml.contains("<DesignSupplyAirflow unit=\"LitersPerSecond\">650.00</DesignSupplyAirflow>"));

            // Live IBC Life-Safety Egress + BOMA Efficiency
            let egress = w.analyze_life_safety_egress(true).unwrap();
            assert_eq!(egress.rows.len(), 2);
            assert!((egress.total_gross_area_m2 - 200.0).abs() < 1e-6);
            assert!((egress.total_rentable_area_m2 - 160.0).abs() < 1e-6);
            assert!((egress.total_usable_area_m2 - 0.0).abs() < 1e-9);
            assert!((egress.efficiency_ratio.unwrap() - 0.80).abs() < 1e-6);
            assert_eq!(egress.rows[0].occupant_load, 15); // ceil(200 / 13.94) = 15
            assert_eq!(egress.rows[0].min_exits_required, 1);
            assert!((egress.rows[0].required_egress_width_mm - 915.0).abs() < 1e-6);
            assert_eq!(egress.rows[1].occupant_load, 116); // ceil(160 / 1.39) = 116
            assert_eq!(egress.rows[1].min_exits_required, 2);
            assert!(egress.to_csv().contains("'+Assembly Hall"));

            // Live AISC 360 §J3.7 LRFD Steel Connection Check
            let steel = w.analyze_steel_connections().unwrap();
            assert_eq!(steel.rows.len(), 2);
            let expected_v0 = 0.75 * 4.0 * 372.0 * std::f64::consts::PI * 100.0 / 1000.0;
            let expected_t0 = 0.75 * 4.0 * 620.0 * std::f64::consts::PI * 100.0 / 1000.0;
            assert!((steel.rows[0].phi_rn_shear_kn - expected_v0).abs() < 1e-6);
            assert!((steel.rows[0].phi_rn_tension_kn - expected_t0).abs() < 1e-6);
            assert!((steel.rows[0].combined_utilization - (220.0 / expected_v0)).abs() < 1e-6);
            assert!(steel.rows[0].passing);
            assert!(!steel.rows[1].passing);
            assert_eq!(steel.failing_count, 1);
            assert!(steel.max_utilization > 1.0);
            assert!(steel.to_markdown().contains("OVERSTRESSED"));

            // Full .rvt MS-CFB serialization + bimcraft-rvt open + RCBP v1 round-trip
            let bytes = w.to_bytes().unwrap();
            let mut revit = Revit::from_bytes(bytes.clone(), Limits::default()).unwrap();
            let inv = revit.inventory().unwrap();
            let inv_ids: BTreeSet<u32> = inv.elements.iter().map(|e| e.id).collect();
            for expected_id in [13001u32, 13002, 13003, 13010, 13020, 13021, 13022, 13023, 13031, 13032, 13040, 13050, 13051] {
                assert!(inv_ids.contains(&expected_id), "release {release}: missing Phase 13 id {expected_id}");
            }
            assert!(inv.elements.iter().any(|e| e.id == 13001 && e.category == CategoryId::MepSpace.as_i64()));
            assert!(inv.elements.iter().any(|e| e.id == 13010 && e.category == CategoryId::HvacZone.as_i64()));
            assert!(inv.elements.iter().any(|e| e.id == 13020 && e.category == CategoryId::AreaScheme.as_i64()));
            assert!(inv.elements.iter().any(|e| e.id == 13022 && e.category == CategoryId::Area.as_i64()));
            assert!(inv.elements.iter().any(|e| e.id == 13031 && e.category == CategoryId::ModelGroup.as_i64()));
            assert!(inv.elements.iter().any(|e| e.id == 13032 && e.category == CategoryId::Assembly.as_i64()));
            assert!(inv.elements.iter().any(|e| e.id == 13040 && e.category == CategoryId::DetailComponent.as_i64()));
            assert!(inv.elements.iter().any(|e| e.id == 13050 && e.category == CategoryId::StructuralConnection.as_i64()));

            let mut cfb_doc = cfb::CompoundFile::open(Cursor::new(&bytes)).unwrap();
            let mut paged_buf = Vec::new();
            std::io::Read::read_to_end(&mut cfb_doc.open_stream("/Global/BuildingPerformanceCatalog").unwrap(), &mut paged_buf).unwrap();
            let decoded = decode_building_performance_catalog(&unpage_cfb_stream(&paged_buf).unwrap()).unwrap();
            assert_eq!(decoded, w.building_performance_catalog().unwrap());
        }
    }

    #[test]
    fn phase13_negative_and_adversarial_rcbp_validation_tests() {
        // 1. Glazing without SHGC rejected
        assert!(
            ThermalEnvelopeSurfaceSpec {
                kind: EnvelopeSurfaceKind::Glazing,
                area_m2: 10.0,
                u_value_w_m2k: 1.6,
                shgc: None,
                azimuth_deg: 180.0,
                tilt_deg: 90.0,
            }
            .validate()
            .is_err()
        );

        // 2. Energy space assigned to two HVAC zones rejected
        let sp = EnergySpaceSpec {
            id: 100,
            name: "S1".to_string(),
            number: "101".to_string(),
            level_id: 1,
            room_id: None,
            condition: SpaceConditionKind::Conditioned,
            floor_area_m2: 20.0,
            volume_m3: 60.0,
            occupant_count: 2.0,
            lighting_w_m2: 8.0,
            equipment_w_m2: 5.0,
            outdoor_air_l_s_person: 8.0,
            heating_setpoint_c: 20.0,
            cooling_setpoint_c: 24.0,
            infiltration_ach: 0.2,
            envelope_surfaces: Vec::new(),
            bbox_min_m: [0.0, 0.0, 0.0],
            bbox_max_m: [5.0, 4.0, 3.0],
            partition_id: None,
        };
        assert!(
            validate_building_performance_catalog(&BuildingPerformanceCatalog {
                energy_spaces: vec![sp.clone()],
                hvac_zones: vec![
                    HvacZoneSpec {
                        id: 200,
                        name: "Z1".to_string(),
                        service_kind: HvacServiceKind::Vav,
                        space_ids: vec![100],
                        design_supply_airflow_l_s: 100.0,
                        cooling_capacity_w: 5000.0,
                        heating_capacity_w: 5000.0,
                        partition_id: None,
                    },
                    HvacZoneSpec {
                        id: 201,
                        name: "Z2".to_string(),
                        service_kind: HvacServiceKind::Fcu,
                        space_ids: vec![100],
                        design_supply_airflow_l_s: 100.0,
                        cooling_capacity_w: 5000.0,
                        heating_capacity_w: 5000.0,
                        partition_id: None,
                    },
                ],
                ..Default::default()
            })
            .is_err()
        );

        // 3. Self-intersecting bowtie Area polygon rejected
        assert!(
            AreaSpec {
                id: 300,
                scheme_id: 301,
                level_id: 1,
                name: "Bowtie".to_string(),
                number: "A1".to_string(),
                occupancy: OccupancyGroup::Business,
                custom_load_factor_m2_per_person: None,
                boundary_m: vec![[0.0, 0.0], [10.0, 10.0], [10.0, 0.0], [0.0, 10.0]],
                elevation_m: 0.0,
                partition_id: None,
            }
            .validate()
            .is_err()
        );

        // 4. ColorFillScheme with unsupported category (Wall) rejected
        assert!(
            ColorFillSchemeSpec {
                id: 310,
                name: "Bad".to_string(),
                category: CategoryId::Wall,
                parameter_name: "Type".to_string(),
                swatches: vec![ColorFillSwatchSpec { label: "A".to_string(), match_value: "A".to_string(), color_rgb: [1, 2, 3] }],
            }
            .validate()
            .is_err()
        );

        // 5. ModelGroupType referencing another ModelGroupType rejected (no cyclic group nesting)
        assert!(
            validate_building_performance_catalog(&BuildingPerformanceCatalog {
                model_group_types: vec![
                    ModelGroupTypeSpec { id: 400, name: "G1".to_string(), member_ids: vec![401] },
                    ModelGroupTypeSpec { id: 401, name: "G2".to_string(), member_ids: vec![400] },
                ],
                ..Default::default()
            })
            .is_err()
        );

        // 6. StructuralConnection with secondary == primary or bad bolt count rejected
        assert!(
            StructuralConnectionSpec {
                id: 500,
                name: "BadConn".to_string(),
                kind: SteelConnectionKind::ShearTab,
                primary_member_id: 2002,
                secondary_member_id: Some(2002),
                origin_m: [0.0, 0.0, 0.0],
                bolt_grade: BoltGrade::A325,
                bolt_diameter_mm: 20.0,
                bolt_count: 4,
                plate_thickness_mm: 10.0,
                weld_size_mm: 6.0,
                design_shear_kn: 50.0,
                design_tension_kn: 0.0,
                partition_id: None,
            }
            .validate()
            .is_err()
        );

        // 7. Writer cross-reference failure: unknown view_id on DetailComponent
        let mut w_bad = RvtWriter::new_project(2024, "C:\\Projects\\BadPhase13.rvt");
        w_bad.add_level(LevelSpec { id: 1001, name: "L1".to_string(), elevation_feet: 0.0, building_story: true });
        w_bad.add_detail_component(DetailComponentSpec {
            id: 600,
            view_id: 9999, // missing view
            family_name: "Break Line".to_string(),
            type_name: "Standard".to_string(),
            origin_m: [0.0, 0.0],
            width_m: 1.0,
            height_m: 0.2,
            rotation_deg: 0.0,
            mirrored: false,
            draw_order: 0,
            partition_id: None,
        });
        assert!(w_bad.to_bytes().is_err());

        // 8. Invalid outdoor temperatures rejected by analyze_energy_performance
        assert!(w_bad.analyze_energy_performance(35.0, 20.0, 10.0).is_err());
        assert!(w_bad.analyze_energy_performance(-5.0, 35.0, 0.0).is_err());

        // 9. Adversarial RCBP v1 binary decoder checks: magic, version, EOF, trailing byte, 16 MiB zip bomb
        assert!(decode_building_performance_catalog(&gzip(b"NOPE\x01\x00\x00\x00").unwrap()).is_err());
        assert!(decode_building_performance_catalog(&gzip(b"RCBP\x02\x00\x00\x00").unwrap()).is_err());
        assert!(decode_building_performance_catalog(&gzip(b"RCBP\x01\x00").unwrap()).is_err());
        let valid_gz = encode_building_performance_catalog(&BuildingPerformanceCatalog::default()).unwrap();
        let mut dec = flate2::read::GzDecoder::new(&valid_gz[..]);
        let mut raw = Vec::new();
        std::io::Read::read_to_end(&mut dec, &mut raw).unwrap();
        raw.push(0xAA); // trailing byte
        assert!(decode_building_performance_catalog(&gzip(&raw).unwrap()).is_err());
        let bomb = vec![0u8; MAX_BUILDING_PERFORMANCE_CATALOG_DECOMPRESSED_BYTES + 64];
        assert!(decode_building_performance_catalog(&gzip(&bomb).unwrap()).is_err());

        // 10. Bolt count bounds (0 and 65) + 180-degree collinear fold-back polygon rejected
        for bad_bolts in [0u16, 65] {
            assert!(
                StructuralConnectionSpec {
                    id: 501,
                    name: "BadBolts".to_string(),
                    kind: SteelConnectionKind::ShearTab,
                    primary_member_id: 2002,
                    secondary_member_id: None,
                    origin_m: [0.0, 0.0, 0.0],
                    bolt_grade: BoltGrade::A325,
                    bolt_diameter_mm: 20.0,
                    bolt_count: bad_bolts,
                    plate_thickness_mm: 10.0,
                    weld_size_mm: 6.0,
                    design_shear_kn: 10.0,
                    design_tension_kn: 0.0,
                    partition_id: None,
                }
                .validate()
                .is_err()
            );
        }
        assert!(
            AreaSpec {
                id: 302,
                scheme_id: 301,
                level_id: 1,
                name: "Foldback".to_string(),
                number: "A2".to_string(),
                occupancy: OccupancyGroup::Business,
                custom_load_factor_m2_per_person: None,
                boundary_m: vec![[0.0, 0.0], [10.0, 0.0], [5.0, 0.0], [10.0, 10.0], [0.0, 10.0]],
                elevation_m: 0.0,
                partition_id: None,
            }
            .validate()
            .is_err()
        );
    }

    #[test]
    fn phase13_ibc_egress_aisc_j37_crossref_and_rcbp_enum_corruption_tests() {
        // 1. IBC egress: non-sprinklered (5.08 mm/occ), 3-exit (501..=1000) & 4-exit (>1000),
        //    custom_load_factor, above-floor egress width, and Rentable + Usable without double-counting.
        let mut w = RvtWriter::new_project(2025, "C:\\Projects\\Phase13Egress.rvt");
        w.add_level(LevelSpec { id: 1001, name: "L1".to_string(), elevation_feet: 0.0, building_story: true });
        w.add_area_scheme(AreaSchemeSpec {
            id: 14001,
            name: "Gross".to_string(),
            kind: AreaSchemeKind::GrossBuilding,
            description: String::new(),
        });
        w.add_area_scheme(AreaSchemeSpec {
            id: 14002,
            name: "Rentable".to_string(),
            kind: AreaSchemeKind::RentableBoma,
            description: String::new(),
        });
        w.add_area_scheme(AreaSchemeSpec {
            id: 14003,
            name: "Usable".to_string(),
            kind: AreaSchemeKind::Usable,
            description: String::new(),
        });
        // Gross = 2500 m2 (50x50)
        w.add_area(AreaSpec {
            id: 14010,
            scheme_id: 14001,
            level_id: 1001,
            name: "Gross Floor".to_string(),
            number: "G1".to_string(),
            occupancy: OccupancyGroup::Business,
            custom_load_factor_m2_per_person: None,
            boundary_m: vec![[0.0, 0.0], [50.0, 0.0], [50.0, 50.0], [0.0, 50.0]],
            elevation_m: 0.0,
            partition_id: None,
        });
        // Rentable = 2000 m2 (50x40), custom load factor 2.5 -> 800 occ -> 3 exits, 800 * 5.08 = 4064.0 mm
        w.add_area(AreaSpec {
            id: 14011,
            scheme_id: 14002,
            level_id: 1001,
            name: "Auditorium".to_string(),
            number: "R1".to_string(),
            occupancy: OccupancyGroup::AssemblyUnconcentrated,
            custom_load_factor_m2_per_person: Some(2.5),
            boundary_m: vec![[0.0, 0.0], [50.0, 0.0], [50.0, 40.0], [0.0, 40.0]],
            elevation_m: 0.0,
            partition_id: None,
        });
        // Usable = 1500 m2 (50x30), custom load factor 1.2 -> 1250 occ -> 4 exits, 1250 * 5.08 = 6350.0 mm
        w.add_area(AreaSpec {
            id: 14012,
            scheme_id: 14003,
            level_id: 1001,
            name: "Main Hall".to_string(),
            number: "U1".to_string(),
            occupancy: OccupancyGroup::AssemblyConcentrated,
            custom_load_factor_m2_per_person: Some(1.2),
            boundary_m: vec![[0.0, 0.0], [50.0, 0.0], [50.0, 30.0], [0.0, 30.0]],
            elevation_m: 0.0,
            partition_id: None,
        });
        let eg = w.analyze_life_safety_egress(false).unwrap();
        assert!((eg.total_gross_area_m2 - 2500.0).abs() < 1e-6);
        assert!((eg.total_rentable_area_m2 - 2000.0).abs() < 1e-6);
        assert!((eg.total_usable_area_m2 - 1500.0).abs() < 1e-6);
        // Must NOT double-count Rentable + Usable (2000/2500 = 0.80, not 3500/2500 = 1.40)
        assert!((eg.efficiency_ratio.unwrap() - 0.80).abs() < 1e-6);
        assert_eq!(eg.rows[1].occupant_load, 800);
        assert_eq!(eg.rows[1].min_exits_required, 3);
        assert!((eg.rows[1].required_egress_width_mm - (800.0 * 5.08)).abs() < 1e-6);
        assert_eq!(eg.rows[2].occupant_load, 1250);
        assert_eq!(eg.rows[2].min_exits_required, 4);
        assert!((eg.rows[2].required_egress_width_mm - (1250.0 * 5.08)).abs() < 1e-6);

        // 2. AISC 360 §J3.7 Eq. J3-3a exact interaction test:
        //    At shear_ratio = 0.70 and tension_ratio = 0.70:
        //    SRSS would give sqrt(0.49+0.49)=0.9899 (PASS), whereas Eq. J3-3a gives 0.70/(1.3-0.70)=1.1667 (FAIL).
        let mut ws = RvtWriter::new_project(2025, "C:\\Projects\\Phase13Steel.rvt");
        ws.add_level(LevelSpec { id: 1001, name: "L1".to_string(), elevation_feet: 0.0, building_story: true });
        let phi_v = 0.75 * 4.0 * 372.0 * std::f64::consts::PI * 100.0 / 1000.0;
        let phi_t = 0.75 * 4.0 * 620.0 * std::f64::consts::PI * 100.0 / 1000.0;
        ws.add_structural_connection(StructuralConnectionSpec {
            id: 14101,
            name: "AISC J3-3a Interaction".to_string(),
            kind: SteelConnectionKind::MomentEndPlate,
            primary_member_id: 2002,
            secondary_member_id: None,
            origin_m: [0.0, 0.0, 3.0],
            bolt_grade: BoltGrade::A325,
            bolt_diameter_mm: 20.0,
            bolt_count: 4,
            plate_thickness_mm: 16.0,
            weld_size_mm: 8.0,
            design_shear_kn: 0.70 * phi_v,
            design_tension_kn: 0.70 * phi_t,
            partition_id: None,
        });
        ws.add_structural_connection(StructuralConnectionSpec {
            id: 14102,
            name: "Pure Shear".to_string(),
            kind: SteelConnectionKind::ShearTab,
            primary_member_id: 2002,
            secondary_member_id: None,
            origin_m: [1.0, 0.0, 3.0],
            bolt_grade: BoltGrade::A325,
            bolt_diameter_mm: 20.0,
            bolt_count: 4,
            plate_thickness_mm: 12.0,
            weld_size_mm: 6.0,
            design_shear_kn: 0.85 * phi_v,
            design_tension_kn: 0.0,
            partition_id: None,
        });
        ws.add_structural_connection(StructuralConnectionSpec {
            id: 14103,
            name: "Extreme Shear Plus Tension".to_string(),
            kind: SteelConnectionKind::MomentEndPlate,
            primary_member_id: 2002,
            secondary_member_id: None,
            origin_m: [2.0, 0.0, 3.0],
            bolt_grade: BoltGrade::A325,
            bolt_diameter_mm: 20.0,
            bolt_count: 4,
            plate_thickness_mm: 16.0,
            weld_size_mm: 8.0,
            design_shear_kn: 1.40 * phi_v,
            design_tension_kn: 0.10 * phi_t,
            partition_id: None,
        });
        let sr = ws.analyze_steel_connections().unwrap();
        assert!((sr.rows[0].combined_utilization - (0.70 / 0.60)).abs() < 1e-6);
        assert!(!sr.rows[0].passing);
        assert!((sr.rows[1].combined_utilization - 0.85).abs() < 1e-6);
        assert!(sr.rows[1].passing);
        assert!(sr.rows[2].combined_utilization.is_infinite());
        assert!(!sr.rows[2].passing);

        // 3. Comprehensive writer cross-reference failures via `to_bytes().is_err()`
        let base_writer = || {
            let mut wb = RvtWriter::new_project(2025, "C:\\Projects\\XRef.rvt");
            wb.add_level(LevelSpec { id: 1001, name: "L1".to_string(), elevation_feet: 0.0, building_story: true });
            wb.add_element(ElementSpec {
                id: 2002,
                category: CategoryId::StructuralColumn,
                bbox: FeetBox::from_feet([0.0, 0.0, 0.0], [1.0, 1.0, 10.0]).unwrap(),
                refs: vec![1001],
                placed: true,
            });
            wb
        };
        // 3a. Unknown ModelGroupType.member_ids
        let mut wx = base_writer();
        wx.add_model_group_type(ModelGroupTypeSpec { id: 15001, name: "G".to_string(), member_ids: vec![9999] });
        assert!(wx.to_bytes().is_err());
        // 3b. Unknown ModelGroupInstance.group_type_id
        let mut wx = base_writer();
        wx.add_model_group_instance(ModelGroupInstanceSpec {
            id: 15002,
            group_type_id: 9999,
            level_id: 1001,
            transform: Transform3D::identity(),
            partition_id: None,
        });
        assert!(wx.to_bytes().is_err());
        // 3c. Unknown ModelGroupInstance.level_id
        let mut wx = base_writer();
        wx.add_model_group_type(ModelGroupTypeSpec { id: 15001, name: "G".to_string(), member_ids: vec![2002] });
        wx.add_model_group_instance(ModelGroupInstanceSpec {
            id: 15002,
            group_type_id: 15001,
            level_id: 9999,
            transform: Transform3D::identity(),
            partition_id: None,
        });
        assert!(wx.to_bytes().is_err());
        // 3d. Unknown Assembly.member_ids & unknown Assembly.sheet_id
        let mut wx = base_writer();
        wx.add_assembly(AssemblySpec {
            id: 15003,
            name: "A".to_string(),
            assembly_code: "A-1".to_string(),
            member_ids: vec![9999],
            origin_m: [0.0, 0.0, 0.0],
            estimated_mass_kg: 100.0,
            sheet_id: None,
            partition_id: None,
        });
        assert!(wx.to_bytes().is_err());
        let mut wx = base_writer();
        wx.add_assembly(AssemblySpec {
            id: 15003,
            name: "A".to_string(),
            assembly_code: "A-1".to_string(),
            member_ids: vec![2002],
            origin_m: [0.0, 0.0, 0.0],
            estimated_mass_kg: 100.0,
            sheet_id: Some(9999),
            partition_id: None,
        });
        assert!(wx.to_bytes().is_err());
        // 3e. Unknown EnergySpace.level_id & unknown EnergySpace.room_id
        let mk_sp = |level_id: u32, room_id: Option<u32>| EnergySpaceSpec {
            id: 15004,
            name: "S".to_string(),
            number: "S1".to_string(),
            level_id,
            room_id,
            condition: SpaceConditionKind::Conditioned,
            floor_area_m2: 20.0,
            volume_m3: 60.0,
            occupant_count: 2.0,
            lighting_w_m2: 8.0,
            equipment_w_m2: 5.0,
            outdoor_air_l_s_person: 8.0,
            heating_setpoint_c: 20.0,
            cooling_setpoint_c: 24.0,
            infiltration_ach: 0.2,
            envelope_surfaces: Vec::new(),
            bbox_min_m: [0.0, 0.0, 0.0],
            bbox_max_m: [5.0, 4.0, 3.0],
            partition_id: None,
        };
        let mut wx = base_writer();
        wx.add_energy_space(mk_sp(9999, None));
        assert!(wx.to_bytes().is_err());
        let mut wx = base_writer();
        wx.add_energy_space(mk_sp(1001, Some(9999)));
        assert!(wx.to_bytes().is_err());
        // 3f. Unknown Area.scheme_id & unknown Area.level_id
        let mut wx = base_writer();
        wx.add_area(AreaSpec {
            id: 15005,
            scheme_id: 9999,
            level_id: 1001,
            name: "A".to_string(),
            number: "A1".to_string(),
            occupancy: OccupancyGroup::Business,
            custom_load_factor_m2_per_person: None,
            boundary_m: vec![[0.0, 0.0], [5.0, 0.0], [5.0, 5.0], [0.0, 5.0]],
            elevation_m: 0.0,
            partition_id: None,
        });
        assert!(wx.to_bytes().is_err());
        let mut wx = base_writer();
        wx.add_area_scheme(AreaSchemeSpec {
            id: 15006,
            name: "G".to_string(),
            kind: AreaSchemeKind::GrossBuilding,
            description: String::new(),
        });
        wx.add_area(AreaSpec {
            id: 15005,
            scheme_id: 15006,
            level_id: 9999,
            name: "A".to_string(),
            number: "A1".to_string(),
            occupancy: OccupancyGroup::Business,
            custom_load_factor_m2_per_person: None,
            boundary_m: vec![[0.0, 0.0], [5.0, 0.0], [5.0, 5.0], [0.0, 5.0]],
            elevation_m: 0.0,
            partition_id: None,
        });
        assert!(wx.to_bytes().is_err());
        // 3g. Unknown StructuralConnection.primary_member_id & secondary_member_id
        let mut wx = base_writer();
        wx.add_structural_connection(StructuralConnectionSpec {
            id: 15007,
            name: "C".to_string(),
            kind: SteelConnectionKind::ShearTab,
            primary_member_id: 9999,
            secondary_member_id: None,
            origin_m: [0.0, 0.0, 0.0],
            bolt_grade: BoltGrade::A325,
            bolt_diameter_mm: 20.0,
            bolt_count: 4,
            plate_thickness_mm: 10.0,
            weld_size_mm: 6.0,
            design_shear_kn: 10.0,
            design_tension_kn: 0.0,
            partition_id: None,
        });
        assert!(wx.to_bytes().is_err());
        let mut wx = base_writer();
        wx.add_structural_connection(StructuralConnectionSpec {
            id: 15007,
            name: "C".to_string(),
            kind: SteelConnectionKind::ShearTab,
            primary_member_id: 2002,
            secondary_member_id: Some(9999),
            origin_m: [0.0, 0.0, 0.0],
            bolt_grade: BoltGrade::A325,
            bolt_diameter_mm: 20.0,
            bolt_count: 4,
            plate_thickness_mm: 10.0,
            weld_size_mm: 6.0,
            design_shear_kn: 10.0,
            design_tension_kn: 0.0,
            partition_id: None,
        });
        assert!(wx.to_bytes().is_err());

        // 4. Raw RCBP v1 byte-corruption tests for every enum tag + invalid bool tag (2)
        let decode_raw = |raw: &[u8]| decode_building_performance_catalog(&gzip(raw).unwrap());
        let mut hdr = Vec::new();
        hdr.extend_from_slice(b"RCBP");
        hdr.extend_from_slice(&1u32.to_le_bytes());

        // 4a. Invalid SpaceConditionKind tag (99) + invalid bool tag (2) for opt_u32
        let mut sp_cat = BuildingPerformanceCatalog::default();
        sp_cat.energy_spaces.push(EnergySpaceSpec {
            id: 10,
            name: "S".to_string(),
            number: "1".to_string(),
            level_id: 1,
            room_id: None,
            condition: SpaceConditionKind::Vented,
            floor_area_m2: 10.0,
            volume_m3: 30.0,
            occupant_count: 1.0,
            lighting_w_m2: 5.0,
            equipment_w_m2: 5.0,
            outdoor_air_l_s_person: 5.0,
            heating_setpoint_c: 20.0,
            cooling_setpoint_c: 24.0,
            infiltration_ach: 0.2,
            envelope_surfaces: vec![ThermalEnvelopeSurfaceSpec {
                kind: EnvelopeSurfaceKind::Skylight,
                area_m2: 4.0,
                u_value_w_m2k: 1.5,
                shgc: Some(0.4),
                azimuth_deg: 0.0,
                tilt_deg: 0.0,
            }],
            bbox_min_m: [0.0, 0.0, 0.0],
            bbox_max_m: [2.0, 5.0, 3.0],
            partition_id: None,
        });
        let mut raw_sp = Vec::new();
        std::io::Read::read_to_end(
            &mut flate2::read::GzDecoder::new(&encode_building_performance_catalog(&sp_cat).unwrap()[..]),
            &mut raw_sp,
        )
        .unwrap();
        // Offset: 8 (hdr) + 4 (count) + 4 (id) + 5 ("S") + 5 ("1") + 4 (level_id) = 30 -> room_id opt bool (0), 31 -> SpaceConditionKind (3)
        assert_eq!(raw_sp[30], 0);
        assert_eq!(raw_sp[31], 3);
        let mut bad_bool = raw_sp.clone();
        bad_bool[30] = 2; // invalid bool tag
        assert!(decode_raw(&bad_bool).is_err());
        let mut bad_cond = raw_sp.clone();
        bad_cond[31] = 99; // invalid SpaceConditionKind
        assert!(decode_raw(&bad_cond).is_err());
        // EnvelopeSurfaceKind byte is at 32 + 9*8 (72) + 4 (surf_count) = 108 (value 5 = Skylight)
        assert_eq!(raw_sp[108], 5);
        let mut bad_surf = raw_sp.clone();
        bad_surf[108] = 99; // invalid EnvelopeSurfaceKind
        assert!(decode_raw(&bad_surf).is_err());

        // 4b. Invalid HvacServiceKind tag (99)
        let mut hz_cat = sp_cat.clone();
        hz_cat.hvac_zones.push(HvacZoneSpec {
            id: 20,
            name: "Z".to_string(),
            service_kind: HvacServiceKind::Radiant,
            space_ids: vec![10],
            design_supply_airflow_l_s: 50.0,
            cooling_capacity_w: 1000.0,
            heating_capacity_w: 1000.0,
            partition_id: None,
        });
        let mut raw_hz = Vec::new();
        std::io::Read::read_to_end(
            &mut flate2::read::GzDecoder::new(&encode_building_performance_catalog(&hz_cat).unwrap()[..]),
            &mut raw_hz,
        )
        .unwrap();
        // Locate HvacZone id=20u32 + str "Z" (len=1, 'Z'), next byte is HvacServiceKind (4 = Radiant)
        let hz_marker = [20u8, 0, 0, 0, 1, 0, 0, 0, b'Z'];
        let hz_pos = raw_hz.windows(hz_marker.len()).position(|w| w == hz_marker).unwrap() + hz_marker.len();
        assert_eq!(raw_hz[hz_pos], 2);
        raw_hz[hz_pos] = 99;
        assert!(decode_raw(&raw_hz).is_err());

        // 4c. Invalid AreaSchemeKind & OccupancyGroup tags (99)
        let mut ar_cat = BuildingPerformanceCatalog::default();
        ar_cat.area_schemes.push(AreaSchemeSpec {
            id: 30,
            name: "K".to_string(),
            kind: AreaSchemeKind::Custom,
            description: String::new(),
        });
        ar_cat.areas.push(AreaSpec {
            id: 31,
            scheme_id: 30,
            level_id: 1,
            name: "M".to_string(),
            number: "N".to_string(),
            occupancy: OccupancyGroup::Storage,
            custom_load_factor_m2_per_person: None,
            boundary_m: vec![[0.0, 0.0], [4.0, 0.0], [4.0, 4.0]],
            elevation_m: 0.0,
            partition_id: None,
        });
        let mut raw_ar = Vec::new();
        std::io::Read::read_to_end(
            &mut flate2::read::GzDecoder::new(&encode_building_performance_catalog(&ar_cat).unwrap()[..]),
            &mut raw_ar,
        )
        .unwrap();
        let sch_marker = [30u8, 0, 0, 0, 1, 0, 0, 0, b'K'];
        let sch_pos = raw_ar.windows(sch_marker.len()).position(|w| w == sch_marker).unwrap() + sch_marker.len();
        assert_eq!(raw_ar[sch_pos], 3);
        let mut bad_sch = raw_ar.clone();
        bad_sch[sch_pos] = 99;
        assert!(decode_raw(&bad_sch).is_err());
        let occ_marker = [1u8, 0, 0, 0, b'M', 1, 0, 0, 0, b'N'];
        let occ_pos = raw_ar.windows(occ_marker.len()).position(|w| w == occ_marker).unwrap() + occ_marker.len();
        assert_eq!(raw_ar[occ_pos], 6); // Storage = 6
        let mut bad_occ = raw_ar.clone();
        bad_occ[occ_pos] = 99;
        assert!(decode_raw(&bad_occ).is_err());

        // 4d. Invalid SteelConnectionKind & BoltGrade tags (99)
        let mut sc_cat = BuildingPerformanceCatalog::default();
        sc_cat.structural_connections.push(StructuralConnectionSpec {
            id: 40,
            name: "X".to_string(),
            kind: SteelConnectionKind::SplicePlate,
            primary_member_id: 2002,
            secondary_member_id: None,
            origin_m: [0.0, 0.0, 0.0],
            bolt_grade: BoltGrade::Iso10_9,
            bolt_diameter_mm: 20.0,
            bolt_count: 4,
            plate_thickness_mm: 10.0,
            weld_size_mm: 6.0,
            design_shear_kn: 10.0,
            design_tension_kn: 0.0,
            partition_id: None,
        });
        let mut raw_sc = Vec::new();
        std::io::Read::read_to_end(
            &mut flate2::read::GzDecoder::new(&encode_building_performance_catalog(&sc_cat).unwrap()[..]),
            &mut raw_sc,
        )
        .unwrap();
        let sc_marker = [40u8, 0, 0, 0, 1, 0, 0, 0, b'X'];
        let sc_pos = raw_sc.windows(sc_marker.len()).position(|w| w == sc_marker).unwrap() + sc_marker.len();
        assert_eq!(raw_sc[sc_pos], 4); // Splice = 4
        let mut bad_sc_kind = raw_sc.clone();
        bad_sc_kind[sc_pos] = 99;
        assert!(decode_raw(&bad_sc_kind).is_err());
        // After SteelConnectionKind (1): primary_id (4) + opt_sec (1, None) + origin (24) = +30 -> BoltGrade (3 = Iso10_9)
        let bg_pos = sc_pos + 1 + 4 + 1 + 24;
        assert_eq!(raw_sc[bg_pos], 3);
        let mut bad_bg = raw_sc.clone();
        bad_bg[bg_pos] = 99;
        assert!(decode_raw(&bad_bg).is_err());
    }

    #[test]
    fn phase14_ifc4_cobie24_svg_dxf_4d_cpm_5d_qto_cross_release_roundtrip() {
        for release in [2023u32, 2024, 2025, 2026] {
            let mut w = RvtWriter::new_project(release, format!("C:\\Projects\\Phase14_{release}.rvt"));
            w.add_level(LevelSpec { id: 1001, name: "Level 1".to_string(), elevation_feet: 0.0, building_story: true });
            w.add_level(LevelSpec { id: 1002, name: "Level 2".to_string(), elevation_feet: 4.0 / METERS_PER_FOOT, building_story: true });
            w.add_phase(PhaseSpec { id: 1101, name: "Phase 1 - Structure".to_string(), description: String::new() }).unwrap();
            w.add_phase(PhaseSpec { id: 1102, name: "Phase 2 - Envelope".to_string(), description: String::new() }).unwrap();
            w.set_project_coordinates(ProjectCoordinatesSpec {
                project_base_point_id: 1201,
                survey_point_id: 1202,
                project_base_point_m: [0.0, 0.0, 0.0],
                survey_point_m: [10.0, 20.0, 5.0],
                shared_origin_easting_m: 583_000.0,
                shared_origin_northing_m: 4_507_000.0,
                shared_origin_elevation_m: 12.5,
                angle_to_true_north_deg: 15.0,
                crs_epsg: Some(32618),
                site_name: "Brooklyn 'North' Site".to_string(),
            });
            w.add_grid(GridSpec {
                id: 1301,
                label: "A".to_string(),
                curve: GridCurve::Straight { start_m: [0.0, 0.0], end_m: [0.0, 12.0] },
                bottom_m: 0.0,
                top_m: 8.0,
                start_bubble: false,
                end_bubble: true,
                partition_id: None,
            })
            .unwrap();
            // Wall 10m x 0.25m x 3m (area = 30 m2) + Column 0.5m x 0.5m x 4m + Door
            w.add_element(ElementSpec {
                id: 2001,
                category: CategoryId::Wall,
                bbox: FeetBox::from_feet([0.0, 0.0, 0.0], [10.0 / METERS_PER_FOOT, 0.25 / METERS_PER_FOOT, 3.0 / METERS_PER_FOOT]).unwrap(),
                refs: vec![1001],
                placed: true,
            });
            w.add_element(ElementSpec {
                id: 2002,
                category: CategoryId::StructuralColumn,
                bbox: FeetBox::from_feet([0.0, 0.0, 0.0], [0.5 / METERS_PER_FOOT, 0.5 / METERS_PER_FOOT, 4.0 / METERS_PER_FOOT]).unwrap(),
                refs: vec![1001],
                placed: true,
            });
            w.add_element(ElementSpec {
                id: 2003,
                category: CategoryId::Door,
                bbox: FeetBox::from_feet(
                    [2.0 / METERS_PER_FOOT, 0.0, 0.0],
                    [3.0 / METERS_PER_FOOT, 0.25 / METERS_PER_FOOT, 2.1 / METERS_PER_FOOT],
                )
                .unwrap(),
                refs: vec![1001],
                placed: true,
            });
            w.add_parameter(ParameterEntry {
                element_id: 2001,
                name: "=FireRating".to_string(),
                group: ParameterGroup::IdentityData,
                value: ParameterValue::Text("2HR 'Rated' — Café".to_string()),
                is_shared: false,
                shared_guid: None,
            });
            w.add_rebar_bar_type(RebarBarTypeSpec {
                id: 2101,
                name: "#5 Grade 60".to_string(),
                grade: "ASTM A615 Gr 60".to_string(),
                bar_diameter_mm: 16.0,
                standard_bend_diameter_mm: 96.0,
                standard_hook_bend_diameter_mm: 96.0,
                material_id: None,
            });
            w.add_rebar(RebarSpec {
                id: 2102,
                host_element_id: 2002,
                bar_type_id: 2101,
                centerline_pts_m: vec![[0.1, 0.1, 0.1], [0.1, 0.1, 3.9]],
                distribution_dir: [1.0, 0.0, 0.0],
                array_length_m: 0.3,
                layout: RebarLayoutRule::FixedNumber { count: 4 },
                start_hook: None,
                end_hook: None,
                cover_mm: 40.0,
                partition_id: None,
            });
            w.add_energy_space(EnergySpaceSpec {
                id: 2050,
                number: "101".to_string(),
                name: "Lobby".to_string(),
                level_id: 1001,
                room_id: None,
                condition: SpaceConditionKind::Conditioned,
                floor_area_m2: 40.0,
                volume_m3: 120.0,
                occupant_count: 10.0,
                lighting_w_m2: 8.5,
                equipment_w_m2: 10.0,
                outdoor_air_l_s_person: 8.5,
                heating_setpoint_c: 21.0,
                cooling_setpoint_c: 24.0,
                infiltration_ach: 0.3,
                envelope_surfaces: Vec::new(),
                bbox_min_m: [0.0, 0.0, 0.0],
                bbox_max_m: [8.0, 5.0, 3.0],
                partition_id: None,
            });
            w.add_assembly(AssemblySpec {
                id: 2201,
                name: "Prefab Frame <1>".to_string(),
                assembly_code: "ASM-01".to_string(),
                member_ids: vec![2002],
                origin_m: [0.0, 0.0, 0.0],
                estimated_mass_kg: 1200.0,
                sheet_id: None,
                partition_id: None,
            });
            w.add_view(ViewSpec {
                id: 3001,
                name: "Level 1 Plan".to_string(),
                kind: ViewKind::FloorPlan,
                discipline: ViewDiscipline::Architectural,
                level_id: Some(1001),
                scale: 100,
                phase_id: None,
                crop_box_m: Some(([0.0, 0.0, 0.0], [20.0, 20.0, 4.0])),
            })
            .unwrap();
            w.add_sheet(SheetSpec {
                id: 3002,
                sheet_number: "A101".to_string(),
                sheet_name: "Level 1 & <Plan> \"A\" '1'".to_string(),
                width_mm: 914.4,
                height_mm: 609.6,
                title_block_name: "ARCH D".to_string(),
                viewports: vec![ViewportPlacementSpec {
                    id: 3003,
                    view_id: 3001,
                    detail_number: "1".to_string(),
                    title_on_sheet: "Level 1 Floor Plan".to_string(),
                    center_mm: [350.0, 300.0],
                }],
            })
            .unwrap();
            w.add_title_block(TitleBlockSpec {
                id: 3004,
                sheet_id: 3002,
                family_name: "RevCraft TB".to_string(),
                type_name: "ARCH D".to_string(),
                paper_size: PaperSizeSpec::ArchD,
                width_mm: 914.4,
                height_mm: 609.6,
                drawn_by: "JM".to_string(),
                checked_by: "PE".to_string(),
                designed_by: "RA".to_string(),
                approved_by: "PM".to_string(),
                issue_date: "2026-12-23".to_string(),
                project_number: "RC-14".to_string(),
                project_name: "Tower <One>".to_string(),
                client_name: "RevCraft Holdings".to_string(),
                scale_label: "1:100".to_string(),
                custom_parameters: Vec::new(),
                partition_id: None,
            });
            w.add_detail_line(DetailLineSpec {
                id: 3010,
                view_id: 3001,
                start_xy_m: [0.0, 0.0],
                end_xy_m: [10.0, 0.0],
                style: DetailLineStyle::ThinLines,
                line_weight: Some(2),
                color: None,
                partition_id: None,
            });
            w.add_filled_region(FilledRegionSpec {
                id: 3011,
                view_id: 3001,
                name: "Hatch".to_string(),
                is_masking: false,
                pattern_kind: FillPatternKind::Drafting,
                pattern_name: "Concrete".to_string(),
                foreground_color: [128, 128, 128],
                background_opaque: false,
                outer_loop_xy_m: vec![[0.0, 0.0], [2.0, 0.0], [2.0, 2.0], [0.0, 2.0]],
                void_loops_xy_m: Vec::new(),
                partition_id: None,
            });
            w.add_revision(RevisionSpec {
                id: 3020,
                sequence_number: 1,
                revision_number: "1".to_string(),
                date: "2026-12-23".to_string(),
                description: "IFC Issue".to_string(),
                issued_to: "GC".to_string(),
                issued_by: "Arch".to_string(),
                issued: true,
                number_type: RevisionNumberType::Numeric,
            });
            w.add_revision_cloud(RevisionCloudSpec {
                id: 3021,
                revision_id: 3020,
                view_or_sheet_id: 3002,
                boundary_xy_m: vec![[1.0, 1.0], [5.0, 1.0], [5.0, 3.0], [1.0, 3.0]],
                mark: Some("R1".to_string()),
                comments: None,
                tag_id: None,
                partition_id: None,
            });

            // Phase 14: 5D Cost Rates (USD + EUR) & 4D CPM Tasks (critical path 14010 -> 14011 -> 14013, non-critical 14012)
            w.add_cost_rate(CostRateSpec {
                id: 14001,
                classification_code: "03 30 00".to_string(),
                description: "=Exterior Concrete Wall".to_string(),
                category: CategoryId::Wall,
                unit: QtoUnit::SquareMeter,
                unit_cost: 250.0,
                currency: "USD".to_string(),
                waste_factor_pct: 10.0,
            });
            w.add_cost_rate(CostRateSpec {
                id: 14002,
                classification_code: "03 20 00".to_string(),
                description: "Reinforcing Steel".to_string(),
                category: CategoryId::Rebar,
                unit: QtoUnit::Kilogram,
                unit_cost: 3.50,
                currency: "USD".to_string(),
                waste_factor_pct: 5.0,
            });
            w.add_cost_rate(CostRateSpec {
                id: 14003,
                classification_code: "08 11 00".to_string(),
                description: "Hollow Metal Doors".to_string(),
                category: CategoryId::Door,
                unit: QtoUnit::Each,
                unit_cost: 1200.0,
                currency: "EUR".to_string(),
                waste_factor_pct: 0.0,
            });
            w.add_cost_rate(CostRateSpec {
                id: 14004,
                classification_code: "05 12 00".to_string(),
                description: "Prefab Steel Assembly".to_string(),
                category: CategoryId::Assembly,
                unit: QtoUnit::Kilogram,
                unit_cost: 5.0,
                currency: "USD".to_string(),
                waste_factor_pct: 0.0,
            });
            w.add_schedule_task_4d(ScheduleTask4DSpec {
                id: 14010,
                wbs_code: "1.1".to_string(),
                name: "Columns & Rebar".to_string(),
                phase_id: Some(1101),
                start_day: 0,
                duration_days: 10,
                predecessor_task_ids: Vec::new(),
                element_ids: vec![2002, 2102],
                percent_complete: 100.0,
            });
            w.add_schedule_task_4d(ScheduleTask4DSpec {
                id: 14011,
                wbs_code: "1.2".to_string(),
                name: "Exterior Walls".to_string(),
                phase_id: Some(1102),
                start_day: 0,
                duration_days: 15,
                predecessor_task_ids: vec![14010],
                element_ids: vec![2001],
                percent_complete: 50.0,
            });
            w.add_schedule_task_4d(ScheduleTask4DSpec {
                id: 14012,
                wbs_code: "1.3".to_string(),
                name: "Prefab Frame".to_string(),
                phase_id: Some(1101),
                start_day: 0,
                duration_days: 5,
                predecessor_task_ids: vec![14010],
                element_ids: vec![2201],
                percent_complete: 0.0,
            });
            w.add_schedule_task_4d(ScheduleTask4DSpec {
                id: 14013,
                wbs_code: "1.4".to_string(),
                name: "Door Installation".to_string(),
                phase_id: Some(1102),
                start_day: 0,
                duration_days: 4,
                predecessor_task_ids: vec![14011, 14012],
                element_ids: vec![2003],
                percent_complete: 0.0,
            });

            // 1. IFC4 STEP export + live bimcraft_core::import::ifc parse check
            let ifc = w.export_ifc4().unwrap();
            assert!(ifc.step_text.starts_with("ISO-10303-21;\n"));
            assert!(ifc.step_text.contains("FILE_SCHEMA(('IFC4'));"));
            assert!(ifc.step_text.contains("IFCPROJECT("));
            assert!(ifc.step_text.contains("IFCSITE("));
            assert!(ifc.step_text.contains("Brooklyn ''North'' Site"));
            assert!(ifc.step_text.contains("IFCWALL("));
            assert!(ifc.step_text.contains("IFCCOLUMN("));
            assert!(ifc.step_text.contains("IFCDOOR("));
            assert!(ifc.step_text.contains("IFCREINFORCINGBAR("));
            assert!(ifc.step_text.contains("IFCELEMENTASSEMBLY("));
            assert!(ifc.step_text.contains("IFCSPACE("));
            assert!(ifc.step_text.contains("'StoreyToSpaces'"));
            assert!(ifc.step_text.contains("IFCPROPERTYSET("));
            assert!(ifc.step_text.contains("2HR ''Rated'' \\X2\\2014\\X0\\ Caf\\X2\\00E9\\X0\\"));
            assert_eq!(ifc.storey_count, 2);
            assert_eq!(ifc.element_count, 6);
            assert_eq!(ifc.property_set_count, 4);
            assert!(ifc.step_text.contains("'Pset_SpaceThermalRequirements'"));
            assert!(ifc.step_text.contains("'Pset_RevCraftAssembly'"));
            // Verify IFC4 WR31: IFCSPACE step ID must appear in StoreyToSpaces IFCRELAGGREGATES,
            // never inside IFCRELCONTAINEDINSPATIALSTRUCTURE.
            let space_step =
                ifc.step_text.lines().find(|l| l.contains("=IFCSPACE(")).and_then(|l| l.split('=').next()).expect("IFCSPACE step id");
            let agg_line = ifc.step_text.lines().find(|l| l.contains("'StoreyToSpaces'")).expect("StoreyToSpaces");
            assert!(agg_line.contains(space_step), "IFCSPACE {space_step} must be in IFCRELAGGREGATES");
            for cont_line in ifc.step_text.lines().filter(|l| l.contains("=IFCRELCONTAINEDINSPATIALSTRUCTURE(")) {
                assert!(!cont_line.contains(space_step), "IFCSPACE {space_step} must NOT be in IFCRELCONTAINEDINSPATIALSTRUCTURE");
            }
            let g1 = deterministic_ifc_guid(&w.info.guid, "ELEM", 2001);
            let g2 = deterministic_ifc_guid(&w.info.guid, "ELEM", 2002);
            assert_eq!(g1.len(), 22);
            assert_eq!(g1, deterministic_ifc_guid(&w.info.guid, "ELEM", 2001));
            assert_ne!(g1, g2);
            assert!(g1.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'$'));
            let parsed_ifc = bimcraft_core::import::ifc(ifc.step_text.as_bytes(), "Phase14.ifc").expect("IFC4 parse");
            assert_eq!(parsed_ifc.model.levels().len(), 2);
            assert!(parsed_ifc.model.elements.len() >= 5, "expected >= 5 imported IFC elements, got {}", parsed_ifc.model.elements.len());
            assert!(parsed_ifc.model.elements.values().any(|e| matches!(e, bimcraft_core::model::Element::Wall(_))));
            assert!(parsed_ifc.model.elements.values().any(|e| matches!(e, bimcraft_core::model::Element::Column(_))));

            // 2. COBie 2.4 10-sheet bundle + formula-injection neutralization
            let cobie = w.export_cobie_2_4();
            assert!(cobie.facility_csv.contains("Brooklyn 'North' Site"));
            assert!(cobie.floor_csv.contains("Level 1"));
            assert!(cobie.floor_csv.contains("Level 2"));
            assert!(cobie.component_csv.contains("RVT-2001"));
            assert!(cobie.assembly_csv.contains("ASM-01"));
            assert!(cobie.attribute_csv.contains("'=FireRating"));
            assert!(cobie.coordinate_csv.contains("ProjectBasePoint"));

            // 3. 2D SVG Sheet Plot & AutoCAD DXF R12 Plan Export
            let svg = w.export_sheet_svg(3002).unwrap();
            assert!(svg.contains("version=\"1.1\""));
            assert!(svg.contains("width=\"914.40mm\" height=\"609.60mm\""));
            assert!(svg.contains("Level 1 &amp; &lt;Plan&gt; &quot;A&quot; &apos;1&apos;"));
            assert!(svg.contains("Tower &lt;One&gt;"));
            assert!(svg.contains("id=\"titleblock\""));
            assert!(svg.contains("id=\"viewport-3003\""));
            assert!(svg.contains("<polygon "));
            let dxf = w.export_plan_dxf(3001).unwrap();
            assert!(dxf.contains("$ACADVER\n1\nAC1009"));
            assert!(dxf.contains("$MEASUREMENT\n70\n1\n"));
            assert!(!dxf.contains("$INSUNITS"));
            assert!(dxf.contains("0\nTABLE\n2\nLTYPE\n70\n1\n0\nLTYPE\n2\nCONTINUOUS\n"));
            assert!(dxf.contains("S-GRID"));
            assert!(dxf.contains("A-WALL"));
            assert!(dxf.contains("0\nPOLYLINE\n"));
            assert!(dxf.ends_with("0\nEOF\n"));

            // 4. 4D CPM & 5D QTO exact numeric verification
            let qto = w.evaluate_4d_5d_qto().unwrap();
            assert_eq!(qto.project_duration_days, 29); // 10 + 15 + 4
            assert_eq!(qto.critical_task_ids, vec![14010, 14011, 14013]);
            let t_noncrit = qto.cpm_tasks.iter().find(|t| t.task_id == 14012).unwrap();
            assert_eq!(t_noncrit.early_start, 10);
            assert_eq!(t_noncrit.early_finish, 15);
            assert_eq!(t_noncrit.late_start, 20);
            assert_eq!(t_noncrit.late_finish, 25);
            assert_eq!(t_noncrit.total_float, 10);
            assert!(!t_noncrit.is_critical);

            // Wall = 10 * 3 = 30 m2, +10% waste = 33 m2 * $250 = $8,250.00
            assert!((qto.qto_lines[0].net_quantity - 30.0).abs() < 1e-6);
            assert!((qto.qto_lines[0].gross_quantity_with_waste - 33.0).abs() < 1e-6);
            assert!((qto.qto_lines[0].total_cost - 8250.0).abs() < 1e-4);
            // Rebar mass > 0, Assembly = 1200 kg * $5 = $6,000, Door = 1 * 1200 EUR
            assert!(qto.qto_lines[1].net_quantity > 20.0);
            assert!((qto.qto_lines[2].total_cost - 1200.0).abs() < 1e-6);
            assert!((qto.qto_lines[3].total_cost - 6000.0).abs() < 1e-6);
            assert_eq!(qto.totals_by_currency.len(), 2);
            assert!((qto.totals_by_currency["EUR"] - 1200.0).abs() < 1e-6);
            assert!(qto.totals_by_currency["USD"] > 14_300.0);
            assert!(qto.to_csv().contains("'=Exterior Concrete Wall"));
            assert!(qto.to_markdown().contains("YES"));

            // 5. Full .rvt MS-CFB serialization + RCIQ v1 round-trip
            let bytes = w.to_bytes().unwrap();
            let mut cfb_doc = cfb::CompoundFile::open(Cursor::new(&bytes)).unwrap();
            let mut paged_buf = Vec::new();
            std::io::Read::read_to_end(&mut cfb_doc.open_stream("/Global/InterchangeQtoCatalog").unwrap(), &mut paged_buf).unwrap();
            let decoded = decode_interchange_qto_catalog(&unpage_cfb_stream(&paged_buf).unwrap()).unwrap();
            assert_eq!(decoded, w.interchange_qto_catalog().unwrap());
        }
    }

    #[test]
    fn phase14_negative_and_adversarial_rciq_validation_tests() {
        // 1. Invalid currency & waste_factor_pct
        for bad_curr in ["usd", "US", "US1", "EURO"] {
            assert!(
                CostRateSpec {
                    id: 1,
                    classification_code: "03 00 00".to_string(),
                    description: "Concrete".to_string(),
                    category: CategoryId::Wall,
                    unit: QtoUnit::CubicMeter,
                    unit_cost: 100.0,
                    currency: bad_curr.to_string(),
                    waste_factor_pct: 5.0,
                }
                .validate()
                .is_err()
            );
        }
        for bad_waste in [-1.0, 100.1, f64::NAN] {
            assert!(
                CostRateSpec {
                    id: 1,
                    classification_code: "03 00 00".to_string(),
                    description: "Concrete".to_string(),
                    category: CategoryId::Wall,
                    unit: QtoUnit::CubicMeter,
                    unit_cost: 100.0,
                    currency: "USD".to_string(),
                    waste_factor_pct: bad_waste,
                }
                .validate()
                .is_err()
            );
        }

        // 2. ScheduleTask4DSpec: duration 0, self-dep, percent_complete bounds, cyclic DAG, u32 overflow
        for bad_pct in [-0.1, 100.1, f64::NAN] {
            assert!(
                ScheduleTask4DSpec {
                    id: 10,
                    wbs_code: "1.1".to_string(),
                    name: "BadPct".to_string(),
                    phase_id: None,
                    start_day: 0,
                    duration_days: 5,
                    predecessor_task_ids: Vec::new(),
                    element_ids: Vec::new(),
                    percent_complete: bad_pct,
                }
                .validate()
                .is_err()
            );
        }
        assert!(
            ScheduleTask4DSpec {
                id: 10,
                wbs_code: "1.1".to_string(),
                name: "Zero".to_string(),
                phase_id: None,
                start_day: 0,
                duration_days: 0,
                predecessor_task_ids: Vec::new(),
                element_ids: Vec::new(),
                percent_complete: 0.0,
            }
            .validate()
            .is_err()
        );
        assert!(
            ScheduleTask4DSpec {
                id: 10,
                wbs_code: "1.1".to_string(),
                name: "Self".to_string(),
                phase_id: None,
                start_day: 0,
                duration_days: 5,
                predecessor_task_ids: vec![10],
                element_ids: Vec::new(),
                percent_complete: 0.0,
            }
            .validate()
            .is_err()
        );
        assert!(
            validate_interchange_qto_catalog(&InterchangeQtoCatalog {
                cost_rates: Vec::new(),
                schedule_tasks_4d: vec![
                    ScheduleTask4DSpec {
                        id: 10,
                        wbs_code: "1.1".to_string(),
                        name: "A".to_string(),
                        phase_id: None,
                        start_day: 0,
                        duration_days: 5,
                        predecessor_task_ids: vec![11],
                        element_ids: Vec::new(),
                        percent_complete: 0.0,
                    },
                    ScheduleTask4DSpec {
                        id: 11,
                        wbs_code: "1.2".to_string(),
                        name: "B".to_string(),
                        phase_id: None,
                        start_day: 0,
                        duration_days: 5,
                        predecessor_task_ids: vec![10],
                        element_ids: Vec::new(),
                        percent_complete: 0.0,
                    },
                ],
            })
            .is_err()
        );

        // 3. Writer cross-ref failures + unknown sheet/view export errors
        let mut w = RvtWriter::new_project(2025, "C:\\Projects\\BadP14.rvt");
        w.add_level(LevelSpec { id: 1001, name: "L1".to_string(), elevation_feet: 0.0, building_story: true });
        assert!(w.export_sheet_svg(9999).is_err());
        assert!(w.export_plan_dxf(9999).is_err());
        w.add_schedule_task_4d(ScheduleTask4DSpec {
            id: 20,
            wbs_code: "1.1".to_string(),
            name: "BadPhase".to_string(),
            phase_id: Some(9999),
            start_day: 0,
            duration_days: 3,
            predecessor_task_ids: Vec::new(),
            element_ids: Vec::new(),
            percent_complete: 0.0,
        });
        assert!(w.to_bytes().is_err());

        let mut w2 = RvtWriter::new_project(2025, "C:\\Projects\\BadP14El.rvt");
        w2.add_level(LevelSpec { id: 1001, name: "L1".to_string(), elevation_feet: 0.0, building_story: true });
        w2.add_schedule_task_4d(ScheduleTask4DSpec {
            id: 21,
            wbs_code: "1.1".to_string(),
            name: "BadElem".to_string(),
            phase_id: None,
            start_day: 0,
            duration_days: 3,
            predecessor_task_ids: Vec::new(),
            element_ids: vec![9999],
            percent_complete: 0.0,
        });
        assert!(w2.to_bytes().is_err());

        // 4. Adversarial RCIQ v1 binary decoder checks: magic, version, EOF, trailing byte, zip bomb, enum & bool tags
        assert!(decode_interchange_qto_catalog(&gzip(b"NOPE\x01\x00\x00\x00").unwrap()).is_err());
        assert!(decode_interchange_qto_catalog(&gzip(b"RCIQ\x02\x00\x00\x00").unwrap()).is_err());
        assert!(decode_interchange_qto_catalog(&gzip(b"RCIQ\x01\x00").unwrap()).is_err());
        let valid_gz = encode_interchange_qto_catalog(&InterchangeQtoCatalog::default()).unwrap();
        let mut raw_empty = Vec::new();
        std::io::Read::read_to_end(&mut flate2::read::GzDecoder::new(&valid_gz[..]), &mut raw_empty).unwrap();
        raw_empty.push(0xFF);
        assert!(decode_interchange_qto_catalog(&gzip(&raw_empty).unwrap()).is_err());
        let bomb = vec![0u8; MAX_INTERCHANGE_QTO_CATALOG_DECOMPRESSED_BYTES + 64];
        assert!(decode_interchange_qto_catalog(&gzip(&bomb).unwrap()).is_err());

        // Corrupt QtoUnit tag (99) & opt_u32 bool tag (2)
        let cat = InterchangeQtoCatalog {
            cost_rates: vec![CostRateSpec {
                id: 50,
                classification_code: "C".to_string(),
                description: "D".to_string(),
                category: CategoryId::Wall,
                unit: QtoUnit::Kilogram,
                unit_cost: 10.0,
                currency: "USD".to_string(),
                waste_factor_pct: 0.0,
            }],
            schedule_tasks_4d: vec![ScheduleTask4DSpec {
                id: 60,
                wbs_code: "W".to_string(),
                name: "N".to_string(),
                phase_id: None,
                start_day: 0,
                duration_days: 2,
                predecessor_task_ids: Vec::new(),
                element_ids: Vec::new(),
                percent_complete: 0.0,
            }],
        };
        let mut raw = Vec::new();
        std::io::Read::read_to_end(&mut flate2::read::GzDecoder::new(&encode_interchange_qto_catalog(&cat).unwrap()[..]), &mut raw)
            .unwrap();
        // Locate CostRate: id=50 (4) + "C" (5) + "D" (5) + cat (-2_000_011 i64 LE, 8) -> next byte is QtoUnit (4)
        let cr_marker = [50u8, 0, 0, 0, 1, 0, 0, 0, b'C', 1, 0, 0, 0, b'D'];
        let unit_pos = raw.windows(cr_marker.len()).position(|w| w == cr_marker).unwrap() + cr_marker.len() + 8;
        assert_eq!(raw[unit_pos], 4);
        let mut bad_unit = raw.clone();
        bad_unit[unit_pos] = 99;
        assert!(decode_interchange_qto_catalog(&gzip(&bad_unit).unwrap()).is_err());

        // Locate Task: id=60 (4) + "W" (5) + "N" (5) -> next byte is opt_u32 bool (0)
        let t_marker = [60u8, 0, 0, 0, 1, 0, 0, 0, b'W', 1, 0, 0, 0, b'N'];
        let bool_pos = raw.windows(t_marker.len()).position(|w| w == t_marker).unwrap() + t_marker.len();
        assert_eq!(raw[bool_pos], 0);
        let mut bad_bool = raw.clone();
        bad_bool[bool_pos] = 2;
        assert!(decode_interchange_qto_catalog(&gzip(&bad_bool).unwrap()).is_err());
    }

    #[test]
    fn phase15_scan_to_bim_fabrication_spools_renovation_delta_and_coord_views_roundtrip() {
        for release in [2023u32, 2024u32, 2026u32] {
            let mut w = RvtWriter::new_project(release, format!("C:\\BIM\\Phase15_{release}.rvt"));
            w.add_level(LevelSpec { id: 1001, name: "Level 1".to_string(), elevation_feet: 0.0, building_story: true });
            w.add_type(TypeSpec { id: 1501, category: CategoryId::Wall });
            w.add_type(TypeSpec { id: 1502, category: CategoryId::Beam });
            w.add_type(TypeSpec { id: 1503, category: CategoryId::Pipe });
            w.add_type(TypeSpec { id: 1504, category: CategoryId::Door });

            // Phases: Existing (5001) -> Renovation (5002) -> Future (5003)
            w.add_phase(PhaseSpec { id: 5001, name: "Existing".to_string(), description: String::new() }).unwrap();
            w.add_phase(PhaseSpec { id: 5002, name: "Renovation".to_string(), description: String::new() }).unwrap();
            w.add_phase(PhaseSpec { id: 5003, name: "Future".to_string(), description: String::new() }).unwrap();

            let ft = |m: f64| m / METERS_PER_FOOT;
            // Wall 2001 (Existing, kept): x in [0, 6]m, y in [0, 0.2]m, z in [0, 3]m
            w.add_element(ElementSpec {
                id: 2001,
                category: CategoryId::Wall,
                placed: true,
                bbox: FeetBox { min: [0.0, 0.0, 0.0], max: [ft(6.0), ft(0.2), ft(3.0)] },
                refs: vec![1001, 1501],
            });
            w.assign_element_phase(2001, 5001, None).unwrap();
            // Hosted Door 2002 inside Wall 2001 (must NOT trigger a coordination clash with host Wall 2001)
            w.add_element(ElementSpec {
                id: 2002,
                category: CategoryId::Door,
                placed: true,
                bbox: FeetBox { min: [ft(1.0), 0.0, 0.0], max: [ft(1.9), ft(0.2), ft(2.1)] },
                refs: vec![2001, 1504],
            });
            w.hosted_opening_hosts.push((2002, 2001));
            w.assign_element_phase(2002, 5001, None).unwrap();

            // Wall 2003 (Demolished in Renovation): x in [0, 4]m, y in [5, 5.2]m, z in [0, 3]m
            w.add_element(ElementSpec {
                id: 2003,
                category: CategoryId::Wall,
                placed: true,
                bbox: FeetBox { min: [0.0, ft(5.0), 0.0], max: [ft(4.0), ft(5.2), ft(3.0)] },
                refs: vec![1001, 1501],
            });
            w.assign_element_phase(2003, 5001, Some(5002)).unwrap();

            // Wall 2004 (New in Renovation): x in [0, 5]m, y in [8, 8.2]m, z in [0, 3]m
            w.add_element(ElementSpec {
                id: 2004,
                category: CategoryId::Wall,
                placed: true,
                bbox: FeetBox { min: [0.0, ft(8.0), 0.0], max: [ft(5.0), ft(8.2), ft(3.0)] },
                refs: vec![1001, 1501],
            });
            w.assign_element_phase(2004, 5002, None).unwrap();

            // Wall 2005 (Future phase 5003 — must be excluded from Renovation phase 5002)
            w.add_element(ElementSpec {
                id: 2005,
                category: CategoryId::Wall,
                placed: true,
                bbox: FeetBox { min: [0.0, ft(10.0), 0.0], max: [ft(2.0), ft(10.1), ft(2.5)] },
                refs: vec![1001, 1501],
            });
            w.assign_element_phase(2005, 5003, None).unwrap();

            // Structural Beam 2010 (New in Renovation): 6.0m span at z in [2.6, 3.0]m
            w.add_element(ElementSpec {
                id: 2010,
                category: CategoryId::Beam,
                placed: true,
                bbox: FeetBox { min: [0.0, ft(3.0), ft(2.6)], max: [ft(6.0), ft(3.3), ft(3.0)] },
                refs: vec![1001, 1502],
            });
            w.assign_element_phase(2010, 5002, None).unwrap();

            // Pipe 2011 (New in Renovation, clash-free below beam at z in [2.1, 2.2]m, 4.0m run)
            w.add_element(ElementSpec {
                id: 2011,
                category: CategoryId::Pipe,
                placed: true,
                bbox: FeetBox { min: [ft(1.0), ft(2.0), ft(2.1)], max: [ft(1.1), ft(6.0), ft(2.2)] },
                refs: vec![1001, 1503],
            });
            w.assign_element_phase(2011, 5002, None).unwrap();

            // Pipe 2012 (New in Renovation, deliberately clashes with Beam 2010 at z in [2.7, 2.8]m)
            w.add_element(ElementSpec {
                id: 2012,
                category: CategoryId::Pipe,
                placed: true,
                bbox: FeetBox { min: [ft(2.0), ft(2.5), ft(2.7)], max: [ft(2.1), ft(4.5), ft(2.8)] },
                refs: vec![1001, 1503],
            });
            w.assign_element_phase(2012, 5002, None).unwrap();

            // View for coordination views
            w.add_view(ViewSpec {
                id: 6001,
                name: "L1 Coordination".to_string(),
                kind: ViewKind::FloorPlan,
                discipline: ViewDiscipline::Coordination,
                scale: 50,
                level_id: Some(1001),
                phase_id: Some(5002),
                crop_box_m: Some(([0.0, 0.0, 0.0], [15.0, 15.0, 4.0])),
            })
            .unwrap();

            // Phase 15.1: Scan-to-BIM Point Cloud (E57) with translated registration (+1.0m X)
            w.add_point_cloud_scan(PointCloudScanSpec {
                id: 15001,
                name: "=L1_Laser_Scan|East".to_string(),
                format: PointCloudFormat::E57,
                source_path: "scans/level1_east.e57".to_string(),
                registration: Transform3D { origin_m: [1.0, 0.0, 0.0], axes: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]] },
                voxel_size_m: 0.25,
                samples: vec![
                    // Transforms to (2.0, 0.0, 1.5) -> exact surface of Wall 2001 (dev = 0.0)
                    PointCloudSample { position_m: [1.0, 0.0, 1.5], intensity: 4000, classification: 6 },
                    // Transforms to (3.0, -0.01, 1.5) -> 0.01m outside Wall 2001 (within 0.02m tol)
                    PointCloudSample { position_m: [2.0, -0.01, 1.5], intensity: 4200, classification: 6 },
                    // Transforms to (4.0, -0.05, 1.5) -> 0.05m outside Wall 2001 (OUT of 0.02m tol)
                    PointCloudSample { position_m: [3.0, -0.05, 1.5], intensity: 3900, classification: 6 },
                    // Transforms to (50.0, 50.0, 50.0) -> far unmatched point
                    PointCloudSample { position_m: [49.0, 50.0, 50.0], intensity: 100, classification: 1 },
                ],
            });

            // Phase 15.2: Fabrication Spools (Steel + Piping)
            w.add_fabrication_spool(FabricationSpoolSpec {
                id: 15010,
                spool_code: "+STL-001".to_string(),
                name: "Main Framing Beam Spool".to_string(),
                discipline: FabricationDiscipline::StructuralSteel,
                status: FabricationStatus::IssuedForFab,
                material_grade: "ASTM A992".to_string(),
                member_element_ids: vec![2010],
                shop_weld_count: 6,
                field_weld_count: 2,
                unit_weight_kg_per_m: 52.0,
            });
            w.add_fabrication_spool(FabricationSpoolSpec {
                id: 15011,
                spool_code: "PIP-101".to_string(),
                name: "Chilled Water Header".to_string(),
                discipline: FabricationDiscipline::Piping,
                status: FabricationStatus::InShop,
                material_grade: "ASTM A53 Gr B".to_string(),
                member_element_ids: vec![2011, 2012],
                shop_weld_count: 4,
                field_weld_count: 3,
                unit_weight_kg_per_m: 14.5,
            });

            // Phase 15.3: Coordination Views (1 clash-free Arch Wall+Door, 1 clashing Struct Beam+MEP Pipe)
            w.add_coordination_view(CoordinationViewSpec {
                id: 15020,
                name: "Arch Wall-Door Hosted Check".to_string(),
                view_id: 6001,
                phase_id: Some(5002),
                clearance_tolerance_m: 0.0,
                discipline_categories: vec![CategoryId::Wall, CategoryId::Door],
            });
            w.add_coordination_view(CoordinationViewSpec {
                id: 15021,
                name: "Struct-MEP Overhead Check".to_string(),
                view_id: 6001,
                phase_id: Some(5002),
                clearance_tolerance_m: 0.02,
                discipline_categories: vec![CategoryId::Beam, CategoryId::Pipe],
            });

            // Verify Scan-to-BIM deviation analysis
            let scan_rep = w.analyze_scan_deviations(15001, 0.02).unwrap();
            assert_eq!(scan_rep.voxel_summary.total_points, 4);
            assert_eq!(scan_rep.voxel_summary.occupied_voxels, 4);
            assert_eq!(scan_rep.unmatched_points, 1);
            assert_eq!(scan_rep.total_out_of_tolerance_points, 1);
            assert!(!scan_rep.all_within_tolerance);
            let w_row = scan_rep.rows.iter().find(|r| r.element_id == 2001).unwrap();
            assert_eq!(w_row.sample_count, 3);
            assert!((w_row.max_deviation_m - 0.05).abs() < 1e-6);
            assert!(!w_row.within_tolerance);
            assert!(scan_rep.to_markdown().contains("\\|East"));
            assert!(scan_rep.to_csv().contains("2001,Wall,3,"));

            // Verify Fabrication Cut Lists
            let fab_rep = w.evaluate_all_fabrication_cut_lists().unwrap();
            assert_eq!(fab_rep.spools.len(), 2);
            assert_eq!(fab_rep.total_pieces, 3);
            assert!((fab_rep.total_length_m - 12.0).abs() < 1e-4); // 6.0 + 4.0 + 2.0
            assert!((fab_rep.total_mass_kg - (6.0 * 52.0 + 6.0 * 14.5)).abs() < 1e-2);
            assert_eq!(fab_rep.total_shop_welds, 10);
            assert_eq!(fab_rep.total_field_welds, 5);
            // Formula-injection neutralization on "+STL-001"
            assert!(fab_rep.to_csv().contains("'+STL-001,"));
            assert!(fab_rep.to_markdown().contains("PIP-101"));

            // Verify Phased Demolition / Renovation Delta Schedule (Phase 5002 = Renovation)
            let reno = w.evaluate_phased_renovation_delta(5002).unwrap();
            assert_eq!(reno.target_phase_name, "Renovation");
            let wall_delta = reno.rows.iter().find(|r| r.category == "Wall").unwrap();
            assert_eq!(wall_delta.existing_count, 1); // 2001
            assert_eq!(wall_delta.demolished_count, 1); // 2003
            assert_eq!(wall_delta.new_count, 1); // 2004
            assert_eq!(wall_delta.temporary_count, 0); // 2005 is in Future phase 5003, excluded from 5002
            assert_eq!(wall_delta.net_count_delta, 0);
            // New wall 2004 (5*0.2*3 = 3.0 m3) - Demo wall 2003 (4*0.2*3 = 2.4 m3) = +0.6 m3
            assert!((wall_delta.net_volume_delta_m3 - 0.6).abs() < 1e-4);
            assert!(reno.to_csv().contains("Renovation,Wall,1,1,1,0,0,"));
            assert!(reno.to_markdown().contains("| Wall | 1 | 1 | 1 | 0 | +0 |"));

            // Verify Coordination Views
            let cv_arch = w.evaluate_coordination_view(15020).unwrap();
            assert!(cv_arch.clash_free); // Hosted Door 2002 vs Wall 2001 excluded!
            let cv_mep = w.evaluate_coordination_view(15021).unwrap();
            assert!(!cv_mep.clash_free);
            assert_eq!(cv_mep.findings.len(), 1);
            assert_eq!(cv_mep.findings[0].element_a, 2010);
            assert_eq!(cv_mep.findings[0].element_b, 2012);
            assert!(cv_mep.to_markdown().contains("CLASHES DETECTED"));

            // Full .rvt CFB binary round-trip verification of `/Global/FabricationScanCatalog`
            let bytes = w.to_bytes().unwrap();
            let mut cfb_doc = cfb::CompoundFile::open(Cursor::new(bytes)).unwrap();
            let mut paged_buf = Vec::new();
            std::io::Read::read_to_end(&mut cfb_doc.open_stream("/Global/FabricationScanCatalog").unwrap(), &mut paged_buf).unwrap();
            let unpaged = unpage_cfb_stream(&paged_buf).unwrap();
            let decoded = decode_fabrication_scan_catalog(&unpaged).unwrap();
            assert_eq!(decoded, w.fabrication_scan_catalog().unwrap());
        }
    }

    #[test]
    fn phase15_negative_and_adversarial_rcfs_validation_tests() {
        let valid_pc = PointCloudScanSpec {
            id: 100,
            name: "Scan A".to_string(),
            format: PointCloudFormat::E57,
            source_path: "scans/a.e57".to_string(),
            registration: Transform3D::identity(),
            voxel_size_m: 0.1,
            samples: vec![PointCloudSample { position_m: [1.0, 2.0, 3.0], intensity: 10, classification: 6 }],
        };

        // 1. Point cloud path traversal, extension mismatch, bad voxel size, non-orthonormal transform, non-finite point
        for bad_path in ["../a.e57", "/abs/a.e57", "C:/a.e57", "scans\\a.e57", "scans/a.las"] {
            let mut pc = valid_pc.clone();
            pc.source_path = bad_path.to_string();
            assert!(validate_fabrication_scan_catalog(&FabricationScanCatalog { point_clouds: vec![pc], ..Default::default() }).is_err());
        }
        for bad_vox in [0.0, 0.01, 10.1, f64::NAN, f64::INFINITY] {
            let mut pc = valid_pc.clone();
            pc.voxel_size_m = bad_vox;
            assert!(validate_fabrication_scan_catalog(&FabricationScanCatalog { point_clouds: vec![pc], ..Default::default() }).is_err());
        }
        {
            let mut pc = valid_pc.clone();
            pc.registration.axes = [[2.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
            assert!(validate_fabrication_scan_catalog(&FabricationScanCatalog { point_clouds: vec![pc], ..Default::default() }).is_err());
        }
        {
            let mut pc = valid_pc.clone();
            pc.samples[0].position_m[0] = f64::NAN;
            assert!(validate_fabrication_scan_catalog(&FabricationScanCatalog { point_clouds: vec![pc], ..Default::default() }).is_err());
        }

        // 2. Fabrication spool negative checks: duplicate spool code, empty members, duplicate member, bad unit weight
        let valid_sp = FabricationSpoolSpec {
            id: 200,
            spool_code: "SP-1".to_string(),
            name: "Spool 1".to_string(),
            discipline: FabricationDiscipline::Piping,
            status: FabricationStatus::Detailing,
            material_grade: "A53".to_string(),
            member_element_ids: vec![10],
            shop_weld_count: 1,
            field_weld_count: 1,
            unit_weight_kg_per_m: 12.0,
        };
        let mut dup_sp = valid_sp.clone();
        dup_sp.id = 201;
        assert!(
            validate_fabrication_scan_catalog(&FabricationScanCatalog {
                fabrication_spools: vec![valid_sp.clone(), dup_sp],
                ..Default::default()
            })
            .is_err()
        );
        for bad_wt in [0.0, -5.0, 10_000.1, f64::NAN] {
            let mut sp = valid_sp.clone();
            sp.unit_weight_kg_per_m = bad_wt;
            assert!(
                validate_fabrication_scan_catalog(&FabricationScanCatalog { fabrication_spools: vec![sp], ..Default::default() }).is_err()
            );
        }

        // 3. Coordination view negative checks: empty categories, duplicate category, bad tolerance
        let valid_cv = CoordinationViewSpec {
            id: 300,
            name: "CV-1".to_string(),
            view_id: 6001,
            phase_id: None,
            clearance_tolerance_m: 0.05,
            discipline_categories: vec![CategoryId::Beam, CategoryId::Pipe],
        };
        for bad_tol in [-0.01, 2.1, f64::NAN] {
            let mut cv = valid_cv.clone();
            cv.clearance_tolerance_m = bad_tol;
            assert!(
                validate_fabrication_scan_catalog(&FabricationScanCatalog { coordination_views: vec![cv], ..Default::default() }).is_err()
            );
        }
        {
            let mut cv = valid_cv.clone();
            cv.discipline_categories = vec![CategoryId::Beam, CategoryId::Beam];
            assert!(
                validate_fabrication_scan_catalog(&FabricationScanCatalog { coordination_views: vec![cv], ..Default::default() }).is_err()
            );
        }

        // 4. Adversarial RCFS v1 binary decoder checks: magic, version, EOF, trailing byte, zip bomb, enum/opt corruption
        assert!(decode_fabrication_scan_catalog(&gzip(b"NOPE\x01\x00\x00\x00").unwrap()).is_err());
        assert!(decode_fabrication_scan_catalog(&gzip(b"RCFS\x02\x00\x00\x00").unwrap()).is_err());
        assert!(decode_fabrication_scan_catalog(&gzip(b"RCFS\x01\x00").unwrap()).is_err());
        let empty_gz = encode_fabrication_scan_catalog(&FabricationScanCatalog::default()).unwrap();
        let mut raw_empty = Vec::new();
        std::io::Read::read_to_end(&mut flate2::read::GzDecoder::new(&empty_gz[..]), &mut raw_empty).unwrap();
        raw_empty.push(0xAA);
        assert!(decode_fabrication_scan_catalog(&gzip(&raw_empty).unwrap()).is_err());
        let bomb = vec![0u8; MAX_FABRICATION_SCAN_CATALOG_DECOMPRESSED_BYTES + 64];
        assert!(decode_fabrication_scan_catalog(&gzip(&bomb).unwrap()).is_err());

        // Corrupt PointCloudFormat tag, FabricationDiscipline tag, FabricationStatus tag, and phase_id option tag
        let full_cat = FabricationScanCatalog {
            point_clouds: vec![valid_pc.clone()],
            fabrication_spools: vec![valid_sp.clone()],
            coordination_views: vec![valid_cv.clone()],
        };
        let mut raw = Vec::new();
        std::io::Read::read_to_end(&mut flate2::read::GzDecoder::new(&encode_fabrication_scan_catalog(&full_cat).unwrap()[..]), &mut raw)
            .unwrap();
        // PointCloud: id=100 (4) + "Scan A" (10) -> format tag (0)
        let pc_marker = [100u8, 0, 0, 0, 6, 0, 0, 0, b'S', b'c', b'a', b'n', b' ', b'A'];
        let fmt_pos = raw.windows(pc_marker.len()).position(|w| w == pc_marker).unwrap() + pc_marker.len();
        assert_eq!(raw[fmt_pos], 0);
        let mut bad_fmt = raw.clone();
        bad_fmt[fmt_pos] = 99;
        assert!(decode_fabrication_scan_catalog(&gzip(&bad_fmt).unwrap()).is_err());

        // FabricationSpool: id=200 (4) + "SP-1" (8) + "Spool 1" (11) -> discipline (1), status (0)
        let sp_marker = [200u8, 0, 0, 0, 4, 0, 0, 0, b'S', b'P', b'-', b'1', 7, 0, 0, 0, b'S', b'p', b'o', b'o', b'l', b' ', b'1'];
        let disc_pos = raw.windows(sp_marker.len()).position(|w| w == sp_marker).unwrap() + sp_marker.len();
        assert_eq!(raw[disc_pos], 1);
        assert_eq!(raw[disc_pos + 1], 0);
        let mut bad_disc = raw.clone();
        bad_disc[disc_pos] = 99;
        assert!(decode_fabrication_scan_catalog(&gzip(&bad_disc).unwrap()).is_err());
        let mut bad_stat = raw.clone();
        bad_stat[disc_pos + 1] = 99;
        assert!(decode_fabrication_scan_catalog(&gzip(&bad_stat).unwrap()).is_err());

        // CoordinationView: id=300 (4) + "CV-1" (8) + view_id=6001 (4) -> phase_id opt tag (0)
        let cv_marker = [44u8, 1, 0, 0, 4, 0, 0, 0, b'C', b'V', b'-', b'1', 0x71, 0x17, 0, 0];
        let opt_pos = raw.windows(cv_marker.len()).position(|w| w == cv_marker).unwrap() + cv_marker.len();
        assert_eq!(raw[opt_pos], 0);
        let mut bad_opt = raw.clone();
        bad_opt[opt_pos] = 2;
        assert!(decode_fabrication_scan_catalog(&gzip(&bad_opt).unwrap()).is_err());

        // 5. Additional Round 1 P1/P2 edge-case coverage:
        // (a) Las14 positive (.las and .laz) and negative (.e57 mismatch)
        for ok_path in ["scans/site.las", "scans/site.LAZ"] {
            let mut las = valid_pc.clone();
            las.format = PointCloudFormat::Las14;
            las.source_path = ok_path.to_string();
            assert!(validate_fabrication_scan_catalog(&FabricationScanCatalog { point_clouds: vec![las], ..Default::default() }).is_ok());
        }
        {
            let mut las_bad = valid_pc.clone();
            las_bad.format = PointCloudFormat::Las14;
            las_bad.source_path = "scans/site.e57".to_string();
            assert!(
                validate_fabrication_scan_catalog(&FabricationScanCatalog { point_clouds: vec![las_bad], ..Default::default() }).is_err()
            );
        }

        // (b) Rotated (90 deg Z) and mirrored (det == -1) orthonormal Transform3D
        {
            let mut rot_pc = valid_pc.clone();
            rot_pc.registration = Transform3D { origin_m: [1.0, 2.0, 0.0], axes: [[0.0, 1.0, 0.0], [-1.0, 0.0, 0.0], [0.0, 0.0, 1.0]] };
            rot_pc.samples = vec![PointCloudSample { position_m: [1.0, 0.0, 3.0], intensity: 100, classification: 6 }];
            let idx = rot_pc.build_voxel_index().unwrap();
            assert!((idx.world_min_m[0] - 1.0).abs() < 1e-9);
            assert!((idx.world_min_m[1] - 3.0).abs() < 1e-9);
            assert!((idx.world_min_m[2] - 3.0).abs() < 1e-9);
        }
        {
            let mut mir_pc = valid_pc.clone();
            mir_pc.registration = Transform3D { origin_m: [0.0, 0.0, 0.0], axes: [[-1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]] };
            mir_pc.samples = vec![PointCloudSample { position_m: [2.0, 1.0, 0.0], intensity: 100, classification: 6 }];
            let idx = mir_pc.build_voxel_index().unwrap();
            assert!((idx.world_min_m[0] + 2.0).abs() < 1e-9);
        }

        // (c) Voxel f64->i64 overflow guard (extreme coordinate)
        {
            let mut big_pc = valid_pc.clone();
            big_pc.samples = vec![PointCloudSample { position_m: [1e18, 0.0, 0.0], intensity: 1, classification: 1 }];
            assert!(big_pc.build_voxel_index().is_err());
        }

        // (d) Empty members, duplicate member, empty discipline categories
        {
            let mut sp_empty = valid_sp.clone();
            sp_empty.member_element_ids.clear();
            assert!(
                validate_fabrication_scan_catalog(&FabricationScanCatalog { fabrication_spools: vec![sp_empty], ..Default::default() })
                    .is_err()
            );
            let mut sp_dup_mem = valid_sp.clone();
            sp_dup_mem.member_element_ids = vec![10, 10];
            assert!(
                validate_fabrication_scan_catalog(&FabricationScanCatalog { fabrication_spools: vec![sp_dup_mem], ..Default::default() })
                    .is_err()
            );
            let mut cv_empty = valid_cv.clone();
            cv_empty.discipline_categories.clear();
            assert!(
                validate_fabrication_scan_catalog(&FabricationScanCatalog { coordination_views: vec![cv_empty], ..Default::default() })
                    .is_err()
            );
        }

        // (e) Writer-level error paths: inside-AABB deviation, missing IDs, dangling members, invalid tolerance_m, Temporary phase status
        {
            let ft = |m: f64| m / 0.3048;
            let mut w = RvtWriter::new_project(2026, "phase15_edge.rvt");
            w.add_level(LevelSpec { id: 1001, name: "L1".to_string(), elevation_feet: 0.0, building_story: true });
            w.add_phase(PhaseSpec { id: 5001, name: "Existing".to_string(), description: String::new() }).unwrap();
            w.add_phase(PhaseSpec { id: 5002, name: "Renovation".to_string(), description: String::new() }).unwrap();
            w.add_element(ElementSpec {
                id: 2001,
                category: CategoryId::Wall,
                placed: true,
                bbox: FeetBox { min: [0.0, ft(-0.1), 0.0], max: [ft(4.0), ft(0.1), ft(3.0)] },
                refs: vec![1001],
            });
            w.add_element(ElementSpec {
                id: 2002,
                category: CategoryId::Wall,
                placed: true,
                bbox: FeetBox { min: [0.0, ft(5.0), 0.0], max: [ft(2.0), ft(5.2), ft(3.0)] },
                refs: vec![1001],
            });
            w.add_view(ViewSpec {
                id: 6001,
                name: "3D Coord".to_string(),
                kind: ViewKind::ThreeD,
                discipline: ViewDiscipline::Coordination,
                level_id: None,
                phase_id: Some(5002),
                scale: 100,
                crop_box_m: None,
            })
            .unwrap();
            // Inside-AABB point (2.0, 0.0, 1.5 is 0.10m inside Wall 2001 AABB [0..4, -0.1..0.1, 0..3], nearest face y=+/-0.1)
            w.add_point_cloud_scan(PointCloudScanSpec {
                id: 15100,
                name: "Inside AABB Scan".to_string(),
                format: PointCloudFormat::Las14,
                source_path: "scans/inside.las".to_string(),
                registration: Transform3D::identity(),
                voxel_size_m: 0.2,
                samples: vec![PointCloudSample { position_m: [2.0, 0.0, 1.5], intensity: 500, classification: 6 }],
            });
            let inside_tight = w.analyze_scan_deviations(15100, 0.01).unwrap();
            assert!(!inside_tight.all_within_tolerance);
            assert_eq!(inside_tight.rows.len(), 1);
            assert!((inside_tight.rows[0].max_deviation_m - 0.1).abs() < 1e-6);
            let inside_loose = w.analyze_scan_deviations(15100, 0.15).unwrap();
            assert!(inside_loose.all_within_tolerance);

            // Invalid tolerance_m on analyze_scan_deviations
            for bad_tol in [-0.01, 10.1, f64::NAN, f64::INFINITY] {
                assert!(w.analyze_scan_deviations(15100, bad_tol).is_err());
            }

            // Missing scan_id, spool_id, phase_id, coord_view_id
            assert!(w.analyze_scan_deviations(99999, 0.02).is_err());
            assert!(w.generate_fabrication_cut_list(99999).is_err());
            assert!(w.evaluate_phased_renovation_delta(99999).is_err());
            assert!(w.evaluate_coordination_view(99999).is_err());

            // Temporary phase status (created & demolished in phase 5002): counted in delta & excluded from coordination view
            w.element_phases.push(ElementPhaseSpec { element_id: 2002, created_phase_id: 5002, demolished_phase_id: Some(5002) });
            let temp_delta = w.evaluate_phased_renovation_delta(5002).unwrap();
            assert_eq!(temp_delta.total_temporary, 1);
            w.add_coordination_view(CoordinationViewSpec {
                id: 15120,
                name: "Temp Exclusion Check".to_string(),
                view_id: 6001,
                phase_id: Some(5002),
                clearance_tolerance_m: 0.0,
                discipline_categories: vec![CategoryId::Wall],
            });
            let temp_cv = w.evaluate_coordination_view(15120).unwrap();
            assert_eq!(temp_cv.checked_elements, 1); // Only 2001 active; Temporary 2002 excluded!

            // Dangling member_element_ids in validate_phase15 and generate_fabrication_cut_list
            w.add_fabrication_spool(FabricationSpoolSpec {
                id: 15110,
                spool_code: "BAD-1".to_string(),
                name: "Dangling Member Spool".to_string(),
                discipline: FabricationDiscipline::Piping,
                status: FabricationStatus::Detailing,
                material_grade: "A53".to_string(),
                member_element_ids: vec![77777],
                shop_weld_count: 1,
                field_weld_count: 0,
                unit_weight_kg_per_m: 10.0,
            });
            assert!(w.generate_fabrication_cut_list(15110).is_err());
            assert!(w.to_bytes().is_err());

            // Missing view_id on coordination view rejected by validate_phase15
            let mut w_bad_view = RvtWriter::new_project(2026, "bad_view.rvt");
            w_bad_view.add_level(LevelSpec { id: 1001, name: "L1".to_string(), elevation_feet: 0.0, building_story: true });
            w_bad_view.add_coordination_view(CoordinationViewSpec {
                id: 15121,
                name: "Missing View".to_string(),
                view_id: 88888,
                phase_id: None,
                clearance_tolerance_m: 0.0,
                discipline_categories: vec![CategoryId::Wall],
            });
            assert!(w_bad_view.to_bytes().is_err());
        }
    }

    #[test]
    fn revit_2026_binary_framing_and_required_streams_parity() {
        use std::io::Read;
        let mut w = RvtWriter::new_project(2026, "C:\\Projects\\Fallingwater2026.rvt");
        w.add_workset("Architecture")
            .add_workset("Structure")
            .add_history_episode("12345678-9abc-4def-8123-456789abcdef")
            .add_level(LevelSpec::from_meters(1001, "Level 1", 0.0).unwrap())
            .add_element(ElementSpec {
                id: 2001,
                category: CategoryId::Wall,
                placed: true,
                bbox: FeetBox::from_meters([0.0, 0.0, 0.0], [10.0, 0.3, 3.0]).unwrap(),
                refs: vec![1001],
            });
        w.include_preview = true;
        w.include_transmission_data = true;
        let bytes = w.to_bytes().unwrap();

        let mut cfb_doc = cfb::CompoundFile::open(Cursor::new(&bytes)).unwrap();

        // 1. /BasicFileInfo UTF-16LE clean (no odd-byte shift / mojibake on Author: / ClientAppName:)
        let mut bfi = Vec::new();
        cfb_doc.open_stream("/BasicFileInfo").unwrap().read_to_end(&mut bfi).unwrap();
        let needle = wide_utf16("Worksharing: ");
        let start = bfi.windows(needle.len()).position(|win| win == needle.as_slice()).expect("UTF-16LE text start");
        let text_bytes = &bfi[start..];
        let u16s: Vec<u16> = text_bytes.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
        let bfi_text = String::from_utf16(&u16s).expect("valid UTF-16LE BasicFileInfo");
        assert!(bfi_text.contains("IsSingleUserCloudModel: False\r\n"), "BasicFileInfo cloud line corrupted: {bfi_text}");
        assert!(bfi_text.contains("Author: RevCraft Studio"), "BasicFileInfo Author mojibake: {bfi_text}");
        assert!(bfi_text.contains("ClientAppName: RevCraft"), "BasicFileInfo ClientAppName mojibake: {bfi_text}");

        // 2. /Contents present with 0x05221962 framing + GZIP@24 containing UTF-16LE GLOBAL
        assert!(cfb_doc.exists("/Contents"), "missing /Contents stream");
        let mut contents = Vec::new();
        cfb_doc.open_stream("/Contents").unwrap().read_to_end(&mut contents).unwrap();
        assert!(contents.len() > 24);
        assert_eq!(&contents[0..4], &[0x62, 0x19, 0x22, 0x05], "/Contents missing 0x05221962 magic");
        assert_eq!(&contents[16..20], &[0x62, 0x19, 0x22, 0x05], "/Contents missing inner 0x05221962 magic");
        assert_eq!(&contents[24..27], &[0x1f, 0x8b, 0x08], "/Contents missing GZIP@24");
        let mut contents_raw = Vec::new();
        flate2::read::GzDecoder::new(&contents[24..]).read_to_end(&mut contents_raw).unwrap();
        let global_w = wide_utf16("GLOBAL");
        assert!(
            contents_raw.windows(global_w.len()).any(|win| win == global_w.as_slice()),
            "/Contents GZIP@24 payload missing UTF-16LE GLOBAL"
        );

        // 3. /Global/Latest, /Global/DocumentIncrementTable, /Global/ContentDocuments present with u64 + GZIP@8
        for stream_name in ["/Global/Latest", "/Global/DocumentIncrementTable", "/Global/ContentDocuments"] {
            assert!(cfb_doc.exists(stream_name), "missing {stream_name}");
            let mut s = Vec::new();
            cfb_doc.open_stream(stream_name).unwrap().read_to_end(&mut s).unwrap();
            assert!(s.len() > 18, "{stream_name} too short");
            assert_eq!(&s[8..11], &[0x1f, 0x8b, 0x08], "{stream_name} missing GZIP@8");
        }

        // 4. /Global/History and /Global/PartitionTable have 8-byte u64 prefix + GZIP@8 and still decode
        let mut hist = Vec::new();
        cfb_doc.open_stream("/Global/History").unwrap().read_to_end(&mut hist).unwrap();
        assert_eq!(&hist[8..11], &[0x1f, 0x8b, 0x08], "/Global/History must have 8-byte u64 prefix before GZIP@8");
        let decoded_hist = phase2::decode_global_history(&hist).unwrap();
        assert!(decoded_hist.iter().any(|g| g == "12345678-9abc-4def-8123-456789abcdef"));

        let mut pt = Vec::new();
        cfb_doc.open_stream("/Global/PartitionTable").unwrap().read_to_end(&mut pt).unwrap();
        assert_eq!(&pt[8..11], &[0x1f, 0x8b, 0x08], "/Global/PartitionTable must have 8-byte u64 prefix before GZIP@8");
        let decoded_pt = phase2::decode_partition_table(&pt).unwrap();
        assert!(decoded_pt.iter().any(|ws| ws == "Architecture"));
        assert!(decoded_pt.iter().any(|ws| ws == "Structure"));
        assert_eq!(w.max_used_id(), 2001);
        // max_used_id() must also account for compound_types
        w.compound_types.push(CompoundTypeData { type_id: 9876, name: "Exterior Core".into(), layers: vec![] });
        assert_eq!(w.max_used_id(), 9876);

        // 5. /TransmissionData: 4-byte LE u32 UTF-16LE char count prefix, NO BOM, version="5"
        let mut td = Vec::new();
        cfb_doc.open_stream("/TransmissionData").unwrap().read_to_end(&mut td).unwrap();
        assert_ne!(&td[..2], &[0xff, 0xfe], "/TransmissionData must not start with UTF-16LE BOM");
        let char_count = u32::from_le_bytes([td[0], td[1], td[2], td[3]]) as usize;
        assert_eq!(td.len(), 4 + char_count * 2, "/TransmissionData length must equal 4 + u32_chars * 2");
        let td_u16: Vec<u16> = td[4..].as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
        let td_xml = String::from_utf16(&td_u16).unwrap();
        assert!(td_xml.contains("version=\"5\""), "/TransmissionData must declare version=\"5\": {td_xml}");

        // 6. /RevitPreview4.0: 0x05221962 FilePreview/ARasterImage wrapper + u32 png_len before PNG
        let mut prev = Vec::new();
        cfb_doc.open_stream("/RevitPreview4.0").unwrap().read_to_end(&mut prev).unwrap();
        assert_eq!(&prev[0..4], &[0x62, 0x19, 0x22, 0x05], "/RevitPreview4.0 missing 0x05221962 header");
        assert!(prev.windows(b"FilePreview".len()).any(|win| win == b"FilePreview"));
        assert!(prev.windows(b"ARasterImage".len()).any(|win| win == b"ARasterImage"));
        let png_off = prev.windows(8).position(|win| win == b"\x89PNG\r\n\x1a\n").expect("PNG signature inside /RevitPreview4.0");
        assert!(png_off > 4, "PNG must be preceded by FilePreview header + u32 length");
        let png_found = bimcraft_rvt::preview::find(&prev).expect("bimcraft_rvt::preview::find must still decode PNG");
        assert!(png_found.png.starts_with(b"\x89PNG\r\n\x1a\n"));
        let declared_png_len = u32::from_le_bytes([prev[png_off - 4], prev[png_off - 3], prev[png_off - 2], prev[png_off - 1]]) as usize;
        assert_eq!(declared_png_len, png_found.png.len(), "/RevitPreview4.0 u32 PNG length prefix mismatch");

        // 7. /Partitions/21 header has zero 0x5A placeholder bytes; paged() trailer has valid CRC32 and zero 0xA5 fill
        let mut part = Vec::new();
        cfb_doc.open_stream("/Partitions/21").unwrap().read_to_end(&mut part).unwrap();
        assert!(!part[8..44].contains(&0x5a), "/Partitions/21 header must not contain 0x5A placeholders");
        let p = paged(&vec![0x42u8; PAGE_PAYLOAD + 16]);
        assert_ne!(&p[PAGE_PAYLOAD..PAGE_STORED], &[0xa5; 16], "paged() trailer must not be 0xA5 placeholder fill");
        let mut expected_crc = Crc::new();
        expected_crc.update(&p[..PAGE_PAYLOAD]);
        let stored_crc = u32::from_le_bytes([p[PAGE_PAYLOAD + 8], p[PAGE_PAYLOAD + 9], p[PAGE_PAYLOAD + 10], p[PAGE_PAYLOAD + 11]]);
        assert_eq!(stored_crc, expected_crc.sum(), "paged() trailer CRC32 mismatch");
    }
}
