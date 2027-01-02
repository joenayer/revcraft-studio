//! Phase 18 — Parametric Construction Sheet Composition, Multi-Viewport Titleblock Layout,
//! Live ISO 128 Multi-Viewport Vector SVG 1.1 Export, and Live Drawing Register / Sheet Index
//! Schedule (with partial-viewport deletion reconciliation & 1-step Undo/Redo).

use axum::{
    Json,
    extract::{Path, State},
    http::{HeaderMap, StatusCode, header},
    response::IntoResponse,
};
use revcraft_cloud_workshare::Role;
use revcraft_rvt_writer::{
    CategoryId, ElementPhaseSpec, ElementSpec, SheetSpec, SymbolNameSpec, ViewDiscipline, ViewKind, ViewSpec, ViewportPlacementSpec,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fmt::Write as _;

use crate::{
    DEFAULT_PHASE_ID, MAX_STUDIO_ELEMENTS, StudioCommand, StudioState, ensure_workset_not_locked_by_other,
    phase5::{StudioElementMetadata, StudioSheetRecord, StudioViewportRecord, default_type_id_for_category},
    require_studio_role,
};

pub const MAX_STUDIO_SHEETS: usize = 64;
const MAX_TOTAL_SHEET_RECORDS: usize = MAX_STUDIO_SHEETS * 4;
pub const MAX_VIEWPORTS_PER_SHEET: usize = 8;
const MIN_SHEET_DIM_MM: f64 = 200.0;
const MAX_SHEET_DIM_MM: f64 = 2000.0;
pub(crate) const MIN_VIEWPORT_SIZE_MM: f64 = 40.0;
pub(crate) const SHEET_MARGIN_MM: f64 = 15.0;
const TITLEBLOCK_WIDTH_MM: f64 = 110.0;
const AUTO_TILE_GUTTER_MM: f64 = 12.0;
pub(crate) const MAX_VIEW_SCALE: u32 = 5000;
const MAX_SHEET_NUM_LEN: usize = 32;
pub(crate) const MAX_LABEL_LEN: usize = 64;
const OVERLAP_EPS_MM: f64 = 1e-3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SheetPaperSize {
    #[default]
    #[serde(alias = "ISO_A1", alias = "IsoA1", alias = "A1", alias = "a1")]
    IsoA1,
    #[serde(alias = "ISO_A3", alias = "IsoA3", alias = "A3", alias = "a3")]
    IsoA3,
    #[serde(alias = "ARCH_D", alias = "ArchD", alias = "arch-d")]
    ArchD,
    #[serde(alias = "ARCH_E", alias = "ArchE", alias = "arch-e")]
    ArchE,
    #[serde(alias = "ANSI_D", alias = "AnsiD", alias = "ansi-d")]
    AnsiD,
    #[serde(alias = "CUSTOM", alias = "Custom")]
    Custom,
}

impl SheetPaperSize {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::IsoA1 => "iso_a1",
            Self::IsoA3 => "iso_a3",
            Self::ArchD => "arch_d",
            Self::ArchE => "arch_e",
            Self::AnsiD => "ansi_d",
            Self::Custom => "custom",
        }
    }

    pub fn preset_dims_mm(self) -> Option<(f64, f64)> {
        match self {
            Self::IsoA1 => Some((841.0, 594.0)),
            Self::IsoA3 => Some((420.0, 297.0)),
            Self::ArchD => Some((914.4, 609.6)),
            Self::ArchE => Some((1219.2, 914.4)),
            Self::AnsiD => Some((863.6, 558.8)),
            Self::Custom => None,
        }
    }

    pub fn default_titleblock(self) -> &'static str {
        match self {
            Self::IsoA1 => "RevCraft ISO-A1 Titleblock",
            Self::IsoA3 => "RevCraft ISO-A3 Titleblock",
            Self::ArchD => "RevCraft ARCH-D Titleblock",
            Self::ArchE => "RevCraft ARCH-E Titleblock",
            Self::AnsiD => "RevCraft ANSI-D Titleblock",
            Self::Custom => "RevCraft Custom Titleblock",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SheetDiscipline {
    #[default]
    #[serde(alias = "Architectural", alias = "ARCHITECTURAL", alias = "arch")]
    Architectural,
    #[serde(alias = "Structural", alias = "STRUCTURAL", alias = "struct")]
    Structural,
    #[serde(alias = "Mechanical", alias = "MECHANICAL", alias = "mech")]
    Mechanical,
    #[serde(alias = "Electrical", alias = "ELECTRICAL", alias = "elec")]
    Electrical,
    #[serde(alias = "Plumbing", alias = "PLUMBING")]
    Plumbing,
    #[serde(alias = "Coordination", alias = "COORDINATION")]
    Coordination,
}

impl SheetDiscipline {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Architectural => "architectural",
            Self::Structural => "structural",
            Self::Mechanical => "mechanical",
            Self::Electrical => "electrical",
            Self::Plumbing => "plumbing",
            Self::Coordination => "coordination",
        }
    }

    pub fn to_view_discipline(self) -> ViewDiscipline {
        match self {
            Self::Architectural => ViewDiscipline::Architectural,
            Self::Structural => ViewDiscipline::Structural,
            Self::Mechanical => ViewDiscipline::Mechanical,
            Self::Electrical => ViewDiscipline::Electrical,
            Self::Plumbing => ViewDiscipline::Plumbing,
            Self::Coordination => ViewDiscipline::Coordination,
        }
    }

    pub fn workset(self) -> &'static str {
        match self {
            Self::Architectural => "Architecture",
            Self::Structural => "Structure",
            Self::Mechanical | Self::Electrical | Self::Plumbing => "MEP",
            Self::Coordination => "Shared",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SheetViewKind {
    #[serde(alias = "FloorPlan", alias = "FLOOR_PLAN", alias = "plan")]
    FloorPlan,
    #[serde(alias = "ReflectedCeilingPlan", alias = "RCP", alias = "rcp")]
    ReflectedCeilingPlan,
    #[serde(alias = "Section", alias = "SECTION")]
    Section,
    #[serde(alias = "Elevation", alias = "ELEVATION")]
    Elevation,
    #[serde(alias = "ThreeD", alias = "3d", alias = "3D", alias = "isometric")]
    ThreeD,
    #[serde(alias = "Drafting", alias = "DRAFTING")]
    Drafting,
}

impl SheetViewKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::FloorPlan => "floor_plan",
            Self::ReflectedCeilingPlan => "reflected_ceiling_plan",
            Self::Section => "section",
            Self::Elevation => "elevation",
            Self::ThreeD => "three_d",
            Self::Drafting => "drafting",
        }
    }

    pub fn to_view_kind(self) -> ViewKind {
        match self {
            Self::FloorPlan => ViewKind::FloorPlan,
            Self::ReflectedCeilingPlan => ViewKind::ReflectedCeilingPlan,
            Self::Section => ViewKind::Section,
            Self::Elevation => ViewKind::Elevation,
            Self::ThreeD => ViewKind::ThreeD,
            Self::Drafting => ViewKind::Drafting,
        }
    }

    pub fn requires_level(self) -> bool {
        matches!(self, Self::FloorPlan | Self::ReflectedCeilingPlan)
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateViewportInput {
    pub view_name: String,
    pub kind: SheetViewKind,
    #[serde(default)]
    pub scale: Option<u32>,
    #[serde(default)]
    pub level_id: Option<u32>,
    #[serde(default)]
    pub detail_number: Option<String>,
    #[serde(default)]
    pub title_on_sheet: Option<String>,
    #[serde(default)]
    pub box_mm: Option<[f64; 4]>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateSheetRequest {
    pub sheet_number: String,
    pub sheet_name: String,
    #[serde(default)]
    pub paper_size: Option<SheetPaperSize>,
    #[serde(default)]
    pub width_mm: Option<f64>,
    #[serde(default)]
    pub height_mm: Option<f64>,
    #[serde(default)]
    pub title_block_name: Option<String>,
    #[serde(default)]
    pub discipline: Option<SheetDiscipline>,
    #[serde(default)]
    pub revision: Option<String>,
    #[serde(default)]
    pub drawn_by: Option<String>,
    pub viewports: Vec<CreateViewportInput>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SheetViewportDto {
    pub viewport_id: u32,
    pub view_id: u32,
    pub detail_number: String,
    pub view_name: String,
    pub title_on_sheet: String,
    pub kind: String,
    pub scale: u32,
    pub level_id: Option<u32>,
    pub box_mm: [f64; 4],
    pub crop_active: bool,
    pub crop_box_m: Option<[f64; 4]>,
    pub cut_plane_m: Option<f64>,
    pub view_depth_m: f64,
    pub show_hidden_lines: bool,
    pub poche_cut_fill: bool,
    pub display_style: String,
    pub active: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SheetScheduleRowDto {
    pub id: u32,
    pub sheet_element_id: u32,
    pub sheet_number: String,
    pub sheet_name: String,
    pub paper_size: String,
    pub width_mm: f64,
    pub height_mm: f64,
    pub title_block_name: String,
    pub discipline: String,
    pub revision: String,
    pub drawn_by: String,
    pub viewport_count: usize,
    pub active_viewports: usize,
    pub dimension_chain_count: usize,
    pub annotation_count: usize,
    pub sheet_coverage_pct: f64,
    pub viewports: Vec<SheetViewportDto>,
    pub active: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioSheetCreateResponse {
    pub sheet: SheetScheduleRowDto,
    pub view_ids: Vec<u32>,
    pub viewport_ids: Vec<u32>,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioSheetScheduleResponse {
    pub sheets: Vec<SheetScheduleRowDto>,
    pub total_sheets: usize,
    pub active_sheets: usize,
    pub active_viewports: usize,
}

pub(crate) fn round2(v: f64) -> f64 {
    let r = (v * 100.0).round() / 100.0;
    if r == 0.0 { 0.0 } else { r }
}

fn validate_text(field: &str, raw: &str, max_len: usize) -> Result<String, (StatusCode, String)> {
    let s = raw.trim();
    if s.is_empty() || s.chars().count() > max_len || s.chars().any(|c| c.is_control()) {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must be 1..={max_len} printable non-control characters")));
    }
    Ok(s.to_string())
}

pub(crate) fn xml_escape(s: &str) -> String {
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

pub(crate) fn drawable_area_mm(width_mm: f64, height_mm: f64) -> (f64, f64, f64, f64) {
    let x0 = SHEET_MARGIN_MM;
    let y0 = SHEET_MARGIN_MM;
    let x1 = (width_mm - SHEET_MARGIN_MM - TITLEBLOCK_WIDTH_MM).max(x0 + MIN_VIEWPORT_SIZE_MM);
    let y1 = (height_mm - SHEET_MARGIN_MM).max(y0 + MIN_VIEWPORT_SIZE_MM);
    (x0, y0, x1, y1)
}

fn auto_tile_boxes(count: usize, width_mm: f64, height_mm: f64) -> Result<Vec<[f64; 4]>, (StatusCode, String)> {
    if !(1..=MAX_VIEWPORTS_PER_SHEET).contains(&count) {
        return Err((StatusCode::BAD_REQUEST, format!("viewports must contain 1..={MAX_VIEWPORTS_PER_SHEET} items")));
    }
    let (x0, y0, x1, y1) = drawable_area_mm(width_mm, height_mm);
    let draw_w = x1 - x0;
    let draw_h = y1 - y0;
    let (cols, rows) = match count {
        1 => (1usize, 1usize),
        2 => (2, 1),
        3 | 4 => (2, 2),
        5 | 6 => (3, 2),
        _ => (4, 2),
    };
    let cell_w = (draw_w - AUTO_TILE_GUTTER_MM * (cols.saturating_sub(1) as f64)) / (cols as f64);
    let cell_h = (draw_h - AUTO_TILE_GUTTER_MM * (rows.saturating_sub(1) as f64)) / (rows as f64);
    if cell_w < MIN_VIEWPORT_SIZE_MM || cell_h < MIN_VIEWPORT_SIZE_MM {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("sheet {width_mm:.1}x{height_mm:.1} mm is too small to auto-tile {count} viewports"),
        ));
    }
    let mut boxes = Vec::with_capacity(count);
    for idx in 0..count {
        let c = idx % cols;
        let r = idx / cols;
        let bx = x0 + (c as f64) * (cell_w + AUTO_TILE_GUTTER_MM);
        let by = y0 + (r as f64) * (cell_h + AUTO_TILE_GUTTER_MM);
        let bx_r = round2(bx);
        let by_r = round2(by);
        let max_w = ((x1 - bx_r) * 100.0).floor() / 100.0;
        let max_h = ((y1 - by_r) * 100.0).floor() / 100.0;
        let bw_r = round2(cell_w).min(max_w);
        let bh_r = round2(cell_h).min(max_h);
        if bw_r < MIN_VIEWPORT_SIZE_MM || bh_r < MIN_VIEWPORT_SIZE_MM {
            return Err((
                StatusCode::BAD_REQUEST,
                format!("sheet {width_mm:.1}x{height_mm:.1} mm is too small to auto-tile {count} viewports"),
            ));
        }
        boxes.push([bx_r, by_r, bw_r, bh_r]);
    }
    Ok(boxes)
}

pub(crate) fn rects_overlap_mm(a: [f64; 4], b: [f64; 4]) -> bool {
    boxes_overlap(a, b)
}

fn boxes_overlap(a: [f64; 4], b: [f64; 4]) -> bool {
    let ax1 = a[0] + a[2];
    let ay1 = a[1] + a[3];
    let bx1 = b[0] + b[2];
    let by1 = b[1] + b[3];
    a[0] + OVERLAP_EPS_MM < bx1 && b[0] + OVERLAP_EPS_MM < ax1 && a[1] + OVERLAP_EPS_MM < by1 && b[1] + OVERLAP_EPS_MM < ay1
}

pub(crate) fn build_sheet_schedule_row(rec: &StudioSheetRecord, active_ids: &BTreeSet<u32>) -> SheetScheduleRowDto {
    let sheet_active = active_ids.contains(&rec.sheet_element_id);
    let (x0, y0, x1, y1) = drawable_area_mm(rec.width_mm, rec.height_mm);
    let draw_area = ((x1 - x0) * (y1 - y0)).max(1.0);
    let mut active_viewports = 0usize;
    let mut covered_area = 0.0_f64;
    let mut vps = Vec::with_capacity(rec.viewports.len());
    for vp in &rec.viewports {
        let vp_active = sheet_active && active_ids.contains(&vp.viewport_id);
        if vp_active {
            active_viewports += 1;
            covered_area += vp.box_mm[2] * vp.box_mm[3];
        }
        vps.push(SheetViewportDto {
            viewport_id: vp.viewport_id,
            view_id: vp.view_id,
            detail_number: vp.detail_number.clone(),
            view_name: vp.view_name.clone(),
            title_on_sheet: vp.title_on_sheet.clone(),
            kind: vp.kind.clone(),
            scale: vp.scale,
            level_id: vp.level_id,
            box_mm: vp.box_mm,
            crop_active: vp.crop_active,
            crop_box_m: vp.crop_box_m,
            cut_plane_m: vp.cut_plane_m,
            view_depth_m: vp.view_depth_m,
            show_hidden_lines: vp.show_hidden_lines,
            poche_cut_fill: vp.poche_cut_fill,
            display_style: vp.display_style.clone(),
            active: vp_active,
        });
    }
    let coverage_pct = ((covered_area / draw_area) * 100.0).min(100.0);
    SheetScheduleRowDto {
        id: rec.id,
        sheet_element_id: rec.sheet_element_id,
        sheet_number: rec.sheet_number.clone(),
        sheet_name: rec.sheet_name.clone(),
        paper_size: rec.paper_size.clone(),
        width_mm: round2(rec.width_mm),
        height_mm: round2(rec.height_mm),
        title_block_name: rec.title_block_name.clone(),
        discipline: rec.discipline.clone(),
        revision: rec.revision.clone(),
        drawn_by: rec.drawn_by.clone(),
        viewport_count: rec.viewports.len(),
        active_viewports,
        dimension_chain_count: rec.dimension_chains.len(),
        annotation_count: rec.annotations.len(),
        sheet_coverage_pct: round2(coverage_pct),
        viewports: vps,
        active: sheet_active,
    }
}

/// `POST /api/studio/sheets` (`Editor+`) — atomically authors a construction drawing sheet
/// (`SheetSpec`) with 1..=8 backing `ViewSpec` viewports, non-overlapping titleblock layout
/// validation, discipline workset lease enforcement, and 1-step Undo/Redo.
pub(crate) async fn create_studio_sheet(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateSheetRequest>,
) -> Result<(StatusCode, Json<StudioSheetCreateResponse>), (StatusCode, String)> {
    let principal = require_studio_role(&state, &headers, Role::Editor)?;
    let resp = create_studio_sheet_inner(&state, &principal.user, req).await?;
    Ok((StatusCode::CREATED, Json(resp)))
}

pub(crate) fn deduplicate_view_name(
    w: &revcraft_rvt_writer::RvtWriter,
    requested: &str,
    sheet_number: &str,
    detail_number: &str,
) -> String {
    let base = requested.trim();
    let exists = |cand: &str| w.views.iter().any(|v| v.name.eq_ignore_ascii_case(cand));
    if !exists(base) {
        return base.to_string();
    }
    let suffix = format!(" ({sheet_number}/{detail_number})");
    let max_prefix = 64usize.saturating_sub(suffix.len());
    let prefix: String = base.chars().take(max_prefix).collect();
    let namespaced = format!("{prefix}{suffix}");
    if !exists(&namespaced) {
        return namespaced;
    }
    for n in 2..=999usize {
        let tag = format!(" ({sheet_number}/{detail_number} #{n})");
        let mp = 64usize.saturating_sub(tag.len());
        let p: String = base.chars().take(mp).collect();
        let cand = format!("{p}{tag}");
        if !exists(&cand) {
            return cand;
        }
    }
    let fb_tag = format!("-{sheet_number}-{detail_number}");
    let mp = 64usize.saturating_sub(fb_tag.len());
    let p: String = base.chars().take(mp).collect();
    let cand = format!("{p}{fb_tag}");
    cand.chars().take(64).collect()
}

pub(crate) async fn create_studio_sheet_inner(
    state: &StudioState,
    actor: &str,
    req: CreateSheetRequest,
) -> Result<StudioSheetCreateResponse, (StatusCode, String)> {
    let sheet_number = validate_text("sheet_number", &req.sheet_number, MAX_SHEET_NUM_LEN)?;
    let sheet_name = validate_text("sheet_name", &req.sheet_name, MAX_LABEL_LEN)?;
    let paper_size = req.paper_size.unwrap_or_default();
    let (width_mm, height_mm) = match paper_size.preset_dims_mm() {
        Some((pw, ph)) => {
            if req.width_mm.is_some() || req.height_mm.is_some() {
                return Err((
                    StatusCode::BAD_REQUEST,
                    format!("paper_size '{}' does not accept custom width_mm/height_mm; use paper_size 'custom'", paper_size.as_str()),
                ));
            }
            (pw, ph)
        }
        None => {
            let w = req.width_mm.ok_or_else(|| (StatusCode::BAD_REQUEST, "paper_size 'custom' requires width_mm".to_string()))?;
            let h = req.height_mm.ok_or_else(|| (StatusCode::BAD_REQUEST, "paper_size 'custom' requires height_mm".to_string()))?;
            if !w.is_finite()
                || !h.is_finite()
                || !(MIN_SHEET_DIM_MM..=MAX_SHEET_DIM_MM).contains(&w)
                || !(MIN_SHEET_DIM_MM..=MAX_SHEET_DIM_MM).contains(&h)
            {
                return Err((
                    StatusCode::BAD_REQUEST,
                    format!("custom sheet width_mm and height_mm must be finite in [{MIN_SHEET_DIM_MM}, {MAX_SHEET_DIM_MM}] mm"),
                ));
            }
            (w, h)
        }
    };

    let title_block_name =
        validate_text("title_block_name", req.title_block_name.as_deref().unwrap_or(paper_size.default_titleblock()), MAX_LABEL_LEN)?;
    let discipline = req.discipline.unwrap_or_default();
    let revision = validate_text("revision", req.revision.as_deref().unwrap_or("Rev A"), MAX_SHEET_NUM_LEN)?;
    let drawn_by = validate_text("drawn_by", req.drawn_by.as_deref().unwrap_or(actor), MAX_LABEL_LEN)?;

    if req.viewports.is_empty() || req.viewports.len() > MAX_VIEWPORTS_PER_SHEET {
        return Err((StatusCode::BAD_REQUEST, format!("viewports must contain 1..={MAX_VIEWPORTS_PER_SHEET} items")));
    }

    let auto_boxes = if req.viewports.iter().any(|v| v.box_mm.is_none()) {
        Some(auto_tile_boxes(req.viewports.len(), width_mm, height_mm)?)
    } else {
        None
    };
    let (dx0, dy0, dx1, dy1) = drawable_area_mm(width_mm, height_mm);

    struct ValidatedVp {
        view_name: String,
        kind: SheetViewKind,
        scale: u32,
        level_id: Option<u32>,
        detail_number: String,
        title_on_sheet: String,
        box_mm: [f64; 4],
    }

    let mut seen_details = BTreeSet::new();
    let mut validated_vps = Vec::with_capacity(req.viewports.len());
    for (idx, vp) in req.viewports.iter().enumerate() {
        let view_name = validate_text(&format!("viewports[{idx}].view_name"), &vp.view_name, MAX_LABEL_LEN)?;
        let scale = vp.scale.unwrap_or(100);
        if scale == 0 || scale > MAX_VIEW_SCALE {
            return Err((StatusCode::BAD_REQUEST, format!("viewports[{idx}].scale must be in 1..={MAX_VIEW_SCALE}")));
        }
        let default_det = (idx + 1).to_string();
        let detail_number = validate_text(
            &format!("viewports[{idx}].detail_number"),
            vp.detail_number.as_deref().unwrap_or(&default_det),
            MAX_SHEET_NUM_LEN,
        )?;
        if !seen_details.insert(detail_number.to_ascii_uppercase()) {
            return Err((StatusCode::BAD_REQUEST, format!("duplicate detail_number '{detail_number}' on sheet")));
        }
        let title_on_sheet =
            validate_text(&format!("viewports[{idx}].title_on_sheet"), vp.title_on_sheet.as_deref().unwrap_or(&view_name), MAX_LABEL_LEN)?;
        let box_mm = if let Some(b) = vp.box_mm {
            if b.iter().any(|x| !x.is_finite()) || b[2] < MIN_VIEWPORT_SIZE_MM || b[3] < MIN_VIEWPORT_SIZE_MM {
                return Err((
                    StatusCode::BAD_REQUEST,
                    format!("viewports[{idx}].box_mm must have finite coords and width/height >= {MIN_VIEWPORT_SIZE_MM} mm"),
                ));
            }
            if b[0] < dx0 - OVERLAP_EPS_MM
                || b[1] < dy0 - OVERLAP_EPS_MM
                || (b[0] + b[2]) > dx1 + OVERLAP_EPS_MM
                || (b[1] + b[3]) > dy1 + OVERLAP_EPS_MM
            {
                return Err((
                    StatusCode::BAD_REQUEST,
                    format!("viewports[{idx}].box_mm lies outside sheet drawable area [{dx0:.1}..{dx1:.1}] x [{dy0:.1}..{dy1:.1}] mm"),
                ));
            }
            [round2(b[0]), round2(b[1]), round2(b[2]), round2(b[3])]
        } else {
            auto_boxes.as_ref().map(|v| v[idx]).unwrap_or([dx0, dy0, dx1 - dx0, dy1 - dy0])
        };
        validated_vps.push(ValidatedVp { view_name, kind: vp.kind, scale, level_id: vp.level_id, detail_number, title_on_sheet, box_mm });
    }

    for i in 0..validated_vps.len() {
        for j in (i + 1)..validated_vps.len() {
            if boxes_overlap(validated_vps[i].box_mm, validated_vps[j].box_mm) {
                return Err((
                    StatusCode::CONFLICT,
                    format!(
                        "viewports[{i}] ('{}') overlaps viewports[{j}] ('{}') on sheet {sheet_number}",
                        validated_vps[i].detail_number, validated_vps[j].detail_number
                    ),
                ));
            }
        }
    }

    ensure_workset_not_locked_by_other(state, actor, discipline.workset())?;

    let mut w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let existing_el_ids: BTreeSet<u32> = w.elements.iter().map(|e| e.id).collect();
    if cat.sheets.len() >= MAX_TOTAL_SHEET_RECORDS {
        let inactive_keys: Vec<u32> =
            cat.sheets.iter().filter(|(_, r)| !existing_el_ids.contains(&r.sheet_element_id)).map(|(k, _)| *k).collect();
        for k in inactive_keys {
            cat.sheets.remove(&k);
            if cat.sheets.len() < MAX_TOTAL_SHEET_RECORDS {
                break;
            }
        }
    }
    let active_sheet_count = cat.sheets.values().filter(|r| existing_el_ids.contains(&r.sheet_element_id)).count();
    if active_sheet_count >= MAX_STUDIO_SHEETS {
        return Err((StatusCode::BAD_REQUEST, format!("sheet cap reached (max {MAX_STUDIO_SHEETS})")));
    }
    let sheet_num_key = sheet_number.to_ascii_uppercase();
    if cat.sheets.values().any(|r| existing_el_ids.contains(&r.sheet_element_id) && r.sheet_number.to_ascii_uppercase() == sheet_num_key) {
        return Err((StatusCode::CONFLICT, format!("active sheet_number '{sheet_number}' already exists")));
    }

    let needed_elements = 1 + 2 * validated_vps.len();
    if w.elements.len().saturating_add(needed_elements) > MAX_STUDIO_ELEMENTS {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("creating {needed_elements} sheet/view/viewport elements would exceed studio cap (max {MAX_STUDIO_ELEMENTS})"),
        ));
    }

    let default_level_id =
        w.levels.iter().min_by(|a, b| a.elevation_feet.total_cmp(&b.elevation_feet).then_with(|| a.id.cmp(&b.id))).map(|l| l.id);

    let mut resolved_levels = Vec::with_capacity(validated_vps.len());
    for (idx, vp) in validated_vps.iter().enumerate() {
        let lid = if let Some(req_lid) = vp.level_id {
            if !w.levels.iter().any(|l| l.id == req_lid) {
                return Err((StatusCode::NOT_FOUND, format!("viewports[{idx}].level_id {req_lid} not found")));
            }
            Some(req_lid)
        } else if vp.kind.requires_level() {
            Some(
                default_level_id
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "plan viewports require a project level; create a level first".to_string()))?,
            )
        } else {
            None
        };
        resolved_levels.push(lid);
    }

    let next_rec_id = cat
        .sheets
        .keys()
        .next_back()
        .copied()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::CONFLICT, "sheet ID space exhausted".to_string()))?;

    let mut next_id = w.max_used_id().max(2000);
    let mut alloc_id = || -> Result<u32, (StatusCode, String)> {
        next_id = next_id.checked_add(1).ok_or_else(|| (StatusCode::CONFLICT, "element ID space exhausted".to_string()))?;
        Ok(next_id)
    };

    let pre_elem_len = w.elements.len();
    let pre_sym_len = w.symbol_names.len();
    let pre_view_len = w.views.len();
    let pre_sheet_len = w.sheets.len();

    if !cat.sheets.values().any(|s| s.sheet_number.eq_ignore_ascii_case(&sheet_number)) {
        let mut used_nums: Vec<String> = w.sheets.iter().map(|s| s.sheet_number.to_ascii_uppercase()).collect();
        used_nums.push(sheet_number.to_ascii_uppercase());
        for s in &mut w.sheets {
            if s.sheet_number.eq_ignore_ascii_case(&sheet_number) {
                let mut cand = format!("DEF-{}", s.id);
                let mut n = 1usize;
                while used_nums.iter().any(|u| u.eq_ignore_ascii_case(&cand)) {
                    cand = format!("DEF-{}-{n}", s.id);
                    n += 1;
                }
                cand.truncate(MAX_SHEET_NUM_LEN);
                used_nums.push(cand.to_ascii_uppercase());
                s.sheet_number = cand;
            }
        }
    }
    let sheet_el_id = alloc_id()?;
    let mut view_ids = Vec::with_capacity(validated_vps.len());
    let mut viewport_ids = Vec::with_capacity(validated_vps.len());
    let mut placement_specs = Vec::with_capacity(validated_vps.len());
    let mut vp_records = Vec::with_capacity(validated_vps.len());

    let mut write_res: Result<(), (StatusCode, String)> = Ok(());
    for (idx, vp) in validated_vps.iter().enumerate() {
        let view_id = match alloc_id() {
            Ok(id) => id,
            Err(e) => {
                write_res = Err(e);
                break;
            }
        };
        let vp_id = match alloc_id() {
            Ok(id) => id,
            Err(e) => {
                write_res = Err(e);
                break;
            }
        };
        let level_id = resolved_levels[idx];
        let unique_view_name = deduplicate_view_name(&w, &vp.view_name, &sheet_number, &vp.detail_number);
        let vspec = ViewSpec {
            id: view_id,
            name: unique_view_name.clone(),
            kind: vp.kind.to_view_kind(),
            discipline: discipline.to_view_discipline(),
            scale: vp.scale,
            level_id,
            phase_id: Some(DEFAULT_PHASE_ID),
            crop_box_m: None,
        };
        if let Err(e) = w.add_view(vspec) {
            write_res = Err((StatusCode::BAD_REQUEST, format!("failed to add view {idx}: {e}")));
            break;
        }
        let cx = round2(vp.box_mm[0] + 0.5 * vp.box_mm[2]);
        let cy = round2(vp.box_mm[1] + 0.5 * vp.box_mm[3]);
        placement_specs.push(ViewportPlacementSpec {
            id: vp_id,
            view_id,
            detail_number: vp.detail_number.clone(),
            title_on_sheet: vp.title_on_sheet.clone(),
            center_mm: [cx, cy],
        });
        vp_records.push(StudioViewportRecord {
            viewport_id: vp_id,
            view_id,
            detail_number: vp.detail_number.clone(),
            view_name: unique_view_name,
            title_on_sheet: vp.title_on_sheet.clone(),
            kind: vp.kind.as_str().to_string(),
            scale: vp.scale,
            level_id,
            box_mm: vp.box_mm,
            crop_active: false,
            crop_box_m: None,
            cut_plane_m: None,
            view_depth_m: crate::phase121::DEFAULT_VIEW_DEPTH_M,
            show_hidden_lines: false,
            poche_cut_fill: true,
            display_style: "hidden_line".to_string(),
        });
        view_ids.push(view_id);
        viewport_ids.push(vp_id);
    }

    if write_res.is_ok() {
        let sspec = SheetSpec {
            id: sheet_el_id,
            sheet_number: sheet_number.clone(),
            sheet_name: sheet_name.clone(),
            title_block_name: title_block_name.clone(),
            width_mm,
            height_mm,
            viewports: placement_specs,
        };
        if let Err(e) = w.add_sheet(sspec) {
            write_res = Err((StatusCode::BAD_REQUEST, format!("failed to add sheet: {e}")));
        }
    }

    if let Err(err) = write_res {
        w.elements.truncate(pre_elem_len);
        w.symbol_names.truncate(pre_sym_len);
        w.views.truncate(pre_view_len);
        w.sheets.truncate(pre_sheet_len);
        return Err(err);
    }

    let added_elements: Vec<ElementSpec> = w.elements[pre_elem_len..].to_vec();
    let added_symbols: Vec<SymbolNameSpec> = w.symbol_names[pre_sym_len..].to_vec();
    let added_views: Vec<ViewSpec> = w.views[pre_view_len..].to_vec();
    let added_sheets: Vec<SheetSpec> = w.sheets[pre_sheet_len..].to_vec();

    let mut added_phases = Vec::with_capacity(added_elements.len());
    let mut added_meta = Vec::with_capacity(added_elements.len());
    for el in &added_elements {
        let ep = ElementPhaseSpec { element_id: el.id, created_phase_id: DEFAULT_PHASE_ID, demolished_phase_id: None };
        let type_id = default_type_id_for_category(el.category);
        let mark = match el.category {
            CategoryId::Sheet => sheet_number.clone(),
            CategoryId::Viewport => format!("{sheet_number}-VP{}", el.id),
            _ => format!("{sheet_number}-V{}", el.id),
        };
        let meta = StudioElementMetadata {
            type_id: Some(type_id),
            mark,
            level_name: "Sheet".to_string(),
            comments: format!("{sheet_number} — {sheet_name} [{revision}]"),
            unit_cost_override_usd: None,
            yaw_rad: None,
            host_wall_id: None,
        };
        w.element_phases.push(ep);
        cat.element_meta.insert(el.id, meta.clone());
        added_phases.push(ep);
        added_meta.push((el.id, meta));
    }

    let record = StudioSheetRecord {
        id: next_rec_id,
        sheet_element_id: sheet_el_id,
        sheet_number: sheet_number.clone(),
        sheet_name: sheet_name.clone(),
        paper_size: paper_size.as_str().to_string(),
        width_mm,
        height_mm,
        title_block_name,
        discipline: discipline.as_str().to_string(),
        workset: discipline.workset().to_string(),
        revision,
        drawn_by,
        viewports: vp_records,
        dimension_chains: Vec::new(),
        annotations: Vec::new(),
        element_tags: Vec::new(),
        keynote_legend: None,
    };
    cat.sheets.insert(record.id, record.clone());

    let active_ids: BTreeSet<u32> = w.elements.iter().map(|e| e.id).collect();
    let row = build_sheet_schedule_row(&record, &active_ids);

    hist.push_undo(StudioCommand::SheetCreated {
        record,
        added_elements,
        added_symbols,
        added_views,
        added_sheets,
        added_phases,
        added_meta,
    });
    let (undo_depth, redo_depth) = (hist.undo_stack.len(), hist.redo_stack.len());
    drop(cat);
    drop(hist);
    drop(w);

    state.emit_studio_event(
        "sheet_created",
        actor,
        Some(sheet_el_id),
        Some(format!("{sheet_number} ({} viewports, {})", row.viewport_count, paper_size.as_str())),
    );

    Ok(StudioSheetCreateResponse { sheet: row, view_ids, viewport_ids, undo_depth, redo_depth })
}

