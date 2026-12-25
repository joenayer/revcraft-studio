//! Wave 2 110% Revit-surpassing domain analytics:
//! - ISO 6946 compound assembly thermal solver (R-value / U-value)
//! - ASHRAE / Darcy-Weisbach MEP velocity & pressure-drop sizing
//! - Deterministic IBC 2024 & ADA 2010 building code compliance engine (with SARIF 2.1.0 export)
//! - CSI MasterFormat Quantity Takeoff (QTO) & AACE Class 5 cost estimator

use super::{BimModel, CompoundAssembly};
use crate::geom::Vec2;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt::Write as _;

/// Heat-flow direction for ISO 6946 surface resistances.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HeatFlowDirection {
    Horizontal,
    Upward,
    Downward,
}

/// ISO 6946 thermal report for a compound assembly.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ThermalReport {
    pub assembly_name: String,
    pub total_thickness_m: f64,
    pub r_si_m2kw: f64,
    pub r_se_m2kw: f64,
    pub r_total_m2kw: f64,
    pub u_value_w_m2k: f64,
    pub r_total_ip: f64,
}

/// Computes ISO 6946 R-value and U-value for a `CompoundAssembly`.
pub fn compute_thermal_properties(assembly: &CompoundAssembly, dir: HeatFlowDirection) -> ThermalReport {
    let (r_si, r_se) = match dir {
        HeatFlowDirection::Horizontal => (0.13, 0.04),
        HeatFlowDirection::Upward => (0.10, 0.04),
        HeatFlowDirection::Downward => (0.17, 0.04),
    };
    let r_layers: f64 = assembly.layers.iter().map(|l| l.r_value.max(0.0)).sum();
    let r_total = r_si + r_layers + r_se;
    let u_val = if r_total > 1e-9 { 1.0 / r_total } else { 0.0 };
    ThermalReport {
        assembly_name: assembly.name.clone(),
        total_thickness_m: assembly.total_thickness(),
        r_si_m2kw: r_si,
        r_se_m2kw: r_se,
        r_total_m2kw: r_total,
        u_value_w_m2k: u_val,
        r_total_ip: r_total * 5.678_263,
    }
}

/// Cross-section for ASHRAE / Darcy-Weisbach MEP sizing.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum MepSection {
    Round { diameter_m: f64 },
    Rectangular { width_m: f64, height_m: f64 },
}

/// Darcy-Weisbach / ASHRAE hydraulic sizing result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MepSizingReport {
    pub hydraulic_diameter_m: f64,
    pub equivalent_diameter_m: f64,
    pub velocity_m_s: f64,
    pub reynolds: f64,
    pub friction_factor: f64,
    pub pressure_drop_pa_per_m: f64,
    pub velocity_ok: bool,
    pub friction_ok: bool,
}

/// Evaluates velocity, Reynolds number, Darcy friction factor (laminar / transitional / Swamee-Jain),
/// and friction loss (`Pa/m`) for an air duct or water pipe.
pub fn size_mep_segment(
    section: MepSection,
    flow_m3_s: f64,
    is_water: bool,
    roughness_m: f64,
    max_velocity_m_s: f64,
    max_dp_pa_per_m: f64,
) -> MepSizingReport {
    let (area, dh, de) = match section {
        MepSection::Round { diameter_m } => {
            let d = diameter_m.max(1e-4);
            (std::f64::consts::PI * 0.25 * d * d, d, d)
        }
        MepSection::Rectangular { width_m, height_m } => {
            let a = width_m.max(1e-4);
            let b = height_m.max(1e-4);
            let dh = 2.0 * a * b / (a + b);
            let de = 1.30 * (a * b).powf(0.625) / (a + b).powf(0.25);
            (a * b, dh, de)
        }
    };
    let (rho, mu) = if is_water { (998.2, 1.002e-3) } else { (1.204, 1.825e-5) };
    if flow_m3_s.abs() <= 1e-12 {
        return MepSizingReport {
            hydraulic_diameter_m: dh,
            equivalent_diameter_m: de,
            velocity_m_s: 0.0,
            reynolds: 0.0,
            friction_factor: 0.0,
            pressure_drop_pa_per_m: 0.0,
            velocity_ok: true,
            friction_ok: true,
        };
    }
    let v = flow_m3_s.abs() / area;
    let re = rho * v * dh / mu;
    let roughness_m = roughness_m.max(0.0);
    let swamee_jain = |r: f64| {
        let term = (roughness_m / (3.7 * dh)) + (5.74 / r.powf(0.9));
        let log_t = term.max(1e-15).log10();
        0.25 / (log_t * log_t)
    };
    let f = if re < 2300.0 {
        64.0 / re.max(1e-6)
    } else if re >= 4000.0 {
        swamee_jain(re)
    } else {
        let f_lam = 64.0 / 2300.0;
        let f_turb = swamee_jain(4000.0);
        let alpha = (re - 2300.0) / 1700.0;
        f_lam + alpha * (f_turb - f_lam)
    };
    let dp_per_m = f * (rho * v * v) / (2.0 * dh);
    MepSizingReport {
        hydraulic_diameter_m: dh,
        equivalent_diameter_m: de,
        velocity_m_s: v,
        reynolds: re,
        friction_factor: f,
        pressure_drop_pa_per_m: dp_per_m,
        velocity_ok: v <= max_velocity_m_s,
        friction_ok: dp_per_m <= max_dp_pa_per_m,
    }
}

