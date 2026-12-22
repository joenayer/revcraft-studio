//! RevCraft Studio WASM Plugin: wires RevCraft's core analytical solvers
//! (3D Direct-Stiffness FEA, ISO 13790/52016 BEM + BRE Daylight, 4D/5D CPM/EVM)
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
use revcraft_bim::bem::{EnvelopePreset, analyze_model_bem, bem_report_to_markdown};
use revcraft_bim::schedule4d::{schedule_report_to_markdown, synthesize_schedule_from_model};
use revcraft_formats::fea::{FeaLoadOptions, fea_report_to_markdown, solve_saf_fea};
use revcraft_formats::saf::extract_saf_model;
use serde_json::{Value, json};

fn fetch_category_if_present(counts: &Value, category: &str) -> Result<Vec<Value>, String> {
    let n = counts.get(category).and_then(Value::as_u64).unwrap_or(0);
    if n == 0 {
        return Ok(Vec::new());
    }
    let mut resp = execute("elements", &json!({ "category": category }))?;
    Ok(resp.get_mut("elements").and_then(Value::as_array_mut).map(std::mem::take).unwrap_or_default())
}

/// Fetches only the minimal required BIMCraft categories (respecting wasmi's 20M fuel budget)
/// and converts them to a `revcraft_bim::BimModel`.
fn load_model_from_host(need_structural: bool, need_envelope: bool, include_floors: bool) -> Result<(BimModel, AdapterSummary), String> {
    let inspect = execute("inspect", &json!({ "brief": true }))?;
    let counts = inspect.get("counts").unwrap_or(&Value::Null);

    // Fetch levels so element level/top_level GUIDs resolve accurately on multi-story models
    let levels = fetch_category_if_present(counts, "level")?;
    let walls = fetch_category_if_present(counts, "wall")?;
    let floors = if include_floors { fetch_category_if_present(counts, "floor")? } else { Vec::new() };

    let (doors, windows, roofs, rooms) = if need_envelope {
        (
            Vec::new(), // Doors are not required for BEM, Daylight, or 4D/5D CPM (saves wasmi JSON fuel)
            fetch_category_if_present(counts, "window")?,
            fetch_category_if_present(counts, "roof")?,
            fetch_category_if_present(counts, "room")?,
        )
    } else {
        (Vec::new(), Vec::new(), Vec::new(), Vec::new())
    };

    let (columns, beams, footings) = if need_structural {
        (
            fetch_category_if_present(counts, "column")?,
            fetch_category_if_present(counts, "beam")?,
            fetch_category_if_present(counts, "footing")?,
        )
    } else {
        (Vec::new(), Vec::new(), Vec::new())
    };

    Ok(build_bim_model(&inspect, &levels, &walls, &doors, &windows, &floors, &roofs, &rooms, &columns, &beams, &footings, need_structural))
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
    let (model, summary) = load_model_from_host(true, false, false)?;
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
            "- **{}** (`{}`): grade `{}`, ρ = {:.1} kg/m³, E = {:.0} MPa _(source: {})_\n",
            m.name, m.mat_type, m.grade, m.density_kg_m3, m.e_modulus_mpa, m.source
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
        "report": {
            "text": md,
            "format": "markdown"
        }
    }))
}

fn bem_daylight(params: &Value) -> Result<Value, String> {
    let (model, summary) = load_model_from_host(false, true, true)?;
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
    let (model, summary) = load_model_from_host(true, true, true)?;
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

fn engineering_audit(params: &Value) -> Result<Value, String> {
    let (mut model, summary) = load_model_from_host(true, true, true)?;
    let preset = parse_preset(params);
    let cci = parse_pos_param(params, "cci", 1.0)?;

    // 1. ISO 13790 BEM + BRE Daylight (uses floors & roofs before we clear them for 1D frame FEA)
    let bem = analyze_model_bem(&model, preset);

    // 2. 4D/5D CPM/EVM (uses floors & roofs before we clear them)
    let sched = synthesize_schedule_from_model(&model, cci).map_err(|e| format!("4D/5D CPM synthesis failed: {e}"))?;

    // 3. 3D FEA (1D frame solve in combined audit; clear surface shells in-place to stay well under 20M wasmi fuel)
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
         | **BEM ({:?})** | Site EUI | {:.2} kWh/m²·yr ({:.2} kBtu/ft²·yr) |\n\
         | **BEM** | Envelope Compliance / WWR | {} / {:.1}% |\n\
         | **BRE Daylight** | Screened Rooms | {} |\n\
         | **4D/5D CPM** | Duration / Budget | {:.1} days / ${:.2} |\n\
         | **4D/5D CPM** | Critical Path | `{}` |\n\n\
         _Run `fea_check`, `bem_daylight`, or `schedule_4d5d` individually for full member-by-member, monthly, and activity tables._",
        model.project_name,
        summary.structural_mode,
        fea_nodes,
        fea_members,
        fea_supports,
        fea_disp_str,
        mat_report.self_weight_factor,
        mat_report.unfactored_self_weight_kn,
        mat_report.factored_self_weight_kn,
        preset,
        bem.site_eui_kwh_m2_yr,
        bem.site_eui_kbtu_ft2_yr,
        if bem.envelope.all_pass { "PASS" } else { "FAIL" },
        bem.envelope.wwr_pct,
        bem.daylight_rooms.len(),
        sched.project_duration_days,
        sched.total_budget_usd,
        sched.critical_path.join(" -> "),
    );

    Ok(json!({
        "solver": "revcraft_engineering_audit",
        "project": model.project_name,
        "structural_mode": summary.structural_mode,
        "fea": fea_json,
        "bem": {
            "site_eui_kwh_m2_yr": (bem.site_eui_kwh_m2_yr * 100.0).round() / 100.0,
            "site_eui_kbtu_ft2_yr": (bem.site_eui_kbtu_ft2_yr * 100.0).round() / 100.0,
            "envelope_all_pass": bem.envelope.all_pass,
            "daylight_rooms": bem.daylight_rooms.len(),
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
    use super::{bem_daylight, engineering_audit, fea_check, schedule_4d5d};

    bimcraft_plugin_sdk::export! {
        "fea_check" => fea_check,
        "bem_daylight" => bem_daylight,
        "schedule_4d5d" => schedule_4d5d,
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
    }
}
