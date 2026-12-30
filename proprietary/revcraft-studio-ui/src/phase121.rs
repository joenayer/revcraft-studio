//! Phase 121 — 2D CD Sheets: True Orthographic Cut-Plane & Hidden-Line Removal (HLR) Projection,
//! Multi-Sheet Pure-Rust Vector PDF 1.7 Batch Plotter, and Strict AutoCAD DXF R12 (AC1009)
//! Multi-Sheet Vector Exporter (MCP tools #364-#366).

use std::collections::BTreeSet;
use std::fmt::Write as _;

use axum::{
    Json,
    extract::{Path, State},
    http::{HeaderMap, StatusCode, header},
    response::IntoResponse,
};
use revcraft_cloud_workshare::{Role, blob_store::sha256_hex};
use revcraft_rvt_writer::{CategoryId, ElementSpec};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

fn encode_base64_std(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    let mut i = 0;
    while i < input.len() {
        let b0 = input[i] as u32;
        let b1 = if i + 1 < input.len() { input[i + 1] as u32 } else { 0 };
        let b2 = if i + 2 < input.len() { input[i + 2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        if i + 1 < input.len() {
            out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if i + 2 < input.len() {
            out.push(TABLE[(n & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        i += 3;
    }
    out
}

use crate::{
    StudioCommand, StudioState, ensure_workset_not_locked_by_other, ft_to_m,
    phase5::{StudioSheetRecord, StudioViewportRecord},
    phase18::{SHEET_MARGIN_MM, SheetViewportDto, project_element_2d, round2},
    phase120::{format_dim_label, round3},
    require_studio_role,
};

pub(crate) const DEFAULT_VIEW_DEPTH_M: f64 = 10.0;
const MIN_VIEW_DEPTH_M: f64 = 0.05;
const MAX_VIEW_DEPTH_M: f64 = 500.0;
const MAX_CUT_PLANE_M: f64 = 1000.0;
pub(crate) const MAX_PLOT_SHEETS: usize = 32;
pub(crate) const MAX_PLOT_BYTES: usize = 16 * 1024 * 1024;
const TITLEBLOCK_WIDTH_MM: f64 = 110.0;
const MM_TO_PT: f64 = 72.0 / 25.4;

fn norm_zero(v: f64) -> f64 {
    if v == 0.0 { 0.0 } else { v }
}

pub(crate) fn is_plottable_model_element(el: &ElementSpec) -> bool {
    !matches!(el.category, CategoryId::Sheet | CategoryId::View | CategoryId::Viewport | CategoryId::Level | CategoryId::Grid)
}

pub(crate) fn default_cut_plane_for_kind(kind: &str) -> f64 {
    match kind {
        "floor_plan" | "detail" => 1.2,
        "reflected_ceiling_plan" => 2.4,
        _ => 0.0,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HlrVisibility {
    Cut,
    Projected,
    Hidden,
}

#[derive(Debug, Clone)]
pub(crate) struct HlrProjectedItem {
    pub(crate) element_id: u32,
    pub(crate) category: CategoryId,
    pub(crate) u0: f64,
    pub(crate) v0: f64,
    pub(crate) u1: f64,
    pub(crate) v1: f64,
    pub(crate) depth_near: f64,
    pub(crate) visibility: HlrVisibility,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HlrProjectionSummary {
    pub cut_plane_m: f64,
    pub view_depth_m: f64,
    pub show_hidden_lines: bool,
    pub poche_cut_fill: bool,
    pub display_style: String,
    pub cut_count: usize,
    pub projected_count: usize,
    pub hidden_count: usize,
    pub culled_count: usize,
}

#[derive(Debug, Clone)]
pub(crate) struct HlrProjectionOutput {
    pub(crate) items: Vec<HlrProjectedItem>,
    pub(crate) summary: HlrProjectionSummary,
    pub(crate) min_u: f64,
    pub(crate) max_u: f64,
    pub(crate) min_v: f64,
    pub(crate) max_v: f64,
}

/// Computes true 2D orthographic cut-plane & hidden-line removal (HLR) projection for a sheet viewport.
pub(crate) fn project_viewport_hlr(model_elems: &[&ElementSpec], vp: &StudioViewportRecord) -> HlrProjectionOutput {
    let cut_plane_m = norm_zero(round3(vp.cut_plane_m.unwrap_or_else(|| default_cut_plane_for_kind(&vp.kind))));
    let view_depth_m = if vp.view_depth_m.is_finite() && vp.view_depth_m > 0.0 { vp.view_depth_m } else { DEFAULT_VIEW_DEPTH_M };
    let crop_bounds = vp.crop_box_m.filter(|_| vp.crop_active);
    let wireframe = vp.display_style == "wireframe";

    let mut raw_items: Vec<HlrProjectedItem> = Vec::with_capacity(model_elems.len());
    let mut culled_count = 0usize;
    let mut min_u = f64::INFINITY;
    let mut max_u = f64::NEG_INFINITY;
    let mut min_v = f64::INFINITY;
    let mut max_v = f64::NEG_INFINITY;

    for el in model_elems {
        let rx0 = ft_to_m(el.bbox.min[0]);
        let ry0 = ft_to_m(el.bbox.min[1]);
        let rz0 = ft_to_m(el.bbox.min[2]);
        let rx1 = ft_to_m(el.bbox.max[0]);
        let ry1 = ft_to_m(el.bbox.max[1]);
        let rz1 = ft_to_m(el.bbox.max[2]);
        if ![rx0, ry0, rz0, rx1, ry1, rz1].iter().all(|v| v.is_finite()) {
            culled_count += 1;
            continue;
        }
        let (x0, x1) = (rx0.min(rx1), rx0.max(rx1));
        let (y0, y1) = (ry0.min(ry1), ry0.max(ry1));
        let (z0, z1) = (rz0.min(rz1), rz0.max(rz1));
        let (ru0, rv0, ru1, rv1) = project_element_2d(el, &vp.kind);
        if ![ru0, rv0, ru1, rv1].iter().all(|v| v.is_finite()) {
            culled_count += 1;
            continue;
        }
        let (u0, u1) = (ru0.min(ru1), ru0.max(ru1));
        let (v0, v1) = (rv0.min(rv1), rv0.max(rv1));

        let classified: Option<(HlrVisibility, f64)> = match vp.kind.as_str() {
            "floor_plan" | "detail" => {
                if z0 <= cut_plane_m + 1e-6 && z1 >= cut_plane_m - 1e-6 {
                    Some((HlrVisibility::Cut, 0.0))
                } else if z1 < cut_plane_m && (cut_plane_m - z1) <= view_depth_m + 1e-6 {
                    Some((HlrVisibility::Projected, (cut_plane_m - z1).max(0.0)))
                } else {
                    None
                }
            }
            "reflected_ceiling_plan" => {
                if z0 <= cut_plane_m + 1e-6 && z1 >= cut_plane_m - 1e-6 {
                    Some((HlrVisibility::Cut, 0.0))
                } else if z0 > cut_plane_m && (z0 - cut_plane_m) <= view_depth_m + 1e-6 {
                    Some((HlrVisibility::Projected, (z0 - cut_plane_m).max(0.0)))
                } else {
                    None
                }
            }
            "section" => {
                if y0 <= cut_plane_m + 1e-6 && y1 >= cut_plane_m - 1e-6 {
                    Some((HlrVisibility::Cut, 0.0))
                } else if y0 > cut_plane_m && (y0 - cut_plane_m) <= view_depth_m + 1e-6 {
                    Some((HlrVisibility::Projected, (y0 - cut_plane_m).max(0.0)))
                } else {
                    None
                }
            }
            "elevation" => {
                if x0 <= cut_plane_m + 1e-6 && x1 >= cut_plane_m - 1e-6 {
                    Some((HlrVisibility::Cut, 0.0))
                } else if x0 > cut_plane_m && (x0 - cut_plane_m) <= view_depth_m + 1e-6 {
                    Some((HlrVisibility::Projected, (x0 - cut_plane_m).max(0.0)))
                } else {
                    None
                }
            }
            _ => Some((HlrVisibility::Projected, -(x0 + y0 + z0))),
        };

        let Some((vis, depth_near)) = classified else {
            culled_count += 1;
            continue;
        };

        if let Some([cu0, cv0, cu1, cv1]) = crop_bounds
            && (u1 < cu0 || u0 > cu1 || v1 < cv0 || v0 > cv1)
        {
            culled_count += 1;
            continue;
        }

        min_u = min_u.min(u0);
        max_u = max_u.max(u1);
        min_v = min_v.min(v0);
        max_v = max_v.max(v1);
        raw_items.push(HlrProjectedItem { element_id: el.id, category: el.category, u0, v0, u1, v1, depth_near, visibility: vis });
    }

    // Hidden-line occlusion check: a Projected item fully enclosed in 2D (u, v) behind a closer Cut/Projected solid
    if !wireframe && raw_items.len() > 1 {
        let snapshot: Vec<(f64, f64, f64, f64, f64)> = raw_items.iter().map(|it| (it.u0, it.v0, it.u1, it.v1, it.depth_near)).collect();
        for (i, item) in raw_items.iter_mut().enumerate() {
            if item.visibility != HlrVisibility::Projected {
                continue;
            }
            let occluded = snapshot.iter().enumerate().any(|(j, &(ou0, ov0, ou1, ov1, od))| {
                j != i
                    && od + 1e-4 < item.depth_near
                    && ou0 <= item.u0 + 1e-4
                    && ou1 >= item.u1 - 1e-4
                    && ov0 <= item.v0 + 1e-4
                    && ov1 >= item.v1 - 1e-4
            });
            if occluded {
                item.visibility = HlrVisibility::Hidden;
            }
        }
    }

    let mut cut_count = 0usize;
    let mut projected_count = 0usize;
    let mut hidden_count = 0usize;
    for it in &raw_items {
        match it.visibility {
            HlrVisibility::Cut => cut_count += 1,
            HlrVisibility::Projected => projected_count += 1,
            HlrVisibility::Hidden => hidden_count += 1,
        }
    }

    // Filter out hidden items if show_hidden_lines == false (and not wireframe)
    let mut items: Vec<HlrProjectedItem> =
        raw_items.into_iter().filter(|it| it.visibility != HlrVisibility::Hidden || vp.show_hidden_lines || wireframe).collect();

    // Painter's order: farthest depth first, Hidden -> Projected -> Cut last on top
    items.sort_by(|a, b| {
        let rank = |v: HlrVisibility| match v {
            HlrVisibility::Hidden => 0u8,
            HlrVisibility::Projected => 1u8,
            HlrVisibility::Cut => 2u8,
        };
        rank(a.visibility)
            .cmp(&rank(b.visibility))
            .then_with(|| b.depth_near.partial_cmp(&a.depth_near).unwrap_or(std::cmp::Ordering::Equal))
    });

    if let Some([cu0, cv0, cu1, cv1]) = crop_bounds {
        min_u = cu0;
        min_v = cv0;
        max_u = cu1;
        max_v = cv1;
    }

    HlrProjectionOutput {
        items,
        summary: HlrProjectionSummary {
            cut_plane_m,
            view_depth_m: round3(view_depth_m),
            show_hidden_lines: vp.show_hidden_lines,
            poche_cut_fill: vp.poche_cut_fill,
            display_style: vp.display_style.clone(),
            cut_count,
            projected_count,
            hidden_count,
            culled_count,
        },
        min_u,
        max_u,
        min_v,
        max_v,
    }
}

// ---------------------------------------------------------------------------
// 1. Viewport HLR / Cut-Plane Projection Config (REST + MCP #364)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ViewportProjectionRequest {
    #[serde(default)]
    pub cut_plane_m: Option<f64>,
    #[serde(default)]
    pub view_depth_m: Option<f64>,
    #[serde(default)]
    pub show_hidden_lines: Option<bool>,
    #[serde(default)]
    pub poche_cut_fill: Option<bool>,
    #[serde(default)]
    pub display_style: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ViewportProjectionResponse {
    pub did_change: bool,
    pub viewport: SheetViewportDto,
    pub projection: HlrProjectionSummary,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

fn validate_display_style(raw: &str) -> Result<String, (StatusCode, String)> {
    let s = raw.trim().to_ascii_lowercase();
    match s.as_str() {
        "hidden_line" | "wireframe" | "shaded_poche" => Ok(s),
        _ => Err((StatusCode::BAD_REQUEST, "display_style must be 'hidden_line', 'wireframe', or 'shaded_poche'".to_string())),
    }
}

pub(crate) fn viewport_projection_inner(
    state: &StudioState,
    actor: &str,
    sheet_id: u32,
    viewport_id: u32,
    req: ViewportProjectionRequest,
) -> Result<(StatusCode, ViewportProjectionResponse), (StatusCode, String)> {
    if let Some(cp) = req.cut_plane_m
        && (!cp.is_finite() || cp.abs() > MAX_CUT_PLANE_M)
    {
        return Err((StatusCode::BAD_REQUEST, format!("cut_plane_m must be finite within ±{MAX_CUT_PLANE_M} m")));
    }
    if let Some(vd) = req.view_depth_m
        && (!vd.is_finite() || !(MIN_VIEW_DEPTH_M..=MAX_VIEW_DEPTH_M).contains(&vd))
    {
        return Err((StatusCode::BAD_REQUEST, format!("view_depth_m must be finite in {MIN_VIEW_DEPTH_M}..={MAX_VIEW_DEPTH_M} m")));
    }
    let validated_style = match req.display_style.as_deref() {
        Some(s) => Some(validate_display_style(s)?),
        None => None,
    };

    // Canonical lock order: writer -> history -> catalog
    let w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let active_ids: BTreeSet<u32> = w.elements.iter().map(|e| e.id).collect();
    let sheet_rec = cat
        .sheets
        .get(&sheet_id)
        .filter(|s| active_ids.contains(&s.sheet_element_id))
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("active sheet {sheet_id} not found")))?
        .clone();

    ensure_workset_not_locked_by_other(state, actor, &sheet_rec.workset)?;

    let vp_idx = sheet_rec
        .viewports
        .iter()
        .position(|v| v.viewport_id == viewport_id && active_ids.contains(&v.viewport_id))
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("active viewport {viewport_id} not found on sheet {sheet_id}")))?;

    let before_vp = sheet_rec.viewports[vp_idx].clone();
    let mut after_vp = before_vp.clone();

    if let Some(cp) = req.cut_plane_m {
        after_vp.cut_plane_m = Some(norm_zero(round3(cp)));
    }
    if let Some(vd) = req.view_depth_m {
        after_vp.view_depth_m = round3(vd);
    }
    if let Some(sh) = req.show_hidden_lines {
        after_vp.show_hidden_lines = sh;
    }
    if let Some(pc) = req.poche_cut_fill {
        after_vp.poche_cut_fill = pc;
    }
    if let Some(st) = validated_style {
        after_vp.display_style = st;
    }

    let did_change = before_vp.cut_plane_m != after_vp.cut_plane_m
        || (before_vp.view_depth_m - after_vp.view_depth_m).abs() > 1e-6
        || before_vp.show_hidden_lines != after_vp.show_hidden_lines
        || before_vp.poche_cut_fill != after_vp.poche_cut_fill
        || before_vp.display_style != after_vp.display_style;

    if did_change {
        if let Some(rec_mut) = cat.sheets.get_mut(&sheet_id)
            && let Some(vp_mut) = rec_mut.viewports.get_mut(vp_idx)
        {
            *vp_mut = after_vp.clone();
        }
        hist.push_undo(StudioCommand::SheetViewportUpdated {
            sheet_id,
            sheet_element_id: sheet_rec.sheet_element_id,
            workset: sheet_rec.workset.clone(),
            before: before_vp,
            after: after_vp.clone(),
        });
    }

    let model_elems: Vec<&ElementSpec> = w.elements.iter().filter(|e| is_plottable_model_element(e)).collect();
    let hlr = project_viewport_hlr(&model_elems, &after_vp);
    let undo_depth = hist.undo_stack.len();
    let redo_depth = hist.redo_stack.len();

    let vp_dto = SheetViewportDto {
        viewport_id: after_vp.viewport_id,
        view_id: after_vp.view_id,
        detail_number: after_vp.detail_number.clone(),
        view_name: after_vp.view_name.clone(),
        title_on_sheet: after_vp.title_on_sheet.clone(),
        kind: after_vp.kind.clone(),
        scale: after_vp.scale,
        level_id: after_vp.level_id,
        box_mm: after_vp.box_mm,
        crop_active: after_vp.crop_active,
        crop_box_m: after_vp.crop_box_m,
        cut_plane_m: after_vp.cut_plane_m,
        view_depth_m: after_vp.view_depth_m,
        show_hidden_lines: after_vp.show_hidden_lines,
        poche_cut_fill: after_vp.poche_cut_fill,
        display_style: after_vp.display_style.clone(),
        active: true,
    };

    drop(cat);
    drop(hist);
    drop(w);

    if did_change {
        state.emit_studio_event("sheet_updated", actor, Some(viewport_id), Some(format!("sheet:{sheet_id}:viewport_projection")));
    }

    Ok((StatusCode::OK, ViewportProjectionResponse { did_change, viewport: vp_dto, projection: hlr.summary, undo_depth, redo_depth }))
}

pub(crate) async fn set_sheet_viewport_projection(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path((sheet_id, viewport_id)): Path<(u32, u32)>,
    Json(req): Json<ViewportProjectionRequest>,
) -> impl IntoResponse {
    let actor = match require_studio_role(&state, &headers, Role::Editor) {
        Ok(p) => p.user,
        Err(e) => return e.into_response(),
    };
    match viewport_projection_inner(&state, &actor, sheet_id, viewport_id, req) {
        Ok((st, resp)) => (st, Json(resp)).into_response(),
        Err(e) => e.into_response(),
    }
}

// ---------------------------------------------------------------------------
// 2. Shared Sheet Snapshot Helper for Lock-Free Multi-Sheet Batch Plotting
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct BatchPlotSheetsRequest {
    #[serde(default)]
    pub sheet_ids: Vec<u32>,
    #[serde(default)]
    pub include_hidden_lines: Option<bool>,
    #[serde(default)]
    pub include_dimensions: Option<bool>,
    #[serde(default)]
    pub include_annotations: Option<bool>,
    #[serde(default)]
    pub monochrome: Option<bool>,
}

pub(crate) struct PlotSnapshot {
    sheets: Vec<StudioSheetRecord>,
    active_ids: BTreeSet<u32>,
    elements: Vec<ElementSpec>,
}

fn snapshot_sheets_for_plot(state: &StudioState, requested_ids: &[u32]) -> Result<PlotSnapshot, (StatusCode, String)> {
    if requested_ids.len() > MAX_PLOT_SHEETS {
        return Err((StatusCode::BAD_REQUEST, format!("cannot batch plot more than {MAX_PLOT_SHEETS} sheets in one request")));
    }

    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let active_ids: BTreeSet<u32> = w.elements.iter().map(|e| e.id).collect();
    let mut sheets: Vec<StudioSheetRecord> = Vec::new();
    let mut seen = BTreeSet::new();

    if requested_ids.is_empty() {
        for rec in cat.sheets.values() {
            if active_ids.contains(&rec.sheet_element_id) {
                sheets.push(rec.clone());
            }
        }
        sheets.sort_by(|a, b| a.sheet_number.cmp(&b.sheet_number).then_with(|| a.id.cmp(&b.id)));
        if sheets.len() > MAX_PLOT_SHEETS {
            sheets.truncate(MAX_PLOT_SHEETS);
        }
    } else {
        for &sid in requested_ids {
            if !seen.insert(sid) {
                continue;
            }
            let rec = cat
                .sheets
                .get(&sid)
                .filter(|s| active_ids.contains(&s.sheet_element_id))
                .ok_or_else(|| (StatusCode::NOT_FOUND, format!("active sheet {sid} not found")))?;
            sheets.push(rec.clone());
        }
    }

    if sheets.is_empty() {
        return Err((StatusCode::BAD_REQUEST, "no active sheets available to plot".to_string()));
    }

    let elements = w.elements.clone();
    drop(cat);
    drop(w);

    Ok(PlotSnapshot { sheets, active_ids, elements })
}

// ---------------------------------------------------------------------------
// 3. Multi-Sheet Pure-Rust Vector PDF 1.7 Batch Plotter (REST + MCP #365)
// ---------------------------------------------------------------------------

pub(crate) fn pdf_escape_ascii(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if ch.is_control() {
            continue;
        }
        match ch {
            '\\' => out.push_str("\\\\"),
            '(' => out.push_str("\\("),
            ')' => out.push_str("\\)"),
            c if c.is_ascii() => out.push(c),
            '°' => out.push_str(" deg"),
            '±' => out.push_str("+/-"),
            '×' => out.push('x'),
            '–' | '—' => out.push('-'),
            _ => out.push('?'),
        }
    }
    out
}

pub(crate) struct LiveDimChain {
    pub(crate) stations: Vec<f64>,
    pub(crate) ref_cross: f64,
    pub(crate) labels: Vec<String>,
}

pub(crate) fn project_live_dimension_chain(
    dc: &crate::phase5::StudioDimensionChainRecord,
    elements: &[ElementSpec],
    vp_kind: &str,
) -> Option<LiveDimChain> {
    let mut pts: Vec<(f64, f64)> = Vec::with_capacity(dc.element_ids.len());
    for &eid in &dc.element_ids {
        if let Some(el) = elements.iter().find(|e| e.id == eid) {
            let (ru0, rv0, ru1, rv1) = project_element_2d(el, vp_kind);
            if ![ru0, rv0, ru1, rv1].iter().all(|v| v.is_finite()) {
                continue;
            }
            let (u0, u1) = (ru0.min(ru1), ru0.max(ru1));
            let (v0, v1) = (rv0.min(rv1), rv0.max(rv1));
            let (p, c) = if dc.axis == "horizontal" {
                let primary = match dc.anchor_mode.as_str() {
                    "min" => u0,
                    "max" => u1,
                    _ => 0.5 * (u0 + u1),
                };
                (primary, 0.5 * (v0 + v1))
            } else {
                let primary = match dc.anchor_mode.as_str() {
                    "min" => v0,
                    "max" => v1,
                    _ => 0.5 * (v0 + v1),
                };
                (primary, 0.5 * (u0 + u1))
            };
            pts.push((p, c));
        }
    }
    if pts.len() < 2 {
        return None;
    }
    pts.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    let stations: Vec<f64> = pts.iter().map(|p| p.0).collect();
    let ref_cross = pts.iter().map(|p| p.1).sum::<f64>() / (pts.len() as f64);
    let raw_segs: Vec<f64> = stations.windows(2).map(|p| (p[1] - p[0]).abs()).collect();
    let is_eq = raw_segs.len() >= 2 && raw_segs.iter().all(|&sg| (sg - raw_segs[0]).abs() <= 1e-3);
    let labels: Vec<String> = raw_segs.iter().map(|&sg| format_dim_label(sg, &dc.unit, dc.eq_mode, is_eq, &dc.label_prefix)).collect();
    Some(LiveDimChain { stations, ref_cross, labels })
}

pub(crate) fn pdf_stroke_color(monochrome: bool, rgb: &str, gray: &str) -> String {
    if monochrome { format!("{gray} G") } else { format!("{rgb} RG") }
}

pub(crate) fn pdf_fill_color(monochrome: bool, rgb: &str, gray: &str) -> String {
    if monochrome { format!("{gray} g") } else { format!("{rgb} rg") }
}

fn render_sheet_pdf_stream(
    rec: &StudioSheetRecord,
    active_ids: &BTreeSet<u32>,
    elements: &[ElementSpec],
    model_elems: &[&ElementSpec],
    req: &BatchPlotSheetsRequest,
    max_stream_bytes: usize,
) -> Result<String, (StatusCode, String)> {
    let include_hidden_override = req.include_hidden_lines;
    let include_dimensions = req.include_dimensions.unwrap_or(true);
    let include_annotations = req.include_annotations.unwrap_or(true);
    let monochrome = req.monochrome.unwrap_or(false);
    let w_mm = rec.width_mm;
    let h_mm = rec.height_mm;
    let pt_x = |x_mm: f64| -> f64 { x_mm * MM_TO_PT };
    let pt_y = |y_svg_mm: f64| -> f64 { (h_mm - y_svg_mm) * MM_TO_PT };
    let pt_len = |d_mm: f64| -> f64 { d_mm * MM_TO_PT };
    let check_budget = |buf: &String| -> Result<(), (StatusCode, String)> {
        if buf.len() > max_stream_bytes {
            return Err((StatusCode::PAYLOAD_TOO_LARGE, format!("batch PDF exceeds {MAX_PLOT_BYTES} byte cap")));
        }
        Ok(())
    };

    let bg_fill = pdf_fill_color(monochrome, "1 1 1", "1");
    let ink_stroke = pdf_stroke_color(monochrome, "0.06 0.09 0.16", "0.08");
    let ink_fill = pdf_fill_color(monochrome, "0.06 0.09 0.16", "0.08");
    let tb_fill = pdf_fill_color(monochrome, "0.97 0.98 0.99", "0.96");
    let vp_frame_stroke = pdf_stroke_color(monochrome, "0.39 0.45 0.55", "0.45");
    let poche_fill = pdf_fill_color(monochrome, "0.80 0.84 0.88", "0.82");
    let shaded_proj_fill = pdf_fill_color(monochrome, "0.93 0.95 0.97", "0.93");
    let hidden_stroke = pdf_stroke_color(monochrome, "0.45 0.50 0.58", "0.50");
    let witness_stroke = pdf_stroke_color(monochrome, "0.39 0.45 0.55", "0.45");

    let mut s = String::with_capacity(8192);
    // White page background
    let _ = writeln!(s, "{bg_fill} 0 0 {:.2} {:.2} re f", pt_len(w_mm), pt_len(h_mm));
    // Outer sheet border + inner margin border
    let _ = writeln!(s, "{ink_stroke} {:.2} w", pt_len(0.60));
    let _ = writeln!(s, "0 0 {:.2} {:.2} re S", pt_len(w_mm), pt_len(h_mm));
    let _ = writeln!(s, "{:.2} w", pt_len(0.35));
    let _ = writeln!(
        s,
        "{:.2} {:.2} {:.2} {:.2} re S",
        pt_x(SHEET_MARGIN_MM),
        pt_len(SHEET_MARGIN_MM),
        pt_len(w_mm - 2.0 * SHEET_MARGIN_MM),
        pt_len(h_mm - 2.0 * SHEET_MARGIN_MM)
    );

    // Titleblock on right margin
    let tb_x = w_mm - SHEET_MARGIN_MM - TITLEBLOCK_WIDTH_MM;
    let tb_y = SHEET_MARGIN_MM;
    let tb_h = h_mm - 2.0 * SHEET_MARGIN_MM;
    let _ = writeln!(s, "{tb_fill} {ink_stroke} {:.2} w", pt_len(0.35));
    let _ = writeln!(s, "{:.2} {:.2} {:.2} {:.2} re B", pt_x(tb_x), pt_y(tb_y + tb_h), pt_len(TITLEBLOCK_WIDTH_MM), pt_len(tb_h));

    let draw_text = |buf: &mut String, x_mm: f64, y_svg_mm: f64, size_pt: f64, text: &str| {
        let escaped = pdf_escape_ascii(text);
        let _ = writeln!(
            buf,
            "BT /F1 {size_pt:.1} Tf {ink_fill} {:.2} {:.2} Td ({escaped}) Tj ET",
            x_mm * MM_TO_PT,
            (h_mm - y_svg_mm) * MM_TO_PT
        );
    };
    draw_text(&mut s, tb_x + 4.0, tb_y + 12.0, 9.0, &rec.title_block_name);
    draw_text(&mut s, tb_x + 4.0, tb_y + 24.0, 8.0, &format!("Sheet: {}", rec.sheet_number));
    draw_text(&mut s, tb_x + 4.0, tb_y + 34.0, 7.5, &rec.sheet_name);
    draw_text(&mut s, tb_x + 4.0, tb_y + 44.0, 7.0, &format!("Discipline: {}", rec.discipline));
    draw_text(&mut s, tb_x + 4.0, tb_y + 52.0, 7.0, &format!("Rev: {} | By: {}", rec.revision, rec.drawn_by));
    check_budget(&s)?;

    // Active viewports
    for vp in &rec.viewports {
        if !active_ids.contains(&vp.viewport_id) {
            continue;
        }
        let [vx, vy, vw, vh] = vp.box_mm;
        let pad = 8.0;
        let inner_w = (vw - 2.0 * pad).max(10.0);
        let inner_h = (vh - 2.0 * pad - 14.0).max(10.0);
        let vp_x0 = vx + pad;
        let vp_x1 = vx + pad + inner_w;
        let vp_y0 = vy + pad;
        let vp_y1 = vy + pad + inner_h;

        let _ = writeln!(s, "{vp_frame_stroke} {:.2} w [] 0 d", pt_len(0.25));
        let _ = writeln!(s, "{:.2} {:.2} {:.2} {:.2} re S", pt_x(vx), pt_y(vy + vh), pt_len(vw), pt_len(vh));

        // Viewport clip region in PDF using `W n`
        let _ = writeln!(s, "q");
        let _ = writeln!(s, "{:.2} {:.2} {:.2} {:.2} re W n", pt_x(vp_x0), pt_y(vp_y1), pt_len(inner_w), pt_len(inner_h));

        let mut vp_eff = vp.clone();
        if let Some(ov) = include_hidden_override {
            vp_eff.show_hidden_lines = ov;
        }
        let shaded_poche = vp_eff.display_style == "shaded_poche";

        if vp.kind != "drafting" {
            let hlr = project_viewport_hlr(model_elems, &vp_eff);
            if !hlr.items.is_empty() && hlr.max_u > hlr.min_u && hlr.max_v > hlr.min_v {
                let span_u = (hlr.max_u - hlr.min_u).max(1e-3);
                let span_v = (hlr.max_v - hlr.min_v).max(1e-3);
                let scale_mm_per_m = (inner_w / span_u).min(inner_h / span_v);
                let ox = vp_x0 + 0.5 * (inner_w - span_u * scale_mm_per_m);
                let oy = vp_y0 + 0.5 * (inner_h - span_v * scale_mm_per_m);

                for item in &hlr.items {
                    let rx = ox + (item.u0 - hlr.min_u) * scale_mm_per_m;
                    let ry_svg = oy + (hlr.max_v - item.v1) * scale_mm_per_m;
                    let rw = ((item.u1 - item.u0) * scale_mm_per_m).max(0.4);
                    let rh = ((item.v1 - item.v0) * scale_mm_per_m).max(0.4);
                    let ry_pdf = pt_y(ry_svg + rh);

                    match item.visibility {
                        HlrVisibility::Cut => {
                            let _ = writeln!(s, "{ink_stroke} {:.2} w [] 0 d", pt_len(0.50));
                            if vp_eff.poche_cut_fill || shaded_poche {
                                let _ = writeln!(s, "{poche_fill} {:.2} {:.2} {:.2} {:.2} re B", pt_x(rx), ry_pdf, pt_len(rw), pt_len(rh));
                            } else {
                                let _ = writeln!(s, "{:.2} {:.2} {:.2} {:.2} re S", pt_x(rx), ry_pdf, pt_len(rw), pt_len(rh));
                            }
                        }
                        HlrVisibility::Projected => {
                            let stroke_cmd = if matches!(item.category, CategoryId::Duct | CategoryId::Pipe | CategoryId::CableTray) {
                                pdf_stroke_color(monochrome, "0.01 0.41 0.63", "0.25")
                            } else {
                                pdf_stroke_color(monochrome, "0.20 0.25 0.33", "0.25")
                            };
                            let _ = writeln!(s, "{stroke_cmd} {:.2} w [] 0 d", pt_len(0.25));
                            if shaded_poche {
                                let _ = writeln!(
                                    s,
                                    "{shaded_proj_fill} {:.2} {:.2} {:.2} {:.2} re B",
                                    pt_x(rx),
                                    ry_pdf,
                                    pt_len(rw),
                                    pt_len(rh)
                                );
                            } else {
                                let _ = writeln!(s, "{:.2} {:.2} {:.2} {:.2} re S", pt_x(rx), ry_pdf, pt_len(rw), pt_len(rh));
                            }
                        }
                        HlrVisibility::Hidden => {
                            let _ = writeln!(s, "{hidden_stroke} {:.2} w [3 2] 0 d", pt_len(0.18));
                            let _ = writeln!(s, "{:.2} {:.2} {:.2} {:.2} re S", pt_x(rx), ry_pdf, pt_len(rw), pt_len(rh));
                        }
                    }
                    check_budget(&s)?;
                }

                // Live re-projected ISO 128 dimension chains (witness lines + 45-deg ticks + centered labels)
                if include_dimensions {
                    for dc in rec.dimension_chains.iter().filter(|d| d.viewport_id == vp.viewport_id) {
                        let Some(live) = project_live_dimension_chain(dc, elements, &vp.kind) else {
                            continue;
                        };
                        if dc.axis == "horizontal" {
                            let base_y = (oy + (hlr.max_v - live.ref_cross) * scale_mm_per_m).clamp(vp_y0 + 1.0, vp_y1 - 1.0);
                            let (dim_y, ext_dir, text_dy) = if base_y - dc.offset_mm >= vp_y0 + 4.0 {
                                (base_y - dc.offset_mm, -1.0_f64, -1.8_f64)
                            } else {
                                ((base_y + dc.offset_mm).min(vp_y1 - 4.0), 1.0_f64, 4.2_f64)
                            };
                            let x_first = ox + (live.stations[0] - hlr.min_u) * scale_mm_per_m;
                            let x_last = ox + (*live.stations.last().unwrap_or(&live.stations[0]) - hlr.min_u) * scale_mm_per_m;
                            let _ = writeln!(s, "[] 0 d {ink_stroke} {:.2} w", pt_len(0.20));
                            let _ = writeln!(s, "{:.2} {:.2} m {:.2} {:.2} l S", pt_x(x_first), pt_y(dim_y), pt_x(x_last), pt_y(dim_y));
                            for &st in &live.stations {
                                let sx = ox + (st - hlr.min_u) * scale_mm_per_m;
                                let _ = writeln!(s, "{witness_stroke} {:.2} w", pt_len(0.15));
                                let _ = writeln!(
                                    s,
                                    "{:.2} {:.2} m {:.2} {:.2} l S",
                                    pt_x(sx),
                                    pt_y(base_y),
                                    pt_x(sx),
                                    pt_y(dim_y + ext_dir * 2.0)
                                );
                                let _ = writeln!(s, "{ink_stroke} {:.2} w", pt_len(0.35));
                                let _ = writeln!(
                                    s,
                                    "{:.2} {:.2} m {:.2} {:.2} l S",
                                    pt_x(sx - 1.4),
                                    pt_y(dim_y + 1.4),
                                    pt_x(sx + 1.4),
                                    pt_y(dim_y - 1.4)
                                );
                            }
                            for (idx, seg_lbl) in live.labels.iter().enumerate() {
                                let mx = 0.5
                                    * ((ox + (live.stations[idx] - hlr.min_u) * scale_mm_per_m)
                                        + (ox + (live.stations[idx + 1] - hlr.min_u) * scale_mm_per_m));
                                if mx < vp_x0 || mx > vp_x1 {
                                    continue;
                                }
                                let est_half_w_mm = (seg_lbl.len() as f64) * (6.0 * 0.52 / MM_TO_PT) * 0.5;
                                let max_x_mm = (vp_x1 - (est_half_w_mm * 2.0).min(inner_w - 2.0) - 1.0).max(vp_x0 + 1.0);
                                draw_text(&mut s, (mx - est_half_w_mm).clamp(vp_x0 + 1.0, max_x_mm), dim_y + text_dy, 6.0, seg_lbl);
                            }
                        } else {
                            let base_x = (ox + (live.ref_cross - hlr.min_u) * scale_mm_per_m).clamp(vp_x0 + 1.0, vp_x1 - 1.0);
                            let (dim_x, ext_dir, text_dx) = if base_x + dc.offset_mm <= vp_x1 - 4.0 {
                                (base_x + dc.offset_mm, 1.0_f64, 2.2_f64)
                            } else {
                                ((base_x - dc.offset_mm).max(vp_x0 + 4.0), -1.0_f64, -14.0_f64)
                            };
                            let y_first = oy + (hlr.max_v - live.stations[0]) * scale_mm_per_m;
                            let y_last = oy + (hlr.max_v - *live.stations.last().unwrap_or(&live.stations[0])) * scale_mm_per_m;
                            let _ = writeln!(s, "[] 0 d {ink_stroke} {:.2} w", pt_len(0.20));
                            let _ = writeln!(s, "{:.2} {:.2} m {:.2} {:.2} l S", pt_x(dim_x), pt_y(y_first), pt_x(dim_x), pt_y(y_last));
                            for &st in &live.stations {
                                let sy = oy + (hlr.max_v - st) * scale_mm_per_m;
                                let _ = writeln!(s, "{witness_stroke} {:.2} w", pt_len(0.15));
                                let _ = writeln!(
                                    s,
                                    "{:.2} {:.2} m {:.2} {:.2} l S",
                                    pt_x(base_x),
                                    pt_y(sy),
                                    pt_x(dim_x + ext_dir * 2.0),
                                    pt_y(sy)
                                );
                                let _ = writeln!(s, "{ink_stroke} {:.2} w", pt_len(0.35));
                                let _ = writeln!(
                                    s,
                                    "{:.2} {:.2} m {:.2} {:.2} l S",
                                    pt_x(dim_x - 1.4),
                                    pt_y(sy + 1.4),
                                    pt_x(dim_x + 1.4),
                                    pt_y(sy - 1.4)
                                );
                            }
                            for (idx, seg_lbl) in live.labels.iter().enumerate() {
                                let my = 0.5
                                    * ((oy + (hlr.max_v - live.stations[idx]) * scale_mm_per_m)
                                        + (oy + (hlr.max_v - live.stations[idx + 1]) * scale_mm_per_m));
                                if my < vp_y0 || my > vp_y1 {
                                    continue;
                                }
                                draw_text(&mut s, (dim_x + text_dx).clamp(vp_x0 + 1.0, vp_x1 - 4.0), my, 6.0, seg_lbl);
                            }
                        }
                        check_budget(&s)?;
                    }
                }
                if include_annotations {
                    crate::phase122::render_pdf_element_tags(
                        &mut s,
                        h_mm,
                        monochrome,
                        &rec.element_tags,
                        vp,
                        elements,
                        &hlr,
                        ox,
                        oy,
                        scale_mm_per_m,
                        [vp_x0, vp_y0, vp_x1, vp_y1],
                        MAX_PLOT_BYTES.saturating_sub(max_stream_bytes),
                    )?;
                }
            }
        }
        let _ = writeln!(s, "Q");

        // Viewport titlebar
        draw_text(&mut s, vx + 4.0, vy + vh - 4.0, 7.0, &format!("({}) {}  [1:{}]", vp.detail_number, vp.title_on_sheet, vp.scale));
        check_budget(&s)?;
    }

    // Sheet annotations (callouts, section markers, keynotes, revision clouds)
    if include_annotations {
        let _ = writeln!(s, "[] 0 d {ink_stroke} {:.2} w", pt_len(0.25));
        for ann in &rec.annotations {
            let [ax, ay] = ann.anchor_mm;
            if let Some([ex, ey]) = ann.end_mm {
                let _ = writeln!(s, "{:.2} {:.2} m {:.2} {:.2} l S", pt_x(ax), pt_y(ay), pt_x(ex), pt_y(ey));
            }
            if let Some([bx, by, bw, bh]) = ann.box_mm {
                let _ = writeln!(s, "{:.2} {:.2} {:.2} {:.2} re S", pt_x(bx), pt_y(by + bh), pt_len(bw), pt_len(bh));
            }
            draw_text(&mut s, ax + 3.0, ay - 2.0, 6.5, &ann.label);
            check_budget(&s)?;
        }
        crate::phase122::render_pdf_keynote_legend(&mut s, h_mm, monochrome, rec, MAX_PLOT_BYTES.saturating_sub(max_stream_bytes))?;
    }

    Ok(s)
}

pub(crate) fn build_multi_sheet_pdf(snap: &PlotSnapshot, req: &BatchPlotSheetsRequest) -> Result<Vec<u8>, (StatusCode, String)> {
    let model_elems: Vec<&ElementSpec> = snap.elements.iter().filter(|e| is_plottable_model_element(e)).collect();
    // PDF object layout (streamed directly into `out` to enforce 1x memory & pre-cap budget):
    // 1: Catalog
    // 2: Pages
    // 3: Font (/Helvetica)
    // For each sheet i in 0..N:
    //   page_obj = 4 + 2*i
    //   content_obj = 5 + 2*i
    let n_pages = snap.sheets.len();
    let total_objs = 3 + 2 * n_pages;
    let mut kids = String::new();
    for i in 0..n_pages {
        if i > 0 {
            kids.push(' ');
        }
        let _ = write!(kids, "{} 0 R", 4 + 2 * i);
    }

    let mut out: Vec<u8> = Vec::with_capacity(16384);
    out.extend_from_slice(b"%PDF-1.7\n%\xE2\xE3\xCF\xD3\n");
    let mut offsets: Vec<usize> = Vec::with_capacity(total_objs);

    let push_obj = |out_buf: &mut Vec<u8>, offs: &mut Vec<usize>, obj_num: usize, body: &[u8]| -> Result<(), (StatusCode, String)> {
        offs.push(out_buf.len());
        out_buf.extend_from_slice(format!("{obj_num} 0 obj\n").as_bytes());
        out_buf.extend_from_slice(body);
        out_buf.extend_from_slice(b"\nendobj\n");
        if out_buf.len() > MAX_PLOT_BYTES {
            return Err((StatusCode::PAYLOAD_TOO_LARGE, format!("batch PDF exceeds {MAX_PLOT_BYTES} byte cap")));
        }
        Ok(())
    };

    push_obj(&mut out, &mut offsets, 1, b"<< /Type /Catalog /Pages 2 0 R >>")?;
    push_obj(&mut out, &mut offsets, 2, format!("<< /Type /Pages /Count {n_pages} /Kids [ {kids} ] >>").as_bytes())?;
    push_obj(&mut out, &mut offsets, 3, b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>")?;

    let xref_reserve = 256 + (total_objs + 1) * 24;
    for (i, rec) in snap.sheets.iter().enumerate() {
        let page_obj_num = 4 + 2 * i;
        let content_obj_num = 5 + 2 * i;
        let w_pt = rec.width_mm * MM_TO_PT;
        let h_pt = rec.height_mm * MM_TO_PT;
        let page_dict = format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {w_pt:.2} {h_pt:.2}] /Resources << /Font << /F1 3 0 R >> >> /Contents {content_obj_num} 0 R >>"
        );
        push_obj(&mut out, &mut offsets, page_obj_num, page_dict.as_bytes())?;

        let max_stream_bytes = MAX_PLOT_BYTES.saturating_sub(out.len().saturating_add(xref_reserve + 128));
        if max_stream_bytes < 256 {
            return Err((StatusCode::PAYLOAD_TOO_LARGE, format!("batch PDF exceeds {MAX_PLOT_BYTES} byte cap")));
        }
        let stream = render_sheet_pdf_stream(rec, &snap.active_ids, &snap.elements, &model_elems, req, max_stream_bytes)?;
        offsets.push(out.len());
        out.extend_from_slice(format!("{content_obj_num} 0 obj\n<< /Length {} >>\nstream\n", stream.len()).as_bytes());
        out.extend_from_slice(stream.as_bytes());
        out.extend_from_slice(b"endstream\nendobj\n");
        if out.len().saturating_add(xref_reserve) > MAX_PLOT_BYTES {
            return Err((StatusCode::PAYLOAD_TOO_LARGE, format!("batch PDF exceeds {MAX_PLOT_BYTES} byte cap")));
        }
    }

    let xref_offset = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", total_objs + 1).as_bytes());
    for off in offsets {
        out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n", total_objs + 1).as_bytes());

    if out.len() > MAX_PLOT_BYTES {
        return Err((StatusCode::PAYLOAD_TOO_LARGE, format!("batch PDF exceeds {MAX_PLOT_BYTES} byte cap")));
    }
    Ok(out)
}

pub(crate) async fn batch_plot_sheets_pdf(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<BatchPlotSheetsRequest>,
) -> impl IntoResponse {
    if let Err(e) = require_studio_role(&state, &headers, Role::Viewer) {
        return e.into_response();
    }
    let snap = match snapshot_sheets_for_plot(&state, &req.sheet_ids) {
        Ok(s) => s,
        Err(e) => return e.into_response(),
    };
    let plotted = match tokio::task::spawn_blocking(move || build_multi_sheet_pdf(&snap, &req)).await {
        Ok(r) => r,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, format!("PDF plot worker join failed: {e}")).into_response(),
    };
    match plotted {
        Ok(bytes) => (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, "application/pdf".to_string()),
                (header::CONTENT_DISPOSITION, "attachment; filename=\"revcraft-cd-sheets.pdf\"".to_string()),
            ],
            bytes,
        )
            .into_response(),
        Err(e) => e.into_response(),
    }
}

// ---------------------------------------------------------------------------
// 4. Multi-Sheet Strict AutoCAD DXF R12 (AC1009) Plotter (REST + MCP #366)
// ---------------------------------------------------------------------------

pub(crate) fn sanitize_dxf_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if ch.is_control() {
            continue;
        }
        match ch {
            c if c.is_ascii() => out.push(c),
            '°' => out.push_str(" deg"),
            '±' => out.push_str("+/-"),
            '×' => out.push('x'),
            '–' | '—' => out.push('-'),
            _ => out.push('?'),
        }
    }
    out
}

pub(crate) fn build_multi_sheet_dxf(snap: &PlotSnapshot, req: &BatchPlotSheetsRequest) -> Result<(String, usize), (StatusCode, String)> {
    let model_elems: Vec<&ElementSpec> = snap.elements.iter().filter(|e| is_plottable_model_element(e)).collect();
    let include_dims = req.include_dimensions.unwrap_or(true);
    let include_anns = req.include_annotations.unwrap_or(true);

    let mut dxf = String::with_capacity(16384);
    // Strict DXF R12 HEADER: $ACADVER = AC1009, $MEASUREMENT = 1 (metric), ZERO $INSUNITS
    dxf.push_str("0\nSECTION\n2\nHEADER\n9\n$ACADVER\n1\nAC1009\n9\n$MEASUREMENT\n70\n1\n0\nENDSEC\n");
    // TABLES: LTYPE (CONTINUOUS + DASHED) & AIA LAYERs
    dxf.push_str("0\nSECTION\n2\nTABLES\n");
    dxf.push_str("0\nTABLE\n2\nLTYPE\n70\n2\n");
    dxf.push_str("0\nLTYPE\n2\nCONTINUOUS\n70\n0\n3\nSolid line\n72\n65\n73\n0\n40\n0.0\n");
    dxf.push_str("0\nLTYPE\n2\nDASHED\n70\n0\n3\nDashed __ __ __\n72\n65\n73\n2\n40\n5.0\n49\n3.0\n49\n-2.0\n");
    dxf.push_str("0\nENDTAB\n");
    let layers: [(&str, u8, &str); 7] = [
        ("G-ANNO-TTLB", 7, "CONTINUOUS"),
        ("A-WALL-CUT", 7, "CONTINUOUS"),
        ("A-WALL-PROJ", 8, "CONTINUOUS"),
        ("A-HIDN", 9, "DASHED"),
        ("A-DIMS", 3, "CONTINUOUS"),
        ("A-ANNO-SYMB", 5, "CONTINUOUS"),
        ("A-REVN", 1, "CONTINUOUS"),
    ];
    let _ = writeln!(dxf, "0\nTABLE\n2\nLAYER\n70\n{}", layers.len());
    for (name, color, ltype) in layers {
        let _ = writeln!(dxf, "0\nLAYER\n2\n{name}\n70\n0\n62\n{color}\n6\n{ltype}");
    }
    dxf.push_str("0\nENDTAB\n0\nENDSEC\n");
    dxf.push_str("0\nSECTION\n2\nENTITIES\n");

    let mut entity_count = 0usize;
    let max_w = snap.sheets.iter().map(|s| s.width_mm).fold(0.0_f64, f64::max);
    const DXF_TAIL_RESERVE: usize = 32;

    let emit_rect = |buf: &mut String,
                     count: &mut usize,
                     layer: &str,
                     ltype: Option<&str>,
                     x: f64,
                     y: f64,
                     w: f64,
                     h: f64|
     -> Result<(), (StatusCode, String)> {
        let _ = write!(buf, "0\nPOLYLINE\n8\n{layer}\n");
        if let Some(lt) = ltype {
            let _ = write!(buf, "6\n{lt}\n");
        }
        buf.push_str("66\n1\n70\n1\n");
        for (px, py) in [(x, y), (x + w, y), (x + w, y + h), (x, y + h)] {
            let _ = write!(buf, "0\nVERTEX\n8\n{layer}\n10\n{px:.3}\n20\n{py:.3}\n30\n0.0\n");
        }
        let _ = write!(buf, "0\nSEQEND\n8\n{layer}\n");
        *count += 1;
        if buf.len().saturating_add(DXF_TAIL_RESERVE) > MAX_PLOT_BYTES {
            return Err((StatusCode::PAYLOAD_TOO_LARGE, format!("batch DXF exceeds {MAX_PLOT_BYTES} byte cap")));
        }
        Ok(())
    };
    let emit_line =
        |buf: &mut String, count: &mut usize, layer: &str, x0: f64, y0: f64, x1: f64, y1: f64| -> Result<(), (StatusCode, String)> {
            let _ = write!(buf, "0\nLINE\n8\n{layer}\n10\n{x0:.3}\n20\n{y0:.3}\n30\n0.0\n11\n{x1:.3}\n21\n{y1:.3}\n31\n0.0\n");
            *count += 1;
            if buf.len().saturating_add(DXF_TAIL_RESERVE) > MAX_PLOT_BYTES {
                return Err((StatusCode::PAYLOAD_TOO_LARGE, format!("batch DXF exceeds {MAX_PLOT_BYTES} byte cap")));
            }
            Ok(())
        };
    let emit_text =
        |buf: &mut String, count: &mut usize, layer: &str, x: f64, y: f64, h: f64, text: &str| -> Result<(), (StatusCode, String)> {
            let clean = sanitize_dxf_text(text);
            let _ = write!(buf, "0\nTEXT\n8\n{layer}\n10\n{x:.3}\n20\n{y:.3}\n30\n0.0\n40\n{h:.2}\n1\n{clean}\n");
            *count += 1;
            if buf.len().saturating_add(DXF_TAIL_RESERVE) > MAX_PLOT_BYTES {
                return Err((StatusCode::PAYLOAD_TOO_LARGE, format!("batch DXF exceeds {MAX_PLOT_BYTES} byte cap")));
            }
            Ok(())
        };

    for (sheet_idx, rec) in snap.sheets.iter().enumerate() {
        let x_off = (sheet_idx as f64) * (max_w + 100.0);
        let h_mm = rec.height_mm;
        let dx = |x_mm: f64| x_off + x_mm;
        let dy = |y_svg: f64| h_mm - y_svg;

        // Sheet border + titleblock
        emit_rect(&mut dxf, &mut entity_count, "G-ANNO-TTLB", None, dx(0.0), 0.0, rec.width_mm, h_mm)?;
        let tb_x = rec.width_mm - SHEET_MARGIN_MM - TITLEBLOCK_WIDTH_MM;
        let tb_h = h_mm - 2.0 * SHEET_MARGIN_MM;
        emit_rect(&mut dxf, &mut entity_count, "G-ANNO-TTLB", None, dx(tb_x), SHEET_MARGIN_MM, TITLEBLOCK_WIDTH_MM, tb_h)?;
        emit_text(&mut dxf, &mut entity_count, "G-ANNO-TTLB", dx(tb_x + 4.0), dy(SHEET_MARGIN_MM + 12.0), 4.0, &rec.sheet_number)?;
        emit_text(&mut dxf, &mut entity_count, "G-ANNO-TTLB", dx(tb_x + 4.0), dy(SHEET_MARGIN_MM + 22.0), 3.0, &rec.sheet_name)?;

        for vp in &rec.viewports {
            if !snap.active_ids.contains(&vp.viewport_id) {
                continue;
            }
            let [vx, vy, vw, vh] = vp.box_mm;
            let pad = 8.0;
            let inner_w = (vw - 2.0 * pad).max(10.0);
            let inner_h = (vh - 2.0 * pad - 14.0).max(10.0);
            let vp_x0 = vx + pad;
            let vp_x1 = vx + pad + inner_w;
            let vp_y0 = vy + pad;
            let vp_y1 = vy + pad + inner_h;
            emit_rect(&mut dxf, &mut entity_count, "G-ANNO-TTLB", None, dx(vx), dy(vy + vh), vw, vh)?;
            emit_text(
                &mut dxf,
                &mut entity_count,
                "G-ANNO-TTLB",
                dx(vx + 4.0),
                dy(vy + vh - 4.0),
                2.8,
                &format!("({}) {} [1:{}]", vp.detail_number, vp.title_on_sheet, vp.scale),
            )?;

            if vp.kind != "drafting" {
                let mut vp_eff = vp.clone();
                if let Some(ov) = req.include_hidden_lines {
                    vp_eff.show_hidden_lines = ov;
                }
                let hlr = project_viewport_hlr(&model_elems, &vp_eff);
                if !hlr.items.is_empty() && hlr.max_u > hlr.min_u && hlr.max_v > hlr.min_v {
                    let span_u = (hlr.max_u - hlr.min_u).max(1e-3);
                    let span_v = (hlr.max_v - hlr.min_v).max(1e-3);
                    let scale_mm_per_m = (inner_w / span_u).min(inner_h / span_v);
                    let ox = vp_x0 + 0.5 * (inner_w - span_u * scale_mm_per_m);
                    let oy = vp_y0 + 0.5 * (inner_h - span_v * scale_mm_per_m);

                    for item in &hlr.items {
                        let rx = ox + (item.u0 - hlr.min_u) * scale_mm_per_m;
                        let ry_svg = oy + (hlr.max_v - item.v1) * scale_mm_per_m;
                        let rw = ((item.u1 - item.u0) * scale_mm_per_m).max(0.4);
                        let rh = ((item.v1 - item.v0) * scale_mm_per_m).max(0.4);
                        let (layer, ltype) = match item.visibility {
                            HlrVisibility::Cut => ("A-WALL-CUT", None),
                            HlrVisibility::Projected => ("A-WALL-PROJ", None),
                            HlrVisibility::Hidden => ("A-HIDN", Some("DASHED")),
                        };
                        emit_rect(&mut dxf, &mut entity_count, layer, ltype, dx(rx), dy(ry_svg + rh), rw, rh)?;
                    }

                    if include_dims {
                        for dc in rec.dimension_chains.iter().filter(|d| d.viewport_id == vp.viewport_id) {
                            let Some(live) = project_live_dimension_chain(dc, &snap.elements, &vp.kind) else {
                                continue;
                            };
                            if dc.axis == "horizontal" {
                                let base_y = (oy + (hlr.max_v - live.ref_cross) * scale_mm_per_m).clamp(vp_y0 + 1.0, vp_y1 - 1.0);
                                let (dim_y, ext_dir, text_dy) = if base_y - dc.offset_mm >= vp_y0 + 4.0 {
                                    (base_y - dc.offset_mm, -1.0_f64, -1.8_f64)
                                } else {
                                    ((base_y + dc.offset_mm).min(vp_y1 - 4.0), 1.0_f64, 4.2_f64)
                                };
                                let x0 = ox + (live.stations[0] - hlr.min_u) * scale_mm_per_m;
                                let x1 = ox + (*live.stations.last().unwrap_or(&live.stations[0]) - hlr.min_u) * scale_mm_per_m;
                                emit_line(&mut dxf, &mut entity_count, "A-DIMS", dx(x0), dy(dim_y), dx(x1), dy(dim_y))?;
                                for &st in &live.stations {
                                    let sx = ox + (st - hlr.min_u) * scale_mm_per_m;
                                    emit_line(
                                        &mut dxf,
                                        &mut entity_count,
                                        "A-DIMS",
                                        dx(sx),
                                        dy(base_y),
                                        dx(sx),
                                        dy(dim_y + ext_dir * 2.0),
                                    )?;
                                    emit_line(
                                        &mut dxf,
                                        &mut entity_count,
                                        "A-DIMS",
                                        dx(sx - 1.4),
                                        dy(dim_y + 1.4),
                                        dx(sx + 1.4),
                                        dy(dim_y - 1.4),
                                    )?;
                                }
                                for (idx, seg_lbl) in live.labels.iter().enumerate() {
                                    let mx = 0.5
                                        * ((ox + (live.stations[idx] - hlr.min_u) * scale_mm_per_m)
                                            + (ox + (live.stations[idx + 1] - hlr.min_u) * scale_mm_per_m));
                                    if mx < vp_x0 || mx > vp_x1 {
                                        continue;
                                    }
                                    emit_text(&mut dxf, &mut entity_count, "A-DIMS", dx(mx - 3.0), dy(dim_y + text_dy), 2.5, seg_lbl)?;
                                }
                            } else {
                                let base_x = (ox + (live.ref_cross - hlr.min_u) * scale_mm_per_m).clamp(vp_x0 + 1.0, vp_x1 - 1.0);
                                let (dim_x, ext_dir, text_dx) = if base_x + dc.offset_mm <= vp_x1 - 4.0 {
                                    (base_x + dc.offset_mm, 1.0_f64, 2.2_f64)
                                } else {
                                    ((base_x - dc.offset_mm).max(vp_x0 + 4.0), -1.0_f64, -14.0_f64)
                                };
                                let y0 = oy + (hlr.max_v - live.stations[0]) * scale_mm_per_m;
                                let y1 = oy + (hlr.max_v - *live.stations.last().unwrap_or(&live.stations[0])) * scale_mm_per_m;
                                emit_line(&mut dxf, &mut entity_count, "A-DIMS", dx(dim_x), dy(y0), dx(dim_x), dy(y1))?;
                                for &st in &live.stations {
                                    let sy = oy + (hlr.max_v - st) * scale_mm_per_m;
                                    emit_line(
                                        &mut dxf,
                                        &mut entity_count,
                                        "A-DIMS",
                                        dx(base_x),
                                        dy(sy),
                                        dx(dim_x + ext_dir * 2.0),
                                        dy(sy),
                                    )?;
                                    emit_line(
                                        &mut dxf,
                                        &mut entity_count,
                                        "A-DIMS",
                                        dx(dim_x - 1.4),
                                        dy(sy + 1.4),
                                        dx(dim_x + 1.4),
                                        dy(sy - 1.4),
                                    )?;
                                }
                                for (idx, seg_lbl) in live.labels.iter().enumerate() {
                                    let my = 0.5
                                        * ((oy + (hlr.max_v - live.stations[idx]) * scale_mm_per_m)
                                            + (oy + (hlr.max_v - live.stations[idx + 1]) * scale_mm_per_m));
                                    if my < vp_y0 || my > vp_y1 {
                                        continue;
                                    }
                                    emit_text(
                                        &mut dxf,
                                        &mut entity_count,
                                        "A-DIMS",
                                        dx((dim_x + text_dx).clamp(vp_x0 + 1.0, vp_x1 - 4.0)),
                                        dy(my),
                                        2.5,
                                        seg_lbl,
                                    )?;
                                }
                            }
                        }
                    }
                    if include_anns {
                        crate::phase122::render_dxf_element_tags(
                            &mut dxf,
                            &mut entity_count,
                            x_off,
                            h_mm,
                            &rec.element_tags,
                            vp,
                            &snap.elements,
                            &hlr,
                            ox,
                            oy,
                            scale_mm_per_m,
                            [vp_x0, vp_y0, vp_x1, vp_y1],
                        )?;
                    }
                }
            }
        }

        if include_anns {
            for ann in &rec.annotations {
                let layer = if ann.kind == "revision_cloud" { "A-REVN" } else { "A-ANNO-SYMB" };
                let [ax, ay] = ann.anchor_mm;
                if let Some([ex, ey]) = ann.end_mm {
                    emit_line(&mut dxf, &mut entity_count, layer, dx(ax), dy(ay), dx(ex), dy(ey))?;
                }
                if let Some([bx, by, bw, bh]) = ann.box_mm {
                    emit_rect(&mut dxf, &mut entity_count, layer, None, dx(bx), dy(by + bh), bw, bh)?;
                }
                emit_text(&mut dxf, &mut entity_count, layer, dx(ax + 3.0), dy(ay - 2.0), 2.5, &ann.label)?;
            }
            crate::phase122::render_dxf_keynote_legend(&mut dxf, &mut entity_count, x_off, h_mm, rec)?;
        }
    }

    dxf.push_str("0\nENDSEC\n0\nEOF\n");
    if dxf.len() > MAX_PLOT_BYTES {
        return Err((StatusCode::PAYLOAD_TOO_LARGE, format!("batch DXF exceeds {MAX_PLOT_BYTES} byte cap")));
    }
    Ok((dxf, entity_count))
}

pub(crate) async fn batch_plot_sheets_dxf(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<BatchPlotSheetsRequest>,
) -> impl IntoResponse {
    if let Err(e) = require_studio_role(&state, &headers, Role::Viewer) {
        return e.into_response();
    }
    let snap = match snapshot_sheets_for_plot(&state, &req.sheet_ids) {
        Ok(s) => s,
        Err(e) => return e.into_response(),
    };
    let plotted = match tokio::task::spawn_blocking(move || build_multi_sheet_dxf(&snap, &req)).await {
        Ok(r) => r,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, format!("DXF plot worker join failed: {e}")).into_response(),
    };
    match plotted {
        Ok((dxf, _)) => (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, "application/dxf; charset=utf-8".to_string()),
                (header::CONTENT_DISPOSITION, "attachment; filename=\"revcraft-cd-sheets.dxf\"".to_string()),
            ],
            dxf,
        )
            .into_response(),
        Err(e) => e.into_response(),
    }
}