/// Building code finding severity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CodeSeverity {
    Error,
    Warning,
    Info,
}

/// Single deterministic IBC 2024 / ADA 2010 building code finding.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CodeFinding {
    pub rule_id: String,
    pub code_ref: String,
    pub severity: CodeSeverity,
    pub passed: bool,
    pub element: String,
    pub measured: f64,
    pub limit: f64,
    pub unit: String,
    pub message: String,
}

/// Full building code compliance report.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CodeComplianceReport {
    pub project: String,
    pub code_profile: String,
    pub passed_count: usize,
    pub failed_errors: usize,
    pub warnings: usize,
    pub findings: Vec<CodeFinding>,
}

/// Runs deterministic IBC 2024 & ADA 2010 code compliance checks against a `BimModel`.
pub fn check_building_code(model: &BimModel, strict_metric_815mm: bool) -> CodeComplianceReport {
    let mut findings = Vec::new();
    let min_door_w = if strict_metric_815mm { 0.815 } else { 0.813 };

    // 1. DOOR-CW-01 & DOOR-HT-01 (IBC 2024 §1010.1.1 / ADA 2010 §404.2.3)
    for d in model.doors.values() {
        let w_ok = d.width_m >= min_door_w - 1e-6;
        findings.push(CodeFinding {
            rule_id: "DOOR-CW-01".to_string(),
            code_ref: "IBC 2024 §1010.1.1 / ADA §404.2.3".to_string(),
            severity: CodeSeverity::Error,
            passed: w_ok,
            element: d.name.clone(),
            measured: d.width_m * 1000.0,
            limit: min_door_w * 1000.0,
            unit: "mm".to_string(),
            message: if w_ok {
                format!("door clear width {:.0}mm meets minimum", d.width_m * 1000.0)
            } else {
                format!("door clear width {:.0}mm < minimum {:.0}mm", d.width_m * 1000.0, min_door_w * 1000.0)
            },
        });

        let h_ok = d.height_m >= 2.032 - 1e-6;
        findings.push(CodeFinding {
            rule_id: "DOOR-HT-01".to_string(),
            code_ref: "IBC 2024 §1010.1.1".to_string(),
            severity: CodeSeverity::Error,
            passed: h_ok,
            element: d.name.clone(),
            measured: d.height_m * 1000.0,
            limit: 2032.0,
            unit: "mm".to_string(),
            message: if h_ok {
                format!("door clear height {:.0}mm meets minimum", d.height_m * 1000.0)
            } else {
                format!("door clear height {:.0}mm < minimum 2032mm (80 in)", d.height_m * 1000.0)
            },
        });
    }

    // 2. STAIR-R-01, STAIR-T-01, STAIR-W-01, STAIR-COMF-01 (IBC 2024 §1011)
    for st in model.stairs.values() {
        let z0 = model.level_elevation(&st.base_level).unwrap_or(0.0);
        let z1 = model.level_elevation(&st.top_level).unwrap_or(z0 + 3.0);
        let risers = st.risers.max(1) as f64;
        let riser_mm = ((z1 - z0).abs() / risers) * 1000.0;
        let tread_mm = (st.start.distance(st.end) / risers) * 1000.0;
        let width_mm = st.width_m * 1000.0;
        let blondel = 2.0 * riser_mm + tread_mm;

        let r_ok = (102.0..=178.0).contains(&riser_mm);
        findings.push(CodeFinding {
            rule_id: "STAIR-R-01".to_string(),
            code_ref: "IBC 2024 §1011.5.2".to_string(),
            severity: CodeSeverity::Error,
            passed: r_ok,
            element: st.name.clone(),
            measured: riser_mm,
            limit: 178.0,
            unit: "mm".to_string(),
            message: if r_ok {
                format!("stair riser {riser_mm:.1}mm within 102–178mm")
            } else {
                format!("stair riser {riser_mm:.1}mm outside 102–178mm")
            },
        });

        let t_ok = tread_mm >= 279.0 - 0.5;
        findings.push(CodeFinding {
            rule_id: "STAIR-T-01".to_string(),
            code_ref: "IBC 2024 §1011.5.2".to_string(),
            severity: CodeSeverity::Error,
            passed: t_ok,
            element: st.name.clone(),
            measured: tread_mm,
            limit: 279.0,
            unit: "mm".to_string(),
            message: if t_ok {
                format!("stair tread {tread_mm:.1}mm >= 279mm")
            } else {
                format!("stair tread {tread_mm:.1}mm < 279mm (11 in)")
            },
        });

        let w_ok = width_mm >= 1118.0 - 0.5;
        findings.push(CodeFinding {
            rule_id: "STAIR-W-01".to_string(),
            code_ref: "IBC 2024 §1011.2".to_string(),
            severity: CodeSeverity::Error,
            passed: w_ok,
            element: st.name.clone(),
            measured: width_mm,
            limit: 1118.0,
            unit: "mm".to_string(),
            message: if w_ok {
                format!("stair width {width_mm:.0}mm >= 1118mm")
            } else {
                format!("stair width {width_mm:.0}mm < 1118mm (44 in)")
            },
        });

        let comf_ok = (600.0..=650.0).contains(&blondel);
        findings.push(CodeFinding {
            rule_id: "STAIR-COMF-01".to_string(),
            code_ref: "Ergonomic Heuristic (2R+T)".to_string(),
            severity: CodeSeverity::Warning,
            passed: comf_ok,
            element: st.name.clone(),
            measured: blondel,
            limit: 630.0,
            unit: "mm".to_string(),
            message: if comf_ok {
                format!("2R+T = {blondel:.1}mm within 600–650mm comfort range")
            } else {
                format!("2R+T = {blondel:.1}mm outside 600–650mm comfort range")
            },
        });
    }

    // 3. ROOM-AREA-01, ROOM-CH-01, ADA-TURN-01 (IBC 2024 §1208 & ADA 2010 §304.3.1)
    for rm in model.rooms.values() {
        let area = rm.area_m2();
        let area_ok = area >= 6.5 - 1e-4;
        findings.push(CodeFinding {
            rule_id: "ROOM-AREA-01".to_string(),
            code_ref: "IBC 2024 §1208.4".to_string(),
            severity: CodeSeverity::Error,
            passed: area_ok,
            element: rm.name.clone(),
            measured: area,
            limit: 6.5,
            unit: "m2".to_string(),
            message: if area_ok {
                format!("room area {area:.2} m2 >= 6.5 m2")
            } else {
                format!("room area {area:.2} m2 < 6.5 m2 (70 sq ft)")
            },
        });

        let ch_mm = rm.height_m * 1000.0;
        let ch_ok = ch_mm >= 2286.0 - 0.5;
        findings.push(CodeFinding {
            rule_id: "ROOM-CH-01".to_string(),
            code_ref: "IBC 2024 §1208.2".to_string(),
            severity: CodeSeverity::Error,
            passed: ch_ok,
            element: rm.name.clone(),
            measured: ch_mm,
            limit: 2286.0,
            unit: "mm".to_string(),
            message: if ch_ok {
                format!("ceiling height {ch_mm:.0}mm >= 2286mm")
            } else {
                format!("ceiling height {ch_mm:.0}mm < 2286mm (7 ft 6 in)")
            },
        });

        let inscribed_dia_mm = approx_inscribed_diameter_m(&rm.boundary) * 1000.0;
        let ada_ok = inscribed_dia_mm >= 1525.0 - 1.0;
        findings.push(CodeFinding {
            rule_id: "ADA-TURN-01".to_string(),
            code_ref: "ADA 2010 §304.3.1".to_string(),
            severity: CodeSeverity::Error,
            passed: ada_ok,
            element: rm.name.clone(),
            measured: inscribed_dia_mm,
            limit: 1525.0,
            unit: "mm".to_string(),
            message: if ada_ok {
                format!("turning clearance Ø{inscribed_dia_mm:.0}mm >= 1525mm")
            } else {
                format!("turning clearance Ø{inscribed_dia_mm:.0}mm < 1525mm (60 in)")
            },
        });
    }

    // 4. STRUCT-SD-01 (ACI 318-19 Table 9.3.1.1 / Steel span-to-depth sanity)
    for bm in model.beams.values() {
        let span = bm.start.distance(bm.end);
        let depth = bm.depth_m.max(1e-4);
        let ratio = span / depth;
        let is_steel = bm.material.to_ascii_lowercase().contains("steel") || bm.profile.to_ascii_uppercase().starts_with('W');
        let limit = if is_steel { 20.0 } else { 16.0 };
        let ok = ratio <= limit;
        findings.push(CodeFinding {
            rule_id: "STRUCT-SD-01".to_string(),
            code_ref: "ACI 318-19 Table 9.3.1.1 / AISC L/d".to_string(),
            severity: CodeSeverity::Warning,
            passed: ok,
            element: bm.name.clone(),
            measured: ratio,
            limit,
            unit: "L/d".to_string(),
            message: if ok {
                format!("beam L/d = {ratio:.1} <= {limit:.0}")
            } else {
                format!("beam L/d = {ratio:.1} > {limit:.0} (deflection check required)")
            },
        });
    }

    let passed_count = findings.iter().filter(|f| f.passed).count();
    let failed_errors = findings.iter().filter(|f| !f.passed && f.severity == CodeSeverity::Error).count();
    let warnings = findings.iter().filter(|f| !f.passed && f.severity == CodeSeverity::Warning).count();

    CodeComplianceReport {
        project: model.project_name.clone(),
        code_profile: "IBC-2024+ADA-2010".to_string(),
        passed_count,
        failed_errors,
        warnings,
        findings,
    }
}

