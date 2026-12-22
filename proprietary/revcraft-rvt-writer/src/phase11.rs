//! Phase 11: View Templates & Graphic Filters/Overrides, 2D Detailing
//! (`OST_FilledRegion`, `OST_MaskingRegion`, `OST_Lines`; `OST_DetailComponents` `-2_002_000` is reserved in `CategoryId` and deferred),
//! Keynotes (`OST_KeynoteTags`), Revisions & Revision Clouds (`OST_Revisions`,
//! `OST_RevisionClouds`, `OST_RevisionCloudTags`), Sheet Revision Schedules,
//! and lossless `/Global/DetailRevisionCatalog` (`RCDR` v1) serialization.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;

use flate2::read::GzDecoder;

use crate::{CategoryId, FeetBox, ParameterValue, RvtWriter, WriteError, gzip};

const RCDR_MAGIC: &[u8; 4] = b"RCDR";
const RCDR_VERSION: u32 = 1;

/// Maximum decompressed byte size for `/Global/DetailRevisionCatalog` (16 MiB).
pub const MAX_DETAIL_REVISION_CATALOG_DECOMPRESSED_BYTES: usize = 16 * 1024 * 1024;

const MAX_VIEW_FILTERS: usize = 1_024;
const MAX_FILTER_CATEGORIES: usize = 64;
const MAX_FILTER_RULES: usize = 64;
const MAX_VIEW_TEMPLATES: usize = 512;
const MAX_CATEGORY_OVERRIDES: usize = 256;
const MAX_TEMPLATE_FILTERS: usize = 256;
const MAX_TEMPLATE_VIEWS: usize = 4_096;
const MAX_FILLED_REGIONS: usize = 16_384;
const MAX_LOOP_PTS: usize = 4_096;
const MAX_VOID_LOOPS: usize = 64;
const MAX_DETAIL_LINES: usize = 65_536;
const MAX_KEYNOTE_ENTRIES: usize = 16_384;
const MAX_KEYNOTE_TAGS: usize = 32_768;
const MAX_REVISIONS: usize = 1_024;
const MAX_REVISION_CLOUDS: usize = 16_384;
const MAX_STR_LEN: usize = 4_096;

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

fn check_finite2(field: &'static str, p: [f64; 2]) -> Result<(), WriteError> {
    if !p[0].is_finite() || !p[1].is_finite() {
        return Err(WriteError::InvalidField(field, "2D coordinates must be finite".to_string()));
    }
    Ok(())
}

fn check_partition_id(field: &'static str, pid: Option<u32>) -> Result<(), WriteError> {
    if let Some(p) = pid
        && p < 21
    {
        return Err(WriteError::InvalidField(field, format!("partition id {p} must be >= 21")));
    }
    Ok(())
}

// ============================================================================
// 1. View Templates & Graphic Filters / Overrides
// ============================================================================

/// Revit view detail level (`Coarse`, `Medium`, `Fine`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetailLevel {
    Coarse = 0,
    Medium = 1,
    Fine = 2,
}

impl DetailLevel {
    const fn to_u8(self) -> u8 {
        self as u8
    }

    fn from_u8(v: u8) -> Result<Self, WriteError> {
        match v {
            0 => Ok(Self::Coarse),
            1 => Ok(Self::Medium),
            2 => Ok(Self::Fine),
            other => Err(WriteError::InvalidField("view_template.detail_level", format!("unknown detail level tag {other}"))),
        }
    }
}

/// Revit view visual style.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VisualStyle {
    Wireframe = 0,
    HiddenLine = 1,
    Shaded = 2,
    ConsistentColors = 3,
    Realistic = 4,
}

impl VisualStyle {
    const fn to_u8(self) -> u8 {
        self as u8
    }

    fn from_u8(v: u8) -> Result<Self, WriteError> {
        match v {
            0 => Ok(Self::Wireframe),
            1 => Ok(Self::HiddenLine),
            2 => Ok(Self::Shaded),
            3 => Ok(Self::ConsistentColors),
            4 => Ok(Self::Realistic),
            other => Err(WriteError::InvalidField("view_template.visual_style", format!("unknown visual style tag {other}"))),
        }
    }
}

/// Visibility/Graphic override settings applied by a category override or view filter.
///
/// Every field is optional (`None` = inherit from lower-precedence override or base view defaults),
/// allowing higher-precedence filters to explicitly re-enable visibility (`Some(true)`), clear
/// halftone (`Some(false)`), or reset surface transparency (`Some(0)`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GraphicOverrideSpec {
    pub visible: Option<bool>,
    pub halftone: Option<bool>,
    /// Surface transparency percentage in `0..=100`.
    pub transparency_pct: Option<u8>,
    pub projection_line_color: Option<[u8; 3]>,
    /// Revit line pen weight in `1..=16`.
    pub projection_line_weight: Option<u8>,
    pub cut_line_color: Option<[u8; 3]>,
    /// Revit cut line pen weight in `1..=16`.
    pub cut_line_weight: Option<u8>,
    pub surface_fill_pattern: Option<String>,
    pub cut_fill_pattern: Option<String>,
}

impl GraphicOverrideSpec {
    /// Concrete default effective graphics for an unoverridden element in a view.
    pub fn base_effective() -> Self {
        Self { visible: Some(true), halftone: Some(false), transparency_pct: Some(0), ..Self::default() }
    }

    pub fn validate(&self) -> Result<(), WriteError> {
        if let Some(t) = self.transparency_pct
            && t > 100
        {
            return Err(WriteError::InvalidField("graphic_override.transparency_pct", format!("transparency {t} must be in 0..=100")));
        }
        if let Some(w) = self.projection_line_weight
            && !(1..=16).contains(&w)
        {
            return Err(WriteError::InvalidField("graphic_override.projection_line_weight", format!("line weight {w} must be in 1..=16")));
        }
        if let Some(w) = self.cut_line_weight
            && !(1..=16).contains(&w)
        {
            return Err(WriteError::InvalidField("graphic_override.cut_line_weight", format!("line weight {w} must be in 1..=16")));
        }
        if let Some(ref p) = self.surface_fill_pattern {
            check_clean_nonempty("graphic_override.surface_fill_pattern", p)?;
        }
        if let Some(ref p) = self.cut_fill_pattern {
            check_clean_nonempty("graphic_override.cut_fill_pattern", p)?;
        }
        Ok(())
    }

    /// Layers a higher-precedence override onto `self` (every `Some(_)` field in `other` overrides `self`).
    fn merge_from(&mut self, other: &Self) {
        if let Some(v) = other.visible {
            self.visible = Some(v);
        }
        if let Some(h) = other.halftone {
            self.halftone = Some(h);
        }
        if let Some(t) = other.transparency_pct {
            self.transparency_pct = Some(t);
        }
        if let Some(c) = other.projection_line_color {
            self.projection_line_color = Some(c);
        }
        if let Some(w) = other.projection_line_weight {
            self.projection_line_weight = Some(w);
        }
        if let Some(c) = other.cut_line_color {
            self.cut_line_color = Some(c);
        }
        if let Some(w) = other.cut_line_weight {
            self.cut_line_weight = Some(w);
        }
        if let Some(ref p) = other.surface_fill_pattern {
            self.surface_fill_pattern = Some(p.clone());
        }
        if let Some(ref p) = other.cut_fill_pattern {
            self.cut_fill_pattern = Some(p.clone());
        }
    }
}

/// Per-category graphic override entry inside a [`ViewTemplateSpec`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CategoryGraphicOverrideSpec {
    pub category: CategoryId,
    pub overrides: GraphicOverrideSpec,
}

impl CategoryGraphicOverrideSpec {
    pub fn validate(&self) -> Result<(), WriteError> {
        self.overrides.validate()
    }
}

/// Comparison operator for a rule-based view filter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewFilterRuleOp {
    Equals = 0,
    NotEquals = 1,
    Contains = 2,
    GreaterThan = 3,
    LessThan = 4,
}

impl ViewFilterRuleOp {
    const fn to_u8(self) -> u8 {
        self as u8
    }

    fn from_u8(v: u8) -> Result<Self, WriteError> {
        match v {
            0 => Ok(Self::Equals),
            1 => Ok(Self::NotEquals),
            2 => Ok(Self::Contains),
            3 => Ok(Self::GreaterThan),
            4 => Ok(Self::LessThan),
            other => Err(WriteError::InvalidField("view_filter.rule.op", format!("unknown filter rule op tag {other}"))),
        }
    }

    fn matches(self, actual: Option<&str>, expected: &str) -> bool {
        let exp = expected.trim();
        let Some(act_raw) = actual else {
            return matches!(self, Self::NotEquals) && !exp.is_empty();
        };
        let act = act_raw.trim();
        match self {
            Self::Equals => {
                if let (Ok(a), Ok(b)) = (act.parse::<f64>(), exp.parse::<f64>())
                    && a.is_finite()
                    && b.is_finite()
                {
                    (a - b).abs() <= 1e-9
                } else {
                    act.eq_ignore_ascii_case(exp)
                }
            }
            Self::NotEquals => !Self::Equals.matches(Some(act), exp),
            Self::Contains => act.to_ascii_lowercase().contains(&exp.to_ascii_lowercase()),
            Self::GreaterThan => match (act.parse::<f64>(), exp.parse::<f64>()) {
                (Ok(a), Ok(b)) if a.is_finite() && b.is_finite() => a > b,
                _ => act.to_ascii_lowercase() > exp.to_ascii_lowercase(),
            },
            Self::LessThan => match (act.parse::<f64>(), exp.parse::<f64>()) {
                (Ok(a), Ok(b)) if a.is_finite() && b.is_finite() => a < b,
                _ => act.to_ascii_lowercase() < exp.to_ascii_lowercase(),
            },
        }
    }
}

/// Single parameter predicate inside a [`ViewFilterSpec`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewFilterRuleSpec {
    pub field_name: String,
    pub op: ViewFilterRuleOp,
    pub value: String,
}

impl ViewFilterRuleSpec {
    pub fn validate(&self) -> Result<(), WriteError> {
        check_clean_nonempty("view_filter.rule.field_name", &self.field_name)?;
        check_clean_optional("view_filter.rule.value", &self.value)?;
        Ok(())
    }
}

/// Rule-based Revit parameter filter applied by a [`ViewTemplateSpec`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewFilterSpec {
    pub id: u32,
    pub name: String,
    pub categories: Vec<CategoryId>,
    pub rules: Vec<ViewFilterRuleSpec>,
    /// `true` = AND (all rules must match); `false` = OR (any rule must match).
    pub match_all: bool,
    pub overrides: GraphicOverrideSpec,
}

