//! Wave 28 — buildingSMART 5-Stage IFC Conformance Validator (`GET/POST /api/studio/ifc/validate`)
//! and Atomic 1-Step Undo/Redo Batch Wall Layout (`POST /api/studio/walls/batch`) with
//! multi-unit conversion (`m`/`mm`/`cm`/`ft`/`in`) and closed-loop corner snapping.
//!
//! Grounded directly in `.agents/skills/ifc-agents-file-validator/SKILL.md` and
//! `.agents/skills/revit-walls-from-description/SKILL.md`.

use axum::Json;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use revcraft_cloud_workshare::Role;
use serde::{Deserialize, Serialize};

use crate::phase26::{CreateWallLayoutRequest, WallLayoutSegmentDto, WallLayoutSegmentInput, create_studio_wall_layout_inner};
use crate::phase45::{ValidateIfcFileRequest, ValidationIssue, ValidationStageReport, validate_ifc_file_inner};
use crate::{StudioState, require_studio_role};

const MAX_SNAP_TOLERANCE_M: f64 = 0.5;
const DEFAULT_SNAP_TOLERANCE_M: f64 = 0.05;
const MAX_BATCH_WALL_SEGMENTS: usize = 64;

// ============================================================================
// 1. 5-Stage buildingSMART IFC Conformance Validator (GET/POST /api/studio/ifc/validate)
// ============================================================================

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StudioIfcValidateQuery {
    #[serde(default)]
    pub expected_schema: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StudioIfcValidateRequest {
    #[serde(default)]
    pub step_text: Option<String>,
    #[serde(default)]
    pub expected_schema: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct StrictSeverityTriage {
    pub errors_invalidate: bool,
    pub warnings_invalidate: bool,
    pub bsdd_status: String,
}

#[derive(Debug, Serialize)]
pub struct StudioIfcValidateResponse {
    pub source: String,
    pub conformant: bool,
    pub detected_schema: Option<String>,
    pub entity_count: usize,
    pub stages: Vec<ValidationStageReport>,
    pub errors: Vec<ValidationIssue>,
    pub warnings: Vec<ValidationIssue>,
    pub recommended_skills: Vec<String>,
    pub strict_severity_triage: StrictSeverityTriage,
}

pub(crate) async fn validate_studio_ifc_inner(
    state: &StudioState,
    req: StudioIfcValidateRequest,
) -> Result<StudioIfcValidateResponse, (StatusCode, String)> {
    let expected_schema = req.expected_schema;
    let (source, step_text) = match req.step_text {
        Some(raw) => {
            if raw.trim().is_empty() {
                return Err((StatusCode::BAD_REQUEST, "step_text must not be empty".to_string()));
            }
            if raw.len() > crate::phase45::MAX_STEP_BYTES {
                return Err((
                    StatusCode::PAYLOAD_TOO_LARGE,
                    format!("step_text exceeds maximum size ({} bytes)", crate::phase45::MAX_STEP_BYTES),
                ));
            }
            ("step_text".to_string(), raw)
        }
        None => {
            let st = state.clone();
            let exported = tokio::task::spawn_blocking(move || -> Result<String, (StatusCode, String)> {
                let w = st.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
                let cat = st.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
                let ifc = w.export_ifc4().map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("ifc4 export failed: {e}")))?;
                Ok(crate::phase127::enrich_ifc4_with_studio_semantics(&ifc.step_text, &w, &cat))
            })
            .await
            .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "IFC4 export task panicked".to_string()))??;
            ("active_model".to_string(), exported)
        }
    };

    let inner_req = ValidateIfcFileRequest { step_text, expected_schema };
    let mut report = tokio::task::spawn_blocking(move || validate_ifc_file_inner(inner_req))
        .await
        .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "IFC validation task panicked".to_string()))??;

    // Enforce buildingSMART severity triage invariants explicitly:
    // - Stage 5 (bSDD) MUST always be "disabled" (never "pass") in offline clean-room mode.
    // - Errors invalidate conformance; warnings never invalidate conformance.
    for stage in &mut report.stages {
        if stage.stage == 5 {
            stage.status = "disabled".to_string();
        }
    }
    let conformant = report.errors.is_empty();

    Ok(StudioIfcValidateResponse {
        source,
        conformant,
        detected_schema: report.detected_schema,
        entity_count: report.entity_count,
        stages: report.stages,
        errors: report.errors,
        warnings: report.warnings,
        recommended_skills: report.recommended_skills,
        strict_severity_triage: StrictSeverityTriage {
            errors_invalidate: true,
            warnings_invalidate: false,
            bsdd_status: "disabled".to_string(),
        },
    })
}