/// Approximates the maximum inscribed circle diameter of a convex/simple room polygon
/// via centroid-to-edge minimum distance (`2 * min_edge_dist`).
fn approx_inscribed_diameter_m(poly: &[Vec2]) -> f64 {
    if poly.len() < 3 {
        return 0.0;
    }
    let n = poly.len() as f64;
    let c = poly.iter().fold(Vec2::ZERO, |acc, &p| acc.plus(p)).scale(1.0 / n);
    let mut min_dist = f64::INFINITY;
    for i in 0..poly.len() {
        let a = poly[i];
        let b = poly[(i + 1) % poly.len()];
        let ab = b.minus(a);
        let len = ab.length();
        if len > 1e-9 {
            let d = (c.minus(a).cross(ab)).abs() / len;
            min_dist = min_dist.min(d);
        }
    }
    if min_dist.is_finite() { min_dist * 2.0 } else { 0.0 }
}

/// Formats a `CodeComplianceReport` as GitHub Code Scanning SARIF 2.1.0 JSON.
pub fn code_report_to_sarif(report: &CodeComplianceReport) -> serde_json::Value {
    let results: Vec<serde_json::Value> = report
        .findings
        .iter()
        .filter(|f| !f.passed)
        .map(|f| {
            let level = match f.severity {
                CodeSeverity::Error => "error",
                CodeSeverity::Warning => "warning",
                CodeSeverity::Info => "note",
            };
            serde_json::json!({
                "ruleId": f.rule_id,
                "level": level,
                "message": { "text": format!("[{}] {}: {}", f.code_ref, f.element, f.message) },
                "properties": {
                    "element": f.element,
                    "measured": f.measured,
                    "limit": f.limit,
                    "unit": f.unit
                }
            })
        })
        .collect();
    serde_json::json!({
        "$schema": "https://json.schemastore.org/sarif-2.1.0.json",
        "version": "2.1.0",
        "runs": [{
            "tool": {
                "driver": {
                    "name": "RevCraft Code Compliance",
                    "informationUri": "https://github.com/joenayer/revcraft",
                    "semanticVersion": env!("CARGO_PKG_VERSION")
                }
            },
            "results": results
        }]
    })
}

