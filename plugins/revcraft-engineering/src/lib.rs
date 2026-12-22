//! RevCraft Studio WASM Plugin: wires RevCraft's core analytical solvers
//! (3D Direct-Stiffness FEA, BS 8666:2020 Bar Bending Schedule, ISO 13790/52016 BEM + BRE Daylight, 4D/5D CPM/EVM)
//! into BIMCraft via `bimcraft-plugin-sdk` without modifying upstream `crates/core`.

#![deny(unsafe_code)]

#[forbid(unsafe_code)]
pub mod adapter;
#[forbid(unsafe_code)]
pub mod materials;

use adapter::{AdapterSummary, build_bim_model};
use bimcraft_plugin_sdk::execute;
use materials::apply_material_properties;
use revcraft_bim::BimModel;
use revcraft_bim::bbs::{RoundingMode, bbs_to_csv, bbs_to_markdown, generate_bbs_for_model};
use revcraft_bim::bem::{EnvelopePreset, analyze_model_bem, bem_report_to_markdown};
use revcraft_bim::schedule4d::{schedule_report_to_markdown, synthesize_schedule_from_model};
use revcraft_bim::structural_code::{
    BeamCodeRow, BeamDesignInput, DesignCode, StructuralCodeReport, check_beam_aci318, check_beam_ec2, check_tied_column,
    structural_report_to_markdown,
};
use revcraft_formats::fea::{FeaLoadOptions, fea_report_to_markdown, solve_saf_fea};
use revcraft_formats::saf::extract_saf_model;
use serde_json::{Value, json};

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
    let inspect = execute("inspect", &json!({ "brief": true }))?;
    let counts = inspect.get("counts").unwrap_or(&Value::Null);
    let host_room_count = counts.get("room").and_then(Value::as_u64).unwrap_or(0) as usize;

    // Fetch levels so element level/top_level GUIDs resolve accurately on multi-story models
    let levels = fetch_category_if_present(counts, "level", None)?;
    let walls = fetch_category_if_present(counts, "wall", None)?;
    let floors = if include_floors { fetch_category_if_present(counts, "floor", None)? } else { Vec::new() };

    let (doors, windows, roofs, rooms) = if need_envelope {
        (
            Vec::new(), // Doors are not required for BEM, Daylight, or 4D/5D CPM (saves wasmi JSON fuel)
            fetch_category_if_present(counts, "window", None)?,
            fetch_category_if_present(counts, "roof", None)?,
            if room_limit == Some(0) { Vec::new() } else { fetch_category_if_present(counts, "room", room_limit)? },
        )
    } else {
        (Vec::new(), Vec::new(), Vec::new(), Vec::new())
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

    let (model, summary) =
        build_bim_model(&inspect, &levels, &walls, &doors, &windows, &floors, &roofs, &rooms, &columns, &beams, &footings, need_structural);
    Ok((model, summary, host_room_count))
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

fn engineering_audit(params: &Value) -> Result<Value, String> {
    // Skip room daylight fetch in the combined 5-solver audit so large models stay comfortably within wasmi's 20M fuel budget
    // (explicitly disclosed via rooms_total/rooms_sampled/rooms_truncated; run `bem_daylight` for room-by-room daylight).
    let (mut model, summary, host_room_count) = load_model_from_host(true, true, true, Some(0))?;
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

    // 4. Eurocode 2 (EN 1992-1-1) & ACI 318-19 ULS/SLS Structural Code Check (skipped when non-concrete grade is supplied)
    let (audit_fck, fck_source, fck_note) = resolve_audit_concrete_fck(params);
    let (code_md_cell, code_json) = match audit_fck {
        Some(f_ck_mpa) => {
            let code_cfg = StructuralCodeParams { code: DesignCode::Both, f_ck_mpa, f_yk_mpa: 500.0, cover_mm: 35.0, beam_udl_kn_m: None };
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

    // 5. 3D FEA (1D frame solve in combined audit; clear surface shells in-place to stay well under 20M wasmi fuel)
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
         | **4D/5D CPM** | Critical Path | `{}` |\n\n\
         _Run `fea_check`, `rebar_schedule`, `structural_code_check`, `bem_daylight`, or `schedule_4d5d` individually for full member-by-member, bar-mark, code-clause, monthly, and activity tables._",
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
        "report": {
            "text": md,
            "format": "markdown"
        }
    }))
}

#[allow(unsafe_code)]
mod wasm_exports {
    use super::{bem_daylight, engineering_audit, fea_check, rebar_schedule, schedule_4d5d, structural_code_check};

    bimcraft_plugin_sdk::export! {
        "fea_check" => fea_check,
        "bem_daylight" => bem_daylight,
        "schedule_4d5d" => schedule_4d5d,
        "rebar_schedule" => rebar_schedule,
        "structural_code_check" => structural_code_check,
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
}
