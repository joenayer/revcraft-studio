//! Phase 49 (#153–#156): Curated BIM/IFC Skills Suite — Wave 2
//! - #153 `POST /api/studio/structural/code-design-saf-audit` (`structural-fea-code-design`)
//! - #154 `POST /api/studio/structural/fea-solver-audit` (`fea-structural-solver`)
//! - #155 `POST /api/studio/scan/pointcloud-bim-audit` (`pointcloud-scan-to-bim`)
//! - #156 `POST /api/studio/bim/4d5d-cost-schedule-audit` (`bim-4d5d-cost-schedule`)

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use axum::{
    Json,
    extract::State,
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use revcraft_cloud_workshare::Role;
use serde::{Deserialize, Serialize};

use crate::{StudioState, require_studio_role};

fn json_no_store<T: Serialize>(status: StatusCode, body: T) -> Response {
    let mut resp = (status, Json(body)).into_response();
    resp.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

const MAX_NAME_CHARS: usize = 128;
const MAX_ID_CHARS: usize = 64;
const MAX_SAF_SHEETS: usize = 64;
const MAX_SAF_CELLS: usize = 256;
const MAX_FEA_NODES: usize = 512;
const MAX_FEA_EDGES: usize = 2_048;
const MAX_FEA_BENCHMARKS: usize = 32;
const MAX_CURVE_MEMBERS: usize = 128;
const MAX_SCAN_POINTS: usize = 5_000;
const MAX_SCAN_PLANES: usize = 16;
const MAX_LAS_BYTES: u64 = 256 * 1024 * 1024;
const MAX_CLOUD_POINTS: u64 = 2_000_000;
const MAX_4D_TASKS: usize = 256;
const MAX_4D_DEPS: usize = 1_024;
const MAX_5D_QTO_ITEMS: usize = 512;

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

fn round4(v: f64) -> f64 {
    (v * 10_000.0).round() / 10_000.0
}

fn check_non_empty_str(field: &str, raw: &str, max_chars: usize) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(format!("{field} must not be empty"));
    }
    if trimmed.chars().count() > max_chars {
        return Err(format!("{field} exceeds maximum length of {max_chars} characters"));
    }
    Ok(trimmed.to_string())
}

fn check_finite_range(field: &str, v: f64, min: f64, max: f64) -> Result<f64, String> {
    if !v.is_finite() || v < min || v > max {
        return Err(format!("{field} must be finite and within [{min}, {max}]"));
    }
    Ok(v)
}

fn check_finite_gt(field: &str, v: f64, min_exclusive: f64, max: f64) -> Result<f64, String> {
    if !v.is_finite() || v <= min_exclusive || v > max {
        return Err(format!("{field} must be finite and within ({min_exclusive}, {max}]"));
    }
    Ok(v)
}

// ============================================================================
// #153: Structural Code Design (Eurocode 2 / ACI 318-19) & SAF v2.1.0 Audit
// ============================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StructuralCodeDesignSafRequest {
    pub project_name: String,
    pub design_code: String,
    #[serde(default)]
    pub beam: Option<RcBeamCheckInput>,
    #[serde(default)]
    pub column: Option<RcColumnCheckInput>,
    #[serde(default)]
    pub saf_workbook: Option<SafWorkbookAuditInput>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RcBeamCheckInput {
    pub width_mm: f64,
    pub depth_mm: f64,
    pub effective_depth_mm: f64,
    pub span_m: f64,
    pub fck_or_fc_mpa: f64,
    pub fyk_or_fy_mpa: f64,
    pub as_tension_mm2: f64,
    #[serde(default)]
    pub asw_over_s_mm2_per_mm: f64,
    #[serde(default = "default_cot_theta")]
    pub cot_theta: f64,
    pub m_ed_knm: f64,
    pub v_ed_kn: f64,
    #[serde(default = "default_support_condition")]
    pub support_condition: String,
}

fn default_cot_theta() -> f64 {
    2.0
}

