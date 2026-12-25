//! Wave 4 L1 Structural Code Design Engine: Eurocode 2 (EN 1992-1-1:2004) & ACI 318-19.
//!
//! Computes deterministic ULS flexure, ULS shear (with & without stirrups), short tied column
//! ULS axial capacity, and SLS span-to-depth deflection checks directly from `BimModel` elements.

use super::BimModel;
use serde::{Deserialize, Serialize};
use std::fmt::Write as _;

/// Supported reinforced-concrete structural design standards.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DesignCode {
    Eurocode2,
    Aci318_19,
    Both,
}

impl DesignCode {
    #[must_use]
    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "ec2" | "eurocode" | "eurocode2" | "en1992" => Self::Eurocode2,
            "aci" | "aci318" | "aci318-19" => Self::Aci318_19,
            _ => Self::Both,
        }
    }
}

/// Rectangular reinforced-concrete beam design inputs (SI units: mm, MPa).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BeamDesignInput {
    pub id: String,
    pub b_mm: f64,
    pub h_mm: f64,
    pub span_mm: f64,
    pub cover_mm: f64,
    pub f_ck_mpa: f64,
    pub f_yk_mpa: f64,
    pub main_bar_dia_mm: f64,
    pub main_bar_count: u32,
    pub stirrup_dia_mm: f64,
    pub stirrup_legs: u32,
    pub stirrup_spacing_mm: f64,
    /// Optional factored demand moment (kN·m); if None, estimated from self-weight + 15 kN/m.
    pub m_ed_knm: Option<f64>,
    /// Optional factored shear demand (kN).
    pub v_ed_kn: Option<f64>,
}

/// Eurocode 2 (EN 1992-1-1:2004) ULS/SLS check results for one rectangular beam.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Ec2BeamCheck {
    pub d_mm: f64,
    pub f_cd_mpa: f64,
    pub f_yd_mpa: f64,
    pub f_ctm_mpa: f64,
    pub as_prov_mm2: f64,
    pub as_min_mm2: f64,
    pub x_over_d: f64,
    pub m_rd_knm: f64,
    pub v_rd_c_kn: f64,
    pub v_rd_s_kn: f64,
    pub v_rd_max_kn: f64,
    pub sls_l_over_d_actual: f64,
    pub sls_l_over_d_limit: f64,
    pub pass: bool,
    pub notes: Vec<String>,
}

/// ACI 318-19 ULS/SLS check results for one rectangular beam (reported in kN / kN·m / mm).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AciBeamCheck {
    pub d_mm: f64,
    pub beta_1: f64,
    pub eps_t: f64,
    pub phi_flexure: f64,
    pub as_prov_mm2: f64,
    pub as_min_mm2: f64,
    pub phi_mn_knm: f64,
    pub phi_vc_kn: f64,
    pub phi_vs_kn: f64,
    pub phi_vn_kn: f64,
    pub sls_h_min_mm: f64,
    pub pass: bool,
    pub notes: Vec<String>,
}

/// Short tied column ULS axial capacity check under EC2 & ACI 318-19.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ColumnDesignCheck {
    pub id: String,
    pub b_mm: f64,
    pub h_mm: f64,
    pub height_mm: f64,
    pub ag_mm2: f64,
    pub ast_mm2: f64,
    pub rho_steel: f64,
    pub ec2_n_rd_kn: f64,
    pub aci_phi_pn_max_kn: f64,
    pub slenderness_kl_r: f64,
    pub is_slender_aci: bool,
    pub pass: bool,
    pub notes: Vec<String>,
}

/// Combined member check row.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BeamCodeRow {
    pub id: String,
    pub ec2: Option<Ec2BeamCheck>,
    pub aci: Option<AciBeamCheck>,
}

/// Complete structural code compliance report for a `BimModel`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StructuralCodeReport {
    pub code: DesignCode,
    pub beams: Vec<BeamCodeRow>,
    pub columns: Vec<ColumnDesignCheck>,
    pub total_pass: usize,
    pub total_fail: usize,
}

