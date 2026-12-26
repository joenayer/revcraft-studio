//! Phase 35 — Curved Wall Geometry, Mitered Wall Join Solver, Architectural Floor Plan SVG 1.1,
//! and Clean-Room RVT Binary Forensics (MCP Tools #97–#100 — 100 MCP Tools Milestone):
//! 1. Curved Arc & Cubic Bézier Wall Geometry Kernel (`POST /api/studio/geometry/curved-wall`)
//! 2. 2D Mitered L/T/X Wall Join Solver (`POST /api/studio/geometry/wall-joins`)
//! 3. Architectural Floor Plan SVG 1.1 Sheet Drafter (`POST /api/studio/views/sheet-svg`)
//! 4. Clean-Room OLE2 CFB `.rvt` Binary Forensics (`POST /api/studio/audit/rvt-forensics`)

use std::collections::HashSet;
use std::fmt::Write as _;

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use bimcraft_rvt::info::BasicFileInfo;
use bimcraft_rvt::{BASIC_FILE_INFO, Limits, Revit};
use revcraft_cloud_workshare::Role;
use revcraft_engineering::bridge::rvt_writer_to_bim_model;
use revcraft_engineering::geom::curve::{WallCurve, arc_from_bulge};
use revcraft_engineering::geom::wave2::{JoinConfig, JoinKind, WallJoinInput, solve_wall_joins};
use revcraft_engineering::geom::{PolyMesh, Vec2, WallOpeningCutout};
use revcraft_engineering::sheet_svg::draw_floor_plan_svg;
use serde::{Deserialize, Serialize};

use crate::{StudioState, require_studio_role};

const MAX_CURVED_WALL_OPENINGS: usize = 64;
const MAX_JOIN_WALLS: usize = 512;
const MAX_RVT_BYTES: usize = 16 * 1024 * 1024;
const OLE2_CFB_SIGNATURE: [u8; 8] = [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];
const PNG_SIGNATURE: [u8; 8] = [0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];

fn default_true() -> bool {
    true
}

fn check_finite_range(field: &str, v: f64, min: f64, max: f64) -> Result<f64, (StatusCode, String)> {
    if !v.is_finite() || !(min..=max).contains(&v) {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must be finite in [{min}, {max}]")));
    }
    Ok(v)
}

fn check_finite_gt(field: &str, v: f64, min_exclusive: f64, max: f64) -> Result<f64, (StatusCode, String)> {
    if !v.is_finite() || !(v > min_exclusive && v <= max) {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must be finite in ({min_exclusive}, {max}]")));
    }
    Ok(v)
}

fn check_point_2d(field: &str, pt: [f64; 2]) -> Result<Vec2, (StatusCode, String)> {
    let x = check_finite_range(&format!("{field}[0]"), pt[0], -10_000.0, 10_000.0)?;
    let y = check_finite_range(&format!("{field}[1]"), pt[1], -10_000.0, 10_000.0)?;
    Ok(Vec2::new(x, y))
}

fn escape_md_cell(s: &str) -> String {
    s.replace('\\', "\\\\").replace('|', "\\|").replace(['\r', '\n'], " ")
}

fn decode_base64_strict(input: &str, max_decoded: usize) -> Result<Vec<u8>, String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err("rvt_base64 must not be empty".to_string());
    }
    let eff_max = max_decoded.min(MAX_RVT_BYTES);
    let max_b64_len = eff_max.div_ceil(3) * 4;
    if trimmed.len() > max_b64_len {
        return Err(format!("rvt_base64 exceeds maximum encoded length ({max_b64_len} chars)"));
    }
    let bytes = trimmed.as_bytes();
    if !bytes.len().is_multiple_of(4) {
        return Err("rvt_base64 length must be a multiple of 4".to_string());
    }
    let decode_val = |b: u8| -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    };
    let mut out = Vec::with_capacity((bytes.len() / 4) * 3);
    for (idx, chunk) in bytes.as_chunks::<4>().0.iter().enumerate() {
        let is_last = (idx + 1) * 4 == bytes.len();
        let a = decode_val(chunk[0]).ok_or_else(|| "invalid base64 character".to_string())?;
        let b = decode_val(chunk[1]).ok_or_else(|| "invalid base64 character".to_string())?;
        let c_pad = chunk[2] == b'=';
        let d_pad = chunk[3] == b'=';
        if (c_pad || d_pad) && !is_last {
            return Err("base64 padding '=' is only valid in the final quantum".to_string());
        }
        if c_pad && !d_pad {
            return Err("invalid base64 padding sequence".to_string());
        }
        let c = if c_pad { 0 } else { decode_val(chunk[2]).ok_or_else(|| "invalid base64 character".to_string())? };
        let d = if d_pad { 0 } else { decode_val(chunk[3]).ok_or_else(|| "invalid base64 character".to_string())? };
        if c_pad && (b & 0x0F) != 0 {
            return Err("non-canonical base64 padding bits".to_string());
        }
        if d_pad && !c_pad && (c & 0x03) != 0 {
            return Err("non-canonical base64 padding bits".to_string());
        }
        out.push((a << 2) | (b >> 4));
        if !c_pad {
            out.push((b << 4) | (c >> 2));
        }
        if !d_pad {
            out.push((c << 6) | d);
        }
        if out.len() > eff_max {
            return Err(format!("decoded RVT payload exceeds {eff_max} bytes"));
        }
    }
    Ok(out)
}

