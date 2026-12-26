//! Phase 9: Clean-room Revit Schedules (`OST_Schedules`), Annotation Tags (`OST_*Tags`),
//! and Dimensions (`OST_Dimensions` — Aligned, Linear, Angular, Radial, Diameter, ArcLength,
//! SpotElevation) with live schedule evaluation (filtering, sorting, grouping, aggregation,
//! RFC-4180 CSV & Markdown export) and lossless `/Global/AnnotationScheduleCatalog` (`RCAS` v1).
//!
//! All binary encodings are clean-room synthesized:
//! - Schedules emit `OST_Schedules` (`-2_000_573`) element records + `SymbolNameSpec` entries
//!   recognized by `bimcraft-rvt::Revit::inventory()` across Revit 2023–2026.
//! - Annotation tags emit typed `OST_*Tags` records referencing `[view_id, host_element_id]`
//!   (deduplicated ascending `refs`) with tight head/leader bounding boxes.
//! - Dimensions emit `OST_Dimensions` (`-2_000_260`) records referencing `view_id` and all
//!   witnessed `element_id`s, supporting multi-segment dimension chains, `EQ` constraints,
//!   locks, and prefix/suffix/above/below overrides.
//! - Lossless `/Global/AnnotationScheduleCatalog` (`RCAS` v1) gzip stream preserves full
//!   schedule definitions, tags, and dimensions across all Revit versions (2023–2026) with
//!   bounded decompression (16 MiB) and full semantic validation on both encode and decode.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;

use flate2::read::GzDecoder;

use crate::{CategoryId, FeetBox, METERS_PER_FOOT, ParameterValue, RvtWriter, WriteError, gzip};

/// Maximum decompressed bytes accepted when decoding `/Global/AnnotationScheduleCatalog` (16 MiB).
pub const MAX_ANNOTATION_SCHEDULE_CATALOG_DECOMPRESSED_BYTES: usize = 16 * 1024 * 1024;

const RCAS_MAGIC: &[u8; 4] = b"RCAS";
const RCAS_VERSION: u32 = 1;

const MAX_CATALOG_ENTRIES: usize = 65_536;
const MAX_SCHEDULE_FIELDS: usize = 64;
const MAX_SCHEDULE_FILTERS: usize = 32;
const MAX_SCHEDULE_SORTS: usize = 8;
const MAX_DIMENSION_REFS: usize = 256;
const MAX_LABEL_CHARS: usize = 128;
const MAX_OVERRIDE_CHARS: usize = 64;
const MAX_STRING_BYTES: usize = 16_384;
const MAX_REVIT_FEET: f64 = 250_000.0;
const UNIT_VEC_TOL: f64 = 1e-6;

// ---------------------------------------------------------------------------
// Validation Helpers
// ---------------------------------------------------------------------------

fn check_id(id: u32, field: &'static str) -> Result<(), WriteError> {
    if id == 0 || id == u32::MAX {
        return Err(WriteError::InvalidField(field, format!("invalid element id {id}")));
    }
    Ok(())
}

fn check_text(s: &str, field: &'static str, allow_empty: bool, max_chars: usize) -> Result<(), WriteError> {
    if !allow_empty && s.trim().is_empty() {
        return Err(WriteError::InvalidField(field, "must not be empty".into()));
    }
    if s.chars().any(|c| c.is_control()) {
        return Err(WriteError::InvalidField(field, "must not contain control characters".into()));
    }
    if s.chars().count() > max_chars {
        return Err(WriteError::InvalidField(field, format!("exceeds {max_chars} characters")));
    }
    if s.len() > MAX_STRING_BYTES {
        return Err(WriteError::InvalidField(field, format!("exceeds {MAX_STRING_BYTES} bytes")));
    }
    Ok(())
}

fn check_point_m(p: [f64; 3], field: &'static str) -> Result<(), WriteError> {
    for c in p {
        if !c.is_finite() {
            return Err(WriteError::InvalidField(field, "coordinates must be finite".into()));
        }
        if (c / METERS_PER_FOOT).abs() > MAX_REVIT_FEET {
            return Err(WriteError::InvalidField(field, format!("coordinate {c}m exceeds Revit bounds")));
        }
    }
    Ok(())
}

fn check_unit_vec(v: [f64; 3], field: &'static str) -> Result<(), WriteError> {
    if v.iter().any(|c| !c.is_finite()) {
        return Err(WriteError::InvalidField(field, "direction vector must be finite".into()));
    }
    let len_sq = v[0] * v[0] + v[1] * v[1] + v[2] * v[2];
    if (len_sq - 1.0).abs() > UNIT_VEC_TOL {
        return Err(WriteError::InvalidField(field, format!("direction vector must be unit length (|v|^2 = {len_sq})")));
    }
    Ok(())
}

fn check_partition(pid: Option<u32>, field: &'static str) -> Result<(), WriteError> {
    if let Some(p) = pid
        && p < 21
    {
        return Err(WriteError::InvalidField(field, format!("partition id {p} must be >= 21")));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// 1. Schedules (`OST_Schedules`)
// ---------------------------------------------------------------------------

/// Aggregation mode applied to a schedule column when grouping or showing grand totals.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScheduleAggregate {
    None,
    Sum,
    Count,
    Min,
    Max,
}

impl ScheduleAggregate {
    fn to_u8(self) -> u8 {
        match self {
            Self::None => 0,
            Self::Sum => 1,
            Self::Count => 2,
            Self::Min => 3,
            Self::Max => 4,
        }
    }

    fn from_u8(v: u8) -> Result<Self, WriteError> {
        match v {
            0 => Ok(Self::None),
            1 => Ok(Self::Sum),
            2 => Ok(Self::Count),
            3 => Ok(Self::Min),
            4 => Ok(Self::Max),
            other => Err(WriteError::InvalidField("phase9", format!("invalid ScheduleAggregate tag {other}"))),
        }
    }
}

/// One column/field in a Revit [`ScheduleSpec`].
#[derive(Debug, Clone, PartialEq)]
pub struct ScheduleFieldSpec {
    /// Built-in field key (`ElementId`, `Category`, `Level`, `FamilyAndType`, `PhaseCreated`,
    /// `PhaseDemolished`, `RoomNumber`, `RoomName`, `Length_m`, `Width_m`, `Height_m`, `Area_m2`,
    /// `Volume_m3`, `Count`) or a custom `ParameterEntry` name.
    pub key: String,
    /// Display column header shown in the schedule table.
    pub heading: String,
    /// Optional column aggregation for grouped rows and grand totals.
    pub aggregate: ScheduleAggregate,
    /// Whether the column is hidden from formatted output (still usable for sorting/filtering).
    pub hidden: bool,
    /// Optional column width in millimetres on sheets (`> 0` and `<= 2000`).
    pub column_width_mm: Option<f64>,
}

impl ScheduleFieldSpec {
    pub fn validate(&self) -> Result<(), WriteError> {
        check_text(&self.key, "schedule.field.key", false, MAX_LABEL_CHARS)?;
        check_text(&self.heading, "schedule.field.heading", false, MAX_LABEL_CHARS)?;
        if let Some(w) = self.column_width_mm
            && (!w.is_finite() || w <= 0.0 || w > 2000.0)
        {
            return Err(WriteError::InvalidField("schedule.field.column_width_mm", format!("column_width_mm {w} must be in (0, 2000]")));
        }
        Ok(())
    }
}

/// Filter comparison operator for a Revit [`ScheduleFilterSpec`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScheduleFilterOp {
    Equals,
    NotEquals,
    Contains,
    GreaterThan,
    LessThan,
    GreaterOrEqual,
    LessOrEqual,
}

impl ScheduleFilterOp {
    fn to_u8(self) -> u8 {
        match self {
            Self::Equals => 0,
            Self::NotEquals => 1,
            Self::Contains => 2,
            Self::GreaterThan => 3,
            Self::LessThan => 4,
            Self::GreaterOrEqual => 5,
            Self::LessOrEqual => 6,
        }
    }

    fn from_u8(v: u8) -> Result<Self, WriteError> {
        match v {
            0 => Ok(Self::Equals),
            1 => Ok(Self::NotEquals),
            2 => Ok(Self::Contains),
            3 => Ok(Self::GreaterThan),
            4 => Ok(Self::LessThan),
            5 => Ok(Self::GreaterOrEqual),
            6 => Ok(Self::LessOrEqual),
            other => Err(WriteError::InvalidField("phase9", format!("invalid ScheduleFilterOp tag {other}"))),
        }
    }
}

/// Filter predicate applied to rows of a [`ScheduleSpec`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduleFilterSpec {
    pub field_key: String,
    pub op: ScheduleFilterOp,
    pub value: String,
}

impl ScheduleFilterSpec {
    pub fn validate(&self) -> Result<(), WriteError> {
        check_text(&self.field_key, "schedule.filter.field_key", false, MAX_LABEL_CHARS)?;
        check_text(&self.value, "schedule.filter.value", true, MAX_LABEL_CHARS)?;
        Ok(())
    }
}