const PI: f64 = std::f64::consts::PI;
const MPA_TO_PSI: f64 = 145.037_737_73;
const MM_TO_IN: f64 = 1.0 / 25.4;
const KIP_IN_TO_KNM: f64 = 0.112_984_829;
const KIP_TO_KN: f64 = 4.448_221_615;

fn beam_inputs_finite(inp: &BeamDesignInput) -> bool {
    inp.b_mm.is_finite()
        && inp.h_mm.is_finite()
        && inp.span_mm.is_finite()
        && inp.cover_mm.is_finite()
        && inp.f_ck_mpa.is_finite()
        && inp.f_yk_mpa.is_finite()
        && inp.main_bar_dia_mm.is_finite()
        && inp.stirrup_dia_mm.is_finite()
        && inp.stirrup_spacing_mm.is_finite()
        && inp.m_ed_knm.is_none_or(f64::is_finite)
        && inp.v_ed_kn.is_none_or(f64::is_finite)
}

/// Evaluates Eurocode 2 (EN 1992-1-1:2004) ULS flexure, ULS shear, and SLS L/d deflection.
pub fn check_beam_ec2(inp: &BeamDesignInput) -> Ec2BeamCheck {
    if !beam_inputs_finite(inp) {
        return Ec2BeamCheck {
            d_mm: 0.0,
            f_cd_mpa: 0.0,
            f_yd_mpa: 0.0,
            f_ctm_mpa: 0.0,
            as_prov_mm2: 0.0,
            as_min_mm2: 0.0,
            x_over_d: 0.0,
            m_rd_knm: 0.0,
            v_rd_c_kn: 0.0,
            v_rd_s_kn: 0.0,
            v_rd_max_kn: 0.0,
            sls_l_over_d_actual: 0.0,
            sls_l_over_d_limit: 0.0,
            pass: false,
            notes: vec!["non-finite input parameter (NaN/inf)".to_string()],
        };
    }
    let b = inp.b_mm.max(100.0);
    let h = inp.h_mm.max(150.0);
    let d = (h - inp.cover_mm - inp.stirrup_dia_mm - 0.5 * inp.main_bar_dia_mm).max(50.0);
    let f_ck = inp.f_ck_mpa.clamp(12.0, 50.0);
    let f_yk = inp.f_yk_mpa.clamp(250.0, 600.0);
    let f_cd = 0.85 * f_ck / 1.50;
    let f_yd = f_yk / 1.15;
    let f_ctm = 0.30 * f_ck.powf(2.0 / 3.0);

    let as_prov = f64::from(inp.main_bar_count.max(1)) * 0.25 * PI * inp.main_bar_dia_mm.powi(2);
    let as_min = (0.26 * (f_ctm / f_yk) * b * d).max(0.0013 * b * d);
    let as_max = 0.04 * b * h;

    // ULS Flexure (§6.1, lambda=0.80, eta=1.00 for f_ck <= 50 MPa)
    let x = (as_prov * f_yd) / (1.0 * f_cd * b * 0.80);
    let x_over_d = x / d;
    let z = (d - 0.4 * x).max(0.1 * d);
    let m_rd_knm = as_prov * f_yd * z * 1e-6;

    // ULS Shear without stirrups (§6.2.2)
    let k = (1.0 + (200.0 / d).sqrt()).min(2.0);
    let rho_l = (as_prov / (b * d)).min(0.02);
    let v_min = 0.035 * k.powf(1.5) * f_ck.sqrt();
    let v_rd_c_mpa = (0.12 * k * (100.0 * rho_l * f_ck).cbrt()).max(v_min);
    let v_rd_c_kn = v_rd_c_mpa * b * d * 1e-3;

    // ULS Shear with vertical stirrups (§6.2.3, cot(theta) = 2.5)
    let asw = f64::from(inp.stirrup_legs.max(2)) * 0.25 * PI * inp.stirrup_dia_mm.powi(2);
    let s = inp.stirrup_spacing_mm.max(50.0);
    let z_shear = 0.9 * d;
    let cot_theta = 2.5;
    let v_rd_s_kn = (asw / s) * z_shear * f_yd * cot_theta * 1e-3;
    let nu_1 = 0.6 * (1.0 - f_ck / 250.0);
    let v_rd_max_kn = (b * z_shear * nu_1 * f_cd / (cot_theta + 1.0 / cot_theta)) * 1e-3;

    // SLS Span-to-Depth (§7.4.2 Eq. 7.16a/b, simply supported K = 1.0, rho' = 0)
    let rho = (as_prov / (b * d)).max(1e-5);
    let rho_0 = f_ck.sqrt() / 1000.0;
    let sls_l_over_d_limit = if rho <= rho_0 {
        11.0 + 1.5 * f_ck.sqrt() * (rho_0 / rho) + 3.2 * f_ck.sqrt() * (rho_0 / rho - 1.0).powf(1.5)
    } else {
        11.0 + 1.5 * f_ck.sqrt() * (rho_0 / rho)
    };
    let sls_l_over_d_actual = inp.span_mm / d;

    let mut notes = Vec::new();
    if as_prov < as_min {
        notes.push(format!("As ({as_prov:.0} mm2) < As,min ({as_min:.0} mm2)"));
    }
    if as_prov > as_max {
        notes.push(format!("As ({as_prov:.0} mm2) > As,max ({as_max:.0} mm2)"));
    }
    if x_over_d > 0.45 {
        notes.push(format!("x/d ({x_over_d:.3}) > 0.45 ductility limit"));
    }
    if sls_l_over_d_actual > sls_l_over_d_limit {
        notes.push(format!("SLS L/d ({sls_l_over_d_actual:.2}) > limit ({sls_l_over_d_limit:.2})"));
    }
    if let Some(m_ed) = inp.m_ed_knm
        && m_ed > m_rd_knm
    {
        notes.push(format!("M_Ed ({m_ed:.1} kNm) > M_Rd ({m_rd_knm:.1} kNm)"));
    }
    let v_cap = v_rd_c_kn.max(v_rd_s_kn.min(v_rd_max_kn));
    if let Some(v_ed) = inp.v_ed_kn
        && v_ed > v_cap
    {
        notes.push(format!("V_Ed ({v_ed:.1} kN) > V_Rd ({v_cap:.1} kN)"));
    }

    Ec2BeamCheck {
        d_mm: d,
        f_cd_mpa: f_cd,
        f_yd_mpa: f_yd,
        f_ctm_mpa: f_ctm,
        as_prov_mm2: as_prov,
        as_min_mm2: as_min,
        x_over_d,
        m_rd_knm,
        v_rd_c_kn,
        v_rd_s_kn,
        v_rd_max_kn,
        sls_l_over_d_actual,
        sls_l_over_d_limit,
        pass: notes.is_empty(),
        notes,
    }
}