// ---------------------------------------------------------------------------
// 5. MCP Dispatch Helpers (Tools #364-#366)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct McpViewportProjectionArgs {
    sheet_id: u32,
    viewport_id: u32,
    #[serde(default)]
    cut_plane_m: Option<f64>,
    #[serde(default)]
    view_depth_m: Option<f64>,
    #[serde(default)]
    show_hidden_lines: Option<bool>,
    #[serde(default)]
    poche_cut_fill: Option<bool>,
    #[serde(default)]
    display_style: Option<String>,
}

pub(crate) fn mcp_sheet_viewport_projection(
    state: &StudioState,
    actor: &str,
    role: Role,
    args: Value,
) -> Result<Value, (StatusCode, String)> {
    if !matches!(role, Role::Editor | Role::Admin) {
        return Err((StatusCode::FORBIDDEN, "Editor or Admin role required for revcraft_sheet_viewport_projection".to_string()));
    }
    let parsed: McpViewportProjectionArgs = serde_json::from_value(args)
        .map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid revcraft_sheet_viewport_projection arguments: {e}")))?;
    let req = ViewportProjectionRequest {
        cut_plane_m: parsed.cut_plane_m,
        view_depth_m: parsed.view_depth_m,
        show_hidden_lines: parsed.show_hidden_lines,
        poche_cut_fill: parsed.poche_cut_fill,
        display_style: parsed.display_style,
    };
    let (_, resp) = viewport_projection_inner(state, actor, parsed.sheet_id, parsed.viewport_id, req)?;
    serde_json::to_value(resp).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("serialize projection response failed: {e}")))
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct McpBatchPlotPdfArgs {
    #[serde(default)]
    sheet_ids: Vec<u32>,
    #[serde(default)]
    include_hidden_lines: Option<bool>,
    #[serde(default)]
    include_dimensions: Option<bool>,
    #[serde(default)]
    include_annotations: Option<bool>,
    #[serde(default)]
    monochrome: Option<bool>,
    #[serde(default)]
    include_base64: Option<bool>,
}

