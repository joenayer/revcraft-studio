//! Phase 23 — Scan-to-BIM Point Clouds (`OST_PointClouds`), USIBD LOA 10–50 Deviation Audit,
//! Structural & MEP Fabrication Spools and Cut Lists, Phased Demolition/Renovation Delta Schedules,
//! Multi-Discipline Coordination Views, Native IFC4 `IFCGROUP` + `IFCRELASSIGNSTOGROUP` Export,
//! and 1-Step Undo/Redo.

use axum::{
    Json,
    extract::{Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use revcraft_cloud_workshare::Role;
use revcraft_rvt_writer::{
    CategoryId, CoordinationViewSpec, FabricationDiscipline, FabricationSpoolSpec, FabricationStatus, PointCloudFormat, PointCloudSample,
    PointCloudScanSpec, Transform3D,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

use crate::{
    MAX_COORD_M, StudioCommand, StudioState, ensure_workset_not_locked_by_other,
    phase5::{StudioCoordinationViewRecord, StudioFabricationSpoolRecord, StudioPointCloudRecord},
    require_studio_role,
};

pub const MAX_STUDIO_POINT_CLOUDS: usize = 64;
const MAX_TOTAL_POINT_CLOUD_RECORDS: usize = MAX_STUDIO_POINT_CLOUDS * 4;
const MAX_SAMPLES_PER_REQUEST: usize = 4_096;

pub const MAX_STUDIO_FABRICATION_SPOOLS: usize = 512;
const MAX_TOTAL_FABRICATION_SPOOL_RECORDS: usize = MAX_STUDIO_FABRICATION_SPOOLS * 4;
const MAX_MEMBERS_PER_REQUEST: usize = 512;

pub const MAX_STUDIO_COORDINATION_VIEWS: usize = 128;
const MAX_TOTAL_COORDINATION_VIEW_RECORDS: usize = MAX_STUDIO_COORDINATION_VIEWS * 4;
const MAX_COORD_CATEGORIES_PER_REQUEST: usize = 32;

const MAX_NAME_LEN: usize = 128;
const MAX_CODE_LEN: usize = 48;
const MAX_PATH_LEN: usize = 256;
const DEFAULT_SCAN_TOLERANCE_M: f64 = 0.015; // 15 mm = USIBD LOA 30 threshold

fn round3(v: f64) -> f64 {
    (v * 1_000.0).round() / 1_000.0
}

fn round4(v: f64) -> f64 {
    (v * 10_000.0).round() / 10_000.0
}

fn validate_clean_str(field: &str, raw: &str, max_len: usize) -> Result<String, (StatusCode, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > max_len {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must be 1..={max_len} characters")));
    }
    if trimmed.chars().any(|c| c.is_control()) {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must not contain control characters")));
    }
    Ok(trimmed.to_string())
}

fn validate_scan_source_path(raw: &str) -> Result<String, (StatusCode, String)> {
    let trimmed = validate_clean_str("source_path", raw, MAX_PATH_LEN)?;
    if trimmed.starts_with('/') || trimmed.starts_with('\\') || trimmed.contains('\\') || trimmed.contains(':') {
        return Err((
            StatusCode::BAD_REQUEST,
            "source_path must be a relative POSIX path without drive letters or backslashes".to_string(),
        ));
    }
    if trimmed.split('/').any(|seg| seg.is_empty() || seg == "." || seg == "..") {
        return Err((StatusCode::BAD_REQUEST, "source_path must not contain traversal or empty path segments".to_string()));
    }
    Ok(trimmed)
}

fn parse_point_cloud_format(raw: &str) -> Result<PointCloudFormat, (StatusCode, String)> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "e57" => Ok(PointCloudFormat::E57),
        "las" | "laz" | "las14" | "las_1_4" => Ok(PointCloudFormat::Las14),
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported point cloud format '{other}' (use e57 or las14)"))),
    }
}

fn parse_fabrication_discipline(raw: &str) -> Result<FabricationDiscipline, (StatusCode, String)> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "structural_steel" | "structuralsteel" | "steel" => Ok(FabricationDiscipline::StructuralSteel),
        "piping" | "pipe" => Ok(FabricationDiscipline::Piping),
        "ductwork" | "duct" | "hvac" => Ok(FabricationDiscipline::Ductwork),
        "conduit" | "electrical" => Ok(FabricationDiscipline::Conduit),
        other => Err((
            StatusCode::BAD_REQUEST,
            format!("unsupported fabrication discipline '{other}' (use structural_steel, piping, ductwork, or conduit)"),
        )),
    }
}

fn parse_fabrication_status(raw: Option<&str>) -> Result<FabricationStatus, (StatusCode, String)> {
    match raw.map(str::trim).filter(|s| !s.is_empty()).map(str::to_ascii_lowercase).as_deref() {
        None | Some("detailing") => Ok(FabricationStatus::Detailing),
        Some("issued_for_fab") | Some("issuedforfab") => Ok(FabricationStatus::IssuedForFab),
        Some("in_shop") | Some("inshop") => Ok(FabricationStatus::InShop),
        Some("shipped") => Ok(FabricationStatus::Shipped),
        Some("erected") | Some("installed") => Ok(FabricationStatus::Erected),
        Some(other) => Err((
            StatusCode::BAD_REQUEST,
            format!("unsupported fabrication status '{other}' (use detailing, issued_for_fab, in_shop, shipped, or erected)"),
        )),
    }
}

