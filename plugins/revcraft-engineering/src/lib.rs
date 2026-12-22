//! RevCraft Studio WASM Plugin: wires RevCraft's core analytical solvers
//! (3D Direct-Stiffness FEA, BS 8666:2020 Bar Bending Schedule, EC2/ACI 318-19 Structural Code Check,
//! ISO 13790/52016 BEM + BRE Daylight, 4D/5D CPM/EVM, and MEP Hydraulics / ASHRAE Duct Sizing)
//! into BIMCraft via `bimcraft-plugin-sdk` without modifying upstream `crates/core`.

#![deny(unsafe_code)]

#[forbid(unsafe_code)]
pub mod adapter;
#[forbid(unsafe_code)]
pub mod materials;

use adapter::{AdapterSummary, build_bim_model, populate_mep_elements, populate_stairs};
use bimcraft_plugin_sdk::execute;
use materials::apply_material_properties;
use revcraft_bim::analysis::{
    CodeComplianceReport, CodeSeverity, HeatFlowDirection, MepSection, ThermalReport, check_building_code, code_report_to_sarif,
    compute_qto, compute_thermal_properties, qto_to_csv, qto_to_markdown, size_mep_segment,
};
use revcraft_bim::bbs::{RoundingMode, bbs_to_csv, bbs_to_markdown, generate_bbs_for_model};
use revcraft_bim::bem::{EnvelopePreset, analyze_model_bem, bem_report_to_markdown};
use revcraft_bim::formula::solve_formulas;
use revcraft_bim::mep_network::{
    DuctSizingOptions, MepAnalysisBundle, PipeSolveOptions, extract_duct_tree_from_model, extract_pipe_network_from_model,
    mep_report_to_markdown, size_ashrae_duct_tree, solve_pipe_network,
};
use revcraft_bim::schedule4d::{schedule_report_to_markdown, synthesize_schedule_from_model};
use revcraft_bim::structural_code::{
    BeamCodeRow, BeamDesignInput, DesignCode, StructuralCodeReport, check_beam_aci318, check_beam_ec2, check_tied_column,
    structural_report_to_markdown,
};
use revcraft_bim::{BimModel, Category, CompoundAssembly, CompoundLayer, LayerFunction};
use revcraft_formats::dxf::export_dxf;
use revcraft_formats::fea::{FeaLoadOptions, fea_report_to_markdown, solve_saf_fea};
use revcraft_formats::pdf::{SheetSize, export_sheet_pdf};
use revcraft_formats::saf::{extract_saf_model, saf_to_csv_bundle, saf_to_markdown};
use revcraft_formats::svg::{draw_floor_plan_svg, draw_hlr_section_svg};
use revcraft_geom::hlr::ViewPreset;
use revcraft_geom::{Aabb3, Obb3, Vec3, obb_sat_distance};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

fn fetch_category_if_present(counts: &Value, category: &str, limit: Option<usize>) -> Result<Vec<Value>, String> {
    let n = counts.get(category).and_then(Value::as_u64).unwrap_or(0);
    if n == 0 {
        return Ok(Vec::new());
    }
    let req = match limit {
        Some(lim) if (n as usize) > lim => json!({ "category": category, "limit": lim }),
        _ => json!({ "category": category }),
    };
    let mut resp = execute("elements", &req)?;
    Ok(resp.get_mut("elements").and_then(Value::as_array_mut).map(std::mem::take).unwrap_or_default())
}

/// Fetches only the minimal required BIMCraft categories (respecting wasmi's 20M fuel budget)
/// and converts them to a `revcraft_bim::BimModel`.
fn load_model_from_host(
    need_structural: bool,
    need_envelope: bool,
    include_floors: bool,
    room_limit: Option<usize>,
) -> Result<(BimModel, AdapterSummary, usize), String> {
    let (model, summary, host_room_count, _, _) =
        load_model_from_host_with_mep(need_structural, need_envelope, include_floors, room_limit, false, 250.0, 2.5)?;
    Ok((model, summary, host_room_count))
}

fn load_model_from_host_with_mep(
    need_structural: bool,
    need_envelope: bool,
    include_floors: bool,
    room_limit: Option<usize>,
    need_mep: bool,
    default_duct_airflow_lps: f64,
    default_pipe_flow_lps: f64,
) -> Result<(BimModel, AdapterSummary, usize, usize, usize), String> {
    let inspect = execute("inspect", &json!({ "brief": true }))?;
    let counts = inspect.get("counts").unwrap_or(&Value::Null);
    let host_room_count = counts.get("room").and_then(Value::as_u64).unwrap_or(0) as usize;

    // Fetch only required categories to stay within wasmi's 20M fuel budget on multi-story models.
    let levels = fetch_category_if_present(counts, "level", None)?;
    let walls = fetch_category_if_present(counts, "wall", None)?;
    let floors = if include_floors { fetch_category_if_present(counts, "floor", None)? } else { Vec::new() };
    let doors: Vec<Value> = Vec::new();
    let (windows, roofs, rooms) = if need_envelope {
        (
            fetch_category_if_present(counts, "window", None)?,
            fetch_category_if_present(counts, "roof", None)?,
            if room_limit == Some(0) { Vec::new() } else { fetch_category_if_present(counts, "room", room_limit)? },
        )
    } else {
        (Vec::new(), Vec::new(), Vec::new())
    };
    let (columns, beams, footings) = if need_structural {
        (
            fetch_category_if_present(counts, "column", None)?,
            fetch_category_if_present(counts, "beam", None)?,
            fetch_category_if_present(counts, "footing", None)?,
        )
    } else {
        (Vec::new(), Vec::new(), Vec::new())
    };
    let (ducts, pipes) = if need_mep {
        (fetch_category_if_present(counts, "duct", None)?, fetch_category_if_present(counts, "pipe", None)?)
    } else {
        (Vec::new(), Vec::new())
    };

    let (mut model, mut summary) =
        build_bim_model(&inspect, &levels, &walls, &doors, &windows, &floors, &roofs, &rooms, &columns, &beams, &footings, need_structural);

    let (ducts_defaulted, pipes_defaulted) = if need_mep {
        let (da, pa, dd, pd) =
            populate_mep_elements(&mut model, &inspect, &levels, &ducts, &pipes, default_duct_airflow_lps, default_pipe_flow_lps);
        summary.ducts = da;
        summary.pipes = pa;
        (dd, pd)
    } else {
        (0, 0)
    };

    Ok((model, summary, host_room_count, ducts_defaulted, pipes_defaulted))
}

fn parse_preset(params: &Value) -> EnvelopePreset {
    match params.get("preset").and_then(Value::as_str).unwrap_or("nycecc2020").to_ascii_lowercase().as_str() {
        "ashrae901" | "ashrae" => EnvelopePreset::Ashrae901Zone4A,
        _ => EnvelopePreset::Nycecc2020Zone4A,
    }
}

fn parse_non_neg_param(params: &Value, key: &str, default: f64) -> Result<f64, String> {
    match params.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(v) => match v.as_f64() {
            Some(x) if x.is_finite() && x >= 0.0 => Ok(x),
            _ => Err(format!("invalid parameter `{key}`: expected finite number >= 0")),
        },
    }
}

fn parse_pos_param(params: &Value, key: &str, default: f64) -> Result<f64, String> {
    match params.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(v) => match v.as_f64() {
            Some(x) if x.is_finite() && x > 0.0 => Ok(x),
            _ => Err(format!("invalid parameter `{key}`: expected finite number > 0")),
        },
    }
}

/// Resolves host material definitions supplied in `params["host_materials"]` or
/// `params["materials"]`. We intentionally avoid calling full `inspect {}` or
/// `assets {"kind": "materials"}` inside the WASM sandbox because their full-project
/// JSON payloads exceed wasmi's 20M fuel budget on multi-element models, and
/// `upstream/main`'s `assets` output does not yet carry `density` or `grade`.
fn extract_host_materials(params: &Value) -> Value {
    params.get("host_materials").or_else(|| params.get("materials")).cloned().unwrap_or(Value::Null)
}

#[inline(never)]
fn fea_check(params: &Value) -> Result<Value, String> {
    // Omit floor plate shell triangulation for 1D frame FEA so solves stay well inside wasmi's 20M fuel budget
    let (model, summary, _) = load_model_from_host(true, false, false, Some(0))?;
    let mut saf = extract_saf_model(&model, 0.05, "Fixed");
    let beam_udl = parse_non_neg_param(params, "beam_udl_kn_m", 25.0)?;
    let lateral_x = parse_non_neg_param(params, "lateral_x_kn", 25.0)?;
    let self_weight_factor = parse_non_neg_param(params, "self_weight_factor", 1.35)?;
    let host_materials = extract_host_materials(params);
    let mat_report = apply_material_properties(&mut saf, &host_materials, params, self_weight_factor);
    // Auto-disable iterative P-Delta on >14-node frames unless explicitly requested so wasmi stays well under 20M fuel
    let p_delta = params.get("p_delta").and_then(Value::as_bool).unwrap_or(saf.point_connections.len() <= 14);
    let modal_modes = params.get("modal_modes").and_then(Value::as_u64).map_or(0, |n| (n as usize).min(3));

    let opts = FeaLoadOptions {
        beam_udl_kn_m: beam_udl,
        self_weight_factor,
        slab_pressure_kpa: 0.0,
        nodal_loads: Vec::new(),
        p_delta,
        p_delta_max_iters: 6,
        modal_modes,
        lateral_x_kn: lateral_x,
        ..FeaLoadOptions::default()
    };

    let rep = solve_saf_fea(&saf, &opts).map_err(|e| format!("FEA solver failed: {e}"))?;
    let mut md = fea_report_to_markdown(&rep);
    md.push_str(&format!(
        "\n\n### Structural Materials & Self-Weight\n- **Unfactored 1D Self-Weight:** {:.2} kN\n- **Factored Self-Weight (×{:.2}):** {:.2} kN\n",
        mat_report.unfactored_self_weight_kn,
        mat_report.self_weight_factor,
        mat_report.factored_self_weight_kn,
    ));
    for m in &mat_report.materials_applied {
        md.push_str(&format!(
            "- **{}** (`{}`): grade `{}`, ρ = {:.1} kg/m³, E = {:.0} MPa, G = {:.0} MPa _(source: {})_\n",
            m.name, m.mat_type, m.grade, m.density_kg_m3, m.e_modulus_mpa, m.g_modulus_mpa, m.source
        ));
    }
    if !mat_report.unknown_grades.is_empty() {
        md.push_str(&format!(
            "- **Note:** Unrecognized structural grades preserved verbatim with default stiffness: `{}`\n",
            mat_report.unknown_grades.join("`, `")
        ));
    }

    let fundamental_hz = rep.modes.first().map(|m| m.freq_hz);
    let max_drift_ratio = rep.story_drifts.iter().map(|s| s.drift_ratio).fold(0.0_f64, f64::max);
    let drift_pass = rep.story_drifts.iter().all(|s| s.drift_ratio <= s.allowable_ratio);

    Ok(json!({
        "solver": "revcraft_3d_fea",
        "project": model.project_name,
        "structural_mode": summary.structural_mode,
        "nodes": rep.node_count,
        "members": rep.members.len(),
        "supports": rep.reactions.len(),
        "max_displacement_mm": (rep.max_displacement_mm * 1000.0).round() / 1000.0,
        "fundamental_freq_hz": fundamental_hz.map(|f| (f * 1000.0).round() / 1000.0),
        "max_story_drift_ratio": (max_drift_ratio * 100_000.0).round() / 100_000.0,
        "story_drift_pass": drift_pass,
        "p_delta": rep.p_delta,
        "unfactored_self_weight_kn": mat_report.unfactored_self_weight_kn,
        "factored_self_weight_kn": mat_report.factored_self_weight_kn,
        "materials_applied": mat_report.materials_applied,
        "unknown_grades": mat_report.unknown_grades,
        "report": {
            "text": md,
            "format": "markdown"
        }
    }))
}

#[inline(never)]
fn bem_daylight(params: &Value) -> Result<Value, String> {
    let (model, summary, _) = load_model_from_host(false, true, true, None)?;
    let preset = parse_preset(params);
    let rep = analyze_model_bem(&model, preset);
    let md = bem_report_to_markdown(&rep);

    Ok(json!({
        "solver": "revcraft_iso13790_bem_daylight",
        "project": model.project_name,
        "preset": format!("{:?}", preset),
        "elements_mapped": {
            "walls": summary.walls,
            "windows": summary.windows,
            "floors": summary.floors,
            "roofs": summary.roofs,
            "rooms": summary.rooms
        },
        "annual_heating_kwh": (rep.annual_heating_nd_kwh * 10.0).round() / 10.0,
        "annual_cooling_kwh": (rep.annual_cooling_nd_kwh * 10.0).round() / 10.0,
        "site_eui_kwh_m2_yr": (rep.site_eui_kwh_m2_yr * 100.0).round() / 100.0,
        "site_eui_kbtu_ft2_yr": (rep.site_eui_kbtu_ft2_yr * 100.0).round() / 100.0,
        "envelope_all_pass": rep.envelope.all_pass,
        "wwr_pct": (rep.envelope.wwr_pct * 100.0).round() / 100.0,
        "daylight_rooms": rep.daylight_rooms.len(),
        "report": {
            "text": md,
            "format": "markdown"
        }
    }))
}

#[inline(never)]
fn schedule_4d5d(params: &Value) -> Result<Value, String> {
    let (model, summary, _) = load_model_from_host(true, true, true, Some(0))?;
    let cci = parse_pos_param(params, "cci", 1.0)?;
    let rep = synthesize_schedule_from_model(&model, cci).map_err(|e| format!("4D/5D CPM synthesis failed: {e}"))?;
    let md = schedule_report_to_markdown(&rep);

    Ok(json!({
        "solver": "revcraft_4d5d_cpm_evm",
        "project": model.project_name,
        "cci": cci,
        "elements_mapped": {
            "walls": summary.walls,
            "floors": summary.floors,
            "roofs": summary.roofs,
            "columns": summary.columns,
            "beams": summary.beams
        },
        "total_duration_days": rep.project_duration_days,
        "total_budget_usd": (rep.total_budget_usd * 100.0).round() / 100.0,
        "activity_count": rep.activities.len(),
        "critical_path": rep.critical_path,
        "report": {
            "text": md,
            "format": "markdown"
        }
    }))
}

fn parse_rounding_mode(params: &Value) -> Result<RoundingMode, String> {
    match params.get("rounding") {
        None | Some(Value::Null) => Ok(RoundingMode::Ceil25),
        Some(v) => match v.as_str() {
            Some(s) => match s.trim().to_ascii_lowercase().as_str() {
                "ceil" | "ceil25" | "ceil_25mm" => Ok(RoundingMode::Ceil25),
                "nearest" | "nearest25" | "nearest_25mm" => Ok(RoundingMode::Nearest25),
                other => Err(format!("invalid parameter `rounding`: expected ceil25|nearest25, got `{other}`")),
            },
            None => Err("invalid parameter `rounding`: expected string".into()),
        },
    }
}

fn validate_rebar_params(params: &Value) -> Result<(RoundingMode, bool, &'static str), String> {
    let rounding = parse_rounding_mode(params)?;
    let strict_bs8666 = match params.get("strict_bs8666") {
        None | Some(Value::Null) => true,
        Some(v) => v.as_bool().ok_or_else(|| "invalid parameter `strict_bs8666`: expected boolean".to_string())?,
    };
    if strict_bs8666 && rounding == RoundingMode::Nearest25 {
        return Err(
            "BS 8666:2020 Clause 7.2 requires rounding cut lengths up to 25 mm (`ceil25`) when `strict_bs8666` is true; pass `strict_bs8666: false` to use `nearest25`".into(),
        );
    }
    let fmt = match params.get("format") {
        None | Some(Value::Null) => "markdown",
        Some(v) => match v.as_str() {
            Some(s) if s.eq_ignore_ascii_case("markdown") => "markdown",
            Some(s) if s.eq_ignore_ascii_case("csv") => "csv",
            _ => return Err("invalid parameter `format`: expected `markdown` or `csv`".into()),
        },
    };
    Ok((rounding, strict_bs8666, fmt))
}

fn format_daylight_rooms_summary(screened: usize, host_total: usize) -> String {
    if host_total > screened {
        format!("{screened} (sampled {screened} of {host_total} host rooms for WASM fuel budget; run `bem_daylight` for all rooms)")
    } else {
        format!("{screened}")
    }
}

#[inline(never)]
fn rebar_schedule(params: &Value) -> Result<Value, String> {
    let (rounding, strict_bs8666, fmt) = validate_rebar_params(params)?;
    let (model, summary, _) = load_model_from_host(true, false, true, Some(0))?;

    let bbs = generate_bbs_for_model(&model, rounding, strict_bs8666);
    let warnings_count: usize = bbs.rows.iter().map(|r| r.warnings.len()).sum();
    let report_text = if fmt == "csv" { bbs_to_csv(&bbs) } else { bbs_to_markdown(&bbs) };

    Ok(json!({
        "solver": "revcraft_bs8666_bbs",
        "project": model.project_name,
        "structural_mode": summary.structural_mode,
        "standard": bbs.standard,
        "rounding_mode": format!("{:?}", bbs.rounding_mode),
        "strict_bs8666": strict_bs8666,
        "bar_mark_count": bbs.rows.len(),
        "grand_total_mass_kg": (bbs.grand_total_mass_kg * 100.0).round() / 100.0,
        "summary_by_diameter_kg": bbs.summary_by_diameter,
        "warnings_count": warnings_count,
        "report": {
            "text": report_text,
            "format": fmt
        }
    }))
}

fn parse_design_code(params: &Value) -> Result<DesignCode, String> {
    match params.get("code") {
        None | Some(Value::Null) => Ok(DesignCode::Both),
        Some(v) => match v.as_str() {
            Some(s) => match s.trim().to_ascii_lowercase().as_str() {
                "ec2" | "eurocode" | "eurocode2" | "en1992" => Ok(DesignCode::Eurocode2),
                "aci" | "aci318" | "aci318-19" => Ok(DesignCode::Aci318_19),
                "both" => Ok(DesignCode::Both),
                other => Err(format!("invalid parameter `code`: expected ec2|aci318|both, got `{other}`")),
            },
            None => Err("invalid parameter `code`: expected string".into()),
        },
    }
}

fn parse_concrete_fck_from_grade(grade: &str) -> Option<f64> {
    let trimmed = grade.trim().to_ascii_uppercase();
    let rest = trimmed.strip_prefix('C')?;
    let (cyl, cube) = rest.split_once('/')?;
    if cube.contains('/') || cyl.is_empty() || cube.is_empty() {
        return None;
    }
    let fck: f64 = cyl.parse().ok()?;
    let fck_cube: f64 = cube.parse().ok()?;
    (fck.is_finite() && fck_cube.is_finite() && fck_cube > fck && (12.0..=90.0).contains(&fck)).then_some(fck)
}