impl ViewFilterSpec {
    pub fn validate(&self) -> Result<(), WriteError> {
        check_elem_id("view_filter.id", self.id)?;
        check_clean_nonempty("view_filter.name", &self.name)?;
        if self.categories.is_empty() || self.categories.len() > MAX_FILTER_CATEGORIES {
            return Err(WriteError::InvalidField(
                "view_filter.categories",
                format!("view filter requires 1..={MAX_FILTER_CATEGORIES} categories"),
            ));
        }
        let mut seen_cats: BTreeSet<i64> = BTreeSet::new();
        for &c in &self.categories {
            if !seen_cats.insert(c.as_i64()) {
                return Err(WriteError::InvalidField("view_filter.categories", format!("duplicate category {c:?}")));
            }
        }
        if self.rules.is_empty() || self.rules.len() > MAX_FILTER_RULES {
            return Err(WriteError::InvalidField("view_filter.rules", format!("view filter requires 1..={MAX_FILTER_RULES} rules")));
        }
        for r in &self.rules {
            r.validate()?;
        }
        self.overrides.validate()?;
        Ok(())
    }
}

/// Revit View Template governing scale, detail level, visual style, category overrides, and ordered filters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewTemplateSpec {
    pub id: u32,
    pub name: String,
    /// Drawing scale denominator (e.g., `100` for `1:100`), in `1..=10_000`.
    pub scale: u32,
    pub detail_level: DetailLevel,
    pub visual_style: VisualStyle,
    pub category_overrides: Vec<CategoryGraphicOverrideSpec>,
    /// Ordered filter IDs; later filters in list have lower precedence than earlier filters (Revit top-down order).
    pub filter_ids: Vec<u32>,
    /// `ViewSpec.id` values governed by this template.
    pub applied_view_ids: Vec<u32>,
}

impl ViewTemplateSpec {
    pub fn validate(&self) -> Result<(), WriteError> {
        check_elem_id("view_template.id", self.id)?;
        check_clean_nonempty("view_template.name", &self.name)?;
        if self.scale == 0 || self.scale > 10_000 {
            return Err(WriteError::InvalidField("view_template.scale", format!("scale {} must be in 1..=10000", self.scale)));
        }
        if self.category_overrides.len() > MAX_CATEGORY_OVERRIDES {
            return Err(WriteError::InvalidField("view_template.category_overrides", "exceeds maximum cap".to_string()));
        }
        let mut seen_cats: BTreeSet<i64> = BTreeSet::new();
        for co in &self.category_overrides {
            co.validate()?;
            if !seen_cats.insert(co.category.as_i64()) {
                return Err(WriteError::InvalidField(
                    "view_template.category_overrides",
                    format!("duplicate category override {:?}", co.category),
                ));
            }
        }
        if self.filter_ids.len() > MAX_TEMPLATE_FILTERS {
            return Err(WriteError::InvalidField("view_template.filter_ids", "exceeds maximum cap".to_string()));
        }
        let mut seen_filters: BTreeSet<u32> = BTreeSet::new();
        for &fid in &self.filter_ids {
            check_elem_id("view_template.filter_ids", fid)?;
            if !seen_filters.insert(fid) {
                return Err(WriteError::InvalidField("view_template.filter_ids", format!("duplicate filter id {fid}")));
            }
        }
        if self.applied_view_ids.len() > MAX_TEMPLATE_VIEWS {
            return Err(WriteError::InvalidField("view_template.applied_view_ids", "exceeds maximum cap".to_string()));
        }
        let mut seen_views: BTreeSet<u32> = BTreeSet::new();
        for &vid in &self.applied_view_ids {
            check_elem_id("view_template.applied_view_ids", vid)?;
            if !seen_views.insert(vid) {
                return Err(WriteError::InvalidField("view_template.applied_view_ids", format!("duplicate view id {vid}")));
            }
        }
        Ok(())
    }
}

/// Resolved graphic state for an element inside a specific view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveElementGraphics {
    pub view_id: u32,
    pub element_id: u32,
    pub template_id: Option<u32>,
    pub detail_level: Option<DetailLevel>,
    pub visual_style: Option<VisualStyle>,
    pub overrides: GraphicOverrideSpec,
    pub matched_filter_ids: Vec<u32>,
}

// ============================================================================
// 2. 2D Detailing: Filled Regions, Masking Regions & Detail Lines
// ============================================================================

/// Fill pattern type for a [`FilledRegionSpec`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FillPatternKind {
    Drafting = 0,
    Model = 1,
    Solid = 2,
}

impl FillPatternKind {
    const fn to_u8(self) -> u8 {
        self as u8
    }

    fn from_u8(v: u8) -> Result<Self, WriteError> {
        match v {
            0 => Ok(Self::Drafting),
            1 => Ok(Self::Model),
            2 => Ok(Self::Solid),
            other => Err(WriteError::InvalidField("filled_region.pattern_kind", format!("unknown fill pattern kind tag {other}"))),
        }
    }
}

/// 2D Filled Region (`OST_FilledRegion` `-2_000_190`) or Masking Region (`OST_MaskingRegion` `-2_000_194`).
#[derive(Debug, Clone, PartialEq)]
pub struct FilledRegionSpec {
    pub id: u32,
    pub view_id: u32,
    pub name: String,
    /// When `true`, emitted as `OST_MaskingRegion` (`-2_000_194`); otherwise `OST_FilledRegion` (`-2_000_190`).
    pub is_masking: bool,
    pub pattern_kind: FillPatternKind,
    pub pattern_name: String,
    pub foreground_color: [u8; 3],
    pub background_opaque: bool,
    pub outer_loop_xy_m: Vec<[f64; 2]>,
    pub void_loops_xy_m: Vec<Vec<[f64; 2]>>,
    pub partition_id: Option<u32>,
}

impl FilledRegionSpec {
    pub fn category(&self) -> CategoryId {
        if self.is_masking { CategoryId::MaskingRegion } else { CategoryId::FilledRegion }
    }

    pub fn validate(&self) -> Result<(), WriteError> {
        check_elem_id("filled_region.id", self.id)?;
        check_elem_id("filled_region.view_id", self.view_id)?;
        check_clean_nonempty("filled_region.name", &self.name)?;
        check_clean_nonempty("filled_region.pattern_name", &self.pattern_name)?;
        validate_simple_loop("filled_region.outer_loop_xy_m", &self.outer_loop_xy_m)?;
        if self.void_loops_xy_m.len() > MAX_VOID_LOOPS {
            return Err(WriteError::InvalidField("filled_region.void_loops_xy_m", format!("exceeds maximum cap {MAX_VOID_LOOPS}")));
        }
        let outer_area = polygon_area_xy(&self.outer_loop_xy_m);
        if !outer_area.is_finite() || outer_area <= 1e-6 {
            return Err(WriteError::InvalidField(
                "filled_region.outer_loop_xy_m",
                "outer loop area must be finite and positive".to_string(),
            ));
        }
        let outer_aabb = loop_aabb_xy(&self.outer_loop_xy_m);
        let mut void_aabbs: Vec<[f64; 4]> = Vec::with_capacity(self.void_loops_xy_m.len());
        let mut void_area_sum = 0.0_f64;
        for vl in &self.void_loops_xy_m {
            validate_simple_loop("filled_region.void_loops_xy_m", vl)?;
            let vaabb = loop_aabb_xy(vl);
            if !aabb_contains_xy(outer_aabb, vaabb) {
                return Err(WriteError::InvalidField(
                    "filled_region.void_loops_xy_m",
                    "void loop lies outside outer_loop_xy_m bounds".to_string(),
                ));
            }
            let vn = vl.len();
            let on = self.outer_loop_xy_m.len();
            for i in 0..vn {
                let va = vl[i];
                let vb = vl[(i + 1) % vn];
                if !point_in_or_on_polygon_xy(va, &self.outer_loop_xy_m) {
                    return Err(WriteError::InvalidField(
                        "filled_region.void_loops_xy_m",
                        "void loop vertex lies outside outer_loop_xy_m".to_string(),
                    ));
                }
                let mid = [(va[0] + vb[0]) * 0.5, (va[1] + vb[1]) * 0.5];
                if !point_in_or_on_polygon_xy(mid, &self.outer_loop_xy_m) {
                    return Err(WriteError::InvalidField(
                        "filled_region.void_loops_xy_m",
                        "void loop edge exits outer_loop_xy_m".to_string(),
                    ));
                }
                for j in 0..on {
                    let oa = self.outer_loop_xy_m[j];
                    let ob = self.outer_loop_xy_m[(j + 1) % on];
                    if segments_properly_intersect(va, vb, oa, ob) {
                        return Err(WriteError::InvalidField(
                            "filled_region.void_loops_xy_m",
                            "void loop edge crosses outer_loop_xy_m".to_string(),
                        ));
                    }
                }
            }
            let va = polygon_area_xy(vl);
            if !va.is_finite() {
                return Err(WriteError::InvalidField("filled_region.void_loops_xy_m", "void loop area must be finite".to_string()));
            }
            void_area_sum += va;
            void_aabbs.push(vaabb);
        }
        // Reject overlapping, touching, or nested pairwise void loops.
        for i in 0..self.void_loops_xy_m.len() {
            for j in (i + 1)..self.void_loops_xy_m.len() {
                if !aabb_overlaps_xy(void_aabbs[i], void_aabbs[j]) {
                    continue;
                }
                let vi = &self.void_loops_xy_m[i];
                let vj = &self.void_loops_xy_m[j];
                if loops_intersect_or_nest(vi, vj) {
                    return Err(WriteError::InvalidField(
                        "filled_region.void_loops_xy_m",
                        "void loops must be pairwise disjoint and non-nested".to_string(),
                    ));
                }
            }
        }
        if !void_area_sum.is_finite() || void_area_sum >= outer_area - 1e-6 {
            return Err(WriteError::InvalidField(
                "filled_region.void_loops_xy_m",
                "total void loop area must be finite and strictly less than outer loop area".to_string(),
            ));
        }
        check_partition_id("filled_region.partition_id", self.partition_id)?;
        Ok(())
    }

    /// Net hatched area in square meters (`outer_area - sum(void_areas)`).
    pub fn net_area_m2(&self) -> f64 {
        let outer = polygon_area_xy(&self.outer_loop_xy_m);
        let voids: f64 = self.void_loops_xy_m.iter().map(|v| polygon_area_xy(v)).sum();
        (outer - voids).max(0.0)
    }

    /// Tight 3D bounding box in internal feet (thin 2D Z envelope `[-0.01, 0.01]` m).
    pub fn bounds_ft(&self) -> Result<FeetBox, WriteError> {
        let mut min_x = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut min_y = f64::INFINITY;
        let mut max_y = f64::NEG_INFINITY;
        for p in &self.outer_loop_xy_m {
            min_x = min_x.min(p[0]);
            max_x = max_x.max(p[0]);
            min_y = min_y.min(p[1]);
            max_y = max_y.max(p[1]);
        }
        FeetBox::from_meters([min_x, min_y, -0.01], [max_x, max_y, 0.01])
    }
}