// =========================================================================
// 1. Curved Arc & Cubic Bézier Wall Geometry Kernel
// =========================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CurvedWallOpeningInput {
    pub s_min_m: f64,
    pub s_max_m: f64,
    pub z_min_m: f64,
    pub z_max_m: f64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CurvedWallRequest {
    pub kind: String,
    pub start: [f64; 2],
    pub end: [f64; 2],
    #[serde(default)]
    pub mid: Option<[f64; 2]>,
    #[serde(default)]
    pub bulge: Option<f64>,
    #[serde(default)]
    pub c1: Option<[f64; 2]>,
    #[serde(default)]
    pub c2: Option<[f64; 2]>,
    pub thickness_m: f64,
    #[serde(default)]
    pub base_z_m: f64,
    pub height_m: f64,
    #[serde(default = "default_chord_err")]
    pub max_chord_err_m: f64,
    #[serde(default)]
    pub openings: Vec<CurvedWallOpeningInput>,
    #[serde(default = "default_true")]
    pub include_footprint: bool,
    #[serde(default)]
    pub include_markdown: bool,
}

fn default_chord_err() -> f64 {
    0.002
}

#[derive(Debug, Clone, Serialize)]
pub struct ResolvedArcReport {
    pub center: [f64; 2],
    pub radius_m: f64,
    pub start_angle_rad: f64,
    pub sweep_rad: f64,
    pub bulge: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct CurvedWallResponse {
    pub kind: String,
    pub centerline_length_m: f64,
    pub adaptive_segments: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolved_arc: Option<ResolvedArcReport>,
    pub vertex_count: usize,
    pub triangle_count: usize,
    pub watertight: bool,
    pub volume_m3: f64,
    pub surface_area_m2: f64,
    pub opening_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub footprint_polygon: Option<Vec<[f64; 2]>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub markdown_report: Option<String>,
}

pub(crate) fn analyze_studio_curved_wall_inner(req: CurvedWallRequest) -> Result<CurvedWallResponse, (StatusCode, String)> {
    let start = check_point_2d("start", req.start)?;
    let end = check_point_2d("end", req.end)?;
    if start.distance(end) <= 1e-4 {
        return Err((StatusCode::BAD_REQUEST, "start and end must be distinct points (> 0.1 mm apart)".to_string()));
    }
    let thickness_m = check_finite_gt("thickness_m", req.thickness_m, 0.02, 5.0)?;
    let base_z_m = check_finite_range("base_z_m", req.base_z_m, -500.0, 2_000.0)?;
    let height_m = check_finite_gt("height_m", req.height_m, 0.1, 100.0)?;
    let max_chord_err_m = check_finite_range("max_chord_err_m", req.max_chord_err_m, 0.0005, 0.05)?;
    if req.openings.len() > MAX_CURVED_WALL_OPENINGS {
        return Err((StatusCode::BAD_REQUEST, format!("openings exceeds maximum of {MAX_CURVED_WALL_OPENINGS}")));
    }

    let kind_norm = req.kind.trim().to_ascii_lowercase();
    let curve = match kind_norm.as_str() {
        "line" => WallCurve::Line,
        "arc" => {
            let mid_raw = req.mid.ok_or_else(|| (StatusCode::BAD_REQUEST, "mid [x, y] is required for kind='arc'".to_string()))?;
            let mid = check_point_2d("mid", mid_raw)?;
            let c = WallCurve::Arc { mid };
            if c.resolve_arc(start, end).is_none() {
                return Err((StatusCode::BAD_REQUEST, "start, mid, and end are collinear or degenerate for kind='arc'".to_string()));
            }
            c
        }
        "arc_bulge" => {
            let bulge_raw = req.bulge.ok_or_else(|| (StatusCode::BAD_REQUEST, "bulge is required for kind='arc_bulge'".to_string()))?;
            let bulge = check_finite_range("bulge", bulge_raw, -10.0, 10.0)?;
            if bulge.abs() <= 1e-6 {
                return Err((StatusCode::BAD_REQUEST, "bulge magnitude must be > 1e-6 for kind='arc_bulge'".to_string()));
            }
            let c = arc_from_bulge(start, end, bulge);
            if c.resolve_arc(start, end).is_none() {
                return Err((StatusCode::BAD_REQUEST, "arc_bulge produced a degenerate circular arc".to_string()));
            }
            c
        }
        "cubic_bezier" => {
            let c1_raw = req.c1.ok_or_else(|| (StatusCode::BAD_REQUEST, "c1 [x, y] is required for kind='cubic_bezier'".to_string()))?;
            let c2_raw = req.c2.ok_or_else(|| (StatusCode::BAD_REQUEST, "c2 [x, y] is required for kind='cubic_bezier'".to_string()))?;
            WallCurve::CubicBezier { c1: check_point_2d("c1", c1_raw)?, c2: check_point_2d("c2", c2_raw)? }
        }
        other => {
            return Err((
                StatusCode::BAD_REQUEST,
                format!("unsupported curved wall kind '{other}' (expected 'line', 'arc', 'arc_bulge', or 'cubic_bezier')"),
            ));
        }
    };

    let centerline_length_m = curve.length(start, end);
    if !centerline_length_m.is_finite() || centerline_length_m <= 1e-4 {
        return Err((StatusCode::BAD_REQUEST, "computed centerline length is degenerate".to_string()));
    }
    let z1 = base_z_m + height_m;

    let mut cutouts = Vec::with_capacity(req.openings.len());
    for (idx, op) in req.openings.iter().enumerate() {
        let s_min = check_finite_range(&format!("openings[{idx}].s_min_m"), op.s_min_m, 0.0, centerline_length_m)?;
        let s_max = check_finite_range(&format!("openings[{idx}].s_max_m"), op.s_max_m, 0.0, centerline_length_m)?;
        if s_max <= s_min + 1e-4 {
            return Err((StatusCode::BAD_REQUEST, format!("openings[{idx}].s_max_m must be > s_min_m")));
        }
        let z_min = check_finite_range(&format!("openings[{idx}].z_min_m"), op.z_min_m, base_z_m, z1)?;
        let z_max = check_finite_range(&format!("openings[{idx}].z_max_m"), op.z_max_m, base_z_m, z1)?;
        if z_max <= z_min + 1e-4 {
            return Err((StatusCode::BAD_REQUEST, format!("openings[{idx}].z_max_m must be > z_min_m")));
        }
        cutouts.push(WallOpeningCutout { s_min, s_max, z_min, z_max });
    }

    let adaptive_segments = curve.adaptive_segments(start, end, thickness_m, max_chord_err_m);
    let resolved_arc = curve.resolve_arc(start, end).map(|a| ResolvedArcReport {
        center: [a.center.x, a.center.y],
        radius_m: a.radius,
        start_angle_rad: a.start_angle,
        sweep_rad: a.sweep,
        bulge: a.bulge(),
    });

    let mesh = PolyMesh::curved_wall_with_openings(start, end, curve, thickness_m, base_z_m, z1, &cutouts);
    let inv = mesh.invariants();
    let footprint_polygon = if req.include_footprint {
        Some(curve.footprint_polygon(start, end, thickness_m, max_chord_err_m).into_iter().map(|p| [p.x, p.y]).collect())
    } else {
        None
    };

    let markdown_report = if req.include_markdown {
        let mut md = String::with_capacity(512);
        let _ = writeln!(md, "# Curved Wall Geometry Report");
        let _ = writeln!(md);
        let _ = writeln!(md, "| Metric | Value |");
        let _ = writeln!(md, "| --- | --- |");
        let _ = writeln!(md, "| Curve Kind | `{}` |", escape_md_cell(&kind_norm));
        let _ = writeln!(md, "| Centerline Length | {centerline_length_m:.4} m |");
        let _ = writeln!(md, "| Adaptive Segments | {adaptive_segments} |");
        if let Some(ref a) = resolved_arc {
            let _ = writeln!(md, "| Arc Radius / Bulge | {:.4} m / {:.4} |", a.radius_m, a.bulge);
        }
        let _ = writeln!(md, "| Watertight Solid | {} |", inv.watertight);
        let _ = writeln!(md, "| Volume / Surface Area | {:.4} m³ / {:.4} m² |", inv.volume, inv.surface_area);
        let _ = writeln!(md, "| Openings Cut | {} |", cutouts.len());
        Some(md)
    } else {
        None
    };

    Ok(CurvedWallResponse {
        kind: kind_norm,
        centerline_length_m,
        adaptive_segments,
        resolved_arc,
        vertex_count: inv.vertices,
        triangle_count: inv.triangles,
        watertight: inv.watertight,
        volume_m3: inv.volume,
        surface_area_m2: inv.surface_area,
        opening_count: cutouts.len(),
        footprint_polygon,
        markdown_report,
    })
}

pub(crate) async fn post_studio_curved_wall(
    State(state): State<StudioState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Result<Response, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let req: CurvedWallRequest =
        serde_json::from_slice(&body).map_err(|e| (StatusCode::UNPROCESSABLE_ENTITY, format!("invalid curved-wall JSON: {e}")))?;
    let resp = tokio::task::spawn_blocking(move || analyze_studio_curved_wall_inner(req))
        .await
        .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "curved wall task panicked".to_string()))??;
    Ok((StatusCode::OK, Json(resp)).into_response())
}