fn resolve_audit_concrete_fck(params: &Value) -> (Option<f64>, &'static str, Option<String>) {
    match params.get("grade").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
        None => (Some(30.0), "default_c30_37", None),
        Some(g) => match parse_concrete_fck_from_grade(g) {
            Some(fck) => (Some(fck), "explicit_concrete_grade", None),
            None => (
                None,
                "skipped_non_concrete_grade",
                Some(format!("Skipped RC EC2/ACI 318-19 code check because grade `{g}` is non-concrete")),
            ),
        },
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct StructuralCodeParams {
    code: DesignCode,
    f_ck_mpa: f64,
    f_yk_mpa: f64,
    cover_mm: f64,
    beam_udl_kn_m: Option<f64>,
}

fn validate_structural_code_params(params: &Value) -> Result<StructuralCodeParams, String> {
    let code = parse_design_code(params)?;
    let f_ck_mpa = match params.get("f_ck_mpa") {
        None | Some(Value::Null) => {
            if let Some(grade) = params.get("grade").and_then(Value::as_str) {
                parse_concrete_fck_from_grade(grade).ok_or_else(|| {
                    format!(
                        "invalid concrete `grade` `{grade}` for structural_code_check: expected EN 1992-1-1 grade like C25/30 or C30/37, or pass `f_ck_mpa`"
                    )
                })?
            } else {
                30.0
            }
        }
        Some(v) => match v.as_f64() {
            Some(x) if x.is_finite() && (12.0..=90.0).contains(&x) => x,
            _ => return Err("invalid parameter `f_ck_mpa`: expected finite number in [12, 90] MPa (EN 1992-1-1 Table 3.1)".into()),
        },
    };
    let f_yk_mpa = match params.get("f_yk_mpa") {
        None | Some(Value::Null) => 500.0,
        Some(v) => match v.as_f64() {
            Some(x) if x.is_finite() && (200.0..=1000.0).contains(&x) => x,
            _ => return Err("invalid parameter `f_yk_mpa`: expected finite number in [200, 1000] MPa".into()),
        },
    };
    let cover_mm = match params.get("cover_mm") {
        None | Some(Value::Null) => 35.0,
        Some(v) => match v.as_f64() {
            Some(x) if x.is_finite() && (10.0..=150.0).contains(&x) => x,
            _ => return Err("invalid parameter `cover_mm`: expected finite number in [10, 150] mm".into()),
        },
    };
    let beam_udl_kn_m = match params.get("beam_udl_kn_m") {
        None | Some(Value::Null) => None,
        Some(v) => match v.as_f64() {
            Some(x) if x.is_finite() && (0.0..=10_000.0).contains(&x) => Some(x),
            _ => return Err("invalid parameter `beam_udl_kn_m`: expected finite number in [0, 10000] kN/m".into()),
        },
    };
    Ok(StructuralCodeParams { code, f_ck_mpa, f_yk_mpa, cover_mm, beam_udl_kn_m })
}

fn evaluate_structural_codes(model: &BimModel, cfg: StructuralCodeParams) -> StructuralCodeReport {
    let mut beams = Vec::new();
    let mut columns = Vec::new();
    let mut total_pass = 0usize;
    let mut total_fail = 0usize;

    for (id, bm) in &model.beams {
        let span_m = bm.end.minus(bm.start).length().max(0.5);
        let span_mm = span_m * 1000.0;
        let (m_ed_knm, v_ed_kn) = match cfg.beam_udl_kn_m {
            Some(w) => (Some(w * span_m * span_m / 8.0), Some(w * span_m / 2.0)),
            None => (None, None),
        };
        let inp = BeamDesignInput {
            id: id.clone(),
            b_mm: bm.width_m * 1000.0,
            h_mm: bm.depth_m * 1000.0,
            span_mm,
            cover_mm: cfg.cover_mm,
            f_ck_mpa: cfg.f_ck_mpa,
            f_yk_mpa: cfg.f_yk_mpa,
            main_bar_dia_mm: 20.0,
            main_bar_count: 4,
            stirrup_dia_mm: 8.0,
            stirrup_legs: 2,
            stirrup_spacing_mm: 200.0,
            m_ed_knm,
            v_ed_kn,
        };
        let ec2 = matches!(cfg.code, DesignCode::Eurocode2 | DesignCode::Both).then(|| check_beam_ec2(&inp));
        let aci = matches!(cfg.code, DesignCode::Aci318_19 | DesignCode::Both).then(|| check_beam_aci318(&inp));
        let row_pass = ec2.as_ref().is_none_or(|c| c.pass) && aci.as_ref().is_none_or(|c| c.pass);
        if row_pass {
            total_pass += 1;
        } else {
            total_fail += 1;
        }
        beams.push(BeamCodeRow { id: id.clone(), ec2, aci });
    }

    for (id, col) in &model.columns {
        let chk =
            check_tied_column(id, col.width_m * 1000.0, col.depth_m * 1000.0, col.height_m * 1000.0, cfg.f_ck_mpa, cfg.f_yk_mpa, 8, 20.0);
        if chk.pass {
            total_pass += 1;
        } else {
            total_fail += 1;
        }
        columns.push(chk);
    }

    StructuralCodeReport { code: cfg.code, beams, columns, total_pass, total_fail }
}

#[inline(never)]
fn structural_code_check(params: &Value) -> Result<Value, String> {
    let cfg = validate_structural_code_params(params)?;
    let (model, summary, _) = load_model_from_host(true, false, false, Some(0))?;
    let report = evaluate_structural_codes(&model, cfg);
    let md = structural_report_to_markdown(&report);

    Ok(json!({
        "solver": "revcraft_structural_code",
        "project": model.project_name,
        "structural_mode": summary.structural_mode,
        "code": format!("{:?}", report.code),
        "f_ck_mpa": cfg.f_ck_mpa,
        "f_yk_mpa": cfg.f_yk_mpa,
        "cover_mm": cfg.cover_mm,
        "beam_udl_kn_m": cfg.beam_udl_kn_m,
        "beams_checked": report.beams.len(),
        "columns_checked": report.columns.len(),
        "total_pass": report.total_pass,
        "total_fail": report.total_fail,
        "all_pass": report.total_fail == 0,
        "beams": report.beams,
        "columns": report.columns,
        "assumptions": {
            "reinforcement_source": "baseline_assumed",
            "beam_demand_model": if cfg.beam_udl_kn_m.is_some() { "simply_supported_wL2_8" } else { "solver_default_self_weight_plus_15kN_m" },
        },
        "report": {
            "text": md,
            "format": "markdown"
        }
    }))
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct MepNetworkParams {
    reservoir_head_m: f64,
    target_friction_pa_m: f64,
    terminal_static_pa: f64,
    max_main_velocity_m_s: f64,
    max_branch_velocity_m_s: f64,
    default_duct_airflow_lps: f64,
    default_pipe_flow_lps: f64,
}

impl Default for MepNetworkParams {
    fn default() -> Self {
        Self {
            reservoir_head_m: 30.0,
            target_friction_pa_m: 0.8,
            terminal_static_pa: 25.0,
            max_main_velocity_m_s: 7.5,
            max_branch_velocity_m_s: 4.5,
            default_duct_airflow_lps: 250.0,
            default_pipe_flow_lps: 2.5,
        }
    }
}

fn parse_bounded_param(params: &Value, key: &str, default: f64, min: f64, max: f64, unit: &str) -> Result<f64, String> {
    match params.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(v) => match v.as_f64() {
            Some(x) if x.is_finite() && (min..=max).contains(&x) => Ok(x),
            _ => Err(format!("invalid parameter `{key}`: expected finite number in [{min}, {max}] {unit}")),
        },
    }
}

fn validate_mep_params(params: &Value) -> Result<MepNetworkParams, String> {
    let def = MepNetworkParams::default();
    let max_main_velocity_m_s = parse_bounded_param(params, "max_main_velocity_m_s", def.max_main_velocity_m_s, 0.5, 25.0, "m/s")?;
    let max_branch_velocity_m_s = parse_bounded_param(params, "max_branch_velocity_m_s", def.max_branch_velocity_m_s, 0.5, 15.0, "m/s")?;
    if max_branch_velocity_m_s > max_main_velocity_m_s {
        return Err(format!(
            "invalid velocity ceilings: `max_branch_velocity_m_s` ({max_branch_velocity_m_s}) cannot exceed `max_main_velocity_m_s` ({max_main_velocity_m_s})"
        ));
    }
    Ok(MepNetworkParams {
        reservoir_head_m: parse_bounded_param(params, "reservoir_head_m", def.reservoir_head_m, 1.0, 500.0, "m")?,
        target_friction_pa_m: parse_bounded_param(params, "target_friction_pa_m", def.target_friction_pa_m, 0.1, 10.0, "Pa/m")?,
        terminal_static_pa: parse_bounded_param(params, "terminal_static_pa", def.terminal_static_pa, 0.0, 500.0, "Pa")?,
        max_main_velocity_m_s,
        max_branch_velocity_m_s,
        // Floors aligned with revcraft_bim::mep_network solver clamps (50 L/s duct, 0.5 L/s pipe).
        default_duct_airflow_lps: parse_bounded_param(
            params,
            "default_duct_airflow_lps",
            def.default_duct_airflow_lps,
            50.0,
            50_000.0,
            "L/s",
        )?,
        default_pipe_flow_lps: parse_bounded_param(params, "default_pipe_flow_lps", def.default_pipe_flow_lps, 0.5, 5_000.0, "L/s")?,
    })
}

fn format_mep_default_flow_suffix(
    ducts_defaulted: usize,
    ducts_total: usize,
    pipes_defaulted: usize,
    pipes_total: usize,
    cfg: MepNetworkParams,
) -> String {
    if ducts_defaulted == 0 && pipes_defaulted == 0 {
        return String::new();
    }
    let mut parts = Vec::new();
    if ducts_defaulted > 0 {
        parts.push(format!("{ducts_defaulted}/{ducts_total} ducts @ {:.0} L/s", cfg.default_duct_airflow_lps));
    }
    if pipes_defaulted > 0 {
        parts.push(format!("{pipes_defaulted}/{pipes_total} pipes @ {:.2} L/s", cfg.default_pipe_flow_lps));
    }
    format!(" [default flows: {}]", parts.join(", "))
}

fn evaluate_mep_network(model: &BimModel, cfg: MepNetworkParams) -> Result<MepAnalysisBundle, String> {
    let pipe_report = match extract_pipe_network_from_model(model, cfg.reservoir_head_m) {
        Some(net) => Some(solve_pipe_network(&net, &PipeSolveOptions::default()).map_err(|e| format!("pipe network solver failed: {e}"))?),
        None => None,
    };
    let duct_inputs = extract_duct_tree_from_model(model);
    let duct_report = if duct_inputs.is_empty() {
        None
    } else {
        let duct_opts = DuctSizingOptions {
            target_friction_pa_m: cfg.target_friction_pa_m,
            terminal_static_pa: cfg.terminal_static_pa,
            max_main_velocity_m_s: cfg.max_main_velocity_m_s,
            max_branch_velocity_m_s: cfg.max_branch_velocity_m_s,
            ..DuctSizingOptions::default()
        };
        Some(size_ashrae_duct_tree(&duct_inputs, &duct_opts).map_err(|e| format!("ASHRAE duct sizing failed: {e}"))?)
    };
    Ok(MepAnalysisBundle { pipe_network: pipe_report, duct_sizing: duct_report })
}

fn load_mep_only_from_host(cfg: MepNetworkParams) -> Result<(BimModel, AdapterSummary, usize, usize), String> {
    let inspect = execute("inspect", &json!({ "brief": true }))?;
    let counts = inspect.get("counts").unwrap_or(&Value::Null);
    let levels = fetch_category_if_present(counts, "level", None)?;
    let ducts = fetch_category_if_present(counts, "duct", None)?;
    let pipes = fetch_category_if_present(counts, "pipe", None)?;

    let (mut model, mut summary) = build_bim_model(&inspect, &levels, &[], &[], &[], &[], &[], &[], &[], &[], &[], false);
    let (da, pa, dd, pd) =
        populate_mep_elements(&mut model, &inspect, &levels, &ducts, &pipes, cfg.default_duct_airflow_lps, cfg.default_pipe_flow_lps);
    summary.ducts = da;
    summary.pipes = pa;
    Ok((model, summary, dd, pd))
}

#[inline(never)]
fn mep_network_analysis(params: &Value) -> Result<Value, String> {
    let cfg = validate_mep_params(params)?;
    let (model, summary, ducts_defaulted, pipes_defaulted) = load_mep_only_from_host(cfg)?;

    if summary.ducts == 0 && summary.pipes == 0 {
        let md = format!(
            "# MEP Network Analysis — {}\n\nNo ducts or pipes were found in the active BIMCraft model (0 ducts, 0 pipes).",
            model.project_name
        );
        return Ok(json!({
            "solver": "revcraft_mep_network",
            "status": "no_mep_elements",
            "project": model.project_name,
            "ducts_analyzed": 0,
            "pipes_analyzed": 0,
            "pipe_report": Value::Null,
            "duct_report": Value::Null,
            "report": {
                "text": md,
                "format": "markdown"
            }
        }));
    }

    let bundle = evaluate_mep_network(&model, cfg)?;
    let mut md = mep_report_to_markdown(&bundle);
    if ducts_defaulted > 0 || pipes_defaulted > 0 {
        md.push_str(&format!(
            "\n_Assumption disclosure: default flows were applied where host MEP elements omitted explicit flow parameters ({ducts_defaulted} of {} ducts at {:.1} L/s; {pipes_defaulted} of {} pipes at {:.2} L/s)._\n",
            summary.ducts, cfg.default_duct_airflow_lps, summary.pipes, cfg.default_pipe_flow_lps
        ));
    }

    Ok(json!({
        "solver": "revcraft_mep_network",
        "status": "solved",
        "project": model.project_name,
        "ducts_analyzed": summary.ducts,
        "pipes_analyzed": summary.pipes,
        "assumptions": {
            "reservoir_head_m": cfg.reservoir_head_m,
            "target_friction_pa_m": cfg.target_friction_pa_m,
            "terminal_static_pa": cfg.terminal_static_pa,
            "max_main_velocity_m_s": cfg.max_main_velocity_m_s,
            "max_branch_velocity_m_s": cfg.max_branch_velocity_m_s,
            "default_duct_airflow_lps": cfg.default_duct_airflow_lps,
            "default_pipe_flow_lps": cfg.default_pipe_flow_lps,
            "ducts_used_default_flow": ducts_defaulted,
            "pipes_used_default_flow": pipes_defaulted,
        },
        "pipe_report": bundle.pipe_network,
        "duct_report": bundle.duct_sizing,
        "report": {
            "text": md,
            "format": "markdown"
        }
    }))
}

fn parse_room_limit_param(params: &Value, default: usize) -> Result<usize, String> {
    match params.get("room_limit") {
        None | Some(Value::Null) => Ok(default),
        Some(v) => {
            let n = v.as_u64().ok_or_else(|| format!("Invalid `room_limit`: expected integer in 1..=200, got {v}"))?;
            if !(1..=200).contains(&n) {
                return Err(format!("Invalid `room_limit`: {n} out of supported range 1..=200"));
            }
            Ok(n as usize)
        }
    }
}

struct CodeComplianceParams {
    strict_metric_815mm: bool,
    format: &'static str,
    room_limit: usize,
}

fn validate_code_compliance_params(params: &Value) -> Result<CodeComplianceParams, String> {
    let strict_metric_815mm = match params.get("strict_metric_815mm") {
        None | Some(Value::Null) => false,
        Some(v) => v.as_bool().ok_or_else(|| format!("Invalid `strict_metric_815mm`: expected boolean, got {v}"))?,
    };
    let format = match params.get("format") {
        None | Some(Value::Null) => "markdown",
        Some(v) => match v.as_str().map(|s| s.trim().to_ascii_lowercase()).as_deref() {
            Some("markdown") => "markdown",
            Some("sarif") => "sarif",
            _ => return Err(format!("Invalid `format`: expected \"markdown\" or \"sarif\", got {v}")),
        },
    };
    let room_limit = parse_room_limit_param(params, 64)?;
    Ok(CodeComplianceParams { strict_metric_815mm, format, room_limit })
}

fn escape_md_cell(s: &str) -> String {
    s.replace('|', "\\|").replace(['\n', '\r'], " ")
}

fn code_report_to_markdown(
    rep: &CodeComplianceReport,
    strict_metric_815mm: bool,
    room_note: Option<&str>,
    stair_note: Option<&str>,
) -> String {
    let mut md = format!(
        "# RevCraft Building Code & Accessibility Audit — {}\n\n\
         - **Profile**: `{}` (min door clear width: {} mm)\n\
         - **Summary**: **{} PASS** | **{} ERRORS** | **{} WARNINGS** ({} checks)\n",
        escape_md_cell(&rep.project),
        rep.code_profile,
        if strict_metric_815mm { 815 } else { 813 },
        rep.passed_count,
        rep.failed_errors,
        rep.warnings,
        rep.findings.len(),
    );
    if let Some(note) = room_note {
        md.push_str(&format!("- **Room Sampling**: {note}\n"));
    }
    if let Some(note) = stair_note {
        md.push_str(&format!("- **Stair Assumptions**: {note}\n"));
    }
    if rep.findings.is_empty() {
        md.push_str("\n_No doors, stairs, rooms, or beams found in the active model._\n");
        return md;
    }
    md.push_str("\n| Rule | Code Ref | Element | Status | Measured | Limit | Detail |\n|---|---|---|---|---:|---:|---|\n");
    for f in &rep.findings {
        let status = if f.passed {
            "PASS"
        } else {
            match f.severity {
                CodeSeverity::Error => "FAIL",
                CodeSeverity::Warning => "WARN",
                CodeSeverity::Info => "INFO",
            }
        };
        md.push_str(&format!(
            "| `{}` | {} | {} | **{}** | {:.1} {} | {:.1} {} | {} |\n",
            escape_md_cell(&f.rule_id),
            escape_md_cell(&f.code_ref),
            escape_md_cell(&f.element),
            status,
            f.measured,
            escape_md_cell(&f.unit),
            f.limit,
            escape_md_cell(&f.unit),
            escape_md_cell(&f.message),
        ));
    }
    md
}

#[inline(never)]
fn code_compliance(params: &Value) -> Result<Value, String> {
    let cfg = validate_code_compliance_params(params)?;
    let inspect = execute("inspect", &json!({ "brief": true }))?;
    let counts = inspect.get("counts").unwrap_or(&Value::Null);
    let host_room_count = counts.get("room").and_then(Value::as_u64).unwrap_or(0) as usize;

    // Fetch only code-compliance categories (levels, doors, stairs, rooms up to room_limit, beams) to stay well under 20M wasmi fuel.
    let levels = fetch_category_if_present(counts, "level", None)?;
    let doors = fetch_category_if_present(counts, "door", None)?;
    let rooms = fetch_category_if_present(counts, "room", Some(cfg.room_limit))?;
    let beams = fetch_category_if_present(counts, "beam", None)?;
    let stairs = fetch_category_if_present(counts, "stair", None)?;

    let (mut model, mut summary) = build_bim_model(&inspect, &levels, &[], &doors, &[], &[], &[], &rooms, &[], &beams, &[], false);
    let (stairs_added, stairs_defaulted) = populate_stairs(&mut model, &inspect, &levels, &stairs);
    summary.stairs = stairs_added;

    let rooms_sampled = model.rooms.len();
    let rooms_truncated = host_room_count > rooms_sampled;
    let room_note = rooms_truncated.then(|| {
        format!("Sampled {rooms_sampled} of {host_room_count} rooms (capped at room_limit={} for WASM fuel safety)", cfg.room_limit)
    });
    let stair_note = (summary.stairs > 0).then(|| {
        if stairs_defaulted > 0 {
            format!(
                "Straight-run geometry assumed; {stairs_defaulted} of {} stairs used fallback width (1.20 m) and/or risers (16).",
                summary.stairs
            )
        } else {
            "Straight-run geometry assumed between start/end endpoints.".to_string()
        }
    });

    let rep = check_building_code(&model, cfg.strict_metric_815mm);
    let report_text = if cfg.format == "sarif" {
        let sarif = code_report_to_sarif(&rep);
        serde_json::to_string_pretty(&sarif).unwrap_or_else(|_| "{}".to_string())
    } else {
        code_report_to_markdown(&rep, cfg.strict_metric_815mm, room_note.as_deref(), stair_note.as_deref())
    };

    Ok(json!({
        "solver": "revcraft_code_compliance",
        "project": rep.project,
        "code_profile": rep.code_profile,
        "strict_metric_815mm": cfg.strict_metric_815mm,
        "elements_checked": {
            "doors": summary.doors,
            "stairs": summary.stairs,
            "stairs_defaulted": stairs_defaulted,
            "rooms_sampled": rooms_sampled,
            "rooms_total": host_room_count,
            "rooms_truncated": rooms_truncated,
            "beams": summary.beams,
        },
        "passed_count": rep.passed_count,
        "failed_errors": rep.failed_errors,
        "warnings": rep.warnings,
        "all_pass": rep.failed_errors == 0,
        "findings": rep.findings,
        "sarif_in_report": cfg.format == "sarif",
        "report": {
            "text": report_text,
            "format": if cfg.format == "sarif" { "json" } else { "markdown" }
        }
    }))
}

struct QtoParams {
    cci: f64,
    format: &'static str,
    room_limit: usize,
}

fn validate_qto_params(params: &Value) -> Result<QtoParams, String> {
    let cci = parse_bounded_param(params, "cci", 1.0, 0.1, 10.0, "x")?;
    let format = match params.get("format") {
        None | Some(Value::Null) => "markdown",
        Some(v) => match v.as_str().map(|s| s.trim().to_ascii_lowercase()).as_deref() {
            Some("markdown") => "markdown",
            Some("csv") => "csv",
            _ => return Err(format!("Invalid `format`: expected \"markdown\" or \"csv\", got {v}")),
        },
    };
    let room_limit = parse_room_limit_param(params, 64)?;
    Ok(QtoParams { cci, format, room_limit })
}

#[inline(never)]
fn quantity_takeoff(params: &Value) -> Result<Value, String> {
    let cfg = validate_qto_params(params)?;
    let inspect = execute("inspect", &json!({ "brief": true }))?;
    let counts = inspect.get("counts").unwrap_or(&Value::Null);
    let host_room_count = counts.get("room").and_then(Value::as_u64).unwrap_or(0) as usize;

    let levels = fetch_category_if_present(counts, "level", None)?;
    let walls = fetch_category_if_present(counts, "wall", None)?;
    let doors = fetch_category_if_present(counts, "door", None)?;
    let windows = fetch_category_if_present(counts, "window", None)?;
    let floors = fetch_category_if_present(counts, "floor", None)?;
    let footings = fetch_category_if_present(counts, "footing", None)?;
    let columns = fetch_category_if_present(counts, "column", None)?;
    let beams = fetch_category_if_present(counts, "beam", None)?;
    let rooms = fetch_category_if_present(counts, "room", Some(cfg.room_limit))?;

    let (mut model, _summary) =
        build_bim_model(&inspect, &levels, &walls, &doors, &windows, &floors, &[], &rooms, &columns, &beams, &footings, false);
    let ducts = fetch_category_if_present(counts, "duct", None)?;
    let pipes = fetch_category_if_present(counts, "pipe", None)?;
    let _ = populate_mep_elements(&mut model, &inspect, &levels, &ducts, &pipes, 250.0, 2.5);

    let rooms_sampled = model.rooms.len();
    let rooms_truncated = host_room_count > rooms_sampled;
    let qto = compute_qto(&model, cfg.cci);
    let mut report_text = if cfg.format == "csv" { qto_to_csv(&qto) } else { qto_to_markdown(&qto) };
    if cfg.format == "markdown" {
        if rooms_truncated {
            report_text.push_str(&format!(
                "\n_Room Sampling: Sampled {rooms_sampled} of {host_room_count} rooms (capped at room_limit={} for WASM fuel safety); Div 09 finishes reflect sampled rooms only._\n",
                cfg.room_limit
            ));
        }
        report_text.push_str(&format!("\n_Note: {}_\n", qto.rate_card_note));
    }

    Ok(json!({
        "solver": "revcraft_quantity_takeoff",
        "project": qto.project,
        "cci": qto.cci,
        "currency": qto.currency,
        "rate_card_note": qto.rate_card_note,
        "divisions_count": qto.items.len(),
        "direct_total_usd": (qto.direct_total_usd * 100.0).round() / 100.0,
        "band_low_85pct_usd": (qto.band_low_85pct_usd * 100.0).round() / 100.0,
        "band_high_125pct_usd": (qto.band_high_125pct_usd * 100.0).round() / 100.0,
        "rooms_total": host_room_count,
        "rooms_sampled": rooms_sampled,
        "rooms_truncated": rooms_truncated,
        "items": qto.items,
        "report": {
            "text": report_text,
            "format": cfg.format
        }
    }))
}

struct SafExportParams {
    snap_tol_m: f64,
    support_type: &'static str,
    include_surfaces: bool,
    format: &'static str,
}

fn validate_saf_export_params(params: &Value) -> Result<SafExportParams, String> {
    let snap_tol_m = parse_bounded_param(params, "snap_tol_m", 0.05, 0.001, 0.5, " m")?;
    let support_type = match params.get("support_type") {
        None | Some(Value::Null) => "fixed",
        Some(v) => match v.as_str().map(|s| s.trim().to_ascii_lowercase()).as_deref() {
            Some("fixed") => "fixed",
            Some("pinned") => "pinned",
            _ => return Err(format!("Invalid `support_type`: expected \"fixed\" or \"pinned\", got {v}")),
        },
    };
    let include_surfaces = match params.get("include_surfaces") {
        None | Some(Value::Null) => true,
        Some(v) => v.as_bool().ok_or_else(|| format!("Invalid `include_surfaces`: expected boolean, got {v}"))?,
    };
    let format = match params.get("format") {
        None | Some(Value::Null) => "markdown",
        Some(v) => match v.as_str().map(|s| s.trim().to_ascii_lowercase()).as_deref() {
            Some("markdown") => "markdown",
            Some("csv_bundle") | Some("csv") => "csv_bundle",
            _ => return Err(format!("Invalid `format`: expected \"markdown\" or \"csv_bundle\", got {v}")),
        },
    };
    Ok(SafExportParams { snap_tol_m, support_type, include_surfaces, format })
}

#[inline(never)]
fn saf_analytical_export(params: &Value) -> Result<Value, String> {
    let cfg = validate_saf_export_params(params)?;
    let (mut model, summary, _) = load_model_from_host(true, cfg.include_surfaces, cfg.include_surfaces, Some(0))?;
    if !cfg.include_surfaces {
        model.walls.clear();
        model.floors.clear();
        model.roofs.clear();
    }
    let mut saf = extract_saf_model(&model, cfg.snap_tol_m, cfg.support_type);
    let host_materials = extract_host_materials(params);
    let mat_summary = apply_material_properties(&mut saf, &host_materials, params, 1.0);

    let (report_text, sheet_names) = if cfg.format == "csv_bundle" {
        let bundle = saf_to_csv_bundle(&saf);
        let names: Vec<String> = bundle.keys().cloned().collect();
        let mut combined = String::new();
        for (sheet, csv) in &bundle {
            combined.push_str(&format!("### {sheet}\n{csv}\n"));
        }
        (combined, names)
    } else {
        let mut md = saf_to_markdown(&saf);
        if !mat_summary.materials_applied.is_empty() {
            md.push_str(&format!(
                "\n- **Materials Resolved**: {} ({:.2} kN unfactored 1D self-weight)\n",
                mat_summary.materials_applied.len(),
                mat_summary.unfactored_self_weight_kn,
            ));
        }
        (md, Vec::new())
    };

    Ok(json!({
        "solver": "revcraft_saf_analytical_export",
        "project": model.project_name,
        "schema_version": saf.schema_version,
        "units": saf.units,
        "structural_mode": summary.structural_mode,
        "include_surfaces": cfg.include_surfaces,
        "snap_tolerance_m": saf.snap_tolerance_m,
        "snapped_merges": saf.snapped_merges,
        "support_type": cfg.support_type,
        "counts": {
            "point_connections": saf.point_connections.len(),
            "materials": saf.materials.len(),
            "cross_sections": saf.cross_sections.len(),
            "curve_members": saf.curve_members.len(),
            "surface_members": saf.surface_members.len(),
            "point_supports": saf.point_supports.len(),
            "load_cases": saf.load_cases.len(),
        },
        "materials": mat_summary,
        "csv_sheets": sheet_names,
        "report": {
            "text": report_text,
            "format": if cfg.format == "csv_bundle" { "csv" } else { "markdown" }
        }
    }))
}

#[derive(Debug, Clone, Copy)]
struct ThermalThresholds {
    label: &'static str,
    max_wall_u: f64,
    max_roof_u: f64,
    max_floor_u: f64,
}

fn thermal_preset_thresholds(preset: &str) -> Result<ThermalThresholds, String> {
    match preset {
        "ashrae90_1" => {
            Ok(ThermalThresholds { label: "ASHRAE 90.1-2022 (CZ 4A)", max_wall_u: 0.365, max_roof_u: 0.182, max_floor_u: 0.216 })
        }
        "iecc2021" => Ok(ThermalThresholds { label: "IECC 2021 (CZ 4A)", max_wall_u: 0.340, max_roof_u: 0.170, max_floor_u: 0.210 }),
        "nycecc2020" => Ok(ThermalThresholds { label: "NYCECC 2020", max_wall_u: 0.312, max_roof_u: 0.159, max_floor_u: 0.187 }),
        "passive_house" => Ok(ThermalThresholds { label: "Passive House (PHI)", max_wall_u: 0.150, max_roof_u: 0.150, max_floor_u: 0.150 }),
        other => {
            Err(format!("Invalid `preset`: expected \"ashrae90_1\", \"iecc2021\", \"nycecc2020\", or \"passive_house\", got \"{other}\""))
        }
    }
}

struct ThermalEnvelopeParams {
    thresholds: ThermalThresholds,
    wall_insulation_mm: f64,
    roof_insulation_mm: f64,
    floor_insulation_mm: f64,
    heat_flow: HeatFlowDirection,
    custom_layers: Vec<CompoundLayer>,
}

fn validate_thermal_envelope_params(params: &Value) -> Result<ThermalEnvelopeParams, String> {
    let preset_raw = match params.get("preset") {
        None | Some(Value::Null) => "ashrae90_1".to_string(),
        Some(v) => {
            v.as_str().map(|s| s.trim().to_ascii_lowercase()).ok_or_else(|| format!("Invalid `preset`: expected string, got {v}"))?
        }
    };
    let thresholds = thermal_preset_thresholds(&preset_raw)?;
    let wall_insulation_mm = parse_bounded_param(params, "wall_insulation_mm", 100.0, 0.0, 500.0, " mm")?;
    let roof_insulation_mm = parse_bounded_param(params, "roof_insulation_mm", 180.0, 0.0, 600.0, " mm")?;
    let floor_insulation_mm = parse_bounded_param(params, "floor_insulation_mm", 160.0, 0.0, 400.0, " mm")?;
    let heat_flow = match params.get("heat_flow") {
        None | Some(Value::Null) => HeatFlowDirection::Horizontal,
        Some(v) => match v.as_str().map(|s| s.trim().to_ascii_lowercase()).as_deref() {
            Some("horizontal") => HeatFlowDirection::Horizontal,
            Some("upward") => HeatFlowDirection::Upward,
            Some("downward") => HeatFlowDirection::Downward,
            _ => return Err(format!("Invalid `heat_flow`: expected \"horizontal\", \"upward\", or \"downward\", got {v}")),
        },
    };
    let mut custom_layers = Vec::new();
    if let Some(arr) = params.get("custom_layers")
        && !arr.is_null()
    {
        let items = arr.as_array().ok_or_else(|| "Invalid `custom_layers`: expected JSON array".to_string())?;
        if items.len() > 24 {
            return Err(format!("Invalid `custom_layers`: too many layers ({} > 24)", items.len()));
        }
        for (i, item) in items.iter().enumerate() {
            let material = item.get("material").and_then(Value::as_str).unwrap_or("Layer").trim().to_string();
            let thickness_mm = item
                .get("thickness_mm")
                .and_then(Value::as_f64)
                .filter(|v| v.is_finite() && *v > 0.0 && *v <= 2000.0)
                .ok_or_else(|| format!("Invalid `custom_layers[{i}].thickness_mm`: expected finite number in (0, 2000]"))?;
            let thickness_m = thickness_mm / 1000.0;
            let r_value = if let Some(r) = item.get("r_value").and_then(Value::as_f64) {
                if !r.is_finite() || r < 0.0 || r > 50.0 {
                    return Err(format!("Invalid `custom_layers[{i}].r_value`: expected finite number in 0..=50"));
                }
                r
            } else {
                let lambda = item
                    .get("lambda_w_mk")
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite() && *v >= 0.005 && *v <= 500.0)
                    .ok_or_else(|| format!("Invalid `custom_layers[{i}]`: supply finite `r_value` or `lambda_w_mk` in 0.005..=500"))?;
                thickness_m / lambda
            };
            custom_layers.push(CompoundLayer { function: LayerFunction::Structure, material, thickness_m, r_value, unit_cost_per_m2: 0.0 });
        }
    }
    Ok(ThermalEnvelopeParams { thresholds, wall_insulation_mm, roof_insulation_mm, floor_insulation_mm, heat_flow, custom_layers })
}