/// Single line item in a CSI MasterFormat QTO rollup.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QtoLineItem {
    pub csi_division: String,
    pub csi_name: String,
    pub description: String,
    pub element_count: usize,
    pub quantity: f64,
    pub unit: String,
    pub unit_cost_usd: f64,
    pub extended_cost_usd: f64,
}

/// CSI MasterFormat Quantity Takeoff & AACE Class 5 Cost Estimate.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QtoReport {
    pub project: String,
    pub cci: f64,
    pub currency: String,
    pub rate_card_note: String,
    pub items: Vec<QtoLineItem>,
    pub direct_total_usd: f64,
    pub band_low_85pct_usd: f64,
    pub band_high_125pct_usd: f64,
}

/// Computes a deterministic CSI MasterFormat QTO & cost estimate across Divisions 03–23.
pub fn compute_qto(model: &BimModel, cci: f64) -> QtoReport {
    let cci = if cci.is_finite() && cci > 0.0 { cci } else { 1.0 };
    let mut items = Vec::new();

    // Div 03 Concrete: Floors + Foundations + Concrete Columns/Beams
    let mut conc_m3 = 0.0;
    let mut conc_cnt = 0usize;
    for fl in model.floors.values() {
        conc_m3 += fl.volume_m3();
        conc_cnt += 1;
    }
    for fd in model.foundations.values() {
        conc_m3 += fd.width_m * fd.length_m * fd.depth_m;
        conc_cnt += 1;
    }
    for col in model.columns.values() {
        if !col.material.to_ascii_lowercase().contains("steel") {
            let area = if col.circular { std::f64::consts::PI * 0.25 * col.width_m * col.width_m } else { col.width_m * col.depth_m };
            conc_m3 += area * col.height_m;
            conc_cnt += 1;
        }
    }
    if conc_cnt > 0 {
        let rate = 245.0 * cci;
        items.push(QtoLineItem {
            csi_division: "03".to_string(),
            csi_name: "Concrete".to_string(),
            description: "Cast-in-Place Slabs, Footings & RC Columns".to_string(),
            element_count: conc_cnt,
            quantity: conc_m3,
            unit: "m3".to_string(),
            unit_cost_usd: rate,
            extended_cost_usd: conc_m3 * rate,
        });
    }

    // Div 04 Masonry / Exterior Walls
    let mut wall_net_m2 = 0.0;
    let mut opening_deduct: BTreeMap<String, f64> = BTreeMap::new();
    for d in model.doors.values() {
        *opening_deduct.entry(d.host_wall.clone()).or_default() += d.width_m * d.height_m;
    }
    for win in model.windows.values() {
        *opening_deduct.entry(win.host_wall.clone()).or_default() += win.width_m * win.height_m;
    }
    for w in model.walls.values() {
        let ded = opening_deduct.get(&w.name).copied().unwrap_or(0.0);
        wall_net_m2 += (w.gross_area_m2() - ded).max(0.0);
    }
    if !model.walls.is_empty() {
        let rate = 185.0 * cci;
        items.push(QtoLineItem {
            csi_division: "04".to_string(),
            csi_name: "Masonry & Wall Assemblies".to_string(),
            description: "Net Wall Area (Openings Deducted)".to_string(),
            element_count: model.walls.len(),
            quantity: wall_net_m2,
            unit: "m2".to_string(),
            unit_cost_usd: rate,
            extended_cost_usd: wall_net_m2 * rate,
        });
    }

    // Div 05 Metals: Structural Steel Columns & Beams (metric tons)
    let mut steel_t = 0.0;
    let mut steel_cnt = 0usize;
    for col in model.columns.values() {
        if col.material.to_ascii_lowercase().contains("steel") {
            steel_t += col.width_m * col.depth_m * col.height_m * 0.25 * 7.85;
            steel_cnt += 1;
        }
    }
    for bm in model.beams.values() {
        let span = bm.start.distance(bm.end);
        steel_t += bm.width_m * bm.depth_m * span * 0.22 * 7.85;
        steel_cnt += 1;
    }
    if steel_cnt > 0 {
        let rate = 4200.0 * cci;
        items.push(QtoLineItem {
            csi_division: "05".to_string(),
            csi_name: "Metals".to_string(),
            description: "Structural Steel Columns & Framing".to_string(),
            element_count: steel_cnt,
            quantity: steel_t,
            unit: "t".to_string(),
            unit_cost_usd: rate,
            extended_cost_usd: steel_t * rate,
        });
    }

    // Div 08 Openings: Doors & Windows
    let open_cnt = model.doors.len() + model.windows.len();
    if open_cnt > 0 {
        let rate = 950.0 * cci;
        items.push(QtoLineItem {
            csi_division: "08".to_string(),
            csi_name: "Openings".to_string(),
            description: "Doors & Glazed Windows".to_string(),
            element_count: open_cnt,
            quantity: open_cnt as f64,
            unit: "EA".to_string(),
            unit_cost_usd: rate,
            extended_cost_usd: (open_cnt as f64) * rate,
        });
    }

    // Div 09 Finishes: Room floor & ceiling finishes (with 5% waste)
    let room_m2: f64 = model.rooms.values().map(|r| r.area_m2() * 1.05).sum();
    if !model.rooms.is_empty() {
        let rate = 78.0 * cci;
        items.push(QtoLineItem {
            csi_division: "09".to_string(),
            csi_name: "Finishes".to_string(),
            description: "Interior Floor & Ceiling Finishes (+5% waste)".to_string(),
            element_count: model.rooms.len(),
            quantity: room_m2,
            unit: "m2".to_string(),
            unit_cost_usd: rate,
            extended_cost_usd: room_m2 * rate,
        });
    }

    // Div 22 Plumbing: Pipes
    let pipe_m: f64 = model.pipes.values().map(|p| p.start.distance(p.end)).sum();
    if !model.pipes.is_empty() {
        let rate = 115.0 * cci;
        items.push(QtoLineItem {
            csi_division: "22".to_string(),
            csi_name: "Plumbing".to_string(),
            description: "Plumbing Piping Runs".to_string(),
            element_count: model.pipes.len(),
            quantity: pipe_m,
            unit: "m".to_string(),
            unit_cost_usd: rate,
            extended_cost_usd: pipe_m * rate,
        });
    }

    // Div 23 HVAC: Ducts
    let duct_m: f64 = model.ducts.values().map(|d| d.start.distance(d.end)).sum();
    if !model.ducts.is_empty() {
        let rate = 160.0 * cci;
        items.push(QtoLineItem {
            csi_division: "23".to_string(),
            csi_name: "HVAC".to_string(),
            description: "Sheet Metal Ductwork Runs".to_string(),
            element_count: model.ducts.len(),
            quantity: duct_m,
            unit: "m".to_string(),
            unit_cost_usd: rate,
            extended_cost_usd: duct_m * rate,
        });
    }

    let direct_total_usd: f64 = items.iter().map(|i| i.extended_cost_usd).sum();
    let direct_total_usd = if direct_total_usd.abs() < 1e-6 { 0.0 } else { direct_total_usd };
    let band_low = (direct_total_usd * 0.85).abs();
    let band_high = (direct_total_usd * 1.25).abs();
    QtoReport {
        project: model.project_name.clone(),
        cci,
        currency: "USD".to_string(),
        rate_card_note: "Illustrative baseline rates scaled by CCI; override with local rate card for bid pricing".to_string(),
        items,
        direct_total_usd,
        band_low_85pct_usd: band_low,
        band_high_125pct_usd: band_high,
    }
}

