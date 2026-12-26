//! Phase 26: Multi-Wall Layout Generator (`revit-walls-from-description`),
//! Keynotes & CSI Spec Legend, and Structural Steel Connections (AISC 360-22 J3.7).
//!
//! All mutating handlers enforce RBAC (`Editor+`), pre-lock discipline workset
//! leases (strictly before acquiring `writer`/`history`/`catalog` write locks),
//! finite coordinate/dimension bounds, 1-step atomic Undo/Redo, and WS broadcast.

use std::collections::{BTreeMap, BTreeSet};

use axum::Json;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use revcraft_cloud_workshare::Role;
use revcraft_rvt_writer::{
    BoltGrade, CategoryId, ElementSpec, FeetBox, KeynoteEntrySpec, KeynoteNumbering, KeynoteTagSpec, RvtWriter, SteelConnectionKind,
    StructuralConnectionSpec,
};
use serde::{Deserialize, Serialize};

use crate::{
    MAX_COORD_M, MAX_DIM_M, MAX_STUDIO_ELEMENTS, MIN_DIM_M, StudioCommand, StudioElementMetadata, StudioState,
    ensure_workset_not_locked_by_other, m_to_ft, require_studio_role, workset_for_category,
};

fn escape_csv_cell(s: &str) -> String {
    let trimmed = s.trim_start();
    let needs_formula_guard = matches!(trimmed.as_bytes().first(), Some(b'=' | b'+' | b'-' | b'@' | b'\t' | b'\r'));
    let safe = if needs_formula_guard { format!("'{s}") } else { s.to_string() };
    if safe.contains([',', '"', '\n', '\r']) { format!("\"{}\"", safe.replace('"', "\"\"")) } else { safe }
}

fn escape_md_cell(s: &str) -> String {
    s.replace('\\', "\\\\").replace('|', "\\|").replace(['\n', '\r'], " ")
}

fn next_phase26_id(w: &RvtWriter) -> Result<u32, (StatusCode, String)> {
    let mut max_id = 4000u32;
    for e in &w.elements {
        max_id = max_id.max(e.id);
    }
    for s in &w.area_schemes {
        max_id = max_id.max(s.id);
    }
    for a in &w.areas {
        max_id = max_id.max(a.id);
    }
    for asm in &w.assemblies {
        max_id = max_id.max(asm.id);
    }
    for t in &w.keynote_tags {
        max_id = max_id.max(t.id);
    }
    for sc in &w.structural_connections {
        max_id = max_id.max(sc.id);
    }
    for l in &w.levels {
        max_id = max_id.max(l.id);
    }
    for v in &w.views {
        max_id = max_id.max(v.id);
    }
    for sh in &w.sheets {
        max_id = max_id.max(sh.id);
    }
    max_id.checked_add(1).ok_or_else(|| (StatusCode::CONFLICT, "element ID space exhausted".to_string()))
}

// ============================================================================
// 1. Multi-Wall Layout Generator (skill: revit-walls-from-description)
// ============================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WallLayoutSegmentInput {
    pub start_m: [f64; 2],
    pub end_m: [f64; 2],
    pub name: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateWallLayoutRequest {
    pub level_id: Option<u32>,
    pub height_m: Option<f64>,
    pub thickness_m: Option<f64>,
    pub type_id: Option<u32>,
    pub structural: Option<bool>,
    pub dry_run: Option<bool>,
    pub segments: Vec<WallLayoutSegmentInput>,
}