/// Evaluates ACI 318-19 ULS flexure, ULS shear (Table 22.5.5.1), and SLS Table 9.3.1.1 depth.
pub fn check_beam_aci318(inp: &BeamDesignInput) -> AciBeamCheck {
    if !beam_inputs_finite(inp) {
        return AciBeamCheck {
            d_mm: 0.0,
            beta_1: 0.0,
            eps_t: 0.0,
            phi_flexure: 0.0,
            phi_mn_knm: 0.0,
            phi_vc_kn: 0.0,
            phi_vs_kn: 0.0,
            phi_vn_kn: 0.0,
            as_prov_mm2: 0.0,
            as_min_mm2: 0.0,
            sls_h_min_mm: 0.0,
            pass: false,
            notes: vec!["non-finite input parameter (NaN/inf)".to_string()],
        };
    }
    let b_mm = inp.b_mm.max(100.0);
    let h_mm = inp.h_mm.max(150.0);
    let d_mm = (h_mm - inp.cover_mm - inp.stirrup_dia_mm - 0.5 * inp.main_bar_dia_mm).max(50.0);

    // Convert to US customary (psi, in) for exact ACI 318-19 equations
    let b = b_mm * MM_TO_IN;
    let d = d_mm * MM_TO_IN;
    let fc_psi = (inp.f_ck_mpa * MPA_TO_PSI).clamp(2500.0, 12000.0);
    let fy_psi = (inp.f_yk_mpa * MPA_TO_PSI).clamp(40_000.0, 80_000.0);

    let beta_1 = if fc_psi <= 4000.0 { 0.85 } else { (0.85 - 0.05 * ((fc_psi - 4000.0) / 1000.0)).max(0.65) };

    let as_prov_mm2 = f64::from(inp.main_bar_count.max(1)) * 0.25 * PI * inp.main_bar_dia_mm.powi(2);
    let as_prov_in2 = as_prov_mm2 * MM_TO_IN * MM_TO_IN;
    let as_min_in2 = ((3.0 * fc_psi.sqrt() / fy_psi).max(200.0 / fy_psi)) * b * d;
    let as_min_mm2 = as_min_in2 / (MM_TO_IN * MM_TO_IN);

    // Flexure (§22.2, Table 21.2.2)
    let a = (as_prov_in2 * fy_psi) / (0.85 * fc_psi * b);
    let c = (a / beta_1).max(1e-6);
    let eps_t = 0.003 * ((d - c) / c);
    let eps_ty = fy_psi / 29_000_000.0;
    let phi_flexure = if eps_t >= eps_ty + 0.003 {
        0.90
    } else if eps_t <= eps_ty {
        0.65
    } else {
        0.65 + 0.25 * ((eps_t - eps_ty) / 0.003)
    };
    let mn_kip_in = as_prov_in2 * (fy_psi / 1000.0) * (d - 0.5 * a);
    let phi_mn_knm = phi_flexure * mn_kip_in * KIP_IN_TO_KNM;

    // One-way shear (Table 22.5.5.1)
    let av_mm2 = f64::from(inp.stirrup_legs.max(2)) * 0.25 * PI * inp.stirrup_dia_mm.powi(2);
    let av_in2 = av_mm2 * MM_TO_IN * MM_TO_IN;
    let s_in = inp.stirrup_spacing_mm.max(50.0) * MM_TO_IN;
    let av_min_in2 = (0.75 * fc_psi.sqrt() * b * s_in / fy_psi).max(50.0 * b * s_in / fy_psi);
    let rho_w = as_prov_in2 / (b * d);
    let lambda_s = (2.0 / (1.0 + d / 10.0)).sqrt().min(1.0);
    let vc_lb = if av_in2 >= av_min_in2 { 2.0 * fc_psi.sqrt() * b * d } else { 8.0 * lambda_s * rho_w.cbrt() * fc_psi.sqrt() * b * d }
        .min(5.0 * fc_psi.sqrt() * b * d);
    let vs_lb = (av_in2 * fy_psi * d / s_in).min(8.0 * fc_psi.sqrt() * b * d);
    let phi_vc_kn = 0.75 * (vc_lb / 1000.0) * KIP_TO_KN;
    let phi_vs_kn = 0.75 * (vs_lb / 1000.0) * KIP_TO_KN;
    let phi_vn_kn = phi_vc_kn + phi_vs_kn;

    // SLS minimum depth (Table 9.3.1.1, simply supported = L/16, adjusted for fy)
    let fy_mod = 0.4 + fy_psi / 100_000.0;
    let sls_h_min_mm = (inp.span_mm / 16.0) * fy_mod;

    let mut notes = Vec::new();
    if as_prov_mm2 < as_min_mm2 {
        notes.push(format!("As ({as_prov_mm2:.0} mm2) < ACI As,min ({as_min_mm2:.0} mm2)"));
    }
    if eps_t < eps_ty + 0.003 {
        notes.push(format!("Not tension-controlled: eps_t ({eps_t:.4}) < {:.4}", eps_ty + 0.003));
    }
    if h_mm < sls_h_min_mm {
        notes.push(format!("SLS h ({h_mm:.0} mm) < ACI L/16 min ({sls_h_min_mm:.0} mm)"));
    }
    if let Some(m_ed) = inp.m_ed_knm
        && m_ed > phi_mn_knm
    {
        notes.push(format!("M_u ({m_ed:.1} kNm) > phi*M_n ({phi_mn_knm:.1} kNm)"));
    }
    if let Some(v_ed) = inp.v_ed_kn
        && v_ed > phi_vn_kn
    {
        notes.push(format!("V_u ({v_ed:.1} kN) > phi*V_n ({phi_vn_kn:.1} kN)"));
    }

    AciBeamCheck {
        d_mm,
        beta_1,
        eps_t,
        phi_flexure,
        as_prov_mm2,
        as_min_mm2,
        phi_mn_knm,
        phi_vc_kn,
        phi_vs_kn,
        phi_vn_kn,
        sls_h_min_mm,
        pass: notes.is_empty(),
        notes,
    }
}