/// Sort/grouping rule for a [`ScheduleSpec`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduleSortSpec {
    pub field_key: String,
    pub ascending: bool,
    pub show_header: bool,
    pub show_footer: bool,
    pub blank_line: bool,
}

impl ScheduleSortSpec {
    pub fn validate(&self) -> Result<(), WriteError> {
        check_text(&self.field_key, "schedule.sort.field_key", false, MAX_LABEL_CHARS)?;
        Ok(())
    }
}

/// Revit tabular schedule definition (`OST_Schedules`, `-2_000_573`).
#[derive(Debug, Clone, PartialEq)]
pub struct ScheduleSpec {
    pub id: u32,
    pub name: String,
    pub target_category: CategoryId,
    pub fields: Vec<ScheduleFieldSpec>,
    pub filters: Vec<ScheduleFilterSpec>,
    pub sort_by: Vec<ScheduleSortSpec>,
    /// When `true`, emits one row per matching element; when `false`, collapses identical
    /// non-aggregated rows and aggregates `Count`/`Sum`/`Min`/`Max` columns.
    pub itemize_every_instance: bool,
    pub show_grand_totals: bool,
    /// Optional phase filter referencing a declared `PhaseSpec::id`.
    pub phase_id: Option<u32>,
    /// Optional partition stream ID (`>= 21`, defaults to `21`).
    pub partition_id: Option<u32>,
}

impl ScheduleSpec {
    pub fn validate(&self) -> Result<(), WriteError> {
        check_id(self.id, "schedule.id")?;
        check_text(&self.name, "schedule.name", false, MAX_LABEL_CHARS)?;
        check_partition(self.partition_id, "schedule.partition_id")?;
        if let Some(pid) = self.phase_id {
            check_id(pid, "schedule.phase_id")?;
        }
        if self.fields.is_empty() || self.fields.len() > MAX_SCHEDULE_FIELDS {
            return Err(WriteError::InvalidField(
                "schedule.fields",
                format!("schedule {} field count {} must be in 1..={MAX_SCHEDULE_FIELDS}", self.id, self.fields.len()),
            ));
        }
        if self.filters.len() > MAX_SCHEDULE_FILTERS {
            return Err(WriteError::InvalidField(
                "schedule.filters",
                format!("schedule {} filter count exceeds {MAX_SCHEDULE_FILTERS}", self.id),
            ));
        }
        if self.sort_by.len() > MAX_SCHEDULE_SORTS {
            return Err(WriteError::InvalidField(
                "schedule.sort_by",
                format!("schedule {} sort count exceeds {MAX_SCHEDULE_SORTS}", self.id),
            ));
        }
        let mut field_keys = BTreeSet::new();
        for f in &self.fields {
            f.validate()?;
            if !field_keys.insert(f.key.as_str()) {
                return Err(WriteError::InvalidField("schedule.fields", format!("duplicate field key '{}'", f.key)));
            }
        }
        for flt in &self.filters {
            flt.validate()?;
            if !field_keys.contains(flt.field_key.as_str()) {
                return Err(WriteError::InvalidField(
                    "schedule.filters",
                    format!("filter references undeclared field '{}'", flt.field_key),
                ));
            }
        }
        let mut sort_keys = BTreeSet::new();
        for srt in &self.sort_by {
            srt.validate()?;
            if !field_keys.contains(srt.field_key.as_str()) {
                return Err(WriteError::InvalidField("schedule.sort_by", format!("sort references undeclared field '{}'", srt.field_key)));
            }
            if !sort_keys.insert(srt.field_key.as_str()) {
                return Err(WriteError::InvalidField("schedule.sort_by", format!("duplicate sort key '{}'", srt.field_key)));
            }
        }
        Ok(())
    }
}

/// Materialized result of evaluating a [`ScheduleSpec`] against an [`RvtWriter`] model.
#[derive(Debug, Clone, PartialEq)]
pub struct EvaluatedSchedule {
    pub schedule_id: u32,
    pub name: String,
    pub headers: Vec<String>,
    pub rows: Vec<Vec<String>>,
    pub grand_totals: Option<Vec<String>>,
    pub matched_element_count: usize,
}

impl EvaluatedSchedule {
    /// Export the evaluated schedule as RFC-4180 CSV with spreadsheet formula-injection neutralization.
    pub fn to_csv(&self) -> String {
        let mut out = String::new();
        let sanitize_cell = |c: &str| -> String {
            let trimmed = c.trim_start();
            let needs_formula_guard = trimmed.starts_with(['=', '+', '@', '\t', '\r'])
                || c.starts_with(['\t', '\r'])
                || (trimmed.starts_with('-') && !trimmed.parse::<f64>().is_ok_and(f64::is_finite));
            if needs_formula_guard { format!("'{c}") } else { c.to_string() }
        };
        let push_row = |buf: &mut String, cols: &[String]| {
            for (i, raw) in cols.iter().enumerate() {
                if i > 0 {
                    buf.push(',');
                }
                let c = sanitize_cell(raw);
                if c.contains(',') || c.contains('"') || c.contains('\n') || c.contains('\r') {
                    buf.push('"');
                    for ch in c.chars() {
                        if ch == '"' {
                            buf.push_str("\"\"");
                        } else {
                            buf.push(ch);
                        }
                    }
                    buf.push('"');
                } else {
                    buf.push_str(&c);
                }
            }
            buf.push_str("\r\n");
        };
        push_row(&mut out, &self.headers);
        for row in &self.rows {
            push_row(&mut out, row);
        }
        if let Some(ref totals) = self.grand_totals {
            push_row(&mut out, totals);
        }
        out
    }

    /// Export the evaluated schedule as a pipe- and newline-escaped Markdown table.
    pub fn to_markdown(&self) -> String {
        let esc = |s: &str| s.replace('\\', "\\\\").replace('|', "\\|").replace(['\r', '\n'], " ");
        let mut out = format!("### {}\n\n", esc(&self.name));
        out.push('|');
        for h in &self.headers {
            out.push(' ');
            out.push_str(&esc(h));
            out.push_str(" |");
        }
        out.push('\n');
        out.push('|');
        for _ in &self.headers {
            out.push_str(" --- |");
        }
        out.push('\n');
        for row in &self.rows {
            out.push('|');
            for cell in row {
                out.push(' ');
                out.push_str(&esc(cell));
                out.push_str(" |");
            }
            out.push('\n');
        }
        if let Some(ref totals) = self.grand_totals {
            out.push('|');
            for cell in totals {
                out.push_str(" **");
                out.push_str(&esc(cell));
                out.push_str("** |");
            }
            out.push('\n');
        }
        out
    }
}

// ---------------------------------------------------------------------------
// 2. Annotation Tags (`OST_*Tags`)
// ---------------------------------------------------------------------------

/// Orientation of a Revit annotation tag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TagOrientation {
    Horizontal,
    Vertical,
    Model,
}

impl TagOrientation {
    fn to_u8(self) -> u8 {
        match self {
            Self::Horizontal => 0,
            Self::Vertical => 1,
            Self::Model => 2,
        }
    }

    fn from_u8(v: u8) -> Result<Self, WriteError> {
        match v {
            0 => Ok(Self::Horizontal),
            1 => Ok(Self::Vertical),
            2 => Ok(Self::Model),
            other => Err(WriteError::InvalidField("phase9", format!("invalid TagOrientation tag {other}"))),
        }
    }
}

/// Leader endpoint behavior for an annotation tag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TagLeaderStyle {
    AttachedEnd,
    FreeEnd,
}

impl TagLeaderStyle {
    fn to_u8(self) -> u8 {
        match self {
            Self::AttachedEnd => 0,
            Self::FreeEnd => 1,
        }
    }

    fn from_u8(v: u8) -> Result<Self, WriteError> {
        match v {
            0 => Ok(Self::AttachedEnd),
            1 => Ok(Self::FreeEnd),
            other => Err(WriteError::InvalidField("phase9", format!("invalid TagLeaderStyle tag {other}"))),
        }
    }
}

/// Returns `true` if `tag_category` is a valid Revit tag category for `host_category`.
pub fn tag_category_compatible_with_host(tag_category: CategoryId, host_category: CategoryId) -> bool {
    match tag_category {
        CategoryId::WallTag => host_category == CategoryId::Wall,
        CategoryId::DoorTag => host_category == CategoryId::Door,
        CategoryId::WindowTag => host_category == CategoryId::Window,
        CategoryId::RoomTag => host_category == CategoryId::Room,
        CategoryId::FurnitureTag => matches!(host_category, CategoryId::Furniture | CategoryId::Casework),
        CategoryId::DuctTag => matches!(host_category, CategoryId::Duct | CategoryId::DuctFitting | CategoryId::AirTerminal),
        CategoryId::PipeTag => matches!(host_category, CategoryId::Pipe | CategoryId::PipeFitting | CategoryId::PlumbingFixture),
        CategoryId::GenericModelTag => true, // Multi-category / generic tag allowed on any placed host element.
        _ => false,
    }
}

