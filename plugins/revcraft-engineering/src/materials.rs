//! Material-driven structural property and self-weight resolver for RevCraft 3D FEA.
//!
//! Maps BIMCraft host material physical properties (`density`, `grade` / `parameters.grade`)
//! and optional plugin `material_overrides` onto `SafMaterial` entries before running
//! `solve_saf_fea`, grounded in EN 1992-1-1 (concrete), EN 1993-1-1 (steel), and
//! EN 338 / EN 14080 (timber).

use revcraft_formats::saf::{SafMaterial, SafModel};
use serde::Serialize;
use serde_json::Value;

const GRAVITY_M_S2: f64 = 9.80665;
const MAX_PLAUSIBLE_DENSITY_KG_M3: f64 = 25_000.0;

#[derive(Debug, Clone, Copy, PartialEq)]
struct GradeSpec {
    mat_type: &'static str,
    quality: &'static str,
    default_density_kg_m3: f64,
    e_modulus_mpa: f64,
    g_modulus_mpa: f64,
    poisson: f64,
    thermal_expansion_per_k: f64,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ResolvedMaterialInfo {
    pub name: String,
    pub mat_type: String,
    pub grade: String,
    pub density_kg_m3: f64,
    pub e_modulus_mpa: f64,
    pub g_modulus_mpa: f64,
    pub source: &'static str,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct MaterialResolutionReport {
    pub materials_applied: Vec<ResolvedMaterialInfo>,
    pub unknown_grades: Vec<String>,
    pub unfactored_self_weight_kn: f64,
    pub factored_self_weight_kn: f64,
    pub self_weight_factor: f64,
}

fn lookup_grade_spec(grade: &str) -> Option<GradeSpec> {
    let norm = grade.trim().to_ascii_uppercase().replace(' ', "");
    match norm.as_str() {
        // EN 1992-1-1 Table 3.1 (Normal-weight reinforced concrete; isotropic G = E / (2*(1+ν)))
        "C20/25" => Some(GradeSpec {
            mat_type: "Concrete",
            quality: "C20/25",
            default_density_kg_m3: 2500.0,
            e_modulus_mpa: 30_000.0,
            g_modulus_mpa: 12_500.0,
            poisson: 0.2,
            thermal_expansion_per_k: 1.0e-5,
        }),
        "C25/30" => Some(GradeSpec {
            mat_type: "Concrete",
            quality: "C25/30",
            default_density_kg_m3: 2500.0,
            e_modulus_mpa: 31_000.0,
            g_modulus_mpa: 12_916.67,
            poisson: 0.2,
            thermal_expansion_per_k: 1.0e-5,
        }),
        "C30/37" | "C30/35" => Some(GradeSpec {
            mat_type: "Concrete",
            quality: "C30/37",
            default_density_kg_m3: 2500.0,
            e_modulus_mpa: 33_000.0,
            g_modulus_mpa: 13_750.0,
            poisson: 0.2,
            thermal_expansion_per_k: 1.0e-5,
        }),
        "C35/45" => Some(GradeSpec {
            mat_type: "Concrete",
            quality: "C35/45",
            default_density_kg_m3: 2500.0,
            e_modulus_mpa: 34_000.0,
            g_modulus_mpa: 14_166.67,
            poisson: 0.2,
            thermal_expansion_per_k: 1.0e-5,
        }),
        "C40/50" => Some(GradeSpec {
            mat_type: "Concrete",
            quality: "C40/50",
            default_density_kg_m3: 2500.0,
            e_modulus_mpa: 35_000.0,
            g_modulus_mpa: 14_583.33,
            poisson: 0.2,
            thermal_expansion_per_k: 1.0e-5,
        }),
        "C50/60" => Some(GradeSpec {
            mat_type: "Concrete",
            quality: "C50/60",
            default_density_kg_m3: 2500.0,
            e_modulus_mpa: 37_000.0,
            g_modulus_mpa: 15_416.67,
            poisson: 0.2,
            thermal_expansion_per_k: 1.0e-5,
        }),
        // EN 1993-1-1 §3.2.6 (Structural steel; isotropic G = E / (2*(1+0.3)))
        "S235" => Some(GradeSpec {
            mat_type: "Steel",
            quality: "S235",
            default_density_kg_m3: 7850.0,
            e_modulus_mpa: 210_000.0,
            g_modulus_mpa: 80_769.23,
            poisson: 0.3,
            thermal_expansion_per_k: 1.2e-5,
        }),
        "S275" => Some(GradeSpec {
            mat_type: "Steel",
            quality: "S275",
            default_density_kg_m3: 7850.0,
            e_modulus_mpa: 210_000.0,
            g_modulus_mpa: 80_769.23,
            poisson: 0.3,
            thermal_expansion_per_k: 1.2e-5,
        }),
        "S355" => Some(GradeSpec {
            mat_type: "Steel",
            quality: "S355",
            default_density_kg_m3: 7850.0,
            e_modulus_mpa: 210_000.0,
            g_modulus_mpa: 80_769.23,
            poisson: 0.3,
            thermal_expansion_per_k: 1.2e-5,
        }),
        "S420" => Some(GradeSpec {
            mat_type: "Steel",
            quality: "S420",
            default_density_kg_m3: 7850.0,
            e_modulus_mpa: 210_000.0,
            g_modulus_mpa: 80_769.23,
            poisson: 0.3,
            thermal_expansion_per_k: 1.2e-5,
        }),
        "S460" => Some(GradeSpec {
            mat_type: "Steel",
            quality: "S460",
            default_density_kg_m3: 7850.0,
            e_modulus_mpa: 210_000.0,
            g_modulus_mpa: 80_769.23,
            poisson: 0.3,
            thermal_expansion_per_k: 1.2e-5,
        }),
        // EN 338 Table 1 / EN 14080 Table 4 (Orthotropic timber: explicit G_mean, not isotropic E/2(1+ν))
        "C16" => Some(GradeSpec {
            mat_type: "Timber",
            quality: "C16",
            default_density_kg_m3: 370.0,
            e_modulus_mpa: 8_000.0,
            g_modulus_mpa: 500.0,
            poisson: 0.35,
            thermal_expansion_per_k: 0.5e-5,
        }),
        "C24" => Some(GradeSpec {
            mat_type: "Timber",
            quality: "C24",
            default_density_kg_m3: 420.0,
            e_modulus_mpa: 11_000.0,
            g_modulus_mpa: 690.0,
            poisson: 0.35,
            thermal_expansion_per_k: 0.5e-5,
        }),
        "GL24H" => Some(GradeSpec {
            mat_type: "Timber",
            quality: "GL24h",
            default_density_kg_m3: 420.0,
            e_modulus_mpa: 11_500.0,
            g_modulus_mpa: 650.0,
            poisson: 0.35,
            thermal_expansion_per_k: 0.5e-5,
        }),
        "GL28H" => Some(GradeSpec {
            mat_type: "Timber",
            quality: "GL28h",
            default_density_kg_m3: 460.0,
            e_modulus_mpa: 12_600.0,
            g_modulus_mpa: 650.0,
            poisson: 0.35,
            thermal_expansion_per_k: 0.5e-5,
        }),
        _ => None,
    }
}

fn valid_density(v: Option<&Value>) -> Option<f64> {
    let x = v?.as_f64()?;
    if x.is_finite() && x > 0.0 && x <= MAX_PLAUSIBLE_DENSITY_KG_M3 { Some(x) } else { None }
}

fn infer_mat_type_from_name(name: &str) -> Option<&'static str> {
    let lower = name.to_ascii_lowercase();
    if lower.contains("steel") || lower.contains("iron") {
        Some("Steel")
    } else if lower.contains("concrete") || lower.contains("masonry") || lower.contains("brick") {
        Some("Concrete")
    } else if lower.contains("timber") || lower.contains("wood") || lower.contains("glulam") || lower.contains("clt") {
        Some("Timber")
    } else {
        None
    }
}