// =========================================================================
// 2. 2D Mitered L/T/X Wall Join Solver
// =========================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CustomWallJoinInput {
    pub id: u64,
    pub start: [f64; 2],
    pub end: [f64; 2],
    pub thickness_m: f64,
    #[serde(default = "default_wall_priority")]
    pub priority: u8,
}

fn default_wall_priority() -> u8 {
    1
}

fn default_join_mode() -> String {
    "model".to_string()
}

fn default_snap_radius_m() -> f64 {
    0.02
}

fn default_max_miter_ratio() -> f64 {
    4.0
}

fn default_min_miter_angle_deg() -> f64 {
    15.0
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WallJoinsRequest {
    #[serde(default = "default_join_mode")]
    pub mode: String,
    #[serde(default)]
    pub walls: Vec<CustomWallJoinInput>,
    #[serde(default = "default_snap_radius_m")]
    pub snap_radius_m: f64,
    #[serde(default = "default_max_miter_ratio")]
    pub max_miter_ratio: f64,
    #[serde(default = "default_min_miter_angle_deg")]
    pub min_miter_angle_deg: f64,
    #[serde(default = "default_true")]
    pub include_polygons: bool,
    #[serde(default)]
    pub include_markdown: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct WallJoinSummary {
    pub free_count: usize,
    pub miter_l_count: usize,
    pub bevel_l_count: usize,
    pub trim_t_count: usize,
    pub split_x_count: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct TrimmedWallPolygonReport {
    pub wall_id: u64,
    pub join_start: String,
    pub join_end: String,
    pub footprint_ccw: Vec<[f64; 2]>,
}

#[derive(Debug, Clone, Serialize)]
pub struct WallJoinsResponse {
    pub mode: String,
    pub wall_count: usize,
    pub summary: WallJoinSummary,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub polygons: Option<Vec<TrimmedWallPolygonReport>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub markdown_report: Option<String>,
}

fn join_kind_str(k: JoinKind) -> &'static str {
    match k {
        JoinKind::Free => "free",
        JoinKind::MiterL => "miter_l",
        JoinKind::BevelL => "bevel_l",
        JoinKind::TrimT => "trim_t",
        JoinKind::SplitX => "split_x",
    }
}

pub(crate) fn solve_studio_wall_joins_inner(state: &StudioState, req: WallJoinsRequest) -> Result<WallJoinsResponse, (StatusCode, String)> {
    let snap_radius = check_finite_range("snap_radius_m", req.snap_radius_m, 0.001, 1.0)?;
    let max_miter_ratio = check_finite_range("max_miter_ratio", req.max_miter_ratio, 1.0, 20.0)?;
    let min_miter_angle_deg = check_finite_range("min_miter_angle_deg", req.min_miter_angle_deg, 1.0, 89.0)?;
    let cfg = JoinConfig { snap_radius, parallel_eps: 1e-6, max_miter_ratio, min_miter_angle_rad: min_miter_angle_deg.to_radians() };

    let mode_norm = req.mode.trim().to_ascii_lowercase();
    let inputs: Vec<WallJoinInput> = match mode_norm.as_str() {
        "model" => {
            if !req.walls.is_empty() {
                return Err((StatusCode::BAD_REQUEST, "walls must be omitted when mode='model'".to_string()));
            }
            let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
            let bim = rvt_writer_to_bim_model(&w);
            if bim.walls.len() > MAX_JOIN_WALLS {
                return Err((StatusCode::BAD_REQUEST, format!("model exceeds maximum of {MAX_JOIN_WALLS} walls for join solver")));
            }
            let mut used_ids: HashSet<u64> = HashSet::with_capacity(bim.walls.len());
            let mut next_fallback: u64 = 1;
            bim.walls
                .iter()
                .map(|(id, wall)| {
                    let parsed = id.rsplit(['-', '_']).next().and_then(|s| s.parse::<u64>().ok());
                    let numeric_id = match parsed {
                        Some(n) if used_ids.insert(n) => n,
                        _ => {
                            while !used_ids.insert(next_fallback) {
                                next_fallback = next_fallback.saturating_add(1);
                            }
                            let assigned = next_fallback;
                            next_fallback = next_fallback.saturating_add(1);
                            assigned
                        }
                    };
                    let priority = if wall.is_curtain { 1 } else { 2 };
                    WallJoinInput::symmetric(numeric_id, wall.start, wall.end, wall.thickness_m, priority)
                })
                .collect()
        }
        "custom" => {
            if req.walls.is_empty() || req.walls.len() > MAX_JOIN_WALLS {
                return Err((StatusCode::BAD_REQUEST, format!("walls must contain 1..={MAX_JOIN_WALLS} entries for mode='custom'")));
            }
            let mut out = Vec::with_capacity(req.walls.len());
            for (idx, w) in req.walls.iter().enumerate() {
                let start = check_point_2d(&format!("walls[{idx}].start"), w.start)?;
                let end = check_point_2d(&format!("walls[{idx}].end"), w.end)?;
                if start.distance(end) <= 1e-4 {
                    return Err((StatusCode::BAD_REQUEST, format!("walls[{idx}] must have length > 0.1 mm")));
                }
                let thickness = check_finite_gt(&format!("walls[{idx}].thickness_m"), w.thickness_m, 0.02, 5.0)?;
                out.push(WallJoinInput::symmetric(w.id, start, end, thickness, w.priority));
            }
            out
        }
        other => {
            return Err((StatusCode::BAD_REQUEST, format!("unsupported wall-joins mode '{other}' (expected 'model' or 'custom')")));
        }
    };

    let solved = solve_wall_joins(&inputs, &cfg);
    let mut summary = WallJoinSummary { free_count: 0, miter_l_count: 0, bevel_l_count: 0, trim_t_count: 0, split_x_count: 0 };
    for poly in &solved {
        for jk in [poly.join_start, poly.join_end] {
            match jk {
                JoinKind::Free => summary.free_count += 1,
                JoinKind::MiterL => summary.miter_l_count += 1,
                JoinKind::BevelL => summary.bevel_l_count += 1,
                JoinKind::TrimT => summary.trim_t_count += 1,
                JoinKind::SplitX => summary.split_x_count += 1,
            }
        }
    }

    let polygons = if req.include_polygons {
        Some(
            solved
                .iter()
                .map(|p| TrimmedWallPolygonReport {
                    wall_id: p.wall_id,
                    join_start: join_kind_str(p.join_start).to_string(),
                    join_end: join_kind_str(p.join_end).to_string(),
                    footprint_ccw: p.footprint_ccw.iter().map(|v| [v.x, v.y]).collect(),
                })
                .collect(),
        )
    } else {
        None
    };

    let markdown_report = if req.include_markdown {
        let mut md = String::with_capacity(512);
        let _ = writeln!(md, "# 2D Mitered Wall Join Solver Report");
        let _ = writeln!(md);
        let _ = writeln!(md, "| Metric | Count |");
        let _ = writeln!(md, "| --- | ---: |");
        let _ = writeln!(md, "| Mode | `{}` |", escape_md_cell(&mode_norm));
        let _ = writeln!(md, "| Solved Walls | {} |", solved.len());
        let _ = writeln!(md, "| Miter L-Joins | {} |", summary.miter_l_count);
        let _ = writeln!(md, "| Bevel L-Joins | {} |", summary.bevel_l_count);
        let _ = writeln!(md, "| Trim T-Joins | {} |", summary.trim_t_count);
        let _ = writeln!(md, "| Split X-Joins | {} |", summary.split_x_count);
        let _ = writeln!(md, "| Free Endpoints | {} |", summary.free_count);
        Some(md)
    } else {
        None
    };

    Ok(WallJoinsResponse { mode: mode_norm, wall_count: solved.len(), summary, polygons, markdown_report })
}

pub(crate) async fn post_studio_wall_joins(
    State(state): State<StudioState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Result<Response, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let req: WallJoinsRequest =
        serde_json::from_slice(&body).map_err(|e| (StatusCode::UNPROCESSABLE_ENTITY, format!("invalid wall-joins JSON: {e}")))?;
    let st_owned = state.clone();
    let resp = tokio::task::spawn_blocking(move || solve_studio_wall_joins_inner(&st_owned, req))
        .await
        .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "wall joins task panicked".to_string()))??;
    Ok((StatusCode::OK, Json(resp)).into_response())
}