pub(crate) fn mcp_sheet_batch_plot_pdf(state: &StudioState, _actor: &str, _role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let parsed: McpBatchPlotPdfArgs = serde_json::from_value(args)
        .map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid revcraft_sheet_batch_plot_pdf arguments: {e}")))?;
    let req = BatchPlotSheetsRequest {
        sheet_ids: parsed.sheet_ids,
        include_hidden_lines: parsed.include_hidden_lines,
        include_dimensions: parsed.include_dimensions,
        include_annotations: parsed.include_annotations,
        monochrome: parsed.monochrome,
    };
    let snap = snapshot_sheets_for_plot(state, &req.sheet_ids)?;
    let pdf_bytes = build_multi_sheet_pdf(&snap, &req)?;
    let sha256 = sha256_hex(&pdf_bytes);
    let sheet_numbers: Vec<String> = snap.sheets.iter().map(|s| s.sheet_number.clone()).collect();
    let mut out = json!({
        "format": "pdf_1_7",
        "sheet_count": snap.sheets.len(),
        "page_count": snap.sheets.len(),
        "sheet_numbers": sheet_numbers,
        "byte_len": pdf_bytes.len(),
        "sha256": sha256,
    });
    if parsed.include_base64.unwrap_or(false) {
        if pdf_bytes.len() > (MAX_PLOT_BYTES * 3) / 4 {
            return Err((
                StatusCode::PAYLOAD_TOO_LARGE,
                format!("base64 PDF response exceeds {MAX_PLOT_BYTES} byte cap; set include_base64=false or use REST /plot/pdf"),
            ));
        }
        out["pdf_base64"] = Value::String(encode_base64_std(&pdf_bytes));
    }
    Ok(out)
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct McpBatchPlotDxfArgs {
    #[serde(default)]
    sheet_ids: Vec<u32>,
    #[serde(default)]
    include_hidden_lines: Option<bool>,
    #[serde(default)]
    include_dimensions: Option<bool>,
    #[serde(default)]
    include_annotations: Option<bool>,
    #[serde(default)]
    include_dxf_text: Option<bool>,
}

pub(crate) fn mcp_sheet_batch_plot_dxf(state: &StudioState, _actor: &str, _role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let parsed: McpBatchPlotDxfArgs = serde_json::from_value(args)
        .map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid revcraft_sheet_batch_plot_dxf arguments: {e}")))?;
    let req = BatchPlotSheetsRequest {
        sheet_ids: parsed.sheet_ids,
        include_hidden_lines: parsed.include_hidden_lines,
        include_dimensions: parsed.include_dimensions,
        include_annotations: parsed.include_annotations,
        monochrome: None,
    };
    let snap = snapshot_sheets_for_plot(state, &req.sheet_ids)?;
    let (dxf, entity_count) = build_multi_sheet_dxf(&snap, &req)?;
    let sha256 = sha256_hex(dxf.as_bytes());
    let sheet_numbers: Vec<String> = snap.sheets.iter().map(|s| s.sheet_number.clone()).collect();
    let mut out = json!({
        "format": "dxf_r12_ac1009",
        "sheet_count": snap.sheets.len(),
        "sheet_numbers": sheet_numbers,
        "entity_count": entity_count,
        "byte_len": dxf.len(),
        "sha256": sha256,
        "measurement_metric": true,
        "insunits_omitted": true,
        "max_sheet_width_mm": round2(snap.sheets.iter().map(|s| s.width_mm).fold(0.0_f64, f64::max)),
    });
    if parsed.include_dxf_text.unwrap_or(false) {
        let escaped_overhead: usize = dxf.bytes().filter(|&b| b == b'\n' || b == b'\r' || b == b'"' || b == b'\\').count();
        if dxf.len().saturating_add(escaped_overhead) > MAX_PLOT_BYTES {
            return Err((
                StatusCode::PAYLOAD_TOO_LARGE,
                format!("JSON-escaped DXF response exceeds {MAX_PLOT_BYTES} byte cap; set include_dxf_text=false or use REST /plot/dxf"),
            ));
        }
        out["dxf_text"] = Value::String(dxf);
    }
    Ok(out)
}