/// `GET /api/studio/schedules/sheets` (`Viewer+`) — returns live Drawing Register / Sheet Index
/// schedule reconciled against active sheet and viewport elements.
pub(crate) async fn get_studio_sheet_schedule(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<StudioSheetScheduleResponse>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(get_studio_sheet_schedule_inner(&state)?))
}

pub(crate) fn get_studio_sheet_schedule_inner(state: &StudioState) -> Result<StudioSheetScheduleResponse, (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let active_ids: BTreeSet<u32> = w.elements.iter().map(|e| e.id).collect();
    let mut rows = Vec::with_capacity(cat.sheets.len() + w.sheets.len());
    let mut active_sheets = 0usize;
    let mut active_viewports = 0usize;
    for rec in cat.sheets.values() {
        let row = build_sheet_schedule_row(rec, &active_ids);
        if row.active {
            active_sheets += 1;
            active_viewports += row.active_viewports;
        }
        rows.push(row);
    }

    // Reconcile native w.sheets when no explicit Studio catalog sheets have been authored yet.
    if cat.sheets.is_empty() && !w.sheets.is_empty() {
        let views_by_id: std::collections::BTreeMap<u32, &revcraft_rvt_writer::ViewSpec> = w.views.iter().map(|v| (v.id, v)).collect();
        for s in &w.sheets {
            let mut vps = Vec::with_capacity(s.viewports.len());
            for (idx, vp) in s.viewports.iter().enumerate() {
                let view_opt = views_by_id.get(&vp.view_id).copied();
                let view_name = view_opt.map_or_else(|| format!("View {}", vp.view_id), |v| v.name.clone());
                let kind = view_opt.map_or("floor_plan", |v| match v.kind {
                    ViewKind::FloorPlan => "floor_plan",
                    ViewKind::ReflectedCeilingPlan => "reflected_ceiling_plan",
                    ViewKind::Section => "section",
                    ViewKind::Elevation => "elevation",
                    ViewKind::ThreeD => "three_d",
                    ViewKind::Drafting => "drafting",
                });
                let scale = view_opt.map_or(100, |v| v.scale);
                let detail_number =
                    if vp.detail_number.trim().is_empty() { (idx + 1).to_string() } else { vp.detail_number.trim().to_string() };
                let title_on_sheet =
                    if vp.title_on_sheet.trim().is_empty() { view_name.clone() } else { vp.title_on_sheet.trim().to_string() };
                vps.push(SheetViewportDto {
                    viewport_id: vp.id,
                    view_id: vp.view_id,
                    detail_number,
                    view_name,
                    title_on_sheet,
                    kind: kind.to_string(),
                    scale,
                    level_id: view_opt.and_then(|v| v.level_id),
                    box_mm: [SHEET_MARGIN_MM, SHEET_MARGIN_MM, 700.0, 560.0],
                    crop_active: false,
                    crop_box_m: None,
                    cut_plane_m: None,
                    view_depth_m: 1.2,
                    show_hidden_lines: true,
                    poche_cut_fill: true,
                    display_style: "hidden_line".to_string(),
                    active: true,
                });
            }
            let vp_count = vps.len();
            active_sheets += 1;
            active_viewports += vp_count;
            rows.push(SheetScheduleRowDto {
                id: s.id,
                sheet_element_id: s.id,
                sheet_number: s.sheet_number.clone(),
                sheet_name: s.sheet_name.clone(),
                paper_size: "iso_a1".to_string(),
                width_mm: 841.0,
                height_mm: 594.0,
                title_block_name: s.title_block_name.clone(),
                discipline: "architectural".to_string(),
                revision: "0".to_string(),
                drawn_by: "RevCraft Studio".to_string(),
                viewport_count: vp_count,
                active_viewports: vp_count,
                dimension_chain_count: 0,
                annotation_count: 0,
                sheet_coverage_pct: if vp_count > 0 { 65.0 } else { 0.0 },
                viewports: vps,
                active: true,
            });
        }
    }
    Ok(StudioSheetScheduleResponse { total_sheets: rows.len(), sheets: rows, active_sheets, active_viewports })
}

