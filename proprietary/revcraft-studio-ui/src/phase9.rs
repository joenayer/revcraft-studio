//! Phase 9 — 2D Architectural Sheet Plotting (Vector PDF 1.7 + ISO 128 HLR SVG)
//! & Native Parametric Geometric Constraint Solver HTTP/MCP handlers.

use axum::{
    Json,
    extract::{Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use revcraft_cloud_workshare::Role;
use revcraft_engineering::{
    ConstraintElement, ConstraintError, ConstraintSolveOptions, ConstraintSolveReport, ParametricConstraint, SheetSize, ViewPreset,
    draw_floor_plan_svg, draw_hlr_section_svg, export_hlr_section_pdf, export_sheet_pdf, rvt_writer_to_bim_model,
    solve_parametric_constraints,
};
use revcraft_rvt_writer::{ElementSpec, FeetBox};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

use crate::{
    StudioCommand, StudioState, ensure_workset_not_locked_by_other, ft_to_m, is_3d_model_category, m_to_ft, require_studio_role,
    workset_for_category,
};

fn sanitize_err_val(raw: &str) -> String {
    let cleaned: String = raw.chars().filter(|c| !c.is_control()).take(32).collect();
    if raw.chars().count() > 32 { format!("{cleaned}...") } else { cleaned }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StudioSheetView {
    Plan,
    Hlr(ViewPreset),
}

impl StudioSheetView {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Plan => "plan",
            Self::Hlr(ViewPreset::North) => "north",
            Self::Hlr(ViewPreset::South) => "south",
            Self::Hlr(ViewPreset::East) => "east",
            Self::Hlr(ViewPreset::West) => "west",
            Self::Hlr(ViewPreset::SectionAA) => "section-aa",
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct StudioSheetQuery {
    pub(crate) view: Option<String>,
    pub(crate) sheet_size: Option<String>,
    pub(crate) level: Option<String>,
    pub(crate) show_hidden: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioSheetMeta {
    pub format: String,
    pub view: String,
    pub sheet_size: String,
    pub show_hidden: bool,
    pub level: Option<String>,
    pub byte_len: usize,
}

fn parse_sheet_view(raw: Option<&str>) -> Result<StudioSheetView, (StatusCode, String)> {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(StudioSheetView::Plan);
    };
    match s.to_ascii_lowercase().as_str() {
        "plan" => Ok(StudioSheetView::Plan),
        "north" => Ok(StudioSheetView::Hlr(ViewPreset::North)),
        "south" => Ok(StudioSheetView::Hlr(ViewPreset::South)),
        "east" => Ok(StudioSheetView::Hlr(ViewPreset::East)),
        "west" => Ok(StudioSheetView::Hlr(ViewPreset::West)),
        "section" | "section-aa" | "section_aa" => Ok(StudioSheetView::Hlr(ViewPreset::SectionAA)),
        other => Err((
            StatusCode::BAD_REQUEST,
            format!("unsupported view '{}'; expected plan|north|south|east|west|section-aa", sanitize_err_val(other)),
        )),
    }
}

fn parse_sheet_size(raw: Option<&str>) -> Result<SheetSize, (StatusCode, String)> {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(SheetSize::ArchD);
    };
    match s.to_ascii_lowercase().as_str() {
        "arch-d" | "arch_d" | "archd" => Ok(SheetSize::ArchD),
        "ansi-d" | "ansi_d" | "ansid" => Ok(SheetSize::AnsiD),
        "a1" | "iso-a1" => Ok(SheetSize::A1),
        "a3" | "iso-a3" => Ok(SheetSize::A3),
        other => {
            Err((StatusCode::BAD_REQUEST, format!("unsupported sheet_size '{}'; expected arch-d|ansi-d|a1|a3", sanitize_err_val(other))))
        }
    }
}

fn parse_level_filter(raw: Option<&str>) -> Result<Option<String>, (StatusCode, String)> {
    let Some(s) = raw else {
        return Ok(None);
    };
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.chars().count() > 64 || trimmed.chars().any(|c| c.is_control()) {
        return Err((StatusCode::BAD_REQUEST, "level must be 1..=64 non-control characters".to_string()));
    }
    Ok(Some(trimmed.to_string()))
}

/// Bridges the live Studio `RvtWriter` into a `revcraft_engineering::BimModel` and enriches
/// `model.rooms` with Studio's catalog room names, marks, and exact detected room polygons.
pub(crate) fn build_studio_bim_model(state: &StudioState) -> Result<revcraft_engineering::bim::BimModel, (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let mut model = rvt_writer_to_bim_model(&w);
    for room in model.rooms.values_mut() {
        let Ok(eid) = u32::try_from(room.id) else {
            continue;
        };
        if let Some(meta) = cat.element_meta.get(&eid) {
            if !meta.comments.trim().is_empty() {
                room.name = meta.comments.trim().to_string();
            }
            if !meta.mark.trim().is_empty() {
                room.number = meta.mark.trim().to_string();
            }
        }
        if let Some(geom) = cat.room_geometry.get(&eid) {
            if geom.polygon_m.len() >= 3 {
                room.boundary = geom.polygon_m.iter().map(|p| revcraft_engineering::geom::Vec2::new(p[0], p[1])).collect();
            }
            if geom.height_m.is_finite() && geom.height_m > 0.1 {
                room.height_m = geom.height_m;
            }
        }
    }
    Ok(model)
}

/// Renders a pure-Rust Vector PDF 1.7 architectural drawing sheet (`application/pdf`)
/// in memory inside `tokio::task::spawn_blocking` after dropping the `writer` read lock.
pub(crate) async fn render_studio_sheet_pdf_async(
    state: &StudioState,
    query: &StudioSheetQuery,
) -> Result<(Vec<u8>, StudioSheetMeta), (StatusCode, String)> {
    let view = parse_sheet_view(query.view.as_deref())?;
    let sheet_size = parse_sheet_size(query.sheet_size.as_deref())?;
    let level = parse_level_filter(query.level.as_deref())?;
    let show_hidden = query.show_hidden.unwrap_or(false);

    let model = build_studio_bim_model(state)?;

    let level_for_worker = level.clone();
    let pdf_bytes = tokio::task::spawn_blocking(move || match view {
        StudioSheetView::Plan => export_sheet_pdf(&model, level_for_worker.as_deref(), sheet_size),
        StudioSheetView::Hlr(preset) => export_hlr_section_pdf(&model, preset, sheet_size, show_hidden),
    })
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("sheet PDF worker task failed: {e}")))?;

    let meta = StudioSheetMeta {
        format: "pdf".to_string(),
        view: view.as_str().to_string(),
        sheet_size: sheet_size.label().to_string(),
        show_hidden,
        level,
        byte_len: pdf_bytes.len(),
    };
    Ok((pdf_bytes, meta))
}

/// Renders an ISO 128 HLR architectural floor plan, elevation, or section SVG
/// (`image/svg+xml`) in memory inside `tokio::task::spawn_blocking`.
pub(crate) async fn render_studio_hlr_svg_async(
    state: &StudioState,
    query: &StudioSheetQuery,
) -> Result<(String, StudioSheetMeta), (StatusCode, String)> {
    let view = parse_sheet_view(query.view.as_deref())?;
    let sheet_size = parse_sheet_size(query.sheet_size.as_deref())?;
    let level = parse_level_filter(query.level.as_deref())?;
    let show_hidden = query.show_hidden.unwrap_or(false);

    let model = build_studio_bim_model(state)?;

    let level_for_worker = level.clone();
    let svg = tokio::task::spawn_blocking(move || match view {
        StudioSheetView::Plan => draw_floor_plan_svg(&model, level_for_worker.as_deref()),
        StudioSheetView::Hlr(preset) => draw_hlr_section_svg(&model, preset, show_hidden),
    })
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("sheet SVG worker task failed: {e}")))?;

    let meta = StudioSheetMeta {
        format: "svg".to_string(),
        view: view.as_str().to_string(),
        sheet_size: sheet_size.label().to_string(),
        show_hidden,
        level,
        byte_len: svg.len(),
    };
    Ok((svg, meta))
}