/// Revit view-specific annotation tag attached to a host BIM element (`OST_*Tags`).
#[derive(Debug, Clone, PartialEq)]
pub struct AnnotationTagSpec {
    pub id: u32,
    pub view_id: u32,
    pub host_element_id: u32,
    pub tag_category: CategoryId,
    pub head_position_m: [f64; 3],
    pub orientation: TagOrientation,
    pub has_leader: bool,
    pub leader_style: TagLeaderStyle,
    pub leader_elbow_m: Option<[f64; 3]>,
    pub leader_end_m: Option<[f64; 3]>,
    pub label_text: String,
    pub partition_id: Option<u32>,
}

impl AnnotationTagSpec {
    pub fn validate(&self) -> Result<(), WriteError> {
        check_id(self.id, "tag.id")?;
        check_id(self.view_id, "tag.view_id")?;
        check_id(self.host_element_id, "tag.host_element_id")?;
        check_partition(self.partition_id, "tag.partition_id")?;
        if !matches!(
            self.tag_category,
            CategoryId::WallTag
                | CategoryId::DoorTag
                | CategoryId::WindowTag
                | CategoryId::RoomTag
                | CategoryId::FurnitureTag
                | CategoryId::DuctTag
                | CategoryId::PipeTag
                | CategoryId::GenericModelTag
        ) {
            return Err(WriteError::InvalidField(
                "tag.tag_category",
                format!("category {:?} is not an annotation tag category", self.tag_category),
            ));
        }
        check_point_m(self.head_position_m, "tag.head_position_m")?;
        check_text(&self.label_text, "tag.label_text", false, MAX_LABEL_CHARS)?;
        if !self.has_leader {
            if self.leader_elbow_m.is_some() || self.leader_end_m.is_some() {
                return Err(WriteError::InvalidField(
                    "tag.leader",
                    "leader_elbow_m and leader_end_m must be None when has_leader is false".into(),
                ));
            }
        } else {
            if let Some(elbow) = self.leader_elbow_m {
                check_point_m(elbow, "tag.leader_elbow_m")?;
            }
            if let Some(end) = self.leader_end_m {
                check_point_m(end, "tag.leader_end_m")?;
            }
            if self.leader_style == TagLeaderStyle::FreeEnd && self.leader_end_m.is_none() {
                return Err(WriteError::InvalidField("tag.leader_end_m", "FreeEnd leader requires leader_end_m coordinates".into()));
            }
        }
        Ok(())
    }

    /// Compute a tight bounding box (in feet) enclosing the tag head and optional leader points.
    pub(crate) fn bounds_ft(&self) -> Result<FeetBox, WriteError> {
        let pad = 0.05; // 50mm nominal tag symbol half-extent
        let mut min = [self.head_position_m[0] - pad, self.head_position_m[1] - pad, self.head_position_m[2] - pad];
        let mut max = [self.head_position_m[0] + pad, self.head_position_m[1] + pad, self.head_position_m[2] + pad];
        for pt in [self.leader_elbow_m, self.leader_end_m].into_iter().flatten() {
            for k in 0..3 {
                min[k] = min[k].min(pt[k] - pad);
                max[k] = max[k].max(pt[k] + pad);
            }
        }
        FeetBox::from_meters(min, max)
    }
}

// ---------------------------------------------------------------------------
// 3. Dimensions (`OST_Dimensions`)
// ---------------------------------------------------------------------------

/// Revit dimension annotation type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DimensionKind {
    Aligned,
    Linear,
    Angular,
    Radial,
    Diameter,
    ArcLength,
    SpotElevation,
}

impl DimensionKind {
    fn to_u8(self) -> u8 {
        match self {
            Self::Aligned => 0,
            Self::Linear => 1,
            Self::Angular => 2,
            Self::Radial => 3,
            Self::Diameter => 4,
            Self::ArcLength => 5,
            Self::SpotElevation => 6,
        }
    }

    fn from_u8(v: u8) -> Result<Self, WriteError> {
        match v {
            0 => Ok(Self::Aligned),
            1 => Ok(Self::Linear),
            2 => Ok(Self::Angular),
            3 => Ok(Self::Radial),
            4 => Ok(Self::Diameter),
            5 => Ok(Self::ArcLength),
            6 => Ok(Self::SpotElevation),
            other => Err(WriteError::InvalidField("phase9", format!("invalid DimensionKind tag {other}"))),
        }
    }

    /// Whether this dimension kind requires `>= 2` witness references (`N - 1` segments).
    pub const fn is_multi_ref(self) -> bool {
        matches!(self, Self::Aligned | Self::Linear | Self::Angular | Self::ArcLength)
    }
}

/// One witness-line reference point on a Revit dimension.
#[derive(Debug, Clone, PartialEq)]
pub struct DimensionReferenceSpec {
    pub element_id: u32,
    pub point_m: [f64; 3],
}

impl DimensionReferenceSpec {
    pub fn validate(&self) -> Result<(), WriteError> {
        check_id(self.element_id, "dimension.reference.element_id")?;
        check_point_m(self.point_m, "dimension.reference.point_m")
    }
}

/// Per-segment formatting and constraint metadata on a Revit dimension.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DimensionSegmentSpec {
    pub value_override: Option<String>,
    pub prefix: String,
    pub suffix: String,
    pub above: String,
    pub below: String,
    pub equality_display: bool,
}

impl DimensionSegmentSpec {
    pub fn validate(&self) -> Result<(), WriteError> {
        if let Some(ref ov) = self.value_override {
            check_text(ov, "dimension.segment.value_override", false, MAX_OVERRIDE_CHARS)?;
        }
        check_text(&self.prefix, "dimension.segment.prefix", true, MAX_OVERRIDE_CHARS)?;
        check_text(&self.suffix, "dimension.segment.suffix", true, MAX_OVERRIDE_CHARS)?;
        check_text(&self.above, "dimension.segment.above", true, MAX_OVERRIDE_CHARS)?;
        check_text(&self.below, "dimension.segment.below", true, MAX_OVERRIDE_CHARS)?;
        Ok(())
    }
}

/// Revit view-specific dimension annotation (`OST_Dimensions`, `-2_000_260`).
#[derive(Debug, Clone, PartialEq)]
pub struct DimensionSpec {
    pub id: u32,
    pub view_id: u32,
    pub kind: DimensionKind,
    pub dimension_line_origin_m: [f64; 3],
    /// Unit direction vector of the dimension line (or measurement axis/normal for radial/spot).
    pub dimension_line_dir: [f64; 3],
    pub references: Vec<DimensionReferenceSpec>,
    pub segments: Vec<DimensionSegmentSpec>,
    /// Measured values per segment (meters for linear/aligned/radial/diameter/arc/spot; degrees in `(0, 360)` for angular).
    pub measured_values: Vec<f64>,
    pub locked: bool,
    pub partition_id: Option<u32>,
}

impl DimensionSpec {
    /// Helper: compute exact projected chain distances (in meters) between consecutive
    /// `references` along `dimension_line_dir`.
    pub fn compute_chain_distances_m(references: &[DimensionReferenceSpec], dir: [f64; 3]) -> Result<Vec<f64>, WriteError> {
        check_unit_vec(dir, "dimension.dimension_line_dir")?;
        if references.len() < 2 {
            return Err(WriteError::InvalidField("dimension.references", "chain dimension requires at least 2 references".into()));
        }
        let mut out = Vec::with_capacity(references.len() - 1);
        for pair in references.windows(2) {
            let a = pair[0].point_m;
            let b = pair[1].point_m;
            let dx = b[0] - a[0];
            let dy = b[1] - a[1];
            let dz = b[2] - a[2];
            let proj = (dx * dir[0] + dy * dir[1] + dz * dir[2]).abs();
            if !proj.is_finite() || proj < 1e-6 {
                return Err(WriteError::InvalidField(
                    "dimension.references",
                    "consecutive chain dimension references must have non-zero projected distance".into(),
                ));
            }
            out.push(proj);
        }
        Ok(out)
    }