/// Standard Revit detail line style.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetailLineStyle {
    ThinLines = 0,
    MediumLines = 1,
    WideLines = 2,
    HiddenLines = 3,
    Centerline = 4,
    Demolished = 5,
}

impl DetailLineStyle {
    const fn to_u8(self) -> u8 {
        self as u8
    }

    fn from_u8(v: u8) -> Result<Self, WriteError> {
        match v {
            0 => Ok(Self::ThinLines),
            1 => Ok(Self::MediumLines),
            2 => Ok(Self::WideLines),
            3 => Ok(Self::HiddenLines),
            4 => Ok(Self::Centerline),
            5 => Ok(Self::Demolished),
            other => Err(WriteError::InvalidField("detail_line.style", format!("unknown detail line style tag {other}"))),
        }
    }
}

/// View-specific 2D detail line (`OST_Lines` `-2_000_051`).
#[derive(Debug, Clone, PartialEq)]
pub struct DetailLineSpec {
    pub id: u32,
    pub view_id: u32,
    pub start_xy_m: [f64; 2],
    pub end_xy_m: [f64; 2],
    pub style: DetailLineStyle,
    /// Optional line weight override (`1..=16`).
    pub line_weight: Option<u8>,
    pub color: Option<[u8; 3]>,
    pub partition_id: Option<u32>,
}

impl DetailLineSpec {
    pub fn validate(&self) -> Result<(), WriteError> {
        check_elem_id("detail_line.id", self.id)?;
        check_elem_id("detail_line.view_id", self.view_id)?;
        check_finite2("detail_line.start_xy_m", self.start_xy_m)?;
        check_finite2("detail_line.end_xy_m", self.end_xy_m)?;
        if self.length_m() <= 1e-6 {
            return Err(WriteError::InvalidField("detail_line", "start and end points must be distinct (> 1e-6 m)".to_string()));
        }
        if let Some(w) = self.line_weight
            && !(1..=16).contains(&w)
        {
            return Err(WriteError::InvalidField("detail_line.line_weight", format!("line weight {w} must be in 1..=16")));
        }
        check_partition_id("detail_line.partition_id", self.partition_id)?;
        Ok(())
    }

    pub fn length_m(&self) -> f64 {
        (self.end_xy_m[0] - self.start_xy_m[0]).hypot(self.end_xy_m[1] - self.start_xy_m[1])
    }

    pub fn bounds_ft(&self) -> Result<FeetBox, WriteError> {
        let mut min_x = self.start_xy_m[0].min(self.end_xy_m[0]);
        let mut max_x = self.start_xy_m[0].max(self.end_xy_m[0]);
        let mut min_y = self.start_xy_m[1].min(self.end_xy_m[1]);
        let mut max_y = self.start_xy_m[1].max(self.end_xy_m[1]);
        if (max_x - min_x).abs() < 1e-6 {
            min_x -= 0.01;
            max_x += 0.01;
        }
        if (max_y - min_y).abs() < 1e-6 {
            min_y -= 0.01;
            max_y += 0.01;
        }
        FeetBox::from_meters([min_x, min_y, -0.01], [max_x, max_y, 0.01])
    }
}

// ============================================================================
// 3. Keynotes (`OST_KeynoteTags` -2_005_029)
// ============================================================================

/// Keynote numbering convention.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeynoteNumbering {
    ByKeynote = 0,
    BySheet = 1,
}

impl KeynoteNumbering {
    const fn to_u8(self) -> u8 {
        self as u8
    }

    fn from_u8(v: u8) -> Result<Self, WriteError> {
        match v {
            0 => Ok(Self::ByKeynote),
            1 => Ok(Self::BySheet),
            other => Err(WriteError::InvalidField("keynote_tag.numbering", format!("unknown keynote numbering tag {other}"))),
        }
    }
}

/// Entry in the project's hierarchical keynote table (e.g., CSI MasterFormat `"03 30 00"`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeynoteEntrySpec {
    pub key: String,
    pub text: String,
    pub parent_key: Option<String>,
}

impl KeynoteEntrySpec {
    pub fn validate(&self) -> Result<(), WriteError> {
        check_clean_nonempty("keynote_entry.key", &self.key)?;
        check_clean_nonempty("keynote_entry.text", &self.text)?;
        if let Some(ref pk) = self.parent_key {
            check_clean_nonempty("keynote_entry.parent_key", pk)?;
            if pk == &self.key {
                return Err(WriteError::InvalidField(
                    "keynote_entry.parent_key",
                    format!("keynote '{}' cannot be its own parent", self.key),
                ));
            }
        }
        Ok(())
    }
}

/// Placed Keynote Tag (`OST_KeynoteTags` `-2_005_029`) in a view.
#[derive(Debug, Clone, PartialEq)]
pub struct KeynoteTagSpec {
    pub id: u32,
    pub view_id: u32,
    pub host_element_id: Option<u32>,
    pub keynote_key: String,
    pub head_xy_m: [f64; 2],
    pub leader_end_xy_m: Option<[f64; 2]>,
    pub numbering: KeynoteNumbering,
    pub partition_id: Option<u32>,
}

impl KeynoteTagSpec {
    pub fn validate(&self) -> Result<(), WriteError> {
        check_elem_id("keynote_tag.id", self.id)?;
        check_elem_id("keynote_tag.view_id", self.view_id)?;
        if let Some(hid) = self.host_element_id {
            check_elem_id("keynote_tag.host_element_id", hid)?;
        }
        check_clean_nonempty("keynote_tag.keynote_key", &self.keynote_key)?;
        check_finite2("keynote_tag.head_xy_m", self.head_xy_m)?;
        if let Some(le) = self.leader_end_xy_m {
            check_finite2("keynote_tag.leader_end_xy_m", le)?;
        }
        check_partition_id("keynote_tag.partition_id", self.partition_id)?;
        Ok(())
    }

    pub fn bounds_ft(&self) -> Result<FeetBox, WriteError> {
        let mut min_x = self.head_xy_m[0];
        let mut max_x = self.head_xy_m[0];
        let mut min_y = self.head_xy_m[1];
        let mut max_y = self.head_xy_m[1];
        if let Some(le) = self.leader_end_xy_m {
            min_x = min_x.min(le[0]);
            max_x = max_x.max(le[0]);
            min_y = min_y.min(le[1]);
            max_y = max_y.max(le[1]);
        }
        FeetBox::from_meters([min_x - 0.1, min_y - 0.1, -0.01], [max_x + 0.1, max_y + 0.1, 0.01])
    }
}

// ============================================================================
// 4. Revisions (`OST_Revisions`), Revision Clouds (`OST_RevisionClouds`) & Sheet Schedules
// ============================================================================

/// Revit revision numbering scheme.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RevisionNumberType {
    Numeric = 0,
    Alphanumeric = 1,
    None = 2,
}

impl RevisionNumberType {
    const fn to_u8(self) -> u8 {
        self as u8
    }

    fn from_u8(v: u8) -> Result<Self, WriteError> {
        match v {
            0 => Ok(Self::Numeric),
            1 => Ok(Self::Alphanumeric),
            2 => Ok(Self::None),
            other => Err(WriteError::InvalidField("revision.number_type", format!("unknown revision number type tag {other}"))),
        }
    }
}

/// Project Revision entry (`OST_Revisions` `-2_006_070`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RevisionSpec {
    pub id: u32,
    /// Strictly positive, unique ascending sequence index (`1`, `2`, `3`, ...).
    pub sequence_number: u32,
    pub revision_number: String,
    pub date: String,
    pub description: String,
    pub issued_to: String,
    pub issued_by: String,
    pub issued: bool,
    pub number_type: RevisionNumberType,
}

impl RevisionSpec {
    pub fn validate(&self) -> Result<(), WriteError> {
        check_elem_id("revision.id", self.id)?;
        if self.sequence_number == 0 {
            return Err(WriteError::InvalidField("revision.sequence_number", "sequence_number must be >= 1".to_string()));
        }
        check_clean_nonempty("revision.revision_number", &self.revision_number)?;
        check_clean_nonempty("revision.date", &self.date)?;
        check_clean_nonempty("revision.description", &self.description)?;
        check_clean_optional("revision.issued_to", &self.issued_to)?;
        check_clean_optional("revision.issued_by", &self.issued_by)?;
        Ok(())
    }
}

/// Revision Cloud (`OST_RevisionClouds` `-2_006_060`) placed on a view or directly on a sheet,
/// with optional associated Revision Cloud Tag (`OST_RevisionCloudTags` `-2_006_080`).
#[derive(Debug, Clone, PartialEq)]
pub struct RevisionCloudSpec {
    pub id: u32,
    pub revision_id: u32,
    /// May reference either a `ViewSpec.id` or a `SheetSpec.id`.
    pub view_or_sheet_id: u32,
    pub boundary_xy_m: Vec<[f64; 2]>,
    pub mark: Option<String>,
    pub comments: Option<String>,
    pub tag_id: Option<u32>,
    pub partition_id: Option<u32>,
}

impl RevisionCloudSpec {
    pub fn validate(&self) -> Result<(), WriteError> {
        check_elem_id("revision_cloud.id", self.id)?;
        check_elem_id("revision_cloud.revision_id", self.revision_id)?;
        check_elem_id("revision_cloud.view_or_sheet_id", self.view_or_sheet_id)?;
        validate_simple_loop("revision_cloud.boundary_xy_m", &self.boundary_xy_m)?;
        if let Some(ref m) = self.mark {
            check_clean_nonempty("revision_cloud.mark", m)?;
        }
        if let Some(ref c) = self.comments {
            check_clean_nonempty("revision_cloud.comments", c)?;
        }
        if let Some(tid) = self.tag_id {
            check_elem_id("revision_cloud.tag_id", tid)?;
            if tid == self.id {
                return Err(WriteError::DuplicateElementId(tid));
            }
        }
        check_partition_id("revision_cloud.partition_id", self.partition_id)?;
        Ok(())
    }

    pub fn bounds_ft(&self) -> Result<FeetBox, WriteError> {
        let mut min_x = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut min_y = f64::INFINITY;
        let mut max_y = f64::NEG_INFINITY;
        for p in &self.boundary_xy_m {
            min_x = min_x.min(p[0]);
            max_x = max_x.max(p[0]);
            min_y = min_y.min(p[1]);
            max_y = max_y.max(p[1]);
        }
        FeetBox::from_meters([min_x, min_y, -0.01], [max_x, max_y, 0.01])
    }
}

/// One row of a Sheet's Revision Schedule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SheetRevisionRow {
    pub sequence_number: u32,
    pub revision_number: String,
    pub date: String,
    pub description: String,
    pub issued_to: String,
    pub issued_by: String,
    pub issued: bool,
    pub cloud_count: usize,
}

/// Evaluated Revision Schedule for a specific [`crate::SheetSpec`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SheetRevisionSchedule {
    pub sheet_id: u32,
    pub sheet_number: String,
    pub sheet_name: String,
    pub rows: Vec<SheetRevisionRow>,
}

