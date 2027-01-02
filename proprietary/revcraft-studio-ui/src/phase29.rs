//! Phase 29 — Structural Analytical Model & Load Equilibrium, Electrical Panel Schedules &
//! Circuit Loads, Parametric Family Formulas & Constraints, and Detail Components / Custom
//! Title Blocks & Live Drawing List.
//!
//! All mutating handlers enforce RBAC (`Editor+`), pre-lock discipline workset leases
//! (`"Structure"`, `"MEP"`, `"Architecture"`) strictly before acquiring `writer`/`history`
//! write locks, finite bounds, canonical `writer -> history` lock ordering before any
//! mutation, 1-step atomic Undo/Redo, and WS broadcast.

use std::collections::{BTreeMap, BTreeSet};

use axum::Json;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use revcraft_cloud_workshare::Role;
use revcraft_rvt_writer::{
    AnalyticalMemberSpec, AnalyticalNodeSpec, BoundarySupportKind, CategoryId, DetailComponentSpec, ElectricalCircuitLoadSpec,
    EndReleaseKind, FamilyConstraintKind, FamilyConstraintSpec, FamilyFormulaSpec, LoadCaseCategory, LoadCaseSpec, MepSystemDomain,
    PaperSizeSpec, RvtWriter, StructuralLoadKind, StructuralLoadSpec, TitleBlockSpec,
};
use serde::{Deserialize, Serialize};

use crate::phase27::next_phase27_id;
use crate::{MAX_COORD_M, MAX_YAW_DEG, StudioCommand, StudioState, ensure_workset_not_locked_by_other, require_studio_role};

const MAX_ANALYTICAL_NODES: usize = 16384;
const MAX_ANALYTICAL_MEMBERS: usize = 16384;
const MAX_LOAD_CASES: usize = 256;
const MAX_STRUCTURAL_LOADS: usize = 32768;
const MAX_ELECTRICAL_CIRCUITS: usize = 16384;
const MAX_FAMILY_FORMULAS: usize = 1024;
const MAX_FAMILY_CONSTRAINTS: usize = 4096;
const MAX_CONSTRAINT_TARGETS: usize = 256;
const MAX_DETAIL_COMPONENTS: usize = 16384;
const MAX_TITLE_BLOCKS: usize = 2048;
const MAX_TITLE_BLOCK_CUSTOM_PARAMS: usize = 64;
const MAX_FORCE_KN: f64 = 1.0e9;
const MAX_STIFFNESS_KN_M: f64 = 1.0e12;
const MAX_SECTION_PROP: f64 = 1.0e12;
const MAX_LOAD_FACTOR: f64 = 100.0;
const MAX_VOLTAGE_V: f64 = 100_000.0;
const MAX_LOAD_VA: f64 = 1.0e9;
const MAX_BREAKER_A: f64 = 100_000.0;
const TITLEBLOCK_DIM_TOL_MM: f64 = 1.0;

fn check_clean_label(field: &str, raw: &str, max_len: usize) -> Result<String, (StatusCode, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > max_len || trimmed.chars().any(char::is_control) {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must be 1..={max_len} printable characters")));
    }
    Ok(trimmed.to_string())
}

fn check_optional_clean_label(field: &str, raw: Option<&str>, max_len: usize) -> Result<String, (StatusCode, String)> {
    match raw {
        None => Ok(String::new()),
        Some(s) => {
            let trimmed = s.trim();
            if trimmed.len() > max_len || trimmed.chars().any(char::is_control) {
                return Err((StatusCode::BAD_REQUEST, format!("{field} must be <= {max_len} printable characters")));
            }
            Ok(trimmed.to_string())
        }
    }
}

fn check_xyz_bound(field: &str, p: [f64; 3], max_abs: f64) -> Result<(), (StatusCode, String)> {
    if !p[0].is_finite() || !p[1].is_finite() || !p[2].is_finite() || p[0].abs() > max_abs || p[1].abs() > max_abs || p[2].abs() > max_abs {
        return Err((StatusCode::BAD_REQUEST, format!("{field} components must be finite within +/-{max_abs}")));
    }
    Ok(())
}

fn check_xy_bound(field: &str, p: [f64; 2]) -> Result<(), (StatusCode, String)> {
    if !p[0].is_finite() || !p[1].is_finite() || p[0].abs() > MAX_COORD_M || p[1].abs() > MAX_COORD_M {
        return Err((StatusCode::BAD_REQUEST, format!("{field} coordinates must be finite within +/-{MAX_COORD_M} m")));
    }
    Ok(())
}

fn parse_support_kind(raw: &str) -> Result<BoundarySupportKind, (StatusCode, String)> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "free" => Ok(BoundarySupportKind::Free),
        "pinned" => Ok(BoundarySupportKind::Pinned),
        "fixed" => Ok(BoundarySupportKind::Fixed),
        "rollerx" | "roller_x" => Ok(BoundarySupportKind::RollerX),
        "rollery" | "roller_y" => Ok(BoundarySupportKind::RollerY),
        "rollerz" | "roller_z" => Ok(BoundarySupportKind::RollerZ),
        "spring" => Ok(BoundarySupportKind::Spring),
        other => Err((
            StatusCode::BAD_REQUEST,
            format!("unsupported support '{other}' (expected Free, Pinned, Fixed, RollerX, RollerY, RollerZ, or Spring)"),
        )),
    }
}

fn parse_end_release(raw: &str) -> Result<EndReleaseKind, (StatusCode, String)> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "fixed" => Ok(EndReleaseKind::Fixed),
        "pinned" => Ok(EndReleaseKind::Pinned),
        "momenty" | "moment_y" => Ok(EndReleaseKind::MomentY),
        "momentz" | "moment_z" => Ok(EndReleaseKind::MomentZ),
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported end release '{other}' (expected Fixed, Pinned, MomentY, or MomentZ)"))),
    }
}

fn parse_load_case_category(raw: &str) -> Result<LoadCaseCategory, (StatusCode, String)> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "dead" => Ok(LoadCaseCategory::Dead),
        "live" => Ok(LoadCaseCategory::Live),
        "wind" => Ok(LoadCaseCategory::Wind),
        "snow" => Ok(LoadCaseCategory::Snow),
        "seismic" => Ok(LoadCaseCategory::Seismic),
        "temperature" => Ok(LoadCaseCategory::Temperature),
        "rooflive" | "roof_live" => Ok(LoadCaseCategory::RoofLive),
        other => Err((
            StatusCode::BAD_REQUEST,
            format!("unsupported load case category '{other}' (expected Dead, Live, Wind, Snow, Seismic, Temperature, or RoofLive)"),
        )),
    }
}

fn parse_structural_load_kind(raw: &str) -> Result<StructuralLoadKind, (StatusCode, String)> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "pointload" | "point_load" | "point" => Ok(StructuralLoadKind::PointLoad),
        "lineload" | "line_load" | "line" => Ok(StructuralLoadKind::LineLoad),
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported load_kind '{other}' (expected PointLoad or LineLoad)"))),
    }
}

fn parse_constraint_kind(raw: &str) -> Result<FamilyConstraintKind, (StatusCode, String)> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "dimensionlock" | "dimension_lock" => Ok(FamilyConstraintKind::DimensionLock),
        "alignmentlock" | "alignment_lock" => Ok(FamilyConstraintKind::AlignmentLock),
        "equalitychain" | "equality_chain" => Ok(FamilyConstraintKind::EqualityChain),
        "minmaxbound" | "min_max_bound" => Ok(FamilyConstraintKind::MinMaxBound),
        other => Err((
            StatusCode::BAD_REQUEST,
            format!("unsupported constraint_kind '{other}' (expected DimensionLock, AlignmentLock, EqualityChain, or MinMaxBound)"),
        )),
    }
}

fn parse_paper_size(raw: &str) -> Result<PaperSizeSpec, (StatusCode, String)> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "ansia" | "ansi_a" => Ok(PaperSizeSpec::AnsiA),
        "ansib" | "ansi_b" => Ok(PaperSizeSpec::AnsiB),
        "ansic" | "ansi_c" => Ok(PaperSizeSpec::AnsiC),
        "ansid" | "ansi_d" => Ok(PaperSizeSpec::AnsiD),
        "ansie" | "ansi_e" => Ok(PaperSizeSpec::AnsiE),
        "archc" | "arch_c" => Ok(PaperSizeSpec::ArchC),
        "archd" | "arch_d" => Ok(PaperSizeSpec::ArchD),
        "arche" | "arch_e" => Ok(PaperSizeSpec::ArchE),
        "isoa4" | "iso_a4" | "a4" => Ok(PaperSizeSpec::IsoA4),
        "isoa3" | "iso_a3" | "a3" => Ok(PaperSizeSpec::IsoA3),
        "isoa2" | "iso_a2" | "a2" => Ok(PaperSizeSpec::IsoA2),
        "isoa1" | "iso_a1" | "a1" => Ok(PaperSizeSpec::IsoA1),
        "isoa0" | "iso_a0" | "a0" => Ok(PaperSizeSpec::IsoA0),
        "custom" => Ok(PaperSizeSpec::Custom),
        other => Err((
            StatusCode::BAD_REQUEST,
            format!("unsupported paper_size '{other}' (expected AnsiA..AnsiE, ArchC..ArchE, IsoA4..IsoA0, or Custom)"),
        )),
    }
}