pub(crate) fn project_element_2d(el: &ElementSpec, kind: &str) -> (f64, f64, f64, f64) {
    const FT_TO_M: f64 = 0.3048;
    let x0 = el.bbox.min[0] * FT_TO_M;
    let y0 = el.bbox.min[1] * FT_TO_M;
    let z0 = el.bbox.min[2] * FT_TO_M;
    let x1 = el.bbox.max[0] * FT_TO_M;
    let y1 = el.bbox.max[1] * FT_TO_M;
    let z1 = el.bbox.max[2] * FT_TO_M;
    match kind {
        "section" => (x0, z0, x1, z1),
        "elevation" => (y0, z0, y1, z1),
        "three_d" => {
            // Simple isometric projection onto 2D plane
            let corners = [(x0, y0, z0), (x1, y0, z0), (x0, y1, z0), (x1, y1, z0), (x0, y0, z1), (x1, y0, z1), (x0, y1, z1), (x1, y1, z1)];
            let mut umin = f64::INFINITY;
            let mut umax = f64::NEG_INFINITY;
            let mut vmin = f64::INFINITY;
            let mut vmax = f64::NEG_INFINITY;
            for (cx, cy, cz) in corners {
                let u = 0.8660254 * (cx - cy);
                let v = 0.5 * (cx + cy) + cz;
                umin = umin.min(u);
                umax = umax.max(u);
                vmin = vmin.min(v);
                vmax = vmax.max(v);
            }
            (umin, vmin, umax, vmax)
        }
        _ => (x0, y0, x1, y1),
    }
}

