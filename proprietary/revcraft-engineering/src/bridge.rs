//! Unified bridge converting `revcraft_rvt_writer::RvtWriter` models into
//! `revcraft_engineering::bim::BimModel` and running the multi-discipline
//! engineering analysis suite (SAF + 3D FEA + EC2/ACI 318 + BS 8666 BBS +
//! ISO 13790/NYCECC 2020 BEM & BRE Daylight + MEP networks + 5D QTO).

use std::collections::BTreeMap;

use revcraft_rvt_writer::{CategoryId, ElementSpec, ElementTransformRecord, GridCurve, METERS_PER_FOOT, RvtWriter};
use serde::{Deserialize, Serialize};

use crate::bim::analysis::compute_qto;
use crate::bim::bbs::{RoundingMode, generate_bbs_for_model};
use crate::bim::bem::{EnvelopePreset, analyze_model_bem};
use crate::bim::mep_network::{extract_duct_tree_from_model, extract_pipe_network_from_model};
use crate::bim::structural_code::{DesignCode, check_model_structural_codes};
use crate::bim::{
    BimModel, Door, Duct, Floor, Foundation, GridLine, Level, MepSystem, Pipe, Roof, Room, Stair, StructuralBeam, StructuralColumn, Wall,
    Window,
};
use crate::fea::{FeaLoadOptions, solve_saf_fea};
use crate::geom::{StairTopology, Vec2, Vec3, WallCurve};
use crate::saf::extract_saf_model;
use crate::saf_xlsx::export_saf_xlsx;

/// Configuration options for running the unified studio engineering suite.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EngineeringSuiteOptions {
    /// Structural design code (`DesignCode::Eurocode2`, `DesignCode::Aci318_19`, or `DesignCode::Both`).
    pub design_code: DesignCode,
    /// Envelope climate/code preset for ISO 13790 / NYCECC 2020 BEM compliance.
    pub envelope_preset: EnvelopePreset,
    /// SAF analytical node snap tolerance in meters (clamped to `[0.01, 2.0]`).
    pub saf_snap_tol_m: f64,
    /// SAF support condition (`"Rigid"`, `"Pinned"`, or `"Hinged"`).
    pub saf_support_type: String,
    /// FEA uniform distributed beam load in kN/m (clamped to `[0.0, 500.0]`).
    pub fea_beam_udl_kn_m: f64,
    /// FEA slab surface pressure in kPa (clamped to `[0.0, 200.0]`).
    pub fea_slab_pressure_kpa: f64,
    /// Whether bridged `CategoryId::Wall` elements are marked structural (shear walls in SAF/FEA).
    pub structural_walls: bool,
    /// Default wall assembly type assigned to bridged `CategoryId::Wall` elements.
    pub default_wall_assembly: String,
    /// Supply head in meters for pressurized pipe network hydraulic analysis (clamped to `[5.0, 200.0]`).
    pub mep_supply_head_m: f64,
    /// RSMeans / regional Cost Index multiplier for 5D QTO (clamped to `[0.1, 10.0]`).
    pub qto_cci: f64,
    /// Whether to include the byte length of a generated SAF v2.1.0 OOXML `.xlsx` workbook
    /// (computed purely in-memory as a `Vec<u8>` with zero filesystem/disk I/O).
    pub generate_saf_xlsx: bool,
}

impl Default for EngineeringSuiteOptions {
    fn default() -> Self {
        Self {
            design_code: DesignCode::Aci318_19,
            envelope_preset: EnvelopePreset::Nycecc2020Zone4A,
            saf_snap_tol_m: 0.25,
            saf_support_type: "Rigid".to_string(),
            fea_beam_udl_kn_m: 12.0,
            fea_slab_pressure_kpa: 4.0,
            structural_walls: false,
            default_wall_assembly: "Ext_Brick_300".to_string(),
            mep_supply_head_m: 35.0,
            qto_cci: 1.0,
            generate_saf_xlsx: true,
        }
    }
}

/// Unified multi-discipline engineering report produced from a live `RvtWriter` model.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioEngineeringSuiteReport {
    pub project_name: String,
    pub bridged_levels: usize,
    pub bridged_walls: usize,
    pub bridged_floors: usize,
    pub bridged_roofs: usize,
    pub bridged_columns: usize,
    pub bridged_beams: usize,
    pub bridged_foundations: usize,
    pub bridged_pipes: usize,
    pub bridged_ducts: usize,
    pub skipped_elements: usize,
    pub saf_nodes: usize,
    pub saf_curve_members: usize,
    pub saf_surface_members: usize,
    pub saf_xlsx_bytes: usize,
    pub fea_solved: bool,
    pub fea_max_displacement_mm: Option<f64>,
    pub fea_total_vertical_reaction_kn: Option<f64>,
    pub fea_error: Option<String>,
    pub structural_code_checked_members: usize,
    pub structural_code_passing: usize,
    pub structural_code_failing: usize,
    pub bbs_total_bars: usize,
    pub bbs_total_mass_kg: f64,
    pub bem_annual_heating_kwh: f64,
    pub bem_annual_cooling_kwh: f64,
    pub bem_eui_kwh_m2_yr: f64,
    pub bem_envelope_compliant: bool,
    pub mep_pipe_segments: usize,
    pub mep_duct_segments: usize,
    pub qto_grand_total_usd: f64,
}

fn nearest_level(levels: &[(String, f64)], z_m: f64) -> (String, f64) {
    levels
        .iter()
        .min_by(|a, b| {
            let da = (a.1 - z_m).abs();
            let db = (b.1 - z_m).abs();
            da.total_cmp(&db)
        })
        .cloned()
        .unwrap_or_else(|| ("Level 1".to_string(), 0.0))
}

fn bbox_meters(el: &ElementSpec) -> Option<([f64; 3], [f64; 3])> {
    let min = [el.bbox.min[0] * METERS_PER_FOOT, el.bbox.min[1] * METERS_PER_FOOT, el.bbox.min[2] * METERS_PER_FOOT];
    let max = [el.bbox.max[0] * METERS_PER_FOOT, el.bbox.max[1] * METERS_PER_FOOT, el.bbox.max[2] * METERS_PER_FOOT];
    if !min.iter().chain(max.iter()).all(|v| v.is_finite()) {
        return None;
    }
    for i in 0..3 {
        let span = max[i] - min[i];
        if !span.is_finite() || span < 0.0 {
            return None;
        }
    }
    Some((min, max))
}