#[derive(Debug, Clone, Serialize)]
pub struct WallLayoutSegmentDto {
    pub index: usize,
    pub wall_id: Option<u32>,
    pub name: String,
    pub start_m: [f64; 2],
    pub end_m: [f64; 2],
    pub length_m: f64,
    pub height_m: f64,
    pub thickness_m: f64,
    pub yaw_deg: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct WallLayoutResponse {
    pub dry_run: bool,
    pub level_id: u32,
    pub level_name: String,
    pub structural: bool,
    pub segment_count: usize,
    pub total_length_m: f64,
    pub closed_loop: bool,
    pub created_wall_ids: Vec<u32>,
    pub segments: Vec<WallLayoutSegmentDto>,
    pub undo_depth: usize,
}

struct ValidatedWallSegment {
    name: String,
    start_m: [f64; 2],
    end_m: [f64; 2],
    length_m: f64,
    yaw_deg: f64,
}

fn check_layout_xy(label: &str, pt: [f64; 2]) -> Result<(), (StatusCode, String)> {
    if !pt[0].is_finite() || !pt[1].is_finite() {
        return Err((StatusCode::BAD_REQUEST, format!("{label} coordinates must be finite")));
    }
    if pt[0].abs() > MAX_COORD_M || pt[1].abs() > MAX_COORD_M {
        return Err((StatusCode::BAD_REQUEST, format!("{label} coordinates must be within +/-{MAX_COORD_M} m")));
    }
    Ok(())
}

fn is_closed_wall_loop(segments: &[WallLayoutSegmentInput]) -> bool {
    if segments.len() < 3 {
        return false;
    }
    let tol = 1e-3;
    for i in 0..segments.len() {
        let cur_end = segments[i].end_m;
        let next_start = segments[(i + 1) % segments.len()].start_m;
        if (cur_end[0] - next_start[0]).hypot(cur_end[1] - next_start[1]) > tol {
            return false;
        }
    }
    true
}

pub(crate) async fn create_studio_wall_layout(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateWallLayoutRequest>,
) -> Result<Response, (StatusCode, String)> {
    let principal = require_studio_role(&state, &headers, Role::Editor)?;
    let resp = create_studio_wall_layout_inner(&state, &principal.user, req)?;
    let status = if resp.dry_run { StatusCode::OK } else { StatusCode::CREATED };
    Ok((status, Json(resp)).into_response())
}

pub(crate) fn create_studio_wall_layout_inner(
    state: &StudioState,
    actor: &str,
    req: CreateWallLayoutRequest,
) -> Result<WallLayoutResponse, (StatusCode, String)> {
    if req.segments.is_empty() || req.segments.len() > 64 {
        return Err((StatusCode::BAD_REQUEST, "segments must contain between 1 and 64 wall segments".to_string()));
    }
    let height_m = req.height_m.unwrap_or(3.0);
    if !height_m.is_finite() || !(MIN_DIM_M..=MAX_DIM_M).contains(&height_m) {
        return Err((StatusCode::BAD_REQUEST, format!("height_m must be finite within {MIN_DIM_M}..={MAX_DIM_M} m")));
    }
    let thickness_m = req.thickness_m.unwrap_or(0.2);
    if !thickness_m.is_finite() || !(0.05..=2.0).contains(&thickness_m) {
        return Err((StatusCode::BAD_REQUEST, "thickness_m must be finite within 0.05..=2.0 m".to_string()));
    }
    let structural = req.structural.unwrap_or(false);
    let dry_run = req.dry_run.unwrap_or(false);

    let mut total_length_m = 0.0;
    let mut validated: Vec<ValidatedWallSegment> = Vec::with_capacity(req.segments.len());
    for (idx, seg) in req.segments.iter().enumerate() {
        check_layout_xy(&format!("segments[{idx}].start_m"), seg.start_m)?;
        check_layout_xy(&format!("segments[{idx}].end_m"), seg.end_m)?;
        let dx = seg.end_m[0] - seg.start_m[0];
        let dy = seg.end_m[1] - seg.start_m[1];
        let len = dx.hypot(dy);
        if len < 0.05 {
            return Err((StatusCode::BAD_REQUEST, format!("segments[{idx}] length ({len:.4} m) must be >= 0.05 m")));
        }
        let yaw_deg = dy.atan2(dx).to_degrees();
        let name = seg
            .name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .unwrap_or_else(|| format!("Wall Segment {}", idx + 1));
        if name.len() > 160 || name.chars().any(char::is_control) {
            return Err((StatusCode::BAD_REQUEST, format!("segments[{idx}].name must be <= 160 printable characters")));
        }
        total_length_m += len;
        validated.push(ValidatedWallSegment { name, start_m: seg.start_m, end_m: seg.end_m, length_m: len, yaw_deg });
    }
    let closed_loop = is_closed_wall_loop(&req.segments);

    // Resolve level & optional type under read lock first (strict lock-ordering discipline).
    let (level_id, level_name, base_elev_m) = {
        let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
        let lv = match req.level_id {
            Some(lid) => {
                w.levels.iter().find(|l| l.id == lid).ok_or_else(|| (StatusCode::BAD_REQUEST, format!("unknown level_id {lid}")))?
            }
            None => w
                .levels
                .first()
                .ok_or_else(|| (StatusCode::BAD_REQUEST, "model has no levels; specify or create a level first".to_string()))?,
        };
        if let Some(tid) = req.type_id {
            let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
            if !cat.families.contains_key(&tid) {
                return Err((StatusCode::BAD_REQUEST, format!("unknown type_id {tid}")));
            }
        }
        (lv.id, lv.name.clone(), lv.elevation_feet * 0.3048)
    };

    if dry_run {
        let segments = validated
            .into_iter()
            .enumerate()
            .map(|(index, seg)| WallLayoutSegmentDto {
                index,
                wall_id: None,
                name: seg.name,
                start_m: seg.start_m,
                end_m: seg.end_m,
                length_m: seg.length_m,
                height_m,
                thickness_m,
                yaw_deg: seg.yaw_deg,
            })
            .collect();
        let undo_depth = state.history.read().map(|h| h.undo_stack.len()).unwrap_or(0);
        return Ok(WallLayoutResponse {
            dry_run: true,
            level_id,
            level_name,
            structural,
            segment_count: req.segments.len(),
            total_length_m,
            closed_loop,
            created_wall_ids: Vec::new(),
            segments,
            undo_depth,
        });
    }

    let mut worksets: Vec<&'static str> = vec!["Architecture"];
    if structural {
        worksets.push("Structure");
    }
    for &ws in &worksets {
        ensure_workset_not_locked_by_other(state, actor, ws)?;
    }

    // Lock order strictly matches lib.rs: writer -> history -> catalog
    let mut w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    // Re-verify level, optional type, and element count bound under write lock before mutating.
    if !w.levels.iter().any(|l| l.id == level_id) {
        return Err((StatusCode::BAD_REQUEST, format!("level_id {level_id} no longer exists")));
    }
    if let Some(tid) = req.type_id
        && !cat.families.contains_key(&tid)
    {
        return Err((StatusCode::BAD_REQUEST, format!("type_id {tid} no longer exists")));
    }
    if w.elements.len().saturating_add(validated.len()) > MAX_STUDIO_ELEMENTS {
        return Err((StatusCode::BAD_REQUEST, format!("wall layout would exceed element limit ({MAX_STUDIO_ELEMENTS})")));
    }

    let mut created_elements: Vec<ElementSpec> = Vec::with_capacity(validated.len());
    let mut created_metas: Vec<(u32, StudioElementMetadata)> = Vec::with_capacity(validated.len());
    let mut created_wall_ids: Vec<u32> = Vec::with_capacity(validated.len());
    let mut seg_dtos: Vec<WallLayoutSegmentDto> = Vec::with_capacity(validated.len());

    let mut next_id = next_phase26_id(&w)?;
    let half_t = 0.5 * thickness_m;
    let z0 = base_elev_m;
    let z1 = base_elev_m + height_m;

    for (index, seg) in validated.into_iter().enumerate() {
        let ValidatedWallSegment { name, start_m, end_m, length_m, yaw_deg } = seg;
        let id = next_id;
        next_id = next_id.checked_add(1).ok_or_else(|| (StatusCode::CONFLICT, "element id overflow".to_string()))?;

        let dx = end_m[0] - start_m[0];
        let dy = end_m[1] - start_m[1];
        let nx = -dy / length_m * half_t;
        let ny = dx / length_m * half_t;
        let corners = [
            [start_m[0] + nx, start_m[1] + ny],
            [start_m[0] - nx, start_m[1] - ny],
            [end_m[0] + nx, end_m[1] + ny],
            [end_m[0] - nx, end_m[1] - ny],
        ];
        let min_x = corners.iter().map(|c| c[0]).fold(f64::INFINITY, f64::min);
        let max_x = corners.iter().map(|c| c[0]).fold(f64::NEG_INFINITY, f64::max);
        let min_y = corners.iter().map(|c| c[1]).fold(f64::INFINITY, f64::min);
        let max_y = corners.iter().map(|c| c[1]).fold(f64::NEG_INFINITY, f64::max);

        let elem = ElementSpec {
            id,
            category: CategoryId::Wall,
            placed: true,
            bbox: FeetBox { min: [m_to_ft(min_x), m_to_ft(min_y), m_to_ft(z0)], max: [m_to_ft(max_x), m_to_ft(max_y), m_to_ft(z1)] },
            refs: vec![u64::from(level_id)],
        };
        let meta = StudioElementMetadata {
            type_id: req.type_id,
            mark: name.clone(),
            level_name: level_name.clone(),
            comments: format!("WallLayout: L={length_m:.2}m T={thickness_m:.2}m structural={structural}"),
            unit_cost_override_usd: None,
            yaw_rad: Some(yaw_deg.to_radians()),
            host_wall_id: None,
        };

        w.add_element(elem.clone());
        cat.element_meta.insert(id, meta.clone());
        created_elements.push(elem);
        created_metas.push((id, meta));
        created_wall_ids.push(id);
        seg_dtos.push(WallLayoutSegmentDto { index, wall_id: Some(id), name, start_m, end_m, length_m, height_m, thickness_m, yaw_deg });
    }

    hist.push_undo(StudioCommand::WallLayoutCreated { elements: created_elements, metas: created_metas, worksets });
    let undo_depth = hist.undo_stack.len();
    drop(cat);
    drop(hist);
    drop(w);

    state.emit_studio_event(
        "wall_layout_created",
        actor,
        created_wall_ids.first().copied(),
        Some(format!("{} walls, total {:.2} m, closed_loop={}", created_wall_ids.len(), total_length_m, closed_loop)),
    );

    Ok(WallLayoutResponse {
        dry_run: false,
        level_id,
        level_name,
        structural,
        segment_count: seg_dtos.len(),
        total_length_m,
        closed_loop,
        created_wall_ids,
        segments: seg_dtos,
        undo_depth,
    })
}

// ============================================================================
// 2. Keynotes & CSI Spec Legend
// ============================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateKeynoteRequest {
    pub key: String,
    pub text: String,
    pub parent_key: Option<String>,
    pub view_id: u32,
    pub host_element_id: Option<u32>,
    pub leader_x_m: f64,
    pub leader_y_m: f64,
    pub leader_end_x_m: Option<f64>,
    pub leader_end_y_m: Option<f64>,
    pub numbering: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeynoteListQuery {
    pub view_id: Option<u32>,
    pub format: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct KeynoteEntryDto {
    pub key: String,
    pub text: String,
    pub parent_key: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct KeynoteTagDto {
    pub id: u32,
    pub view_id: u32,
    pub host_element_id: Option<u32>,
    pub keynote_key: String,
    pub head_xy_m: [f64; 2],
    pub leader_end_xy_m: Option<[f64; 2]>,
    pub numbering: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct CreateKeynoteResponse {
    pub entry_created: bool,
    pub entry: KeynoteEntryDto,
    pub tag: KeynoteTagDto,
    pub undo_depth: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct KeynoteLegendResponse {
    pub view_id_filter: Option<u32>,
    pub entry_count: usize,
    pub tag_count: usize,
    pub entries: Vec<KeynoteEntryDto>,
    pub tags: Vec<KeynoteTagDto>,
}

fn parse_keynote_numbering(raw: Option<&str>) -> Result<KeynoteNumbering, (StatusCode, String)> {
    match raw.unwrap_or("ByKeynote").trim().to_ascii_lowercase().as_str() {
        "bykeynote" | "by_keynote" | "keynote" => Ok(KeynoteNumbering::ByKeynote),
        "bysheet" | "by_sheet" | "sheet" => Ok(KeynoteNumbering::BySheet),
        other => Err((StatusCode::BAD_REQUEST, format!("invalid numbering '{other}'; expected ByKeynote or BySheet"))),
    }
}

fn keynote_numbering_label(n: KeynoteNumbering) -> &'static str {
    match n {
        KeynoteNumbering::ByKeynote => "ByKeynote",
        KeynoteNumbering::BySheet => "BySheet",
    }
}

pub(crate) async fn create_studio_keynote(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateKeynoteRequest>,
) -> Result<(StatusCode, Json<CreateKeynoteResponse>), (StatusCode, String)> {
    let principal = require_studio_role(&state, &headers, Role::Editor)?;
    let resp = create_studio_keynote_inner(&state, &principal.user, req)?;
    Ok((StatusCode::CREATED, Json(resp)))
}

pub(crate) fn create_studio_keynote_inner(
    state: &StudioState,
    actor: &str,
    req: CreateKeynoteRequest,
) -> Result<CreateKeynoteResponse, (StatusCode, String)> {
    let key = req.key.trim().to_string();
    let text = req.text.trim().to_string();
    if key.is_empty() || key.len() > 64 {
        return Err((StatusCode::BAD_REQUEST, "key must be non-empty and <= 64 characters".to_string()));
    }
    if text.is_empty() || text.len() > 400 {
        return Err((StatusCode::BAD_REQUEST, "text must be non-empty and <= 400 characters".to_string()));
    }
    let parent_key = req.parent_key.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(ToString::to_string);
    if parent_key.as_deref() == Some(key.as_str()) {
        return Err((StatusCode::BAD_REQUEST, "parent_key cannot equal key".to_string()));
    }
    check_layout_xy("leader_xy_m", [req.leader_x_m, req.leader_y_m])?;
    let leader_end_xy_m = match (req.leader_end_x_m, req.leader_end_y_m) {
        (Some(x), Some(y)) => {
            check_layout_xy("leader_end_xy_m", [x, y])?;
            Some([x, y])
        }
        (None, None) => None,
        _ => return Err((StatusCode::BAD_REQUEST, "leader_end_x_m and leader_end_y_m must both be provided or both omitted".to_string())),
    };
    let numbering = parse_keynote_numbering(req.numbering.as_deref())?;

    // Resolve required worksets under read lock BEFORE acquiring write locks.
    let required_ws: Vec<&'static str> = {
        let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
        if !w.views.iter().any(|v| v.id == req.view_id) {
            return Err((StatusCode::BAD_REQUEST, format!("unknown view_id {}", req.view_id)));
        }
        let mut ws_set: BTreeSet<&'static str> = BTreeSet::new();
        ws_set.insert("Architecture");
        if let Some(hid) = req.host_element_id {
            let elem = w
                .elements
                .iter()
                .find(|e| e.id == hid)
                .ok_or_else(|| (StatusCode::BAD_REQUEST, format!("unknown host_element_id {hid}")))?;
            ws_set.insert(workset_for_category(elem.category));
        }
        ws_set.into_iter().collect()
    };

    for &ws in &required_ws {
        ensure_workset_not_locked_by_other(state, actor, ws)?;
    }

    let mut w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;

    if !w.views.iter().any(|v| v.id == req.view_id) {
        return Err((StatusCode::BAD_REQUEST, format!("view_id {} no longer exists", req.view_id)));
    }
    if let Some(hid) = req.host_element_id
        && !w.elements.iter().any(|e| e.id == hid)
    {
        return Err((StatusCode::BAD_REQUEST, format!("host_element_id {hid} no longer exists")));
    }

    let existing_entry = w.keynote_entries.iter().find(|e| e.key == key).cloned();
    let (entry_created, created_entry_opt, final_entry) = if let Some(ex) = existing_entry {
        (false, None, ex)
    } else {
        let spec = KeynoteEntrySpec { key: key.clone(), text, parent_key };
        spec.validate().map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
        w.add_keynote_entry(spec.clone());
        (true, Some(spec.clone()), spec)
    };

    let tag_id = next_phase26_id(&w)?;
    let tag_spec = KeynoteTagSpec {
        id: tag_id,
        view_id: req.view_id,
        host_element_id: req.host_element_id,
        keynote_key: key.clone(),
        head_xy_m: [req.leader_x_m, req.leader_y_m],
        leader_end_xy_m,
        numbering,
        partition_id: None,
    };
    tag_spec.validate().map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
    w.add_keynote_tag(tag_spec.clone());

    hist.push_undo(StudioCommand::KeynoteCreated { entry_spec: created_entry_opt, tag_spec: tag_spec.clone(), worksets: required_ws });
    let undo_depth = hist.undo_stack.len();
    drop(hist);
    drop(w);

    state.emit_studio_event("keynote_created", actor, Some(tag_id), Some(format!("key={} view_id={}", final_entry.key, req.view_id)));

    Ok(CreateKeynoteResponse {
        entry_created,
        entry: KeynoteEntryDto { key: final_entry.key, text: final_entry.text, parent_key: final_entry.parent_key },
        tag: KeynoteTagDto {
            id: tag_spec.id,
            view_id: tag_spec.view_id,
            host_element_id: tag_spec.host_element_id,
            keynote_key: tag_spec.keynote_key,
            head_xy_m: tag_spec.head_xy_m,
            leader_end_xy_m: tag_spec.leader_end_xy_m,
            numbering: keynote_numbering_label(tag_spec.numbering).to_string(),
        },
        undo_depth,
    })
}

pub(crate) async fn get_studio_keynotes(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Query(q): Query<KeynoteListQuery>,
) -> Result<Response, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let resp = get_studio_keynotes_inner(&state, q.view_id)?;
    match q.format.as_deref().unwrap_or("json").trim().to_ascii_lowercase().as_str() {
        "json" => Ok(Json(resp).into_response()),
        "csv" => {
            let mut out = String::from("Key,Text,ParentKey,TagCount\n");
            let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
            for t in &resp.tags {
                *counts.entry(t.keynote_key.as_str()).or_insert(0) += 1;
            }
            for e in &resp.entries {
                let c = counts.get(e.key.as_str()).copied().unwrap_or(0);
                out.push_str(&format!(
                    "{},{},{},{}\n",
                    escape_csv_cell(&e.key),
                    escape_csv_cell(&e.text),
                    escape_csv_cell(e.parent_key.as_deref().unwrap_or("")),
                    c
                ));
            }
            Ok(([(header::CONTENT_TYPE, "text/csv; charset=utf-8")], out).into_response())
        }
        "md" | "markdown" => {
            let mut out = format!(
                "### Revit Keynotes & CSI Spec Legend\n\n- **Keynote Entries**: {}\n- **Placed Tags**: {}\n\n| Key | Specification Text | Parent Key |\n| --- | --- | --- |\n",
                resp.entry_count, resp.tag_count
            );
            for e in &resp.entries {
                out.push_str(&format!(
                    "| {} | {} | {} |\n",
                    escape_md_cell(&e.key),
                    escape_md_cell(&e.text),
                    escape_md_cell(e.parent_key.as_deref().unwrap_or("—"))
                ));
            }
            Ok(([(header::CONTENT_TYPE, "text/markdown; charset=utf-8")], out).into_response())
        }
        other => Err((StatusCode::BAD_REQUEST, format!("invalid format '{other}'; expected json, csv, or md"))),
    }
}

pub(crate) fn get_studio_keynotes_inner(state: &StudioState, view_id: Option<u32>) -> Result<KeynoteLegendResponse, (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let tags: Vec<KeynoteTagDto> = w
        .keynote_tags
        .iter()
        .filter(|t| view_id.is_none_or(|vid| t.view_id == vid))
        .map(|t| KeynoteTagDto {
            id: t.id,
            view_id: t.view_id,
            host_element_id: t.host_element_id,
            keynote_key: t.keynote_key.clone(),
            head_xy_m: t.head_xy_m,
            leader_end_xy_m: t.leader_end_xy_m,
            numbering: keynote_numbering_label(t.numbering).to_string(),
        })
        .collect();
    let active_keys: BTreeSet<&str> = tags.iter().map(|t| t.keynote_key.as_str()).collect();
    let entries: Vec<KeynoteEntryDto> = w
        .keynote_entries
        .iter()
        .filter(|e| view_id.is_none() || active_keys.contains(e.key.as_str()))
        .map(|e| KeynoteEntryDto { key: e.key.clone(), text: e.text.clone(), parent_key: e.parent_key.clone() })
        .collect();
    Ok(KeynoteLegendResponse { view_id_filter: view_id, entry_count: entries.len(), tag_count: tags.len(), entries, tags })
}

// ============================================================================
// 3. Structural Steel Connections & AISC 360-22 J3.7
// ============================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateSteelConnectionRequest {
    pub name: String,
    pub kind: String,
    pub primary_member_id: u32,
    pub secondary_member_id: Option<u32>,
    pub origin_m: Option<[f64; 3]>,
    pub bolt_grade: Option<String>,
    pub bolt_diameter_mm: Option<f64>,
    pub bolt_count: u16,
    pub plate_thickness_mm: Option<f64>,
    pub weld_size_mm: Option<f64>,
    pub design_shear_kn: Option<f64>,
    pub design_tension_kn: Option<f64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SteelConnectionListQuery {
    pub format: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SteelConnectionDto {
    pub id: u32,
    pub name: String,
    pub kind: String,
    pub primary_member_id: u32,
    pub secondary_member_id: Option<u32>,
    pub origin_m: [f64; 3],
    pub bolt_grade: String,
    pub bolt_diameter_mm: f64,
    pub bolt_count: u16,
    pub plate_thickness_mm: f64,
    pub weld_size_mm: f64,
    pub design_shear_kn: f64,
    pub design_tension_kn: f64,
    pub phi_rn_shear_kn: f64,
    pub phi_rn_tension_kn: f64,
    pub shear_ratio: f64,
    pub tension_ratio: f64,
    pub combined_utilization: f64,
    pub passes_aisc_j37: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct CreateSteelConnectionResponse {
    pub connection: SteelConnectionDto,
    pub connection_count: usize,
    pub undo_depth: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct SteelConnectionScheduleResponse {
    pub connection_count: usize,
    pub passing_count: usize,
    pub failing_count: usize,
    pub max_utilization: f64,
    pub connections: Vec<SteelConnectionDto>,
}

fn parse_connection_kind(raw: &str) -> Result<SteelConnectionKind, (StatusCode, String)> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "sheartab" | "shear_tab" | "shear-tab" => Ok(SteelConnectionKind::ShearTab),
        "momentendplate" | "moment_end_plate" | "moment-end-plate" => Ok(SteelConnectionKind::MomentEndPlate),
        "baseplate" | "base_plate" | "base-plate" => Ok(SteelConnectionKind::BasePlate),
        "gussetbrace" | "gusset_brace" | "gusset-brace" => Ok(SteelConnectionKind::GussetBrace),
        "spliceplate" | "splice_plate" | "splice-plate" => Ok(SteelConnectionKind::SplicePlate),
        other => Err((
            StatusCode::BAD_REQUEST,
            format!("invalid connection kind '{other}'; expected ShearTab, MomentEndPlate, BasePlate, GussetBrace, or SplicePlate"),
        )),
    }
}

fn connection_kind_name(k: SteelConnectionKind) -> &'static str {
    match k {
        SteelConnectionKind::ShearTab => "ShearTab",
        SteelConnectionKind::MomentEndPlate => "MomentEndPlate",
        SteelConnectionKind::BasePlate => "BasePlate",
        SteelConnectionKind::GussetBrace => "GussetBrace",
        SteelConnectionKind::SplicePlate => "SplicePlate",
    }
}

fn parse_bolt_grade(raw: Option<&str>) -> Result<BoltGrade, (StatusCode, String)> {
    match raw.unwrap_or("A325").trim().to_ascii_lowercase().as_str() {
        "a325" | "astm a325" | "f3125-a325" => Ok(BoltGrade::A325),
        "a490" | "astm a490" | "f3125-a490" => Ok(BoltGrade::A490),
        "iso8_8" | "iso8.8" | "8.8" => Ok(BoltGrade::Iso8_8),
        "iso10_9" | "iso10.9" | "10.9" => Ok(BoltGrade::Iso10_9),
        other => Err((StatusCode::BAD_REQUEST, format!("invalid bolt_grade '{other}'; expected A325, A490, Iso8_8, or Iso10_9"))),
    }
}

fn bolt_grade_name(g: BoltGrade) -> &'static str {
    match g {
        BoltGrade::A325 => "A325",
        BoltGrade::A490 => "A490",
        BoltGrade::Iso8_8 => "Iso8_8",
        BoltGrade::Iso10_9 => "Iso10_9",
    }
}

/// Evaluates AISC 360-22 Section J3.7 Eq. J3-3a LRFD bolt-group shear, tension,
/// and bilinear combined interaction (`phi = 0.75`, matching `phase13.rs`).
pub(crate) fn evaluate_aisc_j37(spec: &StructuralConnectionSpec) -> SteelConnectionDto {
    let ab_mm2 = std::f64::consts::FRAC_PI_4 * spec.bolt_diameter_mm * spec.bolt_diameter_mm;
    let n = f64::from(spec.bolt_count);
    let phi = 0.75;
    let phi_rn_shear_kn = (phi * spec.bolt_grade.nominal_shear_mpa() * ab_mm2 * n) / 1000.0;
    let phi_rn_tension_kn = (phi * spec.bolt_grade.nominal_tensile_mpa() * ab_mm2 * n) / 1000.0;
    let shear_ratio = if phi_rn_shear_kn > 0.0 { spec.design_shear_kn / phi_rn_shear_kn } else { f64::INFINITY };
    let tension_ratio = if phi_rn_tension_kn > 0.0 { spec.design_tension_kn / phi_rn_tension_kn } else { f64::INFINITY };
    // AISC 360-22 §J3.7 Eq. J3-3a: F'_nt / F_nt = min(1.3 - f_rv / (phi * F_nv), 1.0)
    let combined_utilization = if spec.design_tension_kn == 0.0 {
        shear_ratio
    } else {
        let reduced_t_factor = (1.3 - shear_ratio).min(1.0);
        let combined_tension_ratio = if reduced_t_factor <= 0.0 { f64::INFINITY } else { tension_ratio / reduced_t_factor };
        shear_ratio.max(combined_tension_ratio)
    };
    let passes_aisc_j37 = combined_utilization <= 1.0;

    SteelConnectionDto {
        id: spec.id,
        name: spec.name.clone(),
        kind: connection_kind_name(spec.kind).to_string(),
        primary_member_id: spec.primary_member_id,
        secondary_member_id: spec.secondary_member_id,
        origin_m: spec.origin_m,
        bolt_grade: bolt_grade_name(spec.bolt_grade).to_string(),
        bolt_diameter_mm: spec.bolt_diameter_mm,
        bolt_count: spec.bolt_count,
        plate_thickness_mm: spec.plate_thickness_mm,
        weld_size_mm: spec.weld_size_mm,
        design_shear_kn: spec.design_shear_kn,
        design_tension_kn: spec.design_tension_kn,
        phi_rn_shear_kn,
        phi_rn_tension_kn,
        shear_ratio,
        tension_ratio,
        combined_utilization,
        passes_aisc_j37,
    }
}

pub(crate) async fn create_studio_steel_connection(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateSteelConnectionRequest>,
) -> Result<(StatusCode, Json<CreateSteelConnectionResponse>), (StatusCode, String)> {
    let principal = require_studio_role(&state, &headers, Role::Editor)?;
    let resp = create_studio_steel_connection_inner(&state, &principal.user, req)?;
    Ok((StatusCode::CREATED, Json(resp)))
}

pub(crate) fn create_studio_steel_connection_inner(
    state: &StudioState,
    actor: &str,
    req: CreateSteelConnectionRequest,
) -> Result<CreateSteelConnectionResponse, (StatusCode, String)> {
    let name = req.name.trim().to_string();
    if name.is_empty() || name.len() > 160 {
        return Err((StatusCode::BAD_REQUEST, "name must be non-empty and <= 160 characters".to_string()));
    }
    let kind = parse_connection_kind(&req.kind)?;
    let bolt_grade = parse_bolt_grade(req.bolt_grade.as_deref())?;
    if req.bolt_count == 0 || req.bolt_count > 64 {
        return Err((StatusCode::BAD_REQUEST, "bolt_count must be between 1 and 64".to_string()));
    }
    let bolt_diameter_mm = req.bolt_diameter_mm.unwrap_or(19.05);
    if !bolt_diameter_mm.is_finite() || !(6.0..=64.0).contains(&bolt_diameter_mm) {
        return Err((StatusCode::BAD_REQUEST, "bolt_diameter_mm must be finite within 6.0..=64.0 mm".to_string()));
    }
    let plate_thickness_mm = req.plate_thickness_mm.unwrap_or(12.7);
    if !plate_thickness_mm.is_finite() || !(3.0..=100.0).contains(&plate_thickness_mm) {
        return Err((StatusCode::BAD_REQUEST, "plate_thickness_mm must be finite within 3.0..=100.0 mm".to_string()));
    }
    let weld_size_mm = req.weld_size_mm.unwrap_or(6.0);
    if !weld_size_mm.is_finite() || !(0.0..=50.0).contains(&weld_size_mm) {
        return Err((StatusCode::BAD_REQUEST, "weld_size_mm must be finite within 0.0..=50.0 mm".to_string()));
    }
    let design_shear_kn = req.design_shear_kn.unwrap_or(0.0);
    let design_tension_kn = req.design_tension_kn.unwrap_or(0.0);
    if !design_shear_kn.is_finite() || design_shear_kn < 0.0 || !design_tension_kn.is_finite() || design_tension_kn < 0.0 {
        return Err((StatusCode::BAD_REQUEST, "design_shear_kn and design_tension_kn must be finite and >= 0".to_string()));
    }
    if req.secondary_member_id == Some(req.primary_member_id) {
        return Err((StatusCode::BAD_REQUEST, "secondary_member_id cannot equal primary_member_id".to_string()));
    }
    if let Some(o) = req.origin_m
        && (!o[0].is_finite()
            || !o[1].is_finite()
            || !o[2].is_finite()
            || o[0].abs() > MAX_COORD_M
            || o[1].abs() > MAX_COORD_M
            || o[2].abs() > MAX_COORD_M)
    {
        return Err((StatusCode::BAD_REQUEST, format!("origin_m must be finite within +/-{MAX_COORD_M} m")));
    }

    // Validate members & infer default origin under read lock BEFORE acquiring write locks.
    let inferred_origin_m = {
        let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
        let prim = w
            .elements
            .iter()
            .find(|e| e.id == req.primary_member_id)
            .ok_or_else(|| (StatusCode::BAD_REQUEST, format!("unknown primary_member_id {}", req.primary_member_id)))?;
        if let Some(sec_id) = req.secondary_member_id
            && !w.elements.iter().any(|e| e.id == sec_id)
        {
            return Err((StatusCode::BAD_REQUEST, format!("unknown secondary_member_id {sec_id}")));
        }
        req.origin_m.unwrap_or([
            0.5 * (prim.bbox.min[0] + prim.bbox.max[0]) * 0.3048,
            0.5 * (prim.bbox.min[1] + prim.bbox.max[1]) * 0.3048,
            0.5 * (prim.bbox.min[2] + prim.bbox.max[2]) * 0.3048,
        ])
    };

    ensure_workset_not_locked_by_other(state, actor, "Structure")?;

    let mut w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;

    if !w.elements.iter().any(|e| e.id == req.primary_member_id) {
        return Err((StatusCode::BAD_REQUEST, format!("primary_member_id {} no longer exists", req.primary_member_id)));
    }
    if let Some(sec_id) = req.secondary_member_id
        && !w.elements.iter().any(|e| e.id == sec_id)
    {
        return Err((StatusCode::BAD_REQUEST, format!("secondary_member_id {sec_id} no longer exists")));
    }

    let id = next_phase26_id(&w)?;
    let spec = StructuralConnectionSpec {
        id,
        name,
        kind,
        primary_member_id: req.primary_member_id,
        secondary_member_id: req.secondary_member_id,
        origin_m: inferred_origin_m,
        bolt_grade,
        bolt_diameter_mm,
        bolt_count: req.bolt_count,
        plate_thickness_mm,
        weld_size_mm,
        design_shear_kn,
        design_tension_kn,
        partition_id: None,
    };
    spec.validate().map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
    let dto = evaluate_aisc_j37(&spec);

    w.add_structural_connection(spec.clone());
    let connection_count = w.structural_connections.len();
    hist.push_undo(StudioCommand::SteelConnectionCreated { spec });
    let undo_depth = hist.undo_stack.len();
    drop(hist);
    drop(w);

    state.emit_studio_event(
        "steel_connection_created",
        actor,
        Some(id),
        Some(format!("{} ({}) D/C={:.3} pass={}", dto.name, dto.kind, dto.combined_utilization, dto.passes_aisc_j37)),
    );

    Ok(CreateSteelConnectionResponse { connection: dto, connection_count, undo_depth })
}

pub(crate) async fn get_studio_steel_connections(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Query(q): Query<SteelConnectionListQuery>,
) -> Result<Response, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let resp = get_studio_steel_connections_inner(&state)?;
    match q.format.as_deref().unwrap_or("json").trim().to_ascii_lowercase().as_str() {
        "json" => Ok(Json(resp).into_response()),
        "csv" => {
            let mut out = String::from(
                "ConnectionId,Name,Kind,PrimaryId,SecondaryId,BoltGrade,Bolts,Diam_mm,DesignV_kN,DesignT_kN,PhiRnV_kN,PhiRnT_kN,CombinedDC,PassesAISCJ37\n",
            );
            for c in &resp.connections {
                out.push_str(&format!(
                    "{},{},{},{},{},{},{},{:.2},{:.1},{:.1},{:.1},{:.1},{:.3},{}\n",
                    c.id,
                    escape_csv_cell(&c.name),
                    c.kind,
                    c.primary_member_id,
                    c.secondary_member_id.map_or_else(String::new, |s| s.to_string()),
                    c.bolt_grade,
                    c.bolt_count,
                    c.bolt_diameter_mm,
                    c.design_shear_kn,
                    c.design_tension_kn,
                    c.phi_rn_shear_kn,
                    c.phi_rn_tension_kn,
                    c.combined_utilization,
                    c.passes_aisc_j37
                ));
            }
            Ok(([(header::CONTENT_TYPE, "text/csv; charset=utf-8")], out).into_response())
        }
        "md" | "markdown" => {
            let mut out = format!(
                "### Structural Steel Connections (AISC 360-22 J3.7)\n\n- **Connections**: {} ({} pass, {} fail)\n- **Max Combined D/C**: {:.3}\n\n| Connection | Kind | Bolts | phiRn_V (kN) | phiRn_T (kN) | D/C | Status |\n| --- | --- | --- | ---: | ---: | ---: | --- |\n",
                resp.connection_count, resp.passing_count, resp.failing_count, resp.max_utilization
            );
            for c in &resp.connections {
                out.push_str(&format!(
                    "| {} | {} | {}x M{:.1} {} | {:.1} | {:.1} | {:.3} | {} |\n",
                    escape_md_cell(&c.name),
                    c.kind,
                    c.bolt_count,
                    c.bolt_diameter_mm,
                    c.bolt_grade,
                    c.phi_rn_shear_kn,
                    c.phi_rn_tension_kn,
                    c.combined_utilization,
                    if c.passes_aisc_j37 { "PASS" } else { "OVERSTRESSED" }
                ));
            }
            Ok(([(header::CONTENT_TYPE, "text/markdown; charset=utf-8")], out).into_response())
        }
        other => Err((StatusCode::BAD_REQUEST, format!("invalid format '{other}'; expected json, csv, or md"))),
    }
}