/// `GET /api/studio/sheets/{id}/svg` (`Viewer+`) — renders a live multi-viewport ISO 128 vector
/// SVG 1.1 construction drawing sheet projecting active model elements into each active viewport.
pub(crate) async fn get_studio_sheet_svg(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(sheet_id): Path<u32>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let rec = cat.sheets.get(&sheet_id).ok_or_else(|| (StatusCode::NOT_FOUND, format!("sheet {sheet_id} not found")))?;
    let active_ids: BTreeSet<u32> = w.elements.iter().map(|e| e.id).collect();
    if !active_ids.contains(&rec.sheet_element_id) {
        return Err((StatusCode::NOT_FOUND, format!("sheet {sheet_id} is no longer active")));
    }

    let model_elems: Vec<&ElementSpec> = w.elements.iter().filter(|e| crate::phase121::is_plottable_model_element(e)).collect();

    let mut svg = String::with_capacity(4096);
    let _ = writeln!(
        svg,
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{:.1}mm\" height=\"{:.1}mm\" viewBox=\"0 0 {:.1} {:.1}\">",
        rec.width_mm, rec.height_mm, rec.width_mm, rec.height_mm
    );
    let _ = writeln!(
        svg,
        "  <rect x=\"0\" y=\"0\" width=\"{:.1}\" height=\"{:.1}\" fill=\"#ffffff\" stroke=\"#111827\" stroke-width=\"0.70\"/>",
        rec.width_mm, rec.height_mm
    );
    let _ = writeln!(
        svg,
        "  <rect x=\"{:.1}\" y=\"{:.1}\" width=\"{:.1}\" height=\"{:.1}\" fill=\"none\" stroke=\"#111827\" stroke-width=\"0.50\"/>",
        SHEET_MARGIN_MM,
        SHEET_MARGIN_MM,
        rec.width_mm - 2.0 * SHEET_MARGIN_MM,
        rec.height_mm - 2.0 * SHEET_MARGIN_MM
    );

    // Right-hand ISO 5457 / ANSI titleblock strip
    let tb_x = rec.width_mm - SHEET_MARGIN_MM - TITLEBLOCK_WIDTH_MM;
    let tb_h = rec.height_mm - 2.0 * SHEET_MARGIN_MM;
    let _ = writeln!(
        svg,
        "  <g id=\"titleblock\"><rect x=\"{tb_x:.1}\" y=\"{SHEET_MARGIN_MM:.1}\" width=\"{TITLEBLOCK_WIDTH_MM:.1}\" height=\"{tb_h:.1}\" fill=\"#f8fafc\" stroke=\"#111827\" stroke-width=\"0.50\"/>"
    );
    let _ = writeln!(
        svg,
        "    <text x=\"{:.1}\" y=\"{:.1}\" font-family=\"sans-serif\" font-size=\"9\" font-weight=\"bold\" fill=\"#0f172a\">REVCRAFT STUDIO</text>",
        tb_x + 8.0,
        SHEET_MARGIN_MM + 22.0
    );
    let _ = writeln!(
        svg,
        "    <text x=\"{:.1}\" y=\"{:.1}\" font-family=\"sans-serif\" font-size=\"7\" fill=\"#334155\">{}</text>",
        tb_x + 8.0,
        SHEET_MARGIN_MM + 36.0,
        xml_escape(&rec.title_block_name)
    );
    let _ = writeln!(
        svg,
        "    <text x=\"{:.1}\" y=\"{:.1}\" font-family=\"sans-serif\" font-size=\"8\" font-weight=\"bold\" fill=\"#0f172a\">{}</text>",
        tb_x + 8.0,
        SHEET_MARGIN_MM + 62.0,
        xml_escape(&rec.sheet_name)
    );
    let _ = writeln!(
        svg,
        "    <text x=\"{:.1}\" y=\"{:.1}\" font-family=\"sans-serif\" font-size=\"7\" fill=\"#475569\">Discipline: {} | {}</text>",
        tb_x + 8.0,
        SHEET_MARGIN_MM + 78.0,
        xml_escape(&rec.discipline),
        xml_escape(&rec.revision)
    );
    let _ = writeln!(
        svg,
        "    <text x=\"{:.1}\" y=\"{:.1}\" font-family=\"sans-serif\" font-size=\"7\" fill=\"#475569\">Drawn by: {}</text>",
        tb_x + 8.0,
        SHEET_MARGIN_MM + 92.0,
        xml_escape(&rec.drawn_by)
    );
    let _ = writeln!(
        svg,
        "    <text x=\"{:.1}\" y=\"{:.1}\" font-family=\"sans-serif\" font-size=\"18\" font-weight=\"bold\" fill=\"#0f172a\">{}</text>",
        tb_x + 8.0,
        rec.height_mm - SHEET_MARGIN_MM - 16.0,
        xml_escape(&rec.sheet_number)
    );
    let _ = writeln!(svg, "  </g>");

    // Active viewports with projected ISO 128 linework
    for vp in &rec.viewports {
        if !active_ids.contains(&vp.viewport_id) {
            continue;
        }
        let [vx, vy, vw, vh] = vp.box_mm;
        let pad = 8.0;
        let inner_w = (vw - 2.0 * pad).max(10.0);
        let inner_h = (vh - 2.0 * pad - 14.0).max(10.0);

        let _ = writeln!(
            svg,
            "  <g id=\"vp-{}\"><rect x=\"{vx:.1}\" y=\"{vy:.1}\" width=\"{vw:.1}\" height=\"{vh:.1}\" fill=\"#ffffff\" stroke=\"#64748b\" stroke-width=\"0.25\"/>",
            vp.viewport_id
        );

        if vp.kind == "drafting" {
            let cx = vx + pad + 0.5 * inner_w;
            let cy = vy + pad + 0.5 * inner_h;
            let _ = writeln!(
                svg,
                "    <rect x=\"{:.2}\" y=\"{:.2}\" width=\"{:.2}\" height=\"{:.2}\" fill=\"#f8fafc\" stroke=\"#cbd5e1\" stroke-dasharray=\"2,2\" stroke-width=\"0.20\"/>",
                vx + pad,
                vy + pad,
                inner_w,
                inner_h
            );
            let _ = writeln!(
                svg,
                "    <text x=\"{cx:.1}\" y=\"{cy:.1}\" text-anchor=\"middle\" font-family=\"sans-serif\" font-size=\"6\" fill=\"#64748b\">2D DRAFTING CANVAS</text>"
            );
        } else {
            let hlr = crate::phase121::project_viewport_hlr(&model_elems, vp);
            let min_u = hlr.min_u;
            let max_u = hlr.max_u;
            let min_v = hlr.min_v;
            let max_v = hlr.max_v;
            let crop_bounds = vp.crop_box_m.filter(|_| vp.crop_active);
            let _ = writeln!(
                svg,
                "    <defs><clipPath id=\"clip-vp-{}\"><rect x=\"{:.2}\" y=\"{:.2}\" width=\"{:.2}\" height=\"{:.2}\"/></clipPath></defs>",
                vp.viewport_id,
                vx + pad,
                vy + pad,
                inner_w,
                inner_h
            );
            if crop_bounds.is_some() {
                let _ = writeln!(
                    svg,
                    "    <rect x=\"{:.2}\" y=\"{:.2}\" width=\"{:.2}\" height=\"{:.2}\" fill=\"none\" stroke=\"#0284c7\" stroke-dasharray=\"3,2\" stroke-width=\"0.30\"/>",
                    vx + pad,
                    vy + pad,
                    inner_w,
                    inner_h
                );
            }
            if !hlr.items.is_empty() && max_u > min_u && max_v > min_v {
                let span_u = (max_u - min_u).max(1e-3);
                let span_v = (max_v - min_v).max(1e-3);
                let scale_mm_per_m = (inner_w / span_u).min(inner_h / span_v);
                let ox = vx + pad + 0.5 * (inner_w - span_u * scale_mm_per_m);
                let oy = vy + pad + 0.5 * (inner_h - span_v * scale_mm_per_m);
                let _ = writeln!(svg, "    <g clip-path=\"url(#clip-vp-{})\">", vp.viewport_id);
                for item in &hlr.items {
                    let rx = ox + (item.u0 - min_u) * scale_mm_per_m;
                    let ry = oy + (max_v - item.v1) * scale_mm_per_m;
                    let rw = ((item.u1 - item.u0) * scale_mm_per_m).max(0.4);
                    let rh = ((item.v1 - item.v0) * scale_mm_per_m).max(0.4);
                    match item.visibility {
                        crate::phase121::HlrVisibility::Cut => {
                            let fill = if vp.poche_cut_fill || vp.display_style == "shaded_poche" { "#cbd5e1" } else { "none" };
                            let _ = writeln!(
                                svg,
                                "    <rect class=\"hlr-cut\" x=\"{rx:.2}\" y=\"{ry:.2}\" width=\"{rw:.2}\" height=\"{rh:.2}\" fill=\"{fill}\" stroke=\"#0f172a\" stroke-width=\"0.50\"/>"
                            );
                        }
                        crate::phase121::HlrVisibility::Projected => {
                            let stroke = match item.category {
                                CategoryId::Duct | CategoryId::Pipe | CategoryId::CableTray => "#0369a1",
                                _ => "#334155",
                            };
                            let fill = if vp.display_style == "shaded_poche" { "#f1f5f9" } else { "none" };
                            let _ = writeln!(
                                svg,
                                "    <rect class=\"hlr-projected\" x=\"{rx:.2}\" y=\"{ry:.2}\" width=\"{rw:.2}\" height=\"{rh:.2}\" fill=\"{fill}\" stroke=\"{stroke}\" stroke-width=\"0.25\"/>"
                            );
                        }
                        crate::phase121::HlrVisibility::Hidden => {
                            let _ = writeln!(
                                svg,
                                "    <rect class=\"hlr-hidden\" x=\"{rx:.2}\" y=\"{ry:.2}\" width=\"{rw:.2}\" height=\"{rh:.2}\" fill=\"none\" stroke=\"#64748b\" stroke-dasharray=\"3,2\" stroke-width=\"0.18\"/>"
                            );
                        }
                    }
                }
                let _ = writeln!(svg, "    </g>");

                // Phase 120: ISO 128 Parametric Dimension Chains — live re-projected via shared Phase 121 helper
                let vp_x0 = vx + pad;
                let vp_x1 = vx + pad + inner_w;
                let vp_y0 = vy + pad;
                let vp_y1 = vy + pad + inner_h;
                for dc in rec.dimension_chains.iter().filter(|d| d.viewport_id == vp.viewport_id) {
                    let Some(live) = crate::phase121::project_live_dimension_chain(dc, &w.elements, &vp.kind) else {
                        continue;
                    };
                    let stations = live.stations;
                    let ref_cross = live.ref_cross;
                    let live_labels = live.labels;

                    let _ = writeln!(
                        svg,
                        "    <g class=\"dimension-chain\" data-dim-id=\"{}\" clip-path=\"url(#clip-vp-{})\">",
                        dc.id, vp.viewport_id
                    );
                    if dc.axis == "horizontal" {
                        let base_y = (oy + (max_v - ref_cross) * scale_mm_per_m).clamp(vp_y0 + 1.0, vp_y1 - 1.0);
                        let (dim_y, ext_dir, text_dy) = if base_y - dc.offset_mm >= vp_y0 + 4.0 {
                            (base_y - dc.offset_mm, -1.0_f64, -1.8_f64)
                        } else {
                            ((base_y + dc.offset_mm).min(vp_y1 - 4.0), 1.0_f64, 4.5_f64)
                        };
                        let x_first = ox + (stations[0] - min_u) * scale_mm_per_m;
                        let x_last = ox + (*stations.last().unwrap_or(&stations[0]) - min_u) * scale_mm_per_m;
                        let _ = writeln!(
                            svg,
                            "      <line x1=\"{x_first:.2}\" y1=\"{dim_y:.2}\" x2=\"{x_last:.2}\" y2=\"{dim_y:.2}\" stroke=\"#0f172a\" stroke-width=\"0.20\"/>"
                        );
                        for &st in &stations {
                            let sx = ox + (st - min_u) * scale_mm_per_m;
                            let _ = writeln!(
                                svg,
                                "      <line x1=\"{sx:.2}\" y1=\"{base_y:.2}\" x2=\"{sx:.2}\" y2=\"{:.2}\" stroke=\"#64748b\" stroke-width=\"0.15\"/>",
                                dim_y + ext_dir * 2.0
                            );
                            let _ = writeln!(
                                svg,
                                "      <line x1=\"{:.2}\" y1=\"{:.2}\" x2=\"{:.2}\" y2=\"{:.2}\" stroke=\"#0f172a\" stroke-width=\"0.35\"/>",
                                sx - 1.4,
                                dim_y + 1.4,
                                sx + 1.4,
                                dim_y - 1.4
                            );
                        }
                        for (seg_idx, pair) in stations.windows(2).enumerate() {
                            let x0 = ox + (pair[0] - min_u) * scale_mm_per_m;
                            let x1 = ox + (pair[1] - min_u) * scale_mm_per_m;
                            let mx = 0.5 * (x0 + x1);
                            if mx < vp_x0 || mx > vp_x1 {
                                continue;
                            }
                            let lbl = live_labels.get(seg_idx).map(String::as_str).unwrap_or("");
                            let _ = writeln!(
                                svg,
                                "      <text x=\"{mx:.2}\" y=\"{:.2}\" text-anchor=\"middle\" font-family=\"sans-serif\" font-size=\"4.5\" fill=\"#0f172a\">{}</text>",
                                dim_y + text_dy,
                                xml_escape(lbl)
                            );
                        }
                    } else {
                        let base_x = (ox + (ref_cross - min_u) * scale_mm_per_m).clamp(vp_x0 + 1.0, vp_x1 - 1.0);
                        let (dim_x, ext_dir, text_dx, text_anchor) = if base_x + dc.offset_mm <= vp_x1 - 4.0 {
                            (base_x + dc.offset_mm, 1.0_f64, 2.2_f64, "start")
                        } else {
                            ((base_x - dc.offset_mm).max(vp_x0 + 4.0), -1.0_f64, -2.2_f64, "end")
                        };
                        let y_first = oy + (max_v - stations[0]) * scale_mm_per_m;
                        let y_last = oy + (max_v - *stations.last().unwrap_or(&stations[0])) * scale_mm_per_m;
                        let _ = writeln!(
                            svg,
                            "      <line x1=\"{dim_x:.2}\" y1=\"{y_first:.2}\" x2=\"{dim_x:.2}\" y2=\"{y_last:.2}\" stroke=\"#0f172a\" stroke-width=\"0.20\"/>"
                        );
                        for &st in &stations {
                            let sy = oy + (max_v - st) * scale_mm_per_m;
                            let _ = writeln!(
                                svg,
                                "      <line x1=\"{base_x:.2}\" y1=\"{sy:.2}\" x2=\"{:.2}\" y2=\"{sy:.2}\" stroke=\"#64748b\" stroke-width=\"0.15\"/>",
                                dim_x + ext_dir * 2.0
                            );
                            let _ = writeln!(
                                svg,
                                "      <line x1=\"{:.2}\" y1=\"{:.2}\" x2=\"{:.2}\" y2=\"{:.2}\" stroke=\"#0f172a\" stroke-width=\"0.35\"/>",
                                dim_x - 1.4,
                                sy + 1.4,
                                dim_x + 1.4,
                                sy - 1.4
                            );
                        }
                        for (seg_idx, pair) in stations.windows(2).enumerate() {
                            let y0 = oy + (max_v - pair[0]) * scale_mm_per_m;
                            let y1 = oy + (max_v - pair[1]) * scale_mm_per_m;
                            let my = 0.5 * (y0 + y1);
                            if my < vp_y0 || my > vp_y1 {
                                continue;
                            }
                            let lbl = live_labels.get(seg_idx).map(String::as_str).unwrap_or("");
                            let _ = writeln!(
                                svg,
                                "      <text x=\"{:.2}\" y=\"{my:.2}\" text-anchor=\"{text_anchor}\" font-family=\"sans-serif\" font-size=\"4.5\" fill=\"#0f172a\">{}</text>",
                                dim_x + text_dx,
                                xml_escape(lbl)
                            );
                        }
                    }
                    let _ = writeln!(svg, "    </g>");
                }

                // Phase 122: Live multi-category element tags clipped to viewport
                crate::phase122::render_svg_element_tags(
                    &mut svg,
                    &rec.element_tags,
                    vp,
                    &w.elements,
                    &hlr,
                    ox,
                    oy,
                    scale_mm_per_m,
                    [vp_x0, vp_y0, vp_x1, vp_y1],
                );
            }
        }

        // Detail callout bubble & title bar
        let title_y = vy + vh - 6.0;
        let _ = writeln!(
            svg,
            "    <circle cx=\"{:.1}\" cy=\"{:.1}\" r=\"5.0\" fill=\"#ffffff\" stroke=\"#0f172a\" stroke-width=\"0.35\"/>",
            vx + 10.0,
            title_y - 2.0
        );
        let _ = writeln!(
            svg,
            "    <text x=\"{:.1}\" y=\"{:.1}\" text-anchor=\"middle\" font-family=\"sans-serif\" font-size=\"5\" font-weight=\"bold\" fill=\"#0f172a\">{}</text>",
            vx + 10.0,
            title_y,
            xml_escape(&vp.detail_number)
        );
        let _ = writeln!(
            svg,
            "    <text x=\"{:.1}\" y=\"{:.1}\" font-family=\"sans-serif\" font-size=\"6\" font-weight=\"bold\" fill=\"#0f172a\">{} (1:{})</text>",
            vx + 18.0,
            title_y,
            xml_escape(&vp.title_on_sheet),
            vp.scale
        );
        let _ = writeln!(svg, "  </g>");
    }

    // Phase 120: Sheet-level ISO 128 Annotations (Detail Callouts, Section Markers, Keynotes, Revision Clouds)
    if !rec.annotations.is_empty() {
        let _ = writeln!(svg, "  <g class=\"sheet-annotations\">");
        for ann in &rec.annotations {
            let [ax, ay] = ann.anchor_mm;
            let ref_det = ann.reference_detail.as_deref().unwrap_or("-");
            let ref_sh = ann.reference_sheet.as_deref().unwrap_or(&rec.sheet_number);
            match ann.kind.as_str() {
                "detail_callout" => {
                    if let Some([bx, by, bw, bh]) = ann.box_mm {
                        let _ = writeln!(
                            svg,
                            "    <rect x=\"{bx:.2}\" y=\"{by:.2}\" width=\"{bw:.2}\" height=\"{bh:.2}\" rx=\"3\" fill=\"none\" stroke=\"#0f172a\" stroke-dasharray=\"4,2\" stroke-width=\"0.35\"/>"
                        );
                    }
                    let _ = writeln!(
                        svg,
                        "    <circle cx=\"{ax:.2}\" cy=\"{ay:.2}\" r=\"6.5\" fill=\"#ffffff\" stroke=\"#0f172a\" stroke-width=\"0.40\"/>"
                    );
                    let _ = writeln!(
                        svg,
                        "    <line x1=\"{:.2}\" y1=\"{ay:.2}\" x2=\"{:.2}\" y2=\"{ay:.2}\" stroke=\"#0f172a\" stroke-width=\"0.30\"/>",
                        ax - 6.5,
                        ax + 6.5
                    );
                    let _ = writeln!(
                        svg,
                        "    <text x=\"{ax:.2}\" y=\"{:.2}\" text-anchor=\"middle\" font-family=\"sans-serif\" font-size=\"4.5\" font-weight=\"bold\" fill=\"#0f172a\">{}</text>",
                        ay - 1.5,
                        xml_escape(ref_det)
                    );
                    let _ = writeln!(
                        svg,
                        "    <text x=\"{ax:.2}\" y=\"{:.2}\" text-anchor=\"middle\" font-family=\"sans-serif\" font-size=\"4.2\" fill=\"#334155\">{}</text>",
                        ay + 4.2,
                        xml_escape(ref_sh)
                    );
                }
                "section_marker" => {
                    let [ex, ey] = ann.end_mm.unwrap_or([(ax + 40.0).min(rec.width_mm - 6.0), ay]);
                    let dx = ex - ax;
                    let dy = ey - ay;
                    let len = dx.hypot(dy);
                    let (ux, uy) = if len > 1e-6 { (dx / len, dy / len) } else { (1.0, 0.0) };
                    let (px, py) = (-uy, ux);
                    let _ = writeln!(
                        svg,
                        "    <line x1=\"{ax:.2}\" y1=\"{ay:.2}\" x2=\"{ex:.2}\" y2=\"{ey:.2}\" stroke=\"#0f172a\" stroke-dasharray=\"6,2,1.5,2\" stroke-width=\"0.45\"/>"
                    );
                    let _ = writeln!(
                        svg,
                        "    <circle cx=\"{ax:.2}\" cy=\"{ay:.2}\" r=\"6.0\" fill=\"#ffffff\" stroke=\"#0f172a\" stroke-width=\"0.40\"/>"
                    );
                    let _ = writeln!(
                        svg,
                        "    <text x=\"{ax:.2}\" y=\"{:.2}\" text-anchor=\"middle\" font-family=\"sans-serif\" font-size=\"4.2\" font-weight=\"bold\" fill=\"#0f172a\">{}/{}</text>",
                        ay + 1.5,
                        xml_escape(ref_det),
                        xml_escape(ref_sh)
                    );
                    let _ = writeln!(
                        svg,
                        "    <polygon points=\"{:.2},{:.2} {:.2},{:.2} {:.2},{:.2}\" fill=\"#0f172a\"/>",
                        ex + px * 4.0,
                        ey + py * 4.0,
                        ex + ux * 5.0,
                        ey + uy * 5.0,
                        ex - px * 4.0,
                        ey - py * 4.0
                    );
                }
                "keynote_tag" => {
                    let [ex, ey] = ann.end_mm.unwrap_or([(ax + 24.0).min(rec.width_mm - 12.0), (ay - 10.0).max(6.0)]);
                    let tail_x = (ex + 6.0).min(rec.width_mm - 2.0);
                    let text_x = (tail_x + 2.0).min(rec.width_mm - 2.0);
                    let _ = writeln!(
                        svg,
                        "    <polyline points=\"{ax:.2},{ay:.2} {ex:.2},{ey:.2} {tail_x:.2},{ey:.2}\" fill=\"none\" stroke=\"#0f172a\" stroke-width=\"0.30\"/>"
                    );
                    let _ = writeln!(
                        svg,
                        "    <text x=\"{text_x:.2}\" y=\"{:.2}\" font-family=\"sans-serif\" font-size=\"4.8\" font-weight=\"bold\" fill=\"#0f172a\">{}</text>",
                        ey + 1.5,
                        xml_escape(&ann.label)
                    );
                }
                "revision_cloud" => {
                    let [bx, by, bw, bh] = ann.box_mm.unwrap_or([
                        (ax - 15.0).max(2.0).min((rec.width_mm - 32.0).max(2.0)),
                        (ay - 10.0).max(8.0).min((rec.height_mm - 22.0).max(8.0)),
                        30.0,
                        20.0,
                    ]);
                    let rev = ann.revision_seq.as_deref().unwrap_or("1");
                    let _ = writeln!(
                        svg,
                        "    <rect class=\"revision-cloud\" x=\"{bx:.2}\" y=\"{by:.2}\" width=\"{bw:.2}\" height=\"{bh:.2}\" rx=\"5\" fill=\"rgba(239,68,68,0.06)\" stroke=\"#dc2626\" stroke-dasharray=\"3,1.5\" stroke-width=\"0.45\"/>"
                    );
                    let tx = (bx + bw - 6.0).max(bx + 5.0).min(rec.width_mm - 6.0);
                    let ty = by.max(6.0);
                    let _ = writeln!(
                        svg,
                        "    <polygon points=\"{:.2},{:.2} {:.2},{:.2} {:.2},{:.2}\" fill=\"#ffffff\" stroke=\"#dc2626\" stroke-width=\"0.35\"/>",
                        tx,
                        ty - 6.0,
                        tx + 5.0,
                        ty + 2.0,
                        tx - 5.0,
                        ty + 2.0
                    );
                    let _ = writeln!(
                        svg,
                        "    <text x=\"{tx:.2}\" y=\"{:.2}\" text-anchor=\"middle\" font-family=\"sans-serif\" font-size=\"4.2\" font-weight=\"bold\" fill=\"#dc2626\">{}</text>",
                        ty + 0.8,
                        xml_escape(rev)
                    );
                }
                "schedule_table" => {
                    let [bx, by, bw, bh] = ann.box_mm.unwrap_or([ax, ay, 180.0, 28.0]);
                    let _ = writeln!(
                        svg,
                        "    <rect class=\"schedule-table-block\" x=\"{bx:.2}\" y=\"{by:.2}\" width=\"{bw:.2}\" height=\"{bh:.2}\" rx=\"2\" fill=\"#f8fafc\" stroke=\"#0f172a\" stroke-width=\"0.40\"/>"
                    );
                    let _ = writeln!(
                        svg,
                        "    <text x=\"{:.2}\" y=\"{:.2}\" font-family=\"sans-serif\" font-size=\"4.4\" font-weight=\"bold\" fill=\"#0f172a\">{}</text>",
                        bx + 4.0,
                        by + 9.0,
                        xml_escape(&ann.label)
                    );
                }
                _ => {}
            }
        }
        let _ = writeln!(svg, "  </g>");
    }

    // Phase 122: CSI MasterFormat Keynote Legend table on sheet
    crate::phase122::render_svg_keynote_legend(&mut svg, rec);

    let _ = writeln!(svg, "</svg>");
    Ok(([(header::CONTENT_TYPE, "image/svg+xml; charset=utf-8")], svg))
}