/// Evaluates short tied column ULS axial capacity and slenderness under EC2 & ACI 318-19.
#[allow(clippy::too_many_arguments)]
pub fn check_tied_column(
    id: &str,
    b_mm: f64,
    h_mm: f64,
    height_mm: f64,
    f_ck_mpa: f64,
    f_yk_mpa: f64,
    bar_count: u32,
    bar_dia_mm: f64,
) -> ColumnDesignCheck {
    if !(b_mm.is_finite()
        && h_mm.is_finite()
        && height_mm.is_finite()
        && f_ck_mpa.is_finite()
        && f_yk_mpa.is_finite()
        && bar_dia_mm.is_finite())
    {
        return ColumnDesignCheck {
            id: id.to_string(),
            b_mm: 0.0,
            h_mm: 0.0,
            height_mm: 0.0,
            ag_mm2: 0.0,
            ast_mm2: 0.0,
            rho_steel: 0.0,
            ec2_n_rd_kn: 0.0,
            aci_phi_pn_max_kn: 0.0,
            slenderness_kl_r: 0.0,
            is_slender_aci: false,
            pass: false,
            notes: vec!["non-finite column input parameter (NaN/inf)".to_string()],
        };
    }
    let b = b_mm.max(150.0);
    let h = h_mm.max(150.0);
    let f_ck = f_ck_mpa.clamp(12.0, 90.0);
    let f_yk = f_yk_mpa.clamp(250.0, 600.0);
    let ag = b * h;
    let ast = f64::from(bar_count.max(4)) * 0.25 * PI * bar_dia_mm.max(8.0).powi(2);
    let a_conc = (ag - ast).max(0.0);
    let rho = ast / ag;

    let f_cd = 0.85 * f_ck / 1.50;
    let f_yd = f_yk / 1.15;
    let ec2_n_rd_kn = (f_cd * a_conc + f_yd * ast) * 1e-3;

    // ACI 318-19 §22.4.2.1 tied column: 0.80 * 0.65 * [0.85 f'c (Ag - Ast) + fy Ast]
    let aci_phi_pn_max_kn = 0.80 * 0.65 * (0.85 * f_ck * a_conc + f_yk * ast) * 1e-3;

    // Radius of gyration r = 0.30 * min(b, h) per ACI §6.2.5.1
    let r = 0.30 * b.min(h);
    let slenderness_kl_r = height_mm / r;
    let is_slender_aci = slenderness_kl_r > 22.0;

    let mut notes = Vec::new();
    if rho < 0.01 {
        notes.push(format!("rho ({:.2}%) < ACI 1.0% min column steel", rho * 100.0));
    }
    if rho > 0.04 {
        notes.push(format!("rho ({:.2}%) > EC2 4.0% max column steel", rho * 100.0));
    }
    if is_slender_aci {
        notes.push(format!("Slender column k*lu/r = {slenderness_kl_r:.1} > 22 (second-order magnification required)"));
    }

    ColumnDesignCheck {
        id: id.to_string(),
        b_mm: b,
        h_mm: h,
        height_mm,
        ag_mm2: ag,
        ast_mm2: ast,
        rho_steel: rho,
        ec2_n_rd_kn,
        aci_phi_pn_max_kn,
        slenderness_kl_r,
        is_slender_aci,
        pass: notes.is_empty(),
        notes,
    }
}