fn parse_coord_category(raw: &str) -> Result<CategoryId, (StatusCode, String)> {
    match raw.trim().to_ascii_lowercase().replace(['_', '-', ' '], "").as_str() {
        "walls" | "wall" => Ok(CategoryId::Wall),
        "doors" | "door" => Ok(CategoryId::Door),
        "windows" | "window" => Ok(CategoryId::Window),
        "floors" | "floor" => Ok(CategoryId::Floor),
        "roofs" | "roof" => Ok(CategoryId::Roof),
        "ceilings" | "ceiling" => Ok(CategoryId::Ceiling),
        "columns" | "column" => Ok(CategoryId::Column),
        "structuralcolumns" | "structuralcolumn" => Ok(CategoryId::StructuralColumn),
        "structuralframing" | "beams" | "beam" => Ok(CategoryId::Beam),
        "structuralfoundations" | "foundations" | "structuralfoundation" => Ok(CategoryId::StructuralFoundation),
        "ducts" | "duct" | "ductcurves" => Ok(CategoryId::Duct),
        "pipes" | "pipe" | "pipecurves" => Ok(CategoryId::Pipe),
        "cabletray" | "cabletrays" => Ok(CategoryId::CableTray),
        "furniture" => Ok(CategoryId::Furniture),
        "stairs" | "stair" => Ok(CategoryId::Stair),
        "railings" | "railing" => Ok(CategoryId::Railing),
        "genericmodels" | "genericmodel" => Ok(CategoryId::GenericModel),
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported coordination category '{other}'"))),
    }
}

pub(crate) fn workset_for_fabrication_discipline(d: FabricationDiscipline) -> &'static str {
    match d {
        FabricationDiscipline::StructuralSteel => "Structure",
        FabricationDiscipline::Piping | FabricationDiscipline::Ductwork | FabricationDiscipline::Conduit => "MEP",
    }
}

fn allocate_phase23_id(w: &revcraft_rvt_writer::RvtWriter) -> Result<u32, (StatusCode, String)> {
    let max_id = w
        .elements
        .iter()
        .map(|e| e.id)
        .chain(w.levels.iter().map(|l| l.id))
        .chain(w.grids.iter().map(|g| g.id))
        .chain(w.phases.iter().map(|p| p.id))
        .chain(w.views.iter().map(|v| v.id))
        .chain(w.sheets.iter().map(|s| s.id))
        .chain(w.rebars.iter().map(|r| r.id))
        .chain(w.toposurfaces.iter().map(|t| t.id))
        .chain(w.building_pads.iter().map(|p| p.id))
        .chain(w.schedule_tasks_4d.iter().map(|t| t.id))
        .chain(w.cost_rates.iter().map(|c| c.id))
        .chain(w.energy_spaces.iter().map(|sp| sp.id))
        .chain(w.hvac_zones.iter().map(|z| z.id))
        .chain(w.point_clouds.iter().map(|pc| pc.id))
        .chain(w.fabrication_spools.iter().map(|sp| sp.id))
        .chain(w.coordination_views.iter().map(|cv| cv.id))
        .max()
        .unwrap_or(5_000);
    max_id.checked_add(1).map(|n| n.max(5_001)).ok_or_else(|| (StatusCode::CONFLICT, "element ID space exhausted".to_string()))
}

/// USIBD Level of Accuracy (LOA 10–50, 95% confidence / P95 orthogonal deviation in millimeters)
/// per `.agents/skills/pointcloud-scan-to-bim/SKILL.md`.
pub fn classify_usibd_loa(p95_mm: f64) -> &'static str {
    if !p95_mm.is_finite() {
        return "LOA 10";
    }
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

fn point_to_aabb_surface_dist_m(p: [f64; 3], mn: [f64; 3], mx: [f64; 3]) -> f64 {
    let mut outside_sq = 0.0;
    let mut inside = true;
    let mut min_face = f64::INFINITY;
    for k in 0..3 {
        if p[k] < mn[k] {
            let d = mn[k] - p[k];
            outside_sq += d * d;
            inside = false;
        } else if p[k] > mx[k] {
            let d = p[k] - mx[k];
            outside_sq += d * d;
            inside = false;
        } else {
            min_face = min_face.min((p[k] - mn[k]).min(mx[k] - p[k]));
        }
    }
    if inside { min_face } else { outside_sq.sqrt() }
}

/// Computes exact P95 orthogonal deviation (mm) and matched point count across all matched samples
/// of `scan` against placed elements, using the same association radius `(tolerance_m * 10.0).max(0.5)`
/// as `RvtWriter::analyze_scan_deviations`.
fn compute_scan_p95_mm(w: &revcraft_rvt_writer::RvtWriter, scan: &PointCloudScanSpec, tolerance_m: f64) -> (Option<f64>, usize) {
    const M_PER_FT: f64 = 0.3048;
    let assoc_radius = (tolerance_m * 10.0).max(0.5);
    let candidates: Vec<([f64; 3], [f64; 3])> = w
        .elements
        .iter()
        .filter(|e| e.placed)
        .map(|e| {
            (
                [e.bbox.min[0] * M_PER_FT, e.bbox.min[1] * M_PER_FT, e.bbox.min[2] * M_PER_FT],
                [e.bbox.max[0] * M_PER_FT, e.bbox.max[1] * M_PER_FT, e.bbox.max[2] * M_PER_FT],
            )
        })
        .collect();
    let mut dists_mm = Vec::new();
    for s in &scan.samples {
        let wp = scan.registration.transform_point_m(s.position_m);
        let mut best: Option<f64> = None;
        for &(mn, mx) in &candidates {
            let d = point_to_aabb_surface_dist_m(wp, mn, mx);
            if d <= assoc_radius && best.is_none_or(|bd| d < bd) {
                best = Some(d);
            }
        }
        if let Some(d) = best {
            dists_mm.push(d * 1_000.0);
        }
    }
    if dists_mm.is_empty() {
        return (None, 0);
    }
    dists_mm.sort_by(|a, b| a.total_cmp(b));
    let idx = (((dists_mm.len() as f64) * 0.95).ceil() as usize).saturating_sub(1).min(dists_mm.len() - 1);
    (Some(dists_mm[idx]), dists_mm.len())
}

