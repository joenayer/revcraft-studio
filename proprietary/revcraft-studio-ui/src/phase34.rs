//! Phase 34 — ISO 6946 Compound Thermal, ISO 128 HLR Vector Section/Elevation Sheets,
//! IFC4X3 Infrastructure Alignment (Fresnel Clothoids & Linear Placement), and
//! Parametric Solid Geometry Engine (W-Shape, Sloped Glazing, Multi-Story IBC Stair):
//! 1. ISO 6946 Compound Assembly Thermal U-Value & NYCECC 2020 Compliance (`POST /api/studio/thermal/iso6946`)
//! 2. ISO 128 Vector HLR 2D Section / Elevation SVG & PDF 1.7 Sheets (`POST /api/studio/views/hlr-section`)
//! 3. IFC4X3 (`ISO 16739-1:2024`) Infrastructure Alignment & Linear Placement (`POST /api/studio/infra/ifc43-alignment`)
//! 4. Parametric Structural Steel, Sloped Glazing & Multi-Story IBC Stair Solids (`POST /api/studio/geometry/parametric-solids`)

use std::fmt::Write as _;

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use revcraft_cloud_workshare::Role;
use revcraft_engineering::bim::analysis::{HeatFlowDirection, ThermalReport, compute_thermal_properties};
use revcraft_engineering::bim::{Category, CompoundAssembly, CompoundLayer, LayerFunction};
use revcraft_engineering::bridge::rvt_writer_to_bim_model;
use revcraft_engineering::geom::{
    CurtainSystemSpec, GridLayout, MultiStairSpec, PolyMesh, SectionProperties, StairTopology, Vec2, Vec3, ViewPreset, WShapeSpec,
    build_curtain_system, build_multi_story_stair, extrude_w_shape,
};
use revcraft_engineering::sheet_pdf::{SheetSize, export_hlr_section_pdf};
use revcraft_engineering::sheet_svg::draw_hlr_section_svg;
use serde::{Deserialize, Serialize};

use crate::{StudioState, require_studio_role};

const MAX_THERMAL_LAYERS: usize = 64;
const MAX_ALIGNMENT_SEGMENTS: usize = 256;
const MAX_LINEAR_PLACEMENTS: usize = 512;
const MAX_ALIGNMENT_SAMPLES: usize = 2_000;
const MAX_STAIR_STORIES: usize = 40;
const MAX_CURTAIN_PANELS: usize = 2_500;
const MAX_TOTAL_STAIR_RISERS: usize = 1_000;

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

fn default_true() -> bool {
    true
}

fn escape_md_cell(s: &str) -> String {
    s.replace('\\', "\\\\").replace('|', "\\|").replace(['\r', '\n'], " ")
}

fn escape_step_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if ch == '\'' {
            out.push_str("''");
        } else if ch == '\\' {
            out.push_str("\\\\");
        } else if ch.is_control() {
            out.push(' ');
        } else if ch.is_ascii() {
            out.push(ch);
        } else {
            let code = ch as u32;
            if code <= 0xFFFF {
                let _ = write!(out, "\\X2\\{code:04X}\\X0\\");
            } else {
                let _ = write!(out, "\\X4\\{code:08X}\\X0\\");
            }
        }
    }
    out
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 { u32::from(chunk[1]) } else { 0 };
        let b2 = if chunk.len() > 2 { u32::from(chunk[2]) } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3F) as usize] as char);
        out.push(if chunk.len() > 1 { TABLE[((n >> 6) & 0x3F) as usize] as char } else { '=' });
        out.push(if chunk.len() > 2 { TABLE[(n & 0x3F) as usize] as char } else { '=' });
    }
    out
}