/// Renders a `QtoReport` as RFC 4180 CSV.
pub fn qto_to_csv(qto: &QtoReport) -> String {
    let mut out = String::from("CSI,Division,Description,Count,Quantity,Unit,UnitCostUSD,ExtendedCostUSD\n");
    for it in &qto.items {
        let _ = writeln!(
            out,
            "{},\"{}\",\"{}\",{},{:.2},{},{:.2},{:.2}",
            it.csi_division, it.csi_name, it.description, it.element_count, it.quantity, it.unit, it.unit_cost_usd, it.extended_cost_usd
        );
    }
    let _ = writeln!(
        out,
        "TOTAL,\"Direct Total\",\"AACE Class 5: {:.0}..{:.0}\",,,,{:.2},{:.2}",
        qto.band_low_85pct_usd, qto.band_high_125pct_usd, qto.cci, qto.direct_total_usd
    );
    out
}

/// Renders a `QtoReport` as a compact Markdown table.
pub fn qto_to_markdown(qto: &QtoReport) -> String {
    let mut out = format!(
        "## CSI MasterFormat QTO — {} (CCI {:.2}x)\n\n| CSI | Division | Qty | Unit | Est. Cost (USD) |\n| :--- | :--- | ---: | :--- | ---: |\n",
        qto.project, qto.cci
    );
    for it in &qto.items {
        let _ =
            writeln!(out, "| {} | {} | {:.2} | {} | ${:.0} |", it.csi_division, it.csi_name, it.quantity, it.unit, it.extended_cost_usd);
    }
    let _ = writeln!(
        out,
        "\n**Direct Total**: ${:.0} (AACE Class 5 Band: ${:.0} – ${:.0})",
        qto.direct_total_usd, qto.band_low_85pct_usd, qto.band_high_125pct_usd
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bim::{Category, CompoundLayer, Door, LayerFunction};

    #[test]
    fn iso_6946_thermal_calculation() {
        let asm = CompoundAssembly {
            name: "Ext_Wall".to_string(),
            category: Category::Walls,
            fire_rating: "2hr".to_string(),
            layers: vec![
                CompoundLayer {
                    function: LayerFunction::ThermalAir,
                    material: "Mineral Wool".to_string(),
                    thickness_m: 0.10,
                    r_value: 2.80,
                    unit_cost_per_m2: 35.0,
                },
                CompoundLayer {
                    function: LayerFunction::Structure,
                    material: "Concrete".to_string(),
                    thickness_m: 0.20,
                    r_value: 0.15,
                    unit_cost_per_m2: 95.0,
                },
            ],
        };
        let rep = compute_thermal_properties(&asm, HeatFlowDirection::Horizontal);
        assert!((rep.r_total_m2kw - 3.12).abs() < 1e-6);
        assert!((rep.u_value_w_m2k - (1.0 / 3.12)).abs() < 1e-6);
    }

    #[test]
    fn mep_darcy_weisbach_duct_sizing() {
        let rep = size_mep_segment(MepSection::Rectangular { width_m: 0.50, height_m: 0.30 }, 0.75, false, 0.00015, 8.0, 1.2);
        assert!((rep.velocity_m_s - 5.0).abs() < 1e-6);
        assert!(rep.velocity_ok);
        assert!(rep.pressure_drop_pa_per_m > 0.2 && rep.pressure_drop_pa_per_m < 1.5);
    }

    #[test]
    fn ibc_2024_catches_narrow_door_and_emits_sarif() {
        let mut model = BimModel::new("CodeTest");
        model.doors.insert(
            "D_Narrow".to_string(),
            Door {
                id: 1,
                name: "D_Narrow".to_string(),
                mark: "D1".to_string(),
                host_wall: "W1".to_string(),
                offset_along_wall_m: 1.0,
                width_m: 0.70,
                height_m: 1.95,
                sill_m: 0.0,
                swing_left: true,
                fire_rating: String::new(),
                family_type: "Single".to_string(),
                phase: "New".to_string(),
                params: BTreeMap::new(),
            },
        );
        let rep = check_building_code(&model, false);
        assert_eq!(rep.failed_errors, 2);
        let sarif = code_report_to_sarif(&rep);
        assert_eq!(sarif["version"], "2.1.0");
    }
}