// =========================================================================
// Request / Response DTOs
// =========================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PointCloudSampleInput {
    pub position_m: [f64; 3],
    #[serde(default)]
    pub intensity: u16,
    #[serde(default = "default_asprs_unclassified")]
    pub classification: u8,
}

fn default_asprs_unclassified() -> u8 {
    1
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegisterPointCloudRequest {
    pub name: String,
    pub format: String,
    pub source_path: String,
    #[serde(default)]
    pub origin_m: Option<[f64; 3]>,
    #[serde(default)]
    pub yaw_deg: Option<f64>,
    pub voxel_size_m: f64,
    pub samples: Vec<PointCloudSampleInput>,
    #[serde(default)]
    pub tolerance_m: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RegisterPointCloudResponse {
    pub scan_id: u32,
    pub name: String,
    pub format: String,
    pub source_path: String,
    pub voxel_size_m: f64,
    pub total_points: usize,
    pub matched_points: usize,
    pub occupied_voxels: usize,
    pub max_points_per_voxel: usize,
    pub world_min_m: [f64; 3],
    pub world_max_m: [f64; 3],
    pub p95_deviation_mm: Option<f64>,
    pub usibd_loa: String,
    pub all_within_tolerance: bool,
    pub scan_count: usize,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScanDeviationQuery {
    #[serde(default)]
    pub scan_id: Option<u32>,
    #[serde(default)]
    pub tolerance_m: Option<f64>,
    #[serde(default)]
    pub format: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ScanDeviationRowDto {
    pub element_id: u32,
    pub category: String,
    pub sample_count: usize,
    pub mean_deviation_mm: f64,
    pub rms_deviation_mm: f64,
    pub max_deviation_mm: f64,
    pub out_of_tolerance_count: usize,
    pub within_tolerance: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ScanDeviationApiResponse {
    pub scan_id: u32,
    pub scan_name: String,
    pub tolerance_m: f64,
    pub total_points: usize,
    pub matched_points: usize,
    pub occupied_voxels: usize,
    pub unmatched_points: usize,
    pub total_out_of_tolerance_points: usize,
    pub all_within_tolerance: bool,
    pub p95_deviation_mm: Option<f64>,
    pub usibd_loa: String,
    pub rows: Vec<ScanDeviationRowDto>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateFabricationSpoolRequest {
    pub spool_code: String,
    pub name: String,
    pub discipline: String,
    #[serde(default)]
    pub status: Option<String>,
    pub material_grade: String,
    pub member_element_ids: Vec<u32>,
    #[serde(default)]
    pub shop_weld_count: u32,
    #[serde(default)]
    pub field_weld_count: u32,
    pub unit_weight_kg_per_m: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct CutListPieceDto {
    pub element_id: u32,
    pub category: String,
    pub cut_length_m: f64,
    pub section_width_m: f64,
    pub section_depth_m: f64,
    pub piece_mass_kg: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct FabricationSpoolDto {
    pub spool_id: u32,
    pub spool_code: String,
    pub name: String,
    pub discipline: String,
    pub status: String,
    pub material_grade: String,
    pub pieces: Vec<CutListPieceDto>,
    pub total_length_m: f64,
    pub total_mass_kg: f64,
    pub shop_weld_count: u32,
    pub field_weld_count: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct CreateFabricationSpoolResponse {
    pub spool_id: u32,
    pub spool_code: String,
    pub name: String,
    pub discipline: String,
    pub status: String,
    pub piece_count: usize,
    pub total_length_m: f64,
    pub total_mass_kg: f64,
    pub shop_weld_count: u32,
    pub field_weld_count: u32,
    pub spool_count: usize,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScheduleFormatQuery {
    #[serde(default)]
    pub format: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FabricationScheduleResponse {
    pub spool_count: usize,
    pub total_pieces: usize,
    pub total_length_m: f64,
    pub total_mass_kg: f64,
    pub total_shop_welds: u64,
    pub total_field_welds: u64,
    pub spools: Vec<FabricationSpoolDto>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RenovationDeltaQuery {
    #[serde(default)]
    pub phase_id: Option<u32>,
    #[serde(default)]
    pub format: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RenovationCategoryDeltaDto {
    pub category: String,
    pub existing_count: usize,
    pub new_count: usize,
    pub demolished_count: usize,
    pub temporary_count: usize,
    pub net_count_delta: i64,
    pub new_volume_m3: f64,
    pub demolished_volume_m3: f64,
    pub net_volume_delta_m3: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct RenovationDeltaApiResponse {
    pub target_phase_id: u32,
    pub target_phase_name: String,
    pub total_existing: usize,
    pub total_new: usize,
    pub total_demolished: usize,
    pub total_temporary: usize,
    pub total_net_count_delta: i64,
    pub total_net_volume_delta_m3: f64,
    pub rows: Vec<RenovationCategoryDeltaDto>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateCoordinationViewRequest {
    pub name: String,
    #[serde(default)]
    pub view_id: Option<u32>,
    #[serde(default)]
    pub phase_id: Option<u32>,
    #[serde(default)]
    pub clearance_tolerance_m: Option<f64>,
    pub discipline_categories: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CreateCoordinationViewResponse {
    pub coord_view_id: u32,
    pub name: String,
    pub view_id: u32,
    pub checked_elements: usize,
    pub clearance_tolerance_m: f64,
    pub clash_count: usize,
    pub clash_free: bool,
    pub coord_view_count: usize,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CoordinationViewQuery {
    #[serde(default)]
    pub coord_view_id: Option<u32>,
    #[serde(default)]
    pub format: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CoordinationClashDto {
    pub element_a: u32,
    pub category_a: String,
    pub element_b: u32,
    pub category_b: String,
    pub overlap_volume_m3: f64,
    pub centroid_m: [f64; 3],
}

#[derive(Debug, Clone, Serialize)]
pub struct CoordinationViewApiResponse {
    pub coord_view_id: u32,
    pub name: String,
    pub view_id: u32,
    pub checked_elements: usize,
    pub clearance_tolerance_m: f64,
    pub clash_free: bool,
    pub findings: Vec<CoordinationClashDto>,
}

// =========================================================================
// Core Inner Handlers (shared by REST and MCP)
// =========================================================================

pub(crate) fn register_studio_point_cloud_inner(
    state: &StudioState,
    actor: &str,
    req: RegisterPointCloudRequest,
) -> Result<RegisterPointCloudResponse, (StatusCode, String)> {
    ensure_workset_not_locked_by_other(state, actor, "Architecture")?;

    let name = validate_clean_str("name", &req.name, MAX_NAME_LEN)?;
    let source_path = validate_scan_source_path(&req.source_path)?;
    let format = parse_point_cloud_format(&req.format)?;
    if !req.voxel_size_m.is_finite() || req.voxel_size_m <= 0.01 || req.voxel_size_m > 10.0 {
        return Err((StatusCode::BAD_REQUEST, "voxel_size_m must be finite in (0.01, 10.0]".to_string()));
    }
    if req.samples.is_empty() || req.samples.len() > MAX_SAMPLES_PER_REQUEST {
        return Err((StatusCode::BAD_REQUEST, format!("samples count must be in 1..={MAX_SAMPLES_PER_REQUEST}")));
    }
    let tolerance_m = req.tolerance_m.unwrap_or(DEFAULT_SCAN_TOLERANCE_M);
    if !tolerance_m.is_finite() || tolerance_m <= 0.0 || tolerance_m > 10.0 {
        return Err((StatusCode::BAD_REQUEST, "tolerance_m must be finite in (0.0, 10.0]".to_string()));
    }

    let origin_m = req.origin_m.unwrap_or([0.0, 0.0, 0.0]);
    for v in origin_m {
        if !v.is_finite() || v.abs() > MAX_COORD_M {
            return Err((StatusCode::BAD_REQUEST, format!("origin_m coordinate {v} out of range +/-{MAX_COORD_M}")));
        }
    }
    let yaw_deg = req.yaw_deg.unwrap_or(0.0);
    if !yaw_deg.is_finite() || yaw_deg.abs() > 360.0 {
        return Err((StatusCode::BAD_REQUEST, "yaw_deg must be finite in [-360, 360]".to_string()));
    }
    let registration = Transform3D::from_yaw_deg_m(origin_m, yaw_deg, false)
        .map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid registration transform: {e}")))?;

    let mut samples = Vec::with_capacity(req.samples.len());
    for (idx, s) in req.samples.iter().enumerate() {
        for v in s.position_m {
            if !v.is_finite() || v.abs() > MAX_COORD_M {
                return Err((StatusCode::BAD_REQUEST, format!("sample[{idx}] coordinate {v} out of range +/-{MAX_COORD_M}")));
            }
        }
        samples.push(PointCloudSample { position_m: s.position_m, intensity: s.intensity, classification: s.classification });
    }

    let mut w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    if cat.point_clouds.len() >= MAX_TOTAL_POINT_CLOUD_RECORDS || w.point_clouds.len() >= MAX_STUDIO_POINT_CLOUDS {
        return Err((StatusCode::BAD_REQUEST, format!("maximum point cloud scan limit ({MAX_STUDIO_POINT_CLOUDS}) reached")));
    }

    let scan_id = allocate_phase23_id(&w)?;
    let spec = PointCloudScanSpec {
        id: scan_id,
        name: name.clone(),
        format,
        source_path: source_path.clone(),
        registration,
        voxel_size_m: req.voxel_size_m,
        samples,
    };

    let voxel_summary = spec.build_voxel_index().map_err(|e| (StatusCode::BAD_REQUEST, format!("point cloud validation failed: {e}")))?;

    w.add_point_cloud_scan(spec.clone());
    let dev_report = match w.analyze_scan_deviations(scan_id, tolerance_m) {
        Ok(r) => r,
        Err(e) => {
            w.point_clouds.retain(|p| p.id != scan_id);
            return Err((StatusCode::BAD_REQUEST, format!("scan deviation analysis failed: {e}")));
        }
    };
    let (p95_opt, matched_points) = compute_scan_p95_mm(&w, &spec, tolerance_m);
    let usibd_loa = classify_usibd_loa(p95_opt.unwrap_or(f64::INFINITY)).to_string();

    let record = StudioPointCloudRecord { id: scan_id };
    cat.point_clouds.insert(scan_id, record.clone());
    hist.push_undo(StudioCommand::PointCloudCreated { record, spec });
    let scan_count = w.point_clouds.len();

    Ok(RegisterPointCloudResponse {
        scan_id,
        name,
        format: format!("{format:?}"),
        source_path,
        voxel_size_m: round4(voxel_summary.voxel_size_m),
        total_points: voxel_summary.total_points,
        matched_points,
        occupied_voxels: voxel_summary.occupied_voxels,
        max_points_per_voxel: voxel_summary.max_points_per_voxel,
        world_min_m: voxel_summary.world_min_m.map(round4),
        world_max_m: voxel_summary.world_max_m.map(round4),
        p95_deviation_mm: p95_opt.filter(|v| v.is_finite()).map(round3),
        usibd_loa,
        all_within_tolerance: dev_report.all_within_tolerance,
        scan_count,
    })
}

pub(crate) fn get_studio_scan_deviations_inner(
    state: &StudioState,
    q: ScanDeviationQuery,
) -> Result<(ScanDeviationApiResponse, String, String), (StatusCode, String)> {
    let tolerance_m = q.tolerance_m.unwrap_or(DEFAULT_SCAN_TOLERANCE_M);
    if !tolerance_m.is_finite() || tolerance_m <= 0.0 || tolerance_m > 10.0 {
        return Err((StatusCode::BAD_REQUEST, "tolerance_m must be finite in (0.0, 10.0]".to_string()));
    }
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let scan = match q.scan_id {
        Some(id) => {
            w.point_clouds.iter().find(|p| p.id == id).ok_or_else(|| (StatusCode::NOT_FOUND, format!("point cloud scan {id} not found")))?
        }
        None => w.point_clouds.first().ok_or_else(|| (StatusCode::NOT_FOUND, "no point cloud scans registered".to_string()))?,
    };
    let report = w
        .analyze_scan_deviations(scan.id, tolerance_m)
        .map_err(|e| (StatusCode::BAD_REQUEST, format!("scan deviation analysis failed: {e}")))?;
    let (p95_opt, matched_points) = compute_scan_p95_mm(&w, scan, tolerance_m);
    let usibd_loa = classify_usibd_loa(p95_opt.unwrap_or(f64::INFINITY)).to_string();
    let csv = report.to_csv();
    let md = report.to_markdown();

    let rows = report
        .rows
        .into_iter()
        .map(|r| ScanDeviationRowDto {
            element_id: r.element_id,
            category: format!("{:?}", r.category),
            sample_count: r.sample_count,
            mean_deviation_mm: round3(r.mean_deviation_m * 1_000.0),
            rms_deviation_mm: round3(r.rms_deviation_m * 1_000.0),
            max_deviation_mm: round3(r.max_deviation_m * 1_000.0),
            out_of_tolerance_count: r.out_of_tolerance_count,
            within_tolerance: r.within_tolerance,
        })
        .collect();

    let dto = ScanDeviationApiResponse {
        scan_id: report.scan_id,
        scan_name: report.scan_name,
        tolerance_m: round4(report.tolerance_m),
        total_points: report.voxel_summary.total_points,
        matched_points,
        occupied_voxels: report.voxel_summary.occupied_voxels,
        unmatched_points: report.unmatched_points,
        total_out_of_tolerance_points: report.total_out_of_tolerance_points,
        all_within_tolerance: report.all_within_tolerance,
        p95_deviation_mm: p95_opt.filter(|v| v.is_finite()).map(round3),
        usibd_loa,
        rows,
    };
    Ok((dto, csv, md))
}

pub(crate) fn create_studio_fabrication_spool_inner(
    state: &StudioState,
    actor: &str,
    req: CreateFabricationSpoolRequest,
) -> Result<CreateFabricationSpoolResponse, (StatusCode, String)> {
    let discipline = parse_fabrication_discipline(&req.discipline)?;
    ensure_workset_not_locked_by_other(state, actor, workset_for_fabrication_discipline(discipline))?;

    let spool_code = validate_clean_str("spool_code", &req.spool_code, MAX_CODE_LEN)?;
    let name = validate_clean_str("name", &req.name, MAX_NAME_LEN)?;
    let material_grade = validate_clean_str("material_grade", &req.material_grade, MAX_NAME_LEN)?;
    let status = parse_fabrication_status(req.status.as_deref())?;

    if !req.unit_weight_kg_per_m.is_finite() || req.unit_weight_kg_per_m <= 0.0 || req.unit_weight_kg_per_m > 10_000.0 {
        return Err((StatusCode::BAD_REQUEST, "unit_weight_kg_per_m must be finite in (0.0, 10000.0]".to_string()));
    }
    if req.member_element_ids.is_empty() || req.member_element_ids.len() > MAX_MEMBERS_PER_REQUEST {
        return Err((StatusCode::BAD_REQUEST, format!("member_element_ids count must be in 1..={MAX_MEMBERS_PER_REQUEST}")));
    }
    let mut seen_members = BTreeSet::new();
    for &mid in &req.member_element_ids {
        if mid == 0 || !seen_members.insert(mid) {
            return Err((StatusCode::BAD_REQUEST, format!("invalid or duplicate member_element_id {mid}")));
        }
    }

    let mut w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    if cat.fabrication_spools.len() >= MAX_TOTAL_FABRICATION_SPOOL_RECORDS || w.fabrication_spools.len() >= MAX_STUDIO_FABRICATION_SPOOLS {
        return Err((StatusCode::BAD_REQUEST, format!("maximum fabrication spool limit ({MAX_STUDIO_FABRICATION_SPOOLS}) reached")));
    }
    if w.fabrication_spools.iter().any(|sp| sp.spool_code.eq_ignore_ascii_case(&spool_code)) {
        return Err((StatusCode::CONFLICT, format!("duplicate spool_code '{spool_code}'")));
    }

    let valid_elems: BTreeSet<u32> = w.elements.iter().map(|e| e.id).collect();
    for &mid in &req.member_element_ids {
        if !valid_elems.contains(&mid) {
            return Err((StatusCode::BAD_REQUEST, format!("member_element_id {mid} not found in model")));
        }
    }

    let spool_id = allocate_phase23_id(&w)?;
    let spec = FabricationSpoolSpec {
        id: spool_id,
        spool_code: spool_code.clone(),
        name: name.clone(),
        discipline,
        status,
        material_grade,
        member_element_ids: req.member_element_ids,
        shop_weld_count: req.shop_weld_count,
        field_weld_count: req.field_weld_count,
        unit_weight_kg_per_m: req.unit_weight_kg_per_m,
    };

    w.add_fabrication_spool(spec.clone());
    let cut_list = match w.generate_fabrication_cut_list(spool_id) {
        Ok(cl) => cl,
        Err(e) => {
            w.fabrication_spools.retain(|sp| sp.id != spool_id);
            return Err((StatusCode::BAD_REQUEST, format!("fabrication spool validation failed: {e}")));
        }
    };

    let record = StudioFabricationSpoolRecord { id: spool_id };
    cat.fabrication_spools.insert(spool_id, record.clone());
    hist.push_undo(StudioCommand::FabricationSpoolCreated { record, spec });
    let spool_count = w.fabrication_spools.len();

    Ok(CreateFabricationSpoolResponse {
        spool_id,
        spool_code,
        name,
        discipline: format!("{discipline:?}"),
        status: format!("{status:?}"),
        piece_count: cut_list.pieces.len(),
        total_length_m: round3(cut_list.total_length_m),
        total_mass_kg: round3(cut_list.total_mass_kg),
        shop_weld_count: cut_list.shop_weld_count,
        field_weld_count: cut_list.field_weld_count,
        spool_count,
    })
}

pub(crate) fn get_studio_fabrication_schedule_inner(
    state: &StudioState,
) -> Result<(FabricationScheduleResponse, String, String), (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let report = w
        .evaluate_all_fabrication_cut_lists()
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("fabrication cut list evaluation failed: {e}")))?;
    let csv = report.to_csv();
    let md = report.to_markdown();

    let spools: Vec<FabricationSpoolDto> = report
        .spools
        .into_iter()
        .map(|sp| FabricationSpoolDto {
            spool_id: sp.spool_id,
            spool_code: sp.spool_code,
            name: sp.name,
            discipline: format!("{:?}", sp.discipline),
            status: format!("{:?}", sp.status),
            material_grade: sp.material_grade,
            pieces: sp
                .pieces
                .into_iter()
                .map(|p| CutListPieceDto {
                    element_id: p.element_id,
                    category: format!("{:?}", p.category),
                    cut_length_m: round4(p.cut_length_m),
                    section_width_m: round4(p.section_width_m),
                    section_depth_m: round4(p.section_depth_m),
                    piece_mass_kg: round3(p.piece_mass_kg),
                })
                .collect(),
            total_length_m: round3(sp.total_length_m),
            total_mass_kg: round3(sp.total_mass_kg),
            shop_weld_count: sp.shop_weld_count,
            field_weld_count: sp.field_weld_count,
        })
        .collect();

    let dto = FabricationScheduleResponse {
        spool_count: spools.len(),
        total_pieces: report.total_pieces,
        total_length_m: round3(report.total_length_m),
        total_mass_kg: round3(report.total_mass_kg),
        total_shop_welds: report.total_shop_welds,
        total_field_welds: report.total_field_welds,
        spools,
    };
    Ok((dto, csv, md))
}

pub(crate) fn get_studio_renovation_delta_inner(
    state: &StudioState,
    phase_id: Option<u32>,
) -> Result<(RenovationDeltaApiResponse, String, String), (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let target_phase_id = match phase_id {
        Some(id) => id,
        None => w.phases.last().map(|p| p.id).ok_or_else(|| (StatusCode::NOT_FOUND, "no project phases defined".to_string()))?,
    };
    let report = w
        .evaluate_phased_renovation_delta(target_phase_id)
        .map_err(|e| (StatusCode::BAD_REQUEST, format!("renovation delta evaluation failed: {e}")))?;
    let csv = report.to_csv();
    let md = report.to_markdown();

    let rows = report
        .rows
        .into_iter()
        .map(|r| RenovationCategoryDeltaDto {
            category: r.category,
            existing_count: r.existing_count,
            new_count: r.new_count,
            demolished_count: r.demolished_count,
            temporary_count: r.temporary_count,
            net_count_delta: r.net_count_delta,
            new_volume_m3: round3(r.new_volume_m3),
            demolished_volume_m3: round3(r.demolished_volume_m3),
            net_volume_delta_m3: round3(r.net_volume_delta_m3),
        })
        .collect();

    let dto = RenovationDeltaApiResponse {
        target_phase_id: report.target_phase_id,
        target_phase_name: report.target_phase_name,
        total_existing: report.total_existing,
        total_new: report.total_new,
        total_demolished: report.total_demolished,
        total_temporary: report.total_temporary,
        total_net_count_delta: report.total_net_count_delta,
        total_net_volume_delta_m3: round3(report.total_net_volume_delta_m3),
        rows,
    };
    Ok((dto, csv, md))
}

pub(crate) fn create_studio_coordination_view_inner(
    state: &StudioState,
    actor: &str,
    req: CreateCoordinationViewRequest,
) -> Result<CreateCoordinationViewResponse, (StatusCode, String)> {
    ensure_workset_not_locked_by_other(state, actor, "Architecture")?;

    let name = validate_clean_str("name", &req.name, MAX_NAME_LEN)?;
    let clearance_tolerance_m = req.clearance_tolerance_m.unwrap_or(0.05);
    if !clearance_tolerance_m.is_finite() || !(0.0..=2.0).contains(&clearance_tolerance_m) {
        return Err((StatusCode::BAD_REQUEST, "clearance_tolerance_m must be finite in [0.0, 2.0]".to_string()));
    }
    if req.discipline_categories.is_empty() || req.discipline_categories.len() > MAX_COORD_CATEGORIES_PER_REQUEST {
        return Err((StatusCode::BAD_REQUEST, format!("discipline_categories count must be in 1..={MAX_COORD_CATEGORIES_PER_REQUEST}")));
    }
    let mut discipline_categories = Vec::with_capacity(req.discipline_categories.len());
    let mut seen_cats = BTreeSet::new();
    for raw_cat in &req.discipline_categories {
        let cat_id = parse_coord_category(raw_cat)?;
        if seen_cats.insert(cat_id.as_i64()) {
            discipline_categories.push(cat_id);
        }
    }

    let mut w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    if cat.coordination_views.len() >= MAX_TOTAL_COORDINATION_VIEW_RECORDS || w.coordination_views.len() >= MAX_STUDIO_COORDINATION_VIEWS {
        return Err((StatusCode::BAD_REQUEST, format!("maximum coordination view limit ({MAX_STUDIO_COORDINATION_VIEWS}) reached")));
    }

    let view_id = match req.view_id {
        Some(vid) => {
            if !w.views.iter().any(|v| v.id == vid) {
                return Err((StatusCode::BAD_REQUEST, format!("view_id {vid} not found in model")));
            }
            vid
        }
        None => w.views.first().map(|v| v.id).ok_or_else(|| (StatusCode::BAD_REQUEST, "no views available in model".to_string()))?,
    };
    if let Some(pid) = req.phase_id
        && !w.phases.iter().any(|p| p.id == pid)
    {
        return Err((StatusCode::BAD_REQUEST, format!("phase_id {pid} not found in model")));
    }

    let coord_view_id = allocate_phase23_id(&w)?;
    let spec = CoordinationViewSpec {
        id: coord_view_id,
        name: name.clone(),
        view_id,
        phase_id: req.phase_id,
        clearance_tolerance_m,
        discipline_categories,
    };

    w.add_coordination_view(spec.clone());
    let eval = match w.evaluate_coordination_view(coord_view_id) {
        Ok(r) => r,
        Err(e) => {
            w.coordination_views.retain(|c| c.id != coord_view_id);
            return Err((StatusCode::BAD_REQUEST, format!("coordination view evaluation failed: {e}")));
        }
    };

    let record = StudioCoordinationViewRecord { id: coord_view_id };
    cat.coordination_views.insert(coord_view_id, record.clone());
    hist.push_undo(StudioCommand::CoordinationViewCreated { record, spec });
    let coord_view_count = w.coordination_views.len();

    Ok(CreateCoordinationViewResponse {
        coord_view_id,
        name,
        view_id,
        checked_elements: eval.checked_elements,
        clearance_tolerance_m: round4(eval.clearance_tolerance_m),
        clash_count: eval.findings.len(),
        clash_free: eval.clash_free,
        coord_view_count,
    })
}

pub(crate) fn get_studio_coordination_view_inner(
    state: &StudioState,
    coord_view_id: Option<u32>,
) -> Result<(CoordinationViewApiResponse, String), (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let cv_id = match coord_view_id {
        Some(id) => id,
        None => w
            .coordination_views
            .first()
            .map(|c| c.id)
            .ok_or_else(|| (StatusCode::NOT_FOUND, "no coordination views defined".to_string()))?,
    };
    let report =
        w.evaluate_coordination_view(cv_id).map_err(|e| (StatusCode::NOT_FOUND, format!("coordination view evaluation failed: {e}")))?;
    let md = report.to_markdown();
    let findings = report
        .findings
        .into_iter()
        .map(|f| CoordinationClashDto {
            element_a: f.element_a,
            category_a: format!("{:?}", f.category_a),
            element_b: f.element_b,
            category_b: format!("{:?}", f.category_b),
            overlap_volume_m3: round4(f.overlap_volume_m3),
            centroid_m: f.centroid_m.map(round4),
        })
        .collect();
    let dto = CoordinationViewApiResponse {
        coord_view_id: report.coord_view_id,
        name: report.name,
        view_id: report.view_id,
        checked_elements: report.checked_elements,
        clearance_tolerance_m: round4(report.clearance_tolerance_m),
        clash_free: report.clash_free,
        findings,
    };
    Ok((dto, md))
}

// =========================================================================
// Axum HTTP Route Handlers
// =========================================================================

pub(crate) async fn register_studio_point_cloud(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<RegisterPointCloudRequest>,
) -> Result<(StatusCode, Json<RegisterPointCloudResponse>), (StatusCode, String)> {
    let auth = require_studio_role(&state, &headers, Role::Editor)?;
    let resp = register_studio_point_cloud_inner(&state, &auth.user, req)?;
    Ok((StatusCode::CREATED, Json(resp)))
}

pub(crate) async fn get_studio_scan_deviations(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Query(q): Query<ScanDeviationQuery>,
) -> Result<Response, (StatusCode, String)> {
    let _auth = require_studio_role(&state, &headers, Role::Viewer)?;
    let fmt = q.format.as_deref().map(str::trim).map(str::to_ascii_lowercase);
    let (dto, csv, md) = get_studio_scan_deviations_inner(&state, q)?;
    match fmt.as_deref() {
        Some("csv") => Ok(([(header::CONTENT_TYPE, "text/csv; charset=utf-8")], csv).into_response()),
        Some("md") | Some("markdown") => Ok(([(header::CONTENT_TYPE, "text/markdown; charset=utf-8")], md).into_response()),
        None | Some("") | Some("json") => Ok(Json(dto).into_response()),
        Some(other) => Err((StatusCode::BAD_REQUEST, format!("unsupported format '{other}' (use json, csv, or md)"))),
    }
}

pub(crate) async fn create_studio_fabrication_spool(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateFabricationSpoolRequest>,
) -> Result<(StatusCode, Json<CreateFabricationSpoolResponse>), (StatusCode, String)> {
    let auth = require_studio_role(&state, &headers, Role::Editor)?;
    let resp = create_studio_fabrication_spool_inner(&state, &auth.user, req)?;
    Ok((StatusCode::CREATED, Json(resp)))
}

pub(crate) async fn get_studio_fabrication_schedule(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Query(q): Query<ScheduleFormatQuery>,
) -> Result<Response, (StatusCode, String)> {
    let _auth = require_studio_role(&state, &headers, Role::Viewer)?;
    let fmt = q.format.as_deref().map(str::trim).map(str::to_ascii_lowercase);
    let (dto, csv, md) = get_studio_fabrication_schedule_inner(&state)?;
    match fmt.as_deref() {
        Some("csv") => Ok(([(header::CONTENT_TYPE, "text/csv; charset=utf-8")], csv).into_response()),
        Some("md") | Some("markdown") => Ok(([(header::CONTENT_TYPE, "text/markdown; charset=utf-8")], md).into_response()),
        None | Some("") | Some("json") => Ok(Json(dto).into_response()),
        Some(other) => Err((StatusCode::BAD_REQUEST, format!("unsupported format '{other}' (use json, csv, or md)"))),
    }
}

pub(crate) async fn get_studio_renovation_delta(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Query(q): Query<RenovationDeltaQuery>,
) -> Result<Response, (StatusCode, String)> {
    let _auth = require_studio_role(&state, &headers, Role::Viewer)?;
    let fmt = q.format.as_deref().map(str::trim).map(str::to_ascii_lowercase);
    let (dto, csv, md) = get_studio_renovation_delta_inner(&state, q.phase_id)?;
    match fmt.as_deref() {
        Some("csv") => Ok(([(header::CONTENT_TYPE, "text/csv; charset=utf-8")], csv).into_response()),
        Some("md") | Some("markdown") => Ok(([(header::CONTENT_TYPE, "text/markdown; charset=utf-8")], md).into_response()),
        None | Some("") | Some("json") => Ok(Json(dto).into_response()),
        Some(other) => Err((StatusCode::BAD_REQUEST, format!("unsupported format '{other}' (use json, csv, or md)"))),
    }
}

pub(crate) async fn create_studio_coordination_view(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateCoordinationViewRequest>,
) -> Result<(StatusCode, Json<CreateCoordinationViewResponse>), (StatusCode, String)> {
    let auth = require_studio_role(&state, &headers, Role::Editor)?;
    let resp = create_studio_coordination_view_inner(&state, &auth.user, req)?;
    Ok((StatusCode::CREATED, Json(resp)))
}

pub(crate) async fn get_studio_coordination_views(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Query(q): Query<CoordinationViewQuery>,
) -> Result<Response, (StatusCode, String)> {
    let _auth = require_studio_role(&state, &headers, Role::Viewer)?;
    let fmt = q.format.as_deref().map(str::trim).map(str::to_ascii_lowercase);
    let (dto, md) = get_studio_coordination_view_inner(&state, q.coord_view_id)?;
    match fmt.as_deref() {
        Some("md") | Some("markdown") => Ok(([(header::CONTENT_TYPE, "text/markdown; charset=utf-8")], md).into_response()),
        None | Some("") | Some("json") => Ok(Json(dto).into_response()),
        Some(other) => Err((StatusCode::BAD_REQUEST, format!("unsupported format '{other}' (use json or md)"))),
    }
}