fn default_support_condition() -> String {
    "simply_supported".to_string()
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RcColumnCheckInput {
    pub width_mm: f64,
    pub depth_mm: f64,
    pub fck_or_fc_mpa: f64,
    pub fyk_or_fy_mpa: f64,
    pub as_total_mm2: f64,
    pub n_ed_kn: f64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SafWorkbookAuditInput {
    pub saf_version: String,
    pub global_coord_system: String,
    pub lcs_cross_section: String,
    pub unit_system: String,
    pub worksheets: Vec<String>,
    #[serde(default)]
    pub sample_cell_values: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RcBeamCheckOutput {
    pub moment_capacity_knm: f64,
    pub moment_utilization: f64,
    pub flexure_ok: bool,
    pub ductility_ratio: f64,
    pub ductility_ok: bool,
    pub phi_or_gamma_s: f64,
    pub as_min_mm2: f64,
    pub as_max_mm2: f64,
    pub rebar_limits_ok: bool,
    pub shear_concrete_kn: f64,
    pub shear_steel_kn: f64,
    pub shear_max_strut_kn: f64,
    pub shear_capacity_kn: f64,
    pub shear_utilization: f64,
    pub shear_ok: bool,
    pub sls_span_depth_actual: f64,
    pub sls_span_depth_limit: f64,
    pub sls_deflection_ok: bool,
    pub violations: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RcColumnCheckOutput {
    pub axial_capacity_kn: f64,
    pub axial_utilization: f64,
    pub axial_ok: bool,
    pub as_min_mm2: f64,
    pub as_max_mm2: f64,
    pub rebar_limits_ok: bool,
    pub violations: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SafWorkbookAuditOutput {
    pub valid: bool,
    pub missing_worksheets: Vec<String>,
    pub oversized_worksheet_names: Vec<String>,
    pub metadata_issues: Vec<String>,
    pub formula_injection_flags: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct StructuralCodeDesignSafResponse {
    pub project_name: String,
    pub design_code: String,
    pub overall_compliant: bool,
    pub beam_result: Option<RcBeamCheckOutput>,
    pub column_result: Option<RcColumnCheckOutput>,
    pub saf_audit: Option<SafWorkbookAuditOutput>,
    pub markdown_summary: String,
}

const REQUIRED_SAF_WORKSHEETS: [&str; 8] = [
    "Model",
    "StructuralMaterial",
    "StructuralCrossSection",
    "StructuralPointConnection",
    "StructuralCurveMember",
    "StructuralSurfaceMember",
    "StructuralPointSupport",
    "StructuralLoadCase",
];

pub fn compute_structural_code_design_saf(req: &StructuralCodeDesignSafRequest) -> Result<StructuralCodeDesignSafResponse, String> {
    let project_name = check_non_empty_str("project_name", &req.project_name, MAX_NAME_CHARS)?;
    let code_norm = req.design_code.trim().to_lowercase();
    let is_ec2 = match code_norm.as_str() {
        "ec2" | "en1992" => true,
        "aci318_19" | "aci318-19" => false,
        _ => return Err("design_code must be one of: 'ec2', 'en1992', 'aci318_19', 'aci318-19'".to_string()),
    };
    if req.beam.is_none() && req.column.is_none() && req.saf_workbook.is_none() {
        return Err("at least one of beam, column, or saf_workbook must be provided".to_string());
    }

    let mut overall_compliant = true;

    let beam_result = if let Some(b) = &req.beam {
        let bw = check_finite_gt("beam.width_mm", b.width_mm, 50.0, 10_000.0)?;
        let h = check_finite_gt("beam.depth_mm", b.depth_mm, 50.0, 10_000.0)?;
        let d = check_finite_gt("beam.effective_depth_mm", b.effective_depth_mm, 30.0, 10_000.0)?;
        if d >= h {
            return Err("beam.effective_depth_mm must be strictly less than beam.depth_mm".to_string());
        }
        let span_m = check_finite_gt("beam.span_m", b.span_m, 0.2, 100.0)?;
        let fc = check_finite_range("beam.fck_or_fc_mpa", b.fck_or_fc_mpa, 12.0, 90.0)?;
        let fy = check_finite_range("beam.fyk_or_fy_mpa", b.fyk_or_fy_mpa, 200.0, 700.0)?;
        let a_s = check_finite_gt("beam.as_tension_mm2", b.as_tension_mm2, 0.0, 500_000.0)?;
        let asw_s = check_finite_range("beam.asw_over_s_mm2_per_mm", b.asw_over_s_mm2_per_mm, 0.0, 50.0)?;
        let cot_theta = check_finite_range("beam.cot_theta", b.cot_theta, 1.0, 2.5)?;
        let m_ed = check_finite_range("beam.m_ed_knm", b.m_ed_knm, 0.0, 1_000_000.0)?;
        let v_ed = check_finite_range("beam.v_ed_kn", b.v_ed_kn, 0.0, 1_000_000.0)?;
        let sup = b.support_condition.trim().to_lowercase();
        let (ec2_k, aci_ld) = match sup.as_str() {
            "simply_supported" => (1.0, 16.0),
            "one_end_continuous" => (1.3, 18.5),
            "both_ends_continuous" => (1.5, 21.0),
            "cantilever" => (0.4, 8.0),
            _ => {
                return Err(
                    "beam.support_condition must be one of: simply_supported, one_end_continuous, both_ends_continuous, cantilever"
                        .to_string(),
                );
            }
        };

        let mut violations = Vec::new();
        let (
            moment_capacity_knm,
            ductility_ratio,
            ductility_ok,
            phi_or_gamma_s,
            as_min_mm2,
            as_max_mm2,
            shear_concrete_kn,
            shear_steel_kn,
            shear_max_strut_kn,
            shear_capacity_kn,
            sls_actual,
            sls_limit,
        ) = if is_ec2 {
            let fcd = 0.85 * fc / 1.50;
            let fyd = fy / 1.15;
            let fctm = if fc <= 50.0 { 0.30 * fc.powf(2.0 / 3.0) } else { 2.12 * (1.0 + (fc + 8.0) / 10.0).ln() };
            // EN 1992-1-1 §3.1.7(3) Eqs. (3.19)–(3.20) high-strength concrete stress-block reductions
            let (lambda, eta, max_xd) =
                if fc <= 50.0 { (0.80, 1.00, 0.45) } else { (0.80 - (fc - 50.0) / 400.0, 1.00 - (fc - 50.0) / 200.0, 0.35) };
            let x = (a_s * fyd) / (eta * fcd * bw * lambda);
            let z = (d - 0.5 * lambda * x).max(0.0);
            let m_rd = (a_s * fyd * z) * 1e-6;
            let x_over_d = x / d;
            let duct_ok = x_over_d <= max_xd && z > 0.0;
            if !duct_ok {
                violations.push(format!("EC2 ductility violation: x/d = {x_over_d:.3} > {max_xd:.2}"));
            }
            let as_min = (0.26 * (fctm / fy) * bw * d).max(0.0013 * bw * d);
            let as_max = 0.04 * bw * h;

            let k_size = (1.0 + (200.0 / d).sqrt()).min(2.0);
            let rho_l = (a_s / (bw * d)).min(0.02);
            let v_min = 0.035 * k_size.powf(1.5) * fc.sqrt();
            let v_rdc = (0.12 * k_size * (100.0 * rho_l * fc).cbrt()).max(v_min) * bw * d * 1e-3;
            let z_s = 0.9 * d;
            let nu1 = 0.6 * (1.0 - fc / 250.0);
            let v_rds = asw_s * z_s * fyd * cot_theta * 1e-3;
            let v_rdmax = (bw * z_s * nu1 * fcd / (cot_theta + 1.0 / cot_theta)) * 1e-3;
            let v_cap = if asw_s > 0.0 { v_rds.min(v_rdmax) } else { v_rdc };

            let rho = a_s / (bw * d);
            let rho0 = fc.sqrt() / 1000.0;
            let basic_ld = if rho <= rho0 {
                ec2_k * (11.0 + 1.5 * fc.sqrt() * (rho0 / rho) + 3.2 * fc.sqrt() * ((rho0 / rho) - 1.0).max(0.0).powf(1.5))
            } else {
                ec2_k * (11.0 + 1.5 * fc.sqrt() * (rho0 / rho))
            };
            let sls_act = (span_m * 1000.0) / d;
            (m_rd, x_over_d, duct_ok, 1.15, as_min, as_max, v_rdc, v_rds, v_rdmax, v_cap, sls_act, basic_ld)
        } else {
            // ACI 318-19 (SI MPa/mm formulation directly matching psi/in factors)
            let fc_psi = fc * 145.0377377;
            let beta1 = (0.85 - 0.05 * ((fc_psi - 4000.0).max(0.0) / 1000.0)).clamp(0.65, 0.85);
            let a = (a_s * fy) / (0.85 * fc * bw);
            let c = a / beta1;
            let eps_ty = fy / 200_000.0;
            let eps_t = if c > 0.0 { 0.003 * (d - c) / c } else { 0.0 };
            let phi = if eps_t >= eps_ty + 0.003 {
                0.90
            } else if eps_t <= eps_ty {
                0.65
            } else {
                0.65 + 0.25 * (eps_t - eps_ty) / 0.003
            };
            let lever = (d - 0.5 * a).max(0.0);
            let phi_mn = phi * a_s * fy * lever * 1e-6;
            let duct_ok = eps_t >= eps_ty + 0.003 && lever > 0.0;
            if !duct_ok {
                violations.push(format!(
                    "ACI 318-19 Table 21.2.2 non-tension-controlled section: eps_t = {:.5} < {:.5}",
                    eps_t,
                    eps_ty + 0.003
                ));
            }
            let as_min = (0.25 * fc.sqrt() / fy).max(1.4 / fy) * bw * d;
            let as_max = 0.04 * bw * h;

            let d_in = d / 25.4;
            let lambda_s = (2.0 / (1.0 + d_in / 10.0)).sqrt().min(1.0);
            let av_min_over_s = (0.062 * fc.sqrt() * bw / fy).max(0.35 * bw / fy);
            let rho_w = a_s / (bw * d);
            let vc = if asw_s >= av_min_over_s {
                0.17 * fc.sqrt() * bw * d * 1e-3
            } else {
                0.66 * lambda_s * rho_w.cbrt() * fc.sqrt() * bw * d * 1e-3
            };
            let vs_raw = asw_s * fy * d * 1e-3;
            let vs_max = 0.66 * fc.sqrt() * bw * d * 1e-3;
            let vs_eff = vs_raw.min(vs_max);
            let phi_vn = 0.75 * (vc + vs_eff);
            let sls_act = (span_m * 1000.0) / h;
            (phi_mn, eps_t, duct_ok, phi, as_min, as_max, vc, vs_raw, vs_max, phi_vn, sls_act, aci_ld)
        };

        let moment_util = if moment_capacity_knm > 0.0 { m_ed / moment_capacity_knm } else { f64::INFINITY };
        let flexure_ok = moment_capacity_knm >= m_ed && ductility_ok;
        if moment_capacity_knm < m_ed {
            violations.push(format!("Flexural demand {m_ed:.2} kNm exceeds capacity {moment_capacity_knm:.2} kNm"));
        }
        let rebar_limits_ok = a_s >= as_min_mm2 && a_s <= as_max_mm2;
        if !rebar_limits_ok {
            violations.push(format!("Tension steel {a_s:.1} mm² outside [{as_min_mm2:.1}, {as_max_mm2:.1}] mm²"));
        }
        let shear_util = if shear_capacity_kn > 0.0 { v_ed / shear_capacity_kn } else { f64::INFINITY };
        let shear_ok = shear_capacity_kn >= v_ed;
        if !shear_ok {
            violations.push(format!("Shear demand {v_ed:.2} kN exceeds capacity {shear_capacity_kn:.2} kN"));
        }
        let sls_ok = sls_actual <= sls_limit;
        if !sls_ok {
            violations.push(format!("SLS span/depth {sls_actual:.2} exceeds limit {sls_limit:.2}"));
        }
        if !flexure_ok || !rebar_limits_ok || !shear_ok || !sls_ok {
            overall_compliant = false;
        }

        Some(RcBeamCheckOutput {
            moment_capacity_knm: round3(moment_capacity_knm),
            moment_utilization: round4(moment_util.min(999.0)),
            flexure_ok,
            ductility_ratio: round4(ductility_ratio),
            ductility_ok,
            phi_or_gamma_s: round3(phi_or_gamma_s),
            as_min_mm2: round3(as_min_mm2),
            as_max_mm2: round3(as_max_mm2),
            rebar_limits_ok,
            shear_concrete_kn: round3(shear_concrete_kn),
            shear_steel_kn: round3(shear_steel_kn),
            shear_max_strut_kn: round3(shear_max_strut_kn),
            shear_capacity_kn: round3(shear_capacity_kn),
            shear_utilization: round4(shear_util.min(999.0)),
            shear_ok,
            sls_span_depth_actual: round3(sls_actual),
            sls_span_depth_limit: round3(sls_limit),
            sls_deflection_ok: sls_ok,
            violations,
        })
    } else {
        None
    };

    let column_result = if let Some(c) = &req.column {
        let bw = check_finite_gt("column.width_mm", c.width_mm, 100.0, 10_000.0)?;
        let h = check_finite_gt("column.depth_mm", c.depth_mm, 100.0, 10_000.0)?;
        let fc = check_finite_range("column.fck_or_fc_mpa", c.fck_or_fc_mpa, 12.0, 90.0)?;
        let fy = check_finite_range("column.fyk_or_fy_mpa", c.fyk_or_fy_mpa, 200.0, 700.0)?;
        let a_st = check_finite_gt("column.as_total_mm2", c.as_total_mm2, 0.0, 1_000_000.0)?;
        let n_ed = check_finite_range("column.n_ed_kn", c.n_ed_kn, 0.0, 10_000_000.0)?;
        let ag = bw * h;
        if a_st >= ag {
            return Err("column.as_total_mm2 must be less than gross concrete area".to_string());
        }
        let mut violations = Vec::new();
        let (cap_kn, as_min, as_max) = if is_ec2 {
            let fcd = 0.85 * fc / 1.50;
            let fyd = fy / 1.15;
            let n_rd = (fcd * (ag - a_st) + fyd * a_st) * 1e-3;
            let as_min = (0.10 * (n_ed * 1000.0) / fyd).max(0.002 * ag);
            let as_max = 0.04 * ag;
            (n_rd, as_min, as_max)
        } else {
            let phi_pn_max = 0.80 * 0.65 * (0.85 * fc * (ag - a_st) + fy * a_st) * 1e-3;
            let as_min = 0.01 * ag;
            let as_max = 0.08 * ag;
            (phi_pn_max, as_min, as_max)
        };
        let axial_util = if cap_kn > 0.0 { n_ed / cap_kn } else { f64::INFINITY };
        let axial_ok = cap_kn >= n_ed;
        if !axial_ok {
            violations.push(format!("Axial demand {n_ed:.2} kN exceeds capacity {cap_kn:.2} kN"));
        }
        let rebar_limits_ok = a_st >= as_min && a_st <= as_max;
        if !rebar_limits_ok {
            violations.push(format!("Column steel {a_st:.1} mm² outside [{as_min:.1}, {as_max:.1}] mm²"));
        }
        if !axial_ok || !rebar_limits_ok {
            overall_compliant = false;
        }
        Some(RcColumnCheckOutput {
            axial_capacity_kn: round3(cap_kn),
            axial_utilization: round4(axial_util.min(999.0)),
            axial_ok,
            as_min_mm2: round3(as_min),
            as_max_mm2: round3(as_max),
            rebar_limits_ok,
            violations,
        })
    } else {
        None
    };

    let saf_audit = if let Some(s) = &req.saf_workbook {
        if s.worksheets.len() > MAX_SAF_SHEETS {
            return Err(format!("saf_workbook.worksheets exceeds maximum of {MAX_SAF_SHEETS}"));
        }
        if s.sample_cell_values.len() > MAX_SAF_CELLS {
            return Err(format!("saf_workbook.sample_cell_values exceeds maximum of {MAX_SAF_CELLS}"));
        }
        let mut sheet_set = BTreeSet::new();
        let mut oversized = Vec::new();
        for (idx, w) in s.worksheets.iter().enumerate() {
            let clean = check_non_empty_str(&format!("saf_workbook.worksheets[{idx}]"), w, MAX_NAME_CHARS)?;
            if clean.chars().count() > 31 {
                oversized.push(clean.clone());
            }
            sheet_set.insert(clean);
        }
        let missing: Vec<String> =
            REQUIRED_SAF_WORKSHEETS.iter().filter(|req_s| !sheet_set.contains(**req_s)).map(|x| (*x).to_string()).collect();
        let mut meta_issues = Vec::new();
        if s.saf_version.trim() != "2.1.0" {
            meta_issues.push(format!("Expected SAF Version '2.1.0', got '{}'", s.saf_version.trim()));
        }
        if s.global_coord_system.trim() != "Z vertical" {
            meta_issues.push(format!("Expected Global coordinate system 'Z vertical', got '{}'", s.global_coord_system.trim()));
        }
        if s.lcs_cross_section.trim() != "ZYX" {
            meta_issues.push(format!("Expected LCS of cross-section 'ZYX', got '{}'", s.lcs_cross_section.trim()));
        }
        if s.unit_system.trim() != "Metric" {
            meta_issues.push(format!("Expected System of units 'Metric', got '{}'", s.unit_system.trim()));
        }
        let mut formula_flags = 0usize;
        for (idx, cell) in s.sample_cell_values.iter().enumerate() {
            if cell.chars().count() > 512 {
                return Err(format!("saf_workbook.sample_cell_values[{idx}] exceeds 512 chars"));
            }
            let trimmed = cell.trim_start();
            let is_numeric_literal = !trimmed.is_empty() && trimmed.parse::<f64>().is_ok();
            if cell.starts_with(['\t', '\r']) || (!is_numeric_literal && trimmed.starts_with(['=', '+', '-', '@'])) {
                formula_flags += 1;
            }
        }
        let valid = missing.is_empty() && oversized.is_empty() && meta_issues.is_empty() && formula_flags == 0;
        if !valid {
            overall_compliant = false;
        }
        Some(SafWorkbookAuditOutput {
            valid,
            missing_worksheets: missing,
            oversized_worksheet_names: oversized,
            metadata_issues: meta_issues,
            formula_injection_flags: formula_flags,
        })
    } else {
        None
    };

    let md = format!(
        "### Structural Code Design & SAF v2.1.0 Audit — {project_name}\n- Design code: `{code_norm}` | Overall compliant: `{overall_compliant}`"
    );

    Ok(StructuralCodeDesignSafResponse {
        project_name,
        design_code: code_norm,
        overall_compliant,
        beam_result,
        column_result,
        saf_audit,
        markdown_summary: md,
    })
}

pub async fn api_structural_code_design_saf_audit(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(raw): Json<serde_json::Value>,
) -> Response {
    if let Err(resp) = require_studio_role(&state, &headers, Role::Viewer) {
        return resp.into_response();
    }
    let req: StructuralCodeDesignSafRequest = match serde_json::from_value(raw) {
        Ok(r) => r,
        Err(e) => return json_no_store(StatusCode::BAD_REQUEST, serde_json::json!({ "error": format!("invalid request payload: {e}") })),
    };
    match tokio::task::spawn_blocking(move || compute_structural_code_design_saf(&req)).await {
        Ok(Ok(out)) => json_no_store(StatusCode::OK, out),
        Ok(Err(msg)) => json_no_store(StatusCode::BAD_REQUEST, serde_json::json!({ "error": msg })),
        Err(_) => json_no_store(StatusCode::INTERNAL_SERVER_ERROR, serde_json::json!({ "error": "structural audit task failed" })),
    }
}

// ============================================================================
// #154: FEA Structural Solver Benchmark, RCM Skyline & SAF Node-Split Auditor
// ============================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FeaSolverAuditRequest {
    pub model_name: String,
    #[serde(default = "default_target_arch")]
    pub target_arch: String,
    #[serde(default = "default_dofs_per_node")]
    pub dofs_per_node: usize,
    #[serde(default = "default_max_diag")]
    pub max_diag_stiffness: f64,
    pub node_count: usize,
    #[serde(default)]
    pub edges: Vec<[usize; 2]>,
    #[serde(default)]
    pub benchmarks: Vec<FeaBenchmarkInput>,
    #[serde(default)]
    pub curve_members: Vec<SafCurveMemberInput>,
    #[serde(default = "default_split_tol")]
    pub split_tol_m: f64,
}

fn default_target_arch() -> String {
    "native".to_string()
}

fn default_dofs_per_node() -> usize {
    6
}

fn default_max_diag() -> f64 {
    1.0e9
}

fn default_split_tol() -> f64 {
    0.01
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FeaBenchmarkInput {
    pub kind: String,
    pub span_m: f64,
    #[serde(default)]
    pub thickness_m: Option<f64>,
    pub e_mpa: f64,
    #[serde(default)]
    pub nu: Option<f64>,
    #[serde(default)]
    pub i_m4: Option<f64>,
    pub load_value: f64,
    pub computed_deflection_mm: f64,
    #[serde(default)]
    pub computed_reaction_kn: Option<f64>,
    #[serde(default = "default_bench_tol")]
    pub tolerance_pct: f64,
}

fn default_bench_tol() -> f64 {
    3.0
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SafCurveMemberInput {
    pub id: String,
    pub start: [f64; 3],
    pub end: [f64; 3],
}

#[derive(Debug, Clone, Serialize)]
pub struct FeaSkylineReport {
    pub target_arch: String,
    pub total_dofs: usize,
    pub max_dofs_cap: usize,
    pub within_dof_cap: bool,
    pub raw_half_bandwidth: usize,
    pub rcm_half_bandwidth: usize,
    pub raw_skyline_bytes: usize,
    pub rcm_skyline_bytes: usize,
    pub max_skyline_bytes_cap: usize,
    pub within_memory_cap: bool,
    pub relative_pivot_tolerance: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct FeaBenchmarkResult {
    pub kind: String,
    pub exact_deflection_mm: f64,
    pub computed_deflection_mm: f64,
    pub deflection_error_pct: f64,
    pub exact_reaction_kn: Option<f64>,
    pub reaction_error_pct: Option<f64>,
    pub passed: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct SafMemberSplitResult {
    pub member_id: String,
    pub interior_split_params: Vec<f64>,
    pub sub_members: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FeaSolverAuditResponse {
    pub model_name: String,
    pub skyline: FeaSkylineReport,
    pub benchmarks: Vec<FeaBenchmarkResult>,
    pub all_benchmarks_passed: bool,
    pub saf_splits: Vec<SafMemberSplitResult>,
    pub markdown_summary: String,
}

fn compute_skyline_profile(n: usize, edges: &[[usize; 2]], perm: &[usize], dofs_per_node: usize) -> (usize, usize) {
    let mut inv = vec![0usize; n];
    for (new_idx, &old_idx) in perm.iter().enumerate() {
        inv[old_idx] = new_idx;
    }
    let mut min_neighbor: Vec<usize> = (0..n).collect();
    let mut max_bw = 0usize;
    for &[u, v] in edges {
        let nu = inv[u];
        let nv = inv[v];
        let (lo, hi) = if nu < nv { (nu, nv) } else { (nv, nu) };
        if lo < min_neighbor[hi] {
            min_neighbor[hi] = lo;
        }
        let bw = hi - lo;
        if bw > max_bw {
            max_bw = bw;
        }
    }
    let mut total_entries = 0usize;
    for (col_node, &lo_node) in min_neighbor.iter().enumerate() {
        let node_span = col_node - lo_node;
        for d in 0..dofs_per_node {
            let col_height = node_span * dofs_per_node + d + 1;
            total_entries = total_entries.saturating_add(col_height);
        }
    }
    (max_bw * dofs_per_node + dofs_per_node, total_entries.saturating_mul(8))
}

fn rcm_node_ordering(n: usize, adj: &[Vec<usize>]) -> Vec<usize> {
    let mut visited = vec![false; n];
    let mut order = Vec::with_capacity(n);

    for start_seed in 0..n {
        if visited[start_seed] {
            continue;
        }
        // Find pseudo-peripheral node in this component via 2-pass BFS
        let mut comp_nodes = Vec::new();
        let mut q = VecDeque::new();
        let mut seen = vec![false; n];
        seen[start_seed] = true;
        q.push_back(start_seed);
        let mut farthest = start_seed;
        while let Some(u) = q.pop_front() {
            farthest = u;
            comp_nodes.push(u);
            for &v in &adj[u] {
                if !seen[v] {
                    seen[v] = true;
                    q.push_back(v);
                }
            }
        }
        // Pick minimum-degree node among farthest layer (simple deterministic tie-break)
        let mut root = farthest;
        for &c in &comp_nodes {
            if adj[c].len() < adj[root].len() {
                root = c;
            }
        }
        // Cuthill-McKee BFS from root
        let mut cm = Vec::new();
        let mut bfs = VecDeque::new();
        visited[root] = true;
        bfs.push_back(root);
        while let Some(u) = bfs.pop_front() {
            cm.push(u);
            let mut nbrs: Vec<usize> = adj[u].iter().copied().filter(|&v| !visited[v]).collect();
            nbrs.sort_by_key(|&v| (adj[v].len(), v));
            for v in nbrs {
                if !visited[v] {
                    visited[v] = true;
                    bfs.push_back(v);
                }
            }
        }
        cm.reverse();
        order.extend(cm);
    }
    order
}

fn segment_segment_closest(p1: [f64; 3], p2: [f64; 3], q1: [f64; 3], q2: [f64; 3]) -> (f64, f64, f64) {
    let d1 = [p2[0] - p1[0], p2[1] - p1[1], p2[2] - p1[2]];
    let d2 = [q2[0] - q1[0], q2[1] - q1[1], q2[2] - q1[2]];
    let r = [p1[0] - q1[0], p1[1] - q1[1], p1[2] - q1[2]];
    let a = d1[0] * d1[0] + d1[1] * d1[1] + d1[2] * d1[2];
    let e = d2[0] * d2[0] + d2[1] * d2[1] + d2[2] * d2[2];
    let f = d2[0] * r[0] + d2[1] * r[1] + d2[2] * r[2];
    let eps = 1e-12;
    let (s, t) = if a <= eps && e <= eps {
        (0.0, 0.0)
    } else if a <= eps {
        (0.0, (f / e).clamp(0.0, 1.0))
    } else {
        let c = d1[0] * r[0] + d1[1] * r[1] + d1[2] * r[2];
        if e <= eps {
            ((-c / a).clamp(0.0, 1.0), 0.0)
        } else {
            let b = d1[0] * d2[0] + d1[1] * d2[1] + d1[2] * d2[2];
            let denom = a * e - b * b;
            let mut s_val = if denom.abs() > eps { ((b * f - c * e) / denom).clamp(0.0, 1.0) } else { 0.0 };
            let mut t_val = (b * s_val + f) / e;
            if t_val < 0.0 {
                t_val = 0.0;
                s_val = (-c / a).clamp(0.0, 1.0);
            } else if t_val > 1.0 {
                t_val = 1.0;
                s_val = ((b - c) / a).clamp(0.0, 1.0);
            }
            (s_val, t_val)
        }
    };
    let c1 = [p1[0] + d1[0] * s, p1[1] + d1[1] * s, p1[2] + d1[2] * s];
    let c2 = [q1[0] + d2[0] * t, q1[1] + d2[1] * t, q1[2] + d2[2] * t];
    let dx = c1[0] - c2[0];
    let dy = c1[1] - c2[1];
    let dz = c1[2] - c2[2];
    (s, t, (dx * dx + dy * dy + dz * dz).sqrt())
}

pub fn compute_fea_solver_audit(req: &FeaSolverAuditRequest) -> Result<FeaSolverAuditResponse, String> {
    let model_name = check_non_empty_str("model_name", &req.model_name, MAX_NAME_CHARS)?;
    let arch = req.target_arch.trim().to_lowercase();
    let (max_dofs_cap, max_skyline_bytes_cap) = match arch.as_str() {
        "native" => (12_000usize, 256 * 1024 * 1024usize),
        "wasm32" => (4_800usize, 64 * 1024 * 1024usize),
        _ => return Err("target_arch must be 'native' or 'wasm32'".to_string()),
    };
    if req.dofs_per_node == 0 || req.dofs_per_node > 12 {
        return Err("dofs_per_node must be within [1, 12]".to_string());
    }
    let max_diag = check_finite_gt("max_diag_stiffness", req.max_diag_stiffness, 0.0, 1e30)?;
    if req.node_count == 0 || req.node_count > MAX_FEA_NODES {
        return Err(format!("node_count must be within [1, {MAX_FEA_NODES}]"));
    }
    if req.edges.len() > MAX_FEA_EDGES {
        return Err(format!("edges exceeds maximum of {MAX_FEA_EDGES}"));
    }
    if req.benchmarks.len() > MAX_FEA_BENCHMARKS {
        return Err(format!("benchmarks exceeds maximum of {MAX_FEA_BENCHMARKS}"));
    }
    if req.curve_members.len() > MAX_CURVE_MEMBERS {
        return Err(format!("curve_members exceeds maximum of {MAX_CURVE_MEMBERS}"));
    }
    let split_tol = check_finite_gt("split_tol_m", req.split_tol_m, 0.0, 1.0)?;

    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); req.node_count];
    for (idx, &[u, v]) in req.edges.iter().enumerate() {
        if u >= req.node_count || v >= req.node_count {
            return Err(format!("edges[{idx}] node index out of bounds for node_count={}", req.node_count));
        }
        if u != v {
            adj[u].push(v);
            adj[v].push(u);
        }
    }
    for nbrs in &mut adj {
        nbrs.sort_unstable();
        nbrs.dedup();
    }
    let identity: Vec<usize> = (0..req.node_count).collect();
    let rcm_perm = rcm_node_ordering(req.node_count, &adj);
    let (raw_bw, raw_bytes) = compute_skyline_profile(req.node_count, &req.edges, &identity, req.dofs_per_node);
    let (rcm_bw, rcm_bytes) = compute_skyline_profile(req.node_count, &req.edges, &rcm_perm, req.dofs_per_node);
    let total_dofs = req.node_count.saturating_mul(req.dofs_per_node);
    let skyline = FeaSkylineReport {
        target_arch: arch,
        total_dofs,
        max_dofs_cap,
        within_dof_cap: total_dofs <= max_dofs_cap,
        raw_half_bandwidth: raw_bw,
        rcm_half_bandwidth: rcm_bw,
        raw_skyline_bytes: raw_bytes,
        rcm_skyline_bytes: rcm_bytes,
        max_skyline_bytes_cap,
        within_memory_cap: rcm_bytes <= max_skyline_bytes_cap,
        relative_pivot_tolerance: 1e-12 * max_diag.max(1.0),
    };

    let mut bench_results = Vec::with_capacity(req.benchmarks.len());
    let mut all_passed = true;
    for (idx, b) in req.benchmarks.iter().enumerate() {
        let kind = b.kind.trim().to_lowercase();
        let l = check_finite_gt(&format!("benchmarks[{idx}].span_m"), b.span_m, 0.0, 200.0)?;
        let e_mpa = check_finite_gt(&format!("benchmarks[{idx}].e_mpa"), b.e_mpa, 0.0, 1e7)?;
        let e_kpa = e_mpa * 1000.0;
        let load = check_finite_gt(&format!("benchmarks[{idx}].load_value"), b.load_value, 0.0, 1e7)?;
        let comp_defl = check_finite_gt(&format!("benchmarks[{idx}].computed_deflection_mm"), b.computed_deflection_mm, 0.0, 1e6)?;
        let tol = check_finite_gt(&format!("benchmarks[{idx}].tolerance_pct"), b.tolerance_pct, 0.0, 50.0)?;

        let (exact_defl_mm, exact_rx_kn) = match kind.as_str() {
            "euler_bernoulli_cantilever" => {
                let i_m4 = b.i_m4.ok_or_else(|| format!("benchmarks[{idx}].i_m4 required for euler_bernoulli_cantilever"))?;
                let i_m4 = check_finite_gt(&format!("benchmarks[{idx}].i_m4"), i_m4, 0.0, 1e3)?;
                let defl_mm = 1000.0 * load * l.powi(3) / (3.0 * e_kpa * i_m4);
                (defl_mm, Some(load))
            }
            "simply_supported_udl" => {
                let i_m4 = b.i_m4.ok_or_else(|| format!("benchmarks[{idx}].i_m4 required for simply_supported_udl"))?;
                let i_m4 = check_finite_gt(&format!("benchmarks[{idx}].i_m4"), i_m4, 0.0, 1e3)?;
                let defl_mm = 1000.0 * 5.0 * load * l.powi(4) / (384.0 * e_kpa * i_m4);
                (defl_mm, Some(load * l))
            }
            "fixed_fixed_udl" => {
                let i_m4 = b.i_m4.ok_or_else(|| format!("benchmarks[{idx}].i_m4 required for fixed_fixed_udl"))?;
                let i_m4 = check_finite_gt(&format!("benchmarks[{idx}].i_m4"), i_m4, 0.0, 1e3)?;
                let defl_mm = 1000.0 * load * l.powi(4) / (384.0 * e_kpa * i_m4);
                (defl_mm, Some(load * l))
            }
            "navier_square_plate" => {
                let t = b.thickness_m.ok_or_else(|| format!("benchmarks[{idx}].thickness_m required for navier_square_plate"))?;
                let t = check_finite_gt(&format!("benchmarks[{idx}].thickness_m"), t, 0.0, 10.0)?;
                let nu = b.nu.unwrap_or(0.2);
                let nu = check_finite_range(&format!("benchmarks[{idx}].nu"), nu, 0.0, 0.49)?;
                let d_plate = e_kpa * t.powi(3) / (12.0 * (1.0 - nu * nu));
                let defl_mm = 1000.0 * 0.00406235 * load * l.powi(4) / d_plate;
                (defl_mm, Some(load * l * l))
            }
            _ => {
                return Err(format!(
                    "benchmarks[{idx}].kind must be one of: euler_bernoulli_cantilever, simply_supported_udl, fixed_fixed_udl, navier_square_plate"
                ));
            }
        };

        let defl_err_pct = ((comp_defl - exact_defl_mm).abs() / exact_defl_mm) * 100.0;
        let (rx_err_pct, rx_ok) = if let (Some(comp_rx), Some(ex_rx)) = (b.computed_reaction_kn, exact_rx_kn) {
            let comp_rx = check_finite_range(&format!("benchmarks[{idx}].computed_reaction_kn"), comp_rx, 0.0, 1e9)?;
            let err = ((comp_rx - ex_rx).abs() / ex_rx.max(1e-9)) * 100.0;
            (Some(round4(err)), err <= tol)
        } else {
            (None, true)
        };
        let passed = defl_err_pct <= tol && rx_ok;
        if !passed {
            all_passed = false;
        }
        bench_results.push(FeaBenchmarkResult {
            kind,
            exact_deflection_mm: round4(exact_defl_mm),
            computed_deflection_mm: round4(comp_defl),
            deflection_error_pct: round4(defl_err_pct),
            exact_reaction_kn: exact_rx_kn.map(round3),
            reaction_error_pct: rx_err_pct,
            passed,
        });
    }

    // SAF intermediate node-splitting detection
    let mut validated_members = Vec::with_capacity(req.curve_members.len());
    for (idx, m) in req.curve_members.iter().enumerate() {
        let id = check_non_empty_str(&format!("curve_members[{idx}].id"), &m.id, MAX_ID_CHARS)?;
        for c in m.start.iter().chain(m.end.iter()) {
            if !c.is_finite() || c.abs() > 1e6 {
                return Err(format!("curve_members[{idx}] coordinates must be finite and within [-1e6, 1e6]"));
            }
        }
        validated_members.push((id, m.start, m.end));
    }

    let mut splits_by_idx: BTreeMap<usize, Vec<f64>> = BTreeMap::new();
    for i in 0..validated_members.len() {
        for j in (i + 1)..validated_members.len() {
            let (s, t, dist) =
                segment_segment_closest(validated_members[i].1, validated_members[i].2, validated_members[j].1, validated_members[j].2);
            if dist <= split_tol {
                if s > 1e-4 && s < 1.0 - 1e-4 {
                    splits_by_idx.entry(i).or_default().push(s);
                }
                if t > 1e-4 && t < 1.0 - 1e-4 {
                    splits_by_idx.entry(j).or_default().push(t);
                }
            }
        }
    }
    let mut saf_splits = Vec::new();
    for (idx, mut params) in splits_by_idx {
        params.sort_by(|a, b| a.total_cmp(b));
        let mut dedup: Vec<f64> = Vec::new();
        for p in params {
            if dedup.last().is_none_or(|&prev| (p - prev).abs() > 1e-4) {
                dedup.push(round4(p));
            }
        }
        let id = &validated_members[idx].0;
        let sub_members = (1..=dedup.len() + 1).map(|k| format!("{id}#{k}")).collect();
        saf_splits.push(SafMemberSplitResult { member_id: id.clone(), interior_split_params: dedup, sub_members });
    }

    let md = format!(
        "### FEA Solver Audit — {model_name}\n- DOFs: `{}` (`{}` cap) | RCM half-bw: `{}` (raw `{}`) | Benchmarks passed: `{all_passed}` | SAF split members: `{}`",
        skyline.total_dofs,
        skyline.target_arch,
        skyline.rcm_half_bandwidth,
        skyline.raw_half_bandwidth,
        saf_splits.len()
    );

    Ok(FeaSolverAuditResponse {
        model_name,
        skyline,
        benchmarks: bench_results,
        all_benchmarks_passed: all_passed,
        saf_splits,
        markdown_summary: md,
    })
}

pub async fn api_fea_solver_audit(State(state): State<StudioState>, headers: HeaderMap, Json(raw): Json<serde_json::Value>) -> Response {
    if let Err(resp) = require_studio_role(&state, &headers, Role::Viewer) {
        return resp.into_response();
    }
    let req: FeaSolverAuditRequest = match serde_json::from_value(raw) {
        Ok(r) => r,
        Err(e) => return json_no_store(StatusCode::BAD_REQUEST, serde_json::json!({ "error": format!("invalid request payload: {e}") })),
    };
    match tokio::task::spawn_blocking(move || compute_fea_solver_audit(&req)).await {
        Ok(Ok(out)) => json_no_store(StatusCode::OK, out),
        Ok(Err(msg)) => json_no_store(StatusCode::BAD_REQUEST, serde_json::json!({ "error": msg })),
        Err(_) => json_no_store(StatusCode::INTERNAL_SERVER_ERROR, serde_json::json!({ "error": "fea audit task failed" })),
    }
}

// ============================================================================
// #155: Point-Cloud Scan-to-BIM (LAS 1.2/1.4 + Voxel + RANSAC/PCA + USIBD LOA)
// ============================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PointCloudBimAuditRequest {
    pub scan_name: String,
    pub voxel_m: f64,
    #[serde(default = "default_max_planes")]
    pub max_planes: usize,
    #[serde(default = "default_dist_tol")]
    pub dist_tol_m: f64,
    #[serde(default = "default_min_inliers")]
    pub min_inliers: usize,
    #[serde(default)]
    pub las_header: Option<LasHeaderAuditInput>,
    pub points: Vec<[f64; 3]>,
}

fn default_max_planes() -> usize {
    6
}

fn default_dist_tol() -> f64 {
    0.02
}

fn default_min_inliers() -> usize {
    6
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LasHeaderAuditInput {
    pub magic: String,
    pub version_major: u8,
    pub version_minor: u8,
    pub header_size: u16,
    pub point_data_record_format: u8,
    pub point_data_record_length: u16,
    pub offset_to_point_data: u32,
    pub point_count: u64,
    pub file_size_bytes: u64,
    pub scale: [f64; 3],
    pub offset: [f64; 3],
}

#[derive(Debug, Clone, Serialize)]
pub struct LasHeaderAuditOutput {
    pub valid: bool,
    pub version: String,
    pub required_bytes: u64,
    pub issues: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ExtractedPlaneDto {
    pub classification: String,
    pub normal: [f64; 3],
    pub centroid: [f64; 3],
    pub inlier_count: usize,
    pub rms_mm: f64,
    pub p95_mm: f64,
    pub max_dev_mm: f64,
    pub usibd_loa: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct PointCloudBimAuditResponse {
    pub scan_name: String,
    pub las_audit: Option<LasHeaderAuditOutput>,
    pub input_point_count: usize,
    pub voxel_point_count: usize,
    pub planes: Vec<ExtractedPlaneDto>,
    pub dsl_statements: Vec<String>,
    pub markdown_summary: String,
}

struct SplitMix64(u64);
impl SplitMix64 {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
}

fn jacobi_smallest_eigenvector_3x3(mut a: [[f64; 3]; 3]) -> [f64; 3] {
    let mut v = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    for _ in 0..32 {
        let mut p = 0usize;
        let mut q = 1usize;
        let mut max_off = a[0][1].abs();
        for (i, j) in [(0, 2), (1, 2)] {
            if a[i][j].abs() > max_off {
                max_off = a[i][j].abs();
                p = i;
                q = j;
            }
        }
        if max_off < 1e-14 {
            break;
        }
        let app = a[p][p];
        let aqq = a[q][q];
        let apq = a[p][q];
        let tau = (aqq - app) / (2.0 * apq);
        let t = if tau >= 0.0 { 1.0 / (tau + (1.0 + tau * tau).sqrt()) } else { -1.0 / (-tau + (1.0 + tau * tau).sqrt()) };
        let c = 1.0 / (1.0 + t * t).sqrt();
        let s = t * c;
        a[p][p] = app - t * apq;
        a[q][q] = aqq + t * apq;
        a[p][q] = 0.0;
        a[q][p] = 0.0;
        let r = 3 - p - q;
        let arp = a[r][p];
        let arq = a[r][q];
        a[r][p] = c * arp - s * arq;
        a[p][r] = a[r][p];
        a[r][q] = s * arp + c * arq;
        a[q][r] = a[r][q];
        for row in &mut v {
            let vp = row[p];
            let vq = row[q];
            row[p] = c * vp - s * vq;
            row[q] = s * vp + c * vq;
        }
    }
    let mut min_idx = 0usize;
    if a[1][1] < a[min_idx][min_idx] {
        min_idx = 1;
    }
    if a[2][2] < a[min_idx][min_idx] {
        min_idx = 2;
    }
    let mut n = [v[0][min_idx], v[1][min_idx], v[2][min_idx]];
    let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
    if len > 1e-12 {
        n[0] /= len;
        n[1] /= len;
        n[2] /= len;
    }
    // Canonicalize normal sign (first non-zero component > 0)
    let flip = if n[0].abs() > 1e-6 {
        n[0] < 0.0
    } else if n[1].abs() > 1e-6 {
        n[1] < 0.0
    } else {
        n[2] < 0.0
    };
    if flip {
        n = [-n[0], -n[1], -n[2]];
    }
    n
}

fn classify_usibd_loa(p95_mm: f64) -> &'static str {
    if p95_mm <= 1.0 {
        "LOA 50"
    } else if p95_mm <= 5.0 {
        "LOA 40"
    } else if p95_mm <= 15.0 {
        "LOA 30"
    } else if p95_mm <= 50.0 {
        "LOA 20"
    } else {
        "LOA 10"
    }
}

pub fn compute_pointcloud_bim_audit(req: &PointCloudBimAuditRequest) -> Result<PointCloudBimAuditResponse, String> {
    let scan_name = check_non_empty_str("scan_name", &req.scan_name, MAX_NAME_CHARS)?;
    let voxel_m = check_finite_gt("voxel_m", req.voxel_m, 0.0, 10.0)?;
    if req.max_planes == 0 || req.max_planes > MAX_SCAN_PLANES {
        return Err(format!("max_planes must be within [1, {MAX_SCAN_PLANES}]"));
    }
    let dist_tol = check_finite_gt("dist_tol_m", req.dist_tol_m, 0.0, 2.0)?;
    if req.min_inliers < 3 || req.min_inliers > MAX_SCAN_POINTS {
        return Err(format!("min_inliers must be within [3, {MAX_SCAN_POINTS}]"));
    }
    if req.points.len() < 3 || req.points.len() > MAX_SCAN_POINTS {
        return Err(format!("points length must be within [3, {MAX_SCAN_POINTS}]"));
    }

    let las_audit = if let Some(h) = &req.las_header {
        if (h.point_data_record_format & 0xC0) != 0 {
            return Err("compressed LAZ point_data_record_format (bits 6/7 set) is not supported".to_string());
        }
        for s in h.scale {
            if !s.is_finite() || s <= 0.0 {
                return Err("las_header.scale components must be finite and > 0".to_string());
            }
        }
        for o in h.offset {
            if !o.is_finite() {
                return Err("las_header.offset components must be finite".to_string());
            }
        }
        let mut issues = Vec::new();
        if h.magic != "LASF" {
            issues.push(format!("Invalid LAS magic '{}', expected 'LASF'", h.magic));
        }
        let min_hdr = match (h.version_major, h.version_minor) {
            (1, 2) => 227u16,
            (1, 4) => 375u16,
            _ => {
                issues.push(format!("Unsupported LAS version {}.{} (expected 1.2 or 1.4)", h.version_major, h.version_minor));
                227u16
            }
        };
        if h.header_size < min_hdr {
            issues.push(format!("header_size {} < minimum {} for LAS {}.{}", h.header_size, min_hdr, h.version_major, h.version_minor));
        }
        if h.file_size_bytes > MAX_LAS_BYTES {
            issues.push(format!("file_size_bytes {} exceeds MAX_LAS_BYTES ({MAX_LAS_BYTES})", h.file_size_bytes));
        }
        if h.point_count > MAX_CLOUD_POINTS {
            issues.push(format!("point_count {} exceeds MAX_CLOUD_POINTS ({MAX_CLOUD_POINTS})", h.point_count));
        }
        let payload_bytes = h.point_count.checked_mul(u64::from(h.point_data_record_length));
        let req_bytes = payload_bytes.and_then(|pb| u64::from(h.offset_to_point_data).checked_add(pb));
        let required_bytes = match req_bytes {
            Some(total) => {
                if total > h.file_size_bytes {
                    issues.push(format!("offset + point_count*record_len ({total}) exceeds file_size_bytes ({})", h.file_size_bytes));
                }
                total
            }
            None => {
                issues.push("LAS byte-range calculation overflowed u64".to_string());
                u64::MAX
            }
        };
        Some(LasHeaderAuditOutput {
            valid: issues.is_empty(),
            version: format!("{}.{}", h.version_major, h.version_minor),
            required_bytes,
            issues,
        })
    } else {
        None
    };

    // Deterministic BTreeMap voxel downsampling
    let mut voxels: BTreeMap<(i64, i64, i64), ([f64; 3], usize)> = BTreeMap::new();
    let mut z_min = f64::INFINITY;
    let mut z_max = f64::NEG_INFINITY;
    for (idx, p) in req.points.iter().enumerate() {
        for &c in p {
            if !c.is_finite() || c.abs() > 1e6 {
                return Err(format!("points[{idx}] coordinates must be finite and within [-1e6, 1e6]"));
            }
        }
        z_min = z_min.min(p[2]);
        z_max = z_max.max(p[2]);
        let key = ((p[0] / voxel_m).floor() as i64, (p[1] / voxel_m).floor() as i64, (p[2] / voxel_m).floor() as i64);
        let entry = voxels.entry(key).or_insert(([0.0, 0.0, 0.0], 0));
        entry.0[0] += p[0];
        entry.0[1] += p[1];
        entry.0[2] += p[2];
        entry.1 += 1;
    }
    let z_mid = 0.5 * (z_min + z_max);
    let mut remaining: Vec<[f64; 3]> = voxels
        .into_values()
        .map(|(sum, cnt)| {
            let f = cnt as f64;
            [sum[0] / f, sum[1] / f, sum[2] / f]
        })
        .collect();
    let voxel_point_count = remaining.len();

    let mut rng = SplitMix64(0x5245_5643_5241_4654);
    let mut planes = Vec::new();
    let mut dsl_statements = Vec::new();
    let mut wall_idx = 1usize;
    let mut level_idx = 1usize;

    for _ in 0..req.max_planes {
        if remaining.len() < req.min_inliers {
            break;
        }
        let n_rem = remaining.len();
        let mut best_inliers: Vec<usize> = Vec::new();
        for _ in 0..120 {
            let i0 = (rng.next_u64() as usize) % n_rem;
            let i1 = (rng.next_u64() as usize) % n_rem;
            let i2 = (rng.next_u64() as usize) % n_rem;
            if i0 == i1 || i1 == i2 || i0 == i2 {
                continue;
            }
            let p0 = remaining[i0];
            let p1 = remaining[i1];
            let p2 = remaining[i2];
            let u = [p1[0] - p0[0], p1[1] - p0[1], p1[2] - p0[2]];
            let v = [p2[0] - p0[0], p2[1] - p0[1], p2[2] - p0[2]];
            let cr = [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]];
            let cr_len = (cr[0] * cr[0] + cr[1] * cr[1] + cr[2] * cr[2]).sqrt();
            if cr_len <= 1e-8 {
                continue;
            }
            let n = [cr[0] / cr_len, cr[1] / cr_len, cr[2] / cr_len];
            let mut inliers = Vec::new();
            for (k, pt) in remaining.iter().enumerate() {
                let d = ((pt[0] - p0[0]) * n[0] + (pt[1] - p0[1]) * n[1] + (pt[2] - p0[2]) * n[2]).abs();
                if d <= dist_tol {
                    inliers.push(k);
                }
            }
            if inliers.len() > best_inliers.len() {
                best_inliers = inliers;
            }
        }
        if best_inliers.len() < req.min_inliers {
            break;
        }
        // Jacobi PCA refit on inliers
        let cnt = best_inliers.len() as f64;
        let mut centroid = [0.0; 3];
        for &idx in &best_inliers {
            centroid[0] += remaining[idx][0];
            centroid[1] += remaining[idx][1];
            centroid[2] += remaining[idx][2];
        }
        centroid[0] /= cnt;
        centroid[1] /= cnt;
        centroid[2] /= cnt;

        let mut cov = [[0.0; 3]; 3];
        for &idx in &best_inliers {
            let dx = remaining[idx][0] - centroid[0];
            let dy = remaining[idx][1] - centroid[1];
            let dz = remaining[idx][2] - centroid[2];
            cov[0][0] += dx * dx;
            cov[0][1] += dx * dy;
            cov[0][2] += dx * dz;
            cov[1][1] += dy * dy;
            cov[1][2] += dy * dz;
            cov[2][2] += dz * dz;
        }
        cov[1][0] = cov[0][1];
        cov[2][0] = cov[0][2];
        cov[2][1] = cov[1][2];

        let normal = jacobi_smallest_eigenvector_3x3(cov);
        let mut devs_mm: Vec<f64> = best_inliers
            .iter()
            .map(|&idx| {
                let pt = remaining[idx];
                let d_m = ((pt[0] - centroid[0]) * normal[0] + (pt[1] - centroid[1]) * normal[1] + (pt[2] - centroid[2]) * normal[2]).abs();
                d_m * 1000.0
            })
            .collect();
        devs_mm.sort_by(|a, b| a.total_cmp(b));
        let rms_mm = (devs_mm.iter().map(|d| d * d).sum::<f64>() / cnt).sqrt();
        let p95_idx = ((devs_mm.len() as f64 * 0.95).ceil() as usize).saturating_sub(1).min(devs_mm.len() - 1);
        let p95_mm = devs_mm[p95_idx];
        let max_dev_mm = devs_mm.last().copied().unwrap_or(0.0);

        let classification = if normal[2].abs() >= 0.85 {
            if centroid[2] <= z_mid { "Floor" } else { "Ceiling" }
        } else if normal[2].abs() <= 0.25 {
            "Wall"
        } else {
            "Sloped"
        };

        if classification == "Floor" {
            dsl_statements.push(format!("level(\"L{level_idx}\", elevation={:.3})", centroid[2]));
            level_idx += 1;
        } else if classification == "Wall" {
            // Project wall inliers onto horizontal tangent t = (-ny, nx, 0)
            let hlen = (normal[0] * normal[0] + normal[1] * normal[1]).sqrt().max(1e-9);
            let tx = -normal[1] / hlen;
            let ty = normal[0] / hlen;
            let mut s_min = f64::INFINITY;
            let mut s_max = f64::NEG_INFINITY;
            let mut w_zmin = f64::INFINITY;
            let mut w_zmax = f64::NEG_INFINITY;
            for &idx in &best_inliers {
                let pt = remaining[idx];
                let s = (pt[0] - centroid[0]) * tx + (pt[1] - centroid[1]) * ty;
                s_min = s_min.min(s);
                s_max = s_max.max(s);
                w_zmin = w_zmin.min(pt[2]);
                w_zmax = w_zmax.max(pt[2]);
            }
            let x0 = centroid[0] + s_min * tx;
            let y0 = centroid[1] + s_min * ty;
            let x1 = centroid[0] + s_max * tx;
            let y1 = centroid[1] + s_max * ty;
            let wh = (w_zmax - w_zmin).max(0.5);
            dsl_statements.push(format!("wall(\"W{wall_idx}\", start=({x0:.3}, {y0:.3}), end=({x1:.3}, {y1:.3}), height={wh:.3})"));
            wall_idx += 1;
        }

        planes.push(ExtractedPlaneDto {
            classification: classification.to_string(),
            normal: [round4(normal[0]), round4(normal[1]), round4(normal[2])],
            centroid: [round4(centroid[0]), round4(centroid[1]), round4(centroid[2])],
            inlier_count: best_inliers.len(),
            rms_mm: round3(rms_mm),
            p95_mm: round3(p95_mm),
            max_dev_mm: round3(max_dev_mm),
            usibd_loa: classify_usibd_loa(p95_mm).to_string(),
        });

        let inlier_set: BTreeSet<usize> = best_inliers.into_iter().collect();
        let mut next_rem = Vec::with_capacity(remaining.len().saturating_sub(inlier_set.len()));
        for (idx, pt) in remaining.into_iter().enumerate() {
            if !inlier_set.contains(&idx) {
                next_rem.push(pt);
            }
        }
        remaining = next_rem;
    }

    let md = format!(
        "### Point-Cloud Scan-to-BIM Audit — {scan_name}\n- Points: `{}` -> `{voxel_point_count}` voxels | Planes extracted: `{}` | DSL statements: `{}`",
        req.points.len(),
        planes.len(),
        dsl_statements.len()
    );

    Ok(PointCloudBimAuditResponse {
        scan_name,
        las_audit,
        input_point_count: req.points.len(),
        voxel_point_count,
        planes,
        dsl_statements,
        markdown_summary: md,
    })
}

pub async fn api_pointcloud_bim_audit(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(raw): Json<serde_json::Value>,
) -> Response {
    if let Err(resp) = require_studio_role(&state, &headers, Role::Viewer) {
        return resp.into_response();
    }
    let req: PointCloudBimAuditRequest = match serde_json::from_value(raw) {
        Ok(r) => r,
        Err(e) => return json_no_store(StatusCode::BAD_REQUEST, serde_json::json!({ "error": format!("invalid request payload: {e}") })),
    };
    match tokio::task::spawn_blocking(move || compute_pointcloud_bim_audit(&req)).await {
        Ok(Ok(out)) => json_no_store(StatusCode::OK, out),
        Ok(Err(msg)) => json_no_store(StatusCode::BAD_REQUEST, serde_json::json!({ "error": msg })),
        Err(_) => json_no_store(StatusCode::INTERNAL_SERVER_ERROR, serde_json::json!({ "error": "pointcloud audit task failed" })),
    }
}

// ============================================================================
// #156: 4D/5D BIM Cost & Schedule Auditor (CPM + CSI QTO + AACE + EVM)
// ============================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Bim4d5dCostScheduleRequest {
    pub project_name: String,
    #[serde(default = "default_aace_class")]
    pub aace_class: u8,
    #[serde(default = "default_cci")]
    pub cci: f64,
    pub tasks: Vec<ScheduleTask4dInput>,
    #[serde(default)]
    pub dependencies: Vec<ScheduleDep4dInput>,
    #[serde(default)]
    pub data_date_days: f64,
    #[serde(default)]
    pub qto_items: Vec<QtoCostLineInput>,
}

fn default_aace_class() -> u8 {
    3
}

fn default_cci() -> f64 {
    1.0
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScheduleTask4dInput {
    pub id: String,
    pub name: String,
    pub duration_days: f64,
    #[serde(default = "default_phase")]
    pub phase: String,
    #[serde(default)]
    pub planned_cost: f64,
    #[serde(default)]
    pub percent_complete: f64,
    #[serde(default)]
    pub actual_cost: f64,
}

fn default_phase() -> String {
    "New Construction".to_string()
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScheduleDep4dInput {
    pub pred_id: String,
    pub succ_id: String,
    #[serde(default = "default_dep_kind")]
    pub kind: String,
    #[serde(default)]
    pub lag_days: f64,
}

fn default_dep_kind() -> String {
    "FS".to_string()
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QtoCostLineInput {
    pub csi_division: String,
    pub description: String,
    pub uom: String,
    pub quantity: f64,
    #[serde(default)]
    pub opening_deduction_qty: f64,
    pub unit_rate: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct CpmTaskScheduleDto {
    pub id: String,
    pub name: String,
    pub phase: String,
    pub duration_days: f64,
    pub early_start: f64,
    pub early_finish: f64,
    pub late_start: f64,
    pub late_finish: f64,
    pub total_float: f64,
    pub is_critical: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct CpmSummaryDto {
    pub project_duration_days: f64,
    pub critical_path: Vec<String>,
    pub tasks: Vec<CpmTaskScheduleDto>,
}

#[derive(Debug, Clone, Serialize)]
pub struct QtoCostSummaryDto {
    pub aace_class: u8,
    pub cci: f64,
    pub division_totals: BTreeMap<String, f64>,
    pub total_cost_base: f64,
    pub total_cost_adjusted: f64,
    pub aace_low_estimate: f64,
    pub aace_high_estimate: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct EvmSummaryDto {
    pub data_date_days: f64,
    pub bac: f64,
    pub pv: f64,
    pub ev: f64,
    pub ac: f64,
    pub sv: f64,
    pub cv: f64,
    pub spi: Option<f64>,
    pub cpi: Option<f64>,
    pub eac_typical: Option<f64>,
    pub eac_schedule_weighted: Option<f64>,
    pub tcpi: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Bim4d5dCostScheduleResponse {
    pub project_name: String,
    pub cpm: CpmSummaryDto,
    pub qto: QtoCostSummaryDto,
    pub evm: EvmSummaryDto,
    pub markdown_summary: String,
}

pub fn compute_bim_4d5d_cost_schedule(req: &Bim4d5dCostScheduleRequest) -> Result<Bim4d5dCostScheduleResponse, String> {
    let project_name = check_non_empty_str("project_name", &req.project_name, MAX_NAME_CHARS)?;
    let (aace_low_pct, aace_high_pct) = match req.aace_class {
        5 => (-0.50, 1.00),
        4 => (-0.30, 0.50),
        3 => (-0.20, 0.30),
        2 => (-0.15, 0.20),
        1 => (-0.10, 0.15),
        _ => return Err("aace_class must be an integer within [1, 5]".to_string()),
    };
    let cci = check_finite_gt("cci", req.cci, 0.0, 10.0)?;
    let data_date = check_finite_range("data_date_days", req.data_date_days, 0.0, 100_000.0)?;
    if req.tasks.is_empty() || req.tasks.len() > MAX_4D_TASKS {
        return Err(format!("tasks length must be within [1, {MAX_4D_TASKS}]"));
    }
    if req.dependencies.len() > MAX_4D_DEPS {
        return Err(format!("dependencies exceeds maximum of {MAX_4D_DEPS}"));
    }
    if req.qto_items.len() > MAX_5D_QTO_ITEMS {
        return Err(format!("qto_items exceeds maximum of {MAX_5D_QTO_ITEMS}"));
    }

    let mut id_to_idx: BTreeMap<String, usize> = BTreeMap::new();
    let mut clean_tasks = Vec::with_capacity(req.tasks.len());
    for (idx, t) in req.tasks.iter().enumerate() {
        let id = check_non_empty_str(&format!("tasks[{idx}].id"), &t.id, MAX_ID_CHARS)?;
        let name = check_non_empty_str(&format!("tasks[{idx}].name"), &t.name, MAX_NAME_CHARS)?;
        let phase = check_non_empty_str(&format!("tasks[{idx}].phase"), &t.phase, MAX_NAME_CHARS)?;
        let dur = check_finite_range(&format!("tasks[{idx}].duration_days"), t.duration_days, 0.0, 10_000.0)?;
        let planned = check_finite_range(&format!("tasks[{idx}].planned_cost"), t.planned_cost, 0.0, 1e12)?;
        let pct = check_finite_range(&format!("tasks[{idx}].percent_complete"), t.percent_complete, 0.0, 100.0)?;
        let actual = check_finite_range(&format!("tasks[{idx}].actual_cost"), t.actual_cost, 0.0, 1e12)?;
        if id_to_idx.insert(id.clone(), idx).is_some() {
            return Err(format!("duplicate task id '{id}'"));
        }
        clean_tasks.push((id, name, phase, dur, planned, pct, actual));
    }

    let n = clean_tasks.len();
    let mut succs: Vec<Vec<(usize, String, f64)>> = vec![Vec::new(); n];
    let mut preds: Vec<Vec<(usize, String, f64)>> = vec![Vec::new(); n];
    let mut in_deg = vec![0usize; n];

    for (idx, d) in req.dependencies.iter().enumerate() {
        let p_id = check_non_empty_str(&format!("dependencies[{idx}].pred_id"), &d.pred_id, MAX_ID_CHARS)?;
        let s_id = check_non_empty_str(&format!("dependencies[{idx}].succ_id"), &d.succ_id, MAX_ID_CHARS)?;
        let &pi = id_to_idx.get(&p_id).ok_or_else(|| format!("dependencies[{idx}].pred_id '{p_id}' not found in tasks"))?;
        let &si = id_to_idx.get(&s_id).ok_or_else(|| format!("dependencies[{idx}].succ_id '{s_id}' not found in tasks"))?;
        if pi == si {
            return Err(format!("dependencies[{idx}] self-loop on task '{p_id}'"));
        }
        let kind = d.kind.trim().to_uppercase();
        if !matches!(kind.as_str(), "FS" | "SS" | "FF" | "SF") {
            return Err(format!("dependencies[{idx}].kind must be one of: FS, SS, FF, SF"));
        }
        let lag = check_finite_range(&format!("dependencies[{idx}].lag_days"), d.lag_days, -1000.0, 1000.0)?;
        succs[pi].push((si, kind.clone(), lag));
        preds[si].push((pi, kind, lag));
        in_deg[si] += 1;
    }

    // Kahn's topological sort
    let mut q = VecDeque::new();
    for (i, &deg) in in_deg.iter().enumerate() {
        if deg == 0 {
            q.push_back(i);
        }
    }
    let mut topo = Vec::with_capacity(n);
    while let Some(u) = q.pop_front() {
        topo.push(u);
        for &(v, _, _) in &succs[u] {
            in_deg[v] -= 1;
            if in_deg[v] == 0 {
                q.push_back(v);
            }
        }
    }
    if topo.len() != n {
        return Err("dependency cycle detected in 4D schedule".to_string());
    }

    // Forward pass
    let mut es = vec![0.0f64; n];
    let mut ef = vec![0.0f64; n];
    for &u in &topo {
        let dur_u = clean_tasks[u].3;
        let mut start = 0.0f64;
        for &(p, ref kind, lag) in &preds[u] {
            let cand = match kind.as_str() {
                "FS" => ef[p] + lag,
                "SS" => es[p] + lag,
                "FF" => ef[p] + lag - dur_u,
                "SF" => es[p] + lag - dur_u,
                _ => 0.0,
            };
            if cand > start {
                start = cand;
            }
        }
        es[u] = start;
        ef[u] = start + dur_u;
    }
    let project_duration = ef.iter().copied().fold(0.0f64, f64::max);

    // Backward pass
    let mut lf = vec![project_duration; n];
    let mut ls = vec![0.0f64; n];
    for &u in topo.iter().rev() {
        let dur_u = clean_tasks[u].3;
        let mut finish = project_duration;
        for &(v, ref kind, lag) in &succs[u] {
            let cand = match kind.as_str() {
                "FS" => ls[v] - lag,
                "SS" => ls[v] - lag + dur_u,
                "FF" => lf[v] - lag,
                "SF" => lf[v] - lag + dur_u,
                _ => project_duration,
            };
            if cand < finish {
                finish = cand;
            }
        }
        lf[u] = finish;
        ls[u] = finish - dur_u;
    }

    let mut cpm_tasks = Vec::with_capacity(n);
    let mut critical_path = Vec::new();
    let mut bac = 0.0f64;
    let mut pv = 0.0f64;
    let mut ev = 0.0f64;
    let mut ac = 0.0f64;

    for (idx, (id, name, phase, dur, planned, pct, actual)) in clean_tasks.iter().enumerate() {
        let tf = ls[idx] - es[idx];
        let is_crit = tf.abs() <= 1e-6;
        if is_crit {
            critical_path.push(id.clone());
        }
        bac += *planned;
        ev += *planned * (*pct / 100.0);
        ac += *actual;
        let sched_frac =
            if *dur <= 0.0 { if data_date >= es[idx] { 1.0 } else { 0.0 } } else { ((data_date - es[idx]) / *dur).clamp(0.0, 1.0) };
        pv += *planned * sched_frac;

        cpm_tasks.push(CpmTaskScheduleDto {
            id: id.clone(),
            name: name.clone(),
            phase: phase.clone(),
            duration_days: round3(*dur),
            early_start: round3(es[idx]),
            early_finish: round3(ef[idx]),
            late_start: round3(ls[idx]),
            late_finish: round3(lf[idx]),
            total_float: round3(tf),
            is_critical: is_crit,
        });
    }

    // 5D CSI QTO roll-up
    let mut division_totals: BTreeMap<String, f64> = BTreeMap::new();
    let mut total_base = 0.0f64;
    for (idx, item) in req.qto_items.iter().enumerate() {
        let div = check_non_empty_str(&format!("qto_items[{idx}].csi_division"), &item.csi_division, MAX_NAME_CHARS)?;
        let _desc = check_non_empty_str(&format!("qto_items[{idx}].description"), &item.description, MAX_NAME_CHARS)?;
        let _uom = check_non_empty_str(&format!("qto_items[{idx}].uom"), &item.uom, 32)?;
        let qty = check_finite_range(&format!("qto_items[{idx}].quantity"), item.quantity, 0.0, 1e9)?;
        let ded = check_finite_range(&format!("qto_items[{idx}].opening_deduction_qty"), item.opening_deduction_qty, 0.0, 1e9)?;
        if ded > qty {
            return Err(format!("qto_items[{idx}].opening_deduction_qty ({ded}) exceeds quantity ({qty})"));
        }
        let rate = check_finite_range(&format!("qto_items[{idx}].unit_rate"), item.unit_rate, 0.0, 1e9)?;
        let line_base = (qty - ded) * rate;
        total_base += line_base;
        *division_totals.entry(div).or_insert(0.0) += line_base * cci;
    }
    for v in division_totals.values_mut() {
        *v = round3(*v);
    }
    let total_adj = total_base * cci;
    let qto = QtoCostSummaryDto {
        aace_class: req.aace_class,
        cci: round4(cci),
        division_totals,
        total_cost_base: round3(total_base),
        total_cost_adjusted: round3(total_adj),
        aace_low_estimate: round3(total_adj * (1.0 + aace_low_pct)),
        aace_high_estimate: round3(total_adj * (1.0 + aace_high_pct)),
    };

    let sv = ev - pv;
    let cv = ev - ac;
    let spi = if pv > 0.0 { Some(ev / pv) } else { None };
    let cpi = if ac > 0.0 { Some(ev / ac) } else { None };
    let eac_typical = cpi.filter(|&c| c > 0.0).map(|c| bac / c);
    let eac_sched = match (cpi, spi) {
        (Some(c), Some(s)) if c * s > 0.0 => Some(ac + (bac - ev) / (c * s)),
        _ => None,
    };
    let tcpi = if (bac - ac).abs() > 1e-9 && bac > ac { Some((bac - ev) / (bac - ac)) } else { None };

    let evm = EvmSummaryDto {
        data_date_days: round3(data_date),
        bac: round3(bac),
        pv: round3(pv),
        ev: round3(ev),
        ac: round3(ac),
        sv: round3(sv),
        cv: round3(cv),
        spi: spi.map(round4),
        cpi: cpi.map(round4),
        eac_typical: eac_typical.map(round3),
        eac_schedule_weighted: eac_sched.map(round3),
        tcpi: tcpi.map(round4),
    };

    let md = format!(
        "### 4D/5D BIM Cost & Schedule Audit — {project_name}\n- Duration: `{:.1} d` | Critical path: `{}` | 5D Adjusted Cost (AACE Class {}): `{:.2}` | CPI: `{:?}` | SPI: `{:?}`",
        project_duration,
        critical_path.join(" -> "),
        req.aace_class,
        qto.total_cost_adjusted,
        evm.cpi,
        evm.spi
    );

    Ok(Bim4d5dCostScheduleResponse {
        project_name,
        cpm: CpmSummaryDto { project_duration_days: round3(project_duration), critical_path, tasks: cpm_tasks },
        qto,
        evm,
        markdown_summary: md,
    })
}

pub async fn api_bim_4d5d_cost_schedule_audit(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(raw): Json<serde_json::Value>,
) -> Response {
    if let Err(resp) = require_studio_role(&state, &headers, Role::Viewer) {
        return resp.into_response();
    }
    let req: Bim4d5dCostScheduleRequest = match serde_json::from_value(raw) {
        Ok(r) => r,
        Err(e) => return json_no_store(StatusCode::BAD_REQUEST, serde_json::json!({ "error": format!("invalid request payload: {e}") })),
    };
    match tokio::task::spawn_blocking(move || compute_bim_4d5d_cost_schedule(&req)).await {
        Ok(Ok(out)) => json_no_store(StatusCode::OK, out),
        Ok(Err(msg)) => json_no_store(StatusCode::BAD_REQUEST, serde_json::json!({ "error": msg })),
        Err(_) => json_no_store(StatusCode::INTERNAL_SERVER_ERROR, serde_json::json!({ "error": "4d5d audit task failed" })),
    }
}