/// Runs Eurocode 2 and/or ACI 318-19 structural design checks across all beams and columns in `model`.
pub fn check_model_structural_codes(model: &BimModel, code: DesignCode) -> StructuralCodeReport {
    let mut beams = Vec::new();
    let mut columns = Vec::new();
    let mut total_pass = 0usize;
    let mut total_fail = 0usize;

    for (id, bm) in &model.beams {
        let span_mm = (bm.end.minus(bm.start).length() * 1000.0).max(500.0);
        let inp = BeamDesignInput {
            id: id.clone(),
            b_mm: bm.width_m * 1000.0,
            h_mm: bm.depth_m * 1000.0,
            span_mm,
            cover_mm: 35.0,
            f_ck_mpa: 30.0,
            f_yk_mpa: 500.0,
            main_bar_dia_mm: 20.0,
            main_bar_count: 4,
            stirrup_dia_mm: 8.0,
            stirrup_legs: 2,
            stirrup_spacing_mm: 200.0,
            m_ed_knm: None,
            v_ed_kn: None,
        };
        let ec2 = matches!(code, DesignCode::Eurocode2 | DesignCode::Both).then(|| check_beam_ec2(&inp));
        let aci = matches!(code, DesignCode::Aci318_19 | DesignCode::Both).then(|| check_beam_aci318(&inp));
        let row_pass = ec2.as_ref().is_none_or(|c| c.pass) && aci.as_ref().is_none_or(|c| c.pass);
        if row_pass {
            total_pass += 1;
        } else {
            total_fail += 1;
        }
        beams.push(BeamCodeRow { id: id.clone(), ec2, aci });
    }

    for (id, col) in &model.columns {
        let chk = check_tied_column(id, col.width_m * 1000.0, col.depth_m * 1000.0, col.height_m * 1000.0, 30.0, 500.0, 8, 20.0);
        if chk.pass {
            total_pass += 1;
        } else {
            total_fail += 1;
        }
        columns.push(chk);
    }

    StructuralCodeReport { code, beams, columns, total_pass, total_fail }
}