// =========================================================================
// 1. ISO 6946 Compound Assembly Thermal U-Value & NYCECC 2020 Compliance
// =========================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ThermalLayerInput {
    pub name: String,
    /// Layer thickness in meters (`(0.0, 2.0]`).
    pub thickness_m: f64,
    /// Thermal conductivity lambda in W/(m·K) (`(0.005, 500.0]`); mutually exclusive with `r_value_m2kw`.
    #[serde(default)]
    pub conductivity_w_mk: Option<f64>,
    /// Direct thermal resistance R in m^2·K/W (`[0.0, 50.0]`); mutually exclusive with `conductivity_w_mk`.
    #[serde(default)]
    pub r_value_m2kw: Option<f64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Iso6946ThermalRequest {
    pub assembly_name: String,
    /// `"wall"` (default), `"roof"`, or `"floor"` (sets NYCECC 2020 / ASHRAE 90.1 Zone 4A U-value limit).
    #[serde(default)]
    pub element_type: Option<String>,
    /// Heat-flow direction: `"horizontal"` (default), `"upward"`, or `"downward"`.
    #[serde(default)]
    pub heat_flow: Option<String>,
    pub layers: Vec<ThermalLayerInput>,
    #[serde(default)]
    pub include_markdown: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ThermalLayerBreakdown {
    pub name: String,
    pub thickness_m: f64,
    pub r_value_m2kw: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioIso6946Response {
    pub element_type: String,
    pub heat_flow: String,
    pub report: ThermalReport,
    pub layer_breakdown: Vec<ThermalLayerBreakdown>,
    pub nycecc_max_u_w_m2k: f64,
    pub nycecc_compliant: bool,
    pub margin_w_m2k: f64,
    pub markdown: Option<String>,
}

pub(crate) fn analyze_studio_iso6946_thermal_inner(req: Iso6946ThermalRequest) -> Result<StudioIso6946Response, (StatusCode, String)> {
    let asm_name = req.assembly_name.trim().to_string();
    if asm_name.is_empty() || asm_name.len() > 256 {
        return Err((StatusCode::BAD_REQUEST, "assembly_name must be 1..=256 characters".to_string()));
    }
    if req.layers.is_empty() || req.layers.len() > MAX_THERMAL_LAYERS {
        return Err((StatusCode::BAD_REQUEST, format!("layers must contain 1..={MAX_THERMAL_LAYERS} entries")));
    }

    let (element_type, category, nycecc_max_u) = match req.element_type.as_deref().unwrap_or("wall").trim().to_ascii_lowercase().as_str() {
        "wall" => ("wall".to_string(), Category::Walls, 0.365_f64),
        "roof" => ("roof".to_string(), Category::Roofs, 0.184_f64),
        "floor" => ("floor".to_string(), Category::Floors, 0.289_f64),
        other => {
            return Err((StatusCode::BAD_REQUEST, format!("unsupported element_type '{other}' (expected wall, roof, or floor)")));
        }
    };

    let (heat_flow_label, heat_dir) = match req.heat_flow.as_deref().unwrap_or("horizontal").trim().to_ascii_lowercase().as_str() {
        "horizontal" => ("horizontal".to_string(), HeatFlowDirection::Horizontal),
        "upward" => ("upward".to_string(), HeatFlowDirection::Upward),
        "downward" => ("downward".to_string(), HeatFlowDirection::Downward),
        other => {
            return Err((StatusCode::BAD_REQUEST, format!("unsupported heat_flow '{other}' (expected horizontal, upward, or downward)")));
        }
    };

    let mut compound_layers = Vec::with_capacity(req.layers.len());
    let mut breakdown = Vec::with_capacity(req.layers.len());
    for layer in req.layers {
        let lname = layer.name.trim().to_string();
        if lname.is_empty() || lname.len() > 128 {
            return Err((StatusCode::BAD_REQUEST, "layer name must be 1..=128 characters".to_string()));
        }
        let thickness_m = check_finite_gt("layer.thickness_m", layer.thickness_m, 0.0, 2.0)?;
        let r_val = match (layer.conductivity_w_mk, layer.r_value_m2kw) {
            (Some(lambda), None) => {
                let lam = check_finite_gt("layer.conductivity_w_mk", lambda, 0.005, 500.0)?;
                thickness_m / lam
            }
            (None, Some(r)) => check_finite_range("layer.r_value_m2kw", r, 0.0, 50.0)?,
            (Some(_), Some(_)) => {
                return Err((StatusCode::BAD_REQUEST, format!("layer '{lname}' cannot specify both conductivity_w_mk and r_value_m2kw")));
            }
            (None, None) => {
                return Err((StatusCode::BAD_REQUEST, format!("layer '{lname}' must specify either conductivity_w_mk or r_value_m2kw")));
            }
        };
        compound_layers.push(CompoundLayer {
            function: LayerFunction::ThermalAir,
            material: lname.clone(),
            thickness_m,
            r_value: r_val,
            unit_cost_per_m2: 0.0,
        });
        breakdown.push(ThermalLayerBreakdown { name: lname, thickness_m, r_value_m2kw: r_val });
    }

    let assembly = CompoundAssembly { name: asm_name, category, fire_rating: String::new(), layers: compound_layers };
    let report = compute_thermal_properties(&assembly, heat_dir);
    let nycecc_compliant = report.u_value_w_m2k <= nycecc_max_u;
    let margin_w_m2k = nycecc_max_u - report.u_value_w_m2k;

    let markdown = if req.include_markdown {
        let mut md = String::new();
        let _ = writeln!(md, "# ISO 6946 Thermal Assembly Report — {}", escape_md_cell(&report.assembly_name));
        let _ = writeln!(
            md,
            "\n- Element: **{}** ({}) | Total Thickness: **{:.3} m**\n- R-total: **{:.3} m²·K/W** (R-{:.1} IP) | U-value: **{:.3} W/(m²·K)**\n- NYCECC 2020 Commercial Zone 4A Default Limit: **<= {:.3} W/(m²·K)** — **{}**\n",
            element_type,
            heat_flow_label,
            report.total_thickness_m,
            report.r_total_m2kw,
            report.r_total_ip,
            report.u_value_w_m2k,
            nycecc_max_u,
            if nycecc_compliant { "PASS" } else { "FAIL" }
        );
        let _ = writeln!(md, "| Layer | Thickness (m) | R-value (m²·K/W) |");
        let _ = writeln!(md, "|-------|---------------|------------------|");
        for l in &breakdown {
            let _ = writeln!(md, "| {} | {:.3} | {:.3} |", escape_md_cell(&l.name), l.thickness_m, l.r_value_m2kw);
        }
        Some(md)
    } else {
        None
    };

    Ok(StudioIso6946Response {
        element_type,
        heat_flow: heat_flow_label,
        report,
        layer_breakdown: breakdown,
        nycecc_max_u_w_m2k: nycecc_max_u,
        nycecc_compliant,
        margin_w_m2k,
        markdown,
    })
}

pub(crate) async fn post_studio_iso6946_thermal(State(state): State<StudioState>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    if let Err((st, msg)) = require_studio_role(&state, &headers, Role::Viewer) {
        return (st, msg).into_response();
    }
    let req: Iso6946ThermalRequest = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => return (StatusCode::UNPROCESSABLE_ENTITY, format!("invalid ISO 6946 thermal payload: {e}")).into_response(),
    };
    match tokio::task::spawn_blocking(move || analyze_studio_iso6946_thermal_inner(req)).await {
        Ok(Ok(resp)) => (StatusCode::OK, Json(resp)).into_response(),
        Ok(Err((st, msg))) => (st, msg).into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "ISO 6946 thermal solver task panicked".to_string()).into_response(),
    }
}

// =========================================================================
// 2. ISO 128 Vector HLR 2D Section / Elevation SVG & Vector PDF 1.7 Sheets
// =========================================================================

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HlrSectionRequest {
    /// View preset: `"north"`, `"south"`, `"east"`, `"west"`, or `"section-aa"` (default `"section-aa"`).
    #[serde(default)]
    pub preset: Option<String>,
    /// Architectural sheet size: `"ansi-d"`, `"arch-d"` (default), `"a1"`, or `"a3"`.
    #[serde(default)]
    pub sheet_size: Option<String>,
    /// Include fine dashed ISO 128 occluded hidden lines (default `true`).
    #[serde(default = "default_true")]
    pub show_hidden: bool,
    /// Include full SVG 1.1 markup string in response (default `true`).
    #[serde(default = "default_true")]
    pub include_svg: bool,
    /// Include Base64-encoded Vector PDF 1.7 sheet bytes in response (default `false`).
    #[serde(default)]
    pub include_pdf_base64: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioHlrSectionResponse {
    pub preset: String,
    pub sheet_size: String,
    pub show_hidden: bool,
    pub svg_byte_len: usize,
    pub pdf_byte_len: usize,
    pub svg: Option<String>,
    pub pdf_base64: Option<String>,
}

pub(crate) fn generate_studio_hlr_section_inner(
    state: &StudioState,
    req: HlrSectionRequest,
) -> Result<StudioHlrSectionResponse, (StatusCode, String)> {
    let preset_raw = req.preset.as_deref().unwrap_or("section-aa");
    let preset = ViewPreset::parse(preset_raw).ok_or_else(|| {
        (StatusCode::BAD_REQUEST, format!("unsupported preset '{preset_raw}' (expected north, south, east, west, or section-aa)"))
    })?;
    let sheet_raw = req.sheet_size.as_deref().unwrap_or("arch-d").trim().to_ascii_lowercase();
    let sheet = match sheet_raw.as_str() {
        "ansi-d" | "ansid" | "ansi d" => SheetSize::AnsiD,
        "arch-d" | "archd" | "arch d" => SheetSize::ArchD,
        "a1" | "iso-a1" => SheetSize::A1,
        "a3" | "iso-a3" => SheetSize::A3,
        _ => {
            return Err((StatusCode::BAD_REQUEST, format!("unsupported sheet_size '{sheet_raw}' (expected ansi-d, arch-d, a1, or a3)")));
        }
    };

    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let bim = rvt_writer_to_bim_model(&w);
    drop(w);

    let (svg, svg_byte_len) = if req.include_svg {
        let s = draw_hlr_section_svg(&bim, preset, req.show_hidden);
        let len = s.len();
        (Some(s), len)
    } else {
        (None, 0)
    };
    let (pdf_base64, pdf_byte_len) = if req.include_pdf_base64 {
        let bytes = export_hlr_section_pdf(&bim, preset, sheet, req.show_hidden);
        let len = bytes.len();
        (Some(base64_encode(&bytes)), len)
    } else {
        (None, 0)
    };

    Ok(StudioHlrSectionResponse {
        preset: preset.label().to_string(),
        sheet_size: sheet.label().to_string(),
        show_hidden: req.show_hidden,
        svg_byte_len,
        pdf_byte_len,
        svg,
        pdf_base64,
    })
}

pub(crate) async fn post_studio_hlr_section(State(state): State<StudioState>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    if let Err((st, msg)) = require_studio_role(&state, &headers, Role::Viewer) {
        return (st, msg).into_response();
    }
    let req: HlrSectionRequest = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => return (StatusCode::UNPROCESSABLE_ENTITY, format!("invalid HLR section payload: {e}")).into_response(),
    };
    match tokio::task::spawn_blocking(move || generate_studio_hlr_section_inner(&state, req)).await {
        Ok(Ok(resp)) => (StatusCode::OK, Json(resp)).into_response(),
        Ok(Err((st, msg))) => (st, msg).into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "HLR section generator task panicked".to_string()).into_response(),
    }
}