// =========================================================================
// 3. Architectural Floor Plan SVG 1.1 Sheet Drafter
// =========================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SheetSvgRequest {
    #[serde(default)]
    pub level_filter: Option<String>,
    #[serde(default = "default_true")]
    pub include_svg: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct SheetSvgResponse {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub level_filter: Option<String>,
    pub wall_count: usize,
    pub door_count: usize,
    pub window_count: usize,
    pub room_count: usize,
    pub grid_count: usize,
    pub svg_bytes: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub svg: Option<String>,
}

pub(crate) fn generate_studio_sheet_svg_inner(state: &StudioState, req: SheetSvgRequest) -> Result<SheetSvgResponse, (StatusCode, String)> {
    let level_filter = match req.level_filter {
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                None
            } else {
                if trimmed.len() > 128 || trimmed.chars().any(char::is_control) {
                    return Err((StatusCode::BAD_REQUEST, "level_filter must be 1..=128 printable chars".to_string()));
                }
                Some(trimmed.to_string())
            }
        }
        None => None,
    };

    let bim = {
        let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
        rvt_writer_to_bim_model(&w)
    };

    let wall_count = bim.walls.values().filter(|w| level_filter.as_deref().is_none_or(|lf| w.level == lf)).count();
    let door_count = bim
        .doors
        .values()
        .filter(|d| bim.walls.get(&d.host_wall).is_some_and(|w| level_filter.as_deref().is_none_or(|lf| w.level == lf)))
        .count();
    let window_count = bim
        .windows
        .values()
        .filter(|win| bim.walls.get(&win.host_wall).is_some_and(|w| level_filter.as_deref().is_none_or(|lf| w.level == lf)))
        .count();
    let room_count = bim.rooms.values().filter(|r| level_filter.as_deref().is_none_or(|lf| r.level == lf)).count();
    let grid_count = bim.grids.len();

    let (svg, svg_bytes) = if req.include_svg {
        let rendered = draw_floor_plan_svg(&bim, level_filter.as_deref());
        let len = rendered.len();
        (Some(rendered), len)
    } else {
        (None, 0)
    };

    Ok(SheetSvgResponse { level_filter, wall_count, door_count, window_count, room_count, grid_count, svg_bytes, svg })
}