    pub fn validate(&self) -> Result<(), WriteError> {
        check_id(self.id, "dimension.id")?;
        check_id(self.view_id, "dimension.view_id")?;
        check_partition(self.partition_id, "dimension.partition_id")?;
        check_point_m(self.dimension_line_origin_m, "dimension.dimension_line_origin_m")?;
        check_unit_vec(self.dimension_line_dir, "dimension.dimension_line_dir")?;

        let min_refs = if self.kind.is_multi_ref() { 2 } else { 1 };
        if self.references.len() < min_refs || self.references.len() > MAX_DIMENSION_REFS {
            return Err(WriteError::InvalidField(
                "dimension.references",
                format!("dimension {} reference count {} must be in {min_refs}..={MAX_DIMENSION_REFS}", self.id, self.references.len()),
            ));
        }
        for r in &self.references {
            r.validate()?;
        }

        let expected_segs = if self.kind.is_multi_ref() { self.references.len() - 1 } else { 1 };
        if self.segments.len() != expected_segs {
            return Err(WriteError::InvalidField(
                "dimension.segments",
                format!("dimension {} requires {expected_segs} segments, got {}", self.id, self.segments.len()),
            ));
        }
        if self.measured_values.len() != expected_segs {
            return Err(WriteError::InvalidField(
                "dimension.measured_values",
                format!("dimension {} requires {expected_segs} measured values, got {}", self.id, self.measured_values.len()),
            ));
        }
        for seg in &self.segments {
            seg.validate()?;
        }
        for &val in &self.measured_values {
            if !val.is_finite() {
                return Err(WriteError::InvalidField("dimension.measured_values", "measured value must be finite".into()));
            }
            match self.kind {
                DimensionKind::SpotElevation => {
                    if (val / METERS_PER_FOOT).abs() > MAX_REVIT_FEET {
                        return Err(WriteError::InvalidField("dimension.measured_values", "spot elevation exceeds Revit bounds".into()));
                    }
                }
                DimensionKind::Angular => {
                    if val <= 0.0 || val >= 360.0 {
                        return Err(WriteError::InvalidField(
                            "dimension.measured_values",
                            format!("angular dimension value {val} deg must be in (0, 360)"),
                        ));
                    }
                }
                _ => {
                    if val <= 0.0 || (val / METERS_PER_FOOT) > MAX_REVIT_FEET {
                        return Err(WriteError::InvalidField(
                            "dimension.measured_values",
                            format!("dimension measured value {val}m must be positive and within Revit bounds"),
                        ));
                    }
                }
            }
        }
        Ok(())
    }

    /// Compute a tight bounding box (in feet) enclosing the dimension line origin and all witness reference points.
    pub(crate) fn bounds_ft(&self) -> Result<FeetBox, WriteError> {
        let pad = 0.05;
        let mut min = [self.dimension_line_origin_m[0] - pad, self.dimension_line_origin_m[1] - pad, self.dimension_line_origin_m[2] - pad];
        let mut max = [self.dimension_line_origin_m[0] + pad, self.dimension_line_origin_m[1] + pad, self.dimension_line_origin_m[2] + pad];
        for r in &self.references {
            for k in 0..3 {
                min[k] = min[k].min(r.point_m[k] - pad);
                max[k] = max[k].max(r.point_m[k] + pad);
            }
        }
        FeetBox::from_meters(min, max)
    }
}

/// Lossless catalog stored in `/Global/AnnotationScheduleCatalog` (`RCAS` v1).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AnnotationScheduleCatalog {
    pub schedules: Vec<ScheduleSpec>,
    pub tags: Vec<AnnotationTagSpec>,
    pub dimensions: Vec<DimensionSpec>,
}