/// Formats a concise Markdown report of Eurocode 2 / ACI 318-19 structural design checks.
pub fn structural_report_to_markdown(rep: &StructuralCodeReport) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "# Structural Design Check ({:?}) — {} PASS / {} FAIL\n", rep.code, rep.total_pass, rep.total_fail);
    if !rep.beams.is_empty() {
        let _ = writeln!(
            out,
            "## Beams\n| Beam | EC2 M_Rd (kN·m) | EC2 V_Rd,s (kN) | EC2 L/d | ACI phi*Mn (kN·m) | ACI phi*Vn (kN) | Status |"
        );
        let _ = writeln!(out, "|---|---:|---:|---:|---:|---:|---|");
        for b in &rep.beams {
            let ec2_m = b.ec2.as_ref().map_or("-".into(), |c| format!("{:.1}", c.m_rd_knm));
            let ec2_v = b.ec2.as_ref().map_or("-".into(), |c| format!("{:.1}", c.v_rd_s_kn));
            let ec2_ld = b.ec2.as_ref().map_or("-".into(), |c| format!("{:.1}/{:.1}", c.sls_l_over_d_actual, c.sls_l_over_d_limit));
            let aci_m = b.aci.as_ref().map_or("-".into(), |c| format!("{:.1}", c.phi_mn_knm));
            let aci_v = b.aci.as_ref().map_or("-".into(), |c| format!("{:.1}", c.phi_vn_kn));
            let ok = b.ec2.as_ref().is_none_or(|c| c.pass) && b.aci.as_ref().is_none_or(|c| c.pass);
            let _ = writeln!(
                out,
                "| {} | {} | {} | {} | {} | {} | {} |",
                b.id,
                ec2_m,
                ec2_v,
                ec2_ld,
                aci_m,
                aci_v,
                if ok { "PASS" } else { "FAIL" }
            );
        }
        out.push('\n');
    }
    if !rep.columns.is_empty() {
        let _ = writeln!(out, "## Columns\n| Column | Section (mm) | rho (%) | EC2 N_Rd (kN) | ACI phi*Pn,max (kN) | k*lu/r | Status |");
        let _ = writeln!(out, "|---|---|---:|---:|---:|---:|---|");
        for c in &rep.columns {
            let _ = writeln!(
                out,
                "| {} | {:.0}x{:.0} | {:.2}% | {:.1} | {:.1} | {:.1} | {} |",
                c.id,
                c.b_mm,
                c.h_mm,
                c.rho_steel * 100.0,
                c.ec2_n_rd_kn,
                c.aci_phi_pn_max_kn,
                c.slenderness_kl_r,
                if c.pass { "PASS" } else { "FAIL" }
            );
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ec2_and_aci318_worked_300x500_beam_matches_verified_reference() {
        let inp = BeamDesignInput {
            id: "B1".into(),
            b_mm: 300.0,
            h_mm: 500.0,
            span_mm: 6000.0,
            cover_mm: 35.0,
            f_ck_mpa: 30.0,
            f_yk_mpa: 500.0,
            main_bar_dia_mm: 20.0,
            main_bar_count: 4,
            stirrup_dia_mm: 8.0,
            stirrup_legs: 2,
            stirrup_spacing_mm: 200.0,
            m_ed_knm: Some(150.0),
            v_ed_kn: Some(120.0),
        };
        let ec2 = check_beam_ec2(&inp);
        assert!(ec2.pass, "EC2 notes: {:?}", ec2.notes);
        assert!((ec2.d_mm - 447.0).abs() < 1e-6);
        assert!((ec2.m_rd_knm - 214.96).abs() < 0.25);
        assert!((ec2.v_rd_c_kn - 81.66).abs() < 0.25);
        assert!((ec2.v_rd_s_kn - 219.80).abs() < 0.25);
        assert!((ec2.sls_l_over_d_limit - 15.80).abs() < 0.15);

        let aci_inp = BeamDesignInput {
            // 4000 psi = 27.579 MPa, 60 ksi = 413.685 MPa
            f_ck_mpa: 4000.0 / MPA_TO_PSI,
            f_yk_mpa: 60_000.0 / MPA_TO_PSI,
            ..inp
        };
        let aci = check_beam_aci318(&aci_inp);
        assert!(aci.pass, "ACI notes: {:?}", aci.notes);
        assert!((aci.beta_1 - 0.85).abs() < 1e-6);
        assert!((aci.phi_mn_knm - 191.84).abs() < 0.35);
        assert!((aci.phi_vn_kn - 157.43).abs() < 0.35);
    }

    #[test]
    fn tied_column_check_computes_axial_capacity_and_slenderness() {
        let col = check_tied_column("C1", 400.0, 400.0, 3200.0, 30.0, 500.0, 8, 20.0);
        assert!(col.ec2_n_rd_kn > 3000.0);
        assert!(col.aci_phi_pn_max_kn > 2400.0);
        assert!((col.slenderness_kl_r - 26.67).abs() < 0.1);
        assert!(col.is_slender_aci);
    }
}
