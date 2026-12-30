//! Phase 7: Native Rotated-Instance Yaw Ingestion (OBB/SAT) and Spatial-Chunked
//! Large-Model LOD Streaming (`GET /api/studio/scene/chunks`).

use std::collections::{BTreeMap, HashMap};
use std::f64::consts::{PI, TAU};

use axum::Json;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use revcraft_cloud_workshare::Role;
use revcraft_rvt_writer::RvtWriter;
use serde::{Deserialize, Serialize};

use crate::phase5::{StudioCatalog, resolve_element_display_meta};
use crate::{SceneElementDto, StudioState, category_color_hex, ft_to_m, is_3d_model_category, require_studio_role, validate_coord};

pub const MAX_YAW_DEG: f64 = 360.0;
pub const DEFAULT_CHUNK_LIMIT: usize = 500;
pub const MAX_CHUNK_LIMIT: usize = 2000;
pub const LOD_HIGH_THRESHOLD: usize = 300;
pub const LOD_MEDIUM_THRESHOLD: usize = 1200;
pub const INSTANCING_RECOMMENDED_THRESHOLD: usize = 64;
const LOD_HIGH_DIST_SQ_M2: f64 = 35.0 * 35.0;
const LOD_MEDIUM_DIST_SQ_M2: f64 = 90.0 * 90.0;

/// Normalizes a finite angle in radians into `(-PI, PI]`.
pub(crate) fn normalize_yaw_rad(rad: f64) -> f64 {
    if !rad.is_finite() {
        return 0.0;
    }
    let mut wrapped = rad.rem_euclid(TAU);
    if wrapped > PI {
        wrapped -= TAU;
    }
    if wrapped.abs() < 1e-12 { 0.0 } else { wrapped }
}

/// Validates a user-supplied yaw angle in degrees (`[-360, 360]`) and returns normalized radians.
pub(crate) fn validate_yaw_deg(yaw_deg: f64) -> Result<f64, (StatusCode, String)> {
    if !yaw_deg.is_finite() || !(-MAX_YAW_DEG..=MAX_YAW_DEG).contains(&yaw_deg) {
        return Err((StatusCode::BAD_REQUEST, format!("yaw_deg must be finite within [-{MAX_YAW_DEG}, {MAX_YAW_DEG}]")));
    }
    Ok(normalize_yaw_rad(yaw_deg.to_radians()))
}

/// Precomputes a lookup map of native Z-axis yaw (radians) from `RvtWriter::placed_family_geometries`
/// so callers iterating over all elements resolve yaw in `O(1)` per element instead of `O(N * M)`.
pub(crate) fn build_native_yaw_map(writer: &RvtWriter) -> HashMap<u32, f64> {
    let mut map = HashMap::with_capacity(writer.placed_family_geometries.len() + writer.element_transforms.len());
    for trf in &writer.element_transforms {
        if trf.yaw_rad.is_finite() && trf.yaw_rad.abs() > 1e-9 {
            map.insert(trf.element_id, normalize_yaw_rad(trf.yaw_rad));
        }
    }
    for placed in &writer.placed_family_geometries {
        let bx = placed.transform.axes[0];
        if bx[0].is_finite() && bx[1].is_finite() && (bx[0] != 0.0 || bx[1] != 0.0) {
            map.entry(placed.id).or_insert_with(|| normalize_yaw_rad(bx[1].atan2(bx[0])));
        }
    }
    map
}

/// Resolves an element's Z-axis yaw in radians using a precomputed native yaw map,
/// preferring explicit Studio metadata overrides.
pub(crate) fn resolve_element_yaw_rad_with_map(native_yaws: &HashMap<u32, f64>, catalog: &StudioCatalog, element_id: u32) -> f64 {
    if let Some(yaw) = catalog.element_meta.get(&element_id).and_then(|m| m.yaw_rad) {
        return normalize_yaw_rad(yaw);
    }
    native_yaws.get(&element_id).copied().unwrap_or(0.0)
}