pub(crate) async fn handle_studio_ifc_validate_get(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Query(q): Query<StudioIfcValidateQuery>,
) -> Response {
    if let Err((st, msg)) = require_studio_role(&state, &headers, Role::Viewer) {
        return (st, msg).into_response();
    }
    let req = StudioIfcValidateRequest { step_text: None, expected_schema: q.expected_schema };
    match validate_studio_ifc_inner(&state, req).await {
        Ok(resp) => (StatusCode::OK, Json(resp)).into_response(),
        Err((st, msg)) => (st, msg).into_response(),
    }
}

pub(crate) async fn handle_studio_ifc_validate_post(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<StudioIfcValidateRequest>,
) -> Response {
    if let Err((st, msg)) = require_studio_role(&state, &headers, Role::Viewer) {
        return (st, msg).into_response();
    }
    match validate_studio_ifc_inner(&state, req).await {
        Ok(resp) => (StatusCode::OK, Json(resp)).into_response(),
        Err((st, msg)) => (st, msg).into_response(),
    }
}

// ============================================================================
// 2. Atomic 1-Step Undo/Redo Batch Wall Layout (POST /api/studio/walls/batch)
// ============================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BatchWallSegmentInput {
    pub start: [f64; 2],
    pub end: [f64; 2],
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BatchWallLayoutRequest {
    #[serde(default)]
    pub units: Option<String>,
    #[serde(default)]
    pub level_id: Option<u32>,
    #[serde(default)]
    pub height: Option<f64>,
    #[serde(default)]
    pub thickness: Option<f64>,
    #[serde(default)]
    pub type_id: Option<u32>,
    #[serde(default)]
    pub structural: Option<bool>,
    #[serde(default)]
    pub dry_run: Option<bool>,
    #[serde(default)]
    pub snap_corners: Option<bool>,
    #[serde(default)]
    pub snap_tolerance_m: Option<f64>,
    pub segments: Vec<BatchWallSegmentInput>,
}