// =========================================================================
// 3. IFC4X3 (ISO 16739-1:2024) Infrastructure Alignment & Linear Placement
// =========================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HorizontalSegmentInput {
    /// `"line"`, `"circular_arc"`, or `"clothoid"`.
    pub kind: String,
    /// Segment arc length in meters (`(0.0, 100_000.0]`).
    pub length_m: f64,
    /// Start radius in meters (`0.0` = straight/infinite radius; positive = CCW/left, negative = CW/right).
    #[serde(default)]
    pub start_radius_m: f64,
    /// End radius in meters (used for `"clothoid"`, `0.0` = straight/infinite radius).
    #[serde(default)]
    pub end_radius_m: f64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerticalSegmentInput {
    /// `"constant_gradient"` or `"parabolic_arc"`.
    pub kind: String,
    pub horizontal_length_m: f64,
    pub start_height_m: f64,
    /// Start grade (`dz/ds`, e.g. `0.02` = +2%).
    pub start_gradient: f64,
    /// End grade for `"parabolic_arc"` (defaults to `start_gradient`).
    #[serde(default)]
    pub end_gradient: Option<f64>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LinearPlacementInput {
    pub name: String,
    pub station_m: f64,
    #[serde(default)]
    pub offset_lateral_m: f64,
    #[serde(default)]
    pub offset_vertical_m: f64,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ifc43AlignmentRequest {
    pub name: String,
    /// Projected CRS identifier (e.g. `"EPSG:32618"`).
    #[serde(default)]
    pub crs_epsg: Option<String>,
    #[serde(default)]
    pub eastings: f64,
    #[serde(default)]
    pub northings: f64,
    #[serde(default)]
    pub orthogonal_height: f64,
    #[serde(default)]
    pub start_station_m: f64,
    #[serde(default)]
    pub start_azimuth_rad: f64,
    /// Station sampling interval in meters (`(0.1, 10_000.0]`, default `20.0`).
    #[serde(default)]
    pub sample_interval_m: Option<f64>,
    pub horizontal_segments: Vec<HorizontalSegmentInput>,
    #[serde(default)]
    pub vertical_segments: Vec<VerticalSegmentInput>,
    #[serde(default)]
    pub linear_placements: Vec<LinearPlacementInput>,
    #[serde(default)]
    pub include_ifc43_step: bool,
    #[serde(default)]
    pub include_markdown: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AlignmentStationSample {
    pub station_m: f64,
    pub easting_m: f64,
    pub northing_m: f64,
    pub elevation_m: f64,
    pub azimuth_rad: f64,
    pub grade: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResolvedLinearPlacement {
    pub name: String,
    pub station_m: f64,
    pub offset_lateral_m: f64,
    pub offset_vertical_m: f64,
    pub easting_m: f64,
    pub northing_m: f64,
    pub elevation_m: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioIfc43AlignmentResponse {
    pub name: String,
    pub crs_epsg: String,
    pub total_length_m: f64,
    pub horizontal_segment_count: usize,
    pub vertical_segment_count: usize,
    pub stations: Vec<AlignmentStationSample>,
    pub linear_placements: Vec<ResolvedLinearPlacement>,
    pub ifc43_step: Option<String>,
    pub markdown: Option<String>,
}

/// 8-point Gauss-Legendre nodes & weights on `[-1, 1]` (exact for polynomials up to degree 15).
const GL8_NODES: [f64; 8] = [
    -0.960_289_856_497_536_3,
    -0.796_666_477_413_626_7,
    -0.525_532_409_916_329,
    -0.183_434_642_495_649_8,
    0.183_434_642_495_649_8,
    0.525_532_409_916_329,
    0.796_666_477_413_626_7,
    0.960_289_856_497_536_3,
];
const GL8_WEIGHTS: [f64; 8] = [
    0.101_228_536_290_376_26,
    0.222_381_034_453_374_48,
    0.313_706_645_877_887_3,
    0.362_683_783_378_362,
    0.362_683_783_378_362,
    0.313_706_645_877_887_3,
    0.222_381_034_453_374_48,
    0.101_228_536_290_376_26,
];

#[derive(Debug, Clone)]
struct CompiledHorizSeg {
    kind: &'static str,
    s0: f64,
    len: f64,
    x0: f64,
    y0: f64,
    theta0: f64,
    k0: f64,
    k1: f64,
    r0: f64,
    r1: f64,
}

impl CompiledHorizSeg {
    /// Evaluates `(x, y, theta)` at local arc length `u in [0, len]`.
    /// Uses exact closed-form formulas for lines and circular arcs, and adaptive composite
    /// 8-point Gauss-Legendre quadrature (4..=64 sub-intervals scaled by `|delta_theta|`) for clothoids.
    fn eval(&self, u: f64) -> (f64, f64, f64) {
        let u = u.clamp(0.0, self.len);
        let dk = (self.k1 - self.k0) / self.len;
        let theta_u = self.theta0 + self.k0 * u + 0.5 * dk * u * u;
        if self.kind == "line" || (self.k0.abs() < 1e-12 && self.k1.abs() < 1e-12) {
            return (self.x0 + u * self.theta0.cos(), self.y0 + u * self.theta0.sin(), theta_u);
        }
        if self.kind == "circular_arc" && self.k0.abs() >= 1e-12 {
            let r = 1.0 / self.k0;
            return (self.x0 + r * (theta_u.sin() - self.theta0.sin()), self.y0 - r * (theta_u.cos() - self.theta0.cos()), theta_u);
        }
        let delta_theta = (self.k0 * u + 0.5 * dk * u * u).abs();
        let sub = ((delta_theta / 0.25).ceil() as usize).clamp(4, 64);
        let h = u / sub as f64;
        let mut dx = 0.0;
        let mut dy = 0.0;
        for j in 0..sub {
            let a = j as f64 * h;
            let mid = a + 0.5 * h;
            let half = 0.5 * h;
            for i in 0..8 {
                let s = mid + half * GL8_NODES[i];
                let th = self.theta0 + self.k0 * s + 0.5 * dk * s * s;
                let w = half * GL8_WEIGHTS[i];
                dx += w * th.cos();
                dy += w * th.sin();
            }
        }
        (self.x0 + dx, self.y0 + dy, theta_u)
    }
}

#[derive(Debug, Clone)]
struct CompiledVertSeg {
    kind: &'static str,
    s0: f64,
    len: f64,
    z0: f64,
    g0: f64,
    g1: f64,
}

impl CompiledVertSeg {
    fn eval(&self, d: f64) -> (f64, f64) {
        let d = d.clamp(0.0, self.len);
        let dg = (self.g1 - self.g0) / self.len;
        let z = self.z0 + self.g0 * d + 0.5 * dg * d * d;
        let g = self.g0 + dg * d;
        (z, g)
    }
}

pub(crate) fn generate_studio_ifc43_alignment_inner(
    req: Ifc43AlignmentRequest,
) -> Result<StudioIfc43AlignmentResponse, (StatusCode, String)> {
    let name = req.name.trim().to_string();
    if name.is_empty() || name.len() > 256 {
        return Err((StatusCode::BAD_REQUEST, "alignment name must be 1..=256 characters".to_string()));
    }
    let crs_epsg = req.crs_epsg.as_deref().unwrap_or("EPSG:32618").trim().to_string();
    if crs_epsg.is_empty() || crs_epsg.len() > 64 {
        return Err((StatusCode::BAD_REQUEST, "crs_epsg must be 1..=64 characters".to_string()));
    }
    let eastings = check_finite_range("eastings", req.eastings, -1e9, 1e9)?;
    let northings = check_finite_range("northings", req.northings, -1e9, 1e9)?;
    let ortho_h = check_finite_range("orthogonal_height", req.orthogonal_height, -1e5, 1e5)?;
    let start_st = check_finite_range("start_station_m", req.start_station_m, -1e7, 1e7)?;
    let start_az = check_finite_range("start_azimuth_rad", req.start_azimuth_rad, -100.0, 100.0)?;
    let sample_step = check_finite_gt("sample_interval_m", req.sample_interval_m.unwrap_or(20.0), 0.1, 10_000.0)?;

    if req.horizontal_segments.is_empty() || req.horizontal_segments.len() > MAX_ALIGNMENT_SEGMENTS {
        return Err((StatusCode::BAD_REQUEST, format!("horizontal_segments must contain 1..={MAX_ALIGNMENT_SEGMENTS} entries")));
    }
    if req.vertical_segments.len() > MAX_ALIGNMENT_SEGMENTS {
        return Err((StatusCode::BAD_REQUEST, format!("vertical_segments must contain 0..={MAX_ALIGNMENT_SEGMENTS} entries")));
    }
    if req.linear_placements.len() > MAX_LINEAR_PLACEMENTS {
        return Err((StatusCode::BAD_REQUEST, format!("linear_placements must contain 0..={MAX_LINEAR_PLACEMENTS} entries")));
    }

    let mut h_segs = Vec::with_capacity(req.horizontal_segments.len());
    let mut cur_s = start_st;
    let mut cur_x = 0.0_f64;
    let mut cur_y = 0.0_f64;
    let mut cur_th = start_az;

    for (idx, seg) in req.horizontal_segments.iter().enumerate() {
        let len = check_finite_gt(&format!("horizontal_segments[{idx}].length_m"), seg.length_m, 0.0, 100_000.0)?;
        let r0 = check_finite_range(&format!("horizontal_segments[{idx}].start_radius_m"), seg.start_radius_m, -1e8, 1e8)?;
        let r1 = check_finite_range(&format!("horizontal_segments[{idx}].end_radius_m"), seg.end_radius_m, -1e8, 1e8)?;
        let (kind, k0, k1): (&'static str, f64, f64) = match seg.kind.trim().to_ascii_lowercase().as_str() {
            "line" | "tangent" => ("line", 0.0, 0.0),
            "circular_arc" | "circulararc" | "arc" => {
                if r0.abs() < 0.5 {
                    return Err((
                        StatusCode::BAD_REQUEST,
                        format!("horizontal_segments[{idx}] circular_arc requires |start_radius_m| >= 0.5"),
                    ));
                }
                ("circular_arc", 1.0 / r0, 1.0 / r0)
            }
            "clothoid" | "spiral" => {
                if r0.abs() < 0.5 && r1.abs() < 0.5 {
                    return Err((
                        StatusCode::BAD_REQUEST,
                        format!("horizontal_segments[{idx}] clothoid requires at least one radius with |r| >= 0.5"),
                    ));
                }
                let ka = if r0.abs() >= 0.5 { 1.0 / r0 } else { 0.0 };
                let kb = if r1.abs() >= 0.5 { 1.0 / r1 } else { 0.0 };
                if (kb - ka).abs() < 1e-12 {
                    return Err((
                        StatusCode::BAD_REQUEST,
                        format!(
                            "horizontal_segments[{idx}] clothoid requires distinct start and end curvatures; use line or circular_arc for constant curvature"
                        ),
                    ));
                }
                ("clothoid", ka, kb)
            }
            other => {
                return Err((
                    StatusCode::BAD_REQUEST,
                    format!("unsupported horizontal segment kind '{other}' (expected line, circular_arc, or clothoid)"),
                ));
            }
        };
        let compiled = CompiledHorizSeg { kind, s0: cur_s, len, x0: cur_x, y0: cur_y, theta0: cur_th, k0, k1, r0, r1 };
        let (nx, ny, nth) = compiled.eval(len);
        cur_s += len;
        cur_x = nx;
        cur_y = ny;
        cur_th = nth;
        h_segs.push(compiled);
    }

    let total_length_m = cur_s - start_st;
    let end_st = cur_s;

    let mut v_segs = Vec::with_capacity(req.vertical_segments.len());
    let mut v_cur_s = start_st;
    for (idx, vs) in req.vertical_segments.iter().enumerate() {
        let len = check_finite_gt(&format!("vertical_segments[{idx}].horizontal_length_m"), vs.horizontal_length_m, 0.0, 100_000.0)?;
        let z0 = check_finite_range(&format!("vertical_segments[{idx}].start_height_m"), vs.start_height_m, -1e5, 1e5)?;
        let g0 = check_finite_range(&format!("vertical_segments[{idx}].start_gradient"), vs.start_gradient, -1.0, 1.0)?;
        let g1_raw = vs.end_gradient.unwrap_or(g0);
        let g1 = check_finite_range(&format!("vertical_segments[{idx}].end_gradient"), g1_raw, -1.0, 1.0)?;
        let kind: &'static str = match vs.kind.trim().to_ascii_lowercase().as_str() {
            "constant_gradient" | "constantgradient" => "constant_gradient",
            "parabolic_arc" | "parabolicarc" => "parabolic_arc",
            other => {
                return Err((
                    StatusCode::BAD_REQUEST,
                    format!("unsupported vertical segment kind '{other}' (expected constant_gradient or parabolic_arc)"),
                ));
            }
        };
        let g1_eff = if kind == "constant_gradient" { g0 } else { g1 };
        v_segs.push(CompiledVertSeg { kind, s0: v_cur_s, len, z0, g0, g1: g1_eff });
        v_cur_s += len;
    }

    let eval_at_station = |station: f64| -> (f64, f64, f64, f64, f64) {
        let h_seg =
            h_segs.iter().find(|s| station >= s.s0 && station <= s.s0 + s.len).unwrap_or_else(|| h_segs.last().expect("non-empty h_segs"));
        let (lx, ly, az) = h_seg.eval(station - h_seg.s0);
        let (z, g) = if let Some(vs) = v_segs.iter().find(|v| station >= v.s0 && station <= v.s0 + v.len) {
            vs.eval(station - vs.s0)
        } else if let Some(first_v) = v_segs.first()
            && station < first_v.s0
        {
            first_v.eval(0.0)
        } else if let Some(last_v) = v_segs.last() {
            last_v.eval(last_v.len)
        } else {
            (ortho_h, 0.0)
        };
        (eastings + lx, northings + ly, z, az, g)
    };

    let n_samples = ((total_length_m / sample_step).ceil() as usize + 1).min(MAX_ALIGNMENT_SAMPLES);
    let eff_step = if n_samples > 1 { total_length_m / (n_samples - 1) as f64 } else { total_length_m };
    let mut stations = Vec::with_capacity(n_samples);
    for i in 0..n_samples {
        let st = if i + 1 == n_samples { end_st } else { start_st + i as f64 * eff_step };
        let (e, n, z, az, g) = eval_at_station(st);
        stations.push(AlignmentStationSample { station_m: st, easting_m: e, northing_m: n, elevation_m: z, azimuth_rad: az, grade: g });
    }

    let mut placements = Vec::with_capacity(req.linear_placements.len());
    for (idx, lp) in req.linear_placements.iter().enumerate() {
        let pname = lp.name.trim().to_string();
        if pname.is_empty() || pname.len() > 128 {
            return Err((StatusCode::BAD_REQUEST, format!("linear_placements[{idx}].name must be 1..=128 characters")));
        }
        let st = check_finite_range(&format!("linear_placements[{idx}].station_m"), lp.station_m, start_st, end_st)?;
        let lat = check_finite_range(&format!("linear_placements[{idx}].offset_lateral_m"), lp.offset_lateral_m, -1000.0, 1000.0)?;
        let vert = check_finite_range(&format!("linear_placements[{idx}].offset_vertical_m"), lp.offset_vertical_m, -1000.0, 1000.0)?;
        let (e, n, z, az, _) = eval_at_station(st);
        // Lateral offset positive to left of tangent (-sin(az), cos(az))
        placements.push(ResolvedLinearPlacement {
            name: pname,
            station_m: st,
            offset_lateral_m: lat,
            offset_vertical_m: vert,
            easting_m: e - lat * az.sin(),
            northing_m: n + lat * az.cos(),
            elevation_m: z + vert,
        });
    }

    let ifc43_step = if req.include_ifc43_step {
        let mut s = String::with_capacity(4096);
        let _ = writeln!(s, "ISO-10303-21;");
        let _ = writeln!(s, "HEADER;");
        let _ = writeln!(s, "FILE_DESCRIPTION(('RevCraft Studio IFC4X3 Alignment'),'2;1');");
        let _ = writeln!(
            s,
            "FILE_NAME('{}.ifc','2026-12-26T00:00:00',('RevCraft Studio'),('RevCraft'),'RevCraft','RevCraft','');",
            escape_step_str(&name)
        );
        let _ = writeln!(s, "FILE_SCHEMA(('IFC4X3_ADD2'));");
        let _ = writeln!(s, "ENDSEC;");
        let _ = writeln!(s, "DATA;");
        let _ = writeln!(s, "#1=IFCPROJECT('0000000000000000000001',$,'{}',$,$,$,$,(#2),$);", escape_step_str(&name));
        let _ = writeln!(s, "#2=IFCGEOMETRICREPRESENTATIONCONTEXT($,'Model',3,1.E-5,#3,$);");
        let _ = writeln!(s, "#3=IFCAXIS2PLACEMENT3D(#4,$,$);");
        let _ = writeln!(s, "#4=IFCCARTESIANPOINT((0.,0.,0.));");
        let _ = writeln!(s, "#5=IFCPROJECTEDCRS('{}','{}',$,$,$,$,$);", escape_step_str(&crs_epsg), escape_step_str(&crs_epsg));
        let _ = writeln!(s, "#6=IFCMAPCONVERSION(#2,#5,{eastings:.6},{northings:.6},{ortho_h:.6},1.,0.,1.);");
        let _ = writeln!(s, "#7=IFCSITE('0000000000000000000002',$,'Site',$,$,$,$,$,.ELEMENT.,$,$,$,$,$);");
        let _ = writeln!(s, "#8=IFCRELAGGREGATES('0000000000000000000003',$,$,$,#1,(#7));");
        // Canonical 2D local frame for ParentCurve definitions inside IfcCurveSegment
        let _ = writeln!(s, "#10=IFCCARTESIANPOINT((0.,0.));");
        let _ = writeln!(s, "#11=IFCDIRECTION((1.,0.));");
        let _ = writeln!(s, "#12=IFCVECTOR(#11,1.);");
        let _ = writeln!(s, "#13=IFCAXIS2PLACEMENT2D(#10,#11);");

        let mut next_id = 20usize;
        let mut cseg_ids = Vec::with_capacity(h_segs.len());
        let mut h_seg_ids = Vec::with_capacity(h_segs.len() + 1);
        for (seg_idx, hs) in h_segs.iter().enumerate() {
            let p_id = next_id;
            let d_id = next_id + 1;
            let ax_id = next_id + 2;
            let parent_id = next_id + 3;
            let cseg_id = next_id + 4;
            let hparam_id = next_id + 5;
            let aseg_id = next_id + 6;
            next_id += 7;
            let _ = writeln!(s, "#{p_id}=IFCCARTESIANPOINT(({:.6},{:.6}));", hs.x0, hs.y0);
            let _ = writeln!(s, "#{d_id}=IFCDIRECTION(({:.8},{:.8}));", hs.theta0.cos(), hs.theta0.sin());
            let _ = writeln!(s, "#{ax_id}=IFCAXIS2PLACEMENT2D(#{p_id},#{d_id});");
            let (predef, seg_start, seg_len) = match hs.kind {
                "line" => {
                    let _ = writeln!(s, "#{parent_id}=IFCLINE(#10,#12);");
                    (".LINE.", 0.0_f64, hs.len)
                }
                "circular_arc" => {
                    let cp_id = next_id;
                    let cd_id = next_id + 1;
                    let cax_id = next_id + 2;
                    next_id += 3;
                    let dir_y = if hs.r0 >= 0.0 { -1.0 } else { 1.0 };
                    let _ = writeln!(s, "#{cp_id}=IFCCARTESIANPOINT((0.,{:.6}));", hs.r0);
                    let _ = writeln!(s, "#{cd_id}=IFCDIRECTION((0.,{dir_y:.1}));");
                    let _ = writeln!(s, "#{cax_id}=IFCAXIS2PLACEMENT2D(#{cp_id},#{cd_id});");
                    let _ = writeln!(s, "#{parent_id}=IFCCIRCLE(#{cax_id},{:.6});", hs.r0.abs());
                    let signed_len = if hs.r0 < 0.0 { -hs.len } else { hs.len };
                    (".CIRCULARARC.", 0.0_f64, signed_len)
                }
                _ => {
                    let dk = hs.k1 - hs.k0;
                    let a_sq = hs.len / dk.abs();
                    let a_const = a_sq.sqrt().copysign(dk);
                    let u0 = hs.k0 * a_sq * dk.signum();
                    let _ = writeln!(s, "#{parent_id}=IFCCLOTHOID(#13,{a_const:.6});");
                    (".CLOTHOID.", u0, hs.len)
                }
            };
            let transition = if seg_idx + 1 == h_segs.len() { ".DISCONTINUOUS." } else { ".CONTSAMEGRADIENTSAMECURVATURE." };
            let _ = writeln!(
                s,
                "#{cseg_id}=IFCCURVESEGMENT({transition},#{ax_id},IFCLENGTHMEASURE({seg_start:.6}),IFCLENGTHMEASURE({seg_len:.6}),#{parent_id});"
            );
            let _ = writeln!(
                s,
                "#{hparam_id}=IFCALIGNMENTHORIZONTALSEGMENT($,$,#{p_id},{:.8},{:.6},{:.6},{:.6},$,{predef});",
                hs.theta0, hs.r0, hs.r1, hs.len
            );
            let _ = writeln!(s, "#{aseg_id}=IFCALIGNMENTSEGMENT('00000000000000000H{aseg_id:04}',$,$,$,$,$,$,#{hparam_id});");
            cseg_ids.push(cseg_id);
            h_seg_ids.push(aseg_id);
        }
        // Mandatory zero-length terminating horizontal segment (ISO 16739-1:2024)
        let term_p = next_id;
        let term_hp = next_id + 1;
        let term_seg = next_id + 2;
        next_id += 3;
        let _ = writeln!(s, "#{term_p}=IFCCARTESIANPOINT(({cur_x:.6},{cur_y:.6}));");
        let _ = writeln!(s, "#{term_hp}=IFCALIGNMENTHORIZONTALSEGMENT($,$,#{term_p},{cur_th:.8},0.,0.,0.,$,.LINE.);");
        let _ = writeln!(s, "#{term_seg}=IFCALIGNMENTSEGMENT('0000000000000000HT{term_seg:04}',$,$,$,$,$,$,#{term_hp});");
        h_seg_ids.push(term_seg);

        let comp_curve_id = next_id;
        let shape_rep_id = next_id + 1;
        let prod_shape_id = next_id + 2;
        let align_id = next_id + 3;
        let horiz_id = next_id + 4;
        next_id += 5;
        let cseg_list = cseg_ids.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(",");
        let hseg_list = h_seg_ids.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(",");
        let _ = writeln!(s, "#{comp_curve_id}=IFCCOMPOSITECURVE(({cseg_list}),.F.);");
        let _ = writeln!(s, "#{shape_rep_id}=IFCSHAPEREPRESENTATION(#2,'Axis','Curve2D',(#{comp_curve_id}));");
        let _ = writeln!(s, "#{prod_shape_id}=IFCPRODUCTDEFINITIONSHAPE($,$,(#{shape_rep_id}));");
        let _ = writeln!(s, "#{align_id}=IFCALIGNMENT('0000000000000000000010',$,'{}',$,$,$,#{prod_shape_id},$);", escape_step_str(&name));
        let _ = writeln!(s, "#9=IFCRELCONTAINEDINSPATIALSTRUCTURE('0000000000000000000004',$,$,$,(#{align_id}),#7);");
        let _ = writeln!(s, "#{horiz_id}=IFCALIGNMENTHORIZONTAL('0000000000000000000011',$,'Horizontal',$,$,$,$);");
        let mut layout_ids = vec![horiz_id];
        let _ = writeln!(s, "#{next_id}=IFCRELNESTS('0000000000000000000012',$,$,$,#{horiz_id},({hseg_list}));");
        next_id += 1;

        if !v_segs.is_empty() {
            let vert_id = next_id;
            next_id += 1;
            let mut v_seg_ids = Vec::with_capacity(v_segs.len() + 1);
            let mut last_s = start_st;
            let mut last_z = ortho_h;
            let mut last_g = 0.0;
            for vs in &v_segs {
                let vp_id = next_id;
                let vs_id = next_id + 1;
                next_id += 2;
                let predef = if vs.kind == "parabolic_arc" { ".PARABOLICARC." } else { ".CONSTANTGRADIENT." };
                let _ = writeln!(
                    s,
                    "#{vp_id}=IFCALIGNMENTVERTICALSEGMENT($,$,{:.6},{:.6},{:.6},{:.6},{:.6},$,{predef});",
                    vs.s0, vs.len, vs.z0, vs.g0, vs.g1
                );
                let _ = writeln!(s, "#{vs_id}=IFCALIGNMENTSEGMENT('00000000000000000V{vs_id:04}',$,$,$,$,$,$,#{vp_id});");
                v_seg_ids.push(vs_id);
                let (ez, eg) = vs.eval(vs.len);
                last_s = vs.s0 + vs.len;
                last_z = ez;
                last_g = eg;
            }
            // Mandatory zero-length terminating vertical segment
            let tvp = next_id;
            let tvs = next_id + 1;
            next_id += 2;
            let _ = writeln!(
                s,
                "#{tvp}=IFCALIGNMENTVERTICALSEGMENT($,$,{last_s:.6},0.,{last_z:.6},{last_g:.6},{last_g:.6},$,.CONSTANTGRADIENT.);"
            );
            let _ = writeln!(s, "#{tvs}=IFCALIGNMENTSEGMENT('0000000000000000VT{tvs:04}',$,$,$,$,$,$,#{tvp});");
            v_seg_ids.push(tvs);
            let vseg_list = v_seg_ids.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(",");
            let _ = writeln!(s, "#{vert_id}=IFCALIGNMENTVERTICAL('0000000000000000000013',$,'Vertical',$,$,$,$);");
            let _ = writeln!(s, "#{next_id}=IFCRELNESTS('0000000000000000000014',$,$,$,#{vert_id},({vseg_list}));");
            next_id += 1;
            layout_ids.push(vert_id);
        }
        let layout_list = layout_ids.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(",");
        let _ = writeln!(s, "#{next_id}=IFCRELNESTS('0000000000000000000015',$,$,$,#{align_id},({layout_list}));");
        next_id += 1;

        for lp in &placements {
            let pbd = next_id;
            let a2l = next_id + 1;
            let linp = next_id + 2;
            next_id += 3;
            let _ = writeln!(
                s,
                "#{pbd}=IFCPOINTBYDISTANCEEXPRESSION(IFCLENGTHMEASURE({:.6}),{:.6},{:.6},0.,#{comp_curve_id});",
                lp.station_m - start_st,
                lp.offset_lateral_m,
                lp.offset_vertical_m
            );
            let _ = writeln!(s, "#{a2l}=IFCAXIS2PLACEMENTLINEAR(#{pbd},$,$);");
            let _ = writeln!(s, "#{linp}=IFCLINEARPLACEMENT($,#{a2l},$);");
        }
        let _ = writeln!(s, "ENDSEC;");
        let _ = writeln!(s, "END-ISO-10303-21;");
        Some(s)
    } else {
        None
    };

    let markdown = if req.include_markdown {
        let mut md = String::new();
        let _ = writeln!(md, "# IFC4X3 Alignment Report — {}", escape_md_cell(&name));
        let _ = writeln!(
            md,
            "\n- CRS: **{}** | Origin: ({:.2} E, {:.2} N, {:.2} Z) | Total Length: **{:.2} m**\n- Segments: {} horizontal, {} vertical | Linear Placements: {}\n",
            escape_md_cell(&crs_epsg),
            eastings,
            northings,
            ortho_h,
            total_length_m,
            h_segs.len(),
            v_segs.len(),
            placements.len()
        );
        let _ = writeln!(md, "| Station (m) | Easting (m) | Northing (m) | Elevation (m) | Grade (%) |");
        let _ = writeln!(md, "|-------------|-------------|--------------|---------------|-----------|");
        for st in stations.iter().take(20) {
            let _ = writeln!(
                md,
                "| {:.2} | {:.3} | {:.3} | {:.3} | {:.2}% |",
                st.station_m,
                st.easting_m,
                st.northing_m,
                st.elevation_m,
                st.grade * 100.0
            );
        }
        Some(md)
    } else {
        None
    };

    Ok(StudioIfc43AlignmentResponse {
        name,
        crs_epsg,
        total_length_m,
        horizontal_segment_count: h_segs.len(),
        vertical_segment_count: v_segs.len(),
        stations,
        linear_placements: placements,
        ifc43_step,
        markdown,
    })
}

pub(crate) async fn post_studio_ifc43_alignment(State(state): State<StudioState>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    if let Err((st, msg)) = require_studio_role(&state, &headers, Role::Viewer) {
        return (st, msg).into_response();
    }
    let req: Ifc43AlignmentRequest = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => return (StatusCode::UNPROCESSABLE_ENTITY, format!("invalid IFC4X3 alignment payload: {e}")).into_response(),
    };
    match tokio::task::spawn_blocking(move || generate_studio_ifc43_alignment_inner(req)).await {
        Ok(Ok(resp)) => (StatusCode::OK, Json(resp)).into_response(),
        Ok(Err((st, msg))) => (st, msg).into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "IFC4X3 alignment solver task panicked".to_string()).into_response(),
    }
}

// =========================================================================
// 4. Parametric Solid Geometry Engine (W-Shape, Sloped Glazing, Multi-Story Stair)
// =========================================================================

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ParametricSolidsRequest {
    /// `"w_shape"`, `"sloped_glazing"`, or `"multi_story_stair"`.
    pub kind: String,
    // W-shape parameters
    #[serde(default)]
    pub preset: Option<String>,
    #[serde(default)]
    pub length_m: Option<f64>,
    #[serde(default)]
    pub depth_d_m: Option<f64>,
    #[serde(default)]
    pub flange_width_bf_m: Option<f64>,
    #[serde(default)]
    pub flange_thickness_tf_m: Option<f64>,
    #[serde(default)]
    pub web_thickness_tw_m: Option<f64>,
    // Sloped glazing parameters
    #[serde(default)]
    pub span_u_m: Option<f64>,
    #[serde(default)]
    pub slant_v_m: Option<f64>,
    #[serde(default)]
    pub slope_deg: Option<f64>,
    #[serde(default)]
    pub max_spacing_u_m: Option<f64>,
    #[serde(default)]
    pub max_spacing_v_m: Option<f64>,
    // Multi-story stair parameters
    #[serde(default)]
    pub topology: Option<String>,
    #[serde(default)]
    pub width_m: Option<f64>,
    #[serde(default)]
    pub story_heights_m: Option<Vec<f64>>,
    #[serde(default)]
    pub max_riser_m: Option<f64>,
    #[serde(default)]
    pub tread_depth_m: Option<f64>,
    #[serde(default = "default_true")]
    pub include_railings: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioParametricSolidsResponse {
    pub kind: String,
    pub vertex_count: usize,
    pub triangle_count: usize,
    pub watertight: bool,
    pub volume_m3: f64,
    pub section_properties: Option<SectionProperties>,
    pub mullion_count: Option<usize>,
    pub transom_count: Option<usize>,
    pub panel_count: Option<usize>,
    pub total_risers: Option<usize>,
    pub actual_riser_m: Option<f64>,
    pub baluster_clear_spacing_m: Option<f64>,
    pub ibc_compliant: Option<bool>,
    pub ibc_notes: Vec<String>,
}

fn summarize_meshes(meshes: &[PolyMesh]) -> (usize, usize, bool, f64) {
    let mut verts = 0usize;
    let mut tris = 0usize;
    let mut watertight = !meshes.is_empty();
    let mut vol = 0.0_f64;
    for m in meshes {
        let inv = m.invariants();
        verts += inv.vertices;
        tris += inv.triangles;
        if !inv.watertight {
            watertight = false;
        }
        vol += inv.volume;
    }
    (verts, tris, watertight, vol)
}

pub(crate) fn analyze_studio_parametric_solids_inner(
    req: ParametricSolidsRequest,
) -> Result<StudioParametricSolidsResponse, (StatusCode, String)> {
    match req.kind.trim().to_ascii_lowercase().as_str() {
        "w_shape" => {
            let len = check_finite_gt("length_m", req.length_m.unwrap_or(6.0), 0.05, 100.0)?;
            let spec = if let Some(ref preset) = req.preset {
                match preset.trim().to_ascii_uppercase().as_str() {
                    "W14X90" => WShapeSpec::W14X90,
                    "W18X50" => WShapeSpec::W18X50,
                    other => {
                        return Err((
                            StatusCode::BAD_REQUEST,
                            format!(
                                "unsupported W-shape preset '{other}' (expected W14X90 or W18X50, or omit preset and pass custom dims)"
                            ),
                        ));
                    }
                }
            } else {
                let d = check_finite_gt("depth_d_m", req.depth_d_m.unwrap_or(0.356), 0.05, 3.0)?;
                let bf = check_finite_gt("flange_width_bf_m", req.flange_width_bf_m.unwrap_or(0.200), 0.05, 2.0)?;
                let tf = check_finite_gt("flange_thickness_tf_m", req.flange_thickness_tf_m.unwrap_or(0.015), 0.002, 0.2)?;
                let tw = check_finite_gt("web_thickness_tw_m", req.web_thickness_tw_m.unwrap_or(0.010), 0.002, 0.2)?;
                if 2.0 * tf >= d || tw >= bf {
                    return Err((
                        StatusCode::BAD_REQUEST,
                        "invalid W-shape dimensions: require depth_d_m > 2*flange_thickness_tf_m and flange_width_bf_m > web_thickness_tw_m"
                            .to_string(),
                    ));
                }
                WShapeSpec { depth_d: d, flange_width_bf: bf, flange_thickness_tf: tf, web_thickness_tw: tw }
            };
            let props = spec.section_properties();
            let mesh = extrude_w_shape(&spec, Vec3::new(0.0, 0.0, 0.0), Vec3::new(len, 0.0, 0.0)).ok_or_else(|| {
                (StatusCode::BAD_REQUEST, "invalid W-shape dimensions (require depth > 2*tf and flange_width > tw)".to_string())
            })?;
            let (vertex_count, triangle_count, watertight, volume_m3) = summarize_meshes(&[mesh]);
            Ok(StudioParametricSolidsResponse {
                kind: "w_shape".to_string(),
                vertex_count,
                triangle_count,
                watertight,
                volume_m3,
                section_properties: Some(props),
                mullion_count: None,
                transom_count: None,
                panel_count: None,
                total_risers: None,
                actual_riser_m: None,
                baluster_clear_spacing_m: None,
                ibc_compliant: None,
                ibc_notes: Vec::new(),
            })
        }
        "sloped_glazing" => {
            let span_u = check_finite_gt("span_u_m", req.span_u_m.unwrap_or(6.0), 0.3, 100.0)?;
            let slant_v = check_finite_gt("slant_v_m", req.slant_v_m.unwrap_or(3.6), 0.3, 100.0)?;
            let slope_deg = check_finite_range("slope_deg", req.slope_deg.unwrap_or(0.0), 0.0, 85.0)?;
            let max_u = check_finite_gt("max_spacing_u_m", req.max_spacing_u_m.unwrap_or(1.5), 0.2, 10.0)?;
            let max_v = check_finite_gt("max_spacing_v_m", req.max_spacing_v_m.unwrap_or(1.2), 0.2, 10.0)?;
            let est_panels = ((span_u / max_u).ceil() as usize).saturating_mul((slant_v / max_v).ceil() as usize);
            if est_panels > MAX_CURTAIN_PANELS {
                return Err((
                    StatusCode::BAD_REQUEST,
                    format!("sloped_glazing grid ({est_panels} panels) exceeds maximum {MAX_CURTAIN_PANELS} panels"),
                ));
            }
            let spec = CurtainSystemSpec {
                origin: Vec3::new(0.0, 0.0, 0.0),
                end_xy: Vec2::new(span_u, 0.0),
                height_or_slant_m: slant_v,
                slope_deg,
                u_layout: GridLayout::MaximumSpacing(max_u),
                v_layout: GridLayout::MaximumSpacing(max_v),
                ..CurtainSystemSpec::default()
            };
            let cg = build_curtain_system(&spec);
            let mut all = Vec::with_capacity(cg.mullions.len() + cg.transoms.len() + cg.panels.len());
            all.extend(cg.mullions.iter().cloned());
            all.extend(cg.transoms.iter().cloned());
            all.extend(cg.panels.iter().cloned());
            let (vertex_count, triangle_count, watertight, volume_m3) = summarize_meshes(&all);
            Ok(StudioParametricSolidsResponse {
                kind: "sloped_glazing".to_string(),
                vertex_count,
                triangle_count,
                watertight,
                volume_m3,
                section_properties: None,
                mullion_count: Some(cg.mullions.len()),
                transom_count: Some(cg.transoms.len()),
                panel_count: Some(cg.panels.len()),
                total_risers: None,
                actual_riser_m: None,
                baluster_clear_spacing_m: None,
                ibc_compliant: None,
                ibc_notes: Vec::new(),
            })
        }
        "multi_story_stair" => {
            let topology = match req.topology.as_deref().unwrap_or("u_shape").trim().to_ascii_lowercase().as_str() {
                "straight" => StairTopology::Straight,
                "l_shape" | "lshape" => StairTopology::LShape,
                "u_shape" | "ushape" => StairTopology::UShape,
                other => {
                    return Err((
                        StatusCode::BAD_REQUEST,
                        format!("unsupported stair topology '{other}' (expected straight, l_shape, or u_shape)"),
                    ));
                }
            };
            let width_m = check_finite_gt("width_m", req.width_m.unwrap_or(1.2), 0.6, 6.0)?;
            let heights = req.story_heights_m.unwrap_or_else(|| vec![3.2]);
            if heights.is_empty() || heights.len() > MAX_STAIR_STORIES {
                return Err((StatusCode::BAD_REQUEST, format!("story_heights_m must contain 1..={MAX_STAIR_STORIES} stories")));
            }
            for (i, &h) in heights.iter().enumerate() {
                check_finite_gt(&format!("story_heights_m[{i}]"), h, 1.0, 12.0)?;
            }
            let max_riser_m = check_finite_gt("max_riser_m", req.max_riser_m.unwrap_or(0.178), 0.10, 0.25)?;
            let tread_depth_m = check_finite_gt("tread_depth_m", req.tread_depth_m.unwrap_or(0.28), 0.20, 0.50)?;
            let est_risers: usize = heights.iter().map(|&h| (h / max_riser_m).ceil() as usize).fold(0usize, usize::saturating_add);
            if est_risers > MAX_TOTAL_STAIR_RISERS {
                return Err((
                    StatusCode::BAD_REQUEST,
                    format!("multi_story_stair ({est_risers} risers) exceeds maximum {MAX_TOTAL_STAIR_RISERS} total risers"),
                ));
            }
            let spec = MultiStairSpec {
                origin: Vec3::new(0.0, 0.0, 0.0),
                dir_xy: Vec2::new(1.0, 0.0),
                width_m,
                story_heights_m: heights,
                topology,
                max_riser_m,
                tread_depth_m,
                waist_thickness_m: 0.18,
                landing_thickness_m: 0.20,
                stairwell_gap_m: 0.20,
                include_railings: req.include_railings,
            };
            let st = build_multi_story_stair(&spec);
            let mut all = Vec::with_capacity(st.flights.len() + st.landings.len() + st.railings.len());
            all.extend(st.flights.iter().cloned());
            all.extend(st.landings.iter().cloned());
            all.extend(st.railings.iter().cloned());
            let (vertex_count, triangle_count, watertight, volume_m3) = summarize_meshes(&all);
            let mut notes = Vec::new();
            let mut ok = true;
            if !(0.102..=0.178).contains(&st.actual_riser_m) {
                ok = false;
                notes.push(format!("Riser {:.3} m outside IBC 2024 §1011.5.2 [0.102, 0.178] m", st.actual_riser_m));
            }
            if st.tread_depth_m < 0.279 {
                ok = false;
                notes.push(format!("Tread {:.3} m < IBC 2024 §1011.5.2 min 0.279 m", st.tread_depth_m));
            }
            if width_m < 1.118 {
                ok = false;
                notes.push(format!("Width {:.3} m < IBC 2024 §1011.2 commercial min 1.118 m", width_m));
            }
            if req.include_railings && st.baluster_clear_spacing_m >= 0.102 {
                ok = false;
                notes.push(format!("Baluster spacing {:.3} m >= IBC 2024 §1015.4 0.102 m (4 in sphere)", st.baluster_clear_spacing_m));
            }
            Ok(StudioParametricSolidsResponse {
                kind: "multi_story_stair".to_string(),
                vertex_count,
                triangle_count,
                watertight,
                volume_m3,
                section_properties: None,
                mullion_count: None,
                transom_count: None,
                panel_count: None,
                total_risers: Some(st.total_risers),
                actual_riser_m: Some(st.actual_riser_m),
                baluster_clear_spacing_m: Some(st.baluster_clear_spacing_m),
                ibc_compliant: Some(ok),
                ibc_notes: notes,
            })
        }
        other => Err((
            StatusCode::BAD_REQUEST,
            format!("unsupported parametric solid kind '{other}' (expected w_shape, sloped_glazing, or multi_story_stair)"),
        )),
    }
}

pub(crate) async fn post_studio_parametric_solids(
    State(state): State<StudioState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    if let Err((st, msg)) = require_studio_role(&state, &headers, Role::Viewer) {
        return (st, msg).into_response();
    }
    let req: ParametricSolidsRequest = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => return (StatusCode::UNPROCESSABLE_ENTITY, format!("invalid parametric solids payload: {e}")).into_response(),
    };
    match tokio::task::spawn_blocking(move || analyze_studio_parametric_solids_inner(req)).await {
        Ok(Ok(resp)) => (StatusCode::OK, Json(resp)).into_response(),
        Ok(Err((st, msg))) => (st, msg).into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "parametric solids task panicked".to_string()).into_response(),
    }
}