#[inline]
fn midpoint(min: f64, max: f64) -> f64 {
    min + 0.5 * (max - min)
}

/// Converts a live `revcraft_rvt_writer::RvtWriter` project into a
/// `revcraft_engineering::bim::BimModel` using default `EngineeringSuiteOptions`.
pub fn rvt_writer_to_bim_model(writer: &RvtWriter) -> BimModel {
    rvt_writer_to_bim_model_with_options(writer, &EngineeringSuiteOptions::default()).0
}

/// Converts a live `revcraft_rvt_writer::RvtWriter` project into a
/// `revcraft_engineering::bim::BimModel` using caller-supplied options, returning
/// `(model, skipped_elements)` where `skipped_elements` counts unplaced, invalid-bbox,
/// or unmapped elements.
pub fn rvt_writer_to_bim_model_with_options(writer: &RvtWriter, opts: &EngineeringSuiteOptions) -> (BimModel, usize) {
    let project_name = if writer.info.last_save_path.trim().is_empty() {
        "RevCraft Studio Project".to_string()
    } else {
        writer.info.last_save_path.clone()
    };
    let mut model = BimModel::new(&project_name);
    model.levels.clear();

    let mut level_table: Vec<(String, f64)> = Vec::new();
    let mut level_by_id: BTreeMap<u32, (String, f64)> = BTreeMap::new();
    for lvl in &writer.levels {
        let elev_m = lvl.elevation_feet * METERS_PER_FOOT;
        if !elev_m.is_finite() {
            continue;
        }
        let name = if lvl.name.trim().is_empty() { format!("Level_{}", lvl.id) } else { lvl.name.clone() };
        model.levels.insert(name.clone(), Level { id: u64::from(lvl.id), name: name.clone(), elevation_m: elev_m });
        level_table.push((name.clone(), elev_m));
        level_by_id.insert(lvl.id, (name, elev_m));
    }
    if level_table.is_empty() {
        model.levels.insert("Level 1".to_string(), Level { id: 1, name: "Level 1".to_string(), elevation_m: 0.0 });
        level_table.push(("Level 1".to_string(), 0.0));
    }

    // Bridge committed structural grids (`writer.grids`) into `model.grids`.
    for g in &writer.grids {
        let (sx, sy, ex, ey) = match g.curve {
            GridCurve::Straight { start_m, end_m } => (start_m[0], start_m[1], end_m[0], end_m[1]),
            GridCurve::Arc { center_m, radius_m, start_angle_rad, end_angle_rad } => {
                if !radius_m.is_finite() || radius_m <= 1e-4 {
                    continue;
                }
                (
                    center_m[0] + radius_m * start_angle_rad.cos(),
                    center_m[1] + radius_m * start_angle_rad.sin(),
                    center_m[0] + radius_m * end_angle_rad.cos(),
                    center_m[1] + radius_m * end_angle_rad.sin(),
                )
            }
        };
        if !sx.is_finite() || !sy.is_finite() || !ex.is_finite() || !ey.is_finite() {
            continue;
        }
        if (ex - sx).hypot(ey - sy) <= 1e-4 {
            continue;
        }
        let label = if g.label.trim().is_empty() { format!("G{}", g.id) } else { g.label.trim().to_string() };
        model.grids.insert(
            format!("grid_{}", g.id),
            GridLine { id: u64::from(g.id), name: label, start: Vec2::new(sx, sy), end: Vec2::new(ex, ey) },
        );
    }

    let trf_by_id: BTreeMap<u32, &ElementTransformRecord> = writer.element_transforms.iter().map(|r| (r.element_id, r)).collect();
    let mut tag_by_host: BTreeMap<u32, &str> = BTreeMap::new();
    for t in &writer.annotation_tags {
        let lbl = t.label_text.trim();
        if !lbl.is_empty() {
            tag_by_host.entry(t.host_element_id).or_insert(lbl);
        }
    }

    let wall_assembly = if opts.default_wall_assembly.trim().is_empty() {
        "Ext_Brick_300".to_string()
    } else {
        opts.default_wall_assembly.trim().to_string()
    };

    type PendingHosted<'a> = (&'a ElementSpec, [f64; 3], [f64; 3], String, f64);
    let mut skipped_elements: usize = 0;
    let mut pending_doors: Vec<PendingHosted<'_>> = Vec::new();
    let mut pending_windows: Vec<PendingHosted<'_>> = Vec::new();
    let mut pending_stairs: Vec<PendingHosted<'_>> = Vec::new();

    for el in &writer.elements {
        if !el.placed {
            skipped_elements += 1;
            continue;
        }
        let Some((min, max)) = bbox_meters(el) else {
            skipped_elements += 1;
            continue;
        };
        let dx = (max[0] - min[0]).max(0.01);
        let dy = (max[1] - min[1]).max(0.01);
        let dz = (max[2] - min[2]).max(0.01);
        let (lvl_name, lvl_elev) = el
            .refs
            .iter()
            .find_map(|&r| u32::try_from(r).ok().and_then(|id| level_by_id.get(&id).cloned()))
            .unwrap_or_else(|| nearest_level(&level_table, min[2]));
        let el_key = format!("el_{}", el.id);

        match el.category {
            CategoryId::Wall => {
                let trf = trf_by_id.get(&el.id).copied();
                let yaw = trf.map_or(0.0, |r| if r.yaw_rad.is_finite() { r.yaw_rad } else { 0.0 });
                let sag = trf.map_or(0.0, |r| if r.arc_sagitta_m.is_finite() { r.arc_sagitta_m } else { 0.0 });
                let cx = midpoint(min[0], max[0]);
                let cy = midpoint(min[1], max[1]);
                let rot2 = |px: f64, py: f64| -> Vec2 {
                    if yaw.abs() <= 1e-9 {
                        Vec2::new(px, py)
                    } else {
                        let (s, c) = yaw.sin_cos();
                        let rx = px - cx;
                        let ry = py - cy;
                        Vec2::new(cx + rx * c - ry * s, cy + rx * s + ry * c)
                    }
                };
                let (start, end, curve, thickness_m) = if sag.abs() > 1e-4 {
                    let start = rot2(min[0], cy);
                    let end = rot2(max[0], cy);
                    let mid = rot2(cx, cy + sag);
                    (start, end, WallCurve::Arc { mid }, dy.clamp(0.04, 1.5))
                } else if dx >= dy {
                    (rot2(min[0], cy), rot2(max[0], cy), WallCurve::Line, dy.min(1.5))
                } else {
                    (rot2(cx, min[1]), rot2(cx, max[1]), WallCurve::Line, dx.min(1.5))
                };
                model.walls.insert(
                    el_key.clone(),
                    Wall {
                        id: u64::from(el.id),
                        name: el_key.clone(),
                        mark: format!("W-{}", el.id),
                        level: lvl_name,
                        top_level: None,
                        start,
                        end,
                        curve,
                        height_m: dz,
                        thickness_m,
                        assembly_type: wall_assembly.clone(),
                        is_curtain: false,
                        structural: opts.structural_walls,
                        phase: "New Construction".to_string(),
                        workset: if opts.structural_walls { "Structure".to_string() } else { "Architecture".to_string() },
                        params: BTreeMap::new(),
                    },
                );
            }
            CategoryId::Room => {
                let name = tag_by_host.get(&el.id).map(|s| (*s).to_string()).unwrap_or_else(|| format!("Room {}", el.id));
                model.rooms.insert(
                    el_key.clone(),
                    Room {
                        id: u64::from(el.id),
                        name,
                        number: format!("RM-{}", el.id),
                        level: lvl_name,
                        department: "General".to_string(),
                        boundary: vec![
                            Vec2::new(min[0], min[1]),
                            Vec2::new(max[0], min[1]),
                            Vec2::new(max[0], max[1]),
                            Vec2::new(min[0], max[1]),
                        ],
                        height_m: dz.max(2.4),
                        phase: "New Construction".to_string(),
                    },
                );
            }
            CategoryId::Floor => {
                model.floors.insert(
                    el_key.clone(),
                    Floor {
                        id: u64::from(el.id),
                        name: el_key,
                        level: lvl_name,
                        boundary: vec![
                            Vec2::new(min[0], min[1]),
                            Vec2::new(max[0], min[1]),
                            Vec2::new(max[0], max[1]),
                            Vec2::new(min[0], max[1]),
                        ],
                        thickness_m: dz.clamp(0.05, 1.5),
                        assembly_type: "Floor_Concrete_200".to_string(),
                        structural: true,
                        phase: "New Construction".to_string(),
                    },
                );
            }
            CategoryId::Roof => {
                model.roofs.insert(
                    el_key.clone(),
                    Roof {
                        id: u64::from(el.id),
                        name: el_key,
                        level: lvl_name,
                        boundary: vec![
                            Vec2::new(min[0], min[1]),
                            Vec2::new(max[0], min[1]),
                            Vec2::new(max[0], max[1]),
                            Vec2::new(min[0], max[1]),
                        ],
                        thickness_m: dz.clamp(0.05, 1.5),
                        slope_deg: 0.0,
                        overhang_m: 0.0,
                        assembly_type: "Roof_Insulated_300".to_string(),
                        phase: "New Construction".to_string(),
                    },
                );
            }
            CategoryId::StructuralColumn | CategoryId::Column => {
                let cx = midpoint(min[0], max[0]);
                let cy = midpoint(min[1], max[1]);
                model.columns.insert(
                    el_key.clone(),
                    StructuralColumn {
                        id: u64::from(el.id),
                        name: el_key,
                        mark: format!("C-{}", el.id),
                        base_level: lvl_name,
                        top_level: None,
                        position: Vec2::new(cx, cy),
                        width_m: dx.clamp(0.15, 2.5),
                        depth_m: dy.clamp(0.15, 2.5),
                        height_m: dz,
                        circular: false,
                        material: "Concrete C30/37".to_string(),
                        phase: "New Construction".to_string(),
                    },
                );
            }
            CategoryId::StructuralFoundation => {
                let cx = midpoint(min[0], max[0]);
                let cy = midpoint(min[1], max[1]);
                model.foundations.insert(
                    el_key.clone(),
                    Foundation {
                        id: u64::from(el.id),
                        name: el_key,
                        level: lvl_name,
                        position: Vec2::new(cx, cy),
                        width_m: dx.clamp(0.4, 10.0),
                        length_m: dy.clamp(0.4, 10.0),
                        depth_m: dz.clamp(0.2, 5.0),
                        material: "Concrete C30/37".to_string(),
                        phase: "New Construction".to_string(),
                    },
                );
            }
            CategoryId::Beam => {
                // `StructuralBeam::start.z` / `end.z` are offsets relative to `bm.level`.
                let cz_rel = midpoint(min[2], max[2]) - lvl_elev;
                let (start, end, width_m) = if dx >= dy {
                    let cy = midpoint(min[1], max[1]);
                    (Vec3::new(min[0], cy, cz_rel), Vec3::new(max[0], cy, cz_rel), dy.clamp(0.15, 2.0))
                } else {
                    let cx = midpoint(min[0], max[0]);
                    (Vec3::new(cx, min[1], cz_rel), Vec3::new(cx, max[1], cz_rel), dx.clamp(0.15, 2.0))
                };
                model.beams.insert(
                    el_key.clone(),
                    StructuralBeam {
                        id: u64::from(el.id),
                        name: el_key,
                        mark: format!("B-{}", el.id),
                        level: lvl_name,
                        start,
                        end,
                        width_m,
                        depth_m: dz.clamp(0.15, 2.0),
                        profile: format!("RC_{}x{}", (width_m * 1000.0).round() as u32, (dz.clamp(0.15, 2.0) * 1000.0).round() as u32),
                        material: "Concrete C30/37".to_string(),
                        phase: "New Construction".to_string(),
                    },
                );
            }
            CategoryId::Pipe => {
                let cz = midpoint(min[2], max[2]);
                let (start, end, diam) = if dx >= dy {
                    let cy = midpoint(min[1], max[1]);
                    (Vec3::new(min[0], cy, cz), Vec3::new(max[0], cy, cz), dy.min(dz).clamp(0.02, 1.0))
                } else {
                    let cx = midpoint(min[0], max[0]);
                    (Vec3::new(cx, min[1], cz), Vec3::new(cx, max[1], cz), dx.min(dz).clamp(0.02, 1.0))
                };
                // Nominal domestic water velocity 1.2 m/s (ASHRAE / IPC sizing rule-of-thumb).
                let pipe_area_m2 = std::f64::consts::FRAC_PI_4 * diam * diam;
                let flow_lps = (pipe_area_m2 * 1.2 * 1000.0).clamp(0.1, 500.0);
                model.pipes.insert(
                    el_key.clone(),
                    Pipe {
                        id: u64::from(el.id),
                        name: el_key,
                        level: lvl_name,
                        system: MepSystem::DomesticColdWater,
                        start,
                        end,
                        diameter_m: diam,
                        flow_lps,
                        phase: "New Construction".to_string(),
                    },
                );
            }
            CategoryId::Duct => {
                let cz = midpoint(min[2], max[2]);
                let (start, end, width_m) = if dx >= dy {
                    let cy = midpoint(min[1], max[1]);
                    (Vec3::new(min[0], cy, cz), Vec3::new(max[0], cy, cz), dy.clamp(0.1, 2.0))
                } else {
                    let cx = midpoint(min[0], max[0]);
                    (Vec3::new(cx, min[1], cz), Vec3::new(cx, max[1], cz), dx.clamp(0.1, 2.0))
                };
                let height_m = dz.clamp(0.1, 2.0);
                // Nominal supply duct velocity 5.0 m/s (ASHRAE Ch. 21 equal-friction target).
                let airflow_lps = (width_m * height_m * 5.0 * 1000.0).clamp(10.0, 25_000.0);
                model.ducts.insert(
                    el_key.clone(),
                    Duct {
                        id: u64::from(el.id),
                        name: el_key,
                        level: lvl_name,
                        system: MepSystem::SupplyAir,
                        start,
                        end,
                        width_m,
                        height_m,
                        airflow_lps,
                        phase: "New Construction".to_string(),
                    },
                );
            }
            CategoryId::Door => {
                pending_doors.push((el, min, max, lvl_name, lvl_elev));
            }
            CategoryId::Window => {
                pending_windows.push((el, min, max, lvl_name, lvl_elev));
            }
            CategoryId::Stair | CategoryId::StairRun => {
                pending_stairs.push((el, min, max, lvl_name, lvl_elev));
            }
            _ => {
                skipped_elements += 1;
            }
        }
    }

    // Second pass: resolve hosted Doors, Windows, and Stairs now that `model.walls` and `level_table` are populated.
    let find_host_wall = |el: &ElementSpec, cx: f64, cy: f64, lvl_name: &str, width_m: f64| -> Option<(String, f64)> {
        if !cx.is_finite() || !cy.is_finite() || !width_m.is_finite() {
            return None;
        }
        let project_on_wall = |w: &Wall| -> Option<(f64, f64)> {
            let v = w.end.minus(w.start);
            let len = v.length();
            if !len.is_finite() || len <= 1e-4 {
                return None;
            }
            let dir = v.scale(1.0 / len);
            let rel = Vec2::new(cx - w.start.x, cy - w.start.y);
            let t = rel.dot(dir).clamp(0.0, len);
            let closest = w.start.plus(dir.scale(t));
            let dist = Vec2::new(cx - closest.x, cy - closest.y).length();
            if !dist.is_finite() {
                return None;
            }
            let offset = (t - width_m * 0.5).clamp(0.0, (len - width_m).max(0.0));
            Some((dist, offset))
        };

        // 1. Explicit wall reference in `el.refs`
        for &r in &el.refs {
            let key = format!("el_{r}");
            if let Some(w) = model.walls.get(&key)
                && let Some((_, offset)) = project_on_wall(w)
            {
                return Some((key, offset));
            }
        }

        // 2. Nearest wall on the same level within 2.5m (deterministic tie-break on wall key)
        let mut best: Option<(f64, String, f64)> = None;
        for (key, w) in &model.walls {
            if w.level != lvl_name {
                continue;
            }
            if let Some((dist, offset)) = project_on_wall(w)
                && dist <= 2.5
                && best.as_ref().is_none_or(|(bd, bk, _)| dist < *bd || ((dist - *bd).abs() <= 1e-9 && key.as_str() < bk.as_str()))
            {
                best = Some((dist, key.clone(), offset));
            }
        }
        best.map(|(_, k, off)| (k, off))
    };

    for (el, min, max, lvl_name, lvl_elev) in pending_doors {
        let dx = (max[0] - min[0]).max(0.01);
        let dy = (max[1] - min[1]).max(0.01);
        let dz = (max[2] - min[2]).max(0.01);
        let cx = midpoint(min[0], max[0]);
        let cy = midpoint(min[1], max[1]);
        let width_m = dx.max(dy).clamp(0.6, 4.0);
        if let Some((host_wall, offset_along_wall_m)) = find_host_wall(el, cx, cy, &lvl_name, width_m) {
            let el_key = format!("el_{}", el.id);
            model.doors.insert(
                el_key.clone(),
                Door {
                    id: u64::from(el.id),
                    name: tag_by_host.get(&el.id).map(|s| (*s).to_string()).unwrap_or_else(|| el_key.clone()),
                    mark: format!("D-{}", el.id),
                    host_wall,
                    offset_along_wall_m,
                    width_m,
                    height_m: dz.clamp(1.8, 3.6),
                    sill_m: (min[2] - lvl_elev).clamp(0.0, 0.5),
                    swing_left: (el.id % 2) == 0,
                    fire_rating: String::new(),
                    family_type: "Single-Flush".to_string(),
                    phase: "New Construction".to_string(),
                    params: BTreeMap::new(),
                },
            );
        } else {
            skipped_elements += 1;
        }
    }

    for (el, min, max, lvl_name, lvl_elev) in pending_windows {
        let dx = (max[0] - min[0]).max(0.01);
        let dy = (max[1] - min[1]).max(0.01);
        let dz = (max[2] - min[2]).max(0.01);
        let cx = midpoint(min[0], max[0]);
        let cy = midpoint(min[1], max[1]);
        let width_m = dx.max(dy).clamp(0.4, 8.0);
        if let Some((host_wall, offset_along_wall_m)) = find_host_wall(el, cx, cy, &lvl_name, width_m) {
            let el_key = format!("el_{}", el.id);
            model.windows.insert(
                el_key.clone(),
                Window {
                    id: u64::from(el.id),
                    name: tag_by_host.get(&el.id).map(|s| (*s).to_string()).unwrap_or_else(|| el_key.clone()),
                    mark: format!("WN-{}", el.id),
                    host_wall,
                    offset_along_wall_m,
                    width_m,
                    height_m: dz.clamp(0.4, 5.0),
                    sill_m: (min[2] - lvl_elev).clamp(0.0, 3.0),
                    u_value: 1.6,
                    family_type: "Fixed-Glazed".to_string(),
                    phase: "New Construction".to_string(),
                    params: BTreeMap::new(),
                },
            );
        } else {
            skipped_elements += 1;
        }
    }

    let mut sorted_lvls = level_table.clone();
    sorted_lvls.sort_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
    for (el, min, max, lvl_name, lvl_elev) in pending_stairs {
        let dx = (max[0] - min[0]).max(0.01);
        let dy = (max[1] - min[1]).max(0.01);
        let dz = (max[2] - min[2]).max(0.01);
        let cx = midpoint(min[0], max[0]);
        let cy = midpoint(min[1], max[1]);
        let (start, end, width_m) = if dx >= dy {
            (Vec2::new(min[0], cy), Vec2::new(max[0], cy), dy.clamp(0.8, 6.0))
        } else {
            (Vec2::new(cx, min[1]), Vec2::new(cx, max[1]), dx.clamp(0.8, 6.0))
        };
        let top_level =
            sorted_lvls.iter().find(|(_, elev)| *elev > lvl_elev + 0.25).map(|(n, _)| n.clone()).unwrap_or_else(|| lvl_name.clone());
        let risers = ((dz / 0.175).round() as usize).clamp(4, 40);
        let el_key = format!("el_{}", el.id);
        model.stairs.insert(
            el_key.clone(),
            Stair {
                id: u64::from(el.id),
                name: tag_by_host.get(&el.id).map(|s| (*s).to_string()).unwrap_or_else(|| el_key.clone()),
                base_level: lvl_name,
                top_level,
                start,
                end,
                width_m,
                risers,
                phase: "New Construction".to_string(),
                topology: StairTopology::Straight,
                stories: 1,
                include_railings: true,
            },
        );
    }

    (model, skipped_elements)
}

