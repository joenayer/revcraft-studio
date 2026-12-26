//! Phase 38 — Standalone RC Structural Member Designer (EC2 & ACI 318-19), BS 8666:2020
//! Parametric Rebar Shape Calculator, Darcy-Weisbach Hydraulic Pipe Headloss Calculator,
//! and EN ISO 52016 Building Envelope Heat-Transfer & Code Compliance Analyzer
//! (MCP Tools #109–#112):
//! 1. Standalone RC Beam & Tied Column Designer (`POST /api/studio/structural/member-design`)
//! 2. BS 8666:2020 Parametric Rebar Shape Calculator (`POST /api/studio/structural/rebar-shape`)
//! 3. Darcy-Weisbach Pipe Headloss Calculator (`POST /api/studio/mep/pipe-headloss`)
//! 4. EN ISO 52016 Envelope Transfer & Compliance (`POST /api/studio/energy/envelope-transfer`)

use std::collections::HashSet;
use std::f64::consts::PI;

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use revcraft_cloud_workshare::Role;
use revcraft_engineering::bim::bbs::{
    BbsRow, MandrelSpec, RoundingMode, ShapeCode, ShapeDimsMm, SteelGrade, bar_mass_kg_per_m, build_bbs_row, mandrel_spec,
};
use revcraft_engineering::bim::bem::{
    DEFAULT_CM_PER_M2_MEDIUM, EnvelopeComplianceReport, EnvelopeComponent, EnvelopePreset, ThermalBridge, ThermalZoneInput,
    check_envelope_compliance, time_constant_hours, transmission_h_tr, ventilation_h_ve,
};
use revcraft_engineering::bim::mep_network::pipe_headloss_and_derivative;
use revcraft_engineering::bim::structural_code::{
    AciBeamCheck, BeamDesignInput, ColumnDesignCheck, Ec2BeamCheck, check_beam_aci318, check_beam_ec2, check_tied_column,
};
use serde::{Deserialize, Serialize};

use crate::{StudioState, require_studio_role};

const MAX_PIPE_SEGMENTS: usize = 64;
const MAX_THERMAL_BRIDGES: usize = 128;
const MAX_ID_LEN: usize = 64;

fn check_finite_range(name: &str, v: f64, lo: f64, hi: f64) -> Result<f64, (StatusCode, String)> {
    if !v.is_finite() || v < lo || v > hi {
        return Err((StatusCode::BAD_REQUEST, format!("{name} must be finite and within [{lo}, {hi}]")));
    }
    Ok(v)
}