/// Validate standalone semantic invariants of an [`AnnotationScheduleCatalog`] (used by both encoder and decoder).
pub fn validate_annotation_schedule_catalog(catalog: &AnnotationScheduleCatalog) -> Result<(), WriteError> {
    if catalog.schedules.len() > MAX_CATALOG_ENTRIES
        || catalog.tags.len() > MAX_CATALOG_ENTRIES
        || catalog.dimensions.len() > MAX_CATALOG_ENTRIES
    {
        return Err(WriteError::InvalidField("phase9", format!("RCAS entry count exceeds {MAX_CATALOG_ENTRIES}")));
    }
    let mut seen_ids = BTreeSet::new();
    let mut sched_names = BTreeSet::new();
    for s in &catalog.schedules {
        s.validate()?;
        if !seen_ids.insert(s.id) {
            return Err(WriteError::DuplicateElementId(s.id));
        }
        if !sched_names.insert(s.name.as_str()) {
            return Err(WriteError::InvalidField("schedule.name", format!("duplicate schedule name '{}'", s.name)));
        }
    }
    for t in &catalog.tags {
        t.validate()?;
        if !seen_ids.insert(t.id) {
            return Err(WriteError::DuplicateElementId(t.id));
        }
    }
    for d in &catalog.dimensions {
        d.validate()?;
        if !seen_ids.insert(d.id) {
            return Err(WriteError::DuplicateElementId(d.id));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Writer-Level Cross-Validation & Live Schedule Evaluation
// ---------------------------------------------------------------------------

impl RvtWriter {
    /// Register a Revit Schedule (`OST_Schedules`).
    pub fn add_schedule(&mut self, spec: ScheduleSpec) -> Result<&mut Self, WriteError> {
        spec.validate()?;
        self.schedules.push(spec);
        Ok(self)
    }

    /// Register a Revit view-specific Annotation Tag (`OST_*Tags`).
    pub fn add_annotation_tag(&mut self, spec: AnnotationTagSpec) -> Result<&mut Self, WriteError> {
        spec.validate()?;
        self.annotation_tags.push(spec);
        Ok(self)
    }

    /// Register a Revit view-specific Dimension (`OST_Dimensions`).
    pub fn add_dimension(&mut self, spec: DimensionSpec) -> Result<&mut Self, WriteError> {
        spec.validate()?;
        self.dimensions.push(spec);
        Ok(self)
    }

    /// Snapshot all Phase 9 schedules, tags, and dimensions into an [`AnnotationScheduleCatalog`]
    /// if any are registered.
    pub fn annotation_schedule_catalog(&self) -> Option<AnnotationScheduleCatalog> {
        if self.schedules.is_empty() && self.annotation_tags.is_empty() && self.dimensions.is_empty() {
            return None;
        }
        Some(AnnotationScheduleCatalog {
            schedules: self.schedules.clone(),
            tags: self.annotation_tags.clone(),
            dimensions: self.dimensions.clone(),
        })
    }

    /// Cross-validate all Phase 9 schedules, tags, and dimensions against registered views,
    /// phases, and BIM elements.
    pub(crate) fn validate_phase9(&self, seen_ids: &mut BTreeSet<u32>) -> Result<(), WriteError> {
        let phase_ids: BTreeSet<u32> = self.phases.iter().map(|p| p.id).collect();
        let view_ids: BTreeSet<u32> = self.views.iter().map(|v| v.id).collect();

        // Build map of all placed hostable BIM elements -> CategoryId.
        let symbol_cats: BTreeMap<u32, CategoryId> = self.family_geometry_symbols.iter().map(|s| (s.symbol_id, s.category)).collect();
        let mut host_cats: BTreeMap<u32, CategoryId> = BTreeMap::new();
        for e in &self.elements {
            if e.placed {
                host_cats.insert(e.id, e.category);
            }
        }
        for p in &self.placed_family_geometries {
            if let Some(&cat) = symbol_cats.get(&p.symbol_id) {
                host_cats.insert(p.id, cat);
            }
        }
        for d in &self.direct_geometry_elements {
            host_cats.insert(d.id, d.category);
        }

        // Valid dimension witness targets include placed elements, grids, and levels.
        let mut dim_target_ids: BTreeSet<u32> = host_cats.keys().copied().collect();
        dim_target_ids.extend(self.grids.iter().map(|g| g.id));
        dim_target_ids.extend(self.levels.iter().map(|l| l.id));

        // 1. Schedules
        let mut sched_names = BTreeSet::new();
        for s in &self.schedules {
            s.validate()?;
            if !seen_ids.insert(s.id) {
                return Err(WriteError::DuplicateElementId(s.id));
            }
            if !sched_names.insert(s.name.as_str()) {
                return Err(WriteError::InvalidField("schedule.name", format!("duplicate schedule name '{}'", s.name)));
            }
            if let Some(pid) = s.phase_id
                && !phase_ids.contains(&pid)
            {
                return Err(WriteError::InvalidField("schedule.phase_id", format!("schedule {} references unknown phase_id {pid}", s.id)));
            }
        }

        // 2. Annotation Tags
        for t in &self.annotation_tags {
            t.validate()?;
            if !seen_ids.insert(t.id) {
                return Err(WriteError::DuplicateElementId(t.id));
            }
            if !view_ids.contains(&t.view_id) {
                return Err(WriteError::InvalidField("tag.view_id", format!("tag {} references unknown view_id {}", t.id, t.view_id)));
            }
            let Some(&host_cat) = host_cats.get(&t.host_element_id) else {
                return Err(WriteError::InvalidField(
                    "tag.host_element_id",
                    format!("tag {} references unknown or unplaced host_element_id {}", t.id, t.host_element_id),
                ));
            };
            if !tag_category_compatible_with_host(t.tag_category, host_cat) {
                return Err(WriteError::InvalidField(
                    "tag.tag_category",
                    format!(
                        "tag {} category {:?} is incompatible with host {} category {:?}",
                        t.id, t.tag_category, t.host_element_id, host_cat
                    ),
                ));
            }
        }

        // 3. Dimensions
        for d in &self.dimensions {
            d.validate()?;
            if !seen_ids.insert(d.id) {
                return Err(WriteError::DuplicateElementId(d.id));
            }
            if !view_ids.contains(&d.view_id) {
                return Err(WriteError::InvalidField(
                    "dimension.view_id",
                    format!("dimension {} references unknown view_id {}", d.id, d.view_id),
                ));
            }
            for r in &d.references {
                if !dim_target_ids.contains(&r.element_id) {
                    return Err(WriteError::InvalidField(
                        "dimension.reference.element_id",
                        format!("dimension {} references unknown target element_id {}", d.id, r.element_id),
                    ));
                }
            }
        }
        Ok(())
    }

    /// Evaluate a registered [`ScheduleSpec`] against the writer's live BIM model, applying
    /// phase filters, field predicates, sorting, grouping (`itemize_every_instance = false`),
    /// and grand totals.
    pub fn evaluate_schedule(&self, schedule_id: u32) -> Result<EvaluatedSchedule, WriteError> {
        let sched = self
            .schedules
            .iter()
            .find(|s| s.id == schedule_id)
            .ok_or_else(|| WriteError::InvalidField("schedule.id", format!("unknown schedule_id {schedule_id}")))?;
        sched.validate()?;

        let level_names: BTreeMap<u32, &str> = self.levels.iter().map(|l| (l.id, l.name.as_str())).collect();
        let phase_names: BTreeMap<u32, &str> = self.phases.iter().map(|p| (p.id, p.name.as_str())).collect();
        let phase_index: BTreeMap<u32, usize> = self.phases.iter().enumerate().map(|(i, p)| (p.id, i)).collect();
        let elem_phases: BTreeMap<u32, (u32, Option<u32>)> =
            self.element_phases.iter().map(|ep| (ep.element_id, (ep.created_phase_id, ep.demolished_phase_id))).collect();
        let room_ids: BTreeMap<u32, (&str, &str)> =
            self.room_identities.iter().map(|r| (r.element_id, (r.number.as_str(), r.name.as_str()))).collect();
        let sym_names: BTreeMap<u32, String> = self
            .symbol_names
            .iter()
            .map(|sn| (sn.symbol_id, sn.name.clone()))
            .chain(self.family_geometry_symbols.iter().map(|s| (s.symbol_id, format!("{}: {}", s.family_name, s.type_name))))
            .collect();
        let symbol_cats: BTreeMap<u32, CategoryId> = self.family_geometry_symbols.iter().map(|s| (s.symbol_id, s.category)).collect();

        let mut param_map: BTreeMap<(u32, &str), String> = BTreeMap::new();
        for p in &self.parameters {
            param_map.insert((p.element_id, p.name.as_str()), format_param_value(&p.value));
        }

        // Collect all candidate placed elements matching `target_category`.
        struct Candidate {
            id: u32,
            category: CategoryId,
            level_id: Option<u32>,
            symbol_id: Option<u32>,
            dims_m: [f64; 3],
        }
        let mut candidates: Vec<Candidate> = Vec::new();
        for e in &self.elements {
            if e.placed && e.category == sched.target_category {
                let lid = e.refs.iter().find_map(|&r| u32::try_from(r).ok().filter(|id| level_names.contains_key(id)));
                let sid = e.refs.iter().find_map(|&r| u32::try_from(r).ok().filter(|id| sym_names.contains_key(id)));
                let b = e.bbox.to_array();
                candidates.push(Candidate {
                    id: e.id,
                    category: e.category,
                    level_id: lid,
                    symbol_id: sid,
                    dims_m: [(b[3] - b[0]) * METERS_PER_FOOT, (b[4] - b[1]) * METERS_PER_FOOT, (b[5] - b[2]) * METERS_PER_FOOT],
                });
            }
        }
        let mat_ids: BTreeSet<u32> = self.materials.iter().map(|m| m.id).collect();
        let symbol_boxes = if self.placed_family_geometries.is_empty() {
            BTreeMap::new()
        } else {
            crate::phase8::validate_and_resolve_symbol_boxes(&self.family_geometry_symbols, &mat_ids)?
        };
        for p in &self.placed_family_geometries {
            if symbol_cats.get(&p.symbol_id) == Some(&sched.target_category) {
                let local_box = symbol_boxes.get(&p.symbol_id).copied().ok_or_else(|| {
                    WriteError::InvalidField(
                        "placed_family_geometry.symbol_id",
                        format!("placed family geometry {} references unknown symbol_id {}", p.id, p.symbol_id),
                    )
                })?;
                let b = p.transform.transform_box_ft(local_box);
                candidates.push(Candidate {
                    id: p.id,
                    category: sched.target_category,
                    level_id: Some(p.level_id),
                    symbol_id: Some(p.symbol_id),
                    dims_m: [(b[3] - b[0]) * METERS_PER_FOOT, (b[4] - b[1]) * METERS_PER_FOOT, (b[5] - b[2]) * METERS_PER_FOOT],
                });
            }
        }
        for d in &self.direct_geometry_elements {
            if d.category == sched.target_category {
                let b = crate::phase8::direct_element_bounds(d)?.to_array();
                candidates.push(Candidate {
                    id: d.id,
                    category: d.category,
                    level_id: Some(d.level_id),
                    symbol_id: None,
                    dims_m: [(b[3] - b[0]) * METERS_PER_FOOT, (b[4] - b[1]) * METERS_PER_FOOT, (b[5] - b[2]) * METERS_PER_FOOT],
                });
            }
        }

        // Phase filter: keep elements created on or before schedule phase and not demolished on or before it.
        if let Some(target_pid) = sched.phase_id
            && let Some(&target_idx) = phase_index.get(&target_pid)
        {
            let mut phase_filtered = Vec::with_capacity(candidates.len());
            for c in candidates {
                match elem_phases.get(&c.id) {
                    None => phase_filtered.push(c),
                    Some(&(created, demolished)) => {
                        let c_idx = *phase_index.get(&created).ok_or_else(|| {
                            WriteError::InvalidField(
                                "element_phase.created_phase_id",
                                format!("element {} references unknown created_phase_id {created}", c.id),
                            )
                        })?;
                        let d_ok = match demolished {
                            None => true,
                            Some(d) => {
                                let d_idx = *phase_index.get(&d).ok_or_else(|| {
                                    WriteError::InvalidField(
                                        "element_phase.demolished_phase_id",
                                        format!("element {} references unknown demolished_phase_id {d}", c.id),
                                    )
                                })?;
                                d_idx > target_idx
                            }
                        };
                        if c_idx <= target_idx && d_ok {
                            phase_filtered.push(c);
                        }
                    }
                }
            }
            candidates = phase_filtered;
        }

        // Extract raw field values per candidate.
        let mut raw_rows: Vec<Vec<String>> = Vec::with_capacity(candidates.len());
        for c in &candidates {
            let mut row = Vec::with_capacity(sched.fields.len());
            for f in &sched.fields {
                let val = match f.key.as_str() {
                    "ElementId" => c.id.to_string(),
                    "Category" => format!("{:?}", c.category),
                    "Level" => c.level_id.and_then(|id| level_names.get(&id).copied()).unwrap_or("").to_string(),
                    "FamilyAndType" => c.symbol_id.and_then(|id| sym_names.get(&id).cloned()).unwrap_or_default(),
                    "PhaseCreated" => elem_phases.get(&c.id).and_then(|(cid, _)| phase_names.get(cid).copied()).unwrap_or("").to_string(),
                    "PhaseDemolished" => elem_phases
                        .get(&c.id)
                        .and_then(|(_, did)| did.and_then(|id| phase_names.get(&id).copied()))
                        .unwrap_or("")
                        .to_string(),
                    "RoomNumber" => room_ids.get(&c.id).map(|(n, _)| (*n).to_string()).unwrap_or_default(),
                    "RoomName" => room_ids.get(&c.id).map(|(_, n)| (*n).to_string()).unwrap_or_default(),
                    "Length_m" => format!("{:.3}", c.dims_m[0].max(c.dims_m[1])),
                    "Width_m" => format!("{:.3}", c.dims_m[0].min(c.dims_m[1])),
                    "Height_m" => format!("{:.3}", c.dims_m[2]),
                    "Area_m2" => format!("{:.3}", c.dims_m[0] * c.dims_m[1]),
                    "Volume_m3" => format!("{:.3}", c.dims_m[0] * c.dims_m[1] * c.dims_m[2]),
                    "Count" => "1".to_string(),
                    custom => param_map.get(&(c.id, custom)).cloned().unwrap_or_default(),
                };
                row.push(val);
            }
            raw_rows.push(row);
        }

        // Field key -> column index map.
        let key_idx: BTreeMap<&str, usize> = sched.fields.iter().enumerate().map(|(i, f)| (f.key.as_str(), i)).collect();

        // Pre-resolve filter & sort column indices without panicking.
        let resolved_filters: Vec<(usize, ScheduleFilterOp, &str)> = sched
            .filters
            .iter()
            .map(|flt| {
                let idx = *key_idx.get(flt.field_key.as_str()).ok_or_else(|| {
                    WriteError::InvalidField("schedule.filters", format!("filter references unknown field '{}'", flt.field_key))
                })?;
                Ok((idx, flt.op, flt.value.as_str()))
            })
            .collect::<Result<_, WriteError>>()?;

        let resolved_sorts: Vec<(usize, bool)> = sched
            .sort_by
            .iter()
            .map(|srt| {
                let idx = *key_idx.get(srt.field_key.as_str()).ok_or_else(|| {
                    WriteError::InvalidField("schedule.sort_by", format!("sort references unknown field '{}'", srt.field_key))
                })?;
                Ok((idx, srt.ascending))
            })
            .collect::<Result<_, WriteError>>()?;

        // Apply filters.
        raw_rows.retain(|row| {
            resolved_filters.iter().all(|&(idx, op, target)| {
                let cell = row.get(idx).map(String::as_str).unwrap_or("");
                matches_filter(cell, op, target)
            })
        });

        let matched_element_count = raw_rows.len();

        // Apply sorting (stable, numeric-aware).
        if !resolved_sorts.is_empty() {
            raw_rows.sort_by(|a, b| {
                for &(idx, ascending) in &resolved_sorts {
                    let ca = a.get(idx).map(String::as_str).unwrap_or("");
                    let cb = b.get(idx).map(String::as_str).unwrap_or("");
                    let ord = compare_cells(ca, cb);
                    let ord = if ascending { ord } else { ord.reverse() };
                    if ord != Ordering::Equal {
                        return ord;
                    }
                }
                Ordering::Equal
            });
        }

        // Optional grouping when `itemize_every_instance == false` (exclude hidden fields from group key).
        let final_all_rows: Vec<Vec<String>> = if sched.itemize_every_instance {
            raw_rows.clone()
        } else {
            let mut groups: BTreeMap<Vec<String>, Vec<Vec<String>>> = BTreeMap::new();
            for row in &raw_rows {
                let group_key: Vec<String> = sched
                    .fields
                    .iter()
                    .enumerate()
                    .filter(|(_, f)| !f.hidden && f.aggregate == ScheduleAggregate::None && f.key != "Count")
                    .map(|(i, _)| row[i].clone())
                    .collect();
                groups.entry(group_key).or_default().push(row.clone());
            }
            let mut collapsed = Vec::with_capacity(groups.len());
            for (_, grp) in groups {
                let mut agg_row = Vec::with_capacity(sched.fields.len());
                for (i, f) in sched.fields.iter().enumerate() {
                    agg_row.push(aggregate_column(&grp, i, f));
                }
                collapsed.push(agg_row);
            }
            collapsed
        };

        // Visible column indices.
        let vis_indices: Vec<usize> = sched.fields.iter().enumerate().filter(|(_, f)| !f.hidden).map(|(i, _)| i).collect();
        let headers: Vec<String> = vis_indices.iter().map(|&i| sched.fields[i].heading.clone()).collect();
        let rows: Vec<Vec<String>> = final_all_rows.iter().map(|r| vis_indices.iter().map(|&i| r[i].clone()).collect()).collect();

        let grand_totals = if sched.show_grand_totals {
            let mut totals = Vec::with_capacity(vis_indices.len());
            let mut label_placed = false;
            for &col_i in &vis_indices {
                let f = &sched.fields[col_i];
                if f.aggregate != ScheduleAggregate::None || f.key == "Count" {
                    totals.push(aggregate_column(&raw_rows, col_i, f));
                } else if !label_placed {
                    totals.push(format!("Grand Total ({matched_element_count})"));
                    label_placed = true;
                } else {
                    totals.push(String::new());
                }
            }
            Some(totals)
        } else {
            None
        };

        Ok(EvaluatedSchedule { schedule_id: sched.id, name: sched.name.clone(), headers, rows, grand_totals, matched_element_count })
    }
}

fn format_param_value(v: &ParameterValue) -> String {
    match v {
        ParameterValue::Text(s) => s.clone(),
        ParameterValue::Integer(i) => i.to_string(),
        ParameterValue::Number(d) => format!("{d:.3}"),
        ParameterValue::LengthMeters(m) => format!("{m:.3}"),
        ParameterValue::AreaSqMeters(a) => format!("{a:.3}"),
        ParameterValue::VolumeCuMeters(vol) => format!("{vol:.3}"),
        ParameterValue::YesNo(b) => if *b { "Yes" } else { "No" }.to_string(),
        ParameterValue::ElementRef(id) => id.to_string(),
    }
}

fn compare_cells(a: &str, b: &str) -> Ordering {
    if let (Ok(fa), Ok(fb)) = (a.parse::<f64>(), b.parse::<f64>())
        && fa.is_finite()
        && fb.is_finite()
    {
        return fa.total_cmp(&fb);
    }
    a.cmp(b)
}

fn cells_equal(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    if let (Ok(fa), Ok(fb)) = (a.parse::<f64>(), b.parse::<f64>())
        && fa.is_finite()
        && fb.is_finite()
    {
        return (fa - fb).abs() <= 1e-9;
    }
    false
}

fn matches_filter(cell: &str, op: ScheduleFilterOp, target: &str) -> bool {
    match op {
        ScheduleFilterOp::Equals => cells_equal(cell, target),
        ScheduleFilterOp::NotEquals => !cells_equal(cell, target),
        ScheduleFilterOp::Contains => cell.to_ascii_lowercase().contains(&target.to_ascii_lowercase()),
        ScheduleFilterOp::GreaterThan => {
            !cell.trim().is_empty() && !target.trim().is_empty() && compare_cells(cell, target) == Ordering::Greater
        }
        ScheduleFilterOp::LessThan => !cell.trim().is_empty() && !target.trim().is_empty() && compare_cells(cell, target) == Ordering::Less,
        ScheduleFilterOp::GreaterOrEqual => {
            !cell.trim().is_empty()
                && !target.trim().is_empty()
                && matches!(compare_cells(cell, target), Ordering::Greater | Ordering::Equal)
        }
        ScheduleFilterOp::LessOrEqual => {
            !cell.trim().is_empty() && !target.trim().is_empty() && matches!(compare_cells(cell, target), Ordering::Less | Ordering::Equal)
        }
    }
}

fn aggregate_column(rows: &[Vec<String>], col_idx: usize, field: &ScheduleFieldSpec) -> String {
    let agg = if field.key == "Count" && field.aggregate == ScheduleAggregate::None { ScheduleAggregate::Sum } else { field.aggregate };
    match agg {
        ScheduleAggregate::None => rows.first().and_then(|r| r.get(col_idx)).cloned().unwrap_or_default(),
        ScheduleAggregate::Count => rows.len().to_string(),
        ScheduleAggregate::Sum => {
            let mut sum = 0.0;
            let mut all_int = true;
            let mut seen_numeric = false;
            for r in rows {
                let cell = r.get(col_idx).map(String::as_str).unwrap_or("");
                if let Ok(iv) = cell.parse::<i64>() {
                    seen_numeric = true;
                    sum += iv as f64;
                } else if let Ok(fv) = cell.parse::<f64>()
                    && fv.is_finite()
                {
                    seen_numeric = true;
                    all_int = false;
                    sum += fv;
                }
            }
            if !seen_numeric {
                return if field.key == "Count" { "0".to_string() } else { String::new() };
            }
            if !sum.is_finite() {
                return String::new();
            }
            if all_int && sum.abs() <= 9_007_199_254_740_991.0 { format!("{}", sum.round() as i64) } else { format!("{sum:.3}") }
        }
        ScheduleAggregate::Min => rows
            .iter()
            .filter_map(|r| r[col_idx].parse::<f64>().ok().filter(|v| v.is_finite()))
            .reduce(f64::min)
            .map(|v| format!("{v:.3}"))
            .unwrap_or_default(),
        ScheduleAggregate::Max => rows
            .iter()
            .filter_map(|r| r[col_idx].parse::<f64>().ok().filter(|v| v.is_finite()))
            .reduce(f64::max)
            .map(|v| format!("{v:.3}"))
            .unwrap_or_default(),
    }
}

// ---------------------------------------------------------------------------
// 4. Lossless `/Global/AnnotationScheduleCatalog` (`RCAS` v1) Codec
// ---------------------------------------------------------------------------

fn write_len_u32(out: &mut Vec<u8>, len: usize) -> Result<(), WriteError> {
    let n = u32::try_from(len).map_err(|_| WriteError::InvalidField("phase9", format!("RCAS length {len} exceeds u32::MAX")))?;
    out.extend_from_slice(&n.to_le_bytes());
    Ok(())
}

fn write_str(out: &mut Vec<u8>, s: &str) -> Result<(), WriteError> {
    write_len_u32(out, s.len())?;
    out.extend_from_slice(s.as_bytes());
    Ok(())
}

fn write_opt_str(out: &mut Vec<u8>, s: Option<&str>) -> Result<(), WriteError> {
    match s {
        None => out.push(0),
        Some(v) => {
            out.push(1);
            write_str(out, v)?;
        }
    }
    Ok(())
}

fn write_opt_u32(out: &mut Vec<u8>, v: Option<u32>) {
    match v {
        None => out.push(0),
        Some(x) => {
            out.push(1);
            out.extend_from_slice(&x.to_le_bytes());
        }
    }
}

fn write_opt_f64(out: &mut Vec<u8>, v: Option<f64>) {
    match v {
        None => out.push(0),
        Some(x) => {
            out.push(1);
            out.extend_from_slice(&x.to_le_bytes());
        }
    }
}

fn write_pt3(out: &mut Vec<u8>, p: [f64; 3]) {
    for c in p {
        out.extend_from_slice(&c.to_le_bytes());
    }
}

fn write_opt_pt3(out: &mut Vec<u8>, p: Option<[f64; 3]>) {
    match p {
        None => out.push(0),
        Some(v) => {
            out.push(1);
            write_pt3(out, v);
        }
    }
}

/// Encode [`AnnotationScheduleCatalog`] into a gzip-compressed `RCAS` v1 payload for `/Global/AnnotationScheduleCatalog`.
pub fn encode_annotation_schedule_catalog(catalog: &AnnotationScheduleCatalog) -> Result<Vec<u8>, WriteError> {
    validate_annotation_schedule_catalog(catalog)?;
    let mut raw = Vec::with_capacity(512);
    raw.extend_from_slice(RCAS_MAGIC);
    raw.extend_from_slice(&RCAS_VERSION.to_le_bytes());

    // Schedules
    write_len_u32(&mut raw, catalog.schedules.len())?;
    for s in &catalog.schedules {
        raw.extend_from_slice(&s.id.to_le_bytes());
        write_str(&mut raw, &s.name)?;
        raw.extend_from_slice(&s.target_category.as_i64().to_le_bytes());
        write_len_u32(&mut raw, s.fields.len())?;
        for f in &s.fields {
            write_str(&mut raw, &f.key)?;
            write_str(&mut raw, &f.heading)?;
            raw.push(f.aggregate.to_u8());
            raw.push(u8::from(f.hidden));
            write_opt_f64(&mut raw, f.column_width_mm);
        }
        write_len_u32(&mut raw, s.filters.len())?;
        for flt in &s.filters {
            write_str(&mut raw, &flt.field_key)?;
            raw.push(flt.op.to_u8());
            write_str(&mut raw, &flt.value)?;
        }
        write_len_u32(&mut raw, s.sort_by.len())?;
        for srt in &s.sort_by {
            write_str(&mut raw, &srt.field_key)?;
            raw.push(u8::from(srt.ascending));
            raw.push(u8::from(srt.show_header));
            raw.push(u8::from(srt.show_footer));
            raw.push(u8::from(srt.blank_line));
        }
        raw.push(u8::from(s.itemize_every_instance));
        raw.push(u8::from(s.show_grand_totals));
        write_opt_u32(&mut raw, s.phase_id);
        write_opt_u32(&mut raw, s.partition_id);
    }

    // Annotation tags
    write_len_u32(&mut raw, catalog.tags.len())?;
    for t in &catalog.tags {
        raw.extend_from_slice(&t.id.to_le_bytes());
        raw.extend_from_slice(&t.view_id.to_le_bytes());
        raw.extend_from_slice(&t.host_element_id.to_le_bytes());
        raw.extend_from_slice(&t.tag_category.as_i64().to_le_bytes());
        write_pt3(&mut raw, t.head_position_m);
        raw.push(t.orientation.to_u8());
        raw.push(u8::from(t.has_leader));
        raw.push(t.leader_style.to_u8());
        write_opt_pt3(&mut raw, t.leader_elbow_m);
        write_opt_pt3(&mut raw, t.leader_end_m);
        write_str(&mut raw, &t.label_text)?;
        write_opt_u32(&mut raw, t.partition_id);
    }

    // Dimensions
    write_len_u32(&mut raw, catalog.dimensions.len())?;
    for d in &catalog.dimensions {
        raw.extend_from_slice(&d.id.to_le_bytes());
        raw.extend_from_slice(&d.view_id.to_le_bytes());
        raw.push(d.kind.to_u8());
        write_pt3(&mut raw, d.dimension_line_origin_m);
        write_pt3(&mut raw, d.dimension_line_dir);
        write_len_u32(&mut raw, d.references.len())?;
        for r in &d.references {
            raw.extend_from_slice(&r.element_id.to_le_bytes());
            write_pt3(&mut raw, r.point_m);
        }
        write_len_u32(&mut raw, d.segments.len())?;
        for seg in &d.segments {
            write_opt_str(&mut raw, seg.value_override.as_deref())?;
            write_str(&mut raw, &seg.prefix)?;
            write_str(&mut raw, &seg.suffix)?;
            write_str(&mut raw, &seg.above)?;
            write_str(&mut raw, &seg.below)?;
            raw.push(u8::from(seg.equality_display));
        }
        write_len_u32(&mut raw, d.measured_values.len())?;
        for &v in &d.measured_values {
            raw.extend_from_slice(&v.to_le_bytes());
        }
        raw.push(u8::from(d.locked));
        write_opt_u32(&mut raw, d.partition_id);
    }

    gzip(&raw)
}

fn read_bytes<'a>(buf: &'a [u8], pos: &mut usize, n: usize) -> Result<&'a [u8], WriteError> {
    let end = pos.checked_add(n).ok_or_else(|| WriteError::InvalidField("phase9", "RCAS offset overflow".into()))?;
    if end > buf.len() {
        return Err(WriteError::InvalidField("phase9", "RCAS truncated payload".into()));
    }
    let slice = &buf[*pos..end];
    *pos = end;
    Ok(slice)
}

fn read_u8(buf: &[u8], pos: &mut usize) -> Result<u8, WriteError> {
    Ok(read_bytes(buf, pos, 1)?[0])
}

fn read_bool(buf: &[u8], pos: &mut usize) -> Result<bool, WriteError> {
    match read_u8(buf, pos)? {
        0 => Ok(false),
        1 => Ok(true),
        b => Err(WriteError::InvalidField("phase9", format!("RCAS invalid bool tag {b}"))),
    }
}

fn read_u32(buf: &[u8], pos: &mut usize) -> Result<u32, WriteError> {
    let b = read_bytes(buf, pos, 4)?;
    Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn read_i64(buf: &[u8], pos: &mut usize) -> Result<i64, WriteError> {
    let b = read_bytes(buf, pos, 8)?;
    Ok(i64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]))
}