struct EvaluatedAssembly {
    kind: &'static str,
    count: usize,
    direction: HeatFlowDirection,
    target_u: f64,
    passed: bool,
    report: ThermalReport,
}

fn evaluate_model_thermal_envelope(model: &BimModel, cfg: &ThermalEnvelopeParams) -> Vec<EvaluatedAssembly> {
    let mut out = Vec::new();
    if !model.walls.is_empty() {
        let avg_t = model.walls.values().map(|w| w.thickness_m).sum::<f64>() / model.walls.len() as f64;
        let ins_m = cfg.wall_insulation_mm / 1000.0;
        let core_m = (avg_t - ins_m - 0.025).max(0.05);
        let asm = CompoundAssembly {
            name: format!("Exterior Wall (avg {:.0} mm + {:.0} mm insul.)", avg_t * 1000.0, cfg.wall_insulation_mm),
            category: Category::Walls,
            fire_rating: String::new(),
            layers: vec![
                CompoundLayer {
                    function: LayerFunction::Finish1,
                    material: "Exterior Cladding".into(),
                    thickness_m: 0.0125,
                    r_value: 0.0125 / 0.50,
                    unit_cost_per_m2: 0.0,
                },
                CompoundLayer {
                    function: LayerFunction::ThermalAir,
                    material: "Mineral Wool Insulation".into(),
                    thickness_m: ins_m,
                    r_value: ins_m / 0.035,
                    unit_cost_per_m2: 0.0,
                },
                CompoundLayer {
                    function: LayerFunction::Structure,
                    material: "Structural Core (Concrete/Masonry)".into(),
                    thickness_m: core_m,
                    r_value: core_m / 1.40,
                    unit_cost_per_m2: 0.0,
                },
                CompoundLayer {
                    function: LayerFunction::Finish2,
                    material: "Interior Gypsum".into(),
                    thickness_m: 0.0125,
                    r_value: 0.0125 / 0.25,
                    unit_cost_per_m2: 0.0,
                },
            ],
        };
        let rep = compute_thermal_properties(&asm, HeatFlowDirection::Horizontal);
        let passed = rep.u_value_w_m2k <= cfg.thresholds.max_wall_u + 1e-9;
        out.push(EvaluatedAssembly {
            kind: "Wall",
            count: model.walls.len(),
            direction: HeatFlowDirection::Horizontal,
            target_u: cfg.thresholds.max_wall_u,
            passed,
            report: rep,
        });
    }
    if !model.roofs.is_empty() {
        let avg_t = model.roofs.values().map(|r| r.thickness_m).sum::<f64>() / model.roofs.len() as f64;
        let ins_m = cfg.roof_insulation_mm / 1000.0;
        let deck_m = (avg_t - ins_m).max(0.05);
        let asm = CompoundAssembly {
            name: format!("Roof Assembly (avg {:.0} mm + {:.0} mm PIR)", avg_t * 1000.0, cfg.roof_insulation_mm),
            category: Category::Roofs,
            fire_rating: String::new(),
            layers: vec![
                CompoundLayer {
                    function: LayerFunction::Membrane,
                    material: "Roofing Membrane".into(),
                    thickness_m: 0.005,
                    r_value: 0.005 / 0.20,
                    unit_cost_per_m2: 0.0,
                },
                CompoundLayer {
                    function: LayerFunction::ThermalAir,
                    material: "PIR Rigid Insulation".into(),
                    thickness_m: ins_m,
                    r_value: ins_m / 0.032,
                    unit_cost_per_m2: 0.0,
                },
                CompoundLayer {
                    function: LayerFunction::Structure,
                    material: "Structural Roof Deck".into(),
                    thickness_m: deck_m,
                    r_value: deck_m / 1.40,
                    unit_cost_per_m2: 0.0,
                },
            ],
        };
        let rep = compute_thermal_properties(&asm, HeatFlowDirection::Upward);
        let passed = rep.u_value_w_m2k <= cfg.thresholds.max_roof_u + 1e-9;
        out.push(EvaluatedAssembly {
            kind: "Roof",
            count: model.roofs.len(),
            direction: HeatFlowDirection::Upward,
            target_u: cfg.thresholds.max_roof_u,
            passed,
            report: rep,
        });
    }
    if !model.floors.is_empty() {
        let avg_t = model.floors.values().map(|f| f.thickness_m).sum::<f64>() / model.floors.len() as f64;
        let ins_m = cfg.floor_insulation_mm / 1000.0;
        let slab_m = (avg_t - ins_m).max(0.10);
        let asm = CompoundAssembly {
            name: format!("Floor Assembly (avg {:.0} mm + {:.0} mm insul.)", avg_t * 1000.0, cfg.floor_insulation_mm),
            category: Category::Floors,
            fire_rating: String::new(),
            layers: vec![
                CompoundLayer {
                    function: LayerFunction::Finish1,
                    material: "Floor Finish / Screed".into(),
                    thickness_m: 0.03,
                    r_value: 0.03 / 1.15,
                    unit_cost_per_m2: 0.0,
                },
                CompoundLayer {
                    function: LayerFunction::Structure,
                    material: "Concrete Slab".into(),
                    thickness_m: slab_m,
                    r_value: slab_m / 1.65,
                    unit_cost_per_m2: 0.0,
                },
                CompoundLayer {
                    function: LayerFunction::ThermalAir,
                    material: "Under-Slab Insulation".into(),
                    thickness_m: ins_m,
                    r_value: ins_m / 0.035,
                    unit_cost_per_m2: 0.0,
                },
            ],
        };
        let rep = compute_thermal_properties(&asm, HeatFlowDirection::Downward);
        let passed = rep.u_value_w_m2k <= cfg.thresholds.max_floor_u + 1e-9;
        out.push(EvaluatedAssembly {
            kind: "Floor",
            count: model.floors.len(),
            direction: HeatFlowDirection::Downward,
            target_u: cfg.thresholds.max_floor_u,
            passed,
            report: rep,
        });
    }
    if !cfg.custom_layers.is_empty() {
        let target_u = match cfg.heat_flow {
            HeatFlowDirection::Horizontal => cfg.thresholds.max_wall_u,
            HeatFlowDirection::Upward => cfg.thresholds.max_roof_u,
            HeatFlowDirection::Downward => cfg.thresholds.max_floor_u,
        };
        let asm = CompoundAssembly {
            name: format!("Custom Assembly ({} layers)", cfg.custom_layers.len()),
            category: Category::Walls,
            fire_rating: String::new(),
            layers: cfg.custom_layers.clone(),
        };
        let rep = compute_thermal_properties(&asm, cfg.heat_flow);
        let passed = rep.u_value_w_m2k <= target_u + 1e-9;
        out.push(EvaluatedAssembly { kind: "Custom", count: 1, direction: cfg.heat_flow, target_u, passed, report: rep });
    }
    out
}