fn validate_label(name: &str, raw: &str, max_len: usize) -> Result<String, (StatusCode, String)> {
    if raw.len() > max_len {
        return Err((StatusCode::BAD_REQUEST, format!("{name} exceeds maximum length of {max_len} bytes")));
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(|c| c.is_control()) {
        return Err((StatusCode::BAD_REQUEST, format!("{name} must be 1..={max_len} non-control characters")));
    }
    Ok(trimmed.to_string())
}

fn parse_json_body<T: serde::de::DeserializeOwned>(body: &[u8]) -> Result<T, (StatusCode, String)> {
    serde_json::from_slice(body).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid JSON request body: {e}")))
}

async fn run_viewer_blocking<Req, Resp, F>(state: StudioState, headers: HeaderMap, body: axum::body::Bytes, f: F) -> Response
where
    Req: serde::de::DeserializeOwned + Send + 'static,
    Resp: Serialize + Send + 'static,
    F: FnOnce(Req) -> Result<Resp, (StatusCode, String)> + Send + 'static,
{
    if let Err((st, msg)) = require_studio_role(&state, &headers, Role::Viewer) {
        return (st, Json(serde_json::json!({ "error": msg }))).into_response();
    }
    let req: Req = match parse_json_body(&body) {
        Ok(r) => r,
        Err((st, msg)) => return (st, Json(serde_json::json!({ "error": msg }))).into_response(),
    };
    match tokio::task::spawn_blocking(move || f(req)).await {
        Ok(Ok(res)) => (StatusCode::OK, Json(res)).into_response(),
        Ok(Err((st, msg))) => (st, Json(serde_json::json!({ "error": msg }))).into_response(),
        Err(e) => {
            (StatusCode::INTERNAL_SERVER_ERROR, Json(serde_json::json!({ "error": format!("worker panicked: {e}") }))).into_response()
        }
    }
}

// ---------------------------------------------------------------------------
// #109 Standalone RC Beam & Tied Column Structural Code Designer
// ---------------------------------------------------------------------------

fn default_member_id() -> String {
    "M-1".to_string()
}
fn default_design_code() -> String {
    "both".to_string()
}
fn default_b_mm() -> f64 {
    300.0
}
fn default_h_mm() -> f64 {
    500.0
}
fn default_span_mm() -> f64 {
    6000.0
}
fn default_height_mm() -> f64 {
    3600.0
}
fn default_cover_mm() -> f64 {
    35.0
}
fn default_f_ck_mpa() -> f64 {
    30.0
}
fn default_f_yk_mpa() -> f64 {
    500.0
}
fn default_main_bar_dia_mm() -> f64 {
    20.0
}
fn default_main_bar_count() -> u32 {
    4
}
fn default_stirrup_dia_mm() -> f64 {
    10.0
}
fn default_stirrup_legs() -> u32 {
    2
}
fn default_stirrup_spacing_mm() -> f64 {
    150.0
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DesignRcMemberRequest {
    pub member_kind: String,
    #[serde(default = "default_design_code")]
    pub design_code: String,
    #[serde(default = "default_member_id")]
    pub id: String,
    #[serde(default = "default_b_mm")]
    pub b_mm: f64,
    #[serde(default = "default_h_mm")]
    pub h_mm: f64,
    #[serde(default = "default_span_mm")]
    pub span_mm: f64,
    #[serde(default = "default_height_mm")]
    pub height_mm: f64,
    #[serde(default = "default_cover_mm")]
    pub cover_mm: f64,
    #[serde(default = "default_f_ck_mpa")]
    pub f_ck_mpa: f64,
    #[serde(default = "default_f_yk_mpa")]
    pub f_yk_mpa: f64,
    #[serde(default = "default_main_bar_dia_mm")]
    pub main_bar_dia_mm: f64,
    #[serde(default = "default_main_bar_count")]
    pub main_bar_count: u32,
    #[serde(default = "default_stirrup_dia_mm")]
    pub stirrup_dia_mm: f64,
    #[serde(default = "default_stirrup_legs")]
    pub stirrup_legs: u32,
    #[serde(default = "default_stirrup_spacing_mm")]
    pub stirrup_spacing_mm: f64,
    #[serde(default)]
    pub m_ed_knm: Option<f64>,
    #[serde(default)]
    pub v_ed_kn: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct DesignRcMemberResponse {
    pub member_kind: String,
    pub design_code: String,
    pub id: String,
    pub overall_pass: bool,
    pub ec2_beam: Option<Ec2BeamCheck>,
    pub aci_beam: Option<AciBeamCheck>,
    pub column: Option<ColumnDesignCheck>,
}

pub(crate) fn design_studio_rc_member_inner(req: DesignRcMemberRequest) -> Result<DesignRcMemberResponse, (StatusCode, String)> {
    if req.member_kind.len() > 32 {
        return Err((StatusCode::BAD_REQUEST, "member_kind exceeds maximum length of 32 bytes".to_string()));
    }
    let kind_norm = match req.member_kind.trim().to_ascii_lowercase().as_str() {
        "beam" => "beam",
        "column" => "column",
        _ => return Err((StatusCode::BAD_REQUEST, "member_kind must be 'beam' or 'column'".to_string())),
    };
    if req.design_code.len() > 32 {
        return Err((StatusCode::BAD_REQUEST, "design_code exceeds maximum length of 32 bytes".to_string()));
    }
    let code_norm = match req.design_code.trim().to_ascii_lowercase().as_str() {
        "eurocode2" | "ec2" => "eurocode2",
        "aci318" | "aci" | "aci318-19" => "aci318",
        "both" => "both",
        _ => return Err((StatusCode::BAD_REQUEST, "design_code must be 'eurocode2', 'aci318', or 'both'".to_string())),
    };
    let id = validate_label("id", &req.id, MAX_ID_LEN)?;
    let b_mm = check_finite_range("b_mm", req.b_mm, 100.0, 5_000.0)?;
    let h_mm = check_finite_range("h_mm", req.h_mm, 150.0, 5_000.0)?;
    let f_ck_mpa = check_finite_range("f_ck_mpa", req.f_ck_mpa, 12.0, 100.0)?;
    let f_yk_mpa = check_finite_range("f_yk_mpa", req.f_yk_mpa, 250.0, 700.0)?;
    let main_bar_dia_mm = check_finite_range("main_bar_dia_mm", req.main_bar_dia_mm, 6.0, 50.0)?;
    if !(1..=64).contains(&req.main_bar_count) {
        return Err((StatusCode::BAD_REQUEST, "main_bar_count must be within [1, 64]".to_string()));
    }

    if kind_norm == "beam" {
        let span_mm = check_finite_range("span_mm", req.span_mm, 500.0, 40_000.0)?;
        let cover_mm = check_finite_range("cover_mm", req.cover_mm, 15.0, 150.0)?;
        let stirrup_dia_mm = check_finite_range("stirrup_dia_mm", req.stirrup_dia_mm, 6.0, 25.0)?;
        if !(1..=8).contains(&req.stirrup_legs) {
            return Err((StatusCode::BAD_REQUEST, "stirrup_legs must be within [1, 8]".to_string()));
        }
        let stirrup_spacing_mm = check_finite_range("stirrup_spacing_mm", req.stirrup_spacing_mm, 50.0, 600.0)?;
        let eff_depth = h_mm - cover_mm - stirrup_dia_mm - 0.5 * main_bar_dia_mm;
        if eff_depth < 50.0 {
            return Err((
                StatusCode::BAD_REQUEST,
                "effective depth d = h - cover - stirrup_dia - 0.5*main_bar_dia must be >= 50 mm".to_string(),
            ));
        }
        let clear_core_width = b_mm - 2.0 * cover_mm - 2.0 * stirrup_dia_mm;
        if clear_core_width < main_bar_dia_mm.max(25.0) {
            return Err((
                StatusCode::BAD_REQUEST,
                "beam width b_mm is too narrow for cover, stirrup, and main reinforcement bar fit".to_string(),
            ));
        }
        let m_ed_knm = match req.m_ed_knm {
            Some(v) => Some(check_finite_range("m_ed_knm", v, 0.0, 50_000.0)?),
            None => None,
        };
        let v_ed_kn = match req.v_ed_kn {
            Some(v) => Some(check_finite_range("v_ed_kn", v, 0.0, 50_000.0)?),
            None => None,
        };
        let inp = BeamDesignInput {
            id: id.clone(),
            b_mm,
            h_mm,
            span_mm,
            cover_mm,
            f_ck_mpa,
            f_yk_mpa,
            main_bar_dia_mm,
            main_bar_count: req.main_bar_count,
            stirrup_dia_mm,
            stirrup_legs: req.stirrup_legs,
            stirrup_spacing_mm,
            m_ed_knm,
            v_ed_kn,
        };
        let ec2_beam = if code_norm == "eurocode2" || code_norm == "both" { Some(check_beam_ec2(&inp)) } else { None };
        let aci_beam = if code_norm == "aci318" || code_norm == "both" { Some(check_beam_aci318(&inp)) } else { None };
        if let Some(ref c) = ec2_beam
            && !(c.m_rd_knm.is_finite()
                && c.v_rd_c_kn.is_finite()
                && c.v_rd_s_kn.is_finite()
                && c.v_rd_max_kn.is_finite()
                && c.d_mm.is_finite())
        {
            return Err((StatusCode::BAD_REQUEST, "computed Eurocode 2 beam design values are non-finite".to_string()));
        }
        if let Some(ref c) = aci_beam
            && !(c.phi_mn_knm.is_finite() && c.phi_vn_kn.is_finite() && c.d_mm.is_finite())
        {
            return Err((StatusCode::BAD_REQUEST, "computed ACI 318 beam design values are non-finite".to_string()));
        }
        let overall_pass = ec2_beam.as_ref().is_none_or(|c| c.pass) && aci_beam.as_ref().is_none_or(|c| c.pass);
        return Ok(DesignRcMemberResponse {
            member_kind: kind_norm.to_string(),
            design_code: code_norm.to_string(),
            id,
            overall_pass,
            ec2_beam,
            aci_beam,
            column: None,
        });
    }

    if code_norm != "both" {
        return Err((
            StatusCode::BAD_REQUEST,
            "tied column checks evaluate both Eurocode 2 and ACI 318-19; omit design_code or pass 'both'".to_string(),
        ));
    }
    if req.m_ed_knm.is_some() || req.v_ed_kn.is_some() {
        return Err((StatusCode::BAD_REQUEST, "beam load fields (m_ed_knm, v_ed_kn) are not supported for column design".to_string()));
    }
    let height_mm = check_finite_range("height_mm", req.height_mm, 500.0, 30_000.0)?;
    if req.main_bar_count < 4 {
        return Err((StatusCode::BAD_REQUEST, "tied column requires main_bar_count >= 4".to_string()));
    }
    let col = check_tied_column(&id, b_mm, h_mm, height_mm, f_ck_mpa, f_yk_mpa, req.main_bar_count, main_bar_dia_mm);
    if !(col.ec2_n_rd_kn.is_finite() && col.aci_phi_pn_max_kn.is_finite() && col.rho_steel.is_finite() && col.slenderness_kl_r.is_finite())
    {
        return Err((StatusCode::BAD_REQUEST, "computed column design values are non-finite".to_string()));
    }
    let overall_pass = col.pass;
    Ok(DesignRcMemberResponse {
        member_kind: kind_norm.to_string(),
        design_code: "both".to_string(),
        id,
        overall_pass,
        ec2_beam: None,
        aci_beam: None,
        column: Some(col),
    })
}

pub(crate) async fn post_studio_design_rc_member(
    State(state): State<StudioState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    run_viewer_blocking(state, headers, body, design_studio_rc_member_inner).await
}

// ---------------------------------------------------------------------------
// #110 BS 8666:2020 Parametric Rebar Shape & Cut-Length Calculator
// ---------------------------------------------------------------------------

fn default_rebar_member() -> String {
    "Member-1".to_string()
}
fn default_bar_mark() -> String {
    "01".to_string()
}
fn default_steel_grade() -> String {
    "B500B".to_string()
}
fn default_one_u32() -> u32 {
    1
}
fn default_rounding() -> String {
    "ceil25".to_string()
}
fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CalculateRebarShapeRequest {
    #[serde(default = "default_rebar_member")]
    pub member: String,
    #[serde(default = "default_bar_mark")]
    pub bar_mark: String,
    #[serde(default = "default_steel_grade")]
    pub steel_grade: String,
    pub bar_dia_mm: f64,
    #[serde(default = "default_one_u32")]
    pub no_of_members: u32,
    #[serde(default = "default_one_u32")]
    pub no_in_each: u32,
    pub shape_code: String,
    pub a_mm: f64,
    #[serde(default)]
    pub b_mm: Option<f64>,
    #[serde(default)]
    pub c_mm: Option<f64>,
    #[serde(default)]
    pub d_mm: Option<f64>,
    #[serde(default)]
    pub e_mm: Option<f64>,
    #[serde(default)]
    pub r_override_mm: Option<f64>,
    #[serde(default)]
    pub custom_length_mm: Option<f64>,
    #[serde(default)]
    pub seismic_hook_ext_mm: Option<f64>,
    #[serde(default = "default_rounding")]
    pub rounding: String,
    #[serde(default = "default_true")]
    pub strict_bs8666: bool,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct CalculateRebarShapeResponse {
    pub unit_mass_kg_per_m: f64,
    pub mandrel: MandrelSpec,
    pub row: BbsRow,
}

fn check_opt_dim(name: &str, v: Option<f64>) -> Result<Option<f64>, (StatusCode, String)> {
    match v {
        Some(val) => Ok(Some(check_finite_range(name, val, 0.0, 20_000.0)?)),
        None => Ok(None),
    }
}

pub(crate) fn calculate_studio_rebar_shape_inner(
    req: CalculateRebarShapeRequest,
) -> Result<CalculateRebarShapeResponse, (StatusCode, String)> {
    let member = validate_label("member", &req.member, MAX_ID_LEN)?;
    let bar_mark = validate_label("bar_mark", &req.bar_mark, 32)?;
    if req.steel_grade.len() > 16 {
        return Err((StatusCode::BAD_REQUEST, "steel_grade exceeds maximum length of 16 bytes".to_string()));
    }
    let grade = match req.steel_grade.trim().to_ascii_uppercase().as_str() {
        "B500A" => SteelGrade::B500A,
        "B500B" => SteelGrade::B500B,
        "B500C" => SteelGrade::B500C,
        _ => return Err((StatusCode::BAD_REQUEST, "steel_grade must be 'B500A', 'B500B', or 'B500C'".to_string())),
    };
    if req.shape_code.len() > 32 {
        return Err((StatusCode::BAD_REQUEST, "shape_code exceeds maximum length of 32 bytes".to_string()));
    }
    let shape = match req.shape_code.trim().to_ascii_lowercase().as_str() {
        "00" | "code00" => ShapeCode::Code00,
        "11" | "code11" => ShapeCode::Code11,
        "21" | "code21" => ShapeCode::Code21,
        "51" | "code51" => ShapeCode::Code51,
        "63" | "code63" => ShapeCode::Code63,
        "99" | "code99" => ShapeCode::Code99,
        "custom_seismic_135" => ShapeCode::CustomSeismicLink135,
        _ => {
            return Err((
                StatusCode::BAD_REQUEST,
                "shape_code must be one of '00', '11', '21', '51', '63', '99', or 'custom_seismic_135'".to_string(),
            ));
        }
    };
    if req.rounding.len() > 16 {
        return Err((StatusCode::BAD_REQUEST, "rounding exceeds maximum length of 16 bytes".to_string()));
    }
    let rounding = match req.rounding.trim().to_ascii_lowercase().as_str() {
        "ceil25" => RoundingMode::Ceil25,
        "nearest25" => RoundingMode::Nearest25,
        _ => return Err((StatusCode::BAD_REQUEST, "rounding must be 'ceil25' or 'nearest25'".to_string())),
    };
    let bar_dia_mm = check_finite_range("bar_dia_mm", req.bar_dia_mm, 6.0, 50.0)?;
    if !(1..=10_000).contains(&req.no_of_members) {
        return Err((StatusCode::BAD_REQUEST, "no_of_members must be within [1, 10000]".to_string()));
    }
    if !(1..=10_000).contains(&req.no_in_each) {
        return Err((StatusCode::BAD_REQUEST, "no_in_each must be within [1, 10000]".to_string()));
    }
    let dims = ShapeDimsMm {
        a: check_finite_range("a_mm", req.a_mm, 0.0, 20_000.0)?,
        b: check_opt_dim("b_mm", req.b_mm)?,
        c: check_opt_dim("c_mm", req.c_mm)?,
        d: check_opt_dim("d_mm", req.d_mm)?,
        e: check_opt_dim("e_mm", req.e_mm)?,
        r_override: match req.r_override_mm {
            Some(val) => Some(check_finite_range("r_override_mm", val, 1.0, 20_000.0)?),
            None => None,
        },
        custom_length_mm: check_opt_dim("custom_length_mm", req.custom_length_mm)?,
        seismic_hook_ext_mm: check_opt_dim("seismic_hook_ext_mm", req.seismic_hook_ext_mm)?,
    };

    match shape {
        ShapeCode::Code00 => {
            if dims.a <= 0.0 {
                return Err((StatusCode::BAD_REQUEST, "shape_code '00' requires a_mm > 0".to_string()));
            }
        }
        ShapeCode::Code11 => {
            if dims.a <= 0.0 || dims.b.is_none_or(|v| v <= 0.0) {
                return Err((StatusCode::BAD_REQUEST, "shape_code '11' requires positive a_mm and b_mm".to_string()));
            }
        }
        ShapeCode::Code21 => {
            if dims.a <= 0.0 || dims.b.is_none_or(|v| v <= 0.0) || dims.c.is_none_or(|v| v <= 0.0) {
                return Err((StatusCode::BAD_REQUEST, "shape_code '21' requires positive a_mm, b_mm, and c_mm".to_string()));
            }
        }
        ShapeCode::Code51 | ShapeCode::Code63 | ShapeCode::CustomSeismicLink135 => {
            if dims.a <= 0.0 || dims.b.is_none_or(|v| v <= 0.0) {
                return Err((StatusCode::BAD_REQUEST, "closed link shape requires positive a_mm and b_mm".to_string()));
            }
        }
        ShapeCode::Code99 => {
            if dims.custom_length_mm.is_none_or(|v| v <= 0.0) && dims.a <= 0.0 {
                return Err((StatusCode::BAD_REQUEST, "shape_code '99' requires positive custom_length_mm or a_mm".to_string()));
            }
        }
    }

    let mandrel = mandrel_spec(bar_dia_mm);
    let unit_mass_kg_per_m = bar_mass_kg_per_m(bar_dia_mm);
    let row =
        build_bbs_row(&member, &bar_mark, grade, bar_dia_mm, req.no_of_members, req.no_in_each, shape, dims, rounding, req.strict_bs8666)
            .map_err(|e| (StatusCode::BAD_REQUEST, e))?;

    if !(unit_mass_kg_per_m.is_finite()
        && mandrel.min_mandrel_diameter_mm.is_finite()
        && row.raw_length_mm.is_finite()
        && row.cut_length_mm.is_finite()
        && row.total_mass_kg.is_finite())
    {
        return Err((StatusCode::BAD_REQUEST, "computed rebar schedule values are non-finite".to_string()));
    }

    Ok(CalculateRebarShapeResponse { unit_mass_kg_per_m, mandrel, row })
}

pub(crate) async fn post_studio_calculate_rebar_shape(
    State(state): State<StudioState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    run_viewer_blocking(state, headers, body, calculate_studio_rebar_shape_inner).await
}

// ---------------------------------------------------------------------------
// #111 Darcy-Weisbach / Swamee-Jain Hydraulic Pipe Headloss Calculator
// ---------------------------------------------------------------------------

fn default_roughness_mm() -> f64 {
    0.045
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PipeSegmentInput {
    pub id: String,
    pub flow_l_s: f64,
    pub length_m: f64,
    pub diameter_mm: f64,
    #[serde(default = "default_roughness_mm")]
    pub roughness_mm: f64,
    #[serde(default)]
    pub minor_loss_k: f64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PipeHeadlossRequest {
    pub segments: Vec<PipeSegmentInput>,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct PipeSegmentResult {
    pub id: String,
    pub flow_l_s: f64,
    pub velocity_m_s: f64,
    pub reynolds_number: f64,
    pub flow_regime: String,
    pub darcy_friction_factor: f64,
    pub headloss_m: f64,
    pub hydraulic_gradient_m_per_m: f64,
    pub dh_dq_s_per_m2: f64,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct PipeHeadlossResponse {
    pub segment_count: usize,
    pub total_length_m: f64,
    pub total_headloss_m: f64,
    pub net_signed_headloss_m: f64,
    pub segments: Vec<PipeSegmentResult>,
}

pub(crate) fn calculate_studio_pipe_headloss_inner(req: PipeHeadlossRequest) -> Result<PipeHeadlossResponse, (StatusCode, String)> {
    if req.segments.is_empty() {
        return Err((StatusCode::BAD_REQUEST, "segments must contain at least 1 pipe segment".to_string()));
    }
    if req.segments.len() > MAX_PIPE_SEGMENTS {
        return Err((StatusCode::BAD_REQUEST, format!("segments exceeds maximum of {MAX_PIPE_SEGMENTS}")));
    }

    let mut out = Vec::with_capacity(req.segments.len());
    let mut seen_ids = HashSet::with_capacity(req.segments.len());
    let mut total_length_m = 0.0;
    let mut total_headloss_m = 0.0;
    let mut net_signed_headloss_m = 0.0;

    for (idx, seg) in req.segments.iter().enumerate() {
        let id = validate_label(&format!("segments[{idx}].id"), &seg.id, MAX_ID_LEN)?;
        if !seen_ids.insert(id.clone()) {
            return Err((StatusCode::BAD_REQUEST, format!("duplicate pipe segment id '{id}'")));
        }
        let flow_l_s = check_finite_range(&format!("segments[{idx}].flow_l_s"), seg.flow_l_s, -10_000.0, 10_000.0)?;
        let length_m = check_finite_range(&format!("segments[{idx}].length_m"), seg.length_m, 0.01, 50_000.0)?;
        let diameter_mm = check_finite_range(&format!("segments[{idx}].diameter_mm"), seg.diameter_mm, 5.0, 5_000.0)?;
        let roughness_mm = check_finite_range(&format!("segments[{idx}].roughness_mm"), seg.roughness_mm, 0.0, 50.0)?;
        if roughness_mm / diameter_mm > 0.05 {
            return Err((
                StatusCode::BAD_REQUEST,
                format!("segments[{idx}] relative roughness (roughness_mm / diameter_mm) must be <= 0.05 for Swamee-Jain validity"),
            ));
        }
        let minor_loss_k = check_finite_range(&format!("segments[{idx}].minor_loss_k"), seg.minor_loss_k, 0.0, 1_000.0)?;

        let q_m3_s = flow_l_s * 1e-3;
        let d_m = diameter_mm * 1e-3;
        let eps_m = roughness_mm * 1e-3;
        let (headloss_m, dh_dq, re, f) = pipe_headloss_and_derivative(q_m3_s, length_m, d_m, eps_m, minor_loss_k);
        let area_m2 = PI * (d_m * 0.5).powi(2);
        let velocity_m_s = q_m3_s.abs() / area_m2;
        let hydraulic_gradient_m_per_m = headloss_m.abs() / length_m;
        if !(headloss_m.is_finite()
            && dh_dq.is_finite()
            && re.is_finite()
            && f.is_finite()
            && velocity_m_s.is_finite()
            && hydraulic_gradient_m_per_m.is_finite())
        {
            return Err((StatusCode::BAD_REQUEST, format!("non-finite hydraulic result for segment '{id}'")));
        }
        let flow_regime = if re < 2300.0 {
            "laminar"
        } else if re < 4000.0 {
            "transitional"
        } else {
            "turbulent"
        };

        total_length_m += length_m;
        total_headloss_m += headloss_m.abs();
        net_signed_headloss_m += headloss_m;
        out.push(PipeSegmentResult {
            id,
            flow_l_s,
            velocity_m_s,
            reynolds_number: re,
            flow_regime: flow_regime.to_string(),
            darcy_friction_factor: f,
            headloss_m,
            hydraulic_gradient_m_per_m,
            dh_dq_s_per_m2: dh_dq,
        });
    }

    if !(total_length_m.is_finite() && total_headloss_m.is_finite() && net_signed_headloss_m.is_finite()) {
        return Err((StatusCode::BAD_REQUEST, "computed aggregate pipe headloss values are non-finite".to_string()));
    }

    Ok(PipeHeadlossResponse { segment_count: out.len(), total_length_m, total_headloss_m, net_signed_headloss_m, segments: out })
}

pub(crate) async fn post_studio_pipe_headloss(State(state): State<StudioState>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    run_viewer_blocking(state, headers, body, calculate_studio_pipe_headloss_inner).await
}

// ---------------------------------------------------------------------------
// #112 EN ISO 52016 Building Envelope Heat Transfer & Compliance Analyzer
// ---------------------------------------------------------------------------

fn default_envelope_preset() -> String {
    "nycecc2020_zone4a".to_string()
}
fn default_ach_mech() -> f64 {
    0.5
}
fn default_eta_hr() -> f64 {
    0.70
}
fn default_ach_inf() -> f64 {
    0.15
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct EnvelopeComponentInput {
    pub area_m2: f64,
    pub u_w_m2k: f64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ThermalBridgeInput {
    pub length_m: f64,
    pub psi_w_mk: f64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct EnvelopeTransferRequest {
    #[serde(default = "default_envelope_preset")]
    pub preset: String,
    pub floor_area_m2: f64,
    pub volume_m3: f64,
    pub roof: EnvelopeComponentInput,
    pub ground_floor: EnvelopeComponentInput,
    pub net_walls: EnvelopeComponentInput,
    pub glazing: EnvelopeComponentInput,
    #[serde(default)]
    pub bridges: Vec<ThermalBridgeInput>,
    #[serde(default = "default_ach_mech")]
    pub ach_mech: f64,
    #[serde(default = "default_eta_hr")]
    pub eta_hr: f64,
    #[serde(default = "default_ach_inf")]
    pub ach_inf: f64,
    #[serde(default)]
    pub c_m_j_k: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct EnvelopeTransferResponse {
    pub preset: String,
    pub h_tr_w_k: f64,
    pub h_ve_w_k: f64,
    pub h_tot_w_k: f64,
    pub specific_heat_loss_w_m2k: f64,
    pub time_constant_h: f64,
    pub wwr_pct: f64,
    pub compliance: EnvelopeComplianceReport,
}

fn validate_component(name: &str, c: &EnvelopeComponentInput) -> Result<EnvelopeComponent, (StatusCode, String)> {
    Ok(EnvelopeComponent {
        area_m2: check_finite_range(&format!("{name}.area_m2"), c.area_m2, 0.0, 1_000_000.0)?,
        u_w_m2k: check_finite_range(&format!("{name}.u_w_m2k"), c.u_w_m2k, 0.01, 15.0)?,
    })
}

pub(crate) fn analyze_studio_envelope_transfer_inner(
    req: EnvelopeTransferRequest,
) -> Result<EnvelopeTransferResponse, (StatusCode, String)> {
    if req.preset.len() > 32 {
        return Err((StatusCode::BAD_REQUEST, "preset exceeds maximum length of 32 bytes".to_string()));
    }
    let (preset_norm, preset) = match req.preset.trim().to_ascii_lowercase().as_str() {
        "nycecc2020_zone4a" | "nycecc" => ("nycecc2020_zone4a", EnvelopePreset::Nycecc2020Zone4A),
        "ashrae901_zone4a" | "ashrae901" => ("ashrae901_zone4a", EnvelopePreset::Ashrae901Zone4A),
        _ => return Err((StatusCode::BAD_REQUEST, "preset must be 'nycecc2020_zone4a' or 'ashrae901_zone4a'".to_string())),
    };
    let floor_area_m2 = check_finite_range("floor_area_m2", req.floor_area_m2, 1.0, 1_000_000.0)?;
    let volume_m3 = check_finite_range("volume_m3", req.volume_m3, 1.0, 10_000_000.0)?;
    let roof = validate_component("roof", &req.roof)?;
    let ground_floor = validate_component("ground_floor", &req.ground_floor)?;
    let net_walls = validate_component("net_walls", &req.net_walls)?;
    let glazing = validate_component("glazing", &req.glazing)?;
    let total_env_area = roof.area_m2 + ground_floor.area_m2 + net_walls.area_m2 + glazing.area_m2;
    if total_env_area <= 0.0 {
        return Err((
            StatusCode::BAD_REQUEST,
            "total envelope surface area (roof + ground_floor + net_walls + glazing) must be > 0".to_string(),
        ));
    }
    if req.bridges.len() > MAX_THERMAL_BRIDGES {
        return Err((StatusCode::BAD_REQUEST, format!("bridges exceeds maximum of {MAX_THERMAL_BRIDGES}")));
    }
    let mut bridges = Vec::with_capacity(req.bridges.len());
    for (idx, b) in req.bridges.iter().enumerate() {
        bridges.push(ThermalBridge {
            length_m: check_finite_range(&format!("bridges[{idx}].length_m"), b.length_m, 0.0, 100_000.0)?,
            psi_w_mk: check_finite_range(&format!("bridges[{idx}].psi_w_mk"), b.psi_w_mk, 0.0, 10.0)?,
        });
    }
    let ach_mech = check_finite_range("ach_mech", req.ach_mech, 0.0, 50.0)?;
    let eta_hr = check_finite_range("eta_hr", req.eta_hr, 0.0, 1.0)?;
    let ach_inf = check_finite_range("ach_inf", req.ach_inf, 0.0, 20.0)?;
    let c_m_j_k = match req.c_m_j_k {
        Some(v) => check_finite_range("c_m_j_k", v, 1_000.0, 1e13)?,
        None => floor_area_m2 * DEFAULT_CM_PER_M2_MEDIUM,
    };

    let zone = ThermalZoneInput {
        floor_area_m2,
        volume_m3,
        roof,
        ground_floor,
        net_walls,
        glazing,
        bridges,
        ach_mech,
        eta_hr,
        ach_inf,
        c_m_j_k,
        phi_int_w_m2: 5.0,
        t_set_heat_c: 20.0,
        t_set_cool_c: 26.0,
        cop_heat: 3.0,
        cop_cool: 3.5,
    };

    let h_tr_w_k = transmission_h_tr(&zone);
    let h_ve_w_k = ventilation_h_ve(volume_m3, ach_mech, eta_hr, ach_inf);
    let h_tot_w_k = h_tr_w_k + h_ve_w_k;
    if !h_tot_w_k.is_finite() || h_tot_w_k <= 0.0 {
        return Err((StatusCode::BAD_REQUEST, "total heat-transfer coefficient h_tot_w_k must be finite and > 0".to_string()));
    }
    let specific_heat_loss_w_m2k = h_tot_w_k / floor_area_m2;
    let time_constant_h = time_constant_hours(c_m_j_k, h_tot_w_k);
    let gross_wall_m2 = net_walls.area_m2 + glazing.area_m2;
    let wwr_pct = if gross_wall_m2 > 0.0 { 100.0 * glazing.area_m2 / gross_wall_m2 } else { 0.0 };
    if !(h_tr_w_k.is_finite()
        && h_ve_w_k.is_finite()
        && h_tot_w_k.is_finite()
        && specific_heat_loss_w_m2k.is_finite()
        && time_constant_h.is_finite()
        && wwr_pct.is_finite())
    {
        return Err((StatusCode::BAD_REQUEST, "computed envelope heat-transfer values are non-finite".to_string()));
    }
    let compliance = check_envelope_compliance(preset, net_walls.u_w_m2k, roof.u_w_m2k, ground_floor.u_w_m2k, glazing.u_w_m2k, wwr_pct);

    Ok(EnvelopeTransferResponse {
        preset: preset_norm.to_string(),
        h_tr_w_k,
        h_ve_w_k,
        h_tot_w_k,
        specific_heat_loss_w_m2k,
        time_constant_h,
        wwr_pct,
        compliance,
    })
}

pub(crate) async fn post_studio_envelope_transfer(
    State(state): State<StudioState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    run_viewer_blocking(state, headers, body, analyze_studio_envelope_transfer_inner).await
}
