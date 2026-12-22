//! Clean-room pure-Rust `.rvt` project and `.rfa` family binary container writer.
//!
//! Produces valid MS-CFB (OLE2 Compound File Binary) containers containing:
//! - `/BasicFileInfo` (binary head + UTF-16LE `Key: value` metadata lines)
//! - `/Formats/Latest` (paged gzip class schema table)
//! - `/Global/ElemTable` (paged global element ID table)
//! - `/Partitions/21` (paged gzip partition with 64-bit [2024+] or 32-bit [<=2023] records)
//! - `/RevitPreview4.0` (clean-room generated PNG thumbnail)
//! - `/TransmissionData` (clean-room UTF-16LE XML manifest)
//!
//! Zero Autodesk templates, families, icons, or proprietary code are bundled or copied.

#![forbid(unsafe_code)]

pub mod phase2;
pub mod phase3;
pub use phase2::{
    FamilyTypeSpec, ParameterEntry, ParameterGroup, ParameterValue, PartAtomSpec, SolidPrimitive, decode_global_history,
    decode_parameter_set, decode_partition_table, format_ms_dtyp_guid, format_revit_unique_id, parse_uuid_to_ms_dtyp, unpage_cfb_stream,
};
pub use phase3::{
    CompoundLayerSpec, CompoundTypeData, FamilyTypeCatalog, GeometryBody, GeometryEntry, LayerFunction, ProjectAtomSpec, RoomIdentitySpec,
    TypeCatalogColumn, TypeCatalogParamType, TypeCatalogRow, WallCurve, WallGeometrySpec, WallOrientationSpec, decode_geometry_table,
    decode_type_catalog_csv, decode_type_catalog_stream, encode_geometry_table, encode_project_information_zip, encode_type_catalog_stream,
};