#[derive(Debug, Clone, Serialize)]
pub struct BatchWallLayoutResponse {
    pub units: String,
    pub unit_scale_to_m: f64,
    pub snap_corners: bool,
    pub snap_tolerance_m: f64,
    pub snapped_corners: usize,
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

fn parse_length_unit(raw: Option<&str>) -> Result<(&'static str, f64), (StatusCode, String)> {
    match raw.map(str::trim).unwrap_or("m").to_ascii_lowercase().as_str() {
        "m" | "meter" | "meters" | "metre" | "metres" => Ok(("m", 1.0)),
        "mm" | "millimeter" | "millimeters" | "millimetre" | "millimetres" => Ok(("mm", 0.001)),
        "cm" | "centimeter" | "centimeters" | "centimetre" | "centimetres" => Ok(("cm", 0.01)),
        "ft" | "foot" | "feet" => Ok(("ft", 0.3048)),
        "in" | "inch" | "inches" => Ok(("in", 0.0254)),
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported units '{other}' (supported: m, mm, cm, ft, in)"))),
    }
}

fn scale_xy(label: &str, pt: [f64; 2], scale: f64) -> Result<[f64; 2], (StatusCode, String)> {
    if !pt[0].is_finite() || !pt[1].is_finite() {
        return Err((StatusCode::BAD_REQUEST, format!("{label} coordinates must be finite")));
    }
    let out = [pt[0] * scale, pt[1] * scale];
    if !out[0].is_finite() || !out[1].is_finite() {
        return Err((StatusCode::BAD_REQUEST, format!("{label} coordinates overflow after unit conversion")));
    }
    Ok(out)
}

pub(crate) fn batch_create_studio_walls_inner(
    state: &StudioState,
    actor: &str,
    req: BatchWallLayoutRequest,
) -> Result<BatchWallLayoutResponse, (StatusCode, String)> {
    let (units_canonical, scale) = parse_length_unit(req.units.as_deref())?;
    if req.segments.is_empty() || req.segments.len() > MAX_BATCH_WALL_SEGMENTS {
        return Err((StatusCode::BAD_REQUEST, format!("segments must contain between 1 and {MAX_BATCH_WALL_SEGMENTS} wall segments")));
    }

    let snap_corners = req.snap_corners.unwrap_or(true);
    let snap_tolerance_m = req.snap_tolerance_m.unwrap_or(DEFAULT_SNAP_TOLERANCE_M);
    if !snap_tolerance_m.is_finite() || !(0.0..=MAX_SNAP_TOLERANCE_M).contains(&snap_tolerance_m) {
        return Err((StatusCode::BAD_REQUEST, format!("snap_tolerance_m must be finite within 0.0..={MAX_SNAP_TOLERANCE_M} m")));
    }

    let height_m = match req.height {
        Some(h) => {
            if !h.is_finite() {
                return Err((StatusCode::BAD_REQUEST, "height must be finite".to_string()));
            }
            Some(h * scale)
        }
        None => None,
    };
    let thickness_m = match req.thickness {
        Some(t) => {
            if !t.is_finite() {
                return Err((StatusCode::BAD_REQUEST, "thickness must be finite".to_string()));
            }
            Some(t * scale)
        }
        None => None,
    };

    let mut converted: Vec<WallLayoutSegmentInput> = Vec::with_capacity(req.segments.len());
    for (idx, seg) in req.segments.iter().enumerate() {
        let start_m = scale_xy(&format!("segments[{idx}].start"), seg.start, scale)?;
        let end_m = scale_xy(&format!("segments[{idx}].end"), seg.end, scale)?;
        converted.push(WallLayoutSegmentInput { start_m, end_m, name: seg.name.clone() });
    }

    // Deterministic closed-loop / chained corner snapping within snap_tolerance_m
    let mut snapped_corners = 0usize;
    if snap_corners && converted.len() >= 2 && snap_tolerance_m > 0.0 {
        let n = converted.len();
        let pair_count = if n >= 3 { n } else { n - 1 };
        for i in 0..pair_count {
            let next = (i + 1) % n;
            let e = converted[i].end_m;
            let s = converted[next].start_m;
            let dist = (e[0] - s[0]).hypot(e[1] - s[1]);
            if dist > 1e-9 && dist <= snap_tolerance_m {
                let mid = [(e[0] + s[0]) * 0.5, (e[1] + s[1]) * 0.5];
                converted[i].end_m = mid;
                converted[next].start_m = mid;
                snapped_corners += 1;
            }
        }
    }

    let layout_req = CreateWallLayoutRequest {
        level_id: req.level_id,
        height_m,
        thickness_m,
        type_id: req.type_id,
        structural: req.structural,
        dry_run: req.dry_run,
        segments: converted,
    };

    let inner = create_studio_wall_layout_inner(state, actor, layout_req)?;

    Ok(BatchWallLayoutResponse {
        units: units_canonical.to_string(),
        unit_scale_to_m: scale,
        snap_corners,
        snap_tolerance_m,
        snapped_corners,
        dry_run: inner.dry_run,
        level_id: inner.level_id,
        level_name: inner.level_name,
        structural: inner.structural,
        segment_count: inner.segment_count,
        total_length_m: inner.total_length_m,
        closed_loop: inner.closed_loop,
        created_wall_ids: inner.created_wall_ids,
        segments: inner.segments,
        undo_depth: inner.undo_depth,
    })
}

pub(crate) async fn handle_studio_walls_batch(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<BatchWallLayoutRequest>,
) -> Response {
    let principal = match require_studio_role(&state, &headers, Role::Editor) {
        Ok(p) => p,
        Err((st, msg)) => return (st, msg).into_response(),
    };
    match batch_create_studio_walls_inner(&state, &principal.user, req) {
        Ok(resp) => {
            let status = if resp.dry_run { StatusCode::OK } else { StatusCode::CREATED };
            (status, Json(resp)).into_response()
        }
        Err((st, msg)) => (st, msg).into_response(),
    }
}