/// Executes the complete unified engineering analysis suite against a live `RvtWriter`.
///
/// Note: When `opts.generate_saf_xlsx` is `true`, the SAF v2.1.0 `.xlsx` workbook is
/// assembled purely in memory (`Vec<u8>`) with zero filesystem/disk I/O.
pub fn run_studio_engineering_suite(writer: &RvtWriter, opts: &EngineeringSuiteOptions) -> StudioEngineeringSuiteReport {
    let (model, skipped_elements) = rvt_writer_to_bim_model_with_options(writer, opts);
    run_engineering_suite_on_model(&model, skipped_elements, opts)
}

/// Executes the complete unified engineering analysis suite against an already-bridged
/// `BimModel` snapshot (allowing callers to drop `RvtWriter` read locks before running
/// CPU-intensive FEA/BEM/MEP/QTO/XLSX computation on a blocking worker thread).
///
/// Pure in-memory computation: zero filesystem/disk I/O even when `opts.generate_saf_xlsx` is `true`.
pub fn run_engineering_suite_on_model(
    model: &BimModel,
    skipped_elements: usize,
    opts: &EngineeringSuiteOptions,
) -> StudioEngineeringSuiteReport {
    let snap_tol = if opts.saf_snap_tol_m.is_finite() { opts.saf_snap_tol_m.clamp(0.01, 2.0) } else { 0.25 };
    let normalized_support =
        if opts.saf_support_type.trim().eq_ignore_ascii_case("pinned") || opts.saf_support_type.trim().eq_ignore_ascii_case("hinged") {
            "Hinged"
        } else {
            "Rigid"
        };
    let saf = extract_saf_model(model, snap_tol, normalized_support);
    let saf_xlsx_bytes = if opts.generate_saf_xlsx { export_saf_xlsx(&saf).len() } else { 0 };

    let fea_opts = FeaLoadOptions {
        beam_udl_kn_m: if opts.fea_beam_udl_kn_m.is_finite() { opts.fea_beam_udl_kn_m.clamp(0.0, 500.0) } else { 12.0 },
        slab_pressure_kpa: if opts.fea_slab_pressure_kpa.is_finite() { opts.fea_slab_pressure_kpa.clamp(0.0, 200.0) } else { 4.0 },
        ..FeaLoadOptions::default()
    };
    let (fea_solved, fea_max_displacement_mm, fea_total_vertical_reaction_kn, fea_error) = match solve_saf_fea(&saf, &fea_opts) {
        Ok(rep) => (true, Some(rep.max_displacement_mm), Some(rep.total_vertical_reaction_kn), None),
        Err(e) => (false, None, None, Some(e.to_string())),
    };

    let code_rep = check_model_structural_codes(model, opts.design_code);
    let bbs_rep = generate_bbs_for_model(model, RoundingMode::default(), true);
    let bem_rep = analyze_model_bem(model, opts.envelope_preset);
    let supply_head_m = if opts.mep_supply_head_m.is_finite() { opts.mep_supply_head_m.clamp(5.0, 200.0) } else { 35.0 };
    let pipe_net = extract_pipe_network_from_model(model, supply_head_m);
    let duct_tree = extract_duct_tree_from_model(model);
    let cci = if opts.qto_cci.is_finite() { opts.qto_cci.clamp(0.1, 10.0) } else { 1.0 };
    let qto_rep = compute_qto(model, cci);

    let bbs_total_bars: usize = bbs_rep.rows.iter().map(|r| r.total_no as usize).sum();

    StudioEngineeringSuiteReport {
        project_name: model.project_name.clone(),
        bridged_levels: model.levels.len(),
        bridged_walls: model.walls.len(),
        bridged_floors: model.floors.len(),
        bridged_roofs: model.roofs.len(),
        bridged_columns: model.columns.len(),
        bridged_beams: model.beams.len(),
        bridged_foundations: model.foundations.len(),
        bridged_pipes: model.pipes.len(),
        bridged_ducts: model.ducts.len(),
        skipped_elements,
        saf_nodes: saf.point_connections.len(),
        saf_curve_members: saf.curve_members.len(),
        saf_surface_members: saf.surface_members.len(),
        saf_xlsx_bytes,
        fea_solved,
        fea_max_displacement_mm,
        fea_total_vertical_reaction_kn,
        fea_error,
        structural_code_checked_members: code_rep.beams.len() + code_rep.columns.len(),
        structural_code_passing: code_rep.total_pass,
        structural_code_failing: code_rep.total_fail,
        bbs_total_bars,
        bbs_total_mass_kg: bbs_rep.grand_total_mass_kg,
        bem_annual_heating_kwh: bem_rep.annual_heating_nd_kwh,
        bem_annual_cooling_kwh: bem_rep.annual_cooling_nd_kwh,
        bem_eui_kwh_m2_yr: bem_rep.site_eui_kwh_m2_yr,
        bem_envelope_compliant: bem_rep.envelope.all_pass,
        mep_pipe_segments: pipe_net.as_ref().map_or(0, |n| n.links.len()),
        mep_duct_segments: duct_tree.len(),
        qto_grand_total_usd: qto_rep.direct_total_usd,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use revcraft_rvt_writer::{FeetBox, LevelSpec};

    fn sample_structural_rvt_writer() -> RvtWriter {
        let mut w = RvtWriter::new_project(2024, "BridgePortal.rvt");
        w.add_level(LevelSpec::from_meters(100, "Level 1", 0.0).unwrap());
        w.add_level(LevelSpec::from_meters(101, "Level 2", 3.5).unwrap());
        // 4 structural columns + 4 spread footings at corners of a 6m x 6m bay
        for (idx, (x, y)) in [(0.0, 0.0), (6.0, 0.0), (6.0, 6.0), (0.0, 6.0)].into_iter().enumerate() {
            w.add_element(ElementSpec {
                id: 150 + idx as u32,
                category: CategoryId::StructuralFoundation,
                placed: true,
                bbox: FeetBox::from_meters([x - 0.6, y - 0.6, -0.5], [x + 0.6, y + 0.6, 0.0]).unwrap(),
                refs: vec![],
            });
            w.add_element(ElementSpec {
                id: 200 + idx as u32,
                category: CategoryId::StructuralColumn,
                placed: true,
                bbox: FeetBox::from_meters([x - 0.2, y - 0.2, 0.0], [x + 0.2, y + 0.2, 3.5]).unwrap(),
                refs: vec![],
            });
        }
        // 4 structural beams closing the 6m x 6m frame at z=3.5m
        w.add_element(ElementSpec {
            id: 300,
            category: CategoryId::Beam,
            placed: true,
            bbox: FeetBox::from_meters([0.0, -0.15, 3.25], [6.0, 0.15, 3.75]).unwrap(),
            refs: vec![],
        });
        w.add_element(ElementSpec {
            id: 301,
            category: CategoryId::Beam,
            placed: true,
            bbox: FeetBox::from_meters([0.0, 5.85, 3.25], [6.0, 6.15, 3.75]).unwrap(),
            refs: vec![],
        });
        w.add_element(ElementSpec {
            id: 302,
            category: CategoryId::Beam,
            placed: true,
            bbox: FeetBox::from_meters([-0.15, 0.0, 3.25], [0.15, 6.0, 3.75]).unwrap(),
            refs: vec![],
        });
        w.add_element(ElementSpec {
            id: 303,
            category: CategoryId::Beam,
            placed: true,
            bbox: FeetBox::from_meters([5.85, 0.0, 3.25], [6.15, 6.0, 3.75]).unwrap(),
            refs: vec![],
        });
        // Floor slab + exterior wall + pipe + duct
        w.add_element(ElementSpec {
            id: 400,
            category: CategoryId::Floor,
            placed: true,
            bbox: FeetBox::from_meters([0.0, 0.0, 3.3], [6.0, 6.0, 3.5]).unwrap(),
            refs: vec![],
        });
        w.add_element(ElementSpec {
            id: 500,
            category: CategoryId::Wall,
            placed: true,
            bbox: FeetBox::from_meters([0.0, 0.0, 0.0], [6.0, 0.3, 3.5]).unwrap(),
            refs: vec![],
        });
        w.add_element(ElementSpec {
            id: 600,
            category: CategoryId::Pipe,
            placed: true,
            bbox: FeetBox::from_meters([0.5, 1.0, 2.8], [5.5, 1.05, 2.85]).unwrap(),
            refs: vec![],
        });
        w.add_element(ElementSpec {
            id: 700,
            category: CategoryId::Duct,
            placed: true,
            bbox: FeetBox::from_meters([0.5, 2.0, 2.9], [5.5, 2.4, 3.2]).unwrap(),
            refs: vec![],
        });
        w
    }

    #[test]
    fn rvt_writer_bridge_runs_full_unified_engineering_suite() {
        let writer = sample_structural_rvt_writer();
        let report = run_studio_engineering_suite(&writer, &EngineeringSuiteOptions::default());

        assert_eq!(report.bridged_levels, 2);
        assert_eq!(report.bridged_columns, 4);
        assert_eq!(report.bridged_beams, 4);
        assert_eq!(report.bridged_foundations, 4);
        assert_eq!(report.bridged_floors, 1);
        assert_eq!(report.bridged_walls, 1);
        assert_eq!(report.bridged_pipes, 1);
        assert_eq!(report.bridged_ducts, 1);
        assert!(report.saf_nodes >= 4);
        assert!(report.saf_curve_members >= 6);
        assert!(report.saf_xlsx_bytes > 500);
        assert!(report.fea_solved, "expected FEA to solve bridged structural bay, got error: {:?}", report.fea_error);
        assert!(report.fea_max_displacement_mm.unwrap() > 0.0);
        assert!(report.structural_code_checked_members >= 6);
        assert!(report.bbs_total_bars > 0);
        assert!(report.bbs_total_mass_kg > 0.0);
        assert!(report.bem_eui_kwh_m2_yr.is_finite());
        assert_eq!(report.mep_pipe_segments, 1);
        assert_eq!(report.mep_duct_segments, 1);
        assert!(report.qto_grand_total_usd > 0.0);
    }

    #[test]
    fn rvt_writer_bridge_handles_empty_model_gracefully_without_panicking() {
        let writer = RvtWriter::new_project(2024, "Empty.rvt");
        let report = run_studio_engineering_suite(&writer, &EngineeringSuiteOptions::default());
        assert_eq!(report.bridged_levels, 1);
        assert_eq!(report.bridged_walls, 0);
        assert_eq!(report.bridged_floors, 0);
        assert_eq!(report.bridged_roofs, 0);
        assert_eq!(report.bridged_columns, 0);
        assert_eq!(report.bridged_beams, 0);
        assert_eq!(report.bridged_foundations, 0);
        assert_eq!(report.bridged_pipes, 0);
        assert_eq!(report.bridged_ducts, 0);
        assert_eq!(report.skipped_elements, 0);
        assert!(!report.fea_solved);
        assert!(report.fea_error.is_some());
        assert!(report.bem_eui_kwh_m2_yr.is_finite());
        assert!(report.qto_grand_total_usd.is_finite());
    }

    #[test]
    fn rvt_writer_bridge_skips_unplaced_elements_and_sanitizes_non_finite_options() {
        let mut writer = sample_structural_rvt_writer();
        writer.add_element(ElementSpec {
            id: 999,
            category: CategoryId::Roof,
            placed: true,
            bbox: FeetBox::from_meters([0.0, 0.0, 3.6], [6.0, 6.0, 3.8]).unwrap(),
            refs: vec![],
        });
        writer.add_element(ElementSpec {
            id: 1000,
            category: CategoryId::Wall,
            placed: false,
            bbox: FeetBox::from_meters([0.0, 0.0, 0.0], [3.0, 0.2, 3.0]).unwrap(),
            refs: vec![],
        });
        let opts = EngineeringSuiteOptions {
            design_code: DesignCode::Eurocode2,
            saf_snap_tol_m: f64::NAN,
            fea_beam_udl_kn_m: f64::INFINITY,
            fea_slab_pressure_kpa: f64::NEG_INFINITY,
            mep_supply_head_m: f64::NAN,
            qto_cci: f64::NAN,
            generate_saf_xlsx: false,
            ..EngineeringSuiteOptions::default()
        };
        let report = run_studio_engineering_suite(&writer, &opts);
        assert_eq!(report.bridged_roofs, 1);
        assert_eq!(report.bridged_walls, 1, "unplaced wall must be excluded");
        assert_eq!(report.skipped_elements, 1);
        assert_eq!(report.saf_xlsx_bytes, 0);
        assert!(report.fea_solved);
        assert!(report.fea_max_displacement_mm.unwrap().is_finite());
        assert!(report.qto_grand_total_usd.is_finite() && report.qto_grand_total_usd > 0.0);
    }

    #[test]
    fn rvt_writer_bridge_pinned_vs_rigid_produces_distinct_fea_displacements() {
        let mut writer = sample_structural_rvt_writer();
        // Add an asymmetric 3m cantilever overhang so unbalanced gravity moment induces
        // lateral sway and rotation sensitive to column base rotational restraint (Rigid vs Pinned).
        writer.add_element(ElementSpec {
            id: 350,
            category: CategoryId::Beam,
            placed: true,
            bbox: FeetBox::from_meters([6.0, -0.15, 3.25], [9.0, 0.15, 3.75]).unwrap(),
            refs: vec![],
        });
        let rigid_opts = EngineeringSuiteOptions {
            saf_support_type: "Rigid".to_string(),
            generate_saf_xlsx: false,
            ..EngineeringSuiteOptions::default()
        };
        let pinned_opts = EngineeringSuiteOptions {
            saf_support_type: "Pinned".to_string(),
            generate_saf_xlsx: false,
            ..EngineeringSuiteOptions::default()
        };

        let (model, _) = rvt_writer_to_bim_model_with_options(&writer, &pinned_opts);
        let saf_pinned = extract_saf_model(&model, 0.25, "Pinned");
        let saf_rigid = extract_saf_model(&model, 0.25, "Rigid");
        assert!(!saf_pinned.point_supports.is_empty());
        assert!(
            saf_pinned.point_supports.iter().all(|s| s.support_type == "Hinged" && s.fix == "Free" && s.fiy == "Free" && s.fiz == "Free")
        );
        assert!(
            saf_rigid.point_supports.iter().all(|s| s.support_type == "Fixed" && s.fix == "Rigid" && s.fiy == "Rigid" && s.fiz == "Rigid")
        );

        let rep_rigid = run_studio_engineering_suite(&writer, &rigid_opts);
        let rep_pinned = run_studio_engineering_suite(&writer, &pinned_opts);
        assert!(rep_rigid.fea_solved && rep_pinned.fea_solved);
        let d_rigid = rep_rigid.fea_max_displacement_mm.unwrap();
        let d_pinned = rep_pinned.fea_max_displacement_mm.unwrap();
        assert!(
            (d_pinned - d_rigid).abs() > 1e-4 && d_pinned > d_rigid,
            "expected pinned supports ({d_pinned:.6} mm) to deflect more than rigid supports ({d_rigid:.6} mm)"
        );
    }

    #[test]
    fn rvt_writer_bridge_supports_structural_walls_mep_velocity_scaling_and_y_aligned_elements() {
        let mut writer = sample_structural_rvt_writer();
        // Architectural Column (CategoryId::Column) + Y-aligned (dx < dy) wall, pipe, and duct.
        writer.add_element(ElementSpec {
            id: 801,
            category: CategoryId::Column,
            placed: true,
            bbox: FeetBox::from_meters([2.8, 2.8, 0.0], [3.2, 3.2, 3.5]).unwrap(),
            refs: vec![],
        });
        writer.add_element(ElementSpec {
            id: 802,
            category: CategoryId::Wall,
            placed: true,
            bbox: FeetBox::from_meters([0.0, 0.0, 0.0], [0.25, 6.0, 3.5]).unwrap(),
            refs: vec![],
        });
        writer.add_element(ElementSpec {
            id: 803,
            category: CategoryId::Pipe,
            placed: true,
            bbox: FeetBox::from_meters([1.0, 0.5, 2.7], [1.1, 5.5, 2.8]).unwrap(),
            refs: vec![],
        });
        writer.add_element(ElementSpec {
            id: 804,
            category: CategoryId::Duct,
            placed: true,
            bbox: FeetBox::from_meters([2.0, 0.5, 2.8], [2.6, 5.5, 3.2]).unwrap(),
            refs: vec![],
        });

        let opts = EngineeringSuiteOptions {
            structural_walls: true,
            default_wall_assembly: "ShearWall_RC_250".to_string(),
            mep_supply_head_m: 45.0,
            generate_saf_xlsx: false,
            ..EngineeringSuiteOptions::default()
        };
        let (model, skipped) = rvt_writer_to_bim_model_with_options(&writer, &opts);
        assert_eq!(skipped, 0);
        assert_eq!(model.columns.len(), 5, "CategoryId::Column must bridge alongside StructuralColumn");
        assert_eq!(model.walls.len(), 2);
        assert!(model.walls.values().all(|w| w.structural && w.assembly_type == "ShearWall_RC_250" && w.workset == "Structure"));

        // Pipe 803 has 100mm diameter vs Pipe 600 with 50mm diameter -> 4x cross-sectional area & flow.
        let p_small = &model.pipes["el_600"];
        let p_large = &model.pipes["el_803"];
        assert!(
            p_large.flow_lps > p_small.flow_lps * 3.5,
            "larger pipe ({}) should carry ~4x flow of smaller pipe ({})",
            p_large.flow_lps,
            p_small.flow_lps
        );

        // Duct 804 is 0.6m x 0.4m (0.24 m^2) vs Duct 700 0.4m x 0.3m (0.12 m^2) -> 2x airflow.
        let d_small = &model.ducts["el_700"];
        let d_large = &model.ducts["el_804"];
        assert!(
            d_large.airflow_lps > d_small.airflow_lps * 1.9,
            "larger duct ({}) should carry ~2x airflow of smaller duct ({})",
            d_large.airflow_lps,
            d_small.airflow_lps
        );

        // Structural walls must appear as SAF surface members alongside the floor slab.
        let report = run_studio_engineering_suite(&writer, &opts);
        assert!(report.saf_surface_members >= 3, "expected 1 floor + 2 structural walls in SAF, got {}", report.saf_surface_members);
    }

    #[test]
    fn rvt_writer_bridge_resolves_doors_windows_and_stairs() {
        let mut writer = RvtWriter::new_project(2024, "BridgeHosted.rvt");
        writer.add_level(LevelSpec::from_meters(10, "Level 1", 0.0).unwrap());
        writer.add_level(LevelSpec::from_meters(11, "Level 2", 3.5).unwrap());
        // Host wall on Level 1 along X from (0,0) to (10,0)
        writer.add_element(ElementSpec {
            id: 100,
            category: CategoryId::Wall,
            placed: true,
            bbox: FeetBox::from_meters([0.0, 0.0, 0.0], [10.0, 0.25, 3.5]).unwrap(),
            refs: vec![10],
        });
        // (a) Door with explicit `el.refs` pointing to wall 100
        writer.add_element(ElementSpec {
            id: 201,
            category: CategoryId::Door,
            placed: true,
            bbox: FeetBox::from_meters([2.0, 0.0, 0.0], [3.0, 0.25, 2.2]).unwrap(),
            refs: vec![10, 100],
        });
        // (b) Window without wall ref, within 2.5m on Level 1 -> nearest-wall fallback
        writer.add_element(ElementSpec {
            id: 202,
            category: CategoryId::Window,
            placed: true,
            bbox: FeetBox::from_meters([5.0, 0.8, 0.9], [6.6, 1.0, 2.3]).unwrap(),
            refs: vec![10],
        });
        // (c) Orphan Door > 2.5m from any wall -> skipped_elements += 1
        writer.add_element(ElementSpec {
            id: 203,
            category: CategoryId::Door,
            placed: true,
            bbox: FeetBox::from_meters([5.0, 8.0, 0.0], [6.0, 8.2, 2.2]).unwrap(),
            refs: vec![10],
        });
        // (d) Stair + StairRun on Level 1 rising to Level 2
        writer.add_element(ElementSpec {
            id: 301,
            category: CategoryId::Stair,
            placed: true,
            bbox: FeetBox::from_meters([1.0, 2.0, 0.0], [5.0, 3.4, 3.5]).unwrap(),
            refs: vec![10],
        });
        writer.add_element(ElementSpec {
            id: 302,
            category: CategoryId::StairRun,
            placed: true,
            bbox: FeetBox::from_meters([6.0, 2.0, 0.0], [7.2, 5.6, 3.5]).unwrap(),
            refs: vec![10],
        });

        let (model, skipped) = rvt_writer_to_bim_model_with_options(&writer, &EngineeringSuiteOptions::default());
        assert_eq!(skipped, 1, "orphan door > 2.5m from wall must increment skipped_elements");

        let door = model.doors.get("el_201").expect("door 201 bridged via explicit ref");
        assert_eq!(door.host_wall, "el_100");
        assert!((door.offset_along_wall_m - 2.0).abs() < 0.05);
        assert!((door.width_m - 1.0).abs() < 0.05);

        let win = model.windows.get("el_202").expect("window 202 bridged via <= 2.5m fallback");
        assert_eq!(win.host_wall, "el_100");
        assert!((win.offset_along_wall_m - 5.0).abs() < 0.05);
        assert!((win.width_m - 1.6).abs() < 0.05);

        assert!(!model.doors.contains_key("el_203"), "orphan door must not be inserted");

        let stair = model.stairs.get("el_301").expect("Stair 301 bridged");
        assert_eq!(stair.base_level, "Level 1");
        assert_eq!(stair.top_level, "Level 2");
        assert!((stair.start.x - 1.0).abs() < 0.05 && (stair.end.x - 5.0).abs() < 0.05);
        assert!((stair.width_m - 1.4).abs() < 0.05);
        assert!(stair.risers >= 10, "expected >= 10 risers for 3.5m rise, got {}", stair.risers);

        let run = model.stairs.get("el_302").expect("StairRun 302 bridged");
        assert_eq!(run.top_level, "Level 2");
        assert!((run.start.y - 2.0).abs() < 0.05 && (run.end.y - 5.6).abs() < 0.05);
        assert!((run.width_m - 1.2).abs() < 0.05);
    }

    #[test]
    fn rvt_writer_bridge_imports_structural_grids() {
        use revcraft_rvt_writer::GridSpec;
        let mut writer = RvtWriter::new_project(2024, "BridgeGrids.rvt");
        writer.add_level(LevelSpec::from_meters(10, "Level 1", 0.0).unwrap());
        writer
            .add_grid(GridSpec {
                id: 501,
                label: "A".to_string(),
                curve: GridCurve::Straight { start_m: [0.0, -1.0], end_m: [0.0, 10.0] },
                bottom_m: -1.0,
                top_m: 6.0,
                start_bubble: true,
                end_bubble: true,
                partition_id: None,
            })
            .unwrap();
        writer
            .add_grid(GridSpec {
                id: 502,
                label: "1".to_string(),
                curve: GridCurve::Arc {
                    center_m: [0.0, 0.0],
                    radius_m: 5.0,
                    start_angle_rad: 0.0,
                    end_angle_rad: std::f64::consts::FRAC_PI_2,
                },
                bottom_m: -1.0,
                top_m: 6.0,
                start_bubble: true,
                end_bubble: true,
                partition_id: None,
            })
            .unwrap();
        let (model, _) = rvt_writer_to_bim_model_with_options(&writer, &EngineeringSuiteOptions::default());
        assert_eq!(model.grids.len(), 2);
        let ga = model.grids.get("grid_501").expect("grid A bridged");
        assert_eq!(ga.name, "A");
        assert!((ga.end.y - 10.0).abs() < 1e-6);
        let g1 = model.grids.get("grid_502").expect("arc grid 1 bridged");
        assert_eq!(g1.name, "1");
        assert!((g1.start.x - 5.0).abs() < 1e-6 && (g1.end.y - 5.0).abs() < 1e-6);
    }
}