#[inline(never)]
fn thermal_envelope_check(params: &Value) -> Result<Value, String> {
    let cfg = validate_thermal_envelope_params(params)?;
    let inspect = execute("inspect", &json!({ "brief": true }))?;
    let counts = inspect.get("counts").unwrap_or(&Value::Null);
    let levels = fetch_category_if_present(counts, "level", None)?;
    let walls = fetch_category_if_present(counts, "wall", None)?;
    let floors = fetch_category_if_present(counts, "floor", None)?;
    let roofs = fetch_category_if_present(counts, "roof", None)?;
    let (model, _) = build_bim_model(&inspect, &levels, &walls, &[], &[], &floors, &roofs, &[], &[], &[], &[], false);

    let evaluated = evaluate_model_thermal_envelope(&model, &cfg);
    let passed_count = evaluated.iter().filter(|e| e.passed).count();
    let failed_count = evaluated.len() - passed_count;

    let mut md = format!(
        "# RevCraft ISO 6946 Thermal Envelope Audit — {}\n\n\
         - **Target Code**: `{}` (max U: Wall {:.3} | Roof {:.3} | Floor {:.3} W/m²K)\n\
         - **Assumed Insulation**: Wall {:.0} mm (λ=0.035) | Roof {:.0} mm (λ=0.032) | Floor {:.0} mm (λ=0.035)\n\
         - **Summary**: **{} PASS** | **{} FAIL**\n",
        escape_md_cell(&model.project_name),
        cfg.thresholds.label,
        cfg.thresholds.max_wall_u,
        cfg.thresholds.max_roof_u,
        cfg.thresholds.max_floor_u,
        cfg.wall_insulation_mm,
        cfg.roof_insulation_mm,
        cfg.floor_insulation_mm,
        passed_count,
        failed_count,
    );
    if evaluated.is_empty() {
        md.push_str("\n_No walls, roofs, floors, or custom_layers provided._\n");
    } else {
        md.push_str(
            "\n| Assembly | Elements | Flow | Thickness (mm) | R_total (m²K/W) | R-IP | U-Value (W/m²K) | Max U | Status |\n\
             |---|---:|---|---:|---:|---:|---:|---:|---|\n",
        );
        for e in &evaluated {
            md.push_str(&format!(
                "| {} | {} | {:?} | {:.0} | {:.2} | R-{:.1} | {:.3} | {:.3} | **{}** |\n",
                escape_md_cell(&e.report.assembly_name),
                e.count,
                e.direction,
                e.report.total_thickness_m * 1000.0,
                e.report.r_total_m2kw,
                e.report.r_total_ip,
                e.report.u_value_w_m2k,
                e.target_u,
                if e.passed { "PASS" } else { "FAIL" },
            ));
        }
    }

    let assemblies_json: Vec<Value> = evaluated
        .iter()
        .map(|e| {
            json!({
                "kind": e.kind,
                "element_count": e.count,
                "heat_flow": e.direction,
                "target_max_u_w_m2k": e.target_u,
                "passed": e.passed,
                "report": e.report,
            })
        })
        .collect();

    Ok(json!({
        "solver": "revcraft_thermal_envelope_iso6946",
        "project": model.project_name,
        "code_preset": cfg.thresholds.label,
        "assumptions": {
            "wall_insulation_mm": cfg.wall_insulation_mm,
            "roof_insulation_mm": cfg.roof_insulation_mm,
            "floor_insulation_mm": cfg.floor_insulation_mm,
        },
        "passed_count": passed_count,
        "failed_count": failed_count,
        "all_pass": failed_count == 0,
        "assemblies": assemblies_json,
        "report": {
            "text": md,
            "format": "markdown"
        }
    }))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SvgViewMode {
    Plan,
    Hlr(ViewPreset),
}

struct PlanSvgParams {
    view_label: &'static str,
    mode: SvgViewMode,
    level: Option<String>,
    show_hidden: bool,
}

fn validate_plan_svg_params(params: &Value) -> Result<PlanSvgParams, String> {
    let (view_label, mode) = match params.get("view") {
        None | Some(Value::Null) => ("plan", SvgViewMode::Plan),
        Some(v) => match v.as_str().map(|s| s.trim().to_ascii_lowercase()).as_deref() {
            Some("plan") => ("plan", SvgViewMode::Plan),
            Some("north") => ("north", SvgViewMode::Hlr(ViewPreset::North)),
            Some("south") => ("south", SvgViewMode::Hlr(ViewPreset::South)),
            Some("east") => ("east", SvgViewMode::Hlr(ViewPreset::East)),
            Some("west") => ("west", SvgViewMode::Hlr(ViewPreset::West)),
            Some("section_aa") => ("section_aa", SvgViewMode::Hlr(ViewPreset::SectionAA)),
            _ => {
                return Err(format!(
                    "Invalid `view`: expected \"plan\", \"north\", \"south\", \"east\", \"west\", or \"section_aa\", got {v}"
                ));
            }
        },
    };
    let level = match params.get("level") {
        None | Some(Value::Null) => None,
        Some(v) => {
            let s = v.as_str().ok_or_else(|| format!("Invalid `level`: expected string, got {v}"))?.trim();
            if s.len() > 128 {
                return Err(format!("Invalid `level`: length {} exceeds 128 chars", s.len()));
            }
            if s.is_empty() { None } else { Some(s.to_string()) }
        }
    };
    let show_hidden = match params.get("show_hidden") {
        None | Some(Value::Null) => false,
        Some(v) => v.as_bool().ok_or_else(|| format!("Invalid `show_hidden`: expected boolean, got {v}"))?,
    };
    Ok(PlanSvgParams { view_label, mode, level, show_hidden })
}

#[inline(never)]
fn plan_svg_export(params: &Value) -> Result<Value, String> {
    let cfg = validate_plan_svg_params(params)?;
    let inspect = execute("inspect", &json!({ "brief": true }))?;
    let counts = inspect.get("counts").unwrap_or(&Value::Null);
    let levels = fetch_category_if_present(counts, "level", None)?;
    let walls = fetch_category_if_present(counts, "wall", None)?;
    let windows = fetch_category_if_present(counts, "window", None)?;
    let doors = fetch_category_if_present(counts, "door", None)?;
    let floors = fetch_category_if_present(counts, "floor", None)?;
    let columns = fetch_category_if_present(counts, "column", None)?;
    let (roofs, rooms, beams) = match cfg.mode {
        SvgViewMode::Plan => (Vec::new(), fetch_category_if_present(counts, "room", None)?, Vec::new()),
        SvgViewMode::Hlr(_) => {
            (fetch_category_if_present(counts, "roof", None)?, Vec::new(), fetch_category_if_present(counts, "beam", None)?)
        }
    };
    let (model, _) = build_bim_model(&inspect, &levels, &walls, &windows, &doors, &floors, &roofs, &rooms, &columns, &beams, &[], false);

    let svg = match cfg.mode {
        SvgViewMode::Plan => draw_floor_plan_svg(&model, cfg.level.as_deref()),
        SvgViewMode::Hlr(preset) => draw_hlr_section_svg(&model, preset, cfg.show_hidden),
    };

    Ok(json!({
        "solver": "revcraft_plan_svg_export",
        "project": model.project_name,
        "view": cfg.view_label,
        "level_filter": cfg.level,
        "show_hidden": cfg.show_hidden,
        "svg_bytes": svg.len(),
        "element_counts": {
            "levels": model.levels.len(),
            "walls": model.walls.len(),
            "windows": model.windows.len(),
            "doors": model.doors.len(),
            "floors": model.floors.len(),
            "roofs": model.roofs.len(),
            "rooms": model.rooms.len(),
            "columns": model.columns.len(),
            "beams": model.beams.len(),
        },
        "report": {
            "text": svg,
            "format": "svg"
        }
    }))
}

fn is_valid_formula_ident(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else { return false };
    if name.len() > 64 || !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

struct FormulaSolverParams {
    variables: BTreeMap<String, f64>,
    formulas: BTreeMap<String, String>,
    used_default_formulas: bool,
    include_model_metrics: bool,
}

fn validate_formula_solver_params(params: &Value) -> Result<FormulaSolverParams, String> {
    let include_model_metrics = match params.get("include_model_metrics") {
        None | Some(Value::Null) => true,
        Some(v) => v.as_bool().ok_or_else(|| format!("Invalid `include_model_metrics`: expected boolean, got {v}"))?,
    };
    let mut variables = BTreeMap::new();
    if let Some(obj) = params.get("variables")
        && !obj.is_null()
    {
        let map = obj.as_object().ok_or_else(|| "Invalid `variables`: expected JSON object".to_string())?;
        if map.len() > 64 {
            return Err(format!("Invalid `variables`: too many entries ({} > 64)", map.len()));
        }
        for (k, v) in map {
            if !is_valid_formula_ident(k) {
                return Err(format!("Invalid variable name `{k}`: expected [A-Za-z_][A-Za-z0-9_]* (<= 64 chars)"));
            }
            let num =
                v.as_f64().filter(|x| x.is_finite()).ok_or_else(|| format!("Invalid `variables.{k}`: expected finite number, got {v}"))?;
            variables.insert(k.clone(), num);
        }
    }
    let mut formulas = BTreeMap::new();
    let mut used_default_formulas = false;
    if let Some(obj) = params.get("formulas")
        && !obj.is_null()
    {
        let map = obj.as_object().ok_or_else(|| "Invalid `formulas`: expected JSON object".to_string())?;
        if map.len() > 64 {
            return Err(format!("Invalid `formulas`: too many entries ({} > 64)", map.len()));
        }
        for (k, v) in map {
            if !is_valid_formula_ident(k) {
                return Err(format!("Invalid formula name `{k}`: expected [A-Za-z_][A-Za-z0-9_]* (<= 64 chars)"));
            }
            let expr = v
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty() && s.len() <= 256)
                .ok_or_else(|| format!("Invalid `formulas.{k}`: expected non-empty string <= 256 chars"))?;
            formulas.insert(k.clone(), expr.to_string());
        }
    }
    if formulas.is_empty() {
        if !include_model_metrics {
            return Err("Invalid `formulas`: supply at least one formula when `include_model_metrics` is false".to_string());
        }
        used_default_formulas = true;
        formulas.insert("total_openings".to_string(), "window_count + door_count".to_string());
        formulas.insert("structural_frame_members".to_string(), "column_count + beam_count".to_string());
        formulas.insert("mep_segments".to_string(), "duct_count + pipe_count".to_string());
        formulas
            .insert("openings_per_wall".to_string(), "if(wall_count > 0, round(total_openings / wall_count * 100) / 100, 0)".to_string());
    }
    Ok(FormulaSolverParams { variables, formulas, used_default_formulas, include_model_metrics })
}

fn seed_model_metric_variables(counts: &Value, values: &mut BTreeMap<String, f64>) {
    for (cat, var_name) in [
        ("level", "level_count"),
        ("wall", "wall_count"),
        ("window", "window_count"),
        ("door", "door_count"),
        ("floor", "floor_count"),
        ("roof", "roof_count"),
        ("room", "room_count"),
        ("column", "column_count"),
        ("beam", "beam_count"),
        ("duct", "duct_count"),
        ("pipe", "pipe_count"),
    ] {
        let c = counts.get(cat).and_then(Value::as_u64).unwrap_or(0) as f64;
        values.entry(var_name.to_string()).or_insert(c);
    }
}

#[inline(never)]
fn parametric_formula_solver(params: &Value) -> Result<Value, String> {
    let cfg = validate_formula_solver_params(params)?;
    let mut values = cfg.variables.clone();
    let project_name = if cfg.include_model_metrics {
        let inspect = execute("inspect", &json!({ "brief": true }))?;
        let counts = inspect.get("counts").unwrap_or(&Value::Null);
        seed_model_metric_variables(counts, &mut values);
        inspect.get("name").and_then(Value::as_str).unwrap_or("BIMCraft Model").to_string()
    } else {
        "Standalone".to_string()
    };

    solve_formulas(&cfg.formulas, &mut values).map_err(|e| format!("Formula solver error: {e}"))?;

    let mut md = format!(
        "# RevCraft Parametric Formula Solver — {}\n\n\
         - **Formulas Evaluated**: {} ({})\n\
         - **Model Metrics Seeded**: `{}`\n\n\
         | Parameter | Formula | Resolved Value |\n\
         |---|---|---:|\n",
        escape_md_cell(&project_name),
        cfg.formulas.len(),
        if cfg.used_default_formulas { "default model KPI pack" } else { "user-supplied" },
        cfg.include_model_metrics,
    );
    for (name, expr) in &cfg.formulas {
        let val = values.get(name).copied().unwrap_or(0.0);
        md.push_str(&format!("| `{}` | `{}` | {:.4} |\n", escape_md_cell(name), escape_md_cell(expr), val));
    }

    Ok(json!({
        "solver": "revcraft_parametric_formula_solver",
        "project": project_name,
        "include_model_metrics": cfg.include_model_metrics,
        "used_default_formulas": cfg.used_default_formulas,
        "formulas_evaluated": cfg.formulas.len(),
        "resolved_values": values,
        "report": {
            "text": md,
            "format": "markdown"
        }
    }))
}

const MAX_DXF_BYTES: usize = 2 * 1024 * 1024;

fn validate_dxf_plan_params(params: &Value) -> Result<Option<String>, String> {
    match params.get("level") {
        None | Some(Value::Null) => Ok(None),
        Some(v) => {
            let s = v.as_str().ok_or_else(|| format!("Invalid `level`: expected string, got {v}"))?.trim();
            let char_len = s.chars().count();
            if char_len > 128 {
                return Err(format!("Invalid `level`: length {char_len} exceeds 128 chars"));
            }
            Ok(if s.is_empty() { None } else { Some(s.to_string()) })
        }
    }
}

#[inline(never)]
fn dxf_plan_export(params: &Value) -> Result<Value, String> {
    let level_filter = validate_dxf_plan_params(params)?;
    let inspect = execute("inspect", &json!({ "brief": true }))?;
    let counts = inspect.get("counts").unwrap_or(&Value::Null);
    let levels = fetch_category_if_present(counts, "level", None)?;
    let walls = fetch_category_if_present(counts, "wall", None)?;
    let windows = fetch_category_if_present(counts, "window", None)?;
    let doors = fetch_category_if_present(counts, "door", None)?;
    let rooms = fetch_category_if_present(counts, "room", None)?;
    let columns = fetch_category_if_present(counts, "column", None)?;
    let (model, _) = build_bim_model(&inspect, &levels, &walls, &windows, &doors, &[], &[], &rooms, &columns, &[], &[], false);

    let mut warnings = Vec::new();
    let matched_level = level_filter.as_deref().map(|lf| {
        let matched = model.levels.values().any(|l| l.name.eq_ignore_ascii_case(lf));
        if !matched {
            warnings.push(format!("Level filter `{lf}` did not match any level in model"));
        }
        matched
    });

    let dxf = export_dxf(&model, level_filter.as_deref());
    if dxf.len() > MAX_DXF_BYTES {
        return Err(format!(
            "DXF output ({} bytes) exceeds {} byte limit; pass a `level` filter to export a single floor",
            dxf.len(),
            MAX_DXF_BYTES
        ));
    }
    let line_count = dxf.lines().count();

    Ok(json!({
        "solver": "revcraft_dxf_plan_export",
        "project": model.project_name,
        "level_filter": level_filter,
        "matched_level": matched_level,
        "dxf_bytes": dxf.len(),
        "line_count": line_count,
        "model_element_counts": {
            "levels": model.levels.len(),
            "walls": model.walls.len(),
            "windows": model.windows.len(),
            "doors": model.doors.len(),
            "rooms": model.rooms.len(),
            "columns": model.columns.len(),
        },
        "warnings": warnings,
        "report": {
            "text": dxf,
            "format": "dxf"
        }
    }))
}

struct MepSegmentParams {
    medium: &'static str,
    is_water: bool,
    shape: &'static str,
    section: MepSection,
    flow_l_s: f64,
    roughness_mm: f64,
    max_velocity_m_s: f64,
    max_dp_pa_per_m: f64,
}

fn validate_mep_segment_params(params: &Value) -> Result<MepSegmentParams, String> {
    let (medium, is_water) = match params.get("medium") {
        None | Some(Value::Null) => ("air", false),
        Some(v) => match v.as_str().map(|s| s.trim().to_ascii_lowercase()).as_deref() {
            Some("air") => ("air", false),
            Some("water") => ("water", true),
            _ => return Err(format!("Invalid `medium`: expected \"air\" or \"water\", got {v}")),
        },
    };
    let shape = match params.get("shape") {
        None | Some(Value::Null) => "round",
        Some(v) => match v.as_str().map(|s| s.trim().to_ascii_lowercase()).as_deref() {
            Some("round") => "round",
            Some("rectangular") => "rectangular",
            _ => return Err(format!("Invalid `shape`: expected \"round\" or \"rectangular\", got {v}")),
        },
    };
    let (section, min_dim_mm) = if shape == "round" {
        let default_d = if is_water { 50.0 } else { 300.0 };
        let diameter_mm = parse_bounded_param(params, "diameter_mm", default_d, 10.0, 3000.0, " mm")?;
        (MepSection::Round { diameter_m: diameter_mm / 1000.0 }, diameter_mm)
    } else {
        let width_mm = parse_bounded_param(params, "width_mm", 400.0, 25.0, 3000.0, " mm")?;
        let height_mm = parse_bounded_param(params, "height_mm", 250.0, 25.0, 3000.0, " mm")?;
        (MepSection::Rectangular { width_m: width_mm / 1000.0, height_m: height_mm / 1000.0 }, width_mm.min(height_mm))
    };
    let default_flow = if is_water { 2.5 } else { 500.0 };
    let flow_l_s = parse_bounded_param(params, "flow_l_s", default_flow, 0.0, 100_000.0, " L/s")?;
    let default_roughness = if is_water { 0.045 } else { 0.09 };
    let roughness_mm = parse_bounded_param(params, "roughness_mm", default_roughness, 0.0, 20.0, " mm")?;
    if roughness_mm >= min_dim_mm {
        return Err(format!("Invalid `roughness_mm`: {roughness_mm} mm must be smaller than section dimension {min_dim_mm} mm"));
    }
    let default_vmax = if is_water { 2.4 } else { 8.0 };
    let max_velocity_m_s = parse_bounded_param(params, "max_velocity_m_s", default_vmax, 0.1, 50.0, " m/s")?;
    let default_dpmax = if is_water { 400.0 } else { 1.0 };
    let max_dp_pa_per_m = parse_bounded_param(params, "max_dp_pa_per_m", default_dpmax, 0.05, 5000.0, " Pa/m")?;
    Ok(MepSegmentParams { medium, is_water, shape, section, flow_l_s, roughness_mm, max_velocity_m_s, max_dp_pa_per_m })
}

#[inline(never)]
fn mep_segment_sizer(params: &Value) -> Result<Value, String> {
    let cfg = validate_mep_segment_params(params)?;
    let report = size_mep_segment(
        cfg.section,
        cfg.flow_l_s / 1000.0,
        cfg.is_water,
        cfg.roughness_mm / 1000.0,
        cfg.max_velocity_m_s,
        cfg.max_dp_pa_per_m,
    );
    let passed = report.velocity_ok && report.friction_ok;
    let mut warnings = Vec::new();
    let rel_roughness = if report.hydraulic_diameter_m > 0.0 { (cfg.roughness_mm / 1000.0) / report.hydraulic_diameter_m } else { 0.0 };
    if rel_roughness > 0.01 {
        warnings.push(format!("Relative roughness ε/Dh = {:.4} exceeds Swamee-Jain standard correlation range (≤ 0.01)", rel_roughness));
    }
    if report.reynolds > 0.0 && report.reynolds < 4000.0 {
        warnings.push(format!(
            "Flow is non-turbulent (Re = {:.0} < 4000); friction factor uses laminar/transitional approximation",
            report.reynolds
        ));
    }
    let dims = match cfg.section {
        MepSection::Round { diameter_m } => format!("Ø {:.1} mm", diameter_m * 1000.0),
        MepSection::Rectangular { width_m, height_m } => format!("{:.1} × {:.1} mm", width_m * 1000.0, height_m * 1000.0),
    };
    let mut md = format!(
        "# RevCraft MEP Segment Sizer (Darcy-Weisbach / Swamee-Jain)\n\n\
         - **Medium**: `{}` | **Section**: {} ({})\n\
         - **Flow**: {:.2} L/s | **Roughness**: {:.3} mm\n\
         - **Overall**: **{}**\n\n\
         | Metric | Value | Limit | Status |\n\
         |---|---:|---:|---|\n\
         | Hydraulic Diameter $D_h$ | {:.1} mm | — | — |\n\
         | Equivalent Diameter $D_e$ | {:.1} mm | — | — |\n\
         | Velocity | {:.3} m/s | ≤ {:.2} m/s | **{}** |\n\
         | Reynolds Number | {:.0} | — | {} |\n\
         | Darcy Friction Factor $f$ | {:.5} | — | — |\n\
         | Friction Loss | {:.3} Pa/m | ≤ {:.2} Pa/m | **{}** |\n",
        cfg.medium,
        dims,
        cfg.shape,
        cfg.flow_l_s,
        cfg.roughness_mm,
        if passed { "PASS" } else { "FAIL" },
        report.hydraulic_diameter_m * 1000.0,
        report.equivalent_diameter_m * 1000.0,
        report.velocity_m_s,
        cfg.max_velocity_m_s,
        if report.velocity_ok { "PASS" } else { "FAIL" },
        report.reynolds,
        if report.reynolds < 2300.0 {
            "Laminar"
        } else if report.reynolds < 4000.0 {
            "Transitional"
        } else {
            "Turbulent"
        },
        report.friction_factor,
        report.pressure_drop_pa_per_m,
        cfg.max_dp_pa_per_m,
        if report.friction_ok { "PASS" } else { "FAIL" },
    );
    if !warnings.is_empty() {
        md.push_str("\n### Engineering Notes\n");
        for w in &warnings {
            md.push_str(&format!("- {w}\n"));
        }
    }

    Ok(json!({
        "solver": "revcraft_mep_segment_sizer",
        "medium": cfg.medium,
        "shape": cfg.shape,
        "flow_l_s": cfg.flow_l_s,
        "roughness_mm": cfg.roughness_mm,
        "limits": {
            "max_velocity_m_s": cfg.max_velocity_m_s,
            "max_dp_pa_per_m": cfg.max_dp_pa_per_m,
        },
        "passed": passed,
        "warnings": warnings,
        "sizing": report,
        "report": {
            "text": md,
            "format": "markdown"
        }
    }))
}

const MAX_PDF_BYTES: usize = 2 * 1024 * 1024;

fn encode_base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

struct ClashLintParams {
    include_mep: bool,
    min_overlap_m3: f64,
}

fn validate_clash_lint_params(params: &Value) -> Result<ClashLintParams, String> {
    let include_mep = match params.get("include_mep") {
        None | Some(Value::Null) => true,
        Some(v) => v.as_bool().ok_or_else(|| format!("Invalid `include_mep`: expected boolean, got {v}"))?,
    };
    let min_overlap_m3 = parse_bounded_param(params, "min_overlap_m3", 0.0001, 0.0, 10.0, " m³")?;
    Ok(ClashLintParams { include_mep, min_overlap_m3 })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum LintSeverity {
    Error,
    Warning,
}

#[derive(Debug, Clone, Serialize)]
struct LintFinding {
    code: String,
    severity: LintSeverity,
    element: String,
    message: String,
}

#[derive(Debug, Clone, Serialize)]
struct ClashFinding {
    elem_a: String,
    cat_a: String,
    elem_b: String,
    cat_b: String,
    overlap_volume_m3: f64,
    penetration_mm: f64,
}

/// Analytical, fuel-safe BIM invariant lint + 15-axis 3D OBB-SAT clash detection.
/// Avoids CSG triangle meshing so it stays well within `wasmi`'s 20M instruction fuel cap.
fn run_clash_and_lint(model: &BimModel, min_overlap_m3: f64) -> (Vec<LintFinding>, Vec<ClashFinding>) {
    let mut issues = Vec::new();
    let mut clashes = Vec::new();

    if model.total_elements() == 0 {
        issues.push(LintFinding {
            code: "EMPTY_MODEL".to_string(),
            severity: LintSeverity::Error,
            element: "Model".to_string(),
            message: "BIM model contains no elements".to_string(),
        });
        return (issues, clashes);
    }

    // 1. Wall level & dimension checks
    for w in model.walls.values() {
        if !model.levels.contains_key(&w.level) {
            issues.push(LintFinding {
                code: "MISSING_LEVEL".to_string(),
                severity: LintSeverity::Error,
                element: w.name.clone(),
                message: format!("references unknown level '{}'", w.level),
            });
        }
        if w.length_m() < 1e-4 || w.height_m <= 0.0 || w.thickness_m <= 0.0 {
            issues.push(LintFinding {
                code: "NEGATIVE_DIMENSION".to_string(),
                severity: LintSeverity::Error,
                element: w.name.clone(),
                message: "wall has zero or negative length/height/thickness".to_string(),
            });
        }
    }

    // 2. Hosted door/window bounds & overlap checks
    let mut wall_openings: BTreeMap<String, Vec<(String, f64, f64)>> = BTreeMap::new();
    for d in model.doors.values() {
        match model.walls.get(&d.host_wall) {
            None => issues.push(LintFinding {
                code: "ORPHAN_HOSTED_ELEMENT".to_string(),
                severity: LintSeverity::Error,
                element: d.name.clone(),
                message: format!("door host wall '{}' does not exist", d.host_wall),
            }),
            Some(w) => {
                if d.offset_along_wall_m < -1e-6
                    || d.offset_along_wall_m + d.width_m > w.length_m() + 1e-6
                    || d.sill_m + d.height_m > w.height_m + 1e-6
                {
                    issues.push(LintFinding {
                        code: "HOST_OUT_OF_BOUNDS".to_string(),
                        severity: LintSeverity::Error,
                        element: d.name.clone(),
                        message: format!("door extends outside host wall '{}' (len={:.2}m, h={:.2}m)", w.name, w.length_m(), w.height_m),
                    });
                }
                wall_openings.entry(w.name.clone()).or_default().push((
                    d.name.clone(),
                    d.offset_along_wall_m,
                    d.offset_along_wall_m + d.width_m,
                ));
            }
        }
    }
    for win in model.windows.values() {
        match model.walls.get(&win.host_wall) {
            None => issues.push(LintFinding {
                code: "ORPHAN_HOSTED_ELEMENT".to_string(),
                severity: LintSeverity::Error,
                element: win.name.clone(),
                message: format!("window host wall '{}' does not exist", win.host_wall),
            }),
            Some(w) => {
                if win.offset_along_wall_m < -1e-6
                    || win.offset_along_wall_m + win.width_m > w.length_m() + 1e-6
                    || win.sill_m + win.height_m > w.height_m + 1e-6
                {
                    issues.push(LintFinding {
                        code: "HOST_OUT_OF_BOUNDS".to_string(),
                        severity: LintSeverity::Error,
                        element: win.name.clone(),
                        message: format!("window extends outside host wall '{}' (len={:.2}m, h={:.2}m)", w.name, w.length_m(), w.height_m),
                    });
                }
                wall_openings.entry(w.name.clone()).or_default().push((
                    win.name.clone(),
                    win.offset_along_wall_m,
                    win.offset_along_wall_m + win.width_m,
                ));
            }
        }
    }
    for (wall_name, mut ops) in wall_openings {
        ops.sort_by(|a, b| a.1.total_cmp(&b.1));
        for pair in ops.windows(2) {
            if pair[0].2 > pair[1].1 + 1e-4 {
                issues.push(LintFinding {
                    code: "OVERLAPPING_OPENINGS".to_string(),
                    severity: LintSeverity::Error,
                    element: format!("{} x {}", pair[0].0, pair[1].0),
                    message: format!("openings overlap on host wall '{wall_name}'"),
                });
            }
        }
    }

    // 3. Analytical 3D OBB-SAT cross-discipline clash detection (structural vs MEP, MEP vs MEP)
    let mut solids: Vec<(String, &'static str, bool, Aabb3, Obb3)> = Vec::new();
    let seg_aabb = |p0: Vec3, p1: Vec3, r: f64| -> Aabb3 {
        let min = Vec3::new(p0.x.min(p1.x) - r, p0.y.min(p1.y) - r, p0.z.min(p1.z) - r);
        let max = Vec3::new(p0.x.max(p1.x) + r, p0.y.max(p1.y) + r, p0.z.max(p1.z) + r);
        Aabb3::new(min, max)
    };

    for w in model.walls.values() {
        let z0 = model.level_elevation(&w.level).unwrap_or(0.0);
        let p0 = Vec3::new(w.start.x, w.start.y, z0 + w.height_m * 0.5);
        let p1 = Vec3::new(w.end.x, w.end.y, z0 + w.height_m * 0.5);
        if let Some(obb) = Obb3::from_segment(p0, p1, w.thickness_m, w.height_m) {
            let bb = seg_aabb(p0, p1, w.thickness_m.max(w.height_m) * 0.5);
            solids.push((w.name.clone(), "Wall", true, bb, obb));
        }
    }
    for c in model.columns.values() {
        let z0 = model.level_elevation(&c.base_level).unwrap_or(0.0);
        let min = Vec3::new(c.position.x - c.width_m * 0.5, c.position.y - c.depth_m * 0.5, z0);
        let max = Vec3::new(c.position.x + c.width_m * 0.5, c.position.y + c.depth_m * 0.5, z0 + c.height_m);
        solids.push((c.name.clone(), "Column", true, Aabb3::new(min, max), Obb3::from_aabb(min, max)));
    }
    for bm in model.beams.values() {
        if let Some(obb) = Obb3::from_segment(bm.start, bm.end, bm.width_m, bm.depth_m) {
            let bb = seg_aabb(bm.start, bm.end, bm.width_m.max(bm.depth_m) * 0.5);
            solids.push((bm.name.clone(), "Beam", true, bb, obb));
        }
    }
    for dt in model.ducts.values() {
        if let Some(obb) = Obb3::from_segment(dt.start, dt.end, dt.width_m, dt.height_m) {
            let bb = seg_aabb(dt.start, dt.end, dt.width_m.max(dt.height_m) * 0.5);
            solids.push((dt.name.clone(), "Duct", false, bb, obb));
        }
    }
    for pp in model.pipes.values() {
        if let Some(obb) = Obb3::from_segment(pp.start, pp.end, pp.diameter_m, pp.diameter_m) {
            let bb = seg_aabb(pp.start, pp.end, pp.diameter_m * 0.5);
            solids.push((pp.name.clone(), "Pipe", false, bb, obb));
        }
    }

    const MEP_CLEARANCE_M: f64 = 0.05;
    for i in 0..solids.len() {
        for j in (i + 1)..solids.len() {
            let (ref na, ca, is_struct_a, ba, obb_a) = solids[i];
            let (ref nb, cb, is_struct_b, bb, obb_b) = solids[j];
            if is_struct_a && is_struct_b {
                continue;
            }
            // Cheap broad-phase AABB pre-filter expanded by MEP_CLEARANCE_M to protect wasmi fuel on larger models.
            if ba.max.x + MEP_CLEARANCE_M < bb.min.x
                || bb.max.x + MEP_CLEARANCE_M < ba.min.x
                || ba.max.y + MEP_CLEARANCE_M < bb.min.y
                || bb.max.y + MEP_CLEARANCE_M < ba.min.y
                || ba.max.z + MEP_CLEARANCE_M < bb.min.z
                || bb.max.z + MEP_CLEARANCE_M < ba.min.z
            {
                continue;
            }
            let (sat_dist, _) = obb_sat_distance(&obb_a, &obb_b);
            let mut reported_hard = false;
            if sat_dist < -1e-4 {
                let vol = ba.overlap_volume(bb, 1e-4).max(sat_dist.abs().powi(3));
                if vol >= min_overlap_m3 {
                    let pen_mm = sat_dist.abs() * 1000.0;
                    clashes.push(ClashFinding {
                        elem_a: na.clone(),
                        cat_a: ca.to_string(),
                        elem_b: nb.clone(),
                        cat_b: cb.to_string(),
                        overlap_volume_m3: vol,
                        penetration_mm: pen_mm,
                    });
                    issues.push(LintFinding {
                        code: "HARD_CLASH".to_string(),
                        severity: LintSeverity::Warning,
                        element: format!("{na} x {nb}"),
                        message: format!("3D OBB-SAT hard clash (penetration={pen_mm:.1}mm, vol~={vol:.4} m3)"),
                    });
                    reported_hard = true;
                }
            }
            if !reported_hard && sat_dist < MEP_CLEARANCE_M && is_struct_a != is_struct_b {
                issues.push(LintFinding {
                    code: "CLEARANCE_CLASH".to_string(),
                    severity: LintSeverity::Warning,
                    element: format!("{na} x {nb}"),
                    message: format!(
                        "MEP-to-structure clearance {:.1}mm < {:.0}mm minimum",
                        sat_dist.max(0.0) * 1000.0,
                        MEP_CLEARANCE_M * 1000.0
                    ),
                });
            }
        }
    }

    (issues, clashes)
}

#[inline(never)]
fn clash_lint_audit(params: &Value) -> Result<Value, String> {
    let cfg = validate_clash_lint_params(params)?;
    let inspect = execute("inspect", &json!({ "brief": true }))?;
    let counts = inspect.get("counts").unwrap_or(&Value::Null);
    let levels = fetch_category_if_present(counts, "level", None)?;
    let walls = fetch_category_if_present(counts, "wall", None)?;
    let windows = fetch_category_if_present(counts, "window", None)?;
    let doors = fetch_category_if_present(counts, "door", None)?;
    let columns = fetch_category_if_present(counts, "column", None)?;
    let beams = fetch_category_if_present(counts, "beam", None)?;
    let empty: Vec<Value> = Vec::new();
    let (mut model, _) =
        build_bim_model(&inspect, &levels, &walls, &windows, &doors, &empty, &empty, &empty, &columns, &beams, &empty, false);
    if cfg.include_mep {
        let ducts = fetch_category_if_present(counts, "duct", None)?;
        let pipes = fetch_category_if_present(counts, "pipe", None)?;
        let _ = populate_mep_elements(&mut model, &inspect, &levels, &ducts, &pipes, 250.0, 2.5);
    }

    let (issues, clashes) = run_clash_and_lint(&model, cfg.min_overlap_m3);
    let error_count = issues.iter().filter(|i| i.severity == LintSeverity::Error).count();
    let warning_count = issues.iter().filter(|i| i.severity == LintSeverity::Warning).count();
    let passed = error_count == 0 && clashes.is_empty();

    let mut md = format!(
        "# RevCraft 3D Clash & BIM Lint Audit\n\n\
         - **Project**: {} | **Elements**: {} | **MEP Included**: {}\n\
         - **Overall**: **{}** | **Errors**: {} | **Warnings**: {} | **Clashes (≥ {:.4} m³)**: {}\n",
        escape_md_cell(&model.project_name),
        model.total_elements(),
        if cfg.include_mep { "yes" } else { "no" },
        if passed { "PASS" } else { "FAIL" },
        error_count,
        warning_count,
        cfg.min_overlap_m3,
        clashes.len(),
    );
    if !issues.is_empty() {
        md.push_str("\n## BIM Invariant Findings\n\n| Severity | Code | Element | Message |\n|---|---|---|---|\n");
        for i in issues.iter().take(50) {
            let sev = match i.severity {
                LintSeverity::Error => "ERROR",
                LintSeverity::Warning => "WARN",
            };
            md.push_str(&format!(
                "| {sev} | `{}` | {} | {} |\n",
                escape_md_cell(&i.code),
                escape_md_cell(&i.element),
                escape_md_cell(&i.message),
            ));
        }
    }
    if !clashes.is_empty() {
        md.push_str(
            "\n## 3D OBB-SAT Clashes\n\n| Element A | Category A | Element B | Category B | Penetration (mm) | Overlap (m³) |\n|---|---|---|---|---:|---:|\n",
        );
        for c in clashes.iter().take(50) {
            md.push_str(&format!(
                "| {} | {} | {} | {} | {:.1} | {:.4} |\n",
                escape_md_cell(&c.elem_a),
                escape_md_cell(&c.cat_a),
                escape_md_cell(&c.elem_b),
                escape_md_cell(&c.cat_b),
                c.penetration_mm,
                c.overlap_volume_m3,
            ));
        }
    }

    Ok(json!({
        "solver": "revcraft_clash_lint_audit",
        "project": model.project_name,
        "total_elements": model.total_elements(),
        "include_mep": cfg.include_mep,
        "min_overlap_m3": cfg.min_overlap_m3,
        "passed": passed,
        "error_count": error_count,
        "warning_count": warning_count,
        "clash_count": clashes.len(),
        "issues": issues,
        "clashes": clashes,
        "report": {
            "text": md,
            "format": "markdown"
        }
    }))
}

struct PdfSheetParams {
    sheet_key: &'static str,
    sheet_size: SheetSize,
    level_filter: Option<String>,
    include_base64: bool,
}

fn validate_pdf_sheet_params(params: &Value) -> Result<PdfSheetParams, String> {
    let (sheet_key, sheet_size) = match params.get("sheet_size") {
        None | Some(Value::Null) => ("arch-d", SheetSize::ArchD),
        Some(v) => match v.as_str().map(|s| s.trim().to_ascii_lowercase()).as_deref() {
            Some("arch-d") => ("arch-d", SheetSize::ArchD),
            Some("ansi-d") => ("ansi-d", SheetSize::AnsiD),
            Some("a1") => ("a1", SheetSize::A1),
            Some("a3") => ("a3", SheetSize::A3),
            _ => return Err(format!("Invalid `sheet_size`: expected \"arch-d\", \"ansi-d\", \"a1\", or \"a3\", got {v}")),
        },
    };
    let level_filter = validate_dxf_plan_params(params)?;
    let include_base64 = match params.get("include_base64") {
        None | Some(Value::Null) => true,
        Some(v) => v.as_bool().ok_or_else(|| format!("Invalid `include_base64`: expected boolean, got {v}"))?,
    };
    Ok(PdfSheetParams { sheet_key, sheet_size, level_filter, include_base64 })
}

#[inline(never)]
fn pdf_sheet_export(params: &Value) -> Result<Value, String> {
    let cfg = validate_pdf_sheet_params(params)?;
    let inspect = execute("inspect", &json!({ "brief": true }))?;
    let counts = inspect.get("counts").unwrap_or(&Value::Null);
    let levels = fetch_category_if_present(counts, "level", None)?;
    let walls = fetch_category_if_present(counts, "wall", None)?;
    let windows = fetch_category_if_present(counts, "window", None)?;
    let doors = fetch_category_if_present(counts, "door", None)?;
    let rooms = fetch_category_if_present(counts, "room", None)?;
    let columns = fetch_category_if_present(counts, "column", None)?;
    let (model, _) = build_bim_model(&inspect, &levels, &walls, &windows, &doors, &[], &[], &rooms, &columns, &[], &[], false);

    let mut warnings = Vec::new();
    let matched_level = cfg.level_filter.as_deref().map(|lf| {
        let matched = model.levels.values().any(|l| l.name.eq_ignore_ascii_case(lf));
        if !matched {
            warnings.push(format!("Level filter `{lf}` did not match any level in model"));
        }
        matched
    });

    let pdf_bytes = export_sheet_pdf(&model, cfg.level_filter.as_deref(), cfg.sheet_size);
    if pdf_bytes.len() > MAX_PDF_BYTES {
        return Err(format!(
            "PDF output ({} bytes) exceeds {} byte limit; pass a `level` filter to export a single floor",
            pdf_bytes.len(),
            MAX_PDF_BYTES
        ));
    }
    let (w_pt, h_pt) = cfg.sheet_size.dims_pt();
    let pdf_base64 = if cfg.include_base64 { Some(encode_base64(&pdf_bytes)) } else { None };
    let mut md = format!(
        "# RevCraft Vector PDF Architectural Sheet\n\n\
         - **Project**: {} | **Sheet**: {} (`{:.0} × {:.0} pt`)\n\
         - **Level Filter**: {} | **PDF Size**: {} bytes (compressed `/FlateDecode`)\n\
         - **Model Elements**: {} walls, {} doors, {} windows, {} rooms, {} columns\n",
        escape_md_cell(&model.project_name),
        cfg.sheet_size.label(),
        w_pt,
        h_pt,
        escape_md_cell(cfg.level_filter.as_deref().unwrap_or("All Levels")),
        pdf_bytes.len(),
        model.walls.len(),
        model.doors.len(),
        model.windows.len(),
        model.rooms.len(),
        model.columns.len(),
    );
    if !warnings.is_empty() {
        md.push_str("\n### Warnings\n");
        for w in &warnings {
            md.push_str(&format!("- {}\n", escape_md_cell(w)));
        }
    }

    Ok(json!({
        "solver": "revcraft_pdf_sheet_export",
        "project": model.project_name,
        "sheet_size": cfg.sheet_key,
        "sheet_label": cfg.sheet_size.label(),
        "sheet_dims_pt": [w_pt, h_pt],
        "level_filter": cfg.level_filter,
        "matched_level": matched_level,
        "pdf_bytes": pdf_bytes.len(),
        "pdf_base64": pdf_base64,
        "model_element_counts": {
            "levels": model.levels.len(),
            "walls": model.walls.len(),
            "windows": model.windows.len(),
            "doors": model.doors.len(),
            "rooms": model.rooms.len(),
            "columns": model.columns.len(),
        },
        "warnings": warnings,
        "report": {
            "text": md,
            "format": "markdown"
        }
    }))
}

#[inline(never)]
fn engineering_audit(params: &Value) -> Result<Value, String> {
    // Skip room daylight fetch in the combined 6-solver audit so large models stay comfortably within wasmi's 20M fuel budget
    // (explicitly disclosed via rooms_total/rooms_sampled/rooms_truncated; run `bem_daylight` for room-by-room daylight).
    let mep_defaults = MepNetworkParams::default();
    let (mut model, summary, host_room_count, ducts_defaulted, pipes_defaulted) = load_model_from_host_with_mep(
        true,
        true,
        true,
        Some(0),
        true,
        mep_defaults.default_duct_airflow_lps,
        mep_defaults.default_pipe_flow_lps,
    )?;
    let rooms_sampled = model.rooms.len();
    let rooms_truncated = host_room_count > rooms_sampled;
    let preset = parse_preset(params);
    let cci = parse_pos_param(params, "cci", 1.0)?;

    // 1. ISO 13790 BEM + BRE Daylight (uses floors & roofs before we clear them for 1D frame FEA)
    let bem = analyze_model_bem(&model, preset);

    // 2. 4D/5D CPM/EVM (uses floors & roofs before we clear them)
    let sched = synthesize_schedule_from_model(&model, cci).map_err(|e| format!("4D/5D CPM synthesis failed: {e}"))?;

    // 3. BS 8666:2020 Bar Bending Schedule (uses walls, floors, columns, beams, footings before clearing shells)
    let bbs = generate_bbs_for_model(&model, RoundingMode::Ceil25, true);
    let bbs_warnings: usize = bbs.rows.iter().map(|r| r.warnings.len()).sum();

    // 4. Eurocode 2 (EN 1992-1-1) ULS/SLS Structural Code Check (single-code in combined 8-solver audit for WASM fuel safety;
    // run `structural_code_check` for dual EC2 + ACI 318-19)
    let (audit_fck, fck_source, fck_note) = resolve_audit_concrete_fck(params);
    let (code_md_cell, code_json) = match audit_fck {
        Some(f_ck_mpa) => {
            let code_cfg =
                StructuralCodeParams { code: DesignCode::Eurocode2, f_ck_mpa, f_yk_mpa: 500.0, cover_mm: 35.0, beam_udl_kn_m: None };
            let code_rep = evaluate_structural_codes(&model, code_cfg);
            (
                format!(
                    "{} / {} ({} PASS / {} FAIL; f_ck={:.0} MPa)",
                    code_rep.beams.len(),
                    code_rep.columns.len(),
                    code_rep.total_pass,
                    code_rep.total_fail,
                    f_ck_mpa
                ),
                json!({
                    "status": "checked",
                    "code": format!("{:?}", code_rep.code),
                    "f_ck_mpa": f_ck_mpa,
                    "f_ck_source": fck_source,
                    "reinforcement_source": "baseline_assumed",
                    "beams_checked": code_rep.beams.len(),
                    "columns_checked": code_rep.columns.len(),
                    "total_pass": code_rep.total_pass,
                    "total_fail": code_rep.total_fail,
                    "all_pass": code_rep.total_fail == 0,
                }),
            )
        }
        None => {
            let reason = fck_note.unwrap_or_else(|| "Skipped RC code check for non-concrete grade".into());
            (
                reason.clone(),
                json!({
                    "status": fck_source,
                    "reason": reason,
                }),
            )
        }
    };

    // 5. MEP Network Hydraulics (Todini-Pilati GGA) & ASHRAE Ch. 21 Equal-Friction Duct Sizing
    let (mep_md_cell, mep_json) = if summary.ducts == 0 && summary.pipes == 0 {
        (
            "None in model (0 ducts / 0 pipes)".to_string(),
            json!({
                "status": "no_mep_elements",
                "ducts_analyzed": 0,
                "pipes_analyzed": 0,
            }),
        )
    } else {
        match evaluate_mep_network(&model, mep_defaults) {
            Ok(bundle) => {
                let pipe_min_head = bundle.pipe_network.as_ref().and_then(|p| {
                    p.nodes
                        .iter()
                        .filter(|n| !n.is_reservoir)
                        .map(|n| n.pressure_head_m)
                        .reduce(f64::min)
                        .or_else(|| p.nodes.iter().map(|n| n.pressure_head_m).reduce(f64::min))
                });
                let pipe_summary = bundle.pipe_network.as_ref().map(|p| {
                    let min_h = pipe_min_head.unwrap_or(0.0);
                    format!("{} pipes ({}, min head={min_h:.1} m)", p.links.len(), if p.converged { "converged" } else { "unconverged" },)
                });
                let duct_summary = bundle.duct_sizing.as_ref().map(|d| {
                    format!(
                        "{} ducts (fan static {:.1} Pa / total {:.1} Pa)",
                        d.segments.len(),
                        d.fan_static_pressure_pa,
                        d.fan_total_pressure_pa
                    )
                });
                let base_cell = match (pipe_summary, duct_summary) {
                    (Some(p), Some(d)) => format!("{p}; {d}"),
                    (Some(p), None) => p,
                    (None, Some(d)) => d,
                    (None, None) => "0 analyzable segments".to_string(),
                };
                let flow_note =
                    format_mep_default_flow_suffix(ducts_defaulted, summary.ducts, pipes_defaulted, summary.pipes, mep_defaults);
                let cell = format!("{base_cell}{flow_note}");
                (
                    cell,
                    json!({
                        "status": "solved",
                        "ducts_analyzed": summary.ducts,
                        "pipes_analyzed": summary.pipes,
                        "ducts_used_default_flow": ducts_defaulted,
                        "pipes_used_default_flow": pipes_defaulted,
                        "reservoir_head_m": mep_defaults.reservoir_head_m,
                        "target_friction_pa_m": mep_defaults.target_friction_pa_m,
                        "default_duct_airflow_lps": mep_defaults.default_duct_airflow_lps,
                        "default_pipe_flow_lps": mep_defaults.default_pipe_flow_lps,
                        "pipe_converged": bundle.pipe_network.as_ref().map(|p| p.converged),
                        "pipe_min_pressure_head_m": pipe_min_head.map(|h| (h * 100.0).round() / 100.0),
                        "duct_fan_static_pa": bundle.duct_sizing.as_ref().map(|d| (d.fan_static_pressure_pa * 100.0).round() / 100.0),
                        "duct_fan_total_pa": bundle.duct_sizing.as_ref().map(|d| (d.fan_total_pressure_pa * 100.0).round() / 100.0),
                    }),
                )
            }
            Err(err) => (
                format!("ERROR — {err}"),
                json!({
                    "status": "error",
                    "ducts_analyzed": summary.ducts,
                    "pipes_analyzed": summary.pipes,
                    "diagnostic": err,
                }),
            ),
        }
    };

    // 6. CSI MasterFormat QTO (Div 03–23 on already-loaded elements; zero extra host calls for fuel safety)
    let qto = compute_qto(&model, cci);
    let qto_md_cell = format!(
        "{} divisions | ${:.0} (AACE Class 5: ${:.0}–${:.0}; doors/rooms omitted for WASM fuel — run `quantity_takeoff`)",
        qto.items.len(),
        qto.direct_total_usd,
        qto.band_low_85pct_usd,
        qto.band_high_125pct_usd,
    );

    // 7. IBC 2024 / ACI Beam L/d Code Screening (explicit beams only; run `code_compliance` for doors/stairs/rooms ADA + SARIF)
    let (code_screen_passed, code_screen_err, code_screen_warn, code_screen_md_cell) = if summary.structural_mode == "explicit" {
        let cs = check_building_code(&model, false);
        let cell = format!(
            "{} PASS / {} ERR / {} WARN (beams only; run `code_compliance` for doors/stairs/rooms + SARIF)",
            cs.passed_count, cs.failed_errors, cs.warnings,
        );
        (cs.passed_count, cs.failed_errors, cs.warnings, cell)
    } else {
        (0, 0, 0, "0 explicit beams (run `code_compliance` for doors/stairs/rooms + SARIF)".to_string())
    };

    // 8. 3D FEA (1D frame solve in combined audit; clear surface shells in-place to stay well under 20M wasmi fuel)
    model.walls.clear();
    model.floors.clear();
    model.roofs.clear();
    let mut saf = extract_saf_model(&model, 0.05, "Fixed");
    let self_weight_factor = parse_non_neg_param(params, "self_weight_factor", 1.35)?;
    let host_materials = extract_host_materials(params);
    let mat_report = apply_material_properties(&mut saf, &host_materials, params, self_weight_factor);
    let fea_opts = FeaLoadOptions {
        beam_udl_kn_m: 25.0,
        self_weight_factor,
        p_delta: false,
        p_delta_max_iters: 1,
        modal_modes: 0,
        lateral_x_kn: 25.0,
        ..FeaLoadOptions::default()
    };
    let fea_res = solve_saf_fea(&saf, &fea_opts);

    let (fea_nodes, fea_members, fea_supports, fea_disp_str, fea_json) = match fea_res {
        Ok(fea) => {
            let disp_mm = (fea.max_displacement_mm * 1000.0).round() / 1000.0;
            let freq_hz = fea.modes.first().map(|m| (m.freq_hz * 1000.0).round() / 1000.0);
            (
                fea.node_count,
                fea.members.len(),
                fea.reactions.len(),
                format!("{disp_mm:.3} mm"),
                json!({
                    "status": "solved",
                    "nodes": fea.node_count,
                    "members": fea.members.len(),
                    "supports": fea.reactions.len(),
                    "max_displacement_mm": disp_mm,
                    "fundamental_freq_hz": freq_hz,
                    "unfactored_self_weight_kn": mat_report.unfactored_self_weight_kn,
                    "factored_self_weight_kn": mat_report.factored_self_weight_kn,
                    "materials_applied": mat_report.materials_applied,
                    "unknown_grades": mat_report.unknown_grades,
                }),
            )
        }
        Err(err) => {
            let diag = format!("{err} (run `fea_check` for shear-wall-braced P-Delta diagnosis)");
            (
                saf.point_connections.len(),
                saf.curve_members.len(),
                saf.point_supports.len(),
                format!("UNSTABLE — {diag}"),
                json!({
                    "status": "unstable_mechanism",
                    "nodes": saf.point_connections.len(),
                    "members": saf.curve_members.len(),
                    "supports": saf.point_supports.len(),
                    "diagnostic": diag,
                }),
            )
        }
    };

    let md = format!(
        "# RevCraft Executive Engineering Audit — {}\n\n\
         | Discipline | Metric | Result |\n\
         |---|---|---|\n\
         | **3D FEA** (`{}`) | Nodes / Members / Supports | {} / {} / {} |\n\
         | **3D FEA** | Max Displacement / Stability | {} |\n\
         | **3D FEA** | 1D Self-Weight (Unfactored / ×{:.2}) | {:.2} kN / {:.2} kN |\n\
         | **BS 8666:2020 Rebar** | Bar Marks / Total Mass / Warnings | {} / {:.1} kg / {} |\n\
         | **EC2 / ACI 318-19 Code** | Beams / Columns (PASS / FAIL) | {} |\n\
         | **BEM ({:?})** | Site EUI | {:.2} kWh/m²·yr ({:.2} kBtu/ft²·yr) |\n\
         | **BEM** | Envelope Compliance / WWR | {} / {:.1}% |\n\
         | **BRE Daylight** | Screened Rooms | {} |\n\
         | **4D/5D CPM** | Duration / Budget | {:.1} days / ${:.2} |\n\
         | **4D/5D CPM** | Critical Path | `{}` |\n\
         | **MEP Hydraulics & HVAC** | Pipes / Ducts | {} |\n\
         | **IBC 2024 / ADA Code** | Screening (Beams) | {} |\n\
         | **CSI MasterFormat QTO** | Direct Est. / AACE Band | {} |\n\n\
         _Run `fea_check`, `rebar_schedule`, `structural_code_check`, `bem_daylight`, `schedule_4d5d`, `mep_network_analysis`, `code_compliance`, or `quantity_takeoff` individually for full member, bar-mark, SARIF, CSV, and hydraulic tables._",
        model.project_name,
        summary.structural_mode,
        fea_nodes,
        fea_members,
        fea_supports,
        fea_disp_str,
        mat_report.self_weight_factor,
        mat_report.unfactored_self_weight_kn,
        mat_report.factored_self_weight_kn,
        bbs.rows.len(),
        bbs.grand_total_mass_kg,
        bbs_warnings,
        code_md_cell,
        preset,
        bem.site_eui_kwh_m2_yr,
        bem.site_eui_kbtu_ft2_yr,
        if bem.envelope.all_pass { "PASS" } else { "FAIL" },
        bem.envelope.wwr_pct,
        format_daylight_rooms_summary(bem.daylight_rooms.len(), host_room_count),
        sched.project_duration_days,
        sched.total_budget_usd,
        sched.critical_path.join(" -> "),
        mep_md_cell,
        code_screen_md_cell,
        qto_md_cell,
    );

    Ok(json!({
        "solver": "revcraft_engineering_audit",
        "project": model.project_name,
        "structural_mode": summary.structural_mode,
        "fea": fea_json,
        "rebar_schedule": {
            "standard": bbs.standard,
            "bar_mark_count": bbs.rows.len(),
            "grand_total_mass_kg": (bbs.grand_total_mass_kg * 100.0).round() / 100.0,
            "warnings_count": bbs_warnings,
        },
        "structural_code": code_json,
        "bem": {
            "site_eui_kwh_m2_yr": (bem.site_eui_kwh_m2_yr * 100.0).round() / 100.0,
            "site_eui_kbtu_ft2_yr": (bem.site_eui_kbtu_ft2_yr * 100.0).round() / 100.0,
            "envelope_all_pass": bem.envelope.all_pass,
            "daylight_rooms": bem.daylight_rooms.len(),
            "rooms_total": host_room_count,
            "rooms_sampled": rooms_sampled,
            "rooms_truncated": rooms_truncated,
        },
        "schedule_4d5d": {
            "total_duration_days": sched.project_duration_days,
            "total_budget_usd": (sched.total_budget_usd * 100.0).round() / 100.0,
            "critical_path": sched.critical_path,
        },
        "mep_network": mep_json,
        "code_compliance": {
            "profile": "IBC-2024+ADA-2010",
            "scope": "beams_only_fuel_budgeted",
            "passed_count": code_screen_passed,
            "failed_errors": code_screen_err,
            "warnings": code_screen_warn,
            "all_pass": code_screen_err == 0,
            "doors_omitted": true,
            "stairs_omitted": true,
            "rooms_omitted": host_room_count > 0,
        },
        "quantity_takeoff": {
            "cci": qto.cci,
            "currency": qto.currency,
            "divisions_count": qto.items.len(),
            "direct_total_usd": (qto.direct_total_usd * 100.0).round() / 100.0,
            "band_low_85pct_usd": (qto.band_low_85pct_usd * 100.0).round() / 100.0,
            "band_high_125pct_usd": (qto.band_high_125pct_usd * 100.0).round() / 100.0,
            "doors_omitted": true,
            "rooms_omitted": host_room_count > 0,
        },
        "report": {
            "text": md,
            "format": "markdown"
        }
    }))
}

#[allow(unsafe_code)]
mod wasm_exports {
    use super::{
        bem_daylight, clash_lint_audit, code_compliance, dxf_plan_export, engineering_audit, fea_check, mep_network_analysis,
        mep_segment_sizer, parametric_formula_solver, pdf_sheet_export, plan_svg_export, quantity_takeoff, rebar_schedule,
        saf_analytical_export, schedule_4d5d, structural_code_check, thermal_envelope_check,
    };

    bimcraft_plugin_sdk::export! {
        "fea_check" => fea_check,
        "bem_daylight" => bem_daylight,
        "schedule_4d5d" => schedule_4d5d,
        "rebar_schedule" => rebar_schedule,
        "structural_code_check" => structural_code_check,
        "mep_network_analysis" => mep_network_analysis,
        "code_compliance" => code_compliance,
        "quantity_takeoff" => quantity_takeoff,
        "saf_analytical_export" => saf_analytical_export,
        "thermal_envelope_check" => thermal_envelope_check,
        "plan_svg_export" => plan_svg_export,
        "parametric_formula_solver" => parametric_formula_solver,
        "dxf_plan_export" => dxf_plan_export,
        "mep_segment_sizer" => mep_segment_sizer,
        "clash_lint_audit" => clash_lint_audit,
        "pdf_sheet_export" => pdf_sheet_export,
        "engineering_audit" => engineering_audit,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adapter_converts_sample_house_json_and_runs_all_three_solvers() {
        let inspect = json!({
            "name": "Sample House",
            "units": "mm",
            "levels": [
                { "name": "Level 1", "elevation": 0.0 },
                { "name": "Level 2", "elevation": 3000.0 }
            ]
        });
        let levels = vec![
            json!({ "guid": "lvl1", "name": "Level 1", "elevation": 0.0 }),
            json!({ "guid": "lvl2", "name": "Level 2", "elevation": 3000.0 }),
        ];
        let walls = vec![
            json!({ "id": 1, "guid": "w1", "level": "lvl1", "start": [0.0, 0.0], "end": [10000.0, 0.0], "height": 3000.0, "thickness": 300.0, "type": "Exterior - 300mm" }),
            json!({ "id": 2, "guid": "w2", "level": "lvl1", "start": [10000.0, 0.0], "end": [10000.0, 7000.0], "height": 3000.0, "thickness": 300.0, "type": "Exterior - 300mm" }),
            json!({ "id": 3, "guid": "w3", "level": "lvl1", "start": [10000.0, 7000.0], "end": [0.0, 7000.0], "height": 3000.0, "thickness": 300.0, "type": "Exterior - 300mm" }),
            json!({ "id": 4, "guid": "w4", "level": "lvl1", "start": [0.0, 7000.0], "end": [0.0, 0.0], "height": 3000.0, "thickness": 300.0, "type": "Exterior - 300mm" }),
        ];
        let windows = vec![
            json!({ "id": 10, "host": "w1", "offset": 2000.0, "width": 1500.0, "height": 1500.0, "sill": 900.0, "type": "1500 x 1500" }),
        ];
        let floors = vec![json!({
            "id": 20, "level": "lvl1", "thickness": 200.0,
            "boundary": [[0.0, 0.0], [10000.0, 0.0], [10000.0, 7000.0], [0.0, 7000.0]]
        })];
        let roofs = vec![json!({
            "id": 21, "level": "lvl2", "thickness": 300.0, "slope": 30.0,
            "boundary": [[0.0, 0.0], [10000.0, 0.0], [10000.0, 7000.0], [0.0, 7000.0]]
        })];
        let rooms = vec![json!({
            "id": 30, "level": "lvl1", "name": "Living", "number": "1",
            "area_m2": 70.0, "perimeter_m": 34.0, "point": [5000.0, 3500.0], "unbounded_height": 2700.0
        })];

        let (model, summary) = build_bim_model(&inspect, &levels, &walls, &[], &windows, &floors, &roofs, &rooms, &[], &[], &[], true);
        assert_eq!(summary.structural_mode, "bearing_wall_equivalent");
        assert_eq!(model.walls.len(), 4);
        assert_eq!(model.columns.len(), 4);
        assert_eq!(model.beams.len(), 4);

        let saf = extract_saf_model(&model, 0.05, "Fixed");
        let fea = solve_saf_fea(&saf, &FeaLoadOptions::default()).unwrap_or_else(|e| unreachable!("FEA failed: {e}"));
        assert!(fea.node_count >= 8);

        let bem = analyze_model_bem(&model, EnvelopePreset::Nycecc2020Zone4A);
        assert!(bem.site_eui_kwh_m2_yr > 0.0);

        let sched = synthesize_schedule_from_model(&model, 1.0).unwrap_or_else(|e| unreachable!("CPM failed: {e}"));
        assert!(sched.project_duration_days > 0.0);
        assert!(sched.total_budget_usd > 0.0);

        let bbs = generate_bbs_for_model(&model, RoundingMode::Ceil25, true);
        assert!(!bbs.rows.is_empty(), "BBS should emit bar marks for columns/beams/slabs");
        assert!(bbs.grand_total_mass_kg > 0.0);
        assert!(bbs_to_markdown(&bbs).contains("BS 8666"));
        assert!(bbs_to_csv(&bbs).contains("BarMark"));
    }

    #[test]
    fn parse_rounding_mode_validates_inputs() {
        assert_eq!(parse_rounding_mode(&json!({})).unwrap(), RoundingMode::Ceil25);
        assert_eq!(parse_rounding_mode(&json!({"rounding": "ceil25"})).unwrap(), RoundingMode::Ceil25);
        assert_eq!(parse_rounding_mode(&json!({"rounding": "nearest25"})).unwrap(), RoundingMode::Nearest25);
        assert_eq!(parse_rounding_mode(&json!({"rounding": "nearest"})).unwrap(), RoundingMode::Nearest25);
        assert!(parse_rounding_mode(&json!({"rounding": "bogus"})).is_err());
        assert!(parse_rounding_mode(&json!({"rounding": 25})).is_err());
    }

    #[test]
    fn validate_rebar_params_enforces_bs8666_clause_7_2_and_format() {
        // Default: Ceil25, strict=true, markdown
        assert_eq!(validate_rebar_params(&json!({})).unwrap(), (RoundingMode::Ceil25, true, "markdown"));
        // Strict BS 8666:2020 rejects nearest25
        let err = validate_rebar_params(&json!({"rounding": "nearest25", "strict_bs8666": true})).unwrap_err();
        assert!(err.contains("Clause 7.2"), "{err}");
        // Non-strict allows nearest25 + csv
        assert_eq!(
            validate_rebar_params(&json!({"rounding": "nearest25", "strict_bs8666": false, "format": "csv"})).unwrap(),
            (RoundingMode::Nearest25, false, "csv")
        );
        // Invalid format or non-bool strict rejected
        assert!(validate_rebar_params(&json!({"format": "xml"})).is_err());
        assert!(validate_rebar_params(&json!({"strict_bs8666": "yes"})).is_err());
    }

    #[test]
    fn format_daylight_rooms_summary_flags_truncation_explicitly() {
        assert_eq!(format_daylight_rooms_summary(2, 2), "2");
        let trunc = format_daylight_rooms_summary(2, 6);
        assert!(trunc.contains("sampled 2 of 6 host rooms"), "{trunc}");
        assert!(trunc.contains("bem_daylight"), "{trunc}");
    }

    #[test]
    fn validate_structural_code_params_checks_bounds_and_grade() {
        let def = validate_structural_code_params(&json!({})).unwrap();
        assert_eq!(def.code, DesignCode::Both);
        assert!((def.f_ck_mpa - 30.0).abs() < 1e-9);
        assert!((def.f_yk_mpa - 500.0).abs() < 1e-9);
        assert!((def.cover_mm - 35.0).abs() < 1e-9);
        assert_eq!(def.beam_udl_kn_m, None);

        let from_grade = validate_structural_code_params(&json!({"code": "ec2", "grade": "C35/45", "beam_udl_kn_m": 20.0})).unwrap();
        assert_eq!(from_grade.code, DesignCode::Eurocode2);
        assert!((from_grade.f_ck_mpa - 35.0).abs() < 1e-9);
        assert_eq!(from_grade.beam_udl_kn_m, Some(20.0));

        // Explicit f_ck_mpa overrides grade
        let explicit = validate_structural_code_params(&json!({"code": "aci318", "grade": "C25/30", "f_ck_mpa": 40.0})).unwrap();
        assert_eq!(explicit.code, DesignCode::Aci318_19);
        assert!((explicit.f_ck_mpa - 40.0).abs() < 1e-9);

        // Reject invalid code, non-concrete/malformed/inverted grade, out-of-range f_ck/f_yk/cover, negative/huge UDL
        assert!(validate_structural_code_params(&json!({"code": "bs5950"})).is_err());
        assert!(validate_structural_code_params(&json!({"grade": "S355"})).is_err());
        assert!(validate_structural_code_params(&json!({"grade": "C24"})).is_err());
        assert!(validate_structural_code_params(&json!({"grade": "C30/"})).is_err());
        assert!(validate_structural_code_params(&json!({"grade": "C40/30"})).is_err());
        assert!(validate_structural_code_params(&json!({"grade": "C30/37/1"})).is_err());
        assert!(validate_structural_code_params(&json!({"grade": "C95/115"})).is_err());
        assert!(validate_structural_code_params(&json!({"grade": "C90/105"})).is_ok());
        assert!(validate_structural_code_params(&json!({"f_ck_mpa": 5.0})).is_err());
        assert!(validate_structural_code_params(&json!({"f_ck_mpa": 95.0})).is_err());
        assert!(validate_structural_code_params(&json!({"f_yk_mpa": 1500.0})).is_err());
        assert!(validate_structural_code_params(&json!({"cover_mm": 2.0})).is_err());
        assert!(validate_structural_code_params(&json!({"beam_udl_kn_m": -1.0})).is_err());
        assert!(validate_structural_code_params(&json!({"beam_udl_kn_m": 10_001.0})).is_err());
        assert_eq!(validate_structural_code_params(&json!({"beam_udl_kn_m": 0.0})).unwrap().beam_udl_kn_m, Some(0.0));

        // Audit concrete resolution skips RC checks cleanly for non-concrete grades instead of silently assuming C30/37
        assert_eq!(resolve_audit_concrete_fck(&json!({})).0, Some(30.0));
        assert_eq!(resolve_audit_concrete_fck(&json!({"grade": "C35/45"})).0, Some(35.0));
        let (none_steel, src_steel, note_steel) = resolve_audit_concrete_fck(&json!({"grade": "S355"}));
        assert_eq!(none_steel, None);
        assert_eq!(src_steel, "skipped_non_concrete_grade");
        assert!(note_steel.unwrap().contains("S355"));
        assert_eq!(resolve_audit_concrete_fck(&json!({"grade": "C24"})).0, None);
    }

    #[test]
    fn structural_code_check_evaluates_beams_and_columns_ec2_and_aci318() {
        let inspect = json!({ "name": "CodeTest", "counts": { "wall": 4 } });
        let levels = vec![json!({ "guid": "lvl-0", "name": "Level 0", "elevation": 0.0 })];
        let walls = vec![
            json!({ "id": 1, "start": [0.0, 0.0], "end": [6000.0, 0.0], "height": 3000.0, "thickness": 250.0, "level": "lvl-0" }),
            json!({ "id": 2, "start": [6000.0, 0.0], "end": [6000.0, 4000.0], "height": 3000.0, "thickness": 250.0, "level": "lvl-0" }),
            json!({ "id": 3, "start": [6000.0, 4000.0], "end": [0.0, 4000.0], "height": 3000.0, "thickness": 250.0, "level": "lvl-0" }),
            json!({ "id": 4, "start": [0.0, 4000.0], "end": [0.0, 0.0], "height": 3000.0, "thickness": 250.0, "level": "lvl-0" }),
        ];
        let (model, _) = build_bim_model(&inspect, &levels, &walls, &[], &[], &[], &[], &[], &[], &[], &[], true);

        let cfg = validate_structural_code_params(&json!({"code": "both", "grade": "C30/37", "beam_udl_kn_m": 15.0})).unwrap();
        let rep = evaluate_structural_codes(&model, cfg);
        assert_eq!(rep.beams.len(), 4);
        assert_eq!(rep.columns.len(), 4);
        assert_eq!(rep.total_pass + rep.total_fail, 8);
        assert!(rep.beams.iter().all(|b| b.ec2.is_some() && b.aci.is_some()));
        let md = structural_report_to_markdown(&rep);
        assert!(md.contains("Structural Design Check"));
        assert!(md.contains("EC2 M_Rd"));
    }

    #[test]
    fn validate_mep_params_checks_bounds() {
        let def = validate_mep_params(&json!({})).unwrap();
        assert_eq!(def, MepNetworkParams::default());

        let custom = validate_mep_params(&json!({
            "reservoir_head_m": 45.0,
            "target_friction_pa_m": 1.0,
            "terminal_static_pa": 30.0,
            "max_main_velocity_m_s": 8.0,
            "max_branch_velocity_m_s": 5.0,
            "default_duct_airflow_lps": 400.0,
            "default_pipe_flow_lps": 3.5,
        }))
        .unwrap();
        assert!((custom.reservoir_head_m - 45.0).abs() < 1e-9);
        assert!((custom.default_duct_airflow_lps - 400.0).abs() < 1e-9);

        // Out-of-bounds, cross-field inversion, solver-floor, and wrong-type rejections
        assert!(validate_mep_params(&json!({"reservoir_head_m": 0.5})).is_err());
        assert!(validate_mep_params(&json!({"reservoir_head_m": 600.0})).is_err());
        assert!(validate_mep_params(&json!({"target_friction_pa_m": 0.0})).is_err());
        assert!(validate_mep_params(&json!({"terminal_static_pa": -5.0})).is_err());
        assert!(validate_mep_params(&json!({"max_main_velocity_m_s": 30.0})).is_err());
        assert!(validate_mep_params(&json!({"max_branch_velocity_m_s": 0.1})).is_err());
        assert!(validate_mep_params(&json!({"max_main_velocity_m_s": 3.0, "max_branch_velocity_m_s": 6.0})).is_err());
        assert!(validate_mep_params(&json!({"default_duct_airflow_lps": 49.9})).is_err());
        assert!(validate_mep_params(&json!({"default_duct_airflow_lps": 50.0})).is_ok());
        assert!(validate_mep_params(&json!({"default_pipe_flow_lps": 0.49})).is_err());
        assert!(validate_mep_params(&json!({"default_pipe_flow_lps": 0.5})).is_ok());
        assert!(validate_mep_params(&json!({"default_pipe_flow_lps": "2.5"})).is_err());
    }

    #[test]
    fn populate_mep_deduplicates_names_and_uses_si_meter_fallbacks() {
        // Project in meters ("m") with missing offset/width/depth AND colliding element names
        let inspect = json!({ "name": "MeterProject", "units": "m" });
        let levels = vec![json!({ "guid": "lvl-1", "name": "Level 1", "elevation": 0.0 })];
        let ducts = vec![
            json!({ "name": "Supply", "level": "lvl-1", "start": [0.0, 0.0], "end": [5.0, 0.0] }),
            json!({ "name": "Supply", "level": "lvl-1", "start": [5.0, 0.0], "end": [10.0, 0.0] }),
        ];
        let pipes = vec![
            json!({ "name": "ColdMain", "level": "lvl-1", "start": [0.0, 1.0], "end": [5.0, 1.0] }),
            json!({ "name": "ColdMain", "level": "lvl-1", "start": [5.0, 1.0], "end": [10.0, 1.0] }),
        ];
        let (mut model, _) = build_bim_model(&inspect, &levels, &[], &[], &[], &[], &[], &[], &[], &[], &[], false);
        let cfg = MepNetworkParams::default();
        let (da, pa, dd, pd) =
            populate_mep_elements(&mut model, &inspect, &levels, &ducts, &pipes, cfg.default_duct_airflow_lps, cfg.default_pipe_flow_lps);
        assert_eq!((da, pa, dd, pd), (2, 2, 2, 2));
        assert_eq!(model.ducts.len(), 2, "duplicate duct names must be deduplicated, not overwritten");
        assert_eq!(model.pipes.len(), 2, "duplicate pipe names must be deduplicated, not overwritten");
        let d0 = model.ducts.get("Supply").expect("first duct");
        assert!((d0.start.z - 2.4).abs() < 1e-9, "fallback offset must stay 2.4 m in meter units, got {}", d0.start.z);
        assert!((d0.width_m - 0.40).abs() < 1e-9, "fallback duct width must stay 0.40 m, got {}", d0.width_m);
        assert!((d0.height_m - 0.25).abs() < 1e-9, "fallback duct height must stay 0.25 m, got {}", d0.height_m);
        let p0 = model.pipes.get("ColdMain").expect("first pipe");
        assert!((p0.diameter_m - 0.05).abs() < 1e-9, "fallback pipe diameter must stay 0.05 m, got {}", p0.diameter_m);

        let note = format_mep_default_flow_suffix(dd, da, pd, pa, cfg);
        assert!(note.contains("2/2 ducts @ 250 L/s"), "{note}");
        assert!(note.contains("2/2 pipes @ 2.50 L/s"), "{note}");
        assert_eq!(format_mep_default_flow_suffix(0, da, 0, pa, cfg), "");
    }

    #[test]
    fn mep_network_analysis_solves_pipes_and_ducts_from_bimcraft_json() {
        let inspect = json!({ "name": "OfficeMEP", "units": "mm" });
        let levels = vec![json!({ "guid": "lvl-1", "name": "Level 1", "elevation": 0.0 })];
        let ducts = vec![
            json!({
                "id": 100021, "level": "lvl-1",
                "axis": [[1000.0, 4000.0, 2550.0], [11000.0, 4000.0, 2550.0]],
                "start": [1000.0, 4000.0], "end": [11000.0, 4000.0],
                "offset": 2550.0, "width": 450.0, "depth": 300.0, "round": false,
                "type": "Imported 450 x 300"
            }),
            json!({
                "id": 100023, "level": "lvl-1",
                "axis": [[11000.0, 4000.0, 2550.0], [11000.0, 8000.0, 2550.0]],
                "start": [11000.0, 4000.0], "end": [11000.0, 8000.0],
                "offset": 2550.0, "width": 300.0, "depth": 250.0, "round": false,
                "airflow_lps": 180.0
            }),
        ];
        let pipes = vec![json!({
            "id": 100022, "level": "lvl-1",
            "axis": [[1000.0, 6200.0, 2400.0], [11000.0, 6200.0, 2400.0]],
            "start": [1000.0, 6200.0], "end": [11000.0, 6200.0],
            "offset": 2400.0, "width": 100.0, "depth": 100.0, "round": true,
            "type": "Imported Round 100"
        })];

        let (mut model, _) = build_bim_model(&inspect, &levels, &[], &[], &[], &[], &[], &[], &[], &[], &[], false);
        let cfg = MepNetworkParams::default();
        let (da, pa, dd, pd) =
            populate_mep_elements(&mut model, &inspect, &levels, &ducts, &pipes, cfg.default_duct_airflow_lps, cfg.default_pipe_flow_lps);
        assert_eq!((da, pa, dd, pd), (2, 1, 1, 1));

        let bundle = evaluate_mep_network(&model, cfg).unwrap();
        let pipe_rep = bundle.pipe_network.as_ref().expect("pipe report present");
        assert!(pipe_rep.converged, "pipe hydraulics should converge");
        assert_eq!(pipe_rep.links.len(), 1);
        let junctions: Vec<_> = pipe_rep.nodes.iter().filter(|n| !n.is_reservoir).collect();
        assert_eq!(junctions.len(), 1);
        assert!(junctions.iter().all(|n| n.pressure_head_m > 0.0));

        let duct_rep = bundle.duct_sizing.as_ref().expect("duct report present");
        assert_eq!(duct_rep.segments.len(), 2);
        assert!(duct_rep.fan_static_pressure_pa > 0.0);
        assert!(duct_rep.fan_total_pressure_pa >= duct_rep.fan_static_pressure_pa);

        let md = mep_report_to_markdown(&bundle);
        assert!(md.contains("MEP"));
    }

    #[test]
    fn validate_code_compliance_and_qto_params_enforce_bounds() {
        let cc = validate_code_compliance_params(&json!({})).unwrap();
        assert!(!cc.strict_metric_815mm);
        assert_eq!(cc.format, "markdown");
        assert_eq!(cc.room_limit, 64);

        let cc_sarif = validate_code_compliance_params(&json!({
            "strict_metric_815mm": true,
            "format": "sarif",
            "room_limit": 20
        }))
        .unwrap();
        assert!(cc_sarif.strict_metric_815mm);
        assert_eq!(cc_sarif.format, "sarif");
        assert_eq!(cc_sarif.room_limit, 20);

        assert!(validate_code_compliance_params(&json!({ "format": "xml" })).is_err());
        assert!(validate_code_compliance_params(&json!({ "room_limit": 0 })).is_err());
        assert!(validate_code_compliance_params(&json!({ "room_limit": 500 })).is_err());
        assert!(validate_code_compliance_params(&json!({ "strict_metric_815mm": "yes" })).is_err());

        let qto_def = validate_qto_params(&json!({})).unwrap();
        assert!((qto_def.cci - 1.0).abs() < 1e-9);
        assert_eq!(qto_def.format, "markdown");
        assert_eq!(qto_def.room_limit, 64);

        let qto_csv = validate_qto_params(&json!({ "cci": 1.25, "format": "csv", "room_limit": 12 })).unwrap();
        assert!((qto_csv.cci - 1.25).abs() < 1e-9);
        assert_eq!(qto_csv.format, "csv");
        assert_eq!(qto_csv.room_limit, 12);

        assert!(validate_qto_params(&json!({ "cci": 0.0 })).is_err());
        assert!(validate_qto_params(&json!({ "cci": 25.0 })).is_err());
        assert!(validate_qto_params(&json!({ "format": "xlsx" })).is_err());
    }

    #[test]
    fn code_compliance_evaluates_doors_stairs_rooms_beams_and_emits_sarif() {
        let inspect = json!({ "name": "CodeCheckTest", "units": "mm" });
        let levels = vec![
            json!({ "guid": "lvl-1", "name": "Level 1", "elevation": 0.0 }),
            json!({ "guid": "lvl-2", "name": "Level 2", "elevation": 3000.0 }),
        ];
        let doors = vec![
            json!({ "id": 1, "name": "Door", "width": 750.0, "height": 2100.0 }),
            json!({ "id": 2, "name": "Door", "width": 915.0, "height": 2135.0 }),
        ];
        let rooms = vec![json!({
            "id": 3, "name": "Closet", "level": "lvl-1",
            "area_m2": 4.0, "perimeter_m": 8.0, "unbounded_height": 2600.0, "point": [1000.0, 1000.0]
        })];
        let stairs = vec![json!({
            "id": 4, "name": "MainStair", "level": "lvl-1", "top_level": "lvl-2",
            "start": [0.0, 0.0], "end": [4500.0, 0.0], "width": 1200.0, "risers": 18
        })];
        let beams = vec![json!({
            "id": 5, "name": "B1", "level": "lvl-2",
            "axis": [[0.0, 0.0, 3000.0], [6000.0, 0.0, 3000.0]], "width": 300.0, "depth": 500.0
        })];

        let (mut model, mut summary) = build_bim_model(&inspect, &levels, &[], &doors, &[], &[], &[], &rooms, &[], &beams, &[], false);
        let (stairs_added, stairs_defaulted) = populate_stairs(&mut model, &inspect, &levels, &stairs);
        summary.stairs = stairs_added;
        assert_eq!(summary.doors, 2, "duplicate door names should be deduplicated and kept without walls");
        assert_eq!(summary.stairs, 1);
        assert_eq!(stairs_defaulted, 0);

        let rep = check_building_code(&model, false);
        assert!(rep.failed_errors >= 2, "narrow 750mm door and 4m2 room should fail: {rep:?}");
        let sarif = code_report_to_sarif(&rep);
        assert_eq!(sarif["version"], "2.1.0");
        assert!(!sarif["runs"][0]["results"].as_array().unwrap().is_empty());

        let md = code_report_to_markdown(&rep, false, Some("Sampled 1 of 4 rooms"), Some("Straight-run"));
        assert!(md.contains("DOOR-CW-01"));
        assert!(md.contains("Sampled 1 of 4 rooms"));
        assert_eq!(escape_md_cell("Door | A\nB"), "Door \\| A B");
    }

    #[test]
    fn quantity_takeoff_computes_csi_divisions_csv_and_markdown() {
        let inspect = json!({ "name": "QtoOffice", "units": "mm" });
        let levels = vec![json!({ "guid": "lvl-1", "name": "Level 1", "elevation": 0.0 })];
        let walls = vec![json!({
            "guid": "w-1", "name": "ExtWall", "level": "lvl-1",
            "start": [0.0, 0.0], "end": [10000.0, 0.0], "height": 3000.0, "thickness": 250.0
        })];
        let doors = vec![json!({ "id": 1, "host": "w-1", "width": 900.0, "height": 2100.0 })];
        let floors = vec![json!({
            "id": 2, "level": "lvl-1", "thickness": 200.0,
            "boundary": [[0.0, 0.0], [10000.0, 0.0], [10000.0, 8000.0], [0.0, 8000.0]]
        })];
        let rooms = vec![json!({
            "id": 3, "name": "Office", "level": "lvl-1",
            "area_m2": 80.0, "perimeter_m": 36.0, "unbounded_height": 2800.0, "point": [5000.0, 4000.0]
        })];
        let (model, _) = build_bim_model(&inspect, &levels, &walls, &doors, &[], &floors, &[], &rooms, &[], &[], &[], false);

        let qto_base = compute_qto(&model, 1.0);
        let qto_scaled = compute_qto(&model, 1.2);
        assert!(qto_base.items.len() >= 4, "expected Div 03, 04, 08, 09: {:?}", qto_base.items);
        assert!(qto_base.direct_total_usd > 0.0);
        assert!((qto_scaled.direct_total_usd - qto_base.direct_total_usd * 1.2).abs() < 1e-3);

        let csv = qto_to_csv(&qto_base);
        assert!(csv.contains("CSI,Division,Description"));
        assert!(csv.contains("TOTAL"));
        let md = qto_to_markdown(&qto_base);
        assert!(md.contains("CSI MasterFormat QTO"));
        assert!(md.contains("AACE Class 5"));
    }

    #[test]
    fn validate_saf_and_thermal_params_enforce_bounds() {
        let saf = validate_saf_export_params(&json!({})).unwrap();
        assert!((saf.snap_tol_m - 0.05).abs() < 1e-9);
        assert_eq!(saf.support_type, "fixed");
        assert!(saf.include_surfaces);
        assert_eq!(saf.format, "markdown");

        let saf_csv = validate_saf_export_params(&json!({
            "snap_tol_m": 0.02,
            "support_type": "pinned",
            "include_surfaces": false,
            "format": "csv_bundle"
        }))
        .unwrap();
        assert!((saf_csv.snap_tol_m - 0.02).abs() < 1e-9);
        assert_eq!(saf_csv.support_type, "pinned");
        assert!(!saf_csv.include_surfaces);
        assert_eq!(saf_csv.format, "csv_bundle");

        assert!(validate_saf_export_params(&json!({ "snap_tol_m": 0.0 })).is_err());
        assert!(validate_saf_export_params(&json!({ "support_type": "roller" })).is_err());
        assert!(validate_saf_export_params(&json!({ "format": "xlsx" })).is_err());

        let th = validate_thermal_envelope_params(&json!({
            "preset": "passive_house",
            "wall_insulation_mm": 240.0,
            "heat_flow": "upward",
            "custom_layers": [
                { "material": "PIR", "thickness_mm": 200.0, "lambda_w_mk": 0.022 },
                { "material": "Concrete", "thickness_mm": 150.0, "r_value": 0.1 }
            ]
        }))
        .unwrap();
        assert!((th.thresholds.max_wall_u - 0.150).abs() < 1e-9);
        assert_eq!(th.custom_layers.len(), 2);

        assert!(validate_thermal_envelope_params(&json!({ "preset": "unknown" })).is_err());
        assert!(validate_thermal_envelope_params(&json!({ "wall_insulation_mm": -5.0 })).is_err());
        assert!(validate_thermal_envelope_params(&json!({ "custom_layers": [{ "thickness_mm": 0.0, "lambda_w_mk": 0.035 }] })).is_err());
    }

    #[test]
    fn saf_export_and_thermal_envelope_produce_deterministic_reports() {
        let inspect = json!({ "name": "SafThermalTest", "units": "mm" });
        let levels = vec![
            json!({ "guid": "lvl-1", "name": "Level 1", "elevation": 0.0 }),
            json!({ "guid": "lvl-2", "name": "Level 2", "elevation": 3200.0 }),
        ];
        let walls = vec![json!({
            "guid": "w-1", "name": "ExtWall", "level": "lvl-1",
            "start": [0.0, 0.0], "end": [6000.0, 0.0], "height": 3200.0, "thickness": 250.0
        })];
        let floors = vec![json!({
            "id": 1, "level": "lvl-1", "thickness": 200.0,
            "boundary": [[0.0, 0.0], [6000.0, 0.0], [6000.0, 4000.0], [0.0, 4000.0]]
        })];
        let roofs = vec![json!({
            "id": 2, "level": "lvl-2", "thickness": 240.0,
            "boundary": [[0.0, 0.0], [6000.0, 0.0], [6000.0, 4000.0], [0.0, 4000.0]]
        })];
        let columns = vec![json!({
            "id": 3, "level": "lvl-1", "top_level": "lvl-2", "location": [0.0, 0.0], "width": 350.0, "depth": 350.0
        })];
        let (model, _) = build_bim_model(&inspect, &levels, &walls, &[], &[], &floors, &roofs, &[], &columns, &[], &[], true);

        let saf = extract_saf_model(&model, 0.05, "fixed");
        assert!(!saf.point_connections.is_empty());
        assert!(!saf.curve_members.is_empty());
        let bundle = saf_to_csv_bundle(&saf);
        assert!(bundle.contains_key("StructuralPointConnection.csv"));
        assert!(bundle.contains_key("StructuralCurveMember.csv"));
        let saf_md = saf_to_markdown(&saf);
        assert!(saf_md.contains("Structural Analytical Format"));

        let cfg_ashrae = validate_thermal_envelope_params(&json!({ "preset": "ashrae90_1" })).unwrap();
        let eval_ashrae = evaluate_model_thermal_envelope(&model, &cfg_ashrae);
        assert_eq!(eval_ashrae.len(), 3, "wall, roof, and floor assemblies evaluated");
        assert!(eval_ashrae.iter().all(|e| e.passed), "default insulation should pass ASHRAE 90.1");

        let cfg_phi_uninsulated = validate_thermal_envelope_params(&json!({
            "preset": "passive_house",
            "wall_insulation_mm": 20.0,
            "roof_insulation_mm": 20.0,
            "floor_insulation_mm": 20.0
        }))
        .unwrap();
        let eval_phi = evaluate_model_thermal_envelope(&model, &cfg_phi_uninsulated);
        assert!(eval_phi.iter().all(|e| !e.passed), "20 mm insulation must fail Passive House");
    }

    #[test]
    fn validate_plan_svg_and_formula_params_enforce_bounds() {
        let p = validate_plan_svg_params(&json!({})).unwrap();
        assert_eq!(p.view_label, "plan");
        assert_eq!(p.mode, SvgViewMode::Plan);
        assert!(p.level.is_none());
        assert!(!p.show_hidden);

        let sec = validate_plan_svg_params(&json!({ "view": "section_aa", "level": " Level 1 ", "show_hidden": true })).unwrap();
        assert_eq!(sec.view_label, "section_aa");
        assert_eq!(sec.mode, SvgViewMode::Hlr(ViewPreset::SectionAA));
        assert_eq!(sec.level.as_deref(), Some("Level 1"));
        assert!(sec.show_hidden);

        assert!(validate_plan_svg_params(&json!({ "view": "axonometric" })).is_err());
        assert!(validate_plan_svg_params(&json!({ "level": "x".repeat(129) })).is_err());
        assert!(validate_plan_svg_params(&json!({ "show_hidden": "yes" })).is_err());

        let f_def = validate_formula_solver_params(&json!({})).unwrap();
        assert!(f_def.used_default_formulas);
        assert!(f_def.include_model_metrics);
        assert_eq!(f_def.formulas.len(), 4);

        assert!(validate_formula_solver_params(&json!({ "variables": { "1bad": 1.0 } })).is_err());
        assert!(validate_formula_solver_params(&json!({ "variables": { "ok": "nope" } })).is_err());
        assert!(validate_formula_solver_params(&json!({ "formulas": { "a": "" } })).is_err());
        assert!(validate_formula_solver_params(&json!({ "formulas": { "bad-name": "1 + 1" } })).is_err());
    }

    #[test]
    fn plan_svg_and_formula_solver_produce_deterministic_outputs() {
        let inspect = json!({ "name": "SvgFormulaTest", "units": "mm" });
        let levels = vec![json!({ "guid": "lvl-1", "name": "Level 1", "elevation": 0.0 })];
        let walls = vec![
            json!({ "guid": "w-1", "name": "South", "level": "lvl-1", "start": [0.0, 0.0], "end": [6000.0, 0.0], "height": 3000.0, "thickness": 200.0 }),
            json!({ "guid": "w-2", "name": "East", "level": "lvl-1", "start": [6000.0, 0.0], "end": [6000.0, 4000.0], "height": 3000.0, "thickness": 200.0 }),
        ];
        let (model, _) = build_bim_model(&inspect, &levels, &walls, &[], &[], &[], &[], &[], &[], &[], &[], false);

        let plan_svg = draw_floor_plan_svg(&model, None);
        assert!(plan_svg.contains("<svg"));
        assert!(plan_svg.contains("</svg>"));
        let hlr_svg = draw_hlr_section_svg(&model, ViewPreset::South, false);
        assert!(hlr_svg.contains("<svg"));
        assert!(hlr_svg.contains("</svg>"));

        let cfg = validate_formula_solver_params(&json!({
            "variables": { "span_m": 6.0, "load_kn_m": 12.0 },
            "formulas": {
                "depth_mm": "round(span_m * 1000 / 12)",
                "moment_knm": "load_kn_m * span_m * span_m / 8",
                "total_openings": "window_count + door_count"
            }
        }))
        .unwrap();
        let mut vals = cfg.variables.clone();
        seed_model_metric_variables(&json!({ "wall": 4, "window": 3, "door": 2 }), &mut vals);
        solve_formulas(&cfg.formulas, &mut vals).unwrap();
        assert!((vals["depth_mm"] - 500.0).abs() < 1e-9);
        assert!((vals["moment_knm"] - 54.0).abs() < 1e-9);
        assert!((vals["total_openings"] - 5.0).abs() < 1e-9);

        let cyc = validate_formula_solver_params(&json!({
            "formulas": { "a": "b + 1", "b": "a + 1" }
        }))
        .unwrap();
        let mut cyc_vals = BTreeMap::new();
        assert!(solve_formulas(&cyc.formulas, &mut cyc_vals).is_err(), "cyclic formulas must be rejected");
    }

    #[test]
    fn validate_dxf_and_mep_segment_params_enforce_bounds() {
        assert_eq!(validate_dxf_plan_params(&json!({})).unwrap(), None);
        assert_eq!(validate_dxf_plan_params(&json!({ "level": "  " })).unwrap(), None);
        assert_eq!(validate_dxf_plan_params(&json!({ "level": " Level 1 " })).unwrap().as_deref(), Some("Level 1"));
        assert!(validate_dxf_plan_params(&json!({ "level": "x".repeat(129) })).is_err());

        let air = validate_mep_segment_params(&json!({})).unwrap();
        assert_eq!(air.medium, "air");
        assert!(!air.is_water);
        assert_eq!(air.shape, "round");
        assert!((air.flow_l_s - 500.0).abs() < 1e-9);

        let water_rect = validate_mep_segment_params(&json!({
            "medium": "water",
            "shape": "rectangular",
            "width_mm": 120.0,
            "height_mm": 80.0,
            "flow_l_s": 5.0
        }))
        .unwrap();
        assert_eq!(water_rect.medium, "water");
        assert!(water_rect.is_water);
        assert_eq!(water_rect.shape, "rectangular");

        assert!(validate_mep_segment_params(&json!({ "medium": "steam" })).is_err());
        assert!(validate_mep_segment_params(&json!({ "shape": "oval" })).is_err());
        assert!(validate_mep_segment_params(&json!({ "diameter_mm": 2.0 })).is_err());
        assert!(validate_mep_segment_params(&json!({ "flow_l_s": -1.0 })).is_err());
        assert!(validate_mep_segment_params(&json!({ "diameter_mm": 10.0, "roughness_mm": 10.0 })).is_err());
    }

    #[test]
    fn dxf_export_and_mep_segment_sizer_produce_deterministic_outputs() {
        let inspect = json!({ "name": "DxfMepTest", "units": "mm" });
        let levels = vec![json!({ "guid": "lvl-1", "name": "Level 1", "elevation": 0.0 })];
        let walls = vec![json!({
            "guid": "w-1", "name": "Wall-1", "level": "lvl-1",
            "start": [0.0, 0.0], "end": [5000.0, 0.0], "height": 3000.0, "thickness": 200.0
        })];
        let (model, _) = build_bim_model(&inspect, &levels, &walls, &[], &[], &[], &[], &[], &[], &[], &[], false);
        let dxf = export_dxf(&model, None);
        assert!(dxf.contains("SECTION"));
        assert!(dxf.contains("ENTITIES"));
        assert!(dxf.contains("EOF"));
        let dxf_miss = export_dxf(&model, Some("Level 99"));
        assert!(dxf_miss.contains("EOF"));

        let air_rep = size_mep_segment(MepSection::Round { diameter_m: 0.40 }, 0.50, false, 0.00009, 8.0, 1.0);
        assert!(air_rep.velocity_m_s > 3.5 && air_rep.velocity_m_s < 4.5);
        assert!(air_rep.velocity_ok && air_rep.friction_ok);

        let rect_rep = size_mep_segment(MepSection::Rectangular { width_m: 0.40, height_m: 0.25 }, 0.30, false, 0.0, 8.0, 1.0);
        assert!(rect_rep.hydraulic_diameter_m > 0.30 && rect_rep.hydraulic_diameter_m < 0.32);
        assert!(rect_rep.pressure_drop_pa_per_m.is_finite());

        let zero_rep = size_mep_segment(MepSection::Round { diameter_m: 0.20 }, 0.0, true, 0.000045, 2.4, 400.0);
        assert_eq!(zero_rep.velocity_m_s, 0.0);
        assert!(zero_rep.reynolds.is_finite() && zero_rep.friction_factor.is_finite() && zero_rep.pressure_drop_pa_per_m.is_finite());
        assert!(zero_rep.velocity_ok && zero_rep.friction_ok);
    }

    #[test]
    fn validate_clash_lint_and_pdf_sheet_params_enforce_bounds() {
        let def_cl = validate_clash_lint_params(&json!({})).unwrap();
        assert!(def_cl.include_mep);
        assert!((def_cl.min_overlap_m3 - 0.0001).abs() < 1e-12);
        assert!(validate_clash_lint_params(&json!({ "include_mep": "yes" })).is_err());
        assert!(validate_clash_lint_params(&json!({ "min_overlap_m3": -0.1 })).is_err());
        assert!(validate_clash_lint_params(&json!({ "min_overlap_m3": 11.0 })).is_err());

        let def_pdf = validate_pdf_sheet_params(&json!({})).unwrap();
        assert_eq!(def_pdf.sheet_key, "arch-d");
        assert_eq!(def_pdf.sheet_size, SheetSize::ArchD);
        assert!(def_pdf.include_base64);
        assert_eq!(validate_pdf_sheet_params(&json!({ "sheet_size": " A1 ", "include_base64": false })).unwrap().sheet_size, SheetSize::A1);
        assert!(validate_pdf_sheet_params(&json!({ "sheet_size": "ledger" })).is_err());
        assert!(validate_pdf_sheet_params(&json!({ "include_base64": 1 })).is_err());
    }

    #[test]
    fn clash_lint_and_pdf_sheet_produce_deterministic_outputs() {
        assert_eq!(encode_base64(b""), "");
        assert_eq!(encode_base64(b"f"), "Zg==");
        assert_eq!(encode_base64(b"fo"), "Zm8=");
        assert_eq!(encode_base64(b"foo"), "Zm9v");
        assert_eq!(encode_base64(b"%PDF-1.4"), "JVBERi0xLjQ=");

        let inspect = json!({ "name": "ClashPdfTest", "units": "mm" });
        let levels = vec![json!({ "guid": "lvl-1", "name": "Level 1", "elevation": 0.0 })];
        let walls = vec![json!({
            "guid": "w-1", "name": "Wall-1", "level": "lvl-1",
            "start": [0.0, 0.0], "end": [5000.0, 0.0], "height": 3000.0, "thickness": 200.0
        })];
        let (model, _) = build_bim_model(&inspect, &levels, &walls, &[], &[], &[], &[], &[], &[], &[], &[], false);

        let (issues, clashes) = run_clash_and_lint(&model, 0.0001);
        assert!(clashes.is_empty());
        assert!(issues.iter().all(|i| i.severity != LintSeverity::Error));

        // Verify 3D OBB-SAT detects an intersecting MEP duct against the wall
        let mut clash_model = model.clone();
        let ducts = vec![json!({
            "guid": "d-1", "name": "Duct-1", "level": "lvl-1",
            "start": [2500.0, -1000.0, 1500.0], "end": [2500.0, 1000.0, 1500.0],
            "width": 400.0, "height": 300.0
        })];
        let _ = populate_mep_elements(&mut clash_model, &inspect, &levels, &ducts, &[], 250.0, 2.5);
        let (clash_issues, found_clashes) = run_clash_and_lint(&clash_model, 0.0001);
        assert_eq!(found_clashes.len(), 1);
        assert!(clash_issues.iter().any(|i| i.code == "HARD_CLASH"));

        // Verify 50 mm MEP-to-structure clearance check (20 mm gap from wall face at y=100 mm)
        let mut clearance_model = model.clone();
        let near_ducts = vec![json!({
            "guid": "d-2", "name": "Duct-Near", "level": "lvl-1",
            "start": [1000.0, 320.0, 1500.0], "end": [4000.0, 320.0, 1500.0],
            "width": 400.0, "height": 300.0
        })];
        let _ = populate_mep_elements(&mut clearance_model, &inspect, &levels, &near_ducts, &[], 250.0, 2.5);
        let (clr_issues, clr_clashes) = run_clash_and_lint(&clearance_model, 0.0001);
        assert!(clr_clashes.is_empty());
        assert!(clr_issues.iter().any(|i| i.code == "CLEARANCE_CLASH"));

        let pdf = export_sheet_pdf(&model, None, SheetSize::A3);
        assert!(pdf.starts_with(b"%PDF-1.7"));
        assert!(pdf.windows(5).any(|w| w == b"%%EOF"));
        assert!(encode_base64(&pdf).starts_with("JVBERi0xLjc"));
    }
}