fn apply_spec_to_material(mat: &mut SafMaterial, grade: Option<&str>, density: Option<f64>, unknown_grades: &mut Vec<String>) -> bool {
    let mut changed = false;
    if let Some(g) = grade {
        let trimmed = g.trim();
        if !trimmed.is_empty() {
            if let Some(spec) = lookup_grade_spec(trimmed) {
                mat.mat_type = spec.mat_type.into();
                mat.quality = spec.quality.into();
                mat.e_modulus_mpa = spec.e_modulus_mpa;
                mat.poisson = spec.poisson;
                mat.g_modulus_mpa = spec.g_modulus_mpa;
                mat.thermal_expansion_per_k = spec.thermal_expansion_per_k;
                if density.is_none() {
                    mat.unit_mass_kg_m3 = spec.default_density_kg_m3;
                }
                changed = true;
            } else {
                mat.quality = trimmed.to_string();
                if !unknown_grades.iter().any(|u| u.eq_ignore_ascii_case(trimmed)) {
                    unknown_grades.push(trimmed.to_string());
                }
                changed = true;
            }
        }
    }
    if let Some(rho) = density {
        mat.unit_mass_kg_m3 = rho;
        changed = true;
    }
    changed
}

fn ensure_material_for_type(saf: &mut SafModel, sources: &mut Vec<&'static str>, mat_type: &str, name_hint: &str) -> Option<usize> {
    if let Some(idx) = saf.materials.iter().position(|m| m.mat_type.eq_ignore_ascii_case(mat_type)) {
        return Some(idx);
    }
    if mat_type.eq_ignore_ascii_case("Timber") {
        let mat = SafMaterial {
            id: format!("MAT:TIMBER:{}", name_hint.to_ascii_uppercase()),
            name: "TIMBER_STRUCT".into(),
            mat_type: "Timber".into(),
            subtype: None,
            quality: "C24".into(),
            unit_mass_kg_m3: 420.0,
            e_modulus_mpa: 11_000.0,
            g_modulus_mpa: 690.0,
            poisson: 0.35,
            thermal_expansion_per_k: 0.5e-5,
        };
        saf.materials.push(mat);
        sources.push("default_saf");
        return Some(saf.materials.len() - 1);
    }
    None
}