fn read_f64(buf: &[u8], pos: &mut usize) -> Result<f64, WriteError> {
    let b = read_bytes(buf, pos, 8)?;
    let v = f64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]);
    if !v.is_finite() {
        return Err(WriteError::InvalidField("phase9", "RCAS non-finite float".into()));
    }
    Ok(v)
}

fn read_str(buf: &[u8], pos: &mut usize) -> Result<String, WriteError> {
    let len = read_u32(buf, pos)? as usize;
    if len > MAX_STRING_BYTES {
        return Err(WriteError::InvalidField("phase9", format!("RCAS string length {len} exceeds limit")));
    }
    let b = read_bytes(buf, pos, len)?;
    std::str::from_utf8(b).map(str::to_string).map_err(|_| WriteError::InvalidField("phase9", "RCAS invalid UTF-8 string".into()))
}

fn read_opt_str(buf: &[u8], pos: &mut usize) -> Result<Option<String>, WriteError> {
    match read_u8(buf, pos)? {
        0 => Ok(None),
        1 => Ok(Some(read_str(buf, pos)?)),
        b => Err(WriteError::InvalidField("phase9", format!("RCAS invalid option tag {b}"))),
    }
}

fn read_opt_u32(buf: &[u8], pos: &mut usize) -> Result<Option<u32>, WriteError> {
    match read_u8(buf, pos)? {
        0 => Ok(None),
        1 => Ok(Some(read_u32(buf, pos)?)),
        b => Err(WriteError::InvalidField("phase9", format!("RCAS invalid option tag {b}"))),
    }
}