/// Resolves an element's Z-axis yaw in radians, preferring explicit Studio metadata overrides
/// and falling back to native `RvtWriter::placed_family_geometries` 3D placement transforms.
pub(crate) fn resolve_element_yaw_rad(writer: &RvtWriter, catalog: &StudioCatalog, element_id: u32) -> f64 {
    if let Some(yaw) = catalog.element_meta.get(&element_id).and_then(|m| m.yaw_rad) {
        return normalize_yaw_rad(yaw);
    }
    if let Some(trf) = writer.element_transforms.iter().find(|r| r.element_id == element_id)
        && trf.yaw_rad.is_finite()
        && trf.yaw_rad.abs() > 1e-9
    {
        return normalize_yaw_rad(trf.yaw_rad);
    }
    if let Some(placed) = writer.placed_family_geometries.iter().find(|p| p.id == element_id) {
        let bx = placed.transform.axes[0];
        if bx[0].is_finite() && bx[1].is_finite() && (bx[0] != 0.0 || bx[1] != 0.0) {
            return normalize_yaw_rad(bx[1].atan2(bx[0]));
        }
    }
    0.0
}

/// Computes the exact conservative world-space AABB enclosing a Z-rotated OBB built from
/// `[min_m, max_m]` and `yaw_rad`. Used for sweep-and-prune and broad-phase rejection so
/// rotated instances never suffer missed clashes.
pub(crate) fn obb_world_aabb(min_m: [f64; 3], max_m: [f64; 3], yaw_rad: f64) -> ([f64; 3], [f64; 3]) {
    let yaw = normalize_yaw_rad(yaw_rad);
    if yaw.abs() < 1e-12 {
        return (min_m, max_m);
    }
    let cx = (min_m[0] + max_m[0]) * 0.5;
    let cy = (min_m[1] + max_m[1]) * 0.5;
    let hx = ((max_m[0] - min_m[0]) * 0.5).abs();
    let hy = ((max_m[1] - min_m[1]) * 0.5).abs();
    let (s, c) = yaw.sin_cos();
    let rx = hx * c.abs() + hy * s.abs();
    let ry = hx * s.abs() + hy * c.abs();
    ([cx - rx, cy - ry, min_m[2]], [cx + rx, cy + ry, max_m[2]])
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioLodSummary {
    pub total_elements: usize,
    pub high_count: usize,
    pub medium_count: usize,
    pub low_count: usize,
    pub recommended_tier: String,
    pub instancing_recommended: bool,
}

#[derive(Debug, Deserialize)]
pub struct StudioSceneChunkQuery {
    pub offset: Option<usize>,
    pub limit: Option<usize>,
    pub lod: Option<String>,
    pub cam_x_m: Option<f64>,
    pub cam_y_m: Option<f64>,
    pub cam_z_m: Option<f64>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct StudioSceneChunkResponse {
    pub project_name: String,
    pub revit_release: u32,
    pub total_elements: usize,
    pub offset: usize,
    pub limit: usize,
    pub has_more: bool,
    pub next_offset: Option<usize>,
    pub lod_tier: String,
    pub point_cloud_stride: usize,
    pub elements: Vec<SceneElementDto>,
    pub lod_summary: StudioLodSummary,
}

fn validate_chunk_limit(raw: Option<usize>) -> Result<usize, (StatusCode, String)> {
    let limit = raw.unwrap_or(DEFAULT_CHUNK_LIMIT);
    if limit == 0 || limit > MAX_CHUNK_LIMIT {
        return Err((StatusCode::BAD_REQUEST, format!("limit must be within 1..={MAX_CHUNK_LIMIT}")));
    }
    Ok(limit)
}

fn validate_lod_mode(raw: Option<&str>) -> Result<&'static str, (StatusCode, String)> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok("auto"),
        Some(s) if s.eq_ignore_ascii_case("auto") => Ok("auto"),
        Some(s) if s.eq_ignore_ascii_case("high") => Ok("high"),
        Some(s) if s.eq_ignore_ascii_case("medium") => Ok("medium"),
        Some(s) if s.eq_ignore_ascii_case("low") => Ok("low"),
        Some(other) => Err((StatusCode::BAD_REQUEST, format!("unsupported lod '{other}' (expected auto|high|medium|low)"))),
    }
}