pub(crate) fn get_studio_steel_connections_inner(state: &StudioState) -> Result<SteelConnectionScheduleResponse, (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let connections: Vec<SteelConnectionDto> = w.structural_connections.iter().map(evaluate_aisc_j37).collect();
    let passing_count = connections.iter().filter(|c| c.passes_aisc_j37).count();
    let failing_count = connections.len().saturating_sub(passing_count);
    let max_utilization = connections.iter().map(|c| c.combined_utilization).fold(0.0_f64, f64::max);
    Ok(SteelConnectionScheduleResponse { connection_count: connections.len(), passing_count, failing_count, max_utilization, connections })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closed_wall_loop_detects_open_vs_closed_chains() {
        let closed = vec![
            WallLayoutSegmentInput { start_m: [0.0, 0.0], end_m: [4.0, 0.0], name: None },
            WallLayoutSegmentInput { start_m: [4.0, 0.0], end_m: [4.0, 3.0], name: None },
            WallLayoutSegmentInput { start_m: [4.0, 3.0], end_m: [0.0, 0.0], name: None },
        ];
        assert!(is_closed_wall_loop(&closed));

        let open = vec![
            WallLayoutSegmentInput { start_m: [0.0, 0.0], end_m: [4.0, 0.0], name: None },
            WallLayoutSegmentInput { start_m: [4.0, 0.0], end_m: [4.0, 3.0], name: None },
        ];
        assert!(!is_closed_wall_loop(&open));

        let open_3_gap = vec![
            WallLayoutSegmentInput { start_m: [0.0, 0.0], end_m: [4.0, 0.0], name: None },
            WallLayoutSegmentInput { start_m: [4.0, 0.0], end_m: [4.0, 3.0], name: None },
            WallLayoutSegmentInput { start_m: [4.0, 3.0], end_m: [0.5, 0.0], name: None },
        ];
        assert!(!is_closed_wall_loop(&open_3_gap));
    }

    #[test]
    fn aisc_j37_bilinear_catches_combined_overstress_that_srss_would_miss() {
        // Compute exact capacity for 4x 19.05mm A325 bolts so shear_ratio=0.70, tension_ratio=0.65.
        // SRSS would give hypot(0.70, 0.65)=0.955 (false PASS); AISC J3-3a gives 0.65/(1.3-0.70)=1.083 (FAIL).
        let ab = std::f64::consts::FRAC_PI_4 * 19.05_f64 * 19.05_f64;
        let phi_rn_v = 0.75 * BoltGrade::A325.nominal_shear_mpa() * ab * 4.0 / 1000.0;
        let phi_rn_t = 0.75 * BoltGrade::A325.nominal_tensile_mpa() * ab * 4.0 / 1000.0;
        let spec = StructuralConnectionSpec {
            id: 101,
            name: "Bilinear J3-3a Check".to_string(),
            kind: SteelConnectionKind::MomentEndPlate,
            primary_member_id: 1,
            secondary_member_id: Some(2),
            origin_m: [0.0, 0.0, 3.0],
            bolt_grade: BoltGrade::A325,
            bolt_diameter_mm: 19.05,
            bolt_count: 4,
            plate_thickness_mm: 16.0,
            weld_size_mm: 8.0,
            design_shear_kn: 0.70 * phi_rn_v,
            design_tension_kn: 0.65 * phi_rn_t,
            partition_id: None,
        };
        let dto = evaluate_aisc_j37(&spec);
        assert!(!dto.passes_aisc_j37, "AISC J3-3a bilinear interaction must flag 0.70V + 0.65T as overstressed");
        assert!((dto.combined_utilization - (0.65 / 0.60)).abs() < 1e-6);
    }

    #[test]
    fn aisc_j37_flags_overstressed_bolt_group() {
        let spec = StructuralConnectionSpec {
            id: 100,
            name: "Overloaded Tab".to_string(),
            kind: SteelConnectionKind::ShearTab,
            primary_member_id: 1,
            secondary_member_id: Some(2),
            origin_m: [0.0, 0.0, 3.0],
            bolt_grade: BoltGrade::A325,
            bolt_diameter_mm: 19.05,
            bolt_count: 2,
            plate_thickness_mm: 10.0,
            weld_size_mm: 6.0,
            design_shear_kn: 350.0,
            design_tension_kn: 50.0,
            partition_id: None,
        };
        let dto = evaluate_aisc_j37(&spec);
        assert!(!dto.passes_aisc_j37);
        assert!(dto.combined_utilization > 1.0);
    }
}