fn rebind_all_cross_sections(saf: &mut SafModel, material_name: &str) {
    for cs in &mut saf.cross_sections {
        cs.material = material_name.to_string();
    }
}

fn rebind_beam_cross_sections(saf: &mut SafModel, material_name: &str) {
    let beam_cs_names: Vec<String> =
        saf.curve_members.iter().filter(|m| m.member_type.eq_ignore_ascii_case("Beam")).map(|m| m.cross_section.clone()).collect();
    for cs in &mut saf.cross_sections {
        if beam_cs_names.iter().any(|n| n == &cs.name) {
            cs.material = material_name.to_string();
        }
    }
}

/// Applies host BIMCraft material physical properties (`density`, `grade` / `parameters.grade`)
/// and explicit plugin parameters (`density_kg_m3`, `grade`, `material_overrides`) onto `saf`,
/// rebinding 1D cross-sections when switching to Steel/Timber, and computes total unfactored
/// and factored self-weight (kN) across all 1D structural members.
pub fn apply_material_properties(
    saf: &mut SafModel,
    host_materials: &Value,
    params: &Value,
    self_weight_factor: f64,
) -> MaterialResolutionReport {
    let swf = if self_weight_factor.is_finite() && self_weight_factor >= 0.0 { self_weight_factor } else { 0.0 };
    let mut sources: Vec<&'static str> = vec!["default_saf"; saf.materials.len()];
    let mut unknown_grades: Vec<String> = Vec::new();

    // 1. Apply host BIMCraft materials:
    //    - Object map shape: `{ "materials": { name: { density, grade, parameters } } }` or `{ name: { ... } }`
    //    - Read-only `assets {"kind": "materials"}` array shape: `{ "materials": [ { "name": ..., "density"?: ..., "grade"?: ... } ] }`
    let mut host_entries: Vec<(&str, &serde_json::Map<String, Value>)> = Vec::new();
    if let Some(arr) = host_materials.get("materials").and_then(Value::as_array) {
        for item in arr {
            if let Some(obj) = item.as_object()
                && let Some(name) = obj.get("name").and_then(Value::as_str)
            {
                host_entries.push((name, obj));
            }
        }
    } else if let Some(map) = host_materials.get("materials").and_then(Value::as_object).or_else(|| host_materials.as_object()) {
        for (name, val) in map {
            if let Some(obj) = val.as_object() {
                host_entries.push((name.as_str(), obj));
            }
        }
    }
    let mut host_concrete_updated = false;
    let mut host_steel_name: Option<String> = None;
    let mut host_timber_name: Option<String> = None;
    for (name, obj) in host_entries {
        let density = valid_density(obj.get("density"));
        let grade = obj
            .get("grade")
            .or_else(|| obj.get("parameters").and_then(|p| p.get("grade").or_else(|| p.get("Grade"))))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if density.is_none() && grade.is_none() {
            continue;
        }
        let target_type = grade.and_then(lookup_grade_spec).map(|s| s.mat_type).or_else(|| infer_mat_type_from_name(name));
        let Some(target_type) = target_type else {
            continue;
        };

        if let Some(idx) = ensure_material_for_type(saf, &mut sources, target_type, name)
            && apply_spec_to_material(&mut saf.materials[idx], grade, density, &mut unknown_grades)
        {
            sources[idx] = "host_material";
            let mat_name = saf.materials[idx].name.clone();
            match target_type {
                "Concrete" => host_concrete_updated = true,
                "Steel" => host_steel_name = Some(mat_name),
                "Timber" => host_timber_name = Some(mat_name),
                _ => {}
            }
        }
    }
    if let Some(s_name) = host_steel_name {
        if host_concrete_updated {
            rebind_beam_cross_sections(saf, &s_name);
        } else {
            rebind_all_cross_sections(saf, &s_name);
        }
    } else if let Some(t_name) = host_timber_name
        && !host_concrete_updated
    {
        rebind_all_cross_sections(saf, &t_name);
    }

    // 2. Apply explicit plugin parameters (`grade` and/or `density_kg_m3` override primary structural frame material)
    let param_grade = params.get("grade").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
    let param_density = valid_density(params.get("density_kg_m3").or_else(|| params.get("density")));
    if param_grade.is_some() || param_density.is_some() {
        let target_idx = if let Some(spec) = param_grade.and_then(lookup_grade_spec) {
            ensure_material_for_type(saf, &mut sources, spec.mat_type, spec.quality)
        } else {
            saf.cross_sections
                .first()
                .and_then(|cs| saf.materials.iter().position(|m| m.name == cs.material))
                .or(if saf.materials.is_empty() { None } else { Some(0) })
        };
        if let Some(idx) = target_idx
            && apply_spec_to_material(&mut saf.materials[idx], param_grade, param_density, &mut unknown_grades)
        {
            sources[idx] = "param_override";
            let mat_name = saf.materials[idx].name.clone();
            rebind_all_cross_sections(saf, &mat_name);
        }
    }

    // 3. Apply explicit `material_overrides` array if provided (order-independent cross-section rebinding)
    if let Some(arr) = params.get("material_overrides").and_then(Value::as_array) {
        let mut ov_concrete_name: Option<String> = None;
        let mut ov_steel_name: Option<String> = None;
        let mut ov_timber_name: Option<String> = None;
        for item in arr {
            let density = valid_density(item.get("density_kg_m3").or_else(|| item.get("density")));
            let grade = item.get("grade").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
            if density.is_none() && grade.is_none() {
                continue;
            }
            let by_name = item.get("name").and_then(Value::as_str);
            let target_idx = by_name
                .and_then(|n| saf.materials.iter().position(|m| m.name.eq_ignore_ascii_case(n) || m.mat_type.eq_ignore_ascii_case(n)))
                .or_else(|| {
                    let inferred =
                        grade.and_then(lookup_grade_spec).map(|s| s.mat_type).or_else(|| by_name.and_then(infer_mat_type_from_name));
                    inferred.and_then(|mt| ensure_material_for_type(saf, &mut sources, mt, by_name.unwrap_or(mt)))
                });
            if let Some(idx) = target_idx
                && apply_spec_to_material(&mut saf.materials[idx], grade, density, &mut unknown_grades)
            {
                sources[idx] = "param_override";
                let mat_name = saf.materials[idx].name.clone();
                if saf.materials[idx].mat_type.eq_ignore_ascii_case("Concrete") {
                    ov_concrete_name = Some(mat_name);
                } else if saf.materials[idx].mat_type.eq_ignore_ascii_case("Steel") {
                    ov_steel_name = Some(mat_name);
                } else if saf.materials[idx].mat_type.eq_ignore_ascii_case("Timber") {
                    ov_timber_name = Some(mat_name);
                }
            }
        }
        if let Some(c_name) = &ov_concrete_name {
            rebind_all_cross_sections(saf, c_name);
        }
        if let Some(s_name) = &ov_steel_name {
            if ov_concrete_name.is_some() {
                rebind_beam_cross_sections(saf, s_name);
            } else {
                rebind_all_cross_sections(saf, s_name);
            }
        } else if let Some(t_name) = &ov_timber_name
            && ov_concrete_name.is_none()
        {
            rebind_all_cross_sections(saf, t_name);
        }
    }

    // 4. Compute total unfactored and factored self-weight (kN) across all 1D curve members
    let mut unfactored_kn = 0.0_f64;
    for member in &saf.curve_members {
        let Some(cs) = saf.cross_sections.iter().find(|c| c.name == member.cross_section) else {
            continue;
        };
        let Some(mat) = saf.materials.iter().find(|m| m.name == cs.material) else {
            continue;
        };
        let mass_kg = mat.unit_mass_kg_m3 * cs.area_m2 * member.length_m;
        unfactored_kn += (mass_kg * GRAVITY_M_S2) / 1000.0;
    }

    let factored_kn = unfactored_kn * swf;
    let materials_applied = saf
        .materials
        .iter()
        .zip(sources)
        .map(|(m, src)| ResolvedMaterialInfo {
            name: m.name.clone(),
            mat_type: m.mat_type.clone(),
            grade: m.quality.clone(),
            density_kg_m3: (m.unit_mass_kg_m3 * 100.0).round() / 100.0,
            e_modulus_mpa: (m.e_modulus_mpa * 100.0).round() / 100.0,
            g_modulus_mpa: (m.g_modulus_mpa * 100.0).round() / 100.0,
            source: src,
        })
        .collect();

    MaterialResolutionReport {
        materials_applied,
        unknown_grades,
        unfactored_self_weight_kn: (unfactored_kn * 1000.0).round() / 1000.0,
        factored_self_weight_kn: (factored_kn * 1000.0).round() / 1000.0,
        self_weight_factor: swf,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::build_bim_model;
    use revcraft_formats::fea::{FeaLoadOptions, solve_saf_fea};
    use revcraft_formats::saf::extract_saf_model;
    use serde_json::json;

    fn sample_frame_saf() -> SafModel {
        let inspect = json!({
            "name": "Material Frame",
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
            json!({ "id": 1, "guid": "w1", "level": "lvl1", "start": [0.0, 0.0], "end": [6000.0, 0.0], "height": 3000.0, "thickness": 300.0, "type": "Exterior - 300mm" }),
            json!({ "id": 2, "guid": "w2", "level": "lvl1", "start": [6000.0, 0.0], "end": [6000.0, 5000.0], "height": 3000.0, "thickness": 300.0, "type": "Exterior - 300mm" }),
            json!({ "id": 3, "guid": "w3", "level": "lvl1", "start": [6000.0, 5000.0], "end": [0.0, 5000.0], "height": 3000.0, "thickness": 300.0, "type": "Exterior - 300mm" }),
            json!({ "id": 4, "guid": "w4", "level": "lvl1", "start": [0.0, 5000.0], "end": [0.0, 0.0], "height": 3000.0, "thickness": 300.0, "type": "Exterior - 300mm" }),
        ];
        let (model, _) = build_bim_model(&inspect, &levels, &walls, &[], &[], &[], &[], &[], &[], &[], &[], true);
        extract_saf_model(&model, 0.05, "Fixed")
    }

    #[test]
    fn host_material_density_and_grade_scale_fea_self_weight_and_reactions() {
        let mut saf_light = sample_frame_saf();
        let mut saf_heavy = sample_frame_saf();

        let host_light = json!({
            "materials": {
                "Concrete": { "density": 1800.0, "grade": "C25/30" }
            }
        });
        let host_heavy = json!({
            "materials": {
                "Concrete": { "density": 2400.0, "grade": "C30/37" }
            }
        });

        let r_light = apply_material_properties(&mut saf_light, &host_light, &json!({}), 1.35);
        let r_heavy = apply_material_properties(&mut saf_heavy, &host_heavy, &json!({}), 1.35);

        assert!(r_light.unfactored_self_weight_kn > 0.0);
        let ratio = r_heavy.unfactored_self_weight_kn / r_light.unfactored_self_weight_kn;
        assert!((ratio - (2400.0 / 1800.0)).abs() < 1e-3, "ratio={ratio}");

        let conc = r_heavy.materials_applied.iter().find(|m| m.mat_type == "Concrete").unwrap();
        assert_eq!(conc.grade, "C30/37");
        assert!((conc.density_kg_m3 - 2400.0).abs() < 1e-6);
        assert!((conc.e_modulus_mpa - 33_000.0).abs() < 1e-6);
        assert_eq!(conc.source, "host_material");

        // Solve pure self-weight (zero UDL / zero lateral) and verify vertical reaction sum matches factored self-weight
        let opts = FeaLoadOptions {
            beam_udl_kn_m: 0.0,
            self_weight_factor: 1.35,
            slab_pressure_kpa: 0.0,
            lateral_x_kn: 0.0,
            p_delta: false,
            modal_modes: 0,
            ..FeaLoadOptions::default()
        };
        let fea_light = solve_saf_fea(&saf_light, &opts).unwrap();
        let fea_heavy = solve_saf_fea(&saf_heavy, &opts).unwrap();
        let rz_light: f64 = fea_light.reactions.iter().map(|r| r.fz_kn).sum();
        let rz_heavy: f64 = fea_heavy.reactions.iter().map(|r| r.fz_kn).sum();
        assert!(rz_heavy > rz_light, "heavier density must produce larger vertical reactions");
        assert!((rz_heavy / rz_light - (2400.0 / 1800.0)).abs() < 1e-2, "rz ratio={}", rz_heavy / rz_light);
    }

    #[test]
    fn param_override_switches_grade_to_steel_s355_and_timber_c24() {
        let mut saf_steel = sample_frame_saf();
        let rep_steel = apply_material_properties(&mut saf_steel, &json!({}), &json!({ "grade": "S355" }), 1.35);
        let m = rep_steel.materials_applied.iter().find(|m| m.mat_type == "Steel").unwrap();
        assert_eq!(m.name, "STEEL_S355");
        assert_eq!(m.grade, "S355");
        assert!((m.density_kg_m3 - 7850.0).abs() < 1e-6);
        assert!((m.e_modulus_mpa - 210_000.0).abs() < 1e-6);
        assert_eq!(m.source, "param_override");
        assert!(saf_steel.cross_sections.iter().all(|cs| cs.material == "STEEL_S355"));

        let mut saf_timber = sample_frame_saf();
        let rep_timber = apply_material_properties(&mut saf_timber, &json!({}), &json!({ "grade": "C24" }), 1.35);
        let mt = rep_timber.materials_applied.iter().find(|m| m.mat_type == "Timber").unwrap();
        assert_eq!(mt.name, "TIMBER_STRUCT");
        assert_eq!(mt.grade, "C24");
        assert!((mt.density_kg_m3 - 420.0).abs() < 1e-6);
        assert!((mt.e_modulus_mpa - 11_000.0).abs() < 1e-6);
        assert!(saf_timber.cross_sections.iter().all(|cs| cs.material == "TIMBER_STRUCT"));
        assert!(rep_timber.unfactored_self_weight_kn < rep_steel.unfactored_self_weight_kn);
    }

    #[test]
    fn host_steel_and_timber_rebind_cross_sections_and_scale_fea_reactions() {
        let mut saf_steel = sample_frame_saf();
        let host_steel = json!({
            "Structural Steel": {
                "density": 7850.0,
                "mass_per_m2": 0.0,
                "parameters": { "grade": "S355" }
            }
        });
        let r_steel = apply_material_properties(&mut saf_steel, &host_steel, &json!({}), 1.35);
        assert!(saf_steel.cross_sections.iter().all(|cs| cs.material == "STEEL_S355"));

        let mut saf_timber = sample_frame_saf();
        let host_timber = json!({
            "Glulam Timber": {
                "density": 420.0,
                "parameters": { "Grade": " gl24h " }
            }
        });
        let r_timber = apply_material_properties(&mut saf_timber, &host_timber, &json!({}), 1.35);
        assert!(saf_timber.cross_sections.iter().all(|cs| cs.material == "TIMBER_STRUCT"));
        let timber_mat = r_timber.materials_applied.iter().find(|m| m.mat_type == "Timber").unwrap();
        assert_eq!(timber_mat.grade, "GL24h");
        assert!((timber_mat.e_modulus_mpa - 11_500.0).abs() < 1e-6);

        let opts = FeaLoadOptions {
            beam_udl_kn_m: 0.0,
            self_weight_factor: 1.35,
            slab_pressure_kpa: 0.0,
            lateral_x_kn: 0.0,
            p_delta: false,
            modal_modes: 0,
            ..FeaLoadOptions::default()
        };
        let rz_steel: f64 = solve_saf_fea(&saf_steel, &opts).unwrap().reactions.iter().map(|r| r.fz_kn).sum();
        let rz_timber: f64 = solve_saf_fea(&saf_timber, &opts).unwrap().reactions.iter().map(|r| r.fz_kn).sum();
        assert!(r_steel.unfactored_self_weight_kn > r_timber.unfactored_self_weight_kn * 15.0);
        // Exact vertical equilibrium check: ΔΣFz across supports must equal Δ(factored 1D self-weight)
        let delta_rz = rz_steel - rz_timber;
        let delta_sw = r_steel.factored_self_weight_kn - r_timber.factored_self_weight_kn;
        assert!(delta_rz > 0.0 && (delta_rz - delta_sw).abs() < 0.5, "delta_rz={delta_rz}, delta_sw={delta_sw}");
    }

    #[test]
    fn material_overrides_case_insensitive_unknown_and_edge_factors() {
        let mut saf = sample_frame_saf();
        let rep = apply_material_properties(
            &mut saf,
            &json!("not-an-object"),
            &json!({
                "material_overrides": [
                    { "name": "Timber", "grade": " c24 ", "density_kg_m3": 450.0 }
                ]
            }),
            f64::NAN,
        );
        assert!((rep.self_weight_factor - 0.0).abs() < 1e-9);
        assert!((rep.factored_self_weight_kn - 0.0).abs() < 1e-9);
        assert!(saf.cross_sections.iter().all(|cs| cs.material == "TIMBER_STRUCT"));
        let tm = rep.materials_applied.iter().find(|m| m.mat_type == "Timber").unwrap();
        assert!((tm.density_kg_m3 - 450.0).abs() < 1e-6);

        // Empty curve_members and unknown grade string behave safely
        let mut empty_saf = sample_frame_saf();
        empty_saf.curve_members.clear();
        let rep_empty = apply_material_properties(&mut empty_saf, &json!({}), &json!({ "grade": "CUSTOM-X99" }), -2.0);
        assert!((rep_empty.unfactored_self_weight_kn - 0.0).abs() < 1e-9);
        assert!((rep_empty.self_weight_factor - 0.0).abs() < 1e-9);

        // Read-only `assets {"kind": "materials"}` array shape is parsed cleanly
        let mut saf_arr = sample_frame_saf();
        let assets_arr = json!({
            "materials": [
                { "name": "Concrete", "uses": 10, "density": 2350.0, "grade": "C35/45" },
                { "name": "Glass", "uses": 4 }
            ]
        });
        let rep_arr = apply_material_properties(&mut saf_arr, &assets_arr, &json!({}), 1.35);
        let conc = rep_arr.materials_applied.iter().find(|m| m.mat_type == "Concrete").unwrap();
        assert_eq!(conc.grade, "C35/45");
        assert!((conc.density_kg_m3 - 2350.0).abs() < 1e-6);
        assert_eq!(conc.source, "host_material");
    }

    #[test]
    fn hostile_density_values_are_ignored_safely() {
        let mut saf = sample_frame_saf();
        let default_rho = saf.materials[0].unit_mass_kg_m3;
        let hostile = json!({
            "materials": {
                "Concrete": { "density": -500.0 },
                "Steel": { "density": 9999999.0 }
            }
        });
        let rep = apply_material_properties(&mut saf, &hostile, &json!({ "density_kg_m3": 0.0 }), 1.35);
        assert!((saf.materials[0].unit_mass_kg_m3 - default_rho).abs() < 1e-6);
        assert_eq!(rep.materials_applied[0].source, "default_saf");
    }

    #[test]
    fn timber_uses_en338_en14080_orthotropic_shear_modulus_and_unknown_grades_reported() {
        let mut saf = sample_frame_saf();
        let rep = apply_material_properties(&mut saf, &json!({}), &json!({ "grade": "GL24h" }), 1.35);
        let tm = rep.materials_applied.iter().find(|m| m.mat_type == "Timber").unwrap();
        assert!((tm.g_modulus_mpa - 650.0).abs() < 1e-6, "EN 14080 GL24h G_mean must be 650 MPa: {}", tm.g_modulus_mpa);
        assert!(rep.unknown_grades.is_empty());

        let mut saf_c24 = sample_frame_saf();
        let rep_c24 = apply_material_properties(&mut saf_c24, &json!({}), &json!({ "grade": "C24" }), 1.35);
        let tm_c24 = rep_c24.materials_applied.iter().find(|m| m.mat_type == "Timber").unwrap();
        assert!((tm_c24.g_modulus_mpa - 690.0).abs() < 1e-6, "EN 338 C24 G_mean must be 690 MPa: {}", tm_c24.g_modulus_mpa);

        let mut saf_unk = sample_frame_saf();
        let rep_unk = apply_material_properties(&mut saf_unk, &json!({}), &json!({ "grade": "CUSTOM-X99" }), 1.35);
        assert_eq!(rep_unk.unknown_grades, vec!["CUSTOM-X99".to_string()]);
    }

    #[test]
    fn material_overrides_multi_entry_rebinding_is_order_independent() {
        let mut saf_a = sample_frame_saf();
        let params_a = json!({
            "material_overrides": [
                { "name": "Concrete", "grade": "C35/45" },
                { "name": "Steel", "grade": "S355" }
            ]
        });
        let rep_a = apply_material_properties(&mut saf_a, &json!({}), &params_a, 1.35);

        let mut saf_b = sample_frame_saf();
        let params_b = json!({
            "material_overrides": [
                { "name": "Steel", "grade": "S355" },
                { "name": "Concrete", "grade": "C35/45" }
            ]
        });
        let rep_b = apply_material_properties(&mut saf_b, &json!({}), &params_b, 1.35);

        assert_eq!(
            saf_a.cross_sections.iter().map(|c| (&c.name, &c.material)).collect::<Vec<_>>(),
            saf_b.cross_sections.iter().map(|c| (&c.name, &c.material)).collect::<Vec<_>>()
        );
        assert!((rep_a.unfactored_self_weight_kn - rep_b.unfactored_self_weight_kn).abs() < 1e-6);
    }
}