impl SheetRevisionSchedule {
    /// Formats the sheet revision schedule as an escaped Markdown table.
    pub fn to_markdown(&self) -> String {
        let mut out = String::from("| Seq | Number | Date | Description | Issued To | Issued By | Issued | Clouds |\n");
        out.push_str("| --- | --- | --- | --- | --- | --- | --- | --- |\n");
        for r in &self.rows {
            out.push_str(&format!(
                "| {} | {} | {} | {} | {} | {} | {} | {} |\n",
                r.sequence_number,
                escape_md_cell(&r.revision_number),
                escape_md_cell(&r.date),
                escape_md_cell(&r.description),
                escape_md_cell(&r.issued_to),
                escape_md_cell(&r.issued_by),
                if r.issued { "Yes" } else { "No" },
                r.cloud_count,
            ));
        }
        out
    }

    /// Formats the sheet revision schedule as RFC-4180 CSV with formula-injection neutralization.
    pub fn to_csv(&self) -> String {
        let mut out = String::from("Seq,Number,Date,Description,Issued To,Issued By,Issued,Clouds\r\n");
        for r in &self.rows {
            let fields = [
                r.sequence_number.to_string(),
                r.revision_number.clone(),
                r.date.clone(),
                r.description.clone(),
                r.issued_to.clone(),
                r.issued_by.clone(),
                if r.issued { "Yes".to_string() } else { "No".to_string() },
                r.cloud_count.to_string(),
            ];
            let line: Vec<String> = fields.iter().map(|f| escape_csv_cell(f)).collect();
            out.push_str(&line.join(","));
            out.push_str("\r\n");
        }
        out
    }
}

fn escape_md_cell(s: &str) -> String {
    s.replace('|', "\\|").replace(['\r', '\n'], " ")
}

fn escape_csv_cell(s: &str) -> String {
    let safe = if matches!(s.trim_start().as_bytes().first(), Some(b'=' | b'+' | b'-' | b'@' | b'\t' | b'\r')) {
        format!("'{s}")
    } else {
        s.to_string()
    };
    if safe.contains([',', '"', '\r', '\n']) { format!("\"{}\"", safe.replace('"', "\"\"")) } else { safe }
}

// ============================================================================
// 5. 2D Polygon Geometry Helpers
// ============================================================================

fn validate_simple_loop(field: &'static str, pts: &[[f64; 2]]) -> Result<(), WriteError> {
    if pts.len() < 3 || pts.len() > MAX_LOOP_PTS {
        return Err(WriteError::InvalidField(field, format!("polygon loop requires 3..={MAX_LOOP_PTS} vertices")));
    }
    for &p in pts {
        check_finite2(field, p)?;
    }
    let n = pts.len();
    for i in 0..n {
        let a = pts[i];
        let b = pts[(i + 1) % n];
        if (b[0] - a[0]).hypot(b[1] - a[1]) <= 1e-6 {
            return Err(WriteError::InvalidField(field, "consecutive polygon vertices must be distinct (> 1e-6 m)".to_string()));
        }
    }
    let area = polygon_area_xy(pts);
    if !area.is_finite() || area <= 1e-6 {
        return Err(WriteError::InvalidField(field, "polygon loop must have finite non-zero area".to_string()));
    }
    if polygon_self_intersects(pts) {
        return Err(WriteError::InvalidField(field, "polygon loop must not self-intersect".to_string()));
    }
    Ok(())
}

fn loop_aabb_xy(pts: &[[f64; 2]]) -> [f64; 4] {
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for p in pts {
        min_x = min_x.min(p[0]);
        min_y = min_y.min(p[1]);
        max_x = max_x.max(p[0]);
        max_y = max_y.max(p[1]);
    }
    [min_x, min_y, max_x, max_y]
}

fn aabb_contains_xy(outer: [f64; 4], inner: [f64; 4]) -> bool {
    const EPS: f64 = 1e-9;
    inner[0] >= outer[0] - EPS && inner[1] >= outer[1] - EPS && inner[2] <= outer[2] + EPS && inner[3] <= outer[3] + EPS
}

fn aabb_overlaps_xy(a: [f64; 4], b: [f64; 4]) -> bool {
    const EPS: f64 = 1e-9;
    a[0] <= b[2] + EPS && a[2] + EPS >= b[0] && a[1] <= b[3] + EPS && a[3] + EPS >= b[1]
}

fn segment_aabb_overlap(a: [f64; 2], b: [f64; 2], c: [f64; 2], d: [f64; 2]) -> bool {
    const EPS: f64 = 1e-9;
    a[0].min(b[0]) <= c[0].max(d[0]) + EPS
        && a[0].max(b[0]) + EPS >= c[0].min(d[0])
        && a[1].min(b[1]) <= c[1].max(d[1]) + EPS
        && a[1].max(b[1]) + EPS >= c[1].min(d[1])
}

fn polygon_area_xy(pts: &[[f64; 2]]) -> f64 {
    let n = pts.len();
    let mut sum = 0.0;
    for i in 0..n {
        let a = pts[i];
        let b = pts[(i + 1) % n];
        sum += a[0] * b[1] - b[0] * a[1];
    }
    0.5 * sum.abs()
}

fn orient2d(a: [f64; 2], b: [f64; 2], c: [f64; 2]) -> f64 {
    (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
}

fn point_on_segment_xy(p: [f64; 2], a: [f64; 2], b: [f64; 2]) -> bool {
    let cross = orient2d(a, b, p).abs();
    let len = (b[0] - a[0]).hypot(b[1] - a[1]);
    if cross > 1e-9 * len.max(1.0) {
        return false;
    }
    let min_x = a[0].min(b[0]) - 1e-9;
    let max_x = a[0].max(b[0]) + 1e-9;
    let min_y = a[1].min(b[1]) - 1e-9;
    let max_y = a[1].max(b[1]) + 1e-9;
    p[0] >= min_x && p[0] <= max_x && p[1] >= min_y && p[1] <= max_y
}

fn point_in_or_on_polygon_xy(pt: [f64; 2], poly: &[[f64; 2]]) -> bool {
    let n = poly.len();
    for i in 0..n {
        if point_on_segment_xy(pt, poly[i], poly[(i + 1) % n]) {
            return true;
        }
    }
    let mut inside = false;
    let mut j = n - 1;
    for i in 0..n {
        let pi = poly[i];
        let pj = poly[j];
        let crosses = (pi[1] > pt[1]) != (pj[1] > pt[1]);
        if crosses {
            let x_int = (pj[0] - pi[0]) * (pt[1] - pi[1]) / (pj[1] - pi[1]) + pi[0];
            if pt[0] < x_int {
                inside = !inside;
            }
        }
        j = i;
    }
    inside
}

fn segments_properly_intersect(a: [f64; 2], b: [f64; 2], c: [f64; 2], d: [f64; 2]) -> bool {
    if !segment_aabb_overlap(a, b, c, d) {
        return false;
    }
    let o1 = orient2d(a, b, c);
    let o2 = orient2d(a, b, d);
    let o3 = orient2d(c, d, a);
    let o4 = orient2d(c, d, b);
    (o1 * o2 < -1e-12) && (o3 * o4 < -1e-12)
}

/// Returns `true` if segments `ab` and `cd` cross properly, touch at an endpoint, or overlap collinearly.
fn segments_intersect_any(a: [f64; 2], b: [f64; 2], c: [f64; 2], d: [f64; 2]) -> bool {
    if !segment_aabb_overlap(a, b, c, d) {
        return false;
    }
    if segments_properly_intersect(a, b, c, d) {
        return true;
    }
    point_on_segment_xy(c, a, b) || point_on_segment_xy(d, a, b) || point_on_segment_xy(a, c, d) || point_on_segment_xy(b, c, d)
}

fn loops_intersect_or_nest(a: &[[f64; 2]], b: &[[f64; 2]]) -> bool {
    let na = a.len();
    let nb = b.len();
    for i in 0..na {
        let a0 = a[i];
        let a1 = a[(i + 1) % na];
        for j in 0..nb {
            let b0 = b[j];
            let b1 = b[(j + 1) % nb];
            if segments_intersect_any(a0, a1, b0, b1) {
                return true;
            }
        }
    }
    point_in_or_on_polygon_xy(a[0], b) || point_in_or_on_polygon_xy(b[0], a)
}

fn polygon_self_intersects(poly: &[[f64; 2]]) -> bool {
    let n = poly.len();
    for i in 0..n {
        let a = poly[i];
        let b = poly[(i + 1) % n];
        // Adjacent 180-degree collinear fold-back check (edges (a, b) and (b, next)).
        let next = poly[(i + 2) % n];
        if point_on_segment_xy(a, b, next) || point_on_segment_xy(next, a, b) {
            return true;
        }
        // Non-adjacent edges: reject proper crossings, collinear overlaps, and vertex-touching figure-8s.
        for j in (i + 2)..n {
            if i == 0 && j == n - 1 {
                continue;
            }
            let c = poly[j];
            let d = poly[(j + 1) % n];
            if segments_intersect_any(a, b, c, d) {
                return true;
            }
        }
    }
    false
}

// ============================================================================
// 6. Lossless Catalog (`/Global/DetailRevisionCatalog`, `RCDR` v1)
// ============================================================================

/// Lossless cross-release Phase 11 catalog persisted in `/Global/DetailRevisionCatalog`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct DetailRevisionCatalog {
    pub view_filters: Vec<ViewFilterSpec>,
    pub view_templates: Vec<ViewTemplateSpec>,
    pub filled_regions: Vec<FilledRegionSpec>,
    pub detail_lines: Vec<DetailLineSpec>,
    pub keynote_entries: Vec<KeynoteEntrySpec>,
    pub keynote_tags: Vec<KeynoteTagSpec>,
    pub revisions: Vec<RevisionSpec>,
    pub revision_clouds: Vec<RevisionCloudSpec>,
}

impl DetailRevisionCatalog {
    pub fn is_empty(&self) -> bool {
        self.view_filters.is_empty()
            && self.view_templates.is_empty()
            && self.filled_regions.is_empty()
            && self.detail_lines.is_empty()
            && self.keynote_entries.is_empty()
            && self.keynote_tags.is_empty()
            && self.revisions.is_empty()
            && self.revision_clouds.is_empty()
    }
}