use std::collections::BTreeSet;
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
    Roof,
    Column,
    Room,
    Beam,
    Duct,
    Pipe,
    Material,
    GenericModel,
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
            Self::Roof => -2_000_035,
            Self::Column => -2_000_100,
            Self::Room => -2_000_160,
            Self::Beam => -2_001_320,
            Self::Duct => -2_008_000,
            Self::Pipe => -2_008_044,
            Self::Material => -2_000_700,
            Self::GenericModel => -2_000_151,
            Self::Custom(id) => id,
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
        Ok(())
    }

    /// Serialize the complete MS-CFB `.rvt` or `.rfa` file into bytes.
    pub fn to_bytes(&self) -> Result<Vec<u8>, WriteError> {
        self.validate()?;
        let basic = encode_basic_file_info(&self.info);
        let formats = paged(&gzip(&encode_schema())?);
        let elem_table = paged(&encode_global(&self.encode_element_table())?);
        let partition_raw = self.encode_partition_payload();
        let partition = paged(&encode_partition(&[&partition_raw])?);

        let mut file = cfb::CompoundFile::create(Cursor::new(Vec::new()))?;
        file.create_stream("/BasicFileInfo")?.write_all(&basic)?;

        file.create_storage("/Formats")?;
        file.create_stream("/Formats/Latest")?.write_all(&formats)?;

        file.create_storage("/Global")?;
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
        if !self.geometry_entries.is_empty() {
            let gt = paged(&phase3::encode_geometry_table(&self.geometry_entries)?);
            file.create_stream("/Global/GeometryTable")?.write_all(&gt)?;
        }
        if let Some(ref catalog) = self.family_type_catalog {
            let cat_stream = paged(&phase3::encode_type_catalog_stream(catalog)?);
            file.create_stream("/Global/FamilyTypeCatalog")?.write_all(&cat_stream)?;
        }

        file.create_storage("/Partitions")?;
        file.create_stream("/Partitions/21")?.write_all(&partition)?;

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
            let preview = encode_clean_room_preview_png(16, 16)?;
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

    fn encode_element_table(&self) -> Vec<u8> {
        let mut ids: Vec<u32> = Vec::new();
        ids.extend(self.elements.iter().map(|e| e.id));
        ids.extend(self.levels.iter().map(|l| l.id));
        ids.extend(self.types.iter().map(|t| t.id));
        ids.extend(self.materials.iter().map(|m| m.id));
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

    fn encode_partition_payload(&self) -> Vec<u8> {
        let wide = self.is_wide();
        let mut out = Vec::new();
        if wide {
            for e in &self.elements {
                out.extend_from_slice(&encode_record64(e));
            }
            for l in &self.levels {
                out.extend_from_slice(&encode_level64(l));
            }
            for t in &self.types {
                out.extend_from_slice(&encode_type64(t));
            }
        } else {
            for e in &self.elements {
                out.extend_from_slice(&encode_record32(e));
                out.extend_from_slice(&[0x44; 5]);
            }
            for l in &self.levels {
                out.extend_from_slice(&encode_level32(l));
                out.extend_from_slice(&[0x44; 3]);
            }
            for t in &self.types {
                out.extend_from_slice(&encode_type32(t));
                out.extend_from_slice(&[0x44; 3]);
            }
        }
        for m in &self.materials {
            let mat_type = TypeSpec { id: m.id, category: CategoryId::Material };
            if wide {
                out.extend_from_slice(&encode_type64(&mat_type));
            } else {
                out.extend_from_slice(&encode_type32(&mat_type));
                out.extend_from_slice(&[0x44; 3]);
            }
        }
        for m in &self.materials {
            out.extend_from_slice(&encode_material_object(m, wide));
        }
        for ct in &self.compound_types {
            out.extend_from_slice(&phase3::encode_compound_type_data(ct, self.info.release));
        }
        for wg in &self.wall_geometries {
            out.extend_from_slice(&phase3::encode_wall_geometry_data(wg, self.info.release));
        }
        for ri in &self.room_identities {
            out.extend_from_slice(&phase3::encode_room_identity_data(ri, wide));
        }
        for l in &self.levels {
            out.extend_from_slice(&encode_level_name_block(l, wide));
        }
        out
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
    let mut lines: Vec<Vec<u8>> = vec![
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
    ];
    let mut cloud = wide_utf16("IsSingleUserCloudModel: ");
    cloud.extend_from_slice(b"\0False\0");
    lines.push(cloud);
    lines.push(wide_utf16(&format!("Author: {}", info.author)));
    lines.push(wide_utf16(&format!("ClientAppName: {}", info.client_app)));

    let last = lines.len().saturating_sub(1);
    for (i, line) in lines.into_iter().enumerate() {
        out.extend_from_slice(&line);
        out.extend_from_slice(if i == last { &[0x0d, 0x0a] } else { &[0x0d, 0, 0x0a, 0] });
    }
    out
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

fn encode_refs(refs: &[u64], wide: bool) -> Vec<u8> {
    let mut f = Vec::new();
    f.extend_from_slice(&(refs.len() as u32).to_le_bytes());
    for v in refs {
        if wide {
            f.extend_from_slice(&v.to_le_bytes());
        } else {
            f.extend_from_slice(&(*v as u32).to_le_bytes());
        }
    }
    if !refs.is_empty() || !wide {
        f.extend_from_slice(&0u32.to_le_bytes());
    }
    f
}

fn encode_frame64(raw_id: u64, category: i64, placed: bool, bbox: [f64; 6], refs: &[u64]) -> Vec<u8> {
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
    f.extend_from_slice(&100u16.to_le_bytes());
    f.extend_from_slice(&[0xff; 4]);
    f.extend_from_slice(&marker());
    f.extend_from_slice(&encode_bbox(&bbox));
    f.extend_from_slice(&encode_refs(refs, true));
    f
}

fn encode_record64(e: &ElementSpec) -> Vec<u8> {
    let mut f = encode_frame64(e.id.into(), e.category.as_i64(), e.placed, e.bbox.to_array(), &e.refs);
    let size = f.len() as u32;
    f[8..12].copy_from_slice(&size.to_le_bytes());
    f.extend_from_slice(&[0; 8]);
    f.extend_from_slice(&0u32.to_le_bytes());
    f.extend_from_slice(&size.to_le_bytes());
    f
}

fn encode_level64(l: &LevelSpec) -> Vec<u8> {
    let mut f = encode_frame64(l.id.into(), CategoryId::Level.as_i64(), true, [0.0; 6], &[]);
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
    let mut f = encode_frame64(t.id.into(), t.category.as_i64(), true, [0.0; 6], &[]);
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

fn encode_record32(e: &ElementSpec) -> Vec<u8> {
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
    f.extend_from_slice(&100u16.to_le_bytes());
    f.extend_from_slice(&[0xff; 4]);
    f.extend_from_slice(&marker());
    f.extend_from_slice(&encode_bbox(&e.bbox.to_array()));
    f.extend_from_slice(&encode_refs(&e.refs, false));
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
    let mut out = vec![9, 0, 0, 0, 0, 0, 0, 0];
    out.resize(44, 0x5a);
    for (i, chunk) in chunks.iter().enumerate() {
        out.extend_from_slice(&gzip(chunk)?);
        if i + 1 < chunks.len() {
            out.extend_from_slice(&[0x77; 32]);
        }
    }
    Ok(out)
}

fn paged(payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + payload.len() / PAGE_PAYLOAD * (PAGE_STORED - PAGE_PAYLOAD));
    for chunk in payload.chunks(PAGE_PAYLOAD) {
        out.extend_from_slice(chunk);
        if chunk.len() == PAGE_PAYLOAD {
            out.resize(out.len() + PAGE_STORED - PAGE_PAYLOAD, 0xa5);
        }
    }
    out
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

/// Clean-room UTF-16LE XML manifest for `/TransmissionData`.
fn encode_transmission_data(guid: &str, kind: DocumentKind) -> Vec<u8> {
    let kind_str = match kind {
        DocumentKind::ProjectRvt => "Project",
        DocumentKind::FamilyRfa => "Family",
    };
    let escaped_guid = xml_escape_attr(guid);
    let xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-16\"?>\r\n<TransmissionData version=\"4\" isTransmitted=\"false\" documentKind=\"{kind_str}\" documentGuid=\"{escaped_guid}\"/>\r\n"
    );
    let mut out = vec![0xff, 0xfe]; // UTF-16LE BOM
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

        // Verify /TransmissionData UTF-16LE XML escapes special chars properly
        let td_bytes = rvt.read_stream("TransmissionData").unwrap();
        assert_eq!(&td_bytes[..2], &[0xff, 0xfe]);
        let u16s: Vec<u16> = td_bytes[2..].as_chunks::<2>().0.iter().map(|&c| u16::from_le_bytes(c)).collect();
        let xml = String::from_utf16(&u16s).unwrap();
        assert!(xml.contains("documentGuid=\"guid-&quot;&lt;&gt;&amp;&apos;-test\""));

        // Verify 32-bit multi-ref and zero-ref elements round-trip cleanly
        let inv = rvt.inventory().unwrap();
        assert!(inv.elements.iter().any(|e| e.id == 20 && e.category == CategoryId::Wall.as_i64()));
        assert!(inv.elements.iter().any(|e| e.id == 21 && e.category == CategoryId::Column.as_i64()));

        // Verify paged() interleaves 16-byte trailers after every 32,768-byte payload page
        let big = vec![0x42u8; PAGE_PAYLOAD * 2 + 123];
        let p = paged(&big);
        assert_eq!(p.len(), PAGE_STORED * 2 + 123);
        assert_eq!(&p[PAGE_PAYLOAD..PAGE_STORED], &[0xa5; 16]);
        assert_eq!(&p[PAGE_STORED + PAGE_PAYLOAD..PAGE_STORED * 2], &[0xa5; 16]);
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
}