pub(crate) async fn export_studio_sheet_pdf(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Query(query): Query<StudioSheetQuery>,
) -> Result<Response, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let (bytes, meta) = render_studio_sheet_pdf_async(&state, &query).await?;
    let filename = format!("revcraft-sheet-{}.pdf", meta.view);
    Ok((
        [
            (header::CONTENT_TYPE, "application/pdf".to_string()),
            (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{filename}\"")),
        ],
        bytes,
    )
        .into_response())
}

pub(crate) async fn export_studio_hlr_svg(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Query(query): Query<StudioSheetQuery>,
) -> Result<Response, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let (svg, meta) = render_studio_hlr_svg_async(&state, &query).await?;
    let filename = format!("revcraft-hlr-{}.svg", meta.view);
    Ok((
        [
            (header::CONTENT_TYPE, "image/svg+xml; charset=utf-8".to_string()),
            (header::CONTENT_DISPOSITION, format!("inline; filename=\"{filename}\"")),
        ],
        svg,
    )
        .into_response())
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct StudioConstraintSolveRequest {
    pub(crate) constraints: Vec<ParametricConstraint>,
    #[serde(default)]
    pub(crate) options: ConstraintSolveOptions,
    #[serde(default)]
    pub(crate) apply: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioConstraintSolveResponse {
    pub applied: bool,
    pub applied_count: usize,
    pub report: ConstraintSolveReport,
}

fn parse_studio_elem_id(raw: &str) -> Option<u32> {
    raw.strip_prefix("el-").unwrap_or(raw).parse::<u32>().ok().filter(|&id| id > 0)
}

fn collect_constraint_element_ids(constraints: &[ParametricConstraint]) -> BTreeSet<String> {
    let mut ids = BTreeSet::new();
    for c in constraints {
        match c {
            ParametricConstraint::Pin { element_id, .. } | ParametricConstraint::DimensionSize { element_id, .. } => {
                ids.insert(element_id.clone());
            }
            ParametricConstraint::Align { reference_id, target_id, .. } | ParametricConstraint::Offset { reference_id, target_id, .. } => {
                ids.insert(reference_id.clone());
                ids.insert(target_id.clone());
            }
            ParametricConstraint::LockedDimension { element_a, element_b, .. } => {
                ids.insert(element_a.clone());
                ids.insert(element_b.clone());
            }
            ParametricConstraint::EqualityChain { element_ids, .. } => {
                for eid in element_ids {
                    ids.insert(eid.clone());
                }
            }
        }
    }
    ids
}

/// HTTP handler for `POST /api/studio/constraints/solve`.
/// Enforces `Role::Viewer` for dry-run (`apply: false`) and `Role::Editor` for
/// live mutation (`apply: true`). Note: `--read-only` is scoped to the MCP
/// stdio/CLI server (`revcraft-studio-mcp`); the HTTP server enforces RBAC.
pub(crate) async fn solve_studio_constraints(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<StudioConstraintSolveRequest>,
) -> Result<Json<StudioConstraintSolveResponse>, (StatusCode, String)> {
    let required_role = if req.apply { Role::Editor } else { Role::Viewer };
    let principal = require_studio_role(&state, &headers, required_role)?;
    Ok(Json(solve_studio_constraints_async(&state, &principal.user, req).await?))
}

/// Snapshots live Studio elements under a brief read lock, solves parametric
/// constraints inside `tokio::task::spawn_blocking`, and when `apply == true`
/// verifies convergence, discipline workset leases, and unchanged starting
/// bounds before atomically mutating in canonical `writer -> history -> catalog`
/// lock order with 1-step Undo/Redo support.
pub(crate) async fn solve_studio_constraints_async(
    state: &StudioState,
    actor: &str,
    req: StudioConstraintSolveRequest,
) -> Result<StudioConstraintSolveResponse, (StatusCode, String)> {
    if req.constraints.is_empty() {
        return Err((StatusCode::BAD_REQUEST, "constraints list must not be empty".to_string()));
    }
    req.options.validate().map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;

    // Snapshot elements under a brief read lock, then drop before blocking solve.
    type SnapshotBoundsMap = BTreeMap<String, ([f64; 3], [f64; 3])>;
    let (elements, snapshot_bounds): (Vec<ConstraintElement>, SnapshotBoundsMap) = {
        let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
        let mut elems = Vec::new();
        let mut bounds = BTreeMap::new();
        for e in w.elements.iter().filter(|e| e.placed && is_3d_model_category(e.category)) {
            let eid = format!("el-{}", e.id);
            let min = [ft_to_m(e.bbox.min[0]), ft_to_m(e.bbox.min[1]), ft_to_m(e.bbox.min[2])];
            let max = [ft_to_m(e.bbox.max[0]), ft_to_m(e.bbox.max[1]), ft_to_m(e.bbox.max[2])];
            if min.iter().chain(max.iter()).all(|v| v.is_finite())
                && (0..3).all(|i| (max[i] - min[i]) >= revcraft_engineering::constraints::MIN_DIM_M)
            {
                bounds.insert(eid.clone(), (min, max));
                elems.push(ConstraintElement { id: eid, min, max, pinned: false });
            }
        }
        (elems, bounds)
    };

    let referenced_ids = collect_constraint_element_ids(&req.constraints);
    let constraints = req.constraints;
    let options = req.options;
    let report = tokio::task::spawn_blocking(move || solve_parametric_constraints(&elements, &constraints, &options))
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("constraint solver task failed: {e}")))?
        .map_err(|e: ConstraintError| (StatusCode::BAD_REQUEST, e.to_string()))?;

    if !req.apply {
        return Ok(StudioConstraintSolveResponse { applied: false, applied_count: 0, report });
    }

    // Fail closed when constraints are not satisfied (Revit-style guardrail).
    if !report.converged || !report.conflicts.is_empty() {
        let ids: Vec<&str> = report.conflicts.iter().map(|c| c.constraint_id.as_str()).collect();
        return Err((
            StatusCode::UNPROCESSABLE_ENTITY,
            format!(
                "constraints are not satisfied (max_residual_m={:.6}, conflicts=[{}]); model was not modified",
                report.max_residual_m,
                ids.join(", ")
            ),
        ));
    }

    if report.moved_elements.is_empty() {
        return Ok(StudioConstraintSolveResponse { applied: true, applied_count: 0, report });
    }

    // Acquire locks in canonical order: writer -> history -> catalog.
    // Re-verify ALL referenced elements' starting bounds (CAS) and check live
    // discipline workset leases atomically under the write lock (eliminates TOCTOU).
    let applied_count = {
        let mut w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
        let mut history = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
        let _catalog = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

        // CAS-verify every element referenced by any constraint (anchors + targets).
        for ref_id in &referenced_ids {
            let Some(&(snap_min, snap_max)) = snapshot_bounds.get(ref_id) else {
                return Err((StatusCode::CONFLICT, format!("referenced element '{ref_id}' missing from snapshot")));
            };
            let Some(num_id) = parse_studio_elem_id(ref_id) else {
                return Err((StatusCode::CONFLICT, format!("invalid studio element id '{ref_id}'")));
            };
            let Some(cur) = w.elements.iter().find(|e| e.id == num_id && e.placed) else {
                return Err((StatusCode::CONFLICT, format!("element '{ref_id}' was removed or unplaced during constraint solve")));
            };
            let cur_min = [ft_to_m(cur.bbox.min[0]), ft_to_m(cur.bbox.min[1]), ft_to_m(cur.bbox.min[2])];
            let cur_max = [ft_to_m(cur.bbox.max[0]), ft_to_m(cur.bbox.max[1]), ft_to_m(cur.bbox.max[2])];
            let stale = (0..3).any(|i| (cur_min[i] - snap_min[i]).abs() > 1e-4 || (cur_max[i] - snap_max[i]).abs() > 1e-4);
            if stale {
                return Err((
                    StatusCode::CONFLICT,
                    format!("referenced element '{ref_id}' changed concurrently during constraint solve; retry"),
                ));
            }
        }

        // Pre-validate every moved element and collect live touched worksets.
        let mut touched_worksets = BTreeSet::new();
        let mut planned: Vec<(usize, ElementSpec, ElementSpec)> = Vec::with_capacity(report.moved_elements.len());
        for delta in &report.moved_elements {
            let Some(num_id) = parse_studio_elem_id(&delta.element_id) else {
                return Err((StatusCode::CONFLICT, format!("invalid studio element id '{}'", delta.element_id)));
            };
            let Some(idx) = w.elements.iter().position(|e| e.id == num_id && e.placed) else {
                return Err((
                    StatusCode::CONFLICT,
                    format!("element '{}' was removed or unplaced during constraint solve", delta.element_id),
                ));
            };
            let before = w.elements[idx].clone();
            touched_worksets.insert(workset_for_category(before.category));
            let cur_min = [ft_to_m(before.bbox.min[0]), ft_to_m(before.bbox.min[1]), ft_to_m(before.bbox.min[2])];
            let cur_max = [ft_to_m(before.bbox.max[0]), ft_to_m(before.bbox.max[1]), ft_to_m(before.bbox.max[2])];
            let stale = (0..3).any(|i| (cur_min[i] - delta.old_min[i]).abs() > 1e-4 || (cur_max[i] - delta.old_max[i]).abs() > 1e-4);
            if stale {
                return Err((
                    StatusCode::CONFLICT,
                    format!("element '{}' changed concurrently during constraint solve; retry", delta.element_id),
                ));
            }
            let mut after = before.clone();
            after.bbox = FeetBox {
                min: [m_to_ft(delta.new_min[0]), m_to_ft(delta.new_min[1]), m_to_ft(delta.new_min[2])],
                max: [m_to_ft(delta.new_max[0]), m_to_ft(delta.new_max[1]), m_to_ft(delta.new_max[2])],
            };
            planned.push((idx, before, after));
        }

        // Check workset leases atomically under write lock (SQLite-backed; does not
        // acquire writer/history/catalog locks, so canonical lock order is preserved).
        for ws in &touched_worksets {
            ensure_workset_not_locked_by_other(state, actor, ws)?;
        }

        let mut changes = Vec::with_capacity(planned.len());
        for (idx, before, after) in planned {
            w.elements[idx] = after.clone();
            changes.push((before, after));
        }
        let count = changes.len();
        history.push_undo(StudioCommand::BatchUpdated { changes, transform_changes: Vec::new() });
        count
    };

    state.emit_studio_event(
        "constraints_applied",
        actor,
        None,
        Some(format!("Applied {} parametric constraints ({} elements updated).", report.constraint_count, applied_count)),
    );

    Ok(StudioConstraintSolveResponse { applied: true, applied_count, report })
}