/// Validates standalone semantic invariants of a [`DetailRevisionCatalog`] (used on both encode & decode).
pub fn validate_detail_revision_catalog(cat: &DetailRevisionCatalog) -> Result<(), WriteError> {
    if cat.view_filters.len() > MAX_VIEW_FILTERS {
        return Err(WriteError::InvalidField("view_filters", "exceeds maximum cap".to_string()));
    }
    if cat.view_templates.len() > MAX_VIEW_TEMPLATES {
        return Err(WriteError::InvalidField("view_templates", "exceeds maximum cap".to_string()));
    }
    if cat.filled_regions.len() > MAX_FILLED_REGIONS {
        return Err(WriteError::InvalidField("filled_regions", "exceeds maximum cap".to_string()));
    }
    if cat.detail_lines.len() > MAX_DETAIL_LINES {
        return Err(WriteError::InvalidField("detail_lines", "exceeds maximum cap".to_string()));
    }
    if cat.keynote_entries.len() > MAX_KEYNOTE_ENTRIES {
        return Err(WriteError::InvalidField("keynote_entries", "exceeds maximum cap".to_string()));
    }
    if cat.keynote_tags.len() > MAX_KEYNOTE_TAGS {
        return Err(WriteError::InvalidField("keynote_tags", "exceeds maximum cap".to_string()));
    }
    if cat.revisions.len() > MAX_REVISIONS {
        return Err(WriteError::InvalidField("revisions", "exceeds maximum cap".to_string()));
    }
    if cat.revision_clouds.len() > MAX_REVISION_CLOUDS {
        return Err(WriteError::InvalidField("revision_clouds", "exceeds maximum cap".to_string()));
    }

    let mut ids: BTreeSet<u32> = BTreeSet::new();
    let mut filter_ids: BTreeSet<u32> = BTreeSet::new();
    let mut filter_names: BTreeSet<&str> = BTreeSet::new();
    for f in &cat.view_filters {
        f.validate()?;
        if !ids.insert(f.id) {
            return Err(WriteError::DuplicateElementId(f.id));
        }
        if !filter_names.insert(f.name.as_str()) {
            return Err(WriteError::InvalidField("view_filter.name", format!("duplicate view filter name '{}'", f.name)));
        }
        filter_ids.insert(f.id);
    }

    let mut template_names: BTreeSet<&str> = BTreeSet::new();
    let mut assigned_views: BTreeSet<u32> = BTreeSet::new();
    for t in &cat.view_templates {
        t.validate()?;
        if !ids.insert(t.id) {
            return Err(WriteError::DuplicateElementId(t.id));
        }
        if !template_names.insert(t.name.as_str()) {
            return Err(WriteError::InvalidField("view_template.name", format!("duplicate view template name '{}'", t.name)));
        }
        for &fid in &t.filter_ids {
            if !filter_ids.contains(&fid) {
                return Err(WriteError::InvalidField(
                    "view_template.filter_ids",
                    format!("view template {} references unknown filter_id {fid}", t.id),
                ));
            }
        }
        for &vid in &t.applied_view_ids {
            if !assigned_views.insert(vid) {
                return Err(WriteError::InvalidField(
                    "view_template.applied_view_ids",
                    format!("view {vid} is assigned to multiple view templates"),
                ));
            }
        }
    }

    for fr in &cat.filled_regions {
        fr.validate()?;
        if !ids.insert(fr.id) {
            return Err(WriteError::DuplicateElementId(fr.id));
        }
    }
    for dl in &cat.detail_lines {
        dl.validate()?;
        if !ids.insert(dl.id) {
            return Err(WriteError::DuplicateElementId(dl.id));
        }
    }

    let mut keynote_map: BTreeMap<&str, Option<&str>> = BTreeMap::new();
    for ke in &cat.keynote_entries {
        ke.validate()?;
        if keynote_map.insert(ke.key.as_str(), ke.parent_key.as_deref()).is_some() {
            return Err(WriteError::InvalidField("keynote_entry.key", format!("duplicate keynote key '{}'", ke.key)));
        }
    }
    // Verify parent_key existence and acyclic keynote hierarchy in O(N) using 3-color memoization
    // (0 = unvisited, 1 = visiting, 2 = verified acyclic).
    let mut color: BTreeMap<&str, u8> = BTreeMap::new();
    let mut path: Vec<&str> = Vec::new();
    for ke in &cat.keynote_entries {
        if color.get(ke.key.as_str()).copied().unwrap_or(0) == 2 {
            continue;
        }
        path.clear();
        let mut cursor = Some(ke.key.as_str());
        while let Some(k) = cursor {
            match color.get(k).copied().unwrap_or(0) {
                2 => break,
                1 => {
                    return Err(WriteError::InvalidField(
                        "keynote_entry.parent_key",
                        format!("cycle detected in keynote hierarchy starting at '{}'", ke.key),
                    ));
                }
                _ => {
                    color.insert(k, 1);
                    path.push(k);
                    let Some(&parent) = keynote_map.get(k) else {
                        return Err(WriteError::InvalidField(
                            "keynote_entry.parent_key",
                            format!("keynote '{}' references unknown parent_key '{k}'", ke.key),
                        ));
                    };
                    cursor = parent;
                }
            }
        }
        for k in &path {
            color.insert(k, 2);
        }
    }
    for kt in &cat.keynote_tags {
        kt.validate()?;
        if !ids.insert(kt.id) {
            return Err(WriteError::DuplicateElementId(kt.id));
        }
        if !keynote_map.contains_key(kt.keynote_key.as_str()) {
            return Err(WriteError::InvalidField(
                "keynote_tag.keynote_key",
                format!("keynote tag {} references unknown keynote key '{}'", kt.id, kt.keynote_key),
            ));
        }
    }

    let mut revision_ids: BTreeSet<u32> = BTreeSet::new();
    let mut seq_nums: BTreeSet<u32> = BTreeSet::new();
    for rev in &cat.revisions {
        rev.validate()?;
        if !ids.insert(rev.id) {
            return Err(WriteError::DuplicateElementId(rev.id));
        }
        if !seq_nums.insert(rev.sequence_number) {
            return Err(WriteError::InvalidField(
                "revision.sequence_number",
                format!("duplicate revision sequence_number {}", rev.sequence_number),
            ));
        }
        revision_ids.insert(rev.id);
    }
    for rc in &cat.revision_clouds {
        rc.validate()?;
        if !ids.insert(rc.id) {
            return Err(WriteError::DuplicateElementId(rc.id));
        }
        if let Some(tid) = rc.tag_id
            && !ids.insert(tid)
        {
            return Err(WriteError::DuplicateElementId(tid));
        }
        if !revision_ids.contains(&rc.revision_id) {
            return Err(WriteError::InvalidField(
                "revision_cloud.revision_id",
                format!("revision cloud {} references unknown revision_id {}", rc.id, rc.revision_id),
            ));
        }
    }
    Ok(())
}

// ============================================================================
// 7. Binary Codec (`RCDR` v1)
// ============================================================================

fn write_u32_len(out: &mut Vec<u8>, field: &'static str, len: usize) -> Result<(), WriteError> {
    let n = u32::try_from(len).map_err(|_| WriteError::InvalidField(field, format!("count {len} exceeds u32::MAX")))?;
    out.extend_from_slice(&n.to_le_bytes());
    Ok(())
}

fn write_str(out: &mut Vec<u8>, s: &str) -> Result<(), WriteError> {
    write_u32_len(out, "rcdr.string", s.len())?;
    out.extend_from_slice(s.as_bytes());
    Ok(())
}

fn write_opt_str(out: &mut Vec<u8>, s: &Option<String>) -> Result<(), WriteError> {
    match s {
        None => {
            out.push(0);
            Ok(())
        }
        Some(v) => {
            out.push(1);
            write_str(out, v)
        }
    }
}