fn recommended_lod_tier_for_count(total_elements: usize) -> &'static str {
    if total_elements > LOD_MEDIUM_THRESHOLD {
        "low"
    } else if total_elements > LOD_HIGH_THRESHOLD {
        "medium"
    } else {
        "high"
    }
}

fn point_cloud_stride_for_tier(tier: &str) -> usize {
    match tier {
        "low" => 4,
        "medium" => 2,
        _ => 1,
    }
}

pub(crate) async fn get_studio_scene_chunks(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Query(q): Query<StudioSceneChunkQuery>,
) -> Result<Json<StudioSceneChunkResponse>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let offset = q.offset.unwrap_or(0);
    let limit = validate_chunk_limit(q.limit)?;
    let lod_mode = validate_lod_mode(q.lod.as_deref())?;

    let camera = match (q.cam_x_m, q.cam_y_m, q.cam_z_m) {
        (None, None, None) => None,
        (Some(cx), Some(cy), Some(cz)) => {
            validate_coord("cam_x_m", cx)?;
            validate_coord("cam_y_m", cy)?;
            validate_coord("cam_z_m", cz)?;
            Some([cx, cy, cz])
        }
        _ => {
            return Err((
                StatusCode::BAD_REQUEST,
                "cam_x_m, cam_y_m, and cam_z_m must all be provided together when specifying camera coordinates".to_string(),
            ));
        }
    };

    // Snapshot minimal Copy sort keys under read lock, then offload sorting & LOD bucketing to spawn_blocking.
    let (project_name, revit_release, mut sort_keys) = {
        let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
        let keys: Vec<(u32, f64)> = w
            .elements
            .iter()
            .filter(|e| e.placed && is_3d_model_category(e.category))
            .map(|e| {
                let dist_sq = if let Some(cam) = camera {
                    let cx = (ft_to_m(e.bbox.min[0]) + ft_to_m(e.bbox.max[0])) * 0.5 - cam[0];
                    let cy = (ft_to_m(e.bbox.min[1]) + ft_to_m(e.bbox.max[1])) * 0.5 - cam[1];
                    let cz = (ft_to_m(e.bbox.min[2]) + ft_to_m(e.bbox.max[2])) * 0.5 - cam[2];
                    cx * cx + cy * cy + cz * cz
                } else {
                    0.0
                };
                (e.id, dist_sq)
            })
            .collect();
        (w.info.last_save_path.clone(), w.info.release, keys)
    };

    let has_camera = camera.is_some();
    let (selected_ids, total_elements, effective_tier, lod_summary, has_more, next_offset) = tokio::task::spawn_blocking(move || {
        if has_camera {
            sort_keys.sort_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
        } else {
            sort_keys.sort_by_key(|(id, _)| *id);
        }
        let total_elements = sort_keys.len();
        let recommended_tier = recommended_lod_tier_for_count(total_elements);
        let effective_tier = if lod_mode == "auto" { recommended_tier } else { lod_mode };

        let (mut high_count, mut medium_count, mut low_count) = (0usize, 0usize, 0usize);
        if has_camera {
            for &(_, d2) in &sort_keys {
                if d2 <= LOD_HIGH_DIST_SQ_M2 {
                    high_count += 1;
                } else if d2 <= LOD_MEDIUM_DIST_SQ_M2 {
                    medium_count += 1;
                } else {
                    low_count += 1;
                }
            }
        } else {
            match effective_tier {
                "high" => high_count = total_elements,
                "medium" => medium_count = total_elements,
                _ => low_count = total_elements,
            }
        }

        let start = offset.min(total_elements);
        let end = start.saturating_add(limit).min(total_elements);
        let has_more = end < total_elements;
        let next_offset = if has_more { Some(end) } else { None };
        let selected_ids: Vec<u32> = sort_keys[start..end].iter().map(|(id, _)| *id).collect();
        let lod_summary = StudioLodSummary {
            total_elements,
            high_count,
            medium_count,
            low_count,
            recommended_tier: recommended_tier.to_string(),
            instancing_recommended: total_elements >= INSTANCING_RECOMMENDED_THRESHOLD,
        };
        (selected_ids, total_elements, effective_tier, lod_summary, has_more, next_offset)
    })
    .await
    .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "scene chunk sort task failed".to_string()))?;

    // Materialize SceneElementDto only for the selected slice [start..end].
    let elements = if selected_ids.is_empty() {
        Vec::new()
    } else {
        let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
        let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
        let native_yaws = build_native_yaw_map(&w);
        let phase_names: BTreeMap<u32, String> = w.phases.iter().map(|p| (p.id, p.name.clone())).collect();
        let elem_phases: BTreeMap<u32, (Option<String>, Option<String>)> = w
            .element_phases
            .iter()
            .map(|ep| {
                let c = phase_names.get(&ep.created_phase_id).cloned();
                let d = ep.demolished_phase_id.and_then(|did| phase_names.get(&did).cloned());
                (ep.element_id, (c, d))
            })
            .collect();
        let elem_by_id: HashMap<u32, &revcraft_rvt_writer::ElementSpec> =
            w.elements.iter().filter(|e| e.placed && is_3d_model_category(e.category)).map(|e| (e.id, e)).collect();

        selected_ids
            .into_iter()
            .filter_map(|id| {
                let e = elem_by_id.get(&id)?;
                let (pc, pd) = elem_phases.get(&e.id).cloned().unwrap_or((None, None));
                let (mark, type_id, type_name, level_name, comments) = resolve_element_display_meta(&cat, e);
                let min_m = [ft_to_m(e.bbox.min[0]), ft_to_m(e.bbox.min[1]), ft_to_m(e.bbox.min[2])];
                let max_m = [ft_to_m(e.bbox.max[0]), ft_to_m(e.bbox.max[1]), ft_to_m(e.bbox.max[2])];
                let yaw_rad = resolve_element_yaw_rad_with_map(&native_yaws, &cat, e.id);
                let crate::ResolvedElementShape { slope_deg, arc_sagitta_m, cantilever_m, material_name, mesh_triangles_m } =
                    crate::resolve_element_shape_and_mesh(&w, &cat, e, min_m, max_m, yaw_rad);
                let (group_id, group_name) = cat.group_for_element(e.id);
                Some(SceneElementDto {
                    id: e.id,
                    category: format!("{:?}", e.category),
                    bbox_min_m: min_m,
                    bbox_max_m: max_m,
                    yaw_rad,
                    color_hex: category_color_hex(e.category).to_string(),
                    phase_created: pc,
                    phase_demolished: pd,
                    mark,
                    type_id,
                    type_name,
                    level_name,
                    comments,
                    host_wall_id: cat.element_meta.get(&e.id).and_then(|m| m.host_wall_id),
                    slope_deg,
                    arc_sagitta_m,
                    cantilever_m,
                    material_name,
                    mesh_triangles_m,
                    pinned: cat.pinned_elements.contains(&e.id),
                    hidden: cat.hidden_elements.contains(&e.id),
                    group_id,
                    group_name,
                })
            })
            .collect()
    };

    Ok(Json(StudioSceneChunkResponse {
        project_name,
        revit_release,
        total_elements,
        offset,
        limit,
        has_more,
        next_offset,
        lod_tier: effective_tier.to_string(),
        point_cloud_stride: point_cloud_stride_for_tier(effective_tier),
        elements,
        lod_summary,
    }))
}