pub(crate) async fn post_studio_sheet_svg(
    State(state): State<StudioState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Result<Response, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let req: SheetSvgRequest =
        serde_json::from_slice(&body).map_err(|e| (StatusCode::UNPROCESSABLE_ENTITY, format!("invalid sheet-svg JSON: {e}")))?;
    let st_owned = state.clone();
    let resp = tokio::task::spawn_blocking(move || generate_studio_sheet_svg_inner(&st_owned, req))
        .await
        .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "sheet svg task panicked".to_string()))??;
    Ok((StatusCode::OK, Json(resp)).into_response())
}

// =========================================================================
// 4. Clean-Room OLE2 CFB `.rvt` Binary Forensics
// =========================================================================

fn default_rvt_source() -> String {
    "model".to_string()
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RvtForensicsRequest {
    #[serde(default = "default_rvt_source")]
    pub source: String,
    #[serde(default)]
    pub rvt_base64: Option<String>,
    #[serde(default = "default_true")]
    pub include_stream_list: bool,
    #[serde(default)]
    pub include_markdown: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct RvtBasicFileInfoReport {
    pub release: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub build: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worksharing: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub locale: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub guid: Option<String>,
    pub property_count: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct RvtStreamEntry {
    pub path: String,
    pub bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct RvtStreamCoverage {
    pub stream_group: String,
    pub grade: String,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct RvtForensicsResponse {
    pub source: String,
    pub ole2_signature_valid: bool,
    pub file_bytes: usize,
    pub stream_count: usize,
    pub partition_count: usize,
    pub has_png_preview: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub basic_file_info: Option<RvtBasicFileInfoReport>,
    pub stream_coverage: Vec<RvtStreamCoverage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub streams: Option<Vec<RvtStreamEntry>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub markdown_report: Option<String>,
}

pub(crate) fn inspect_studio_rvt_forensics_inner(
    state: &StudioState,
    req: RvtForensicsRequest,
) -> Result<RvtForensicsResponse, (StatusCode, String)> {
    let source_norm = req.source.trim().to_ascii_lowercase();
    let raw_bytes: Vec<u8> = match source_norm.as_str() {
        "model" => {
            if req.rvt_base64.is_some() {
                return Err((StatusCode::BAD_REQUEST, "rvt_base64 must be omitted when source='model'".to_string()));
            }
            let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
            w.to_bytes().map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("studio rvt export failed: {e}")))?
        }
        "rvt_base64" => {
            let b64 = req
                .rvt_base64
                .as_deref()
                .ok_or_else(|| (StatusCode::BAD_REQUEST, "rvt_base64 is required when source='rvt_base64'".to_string()))?;
            decode_base64_strict(b64, MAX_RVT_BYTES).map_err(|e| (StatusCode::BAD_REQUEST, e))?
        }
        other => {
            return Err((StatusCode::BAD_REQUEST, format!("unsupported source '{other}' (expected 'model' or 'rvt_base64')")));
        }
    };

    let file_bytes = raw_bytes.len();
    if file_bytes < OLE2_CFB_SIGNATURE.len() || raw_bytes[..8] != OLE2_CFB_SIGNATURE {
        return Err((
            StatusCode::BAD_REQUEST,
            "payload does not start with valid OLE2 Compound File signature D0 CF 11 E0 A1 B1 1A E1".to_string(),
        ));
    }

    let limits =
        Limits { max_file: MAX_RVT_BYTES as u64, max_streams: 1024, max_stream: MAX_RVT_BYTES as u64, max_inflated: 32 * 1024 * 1024 };
    let mut revit = Revit::from_bytes(raw_bytes, limits).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid RVT container: {e}")))?;

    let stream_entries: Vec<RvtStreamEntry> = revit
        .stream_names()
        .into_iter()
        .map(|name| RvtStreamEntry { path: name.to_string(), bytes: revit.stream_len(name).unwrap_or(0) })
        .collect();
    let stream_count = stream_entries.len();
    let partition_count = stream_entries.iter().filter(|s| s.path.starts_with("Partitions/")).count();

    let basic_file_info = match revit.read_stream(BASIC_FILE_INFO) {
        Ok(bfi_bytes) => match BasicFileInfo::parse(&bfi_bytes) {
            Ok(info) => Some(RvtBasicFileInfoReport {
                release: info.release,
                build: info.build,
                worksharing: info.worksharing,
                locale: info.locale,
                guid: info.guid,
                property_count: info.properties.len(),
            }),
            Err(_) => None,
        },
        Err(_) => None,
    };

    let preview_present = revit.stream_len("RevitPreview4.0").is_some();
    let has_png_preview = if preview_present {
        revit.read_stream("RevitPreview4.0").ok().is_some_and(|b| b.windows(PNG_SIGNATURE.len()).any(|w| w == PNG_SIGNATURE))
    } else {
        false
    };

    let has_elem_table = revit.stream_len("Global/ElemTable").is_some();
    let has_history = revit.stream_len("Global/History").is_some();
    let has_formats_latest = revit.stream_len("Formats/Latest").is_some();
    let has_part_atom = revit.stream_len("PartAtom").is_some();

    let stream_coverage = vec![
        RvtStreamCoverage {
            stream_group: "BasicFileInfo".to_string(),
            grade: if basic_file_info.is_some() { "Full" } else { "Detected" }.to_string(),
            detail: match &basic_file_info {
                Some(b) => format!("Revit {} ({} properties parsed)", b.release, b.property_count),
                None => "Stream present; UTF-16 Key:Value header unparsed".to_string(),
            },
        },
        RvtStreamCoverage {
            stream_group: "RevitPreview4.0".to_string(),
            grade: if has_png_preview {
                "Full"
            } else if preview_present {
                "Detected"
            } else {
                "None"
            }
            .to_string(),
            detail: if has_png_preview {
                "Embedded PNG thumbnail signature verified".to_string()
            } else if preview_present {
                "Preview stream present without PNG signature".to_string()
            } else {
                "No preview stream".to_string()
            },
        },
        RvtStreamCoverage {
            stream_group: "Partitions/*".to_string(),
            grade: if partition_count > 0 { "Detected" } else { "None" }.to_string(),
            detail: format!("{partition_count} partition stream(s)"),
        },
        RvtStreamCoverage {
            stream_group: "Global/ElemTable".to_string(),
            grade: if has_elem_table { "Detected" } else { "None" }.to_string(),
            detail: if has_elem_table { "Element table stream present" } else { "Absent" }.to_string(),
        },
        RvtStreamCoverage {
            stream_group: "Global/History".to_string(),
            grade: if has_history { "Detected" } else { "None" }.to_string(),
            detail: if has_history { "Save history stream present" } else { "Absent" }.to_string(),
        },
        RvtStreamCoverage {
            stream_group: "Formats/Latest".to_string(),
            grade: if has_formats_latest { "Detected" } else { "None" }.to_string(),
            detail: if has_formats_latest { "Format version stream present" } else { "Absent" }.to_string(),
        },
        RvtStreamCoverage {
            stream_group: "PartAtom".to_string(),
            grade: if has_part_atom { "Detected" } else { "None" }.to_string(),
            detail: if has_part_atom { "Family PartAtom XML stream present" } else { "Absent" }.to_string(),
        },
    ];

    let markdown_report = if req.include_markdown {
        let mut md = String::with_capacity(768);
        let _ = writeln!(md, "# RVT Binary Forensics Report (Clean-Room OLE2 CFB)");
        let _ = writeln!(md);
        let _ = writeln!(md, "- **Source:** `{}`", escape_md_cell(&source_norm));
        let _ = writeln!(md, "- **OLE2 CFB Signature:** Valid (`D0 CF 11 E0 A1 B1 1A E1`)");
        let _ = writeln!(md, "- **File Size:** {file_bytes} bytes ({stream_count} streams, {partition_count} partitions)");
        if let Some(ref b) = basic_file_info {
            let _ = writeln!(
                md,
                "- **BasicFileInfo:** Revit {} (build: {}, worksharing: {})",
                b.release,
                escape_md_cell(b.build.as_deref().unwrap_or("n/a")),
                escape_md_cell(b.worksharing.as_deref().unwrap_or("n/a"))
            );
        }
        let _ = writeln!(md);
        let _ = writeln!(md, "| Stream Group | Semantic Grade | Detail |");
        let _ = writeln!(md, "| --- | --- | --- |");
        for cov in &stream_coverage {
            let _ = writeln!(
                md,
                "| `{}` | **{}** | {} |",
                escape_md_cell(&cov.stream_group),
                escape_md_cell(&cov.grade),
                escape_md_cell(&cov.detail)
            );
        }
        Some(md)
    } else {
        None
    };

    Ok(RvtForensicsResponse {
        source: source_norm,
        ole2_signature_valid: true,
        file_bytes,
        stream_count,
        partition_count,
        has_png_preview,
        basic_file_info,
        stream_coverage,
        streams: if req.include_stream_list { Some(stream_entries) } else { None },
        markdown_report,
    })
}

pub(crate) async fn post_studio_rvt_forensics(
    State(state): State<StudioState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Result<Response, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let req: RvtForensicsRequest =
        serde_json::from_slice(&body).map_err(|e| (StatusCode::UNPROCESSABLE_ENTITY, format!("invalid rvt-forensics JSON: {e}")))?;
    let st_owned = state.clone();
    let resp = tokio::task::spawn_blocking(move || inspect_studio_rvt_forensics_inner(&st_owned, req))
        .await
        .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "rvt forensics task panicked".to_string()))??;
    Ok((StatusCode::OK, Json(resp)).into_response())
}