fn write_opt_bool(out: &mut Vec<u8>, v: Option<bool>) {
    match v {
        None => out.push(0),
        Some(b) => {
            out.push(1);
            out.push(u8::from(b));
        }
    }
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

fn write_opt_u8(out: &mut Vec<u8>, v: Option<u8>) {
    match v {
        None => out.push(0),
        Some(x) => {
            out.push(1);
            out.push(x);
        }
    }
}

fn write_opt_rgb(out: &mut Vec<u8>, v: Option<[u8; 3]>) {
    match v {
        None => out.push(0),
        Some(c) => {
            out.push(1);
            out.extend_from_slice(&c);
        }
    }
}

fn write_xy(out: &mut Vec<u8>, p: [f64; 2]) {
    out.extend_from_slice(&p[0].to_le_bytes());
    out.extend_from_slice(&p[1].to_le_bytes());
}

fn write_graphic_override(out: &mut Vec<u8>, g: &GraphicOverrideSpec) -> Result<(), WriteError> {
    write_opt_bool(out, g.visible);
    write_opt_bool(out, g.halftone);
    write_opt_u8(out, g.transparency_pct);
    write_opt_rgb(out, g.projection_line_color);
    write_opt_u8(out, g.projection_line_weight);
    write_opt_rgb(out, g.cut_line_color);
    write_opt_u8(out, g.cut_line_weight);
    write_opt_str(out, &g.surface_fill_pattern)?;
    write_opt_str(out, &g.cut_fill_pattern)?;
    Ok(())
}

/// Encodes a [`DetailRevisionCatalog`] into gzip-compressed `RCDR` v1 binary format.
pub fn encode_detail_revision_catalog(cat: &DetailRevisionCatalog) -> Result<Vec<u8>, WriteError> {
    validate_detail_revision_catalog(cat)?;
    let mut raw = Vec::with_capacity(1024);
    raw.extend_from_slice(RCDR_MAGIC);
    raw.extend_from_slice(&RCDR_VERSION.to_le_bytes());

    // 1. View Filters
    write_u32_len(&mut raw, "view_filters", cat.view_filters.len())?;
    for f in &cat.view_filters {
        raw.extend_from_slice(&f.id.to_le_bytes());
        write_str(&mut raw, &f.name)?;
        write_u32_len(&mut raw, "view_filter.categories", f.categories.len())?;
        for c in &f.categories {
            raw.extend_from_slice(&c.as_i64().to_le_bytes());
        }
        write_u32_len(&mut raw, "view_filter.rules", f.rules.len())?;
        for r in &f.rules {
            write_str(&mut raw, &r.field_name)?;
            raw.push(r.op.to_u8());
            write_str(&mut raw, &r.value)?;
        }
        raw.push(u8::from(f.match_all));
        write_graphic_override(&mut raw, &f.overrides)?;
    }

    // 2. View Templates
    write_u32_len(&mut raw, "view_templates", cat.view_templates.len())?;
    for t in &cat.view_templates {
        raw.extend_from_slice(&t.id.to_le_bytes());
        write_str(&mut raw, &t.name)?;
        raw.extend_from_slice(&t.scale.to_le_bytes());
        raw.push(t.detail_level.to_u8());
        raw.push(t.visual_style.to_u8());
        write_u32_len(&mut raw, "view_template.category_overrides", t.category_overrides.len())?;
        for co in &t.category_overrides {
            raw.extend_from_slice(&co.category.as_i64().to_le_bytes());
            write_graphic_override(&mut raw, &co.overrides)?;
        }
        write_u32_len(&mut raw, "view_template.filter_ids", t.filter_ids.len())?;
        for &fid in &t.filter_ids {
            raw.extend_from_slice(&fid.to_le_bytes());
        }
        write_u32_len(&mut raw, "view_template.applied_view_ids", t.applied_view_ids.len())?;
        for &vid in &t.applied_view_ids {
            raw.extend_from_slice(&vid.to_le_bytes());
        }
    }

    // 3. Filled & Masking Regions
    write_u32_len(&mut raw, "filled_regions", cat.filled_regions.len())?;
    for fr in &cat.filled_regions {
        raw.extend_from_slice(&fr.id.to_le_bytes());
        raw.extend_from_slice(&fr.view_id.to_le_bytes());
        write_str(&mut raw, &fr.name)?;
        raw.push(u8::from(fr.is_masking));
        raw.push(fr.pattern_kind.to_u8());
        write_str(&mut raw, &fr.pattern_name)?;
        raw.extend_from_slice(&fr.foreground_color);
        raw.push(u8::from(fr.background_opaque));
        write_u32_len(&mut raw, "filled_region.outer_loop_xy_m", fr.outer_loop_xy_m.len())?;
        for &p in &fr.outer_loop_xy_m {
            write_xy(&mut raw, p);
        }
        write_u32_len(&mut raw, "filled_region.void_loops_xy_m", fr.void_loops_xy_m.len())?;
        for vl in &fr.void_loops_xy_m {
            write_u32_len(&mut raw, "filled_region.void_loops_xy_m", vl.len())?;
            for &p in vl {
                write_xy(&mut raw, p);
            }
        }
        write_opt_u32(&mut raw, fr.partition_id);
    }

    // 4. Detail Lines
    write_u32_len(&mut raw, "detail_lines", cat.detail_lines.len())?;
    for dl in &cat.detail_lines {
        raw.extend_from_slice(&dl.id.to_le_bytes());
        raw.extend_from_slice(&dl.view_id.to_le_bytes());
        write_xy(&mut raw, dl.start_xy_m);
        write_xy(&mut raw, dl.end_xy_m);
        raw.push(dl.style.to_u8());
        write_opt_u8(&mut raw, dl.line_weight);
        write_opt_rgb(&mut raw, dl.color);
        write_opt_u32(&mut raw, dl.partition_id);
    }

    // 5. Keynote Entries
    write_u32_len(&mut raw, "keynote_entries", cat.keynote_entries.len())?;
    for ke in &cat.keynote_entries {
        write_str(&mut raw, &ke.key)?;
        write_str(&mut raw, &ke.text)?;
        write_opt_str(&mut raw, &ke.parent_key)?;
    }

    // 6. Keynote Tags
    write_u32_len(&mut raw, "keynote_tags", cat.keynote_tags.len())?;
    for kt in &cat.keynote_tags {
        raw.extend_from_slice(&kt.id.to_le_bytes());
        raw.extend_from_slice(&kt.view_id.to_le_bytes());
        write_opt_u32(&mut raw, kt.host_element_id);
        write_str(&mut raw, &kt.keynote_key)?;
        write_xy(&mut raw, kt.head_xy_m);
        match kt.leader_end_xy_m {
            None => raw.push(0),
            Some(le) => {
                raw.push(1);
                write_xy(&mut raw, le);
            }
        }
        raw.push(kt.numbering.to_u8());
        write_opt_u32(&mut raw, kt.partition_id);
    }

    // 7. Revisions
    write_u32_len(&mut raw, "revisions", cat.revisions.len())?;
    for rev in &cat.revisions {
        raw.extend_from_slice(&rev.id.to_le_bytes());
        raw.extend_from_slice(&rev.sequence_number.to_le_bytes());
        write_str(&mut raw, &rev.revision_number)?;
        write_str(&mut raw, &rev.date)?;
        write_str(&mut raw, &rev.description)?;
        write_str(&mut raw, &rev.issued_to)?;
        write_str(&mut raw, &rev.issued_by)?;
        raw.push(u8::from(rev.issued));
        raw.push(rev.number_type.to_u8());
    }

    // 8. Revision Clouds
    write_u32_len(&mut raw, "revision_clouds", cat.revision_clouds.len())?;
    for rc in &cat.revision_clouds {
        raw.extend_from_slice(&rc.id.to_le_bytes());
        raw.extend_from_slice(&rc.revision_id.to_le_bytes());
        raw.extend_from_slice(&rc.view_or_sheet_id.to_le_bytes());
        write_u32_len(&mut raw, "revision_cloud.boundary_xy_m", rc.boundary_xy_m.len())?;
        for &p in &rc.boundary_xy_m {
            write_xy(&mut raw, p);
        }
        write_opt_str(&mut raw, &rc.mark)?;
        write_opt_str(&mut raw, &rc.comments)?;
        write_opt_u32(&mut raw, rc.tag_id);
        write_opt_u32(&mut raw, rc.partition_id);
    }

    if raw.len() > MAX_DETAIL_REVISION_CATALOG_DECOMPRESSED_BYTES {
        return Err(WriteError::InvalidField(
            "detail_revision_catalog",
            format!("encoded payload {} bytes exceeds cap {MAX_DETAIL_REVISION_CATALOG_DECOMPRESSED_BYTES}", raw.len()),
        ));
    }
    gzip(&raw)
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
        let end = self.pos.checked_add(n).ok_or_else(|| WriteError::InvalidField("rcdr", "cursor overflow".to_string()))?;
        if end > self.buf.len() {
            return Err(WriteError::InvalidField("rcdr", "unexpected EOF in RCDR stream".to_string()));
        }
        let s = &self.buf[self.pos..end];
        self.pos = end;
        Ok(s)
    }

    fn u8(&mut self) -> Result<u8, WriteError> {
        Ok(self.take(1)?[0])
    }

    fn bool_strict(&mut self, field: &'static str) -> Result<bool, WriteError> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            other => Err(WriteError::InvalidField(field, format!("invalid bool tag {other}"))),
        }
    }

    fn u32(&mut self) -> Result<u32, WriteError> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn i64(&mut self) -> Result<i64, WriteError> {
        let b = self.take(8)?;
        Ok(i64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]))
    }

    fn f64(&mut self, field: &'static str) -> Result<f64, WriteError> {
        let b = self.take(8)?;
        let v = f64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]);
        if !v.is_finite() {
            return Err(WriteError::InvalidField(field, "non-finite f64 in RCDR stream".to_string()));
        }
        Ok(v)
    }

    fn xy(&mut self, field: &'static str) -> Result<[f64; 2], WriteError> {
        Ok([self.f64(field)?, self.f64(field)?])
    }

    fn count(&mut self, field: &'static str, max: usize) -> Result<usize, WriteError> {
        let n = self.u32()? as usize;
        if n > max {
            return Err(WriteError::InvalidField(field, format!("count {n} exceeds cap {max}")));
        }
        Ok(n)
    }

    fn string(&mut self, field: &'static str) -> Result<String, WriteError> {
        let len = self.count(field, MAX_STR_LEN)?;
        let bytes = self.take(len)?;
        std::str::from_utf8(bytes)
            .map(ToString::to_string)
            .map_err(|_| WriteError::InvalidField(field, "invalid UTF-8 in RCDR stream".to_string()))
    }

    fn opt_str(&mut self, field: &'static str) -> Result<Option<String>, WriteError> {
        match self.u8()? {
            0 => Ok(None),
            1 => Ok(Some(self.string(field)?)),
            other => Err(WriteError::InvalidField(field, format!("invalid Option tag {other}"))),
        }
    }

    fn opt_u32(&mut self, field: &'static str) -> Result<Option<u32>, WriteError> {
        match self.u8()? {
            0 => Ok(None),
            1 => Ok(Some(self.u32()?)),
            other => Err(WriteError::InvalidField(field, format!("invalid Option tag {other}"))),
        }
    }

    fn opt_u8(&mut self, field: &'static str) -> Result<Option<u8>, WriteError> {
        match self.u8()? {
            0 => Ok(None),
            1 => Ok(Some(self.u8()?)),
            other => Err(WriteError::InvalidField(field, format!("invalid Option tag {other}"))),
        }
    }

    fn opt_rgb(&mut self, field: &'static str) -> Result<Option<[u8; 3]>, WriteError> {
        match self.u8()? {
            0 => Ok(None),
            1 => {
                let b = self.take(3)?;
                Ok(Some([b[0], b[1], b[2]]))
            }
            other => Err(WriteError::InvalidField(field, format!("invalid Option tag {other}"))),
        }
    }

    fn opt_bool(&mut self, field: &'static str) -> Result<Option<bool>, WriteError> {
        match self.u8()? {
            0 => Ok(None),
            1 => Ok(Some(self.bool_strict(field)?)),
            other => Err(WriteError::InvalidField(field, format!("invalid Option tag {other}"))),
        }
    }

    fn graphic_override(&mut self) -> Result<GraphicOverrideSpec, WriteError> {
        Ok(GraphicOverrideSpec {
            visible: self.opt_bool("graphic_override.visible")?,
            halftone: self.opt_bool("graphic_override.halftone")?,
            transparency_pct: self.opt_u8("graphic_override.transparency_pct")?,
            projection_line_color: self.opt_rgb("graphic_override.projection_line_color")?,
            projection_line_weight: self.opt_u8("graphic_override.projection_line_weight")?,
            cut_line_color: self.opt_rgb("graphic_override.cut_line_color")?,
            cut_line_weight: self.opt_u8("graphic_override.cut_line_weight")?,
            surface_fill_pattern: self.opt_str("graphic_override.surface_fill_pattern")?,
            cut_fill_pattern: self.opt_str("graphic_override.cut_fill_pattern")?,
        })
    }
}