fn node_distance_m(a: [f64; 3], b: [f64; 3]) -> f64 {
    let dx = b[0] - a[0];
    let dy = b[1] - a[1];
    let dz = b[2] - a[2];
    (dx * dx + dy * dy + dz * dz).sqrt()
}

// ============================================================================
// 1. Structural Analytical Model & Load Equilibrium
// ============================================================================

#[derive(Debug, Clone, Serialize)]
pub(crate) struct AnalyticalNodeDto {
    pub id: u32,
    pub position_m: [f64; 3],
    pub support: String,
    pub translational_stiffness_kn_per_m: Option<[f64; 3]>,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct AnalyticalMemberDto {
    pub id: u32,
    pub physical_element_id: Option<u32>,
    pub start_node_id: u32,
    pub end_node_id: u32,
    pub section_name: String,
    pub area_cm2: f64,
    pub ix_cm4: f64,
    pub iy_cm4: f64,
    pub elastic_modulus_mpa: f64,
    pub start_release: String,
    pub end_release: String,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct LoadCaseDto {
    pub id: u32,
    pub name: String,
    pub category: String,
    pub load_factor: f64,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct StructuralLoadDto {
    pub id: u32,
    pub load_case_id: u32,
    pub target_id: u32,
    pub load_kind: String,
    pub force_kn: [f64; 3],
    pub moment_knm: [f64; 3],
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct LoadCaseResultantDto {
    pub load_case_id: u32,
    pub name: String,
    pub category: String,
    pub load_factor: f64,
    pub load_count: usize,
    pub unfactored_force_kn: [f64; 3],
    pub factored_force_kn: [f64; 3],
    pub unfactored_moment_knm: [f64; 3],
    pub factored_moment_knm: [f64; 3],
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct StructuralLoadSummaryDto {
    pub node_count: usize,
    pub supported_node_count: usize,
    pub member_count: usize,
    pub total_member_length_m: f64,
    pub has_boundary_support: bool,
    pub per_case: Vec<LoadCaseResultantDto>,
    pub unfactored_total_force_kn: [f64; 3],
    pub factored_total_force_kn: [f64; 3],
    pub unfactored_total_moment_knm: [f64; 3],
    pub factored_total_moment_knm: [f64; 3],
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct AnalyticalModelListResponse {
    pub nodes: Vec<AnalyticalNodeDto>,
    pub members: Vec<AnalyticalMemberDto>,
    pub load_cases: Vec<LoadCaseDto>,
    pub structural_loads: Vec<StructuralLoadDto>,
    pub summary: StructuralLoadSummaryDto,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateAnalyticalEntityRequest {
    pub kind: String,
    // Node fields
    #[serde(default)]
    pub position_m: Option<[f64; 3]>,
    #[serde(default)]
    pub support: Option<String>,
    #[serde(default)]
    pub translational_stiffness_kn_per_m: Option<[f64; 3]>,
    // Member fields
    #[serde(default)]
    pub physical_element_id: Option<u32>,
    #[serde(default)]
    pub start_node_id: Option<u32>,
    #[serde(default)]
    pub end_node_id: Option<u32>,
    #[serde(default)]
    pub section_name: Option<String>,
    #[serde(default)]
    pub area_cm2: Option<f64>,
    #[serde(default)]
    pub ix_cm4: Option<f64>,
    #[serde(default)]
    pub iy_cm4: Option<f64>,
    #[serde(default)]
    pub elastic_modulus_mpa: Option<f64>,
    #[serde(default)]
    pub start_release: Option<String>,
    #[serde(default)]
    pub end_release: Option<String>,
    // LoadCase fields
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub load_factor: Option<f64>,
    // StructuralLoad fields
    #[serde(default)]
    pub load_case_id: Option<u32>,
    #[serde(default)]
    pub target_id: Option<u32>,
    #[serde(default)]
    pub load_kind: Option<String>,
    #[serde(default)]
    pub force_kn: Option<[f64; 3]>,
    #[serde(default)]
    pub moment_knm: Option<[f64; 3]>,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct CreateAnalyticalEntityResponse {
    pub kind: String,
    pub created_id: u32,
    pub summary: StructuralLoadSummaryDto,
}

fn build_analytical_summary(w: &RvtWriter) -> Result<StructuralLoadSummaryDto, (StatusCode, String)> {
    let s = w.analyze_structural_loads().map_err(|e| (StatusCode::BAD_REQUEST, format!("analytical model error: {e}")))?;
    Ok(StructuralLoadSummaryDto {
        node_count: s.node_count,
        supported_node_count: s.supported_node_count,
        member_count: s.member_count,
        total_member_length_m: s.total_member_length_m,
        has_boundary_support: s.has_boundary_support,
        per_case: s
            .per_case
            .into_iter()
            .map(|c| LoadCaseResultantDto {
                load_case_id: c.load_case_id,
                name: c.name,
                category: format!("{:?}", c.category),
                load_factor: c.load_factor,
                load_count: c.load_count,
                unfactored_force_kn: c.unfactored_force_kn,
                factored_force_kn: c.factored_force_kn,
                unfactored_moment_knm: c.unfactored_moment_knm,
                factored_moment_knm: c.factored_moment_knm,
            })
            .collect(),
        unfactored_total_force_kn: s.unfactored_total_force_kn,
        factored_total_force_kn: s.factored_total_force_kn,
        unfactored_total_moment_knm: s.unfactored_total_moment_knm,
        factored_total_moment_knm: s.factored_total_moment_knm,
    })
}

pub(crate) fn get_studio_analytical_model_inner(state: &StudioState) -> Result<AnalyticalModelListResponse, (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;

    // If no manual analytical nodes/members were authored yet, bridge placed structural
    // Columns/Beams from the active model so /api/studio/analytical/model stays in sync with
    // /api/studio/engineering/summary SAF synthesis.
    if w.analytical_nodes.is_empty() && w.analytical_members.is_empty() {
        const FT_TO_M: f64 = 0.3048;
        let mut node_lookup: BTreeMap<(i64, i64, i64), u32> = BTreeMap::new();
        let mut nodes_pos: Vec<(u32, [f64; 3])> = Vec::new();
        let mut min_z = f64::INFINITY;
        let mut members: Vec<AnalyticalMemberDto> = Vec::new();
        let mut total_len = 0.0_f64;

        let mut get_or_insert_node = |pos: [f64; 3]| -> u32 {
            let key = ((pos[0] * 100.0).round() as i64, (pos[1] * 100.0).round() as i64, (pos[2] * 100.0).round() as i64);
            if let Some(&id) = node_lookup.get(&key) {
                return id;
            }
            let id = u32::try_from(nodes_pos.len() + 1).unwrap_or(u32::MAX);
            node_lookup.insert(key, id);
            nodes_pos.push((id, pos));
            min_z = min_z.min(pos[2]);
            id
        };

        for el in &w.elements {
            if !el.placed {
                continue;
            }
            let x0 = el.bbox.min[0] * FT_TO_M;
            let y0 = el.bbox.min[1] * FT_TO_M;
            let z0 = el.bbox.min[2] * FT_TO_M;
            let x1 = el.bbox.max[0] * FT_TO_M;
            let y1 = el.bbox.max[1] * FT_TO_M;
            let z1 = el.bbox.max[2] * FT_TO_M;
            if ![x0, y0, z0, x1, y1, z1].iter().all(|v| v.is_finite()) {
                continue;
            }
            let dx = (x1 - x0).abs();
            let dy = (y1 - y0).abs();
            let dz = (z1 - z0).abs();
            match el.category {
                revcraft_rvt_writer::CategoryId::Column | revcraft_rvt_writer::CategoryId::StructuralColumn => {
                    if dz < 0.05 {
                        continue;
                    }
                    let cx = 0.5 * (x0 + x1);
                    let cy = 0.5 * (y0 + y1);
                    let n0 = get_or_insert_node([cx, cy, z0]);
                    let n1 = get_or_insert_node([cx, cy, z1]);
                    if n0 == n1 {
                        continue;
                    }
                    let b = dx.max(0.2);
                    let h = dy.max(0.2);
                    let area_cm2 = b * h * 10_000.0;
                    let ix_cm4 = (b * h.powi(3) / 12.0) * 1e8;
                    let iy_cm4 = (h * b.powi(3) / 12.0) * 1e8;
                    if !area_cm2.is_finite() || !ix_cm4.is_finite() || !iy_cm4.is_finite() {
                        continue;
                    }
                    total_len += dz;
                    members.push(AnalyticalMemberDto {
                        id: u32::try_from(members.len() + 1).unwrap_or(u32::MAX),
                        physical_element_id: Some(el.id),
                        start_node_id: n0,
                        end_node_id: n1,
                        section_name: format!("RC-COL {:.0}x{:.0}", b * 1000.0, h * 1000.0),
                        area_cm2: (area_cm2 * 100.0).round() / 100.0,
                        ix_cm4: (ix_cm4 * 100.0).round() / 100.0,
                        iy_cm4: (iy_cm4 * 100.0).round() / 100.0,
                        elastic_modulus_mpa: 30_000.0,
                        start_release: "Fixed".to_string(),
                        end_release: "Fixed".to_string(),
                    });
                }
                revcraft_rvt_writer::CategoryId::Beam => {
                    let span = dx.max(dy);
                    if span < 0.05 {
                        continue;
                    }
                    let zm = 0.5 * (z0 + z1);
                    let (p0, p1, b) = if dx >= dy {
                        let cy = 0.5 * (y0 + y1);
                        ([x0, cy, zm], [x1, cy, zm], dy.max(0.15))
                    } else {
                        let cx = 0.5 * (x0 + x1);
                        ([cx, y0, zm], [cx, y1, zm], dx.max(0.15))
                    };
                    let n0 = get_or_insert_node(p0);
                    let n1 = get_or_insert_node(p1);
                    if n0 == n1 {
                        continue;
                    }
                    let h = dz.max(0.2);
                    let area_cm2 = b * h * 10_000.0;
                    let ix_cm4 = (b * h.powi(3) / 12.0) * 1e8;
                    let iy_cm4 = (h * b.powi(3) / 12.0) * 1e8;
                    if !area_cm2.is_finite() || !ix_cm4.is_finite() || !iy_cm4.is_finite() {
                        continue;
                    }
                    total_len += span;
                    members.push(AnalyticalMemberDto {
                        id: u32::try_from(members.len() + 1).unwrap_or(u32::MAX),
                        physical_element_id: Some(el.id),
                        start_node_id: n0,
                        end_node_id: n1,
                        section_name: format!("RC-BEAM {:.0}x{:.0}", b * 1000.0, h * 1000.0),
                        area_cm2: (area_cm2 * 100.0).round() / 100.0,
                        ix_cm4: (ix_cm4 * 100.0).round() / 100.0,
                        iy_cm4: (iy_cm4 * 100.0).round() / 100.0,
                        elastic_modulus_mpa: 30_000.0,
                        start_release: "Fixed".to_string(),
                        end_release: "Fixed".to_string(),
                    });
                }
                _ => {}
            }
        }

        if !members.is_empty() {
            let mut supported_node_count = 0usize;
            let nodes: Vec<AnalyticalNodeDto> = nodes_pos
                .into_iter()
                .map(|(id, pos)| {
                    let is_base = min_z.is_finite() && (pos[2] - min_z).abs() <= 0.15;
                    if is_base {
                        supported_node_count += 1;
                    }
                    AnalyticalNodeDto {
                        id,
                        position_m: [
                            (pos[0] * 1000.0).round() / 1000.0,
                            (pos[1] * 1000.0).round() / 1000.0,
                            (pos[2] * 1000.0).round() / 1000.0,
                        ],
                        support: if is_base { "Fixed".to_string() } else { "Free".to_string() },
                        translational_stiffness_kn_per_m: None,
                    }
                })
                .collect();
            let node_count = nodes.len();
            let member_count = members.len();
            return Ok(AnalyticalModelListResponse {
                nodes,
                members,
                load_cases: w
                    .load_cases
                    .iter()
                    .map(|lc| LoadCaseDto {
                        id: lc.id,
                        name: lc.name.clone(),
                        category: format!("{:?}", lc.category),
                        load_factor: lc.load_factor,
                    })
                    .collect(),
                structural_loads: w
                    .structural_loads
                    .iter()
                    .map(|sl| StructuralLoadDto {
                        id: sl.id,
                        load_case_id: sl.load_case_id,
                        target_id: sl.target_id,
                        load_kind: format!("{:?}", sl.kind),
                        force_kn: sl.force_kn,
                        moment_knm: sl.moment_knm,
                    })
                    .collect(),
                summary: StructuralLoadSummaryDto {
                    node_count,
                    supported_node_count,
                    member_count,
                    total_member_length_m: (total_len * 1000.0).round() / 1000.0,
                    has_boundary_support: supported_node_count > 0,
                    per_case: Vec::new(),
                    unfactored_total_force_kn: [0.0, 0.0, 0.0],
                    factored_total_force_kn: [0.0, 0.0, 0.0],
                    unfactored_total_moment_knm: [0.0, 0.0, 0.0],
                    factored_total_moment_knm: [0.0, 0.0, 0.0],
                },
            });
        }
    }

    let summary = build_analytical_summary(&w)?;
    Ok(AnalyticalModelListResponse {
        nodes: w
            .analytical_nodes
            .iter()
            .map(|n| AnalyticalNodeDto {
                id: n.id,
                position_m: n.position_m,
                support: format!("{:?}", n.support),
                translational_stiffness_kn_per_m: n.translational_stiffness_kn_per_m,
            })
            .collect(),
        members: w
            .analytical_members
            .iter()
            .map(|m| AnalyticalMemberDto {
                id: m.id,
                physical_element_id: m.physical_element_id,
                start_node_id: m.start_node_id,
                end_node_id: m.end_node_id,
                section_name: m.section_name.clone(),
                area_cm2: m.area_cm2,
                ix_cm4: m.ix_cm4,
                iy_cm4: m.iy_cm4,
                elastic_modulus_mpa: m.elastic_modulus_mpa,
                start_release: format!("{:?}", m.start_release),
                end_release: format!("{:?}", m.end_release),
            })
            .collect(),
        load_cases: w
            .load_cases
            .iter()
            .map(|lc| LoadCaseDto { id: lc.id, name: lc.name.clone(), category: format!("{:?}", lc.category), load_factor: lc.load_factor })
            .collect(),
        structural_loads: w
            .structural_loads
            .iter()
            .map(|sl| StructuralLoadDto {
                id: sl.id,
                load_case_id: sl.load_case_id,
                target_id: sl.target_id,
                load_kind: format!("{:?}", sl.kind),
                force_kn: sl.force_kn,
                moment_knm: sl.moment_knm,
            })
            .collect(),
        summary,
    })
}

pub(crate) async fn get_studio_analytical_model(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<AnalyticalModelListResponse>, (StatusCode, String)> {
    let _actor = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(get_studio_analytical_model_inner(&state)?))
}

pub(crate) fn create_studio_analytical_entity_inner(
    state: &StudioState,
    actor: &str,
    req: &CreateAnalyticalEntityRequest,
) -> Result<CreateAnalyticalEntityResponse, (StatusCode, String)> {
    let kind_norm = req.kind.trim().to_ascii_lowercase();
    ensure_workset_not_locked_by_other(state, actor, "Structure")?;

    let mut w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut history = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;

    let created_id = next_phase27_id(&w)?;

    let (cmd, canonical_kind) = match kind_norm.as_str() {
        "node" => {
            if w.analytical_nodes.len().saturating_add(1) > MAX_ANALYTICAL_NODES {
                return Err((StatusCode::BAD_REQUEST, format!("maximum analytical nodes cap ({MAX_ANALYTICAL_NODES}) exceeded")));
            }
            let pos = req.position_m.ok_or_else(|| (StatusCode::BAD_REQUEST, "position_m is required for kind='node'".to_string()))?;
            check_xyz_bound("position_m", pos, MAX_COORD_M)?;
            let support = parse_support_kind(req.support.as_deref().unwrap_or("Free"))?;
            if let Some(k) = req.translational_stiffness_kn_per_m {
                check_xyz_bound("translational_stiffness_kn_per_m", k, MAX_STIFFNESS_KN_M)?;
            }
            let spec = AnalyticalNodeSpec {
                id: created_id,
                position_m: pos,
                support,
                translational_stiffness_kn_per_m: req.translational_stiffness_kn_per_m,
                partition_id: None,
            };
            spec.validate().map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid analytical node: {e}")))?;
            w.analytical_nodes.push(spec.clone());
            (StudioCommand::AnalyticalNodeCreated { spec }, "node".to_string())
        }
        "member" => {
            if w.analytical_members.len().saturating_add(1) > MAX_ANALYTICAL_MEMBERS {
                return Err((StatusCode::BAD_REQUEST, format!("maximum analytical members cap ({MAX_ANALYTICAL_MEMBERS}) exceeded")));
            }
            let start_node_id =
                req.start_node_id.ok_or_else(|| (StatusCode::BAD_REQUEST, "start_node_id is required for kind='member'".to_string()))?;
            let end_node_id =
                req.end_node_id.ok_or_else(|| (StatusCode::BAD_REQUEST, "end_node_id is required for kind='member'".to_string()))?;
            let p0 = w
                .analytical_nodes
                .iter()
                .find(|n| n.id == start_node_id)
                .map(|n| n.position_m)
                .ok_or_else(|| (StatusCode::BAD_REQUEST, format!("unknown start_node_id {start_node_id}")))?;
            let p1 = w
                .analytical_nodes
                .iter()
                .find(|n| n.id == end_node_id)
                .map(|n| n.position_m)
                .ok_or_else(|| (StatusCode::BAD_REQUEST, format!("unknown end_node_id {end_node_id}")))?;
            if node_distance_m(p0, p1) < 1e-4 {
                return Err((StatusCode::BAD_REQUEST, "start and end nodes are coincident (< 0.1 mm apart)".to_string()));
            }
            if let Some(pid) = req.physical_element_id {
                let valid_phys = w.elements.iter().any(|e| {
                    e.id == pid
                        && matches!(
                            e.category,
                            CategoryId::Beam
                                | CategoryId::Column
                                | CategoryId::StructuralColumn
                                | CategoryId::StructuralFoundation
                                | CategoryId::Wall
                                | CategoryId::Floor
                        )
                });
                if !valid_phys {
                    return Err((
                        StatusCode::BAD_REQUEST,
                        format!("physical_element_id {pid} must reference an existing structural element"),
                    ));
                }
            }
            let section_name = check_clean_label(
                "section_name",
                req.section_name.as_deref().ok_or_else(|| (StatusCode::BAD_REQUEST, "section_name is required".to_string()))?,
                128,
            )?;
            let area_cm2 = req.area_cm2.unwrap_or(50.0);
            let ix_cm4 = req.ix_cm4.unwrap_or(10_000.0);
            let iy_cm4 = req.iy_cm4.unwrap_or(1_000.0);
            let elastic_modulus_mpa = req.elastic_modulus_mpa.unwrap_or(200_000.0);
            for (fname, v) in [("area_cm2", area_cm2), ("ix_cm4", ix_cm4), ("iy_cm4", iy_cm4), ("elastic_modulus_mpa", elastic_modulus_mpa)]
            {
                if !v.is_finite() || v <= 0.0 || v > MAX_SECTION_PROP {
                    return Err((StatusCode::BAD_REQUEST, format!("{fname} must be finite in (0, {MAX_SECTION_PROP}]")));
                }
            }
            let start_release = parse_end_release(req.start_release.as_deref().unwrap_or("Fixed"))?;
            let end_release = parse_end_release(req.end_release.as_deref().unwrap_or("Fixed"))?;
            let spec = AnalyticalMemberSpec {
                id: created_id,
                physical_element_id: req.physical_element_id,
                start_node_id,
                end_node_id,
                section_name,
                area_cm2,
                ix_cm4,
                iy_cm4,
                elastic_modulus_mpa,
                start_release,
                end_release,
                partition_id: None,
            };
            spec.validate().map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid analytical member: {e}")))?;
            w.analytical_members.push(spec.clone());
            (StudioCommand::AnalyticalMemberCreated { spec }, "member".to_string())
        }
        "load_case" => {
            if w.load_cases.len().saturating_add(1) > MAX_LOAD_CASES {
                return Err((StatusCode::BAD_REQUEST, format!("maximum load cases cap ({MAX_LOAD_CASES}) exceeded")));
            }
            let name = check_clean_label(
                "name",
                req.name.as_deref().ok_or_else(|| (StatusCode::BAD_REQUEST, "name is required for kind='load_case'".to_string()))?,
                128,
            )?;
            if w.load_cases.iter().any(|lc| lc.name.eq_ignore_ascii_case(&name)) {
                return Err((StatusCode::CONFLICT, format!("load case '{name}' already exists")));
            }
            let category = parse_load_case_category(req.category.as_deref().unwrap_or("Dead"))?;
            let load_factor = req.load_factor.unwrap_or(1.0);
            if !load_factor.is_finite() || !(0.0..=MAX_LOAD_FACTOR).contains(&load_factor) {
                return Err((StatusCode::BAD_REQUEST, format!("load_factor must be finite in [0, {MAX_LOAD_FACTOR}]")));
            }
            let spec = LoadCaseSpec { id: created_id, name, category, load_factor };
            spec.validate().map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid load case: {e}")))?;
            w.load_cases.push(spec.clone());
            (StudioCommand::LoadCaseCreated { spec }, "load_case".to_string())
        }
        "structural_load" => {
            if w.structural_loads.len().saturating_add(1) > MAX_STRUCTURAL_LOADS {
                return Err((StatusCode::BAD_REQUEST, format!("maximum structural loads cap ({MAX_STRUCTURAL_LOADS}) exceeded")));
            }
            let load_case_id = req
                .load_case_id
                .ok_or_else(|| (StatusCode::BAD_REQUEST, "load_case_id is required for kind='structural_load'".to_string()))?;
            if !w.load_cases.iter().any(|lc| lc.id == load_case_id) {
                return Err((StatusCode::BAD_REQUEST, format!("unknown load_case_id {load_case_id}")));
            }
            let load_kind = parse_structural_load_kind(req.load_kind.as_deref().unwrap_or("PointLoad"))?;
            let target_id =
                req.target_id.ok_or_else(|| (StatusCode::BAD_REQUEST, "target_id is required for kind='structural_load'".to_string()))?;
            match load_kind {
                StructuralLoadKind::PointLoad => {
                    if !w.analytical_nodes.iter().any(|n| n.id == target_id) {
                        return Err((StatusCode::BAD_REQUEST, format!("unknown analytical node target_id {target_id}")));
                    }
                }
                StructuralLoadKind::LineLoad => {
                    if !w.analytical_members.iter().any(|m| m.id == target_id) {
                        return Err((StatusCode::BAD_REQUEST, format!("unknown analytical member target_id {target_id}")));
                    }
                }
            }
            let force_kn = req.force_kn.unwrap_or([0.0, 0.0, 0.0]);
            let moment_knm = req.moment_knm.unwrap_or([0.0, 0.0, 0.0]);
            check_xyz_bound("force_kn", force_kn, MAX_FORCE_KN)?;
            check_xyz_bound("moment_knm", moment_knm, MAX_FORCE_KN)?;
            let spec =
                StructuralLoadSpec { id: created_id, load_case_id, target_id, kind: load_kind, force_kn, moment_knm, partition_id: None };
            spec.validate().map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid structural load: {e}")))?;
            w.structural_loads.push(spec.clone());
            // Roll back immediately if cumulative equilibrium overflows f64
            if let Err(e) = w.analyze_structural_loads() {
                w.structural_loads.pop();
                return Err((StatusCode::BAD_REQUEST, format!("structural load equilibrium error: {e}")));
            }
            (StudioCommand::StructuralLoadCreated { spec }, "structural_load".to_string())
        }
        other => {
            return Err((
                StatusCode::BAD_REQUEST,
                format!("unsupported kind '{other}' (expected node, member, load_case, or structural_load)"),
            ));
        }
    };

    let summary = match build_analytical_summary(&w) {
        Ok(s) => s,
        Err(err) => {
            match canonical_kind.as_str() {
                "node" => {
                    w.analytical_nodes.retain(|n| n.id != created_id);
                }
                "member" => {
                    w.analytical_members.retain(|m| m.id != created_id);
                }
                "load_case" => {
                    w.load_cases.retain(|c| c.id != created_id);
                }
                "structural_load" => {
                    w.structural_loads.retain(|l| l.id != created_id);
                }
                _ => {}
            }
            return Err(err);
        }
    };
    history.push_undo(cmd);
    drop(history);
    drop(w);

    state.emit_studio_event(
        "analytical_model_updated",
        actor,
        Some(created_id),
        Some(format!("created analytical {canonical_kind} id={created_id}")),
    );

    Ok(CreateAnalyticalEntityResponse { kind: canonical_kind, created_id, summary })
}

pub(crate) async fn create_studio_analytical_entity(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateAnalyticalEntityRequest>,
) -> Result<Json<CreateAnalyticalEntityResponse>, (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    Ok(Json(create_studio_analytical_entity_inner(&state, &actor.user, &req)?))
}

// ============================================================================
// 2. Electrical Panel Schedules & Circuit Loads
// ============================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ElectricalCircuitsQuery {
    #[serde(default)]
    pub panel_name: Option<String>,
    #[serde(default)]
    pub format: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct ElectricalCircuitRowDto {
    pub circuit_id: u32,
    pub circuit_number: String,
    pub description: String,
    pub voltage_v: f64,
    pub phases: u8,
    pub connected_va: f64,
    pub demand_va: f64,
    pub real_load_w: f64,
    pub current_a: f64,
    pub breaker_rating_a: f64,
    pub breaker_utilization_pct: f64,
    pub continuous_overload: bool,
    pub wire_size_awg: String,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct ElectricalPanelScheduleDto {
    pub panel_name: String,
    pub rows: Vec<ElectricalCircuitRowDto>,
    pub total_connected_va: f64,
    pub total_demand_va: f64,
    pub total_real_load_w: f64,
    pub overloaded_circuit_count: usize,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct ElectricalCircuitsListResponse {
    pub total_circuits: usize,
    pub panels: Vec<ElectricalPanelScheduleDto>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateElectricalCircuitRequest {
    #[serde(default)]
    pub system_id: Option<u32>,
    pub panel_name: String,
    pub circuit_number: String,
    pub description: String,
    pub voltage_v: f64,
    pub phases: u8,
    pub power_factor: f64,
    pub apparent_load_va: f64,
    pub demand_factor: f64,
    pub breaker_rating_a: f64,
    pub wire_size_awg: String,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct CreateElectricalCircuitResponse {
    pub circuit_id: u32,
    pub panel: ElectricalPanelScheduleDto,
}

fn convert_panel_schedule(sched: revcraft_rvt_writer::ElectricalPanelSchedule) -> ElectricalPanelScheduleDto {
    ElectricalPanelScheduleDto {
        panel_name: sched.panel_name,
        rows: sched
            .rows
            .into_iter()
            .map(|r| ElectricalCircuitRowDto {
                circuit_id: r.circuit_id,
                circuit_number: r.circuit_number,
                description: r.description,
                voltage_v: r.voltage_v,
                phases: r.phases,
                connected_va: r.connected_va,
                demand_va: r.demand_va,
                real_load_w: r.real_load_w,
                current_a: r.current_a,
                breaker_rating_a: r.breaker_rating_a,
                breaker_utilization_pct: r.breaker_utilization_pct,
                continuous_overload: r.continuous_overload,
                wire_size_awg: r.wire_size_awg,
            })
            .collect(),
        total_connected_va: sched.total_connected_va,
        total_demand_va: sched.total_demand_va,
        total_real_load_w: sched.total_real_load_w,
        overloaded_circuit_count: sched.overloaded_circuit_count,
    }
}

pub(crate) fn get_studio_electrical_circuits_inner(
    state: &StudioState,
    panel_name: Option<&str>,
) -> Result<ElectricalCircuitsListResponse, (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let panel_names: BTreeSet<String> = match panel_name {
        Some(p) => {
            let trimmed = check_clean_label("panel_name", p, 128)?;
            let mut set = BTreeSet::new();
            if w.electrical_circuit_loads.iter().any(|c| c.panel_name == trimmed) {
                set.insert(trimmed);
            }
            set
        }
        None => w.electrical_circuit_loads.iter().map(|c| c.panel_name.clone()).collect(),
    };
    let mut panels = Vec::with_capacity(panel_names.len());
    let mut total_circuits = 0usize;
    for p in panel_names {
        let sched = w.analyze_electrical_panel(&p).map_err(|e| (StatusCode::BAD_REQUEST, format!("electrical panel '{p}' error: {e}")))?;
        total_circuits = total_circuits.saturating_add(sched.rows.len());
        panels.push(convert_panel_schedule(sched));
    }
    Ok(ElectricalCircuitsListResponse { total_circuits, panels })
}

pub(crate) async fn get_studio_electrical_circuits(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Query(q): Query<ElectricalCircuitsQuery>,
) -> Result<Response, (StatusCode, String)> {
    let _actor = require_studio_role(&state, &headers, Role::Viewer)?;
    let fmt = q.format.as_deref().unwrap_or("json").trim().to_ascii_lowercase();
    match fmt.as_str() {
        "" | "json" => {
            let resp = get_studio_electrical_circuits_inner(&state, q.panel_name.as_deref())?;
            Ok(Json(resp).into_response())
        }
        "csv" | "markdown" | "md" => {
            let panel = check_clean_label(
                "panel_name",
                q.panel_name
                    .as_deref()
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "panel_name is required for csv/markdown export".to_string()))?,
                128,
            )?;
            let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
            let sched = w.analyze_electrical_panel(&panel).map_err(|e| (StatusCode::NOT_FOUND, format!("{e}")))?;
            if fmt == "csv" {
                Ok(([(header::CONTENT_TYPE, "text/csv; charset=utf-8")], sched.to_csv()).into_response())
            } else {
                Ok(([(header::CONTENT_TYPE, "text/markdown; charset=utf-8")], sched.to_markdown()).into_response())
            }
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported format '{other}' (expected json, csv, or markdown)"))),
    }
}

pub(crate) fn create_studio_electrical_circuit_inner(
    state: &StudioState,
    actor: &str,
    req: &CreateElectricalCircuitRequest,
) -> Result<CreateElectricalCircuitResponse, (StatusCode, String)> {
    let panel_name = check_clean_label("panel_name", &req.panel_name, 128)?;
    let circuit_number = check_clean_label("circuit_number", &req.circuit_number, 64)?;
    let description = check_clean_label("description", &req.description, 256)?;
    let wire_size_awg = check_clean_label("wire_size_awg", &req.wire_size_awg, 64)?;
    if !req.voltage_v.is_finite() || req.voltage_v <= 0.0 || req.voltage_v > MAX_VOLTAGE_V {
        return Err((StatusCode::BAD_REQUEST, format!("voltage_v must be finite in (0, {MAX_VOLTAGE_V}]")));
    }
    if req.phases != 1 && req.phases != 3 {
        return Err((StatusCode::BAD_REQUEST, "phases must be 1 or 3".to_string()));
    }
    if !req.power_factor.is_finite() || req.power_factor <= 0.0 || req.power_factor > 1.0 {
        return Err((StatusCode::BAD_REQUEST, "power_factor must be finite in (0, 1]".to_string()));
    }
    if !req.apparent_load_va.is_finite() || !(0.0..=MAX_LOAD_VA).contains(&req.apparent_load_va) {
        return Err((StatusCode::BAD_REQUEST, format!("apparent_load_va must be finite in [0, {MAX_LOAD_VA}]")));
    }
    if !req.demand_factor.is_finite() || req.demand_factor <= 0.0 || req.demand_factor > 1.0 {
        return Err((StatusCode::BAD_REQUEST, "demand_factor must be finite in (0, 1]".to_string()));
    }
    if !req.breaker_rating_a.is_finite() || req.breaker_rating_a <= 0.0 || req.breaker_rating_a > MAX_BREAKER_A {
        return Err((StatusCode::BAD_REQUEST, format!("breaker_rating_a must be finite in (0, {MAX_BREAKER_A}]")));
    }

    ensure_workset_not_locked_by_other(state, actor, "MEP")?;

    let mut w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut history = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;

    if w.electrical_circuit_loads.len().saturating_add(1) > MAX_ELECTRICAL_CIRCUITS {
        return Err((StatusCode::BAD_REQUEST, format!("maximum electrical circuits cap ({MAX_ELECTRICAL_CIRCUITS}) exceeded")));
    }
    if w.electrical_circuit_loads.iter().any(|c| c.panel_name == panel_name && c.circuit_number == circuit_number) {
        return Err((StatusCode::CONFLICT, format!("circuit '{circuit_number}' already exists on panel '{panel_name}'")));
    }
    if let Some(sid) = req.system_id {
        let sys =
            w.mep_systems.iter().find(|s| s.id == sid).ok_or_else(|| (StatusCode::BAD_REQUEST, format!("unknown MEP system_id {sid}")))?;
        let domain = w.mep_system_types.iter().find(|t| t.id == sys.type_id).map(|t| t.classification.domain());
        if domain != Some(MepSystemDomain::Electrical) {
            return Err((StatusCode::BAD_REQUEST, format!("MEP system {sid} is not an Electrical system")));
        }
    }

    let circuit_id = next_phase27_id(&w)?;
    let spec = ElectricalCircuitLoadSpec {
        id: circuit_id,
        system_id: req.system_id,
        panel_name: panel_name.clone(),
        circuit_number,
        description,
        voltage_v: req.voltage_v,
        phases: req.phases,
        power_factor: req.power_factor,
        apparent_load_va: req.apparent_load_va,
        demand_factor: req.demand_factor,
        breaker_rating_a: req.breaker_rating_a,
        wire_size_awg,
        partition_id: None,
    };
    spec.validate().map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid electrical circuit: {e}")))?;

    w.electrical_circuit_loads.push(spec.clone());
    let panel = match w.analyze_electrical_panel(&panel_name) {
        Ok(sched) => convert_panel_schedule(sched),
        Err(e) => {
            w.electrical_circuit_loads.pop();
            return Err((StatusCode::BAD_REQUEST, format!("electrical panel calculation failed: {e}")));
        }
    };
    history.push_undo(StudioCommand::ElectricalCircuitCreated { spec });
    drop(history);
    drop(w);

    state.emit_studio_event(
        "electrical_circuit_created",
        actor,
        Some(circuit_id),
        Some(format!("created circuit id={circuit_id} on panel '{panel_name}'")),
    );

    Ok(CreateElectricalCircuitResponse { circuit_id, panel })
}

pub(crate) async fn create_studio_electrical_circuit(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateElectricalCircuitRequest>,
) -> Result<Json<CreateElectricalCircuitResponse>, (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    Ok(Json(create_studio_electrical_circuit_inner(&state, &actor.user, &req)?))
}

// ============================================================================
// 3. Parametric Family Formulas & Constraints
// ============================================================================

#[derive(Debug, Clone, Serialize)]
pub(crate) struct FamilyFormulaDto {
    pub parameter_name: String,
    pub expression: String,
    pub unit_label: String,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct FamilyConstraintDto {
    pub id: u32,
    pub name: String,
    pub constraint_kind: String,
    pub parameter_name: String,
    pub target_element_ids: Vec<u32>,
    pub min_value: Option<f64>,
    pub max_value: Option<f64>,
    pub locked_value: Option<f64>,
    pub locked: bool,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct FamilyFormulasListResponse {
    pub formulas: Vec<FamilyFormulaDto>,
    pub constraints: Vec<FamilyConstraintDto>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateFamilyFormulaOrConstraintRequest {
    pub kind: String,
    pub parameter_name: String,
    // Formula fields
    #[serde(default)]
    pub expression: Option<String>,
    #[serde(default)]
    pub unit_label: Option<String>,
    // Constraint fields
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub constraint_kind: Option<String>,
    #[serde(default)]
    pub target_element_ids: Vec<u32>,
    #[serde(default)]
    pub min_value: Option<f64>,
    #[serde(default)]
    pub max_value: Option<f64>,
    #[serde(default)]
    pub locked_value: Option<f64>,
    #[serde(default)]
    pub locked: bool,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct CreateFamilyFormulaOrConstraintResponse {
    pub kind: String,
    pub parameter_name: String,
    pub constraint_id: Option<u32>,
    pub total_formulas: usize,
    pub total_constraints: usize,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct EvaluateFamilyFormulasRequest {
    #[serde(default)]
    pub base_values: BTreeMap<String, f64>,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct ConstraintCheckResultDto {
    pub constraint_id: u32,
    pub name: String,
    pub parameter_name: String,
    pub evaluated_value: f64,
    pub satisfied: bool,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct EvaluateFamilyFormulasResponse {
    pub values: BTreeMap<String, f64>,
    pub evaluation_order: Vec<String>,
    pub constraint_results: Vec<ConstraintCheckResultDto>,
    pub all_constraints_satisfied: bool,
}

pub(crate) fn get_studio_family_formulas_inner(state: &StudioState) -> Result<FamilyFormulasListResponse, (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    Ok(FamilyFormulasListResponse {
        formulas: w
            .family_formulas
            .iter()
            .map(|f| FamilyFormulaDto {
                parameter_name: f.parameter_name.clone(),
                expression: f.expression.clone(),
                unit_label: f.unit_label.clone(),
            })
            .collect(),
        constraints: w
            .family_constraints
            .iter()
            .map(|c| FamilyConstraintDto {
                id: c.id,
                name: c.name.clone(),
                constraint_kind: format!("{:?}", c.kind),
                parameter_name: c.parameter_name.clone(),
                target_element_ids: c.target_element_ids.clone(),
                min_value: c.min_value,
                max_value: c.max_value,
                locked_value: c.locked_value,
                locked: c.locked,
            })
            .collect(),
    })
}

pub(crate) async fn get_studio_family_formulas(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<FamilyFormulasListResponse>, (StatusCode, String)> {
    let _actor = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(get_studio_family_formulas_inner(&state)?))
}

pub(crate) fn evaluate_studio_family_formulas_inner(
    state: &StudioState,
    req: &EvaluateFamilyFormulasRequest,
) -> Result<EvaluateFamilyFormulasResponse, (StatusCode, String)> {
    if req.base_values.len() > MAX_FAMILY_FORMULAS {
        return Err((StatusCode::BAD_REQUEST, format!("base_values exceeds cap ({MAX_FAMILY_FORMULAS})")));
    }
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let eval =
        w.evaluate_family_formulas(&req.base_values).map_err(|e| (StatusCode::BAD_REQUEST, format!("formula evaluation failed: {e}")))?;
    Ok(EvaluateFamilyFormulasResponse {
        values: eval.values,
        evaluation_order: eval.evaluation_order,
        constraint_results: eval
            .constraint_results
            .into_iter()
            .map(|r| ConstraintCheckResultDto {
                constraint_id: r.constraint_id,
                name: r.name,
                parameter_name: r.parameter_name,
                evaluated_value: r.evaluated_value,
                satisfied: r.satisfied,
                detail: r.detail,
            })
            .collect(),
        all_constraints_satisfied: eval.all_constraints_satisfied,
    })
}

pub(crate) async fn evaluate_studio_family_formulas(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<EvaluateFamilyFormulasRequest>,
) -> Result<Json<EvaluateFamilyFormulasResponse>, (StatusCode, String)> {
    let _actor = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(evaluate_studio_family_formulas_inner(&state, &req)?))
}

pub(crate) fn create_studio_family_formula_or_constraint_inner(
    state: &StudioState,
    actor: &str,
    req: &CreateFamilyFormulaOrConstraintRequest,
) -> Result<CreateFamilyFormulaOrConstraintResponse, (StatusCode, String)> {
    let kind_norm = req.kind.trim().to_ascii_lowercase();
    let parameter_name = check_clean_label("parameter_name", &req.parameter_name, 128)?;

    ensure_workset_not_locked_by_other(state, actor, "Architecture")?;

    let mut w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut history = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;

    let (cmd, canonical_kind, constraint_id) = match kind_norm.as_str() {
        "formula" => {
            if w.family_formulas.len().saturating_add(1) > MAX_FAMILY_FORMULAS {
                return Err((StatusCode::BAD_REQUEST, format!("maximum family formulas cap ({MAX_FAMILY_FORMULAS}) exceeded")));
            }
            if w.family_formulas.iter().any(|f| f.parameter_name == parameter_name) {
                return Err((StatusCode::CONFLICT, format!("formula for parameter '{parameter_name}' already exists")));
            }
            let expression = check_clean_label(
                "expression",
                req.expression
                    .as_deref()
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "expression is required for kind='formula'".to_string()))?,
                1024,
            )?;
            let unit_label = check_optional_clean_label("unit_label", req.unit_label.as_deref(), 64)?;
            let spec = FamilyFormulaSpec { parameter_name: parameter_name.clone(), expression, unit_label };
            spec.validate().map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid family formula: {e}")))?;

            w.family_formulas.push(spec.clone());
            // Verify acyclic formula DAG via engineering_family_catalog validation
            if let Some(cat) = w.engineering_family_catalog()
                && let Err(e) = revcraft_rvt_writer::validate_engineering_family_catalog(&cat)
            {
                w.family_formulas.pop();
                return Err((StatusCode::BAD_REQUEST, format!("invalid formula graph: {e}")));
            }
            (StudioCommand::FamilyFormulaCreated { spec }, "formula".to_string(), None)
        }
        "constraint" => {
            if w.family_constraints.len().saturating_add(1) > MAX_FAMILY_CONSTRAINTS {
                return Err((StatusCode::BAD_REQUEST, format!("maximum family constraints cap ({MAX_FAMILY_CONSTRAINTS}) exceeded")));
            }
            if req.target_element_ids.len() > MAX_CONSTRAINT_TARGETS {
                return Err((StatusCode::BAD_REQUEST, format!("target_element_ids exceeds cap ({MAX_CONSTRAINT_TARGETS})")));
            }
            let name = check_clean_label(
                "name",
                req.name.as_deref().ok_or_else(|| (StatusCode::BAD_REQUEST, "name is required for kind='constraint'".to_string()))?,
                128,
            )?;
            let ckind = parse_constraint_kind(req.constraint_kind.as_deref().unwrap_or("MinMaxBound"))?;
            let id = next_phase27_id(&w)?;
            let spec = FamilyConstraintSpec {
                id,
                name,
                kind: ckind,
                parameter_name: parameter_name.clone(),
                target_element_ids: req.target_element_ids.clone(),
                min_value: req.min_value,
                max_value: req.max_value,
                locked_value: req.locked_value,
                locked: req.locked,
                partition_id: None,
            };
            spec.validate().map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid family constraint: {e}")))?;
            w.family_constraints.push(spec.clone());
            (StudioCommand::FamilyConstraintCreated { spec }, "constraint".to_string(), Some(id))
        }
        other => {
            return Err((StatusCode::BAD_REQUEST, format!("unsupported kind '{other}' (expected formula or constraint)")));
        }
    };

    let total_formulas = w.family_formulas.len();
    let total_constraints = w.family_constraints.len();
    history.push_undo(cmd);
    drop(history);
    drop(w);

    state.emit_studio_event(
        "family_formulas_updated",
        actor,
        constraint_id,
        Some(format!("created family {canonical_kind} for '{parameter_name}'")),
    );

    Ok(CreateFamilyFormulaOrConstraintResponse { kind: canonical_kind, parameter_name, constraint_id, total_formulas, total_constraints })
}

pub(crate) async fn create_studio_family_formula_or_constraint(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateFamilyFormulaOrConstraintRequest>,
) -> Result<Json<CreateFamilyFormulaOrConstraintResponse>, (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    Ok(Json(create_studio_family_formula_or_constraint_inner(&state, &actor.user, &req)?))
}

// ============================================================================
// 4. Detail Components, Custom Title Blocks & Live Drawing List
// ============================================================================

#[derive(Debug, Clone, Serialize)]
pub(crate) struct DetailComponentDto {
    pub id: u32,
    pub view_id: u32,
    pub family_name: String,
    pub type_name: String,
    pub origin_m: [f64; 2],
    pub width_m: f64,
    pub height_m: f64,
    pub rotation_deg: f64,
    pub mirrored: bool,
    pub draw_order: i32,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct TitleBlockDto {
    pub id: u32,
    pub sheet_id: u32,
    pub family_name: String,
    pub type_name: String,
    pub paper_size: String,
    pub width_mm: f64,
    pub height_mm: f64,
    pub drawn_by: String,
    pub checked_by: String,
    pub designed_by: String,
    pub approved_by: String,
    pub issue_date: String,
    pub project_number: String,
    pub project_name: String,
    pub client_name: String,
    pub scale_label: String,
    pub custom_parameters: Vec<(String, String)>,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct DrawingListRowDto {
    pub sheet_id: u32,
    pub sheet_number: String,
    pub sheet_name: String,
    pub title_block_name: String,
    pub scale_label: String,
    pub drawn_by: String,
    pub checked_by: String,
    pub issue_date: String,
    pub latest_revision_number: String,
    pub latest_revision_date: String,
    pub viewport_count: usize,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct DrawingListDto {
    pub rows: Vec<DrawingListRowDto>,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct SheetDetailsListResponse {
    pub detail_components: Vec<DetailComponentDto>,
    pub title_blocks: Vec<TitleBlockDto>,
    pub drawing_list: DrawingListDto,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateSheetDetailRequest {
    pub kind: String,
    pub family_name: String,
    pub type_name: String,
    // DetailComponent fields
    #[serde(default)]
    pub view_id: Option<u32>,
    #[serde(default)]
    pub origin_m: Option<[f64; 2]>,
    #[serde(default)]
    pub width_m: Option<f64>,
    #[serde(default)]
    pub height_m: Option<f64>,
    #[serde(default)]
    pub rotation_deg: Option<f64>,
    #[serde(default)]
    pub mirrored: bool,
    #[serde(default)]
    pub draw_order: i32,
    // TitleBlock fields
    #[serde(default)]
    pub sheet_id: Option<u32>,
    #[serde(default)]
    pub paper_size: Option<String>,
    #[serde(default)]
    pub width_mm: Option<f64>,
    #[serde(default)]
    pub height_mm: Option<f64>,
    #[serde(default)]
    pub drawn_by: Option<String>,
    #[serde(default)]
    pub checked_by: Option<String>,
    #[serde(default)]
    pub designed_by: Option<String>,
    #[serde(default)]
    pub approved_by: Option<String>,
    #[serde(default)]
    pub issue_date: Option<String>,
    #[serde(default)]
    pub project_number: Option<String>,
    #[serde(default)]
    pub project_name: Option<String>,
    #[serde(default)]
    pub client_name: Option<String>,
    #[serde(default)]
    pub scale_label: Option<String>,
    #[serde(default)]
    pub custom_parameters: Vec<(String, String)>,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct CreateSheetDetailResponse {
    pub kind: String,
    pub created_id: u32,
    pub total_detail_components: usize,
    pub total_title_blocks: usize,
}

pub(crate) fn get_studio_sheet_details_inner(state: &StudioState) -> Result<SheetDetailsListResponse, (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let dl = w.drawing_list().map_err(|e| (StatusCode::BAD_REQUEST, format!("drawing list error: {e}")))?;
    Ok(SheetDetailsListResponse {
        detail_components: w
            .detail_components
            .iter()
            .map(|d| DetailComponentDto {
                id: d.id,
                view_id: d.view_id,
                family_name: d.family_name.clone(),
                type_name: d.type_name.clone(),
                origin_m: d.origin_m,
                width_m: d.width_m,
                height_m: d.height_m,
                rotation_deg: d.rotation_deg,
                mirrored: d.mirrored,
                draw_order: d.draw_order,
            })
            .collect(),
        title_blocks: w
            .title_blocks
            .iter()
            .map(|t| TitleBlockDto {
                id: t.id,
                sheet_id: t.sheet_id,
                family_name: t.family_name.clone(),
                type_name: t.type_name.clone(),
                paper_size: format!("{:?}", t.paper_size),
                width_mm: t.width_mm,
                height_mm: t.height_mm,
                drawn_by: t.drawn_by.clone(),
                checked_by: t.checked_by.clone(),
                designed_by: t.designed_by.clone(),
                approved_by: t.approved_by.clone(),
                issue_date: t.issue_date.clone(),
                project_number: t.project_number.clone(),
                project_name: t.project_name.clone(),
                client_name: t.client_name.clone(),
                scale_label: t.scale_label.clone(),
                custom_parameters: t.custom_parameters.clone(),
            })
            .collect(),
        drawing_list: DrawingListDto {
            rows: dl
                .rows
                .into_iter()
                .map(|r| DrawingListRowDto {
                    sheet_id: r.sheet_id,
                    sheet_number: r.sheet_number,
                    sheet_name: r.sheet_name,
                    title_block_name: r.title_block_name,
                    scale_label: r.scale_label,
                    drawn_by: r.drawn_by,
                    checked_by: r.checked_by,
                    issue_date: r.issue_date,
                    latest_revision_number: r.latest_revision_number,
                    latest_revision_date: r.latest_revision_date,
                    viewport_count: r.viewport_count,
                })
                .collect(),
        },
    })
}

pub(crate) async fn get_studio_sheet_details(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<SheetDetailsListResponse>, (StatusCode, String)> {
    let _actor = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(get_studio_sheet_details_inner(&state)?))
}

pub(crate) fn create_studio_sheet_detail_inner(
    state: &StudioState,
    actor: &str,
    req: &CreateSheetDetailRequest,
) -> Result<CreateSheetDetailResponse, (StatusCode, String)> {
    let kind_norm = req.kind.trim().to_ascii_lowercase();
    let family_name = check_clean_label("family_name", &req.family_name, 128)?;
    let type_name = check_clean_label("type_name", &req.type_name, 128)?;

    ensure_workset_not_locked_by_other(state, actor, "Architecture")?;

    let mut w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut history = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;

    let created_id = next_phase27_id(&w)?;

    let (cmd, canonical_kind) = match kind_norm.as_str() {
        "detail_component" => {
            if w.detail_components.len().saturating_add(1) > MAX_DETAIL_COMPONENTS {
                return Err((StatusCode::BAD_REQUEST, format!("maximum detail components cap ({MAX_DETAIL_COMPONENTS}) exceeded")));
            }
            let view_id =
                req.view_id.ok_or_else(|| (StatusCode::BAD_REQUEST, "view_id is required for kind='detail_component'".to_string()))?;
            if !w.views.iter().any(|v| v.id == view_id) {
                return Err((StatusCode::BAD_REQUEST, format!("unknown view_id {view_id}")));
            }
            let origin_m = req.origin_m.unwrap_or([0.0, 0.0]);
            check_xy_bound("origin_m", origin_m)?;
            let width_m = req.width_m.unwrap_or(1.0);
            let height_m = req.height_m.unwrap_or(1.0);
            if !width_m.is_finite() || width_m <= 0.0 || width_m > MAX_COORD_M {
                return Err((StatusCode::BAD_REQUEST, format!("width_m must be finite in (0, {MAX_COORD_M}]")));
            }
            if !height_m.is_finite() || height_m <= 0.0 || height_m > MAX_COORD_M {
                return Err((StatusCode::BAD_REQUEST, format!("height_m must be finite in (0, {MAX_COORD_M}]")));
            }
            let rotation_deg = req.rotation_deg.unwrap_or(0.0);
            if !rotation_deg.is_finite() || rotation_deg.abs() > MAX_YAW_DEG {
                return Err((StatusCode::BAD_REQUEST, format!("rotation_deg must be finite within +/-{MAX_YAW_DEG}")));
            }
            let spec = DetailComponentSpec {
                id: created_id,
                view_id,
                family_name,
                type_name,
                origin_m,
                width_m,
                height_m,
                rotation_deg,
                mirrored: req.mirrored,
                draw_order: req.draw_order,
                partition_id: None,
            };
            spec.validate().map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid detail component: {e}")))?;
            w.detail_components.push(spec.clone());
            (StudioCommand::DetailComponentCreated { spec }, "detail_component".to_string())
        }
        "title_block" => {
            if w.title_blocks.len().saturating_add(1) > MAX_TITLE_BLOCKS {
                return Err((StatusCode::BAD_REQUEST, format!("maximum title blocks cap ({MAX_TITLE_BLOCKS}) exceeded")));
            }
            let sheet_id =
                req.sheet_id.ok_or_else(|| (StatusCode::BAD_REQUEST, "sheet_id is required for kind='title_block'".to_string()))?;
            let sheet = w
                .sheets
                .iter()
                .find(|s| s.id == sheet_id)
                .ok_or_else(|| (StatusCode::BAD_REQUEST, format!("unknown sheet_id {sheet_id}")))?;
            if w.title_blocks.iter().any(|tb| tb.sheet_id == sheet_id) {
                return Err((StatusCode::CONFLICT, format!("sheet {sheet_id} already has a title block")));
            }
            let paper_size = parse_paper_size(req.paper_size.as_deref().unwrap_or("Custom"))?;
            let width_mm = req.width_mm.unwrap_or(sheet.width_mm);
            let height_mm = req.height_mm.unwrap_or(sheet.height_mm);
            if !width_mm.is_finite() || !height_mm.is_finite() {
                return Err((StatusCode::BAD_REQUEST, "width_mm and height_mm must be finite".to_string()));
            }
            if (width_mm - sheet.width_mm).abs() > TITLEBLOCK_DIM_TOL_MM || (height_mm - sheet.height_mm).abs() > TITLEBLOCK_DIM_TOL_MM {
                return Err((
                    StatusCode::BAD_REQUEST,
                    format!(
                        "title block dimensions ({width_mm}x{height_mm} mm) must match sheet {sheet_id} ({}x{} mm within {TITLEBLOCK_DIM_TOL_MM} mm)",
                        sheet.width_mm, sheet.height_mm
                    ),
                ));
            }
            let scale_label = check_clean_label("scale_label", req.scale_label.as_deref().unwrap_or("As Indicated"), 64)?;
            let drawn_by = check_optional_clean_label("drawn_by", req.drawn_by.as_deref(), 128)?;
            let checked_by = check_optional_clean_label("checked_by", req.checked_by.as_deref(), 128)?;
            let designed_by = check_optional_clean_label("designed_by", req.designed_by.as_deref(), 128)?;
            let approved_by = check_optional_clean_label("approved_by", req.approved_by.as_deref(), 128)?;
            let issue_date = check_optional_clean_label("issue_date", req.issue_date.as_deref(), 64)?;
            let project_number = check_optional_clean_label("project_number", req.project_number.as_deref(), 64)?;
            let project_name = check_optional_clean_label("project_name", req.project_name.as_deref(), 128)?;
            let client_name = check_optional_clean_label("client_name", req.client_name.as_deref(), 128)?;

            if req.custom_parameters.len() > MAX_TITLE_BLOCK_CUSTOM_PARAMS {
                return Err((StatusCode::BAD_REQUEST, format!("custom_parameters exceeds cap ({MAX_TITLE_BLOCK_CUSTOM_PARAMS})")));
            }
            let mut seen_keys = BTreeSet::new();
            let mut custom_parameters = Vec::with_capacity(req.custom_parameters.len());
            for (k, v) in &req.custom_parameters {
                let ck = check_clean_label("custom_parameters.key", k, 64)?;
                let cv = check_optional_clean_label("custom_parameters.value", Some(v), 256)?;
                if !seen_keys.insert(ck.clone()) {
                    return Err((StatusCode::BAD_REQUEST, format!("duplicate custom parameter key '{ck}'")));
                }
                custom_parameters.push((ck, cv));
            }

            let spec = TitleBlockSpec {
                id: created_id,
                sheet_id,
                family_name,
                type_name,
                paper_size,
                width_mm,
                height_mm,
                drawn_by,
                checked_by,
                designed_by,
                approved_by,
                issue_date,
                project_number,
                project_name,
                client_name,
                scale_label,
                custom_parameters,
                partition_id: None,
            };
            spec.validate().map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid title block: {e}")))?;
            w.title_blocks.push(spec.clone());
            (StudioCommand::TitleBlockCreated { spec }, "title_block".to_string())
        }
        other => {
            return Err((StatusCode::BAD_REQUEST, format!("unsupported kind '{other}' (expected detail_component or title_block)")));
        }
    };

    let total_detail_components = w.detail_components.len();
    let total_title_blocks = w.title_blocks.len();
    history.push_undo(cmd);
    drop(history);
    drop(w);

    state.emit_studio_event("sheet_details_updated", actor, Some(created_id), Some(format!("created {canonical_kind} id={created_id}")));

    Ok(CreateSheetDetailResponse { kind: canonical_kind, created_id, total_detail_components, total_title_blocks })
}

pub(crate) async fn create_studio_sheet_detail(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateSheetDetailRequest>,
) -> Result<Json<CreateSheetDetailResponse>, (StatusCode, String)> {
    let actor = require_studio_role(&state, &headers, Role::Editor)?;
    Ok(Json(create_studio_sheet_detail_inner(&state, &actor.user, &req)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phase29_parsers_and_bounds_unit() {
        assert_eq!(parse_support_kind("Pinned").unwrap(), BoundarySupportKind::Pinned);
        assert_eq!(parse_support_kind("roller_y").unwrap(), BoundarySupportKind::RollerY);
        assert!(parse_support_kind("InvalidSupport").is_err());

        assert_eq!(parse_end_release("MomentY").unwrap(), EndReleaseKind::MomentY);
        assert!(parse_end_release("Free").is_err());

        assert_eq!(parse_load_case_category("RoofLive").unwrap(), LoadCaseCategory::RoofLive);
        assert!(parse_load_case_category("Blast").is_err());

        assert_eq!(parse_structural_load_kind("LineLoad").unwrap(), StructuralLoadKind::LineLoad);
        assert!(parse_structural_load_kind("AreaLoad").is_err());

        assert_eq!(parse_constraint_kind("MinMaxBound").unwrap(), FamilyConstraintKind::MinMaxBound);
        assert!(parse_constraint_kind("AngleLock").is_err());

        assert_eq!(parse_paper_size("IsoA1").unwrap(), PaperSizeSpec::IsoA1);
        assert_eq!(parse_paper_size("a4").unwrap(), PaperSizeSpec::IsoA4);
        assert!(parse_paper_size("Poster").is_err());

        assert!(check_xyz_bound("pos", [0.0, 0.0, 0.0], MAX_COORD_M).is_ok());
        assert!(check_xyz_bound("pos", [f64::NAN, 0.0, 0.0], MAX_COORD_M).is_err());
        assert!(check_xyz_bound("pos", [MAX_COORD_M + 1.0, 0.0, 0.0], MAX_COORD_M).is_err());
    }
}