fn read_opt_f64(buf: &[u8], pos: &mut usize) -> Result<Option<f64>, WriteError> {
    match read_u8(buf, pos)? {
        0 => Ok(None),
        1 => Ok(Some(read_f64(buf, pos)?)),
        b => Err(WriteError::InvalidField("phase9", format!("RCAS invalid option tag {b}"))),
    }
}

fn read_pt3(buf: &[u8], pos: &mut usize) -> Result<[f64; 3], WriteError> {
    Ok([read_f64(buf, pos)?, read_f64(buf, pos)?, read_f64(buf, pos)?])
}

fn read_opt_pt3(buf: &[u8], pos: &mut usize) -> Result<Option<[f64; 3]>, WriteError> {
    match read_u8(buf, pos)? {
        0 => Ok(None),
        1 => Ok(Some(read_pt3(buf, pos)?)),
        b => Err(WriteError::InvalidField("phase9", format!("RCAS invalid option tag {b}"))),
    }
}

/// Decode a gzip-compressed `RCAS` v1 payload from `/Global/AnnotationScheduleCatalog`.
pub fn decode_annotation_schedule_catalog(gzip_bytes: &[u8]) -> Result<AnnotationScheduleCatalog, WriteError> {
    let decoder = GzDecoder::new(gzip_bytes);
    let mut raw = Vec::new();
    let limit = (MAX_ANNOTATION_SCHEDULE_CATALOG_DECOMPRESSED_BYTES as u64) + 1;
    decoder.take(limit).read_to_end(&mut raw).map_err(|e| WriteError::InvalidField("phase9", format!("RCAS gzip decode failed: {e}")))?;
    if raw.len() > MAX_ANNOTATION_SCHEDULE_CATALOG_DECOMPRESSED_BYTES {
        return Err(WriteError::InvalidField(
            "phase9",
            format!("RCAS decompressed size exceeds {MAX_ANNOTATION_SCHEDULE_CATALOG_DECOMPRESSED_BYTES} bytes"),
        ));
    }

    let mut pos = 0usize;
    if read_bytes(&raw, &mut pos, 4)? != RCAS_MAGIC {
        return Err(WriteError::InvalidField("phase9", "RCAS invalid magic header".into()));
    }
    let version = read_u32(&raw, &mut pos)?;
    if version != RCAS_VERSION {
        return Err(WriteError::InvalidField("phase9", format!("RCAS unsupported version {version}")));
    }

    // Schedules
    let s_count = read_u32(&raw, &mut pos)? as usize;
    if s_count > MAX_CATALOG_ENTRIES {
        return Err(WriteError::InvalidField("phase9", format!("RCAS schedule count {s_count} exceeds limit")));
    }
    let mut schedules = Vec::with_capacity(s_count.min(256));
    for _ in 0..s_count {
        let id = read_u32(&raw, &mut pos)?;
        let name = read_str(&raw, &mut pos)?;
        let target_category = CategoryId::from_i64(read_i64(&raw, &mut pos)?);
        let f_count = read_u32(&raw, &mut pos)? as usize;
        if f_count == 0 || f_count > MAX_SCHEDULE_FIELDS {
            return Err(WriteError::InvalidField("phase9", format!("RCAS schedule field count {f_count} out of range")));
        }
        let mut fields = Vec::with_capacity(f_count);
        for _ in 0..f_count {
            fields.push(ScheduleFieldSpec {
                key: read_str(&raw, &mut pos)?,
                heading: read_str(&raw, &mut pos)?,
                aggregate: ScheduleAggregate::from_u8(read_u8(&raw, &mut pos)?)?,
                hidden: read_bool(&raw, &mut pos)?,
                column_width_mm: read_opt_f64(&raw, &mut pos)?,
            });
        }
        let flt_count = read_u32(&raw, &mut pos)? as usize;
        if flt_count > MAX_SCHEDULE_FILTERS {
            return Err(WriteError::InvalidField("phase9", format!("RCAS schedule filter count {flt_count} exceeds limit")));
        }
        let mut filters = Vec::with_capacity(flt_count);
        for _ in 0..flt_count {
            filters.push(ScheduleFilterSpec {
                field_key: read_str(&raw, &mut pos)?,
                op: ScheduleFilterOp::from_u8(read_u8(&raw, &mut pos)?)?,
                value: read_str(&raw, &mut pos)?,
            });
        }
        let srt_count = read_u32(&raw, &mut pos)? as usize;
        if srt_count > MAX_SCHEDULE_SORTS {
            return Err(WriteError::InvalidField("phase9", format!("RCAS schedule sort count {srt_count} exceeds limit")));
        }
        let mut sort_by = Vec::with_capacity(srt_count);
        for _ in 0..srt_count {
            sort_by.push(ScheduleSortSpec {
                field_key: read_str(&raw, &mut pos)?,
                ascending: read_bool(&raw, &mut pos)?,
                show_header: read_bool(&raw, &mut pos)?,
                show_footer: read_bool(&raw, &mut pos)?,
                blank_line: read_bool(&raw, &mut pos)?,
            });
        }
        let itemize_every_instance = read_bool(&raw, &mut pos)?;
        let show_grand_totals = read_bool(&raw, &mut pos)?;
        let phase_id = read_opt_u32(&raw, &mut pos)?;
        let partition_id = read_opt_u32(&raw, &mut pos)?;
        schedules.push(ScheduleSpec {
            id,
            name,
            target_category,
            fields,
            filters,
            sort_by,
            itemize_every_instance,
            show_grand_totals,
            phase_id,
            partition_id,
        });
    }

    // Annotation tags
    let t_count = read_u32(&raw, &mut pos)? as usize;
    if t_count > MAX_CATALOG_ENTRIES {
        return Err(WriteError::InvalidField("phase9", format!("RCAS tag count {t_count} exceeds limit")));
    }
    let mut tags = Vec::with_capacity(t_count.min(1024));
    for _ in 0..t_count {
        tags.push(AnnotationTagSpec {
            id: read_u32(&raw, &mut pos)?,
            view_id: read_u32(&raw, &mut pos)?,
            host_element_id: read_u32(&raw, &mut pos)?,
            tag_category: CategoryId::from_i64(read_i64(&raw, &mut pos)?),
            head_position_m: read_pt3(&raw, &mut pos)?,
            orientation: TagOrientation::from_u8(read_u8(&raw, &mut pos)?)?,
            has_leader: read_bool(&raw, &mut pos)?,
            leader_style: TagLeaderStyle::from_u8(read_u8(&raw, &mut pos)?)?,
            leader_elbow_m: read_opt_pt3(&raw, &mut pos)?,
            leader_end_m: read_opt_pt3(&raw, &mut pos)?,
            label_text: read_str(&raw, &mut pos)?,
            partition_id: read_opt_u32(&raw, &mut pos)?,
        });
    }

    // Dimensions
    let d_count = read_u32(&raw, &mut pos)? as usize;
    if d_count > MAX_CATALOG_ENTRIES {
        return Err(WriteError::InvalidField("phase9", format!("RCAS dimension count {d_count} exceeds limit")));
    }
    let mut dimensions = Vec::with_capacity(d_count.min(1024));
    for _ in 0..d_count {
        let id = read_u32(&raw, &mut pos)?;
        let view_id = read_u32(&raw, &mut pos)?;
        let kind = DimensionKind::from_u8(read_u8(&raw, &mut pos)?)?;
        let dimension_line_origin_m = read_pt3(&raw, &mut pos)?;
        let dimension_line_dir = read_pt3(&raw, &mut pos)?;
        let r_count = read_u32(&raw, &mut pos)? as usize;
        if r_count == 0 || r_count > MAX_DIMENSION_REFS {
            return Err(WriteError::InvalidField("phase9", format!("RCAS dimension ref count {r_count} out of range")));
        }
        let mut references = Vec::with_capacity(r_count);
        for _ in 0..r_count {
            references.push(DimensionReferenceSpec { element_id: read_u32(&raw, &mut pos)?, point_m: read_pt3(&raw, &mut pos)? });
        }
        let seg_count = read_u32(&raw, &mut pos)? as usize;
        if seg_count == 0 || seg_count > MAX_DIMENSION_REFS {
            return Err(WriteError::InvalidField("phase9", format!("RCAS dimension segment count {seg_count} out of range")));
        }
        let mut segments = Vec::with_capacity(seg_count);
        for _ in 0..seg_count {
            segments.push(DimensionSegmentSpec {
                value_override: read_opt_str(&raw, &mut pos)?,
                prefix: read_str(&raw, &mut pos)?,
                suffix: read_str(&raw, &mut pos)?,
                above: read_str(&raw, &mut pos)?,
                below: read_str(&raw, &mut pos)?,
                equality_display: read_bool(&raw, &mut pos)?,
            });
        }
        let m_count = read_u32(&raw, &mut pos)? as usize;
        if m_count == 0 || m_count > MAX_DIMENSION_REFS {
            return Err(WriteError::InvalidField("phase9", format!("RCAS dimension measured count {m_count} out of range")));
        }
        let mut measured_values = Vec::with_capacity(m_count);
        for _ in 0..m_count {
            measured_values.push(read_f64(&raw, &mut pos)?);
        }
        let locked = read_bool(&raw, &mut pos)?;
        let partition_id = read_opt_u32(&raw, &mut pos)?;
        dimensions.push(DimensionSpec {
            id,
            view_id,
            kind,
            dimension_line_origin_m,
            dimension_line_dir,
            references,
            segments,
            measured_values,
            locked,
            partition_id,
        });
    }

    if pos != raw.len() {
        return Err(WriteError::InvalidField("phase9", format!("RCAS unexpected {} trailing bytes", raw.len() - pos)));
    }
    let catalog = AnnotationScheduleCatalog { schedules, tags, dimensions };
    validate_annotation_schedule_catalog(&catalog)?;
    Ok(catalog)
}