/// Decodes a gzip-compressed `RCDR` v1 stream back into a validated [`DetailRevisionCatalog`].
pub fn decode_detail_revision_catalog(gzipped: &[u8]) -> Result<DetailRevisionCatalog, WriteError> {
    let mut raw = Vec::new();
    let mut decoder = GzDecoder::new(gzipped).take((MAX_DETAIL_REVISION_CATALOG_DECOMPRESSED_BYTES + 1) as u64);
    decoder.read_to_end(&mut raw)?;
    if raw.len() > MAX_DETAIL_REVISION_CATALOG_DECOMPRESSED_BYTES {
        return Err(WriteError::InvalidField(
            "detail_revision_catalog",
            format!("decompressed size exceeds cap {MAX_DETAIL_REVISION_CATALOG_DECOMPRESSED_BYTES}"),
        ));
    }

    let mut cur = Cursor::new(&raw);
    let magic = cur.take(4)?;
    if magic != RCDR_MAGIC {
        return Err(WriteError::InvalidField("rcdr.magic", "invalid RCDR magic".to_string()));
    }
    let version = cur.u32()?;
    if version != RCDR_VERSION {
        return Err(WriteError::InvalidField("rcdr.version", format!("unsupported RCDR version {version}")));
    }

    // 1. View Filters
    let n_filters = cur.count("view_filters", MAX_VIEW_FILTERS)?;
    let mut view_filters = Vec::with_capacity(n_filters.min(64));
    for _ in 0..n_filters {
        let id = cur.u32()?;
        let name = cur.string("view_filter.name")?;
        let n_cats = cur.count("view_filter.categories", MAX_FILTER_CATEGORIES)?;
        let mut categories = Vec::with_capacity(n_cats.min(16));
        for _ in 0..n_cats {
            categories.push(CategoryId::from_i64(cur.i64()?));
        }
        let n_rules = cur.count("view_filter.rules", MAX_FILTER_RULES)?;
        let mut rules = Vec::with_capacity(n_rules.min(16));
        for _ in 0..n_rules {
            let field_name = cur.string("view_filter.rule.field_name")?;
            let op = ViewFilterRuleOp::from_u8(cur.u8()?)?;
            let value = cur.string("view_filter.rule.value")?;
            rules.push(ViewFilterRuleSpec { field_name, op, value });
        }
        let match_all = cur.bool_strict("view_filter.match_all")?;
        let overrides = cur.graphic_override()?;
        view_filters.push(ViewFilterSpec { id, name, categories, rules, match_all, overrides });
    }

    // 2. View Templates
    let n_templates = cur.count("view_templates", MAX_VIEW_TEMPLATES)?;
    let mut view_templates = Vec::with_capacity(n_templates.min(32));
    for _ in 0..n_templates {
        let id = cur.u32()?;
        let name = cur.string("view_template.name")?;
        let scale = cur.u32()?;
        let detail_level = DetailLevel::from_u8(cur.u8()?)?;
        let visual_style = VisualStyle::from_u8(cur.u8()?)?;
        let n_co = cur.count("view_template.category_overrides", MAX_CATEGORY_OVERRIDES)?;
        let mut category_overrides = Vec::with_capacity(n_co.min(32));
        for _ in 0..n_co {
            let category = CategoryId::from_i64(cur.i64()?);
            let overrides = cur.graphic_override()?;
            category_overrides.push(CategoryGraphicOverrideSpec { category, overrides });
        }
        let n_fids = cur.count("view_template.filter_ids", MAX_TEMPLATE_FILTERS)?;
        let mut filter_ids = Vec::with_capacity(n_fids.min(32));
        for _ in 0..n_fids {
            filter_ids.push(cur.u32()?);
        }
        let n_vids = cur.count("view_template.applied_view_ids", MAX_TEMPLATE_VIEWS)?;
        let mut applied_view_ids = Vec::with_capacity(n_vids.min(64));
        for _ in 0..n_vids {
            applied_view_ids.push(cur.u32()?);
        }
        view_templates.push(ViewTemplateSpec {
            id,
            name,
            scale,
            detail_level,
            visual_style,
            category_overrides,
            filter_ids,
            applied_view_ids,
        });
    }

    // 3. Filled & Masking Regions
    let n_fr = cur.count("filled_regions", MAX_FILLED_REGIONS)?;
    let mut filled_regions = Vec::with_capacity(n_fr.min(64));
    for _ in 0..n_fr {
        let id = cur.u32()?;
        let view_id = cur.u32()?;
        let name = cur.string("filled_region.name")?;
        let is_masking = cur.bool_strict("filled_region.is_masking")?;
        let pattern_kind = FillPatternKind::from_u8(cur.u8()?)?;
        let pattern_name = cur.string("filled_region.pattern_name")?;
        let fg = cur.take(3)?;
        let foreground_color = [fg[0], fg[1], fg[2]];
        let background_opaque = cur.bool_strict("filled_region.background_opaque")?;
        let n_outer = cur.count("filled_region.outer_loop_xy_m", MAX_LOOP_PTS)?;
        let mut outer_loop_xy_m = Vec::with_capacity(n_outer.min(64));
        for _ in 0..n_outer {
            outer_loop_xy_m.push(cur.xy("filled_region.outer_loop_xy_m")?);
        }
        let n_voids = cur.count("filled_region.void_loops_xy_m", MAX_VOID_LOOPS)?;
        let mut void_loops_xy_m = Vec::with_capacity(n_voids.min(16));
        for _ in 0..n_voids {
            let n_vp = cur.count("filled_region.void_loops_xy_m", MAX_LOOP_PTS)?;
            let mut vl = Vec::with_capacity(n_vp.min(64));
            for _ in 0..n_vp {
                vl.push(cur.xy("filled_region.void_loops_xy_m")?);
            }
            void_loops_xy_m.push(vl);
        }
        let partition_id = cur.opt_u32("filled_region.partition_id")?;
        filled_regions.push(FilledRegionSpec {
            id,
            view_id,
            name,
            is_masking,
            pattern_kind,
            pattern_name,
            foreground_color,
            background_opaque,
            outer_loop_xy_m,
            void_loops_xy_m,
            partition_id,
        });
    }

    // 4. Detail Lines
    let n_dl = cur.count("detail_lines", MAX_DETAIL_LINES)?;
    let mut detail_lines = Vec::with_capacity(n_dl.min(128));
    for _ in 0..n_dl {
        let id = cur.u32()?;
        let view_id = cur.u32()?;
        let start_xy_m = cur.xy("detail_line.start_xy_m")?;
        let end_xy_m = cur.xy("detail_line.end_xy_m")?;
        let style = DetailLineStyle::from_u8(cur.u8()?)?;
        let line_weight = cur.opt_u8("detail_line.line_weight")?;
        let color = cur.opt_rgb("detail_line.color")?;
        let partition_id = cur.opt_u32("detail_line.partition_id")?;
        detail_lines.push(DetailLineSpec { id, view_id, start_xy_m, end_xy_m, style, line_weight, color, partition_id });
    }

    // 5. Keynote Entries
    let n_ke = cur.count("keynote_entries", MAX_KEYNOTE_ENTRIES)?;
    let mut keynote_entries = Vec::with_capacity(n_ke.min(128));
    for _ in 0..n_ke {
        let key = cur.string("keynote_entry.key")?;
        let text = cur.string("keynote_entry.text")?;
        let parent_key = cur.opt_str("keynote_entry.parent_key")?;
        keynote_entries.push(KeynoteEntrySpec { key, text, parent_key });
    }

    // 6. Keynote Tags
    let n_kt = cur.count("keynote_tags", MAX_KEYNOTE_TAGS)?;
    let mut keynote_tags = Vec::with_capacity(n_kt.min(128));
    for _ in 0..n_kt {
        let id = cur.u32()?;
        let view_id = cur.u32()?;
        let host_element_id = cur.opt_u32("keynote_tag.host_element_id")?;
        let keynote_key = cur.string("keynote_tag.keynote_key")?;
        let head_xy_m = cur.xy("keynote_tag.head_xy_m")?;
        let leader_end_xy_m = match cur.u8()? {
            0 => None,
            1 => Some(cur.xy("keynote_tag.leader_end_xy_m")?),
            other => return Err(WriteError::InvalidField("keynote_tag.leader_end_xy_m", format!("invalid Option tag {other}"))),
        };
        let numbering = KeynoteNumbering::from_u8(cur.u8()?)?;
        let partition_id = cur.opt_u32("keynote_tag.partition_id")?;
        keynote_tags.push(KeynoteTagSpec {
            id,
            view_id,
            host_element_id,
            keynote_key,
            head_xy_m,
            leader_end_xy_m,
            numbering,
            partition_id,
        });
    }

    // 7. Revisions
    let n_rev = cur.count("revisions", MAX_REVISIONS)?;
    let mut revisions = Vec::with_capacity(n_rev.min(32));
    for _ in 0..n_rev {
        let id = cur.u32()?;
        let sequence_number = cur.u32()?;
        let revision_number = cur.string("revision.revision_number")?;
        let date = cur.string("revision.date")?;
        let description = cur.string("revision.description")?;
        let issued_to = cur.string("revision.issued_to")?;
        let issued_by = cur.string("revision.issued_by")?;
        let issued = cur.bool_strict("revision.issued")?;
        let number_type = RevisionNumberType::from_u8(cur.u8()?)?;
        revisions.push(RevisionSpec { id, sequence_number, revision_number, date, description, issued_to, issued_by, issued, number_type });
    }

    // 8. Revision Clouds
    let n_rc = cur.count("revision_clouds", MAX_REVISION_CLOUDS)?;
    let mut revision_clouds = Vec::with_capacity(n_rc.min(64));
    for _ in 0..n_rc {
        let id = cur.u32()?;
        let revision_id = cur.u32()?;
        let view_or_sheet_id = cur.u32()?;
        let n_b = cur.count("revision_cloud.boundary_xy_m", MAX_LOOP_PTS)?;
        let mut boundary_xy_m = Vec::with_capacity(n_b.min(64));
        for _ in 0..n_b {
            boundary_xy_m.push(cur.xy("revision_cloud.boundary_xy_m")?);
        }
        let mark = cur.opt_str("revision_cloud.mark")?;
        let comments = cur.opt_str("revision_cloud.comments")?;
        let tag_id = cur.opt_u32("revision_cloud.tag_id")?;
        let partition_id = cur.opt_u32("revision_cloud.partition_id")?;
        revision_clouds.push(RevisionCloudSpec { id, revision_id, view_or_sheet_id, boundary_xy_m, mark, comments, tag_id, partition_id });
    }

    if cur.pos != raw.len() {
        return Err(WriteError::InvalidField("rcdr", format!("unexpected {} trailing bytes in RCDR stream", raw.len() - cur.pos)));
    }

    let catalog = DetailRevisionCatalog {
        view_filters,
        view_templates,
        filled_regions,
        detail_lines,
        keynote_entries,
        keynote_tags,
        revisions,
        revision_clouds,
    };
    validate_detail_revision_catalog(&catalog)?;
    Ok(catalog)
}

// ============================================================================
// 8. `RvtWriter` Phase 11 Builders, Live Evaluators & Cross-Phase Validation
// ============================================================================

impl RvtWriter {
    pub fn add_view_filter(&mut self, filter: ViewFilterSpec) -> &mut Self {
        self.view_filters.push(filter);
        self
    }

    pub fn add_view_template(&mut self, template: ViewTemplateSpec) -> &mut Self {
        self.view_templates.push(template);
        self
    }

    pub fn add_filled_region(&mut self, region: FilledRegionSpec) -> &mut Self {
        self.filled_regions.push(region);
        self
    }

    pub fn add_detail_line(&mut self, line: DetailLineSpec) -> &mut Self {
        self.detail_lines.push(line);
        self
    }

    pub fn add_keynote_entry(&mut self, entry: KeynoteEntrySpec) -> &mut Self {
        self.keynote_entries.push(entry);
        self
    }

    pub fn add_keynote_tag(&mut self, tag: KeynoteTagSpec) -> &mut Self {
        self.keynote_tags.push(tag);
        self
    }

    pub fn add_revision(&mut self, rev: RevisionSpec) -> &mut Self {
        self.revisions.push(rev);
        self
    }

    pub fn add_revision_cloud(&mut self, cloud: RevisionCloudSpec) -> &mut Self {
        self.revision_clouds.push(cloud);
        self
    }

    /// Returns the Phase 11 lossless catalog if any Phase 11 items exist.
    pub fn detail_revision_catalog(&self) -> Option<DetailRevisionCatalog> {
        let cat = DetailRevisionCatalog {
            view_filters: self.view_filters.clone(),
            view_templates: self.view_templates.clone(),
            filled_regions: self.filled_regions.clone(),
            detail_lines: self.detail_lines.clone(),
            keynote_entries: self.keynote_entries.clone(),
            keynote_tags: self.keynote_tags.clone(),
            revisions: self.revisions.clone(),
            revision_clouds: self.revision_clouds.clone(),
        };
        if cat.is_empty() { None } else { Some(cat) }
    }

    /// Resolves effective Visibility/Graphics overrides for `element_id` inside `view_id`,
    /// applying the view's assigned [`ViewTemplateSpec`] category overrides and ordered [`ViewFilterSpec`] rules.
    pub fn resolve_element_graphics_in_view(&self, view_id: u32, element_id: u32) -> Result<EffectiveElementGraphics, WriteError> {
        if !self.views.iter().any(|v| v.id == view_id) {
            return Err(WriteError::InvalidField("view_id", format!("unknown view_id {view_id}")));
        }
        let elem_cat = self
            .find_model_element_category(element_id)
            .ok_or_else(|| WriteError::InvalidField("element_id", format!("unknown model element_id {element_id}")))?;

        let template = self.view_templates.iter().find(|t| t.applied_view_ids.contains(&view_id));
        let Some(tmpl) = template else {
            return Ok(EffectiveElementGraphics {
                view_id,
                element_id,
                template_id: None,
                detail_level: None,
                visual_style: None,
                overrides: GraphicOverrideSpec::base_effective(),
                matched_filter_ids: Vec::new(),
            });
        };

        let mut eff = GraphicOverrideSpec::base_effective();
        if let Some(co) = tmpl.category_overrides.iter().find(|c| c.category == elem_cat) {
            eff.merge_from(&co.overrides);
        }

        // Build field lookup map for this element (Category + ParameterEntry values).
        let mut fields: BTreeMap<String, String> = BTreeMap::new();
        fields.insert("Category".to_string(), format!("{elem_cat:?}"));
        fields.insert("ElementId".to_string(), element_id.to_string());
        for p in &self.parameters {
            if p.element_id == element_id {
                let val_str = match &p.value {
                    ParameterValue::Text(s) => s.clone(),
                    ParameterValue::Integer(i) => i.to_string(),
                    ParameterValue::Number(n)
                    | ParameterValue::LengthMeters(n)
                    | ParameterValue::AreaSqMeters(n)
                    | ParameterValue::VolumeCuMeters(n) => {
                        format!("{n}")
                    }
                    ParameterValue::YesNo(b) => {
                        if *b {
                            "Yes".to_string()
                        } else {
                            "No".to_string()
                        }
                    }
                    ParameterValue::ElementRef(id) => id.to_string(),
                };
                fields.insert(p.name.clone(), val_str);
            }
        }

        let filter_map: BTreeMap<u32, &ViewFilterSpec> = self.view_filters.iter().map(|f| (f.id, f)).collect();
        // Revit evaluates filters top-down; the highest-priority (earliest) filter wins on conflicts,
        // so we fold from lowest-priority (reverse) to highest-priority (front).
        let mut matched_filter_ids = Vec::new();
        for &fid in tmpl.filter_ids.iter().rev() {
            if let Some(flt) = filter_map.get(&fid)
                && flt.categories.contains(&elem_cat)
            {
                let hit = if flt.match_all {
                    flt.rules.iter().all(|r| r.op.matches(fields.get(&r.field_name).map(String::as_str), &r.value))
                } else {
                    flt.rules.iter().any(|r| r.op.matches(fields.get(&r.field_name).map(String::as_str), &r.value))
                };
                if hit {
                    eff.merge_from(&flt.overrides);
                    matched_filter_ids.push(fid);
                }
            }
        }
        matched_filter_ids.reverse();

        Ok(EffectiveElementGraphics {
            view_id,
            element_id,
            template_id: Some(tmpl.id),
            detail_level: Some(tmpl.detail_level),
            visual_style: Some(tmpl.visual_style),
            overrides: eff,
            matched_filter_ids,
        })
    }

    fn find_model_element_category(&self, element_id: u32) -> Option<CategoryId> {
        if let Some(e) = self.elements.iter().find(|e| e.id == element_id && e.placed) {
            return Some(e.category);
        }
        if let Some(p) = self.placed_family_geometries.iter().find(|p| p.id == element_id) {
            return self.family_geometry_symbols.iter().find(|s| s.symbol_id == p.symbol_id).map(|s| s.category);
        }
        if let Some(d) = self.direct_geometry_elements.iter().find(|d| d.id == element_id) {
            return Some(d.category);
        }
        if self.rebars.iter().any(|r| r.id == element_id) {
            return Some(CategoryId::Rebar);
        }
        if self.toposurfaces.iter().any(|t| t.id == element_id) {
            return Some(CategoryId::Topography);
        }
        if self.building_pads.iter().any(|p| p.id == element_id) {
            return Some(CategoryId::BuildingPad);
        }
        if self.rvt_links.iter().any(|l| l.id == element_id) {
            return Some(CategoryId::RvtLink);
        }
        None
    }

    /// Generates the live Revision Schedule for `sheet_id`, collecting all revisions referenced by
    /// clouds placed directly on `sheet_id` or on any view placed on `sheet_id` via `viewports`,
    /// sorted ascending by `sequence_number`.
    pub fn sheet_revision_schedule(&self, sheet_id: u32) -> Result<SheetRevisionSchedule, WriteError> {
        let sheet = self
            .sheets
            .iter()
            .find(|s| s.id == sheet_id)
            .ok_or_else(|| WriteError::InvalidField("sheet_id", format!("unknown sheet_id {sheet_id}")))?;

        let mut target_ids: BTreeSet<u32> = BTreeSet::new();
        target_ids.insert(sheet_id);
        for vp in &sheet.viewports {
            target_ids.insert(vp.view_id);
        }

        let mut counts_by_rev: BTreeMap<u32, usize> = BTreeMap::new();
        for rc in &self.revision_clouds {
            if target_ids.contains(&rc.view_or_sheet_id) {
                *counts_by_rev.entry(rc.revision_id).or_insert(0) += 1;
            }
        }

        let rev_map: BTreeMap<u32, &RevisionSpec> = self.revisions.iter().map(|r| (r.id, r)).collect();
        let mut rows: Vec<SheetRevisionRow> = Vec::new();
        for (rev_id, cloud_count) in counts_by_rev {
            let Some(rev) = rev_map.get(&rev_id) else {
                return Err(WriteError::InvalidField("revision_cloud.revision_id", format!("unknown revision_id {rev_id}")));
            };
            rows.push(SheetRevisionRow {
                sequence_number: rev.sequence_number,
                revision_number: rev.revision_number.clone(),
                date: rev.date.clone(),
                description: rev.description.clone(),
                issued_to: rev.issued_to.clone(),
                issued_by: rev.issued_by.clone(),
                issued: rev.issued,
                cloud_count,
            });
        }
        rows.sort_by_key(|r| r.sequence_number);

        Ok(SheetRevisionSchedule { sheet_id, sheet_number: sheet.sheet_number.clone(), sheet_name: sheet.sheet_name.clone(), rows })
    }

    pub(crate) fn validate_phase11(&self, ids: &mut BTreeSet<u32>) -> Result<(), WriteError> {
        if let Some(cat) = self.detail_revision_catalog() {
            validate_detail_revision_catalog(&cat)?;
        } else {
            return Ok(());
        }

        let view_ids: BTreeSet<u32> = self.views.iter().map(|v| v.id).collect();
        let sheet_ids: BTreeSet<u32> = self.sheets.iter().map(|s| s.id).collect();

        for f in &self.view_filters {
            if !ids.insert(f.id) {
                return Err(WriteError::DuplicateElementId(f.id));
            }
        }
        for t in &self.view_templates {
            if !ids.insert(t.id) {
                return Err(WriteError::DuplicateElementId(t.id));
            }
            for &vid in &t.applied_view_ids {
                if !view_ids.contains(&vid) {
                    return Err(WriteError::InvalidField(
                        "view_template.applied_view_ids",
                        format!("view template {} references unknown view_id {vid}", t.id),
                    ));
                }
            }
        }
        for fr in &self.filled_regions {
            if !ids.insert(fr.id) {
                return Err(WriteError::DuplicateElementId(fr.id));
            }
            if !view_ids.contains(&fr.view_id) {
                return Err(WriteError::InvalidField(
                    "filled_region.view_id",
                    format!("filled region {} references unknown view_id {}", fr.id, fr.view_id),
                ));
            }
        }
        for dl in &self.detail_lines {
            if !ids.insert(dl.id) {
                return Err(WriteError::DuplicateElementId(dl.id));
            }
            if !view_ids.contains(&dl.view_id) {
                return Err(WriteError::InvalidField(
                    "detail_line.view_id",
                    format!("detail line {} references unknown view_id {}", dl.id, dl.view_id),
                ));
            }
        }
        for kt in &self.keynote_tags {
            if !ids.insert(kt.id) {
                return Err(WriteError::DuplicateElementId(kt.id));
            }
            if !view_ids.contains(&kt.view_id) {
                return Err(WriteError::InvalidField(
                    "keynote_tag.view_id",
                    format!("keynote tag {} references unknown view_id {}", kt.id, kt.view_id),
                ));
            }
            if let Some(hid) = kt.host_element_id
                && self.find_model_element_category(hid).is_none()
            {
                return Err(WriteError::InvalidField(
                    "keynote_tag.host_element_id",
                    format!("keynote tag {} references unknown host_element_id {hid}", kt.id),
                ));
            }
        }
        for rev in &self.revisions {
            if !ids.insert(rev.id) {
                return Err(WriteError::DuplicateElementId(rev.id));
            }
        }
        for rc in &self.revision_clouds {
            if !ids.insert(rc.id) {
                return Err(WriteError::DuplicateElementId(rc.id));
            }
            if let Some(tid) = rc.tag_id
                && !ids.insert(tid)
            {
                return Err(WriteError::DuplicateElementId(tid));
            }
            if !view_ids.contains(&rc.view_or_sheet_id) && !sheet_ids.contains(&rc.view_or_sheet_id) {
                return Err(WriteError::InvalidField(
                    "revision_cloud.view_or_sheet_id",
                    format!("revision cloud {} references unknown view/sheet id {}", rc.id, rc.view_or_sheet_id),
                ));
            }
        }
        Ok(())
    }
}
