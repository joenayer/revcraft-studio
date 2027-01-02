//! Phase 6: Automated AABB/SAT Clash Detection Engine (with 15-axis OBB/SAT kernel),
//! Deduplicated BCF Clash Pin Sync, and RFC-4180 CSV + Pure-Rust PDF 1.4 Clash Report Export.

use std::collections::{BTreeMap, BTreeSet};

use axum::Json;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use revcraft_cloud_workshare::Role;
use revcraft_cloud_workshare::phase4::{CoordinationIssue, CreateIssueInput, IssueKind, IssuePriority, IssueStatus};
use revcraft_rvt_writer::{CategoryId, RvtWriter};
use serde::{Deserialize, Serialize};

use crate::phase5::{StudioCatalog, canonical_category_name, default_mark_for_element, escape_csv_text, pdf_escape_ascii};
use crate::phase7::{build_native_yaw_map, obb_world_aabb, resolve_element_yaw_rad_with_map};
use crate::{
    MAX_BCF_DESC_LEN, MAX_BCF_TITLE_LEN, StudioState, build_pin_viewpoint, ft_to_m, is_3d_model_category, map_workshare_error,
    require_studio_role, unix_now_s, workset_for_category,
};

/// Minimum 3D overlap depth (1 mm) required to classify two elements as a Hard clash,
/// preventing false positives from coplanar touching faces (e.g. walls resting on floor slabs).
pub const COPLANAR_EPS_M: f64 = 0.001;
pub const MAX_CLASH_TOLERANCE_M: f64 = 1.0;
pub const MAX_CLASH_RESULTS: usize = 500;
pub const DEFAULT_SYNC_BCF_LIMIT: usize = 50;
pub const MAX_SYNC_BCF_LIMIT: usize = 100;

#[derive(Debug, Clone, Copy)]
pub struct OrientedBox3D {
    pub center: [f64; 3],
    pub half_extents: [f64; 3],
    /// Orthonormal local basis vectors (u, v, w).
    pub axes: [[f64; 3]; 3],
}

impl OrientedBox3D {
    /// Builds an oriented 3D bounding box from an axis-aligned box in meters and an optional Z-axis yaw (radians).
    pub fn from_aabb_m(min_m: [f64; 3], max_m: [f64; 3], yaw_rad: f64) -> Self {
        let center = [(min_m[0] + max_m[0]) * 0.5, (min_m[1] + max_m[1]) * 0.5, (min_m[2] + max_m[2]) * 0.5];
        let half_extents = [
            ((max_m[0] - min_m[0]).abs() * 0.5).max(1e-6),
            ((max_m[1] - min_m[1]).abs() * 0.5).max(1e-6),
            ((max_m[2] - min_m[2]).abs() * 0.5).max(1e-6),
        ];
        let (s, c) = yaw_rad.sin_cos();
        let axes = [[c, s, 0.0], [-s, c, 0.0], [0.0, 0.0, 1.0]];
        Self { center, half_extents, axes }
    }

    fn is_finite(&self) -> bool {
        self.center.iter().all(|v| v.is_finite())
            && self.half_extents.iter().all(|v| v.is_finite() && *v > 0.0)
            && self.axes.iter().all(|ax| ax.iter().all(|v| v.is_finite()))
    }
}

fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn norm3(a: [f64; 3]) -> f64 {
    dot3(a, a).sqrt()
}

fn closest_point_on_obb(obb: &OrientedBox3D, pt: [f64; 3]) -> [f64; 3] {
    let d = [pt[0] - obb.center[0], pt[1] - obb.center[1], pt[2] - obb.center[2]];
    let mut q = obb.center;
    for i in 0..3 {
        let proj = dot3(d, obb.axes[i]).clamp(-obb.half_extents[i], obb.half_extents[i]);
        q[0] += proj * obb.axes[i][0];
        q[1] += proj * obb.axes[i][1];
        q[2] += proj * obb.axes[i][2];
    }
    q
}

/// Computes Euclidean distance between two non-overlapping OBBs via alternating projection
/// (exact in 1 pass for axis-aligned boxes and converges rapidly for rotated boxes).
fn obb_euclidean_distance_m(a: &OrientedBox3D, b: &OrientedBox3D) -> f64 {
    let mut pa = closest_point_on_obb(a, b.center);
    let mut pb = closest_point_on_obb(b, pa);
    for _ in 0..4 {
        let next_pa = closest_point_on_obb(a, pb);
        let next_pb = closest_point_on_obb(b, next_pa);
        pa = next_pa;
        pb = next_pb;
    }
    let dx = pb[0] - pa[0];
    let dy = pb[1] - pa[1];
    let dz = pb[2] - pa[2];
    (dx * dx + dy * dy + dz * dz).sqrt()
}

/// Separating Axis Theorem (SAT) 15-axis OBB intersection & Euclidean clearance test.
///
/// Stack-allocated (zero heap allocations per pair) and fail-closed on non-finite inputs.
/// Returns `Some((metric_m, is_hard))` when the two oriented boxes intersect (`is_hard = true`,
/// `metric_m = minimum penetration depth > COPLANAR_EPS_M`) or come within Euclidean distance
/// `tolerance_m` (`is_hard = false`, `metric_m = Euclidean separating gap <= tolerance_m`).
pub fn obb_sat_test(a: &OrientedBox3D, b: &OrientedBox3D, tolerance_m: f64) -> Option<(f64, bool)> {
    if !a.is_finite() || !b.is_finite() || !tolerance_m.is_finite() || tolerance_m < 0.0 {
        return None;
    }

    let t = [b.center[0] - a.center[0], b.center[1] - a.center[1], b.center[2] - a.center[2]];

    let mut axes = [[0.0f64; 3]; 15];
    let mut axis_count = 0usize;
    for ax in &a.axes {
        axes[axis_count] = *ax;
        axis_count += 1;
    }
    for ax in &b.axes {
        axes[axis_count] = *ax;
        axis_count += 1;
    }
    for ua in &a.axes {
        for ub in &b.axes {
            let cr = cross3(*ua, *ub);
            let len = norm3(cr);
            if len > 1e-6 {
                axes[axis_count] = [cr[0] / len, cr[1] / len, cr[2] / len];
                axis_count += 1;
            }
        }
    }

    let mut min_penetration = f64::INFINITY;
    for axis in &axes[..axis_count] {
        let proj_a = a.half_extents[0] * dot3(a.axes[0], *axis).abs()
            + a.half_extents[1] * dot3(a.axes[1], *axis).abs()
            + a.half_extents[2] * dot3(a.axes[2], *axis).abs();
        let proj_b = b.half_extents[0] * dot3(b.axes[0], *axis).abs()
            + b.half_extents[1] * dot3(b.axes[1], *axis).abs()
            + b.half_extents[2] * dot3(b.axes[2], *axis).abs();
        let dist = dot3(t, *axis).abs();
        let overlap = (proj_a + proj_b) - dist;
        if !overlap.is_finite() || overlap < -tolerance_m {
            return None;
        }
        if overlap < min_penetration {
            min_penetration = overlap;
        }
    }

    if min_penetration > COPLANAR_EPS_M {
        Some((min_penetration, true))
    } else if tolerance_m > 0.0 {
        let euclid_gap = obb_euclidean_distance_m(a, b);
        if euclid_gap.is_finite() && euclid_gap > COPLANAR_EPS_M && euclid_gap <= tolerance_m { Some((euclid_gap, false)) } else { None }
    } else {
        None
    }
}

#[derive(Debug, Default, Deserialize)]
pub struct StudioClashQuery {
    #[serde(default)]
    pub tolerance_m: Option<f64>,
    #[serde(default)]
    pub discipline_a: Option<String>,
    #[serde(default)]
    pub discipline_b: Option<String>,
    #[serde(default)]
    pub include_hosted_openings: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
pub struct SyncClashesBcfRequest {
    #[serde(default)]
    pub tolerance_m: Option<f64>,
    #[serde(default)]
    pub discipline_a: Option<String>,
    #[serde(default)]
    pub discipline_b: Option<String>,
    #[serde(default)]
    pub include_hosted_openings: Option<bool>,
    #[serde(default)]
    pub max_create: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioClashItem {
    pub clash_key: String,
    pub element_a_id: u32,
    pub element_a_mark: String,
    pub element_a_category: String,
    pub element_a_workset: String,
    pub element_b_id: u32,
    pub element_b_mark: String,
    pub element_b_category: String,
    pub element_b_workset: String,
    pub severity: String,
    pub geometry_mode: String,
    pub penetration_m: f64,
    pub overlap_volume_m3: f64,
    pub centroid_m: [f64; 3],
    pub existing_bcf_issue_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioClashReport {
    pub project_name: String,
    pub tolerance_m: f64,
    pub total_clashes: usize,
    pub hard_clashes: usize,
    pub clearance_clashes: usize,
    #[serde(default)]
    pub rotated_obb_clashes: usize,
    pub linked_bcf_count: usize,
    pub truncated: bool,
    pub clashes: Vec<StudioClashItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncClashesBcfResponse {
    pub total_detected: usize,
    pub created_count: usize,
    pub skipped_existing_count: usize,
    pub created_issue_ids: Vec<String>,
    pub report: StudioClashReport,
}

fn validate_tolerance(raw: Option<f64>) -> Result<f64, (StatusCode, String)> {
    let t = raw.unwrap_or(0.0);
    if !t.is_finite() || !(0.0..=MAX_CLASH_TOLERANCE_M).contains(&t) {
        return Err((StatusCode::BAD_REQUEST, format!("tolerance_m must be finite and within 0.0..={MAX_CLASH_TOLERANCE_M}")));
    }
    Ok(t)
}

fn validate_max_create(raw: Option<usize>) -> Result<usize, (StatusCode, String)> {
    match raw {
        None => Ok(DEFAULT_SYNC_BCF_LIMIT),
        Some(n) if (1..=MAX_SYNC_BCF_LIMIT).contains(&n) => Ok(n),
        Some(_) => Err((StatusCode::BAD_REQUEST, format!("max_create must be within 1..={MAX_SYNC_BCF_LIMIT}"))),
    }
}

fn normalize_discipline_filter(raw: Option<&str>) -> Result<Option<&'static str>, (StatusCode, String)> {
    let Some(val) = raw else {
        return Ok(None);
    };
    let trimmed = val.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("all") {
        return Ok(None);
    }
    match trimmed.to_ascii_lowercase().as_str() {
        "architecture" | "arch" => Ok(Some("Architecture")),
        "structure" | "struct" => Ok(Some("Structure")),
        "mep" => Ok(Some("MEP")),
        _ => Err((
            StatusCode::BAD_REQUEST,
            format!("unsupported discipline filter '{trimmed}'; expected All, Architecture, Structure, or MEP"),
        )),
    }
}

fn truncate_utf8_bytes(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_string()
}

fn is_expected_hosted_opening(a: CategoryId, b: CategoryId) -> bool {
    matches!((a, b), (CategoryId::Wall, CategoryId::Door | CategoryId::Window) | (CategoryId::Door | CategoryId::Window, CategoryId::Wall))
}

pub(crate) fn canonical_clash_key(id_a: u32, id_b: u32) -> String {
    let (lo, hi) = if id_a <= id_b { (id_a, id_b) } else { (id_b, id_a) };
    format!("el-{lo}:el-{hi}")
}

fn parse_element_pairs_from_ids(ids: &[String]) -> Vec<String> {
    let mut parsed: Vec<u32> = ids.iter().filter_map(|s| s.trim().strip_prefix("el-").and_then(|num| num.parse::<u32>().ok())).collect();
    parsed.sort_unstable();
    parsed.dedup();
    let mut keys = Vec::new();
    for i in 0..parsed.len() {
        for j in (i + 1)..parsed.len() {
            keys.push(canonical_clash_key(parsed[i], parsed[j]));
        }
    }
    keys
}

fn extract_clash_tag_from_desc(desc: &str) -> Option<String> {
    let start = desc.find("[CLASH:")?;
    let rest = &desc[start + 7..];
    let end = rest.find(']')?;
    let key = rest[..end].trim();
    if key.starts_with("el-") && key.contains(":el-") { Some(key.to_string()) } else { None }
}

fn collect_open_clash_bcf_map<'a>(issues: impl IntoIterator<Item = &'a CoordinationIssue>) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for issue in issues {
        if issue.status == IssueStatus::Closed {
            continue;
        }
        if let Some(tag) = extract_clash_tag_from_desc(&issue.description) {
            map.entry(tag).or_insert_with(|| issue.id.clone());
        }
        if issue.kind == IssueKind::Clash {
            for pair_key in parse_element_pairs_from_ids(&issue.element_ids) {
                map.entry(pair_key).or_insert_with(|| issue.id.clone());
            }
        }
    }
    map
}

#[derive(Clone)]
pub(crate) struct ElementBoxSnapshot {
    id: u32,
    category: CategoryId,
    category_name: &'static str,
    workset: &'static str,
    mark: String,
    min_m: [f64; 3],
    max_m: [f64; 3],
    yaw_rad: f64,
    broad_min_m: [f64; 3],
    broad_max_m: [f64; 3],
}

fn obb_xy_corners(min_m: [f64; 3], max_m: [f64; 3], yaw_rad: f64) -> [[f64; 2]; 4] {
    let cx = (min_m[0] + max_m[0]) * 0.5;
    let cy = (min_m[1] + max_m[1]) * 0.5;
    let hx = ((max_m[0] - min_m[0]) * 0.5).abs();
    let hy = ((max_m[1] - min_m[1]) * 0.5).abs();
    let (s, c) = yaw_rad.sin_cos();
    let ux = [c * hx, s * hx];
    let uy = [-s * hy, c * hy];
    [
        [cx - ux[0] - uy[0], cy - ux[1] - uy[1]],
        [cx + ux[0] - uy[0], cy + ux[1] - uy[1]],
        [cx + ux[0] + uy[0], cy + ux[1] + uy[1]],
        [cx - ux[0] + uy[0], cy - ux[1] + uy[1]],
    ]
}

/// Exact 2D convex-polygon intersection area and centroid of two Z-rotated OBB footprints
/// via Sutherland-Hodgman clipping (max 8 vertices).
fn obb_xy_overlap_area_and_centroid(
    min_a: [f64; 3],
    max_a: [f64; 3],
    yaw_a: f64,
    min_b: [f64; 3],
    max_b: [f64; 3],
    yaw_b: f64,
) -> Option<(f64, [f64; 2])> {
    let mut poly: Vec<[f64; 2]> = obb_xy_corners(min_a, max_a, yaw_a).to_vec();
    let clip = obb_xy_corners(min_b, max_b, yaw_b);
    for edge_idx in 0..4 {
        if poly.is_empty() {
            return None;
        }
        let cp1 = clip[edge_idx];
        let cp2 = clip[(edge_idx + 1) % 4];
        let ex = cp2[0] - cp1[0];
        let ey = cp2[1] - cp1[1];
        let inside = |p: [f64; 2]| ex * (p[1] - cp1[1]) - ey * (p[0] - cp1[0]) >= -1e-12;
        let intersect = |a: [f64; 2], b: [f64; 2]| -> [f64; 2] {
            let dx = b[0] - a[0];
            let dy = b[1] - a[1];
            let denom = ex * dy - ey * dx;
            if denom.abs() < 1e-15 {
                return a;
            }
            let t = ((cp1[0] - a[0]) * ey - (cp1[1] - a[1]) * ex) / -denom;
            let tc = t.clamp(0.0, 1.0);
            [a[0] + tc * dx, a[1] + tc * dy]
        };
        let mut next = Vec::with_capacity(poly.len() + 2);
        let mut s = *poly.last().unwrap();
        for &e in &poly {
            if inside(e) {
                if !inside(s) {
                    next.push(intersect(s, e));
                }
                next.push(e);
            } else if inside(s) {
                next.push(intersect(s, e));
            }
            s = e;
        }
        poly = next;
    }
    if poly.len() < 3 {
        return None;
    }
    let mut area2 = 0.0;
    let mut cx_acc = 0.0;
    let mut cy_acc = 0.0;
    for i in 0..poly.len() {
        let p0 = poly[i];
        let p1 = poly[(i + 1) % poly.len()];
        let cross = p0[0] * p1[1] - p1[0] * p0[1];
        area2 += cross;
        cx_acc += (p0[0] + p1[0]) * cross;
        cy_acc += (p0[1] + p1[1]) * cross;
    }
    let area = area2.abs() * 0.5;
    if area <= 1e-12 {
        return None;
    }
    let inv = 1.0 / (3.0 * area2);
    Some((area, [cx_acc * inv, cy_acc * inv]))
}

/// Snapshot placed physical 3D elements for clash detection only (spatial Rooms excluded).
fn snapshot_3d_elements(writer: &RvtWriter, catalog: &StudioCatalog) -> (String, Vec<ElementBoxSnapshot>) {
    let mut out = Vec::with_capacity(writer.elements.len());
    let native_yaws = build_native_yaw_map(writer);
    for el in &writer.elements {
        if !el.placed || !is_3d_model_category(el.category) || el.category == CategoryId::Room {
            continue;
        }
        let min_m = [ft_to_m(el.bbox.min[0]), ft_to_m(el.bbox.min[1]), ft_to_m(el.bbox.min[2])];
        let max_m = [ft_to_m(el.bbox.max[0]), ft_to_m(el.bbox.max[1]), ft_to_m(el.bbox.max[2])];
        if !min_m.iter().all(|v| v.is_finite()) || !max_m.iter().all(|v| v.is_finite()) {
            continue;
        }
        let yaw_rad = resolve_element_yaw_rad_with_map(&native_yaws, catalog, el.id);
        let (broad_min_m, broad_max_m) = obb_world_aabb(min_m, max_m, yaw_rad);
        let mark = catalog
            .element_meta
            .get(&el.id)
            .map(|m| m.mark.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| default_mark_for_element(el.category, el.id));
        out.push(ElementBoxSnapshot {
            id: el.id,
            category: el.category,
            category_name: canonical_category_name(el.category),
            workset: workset_for_category(el.category),
            mark,
            min_m,
            max_m,
            yaw_rad,
            broad_min_m,
            broad_max_m,
        });
    }
    // Sort by conservative rotated X min for sweep-and-prune acceleration, tie-breaking deterministically by element ID.
    out.sort_by(|a, b| a.broad_min_m[0].total_cmp(&b.broad_min_m[0]).then_with(|| a.id.cmp(&b.id)));
    (writer.info.last_save_path.clone(), out)
}

fn matches_discipline_pair(ws_a: &str, ws_b: &str, filter_a: Option<&str>, filter_b: Option<&str>) -> bool {
    match (filter_a, filter_b) {
        (None, None) => true,
        (Some(fa), None) => ws_a == fa || ws_b == fa,
        (None, Some(fb)) => ws_a == fb || ws_b == fb,
        (Some(fa), Some(fb)) => (ws_a == fa && ws_b == fb) || (ws_a == fb && ws_b == fa),
    }
}

fn detect_pair_clash(
    a: &ElementBoxSnapshot,
    b: &ElementBoxSnapshot,
    tolerance_m: f64,
) -> Option<(&'static str, String, f64, f64, [f64; 3])> {
    // Fast Y/Z conservative broad-phase rejection before SAT (using rotated world AABBs)
    if b.broad_min_m[1] > a.broad_max_m[1] + tolerance_m
        || a.broad_min_m[1] > b.broad_max_m[1] + tolerance_m
        || b.broad_min_m[2] > a.broad_max_m[2] + tolerance_m
        || a.broad_min_m[2] > b.broad_max_m[2] + tolerance_m
    {
        return None;
    }

    let is_rotated = a.yaw_rad.abs() > 1e-6 || b.yaw_rad.abs() > 1e-6;
    let obb_a = OrientedBox3D::from_aabb_m(a.min_m, a.max_m, a.yaw_rad);
    let obb_b = OrientedBox3D::from_aabb_m(b.min_m, b.max_m, b.yaw_rad);
    let (metric_m, is_hard) = obb_sat_test(&obb_a, &obb_b, tolerance_m)?;

    let ix0 = a.broad_min_m[0].max(b.broad_min_m[0]);
    let ix1 = a.broad_max_m[0].min(b.broad_max_m[0]);
    let iy0 = a.broad_min_m[1].max(b.broad_min_m[1]);
    let iy1 = a.broad_max_m[1].min(b.broad_max_m[1]);
    let iz0 = a.broad_min_m[2].max(b.broad_min_m[2]);
    let iz1 = a.broad_max_m[2].min(b.broad_max_m[2]);

    let (severity, volume_m3, centroid_m) = if is_rotated {
        if is_hard {
            let dz = (iz1 - iz0).max(0.0);
            if let Some((xy_area, xy_centroid)) = obb_xy_overlap_area_and_centroid(a.min_m, a.max_m, a.yaw_rad, b.min_m, b.max_m, b.yaw_rad)
            {
                ("Hard".to_string(), xy_area * dz, [xy_centroid[0], xy_centroid[1], (iz0 + iz1) * 0.5])
            } else {
                let pa = closest_point_on_obb(&obb_a, obb_b.center);
                let pb = closest_point_on_obb(&obb_b, obb_a.center);
                ("Hard".to_string(), 0.0, [(pa[0] + pb[0]) * 0.5, (pa[1] + pb[1]) * 0.5, (pa[2] + pb[2]) * 0.5])
            }
        } else {
            let pa = closest_point_on_obb(&obb_a, obb_b.center);
            let pb = closest_point_on_obb(&obb_b, obb_a.center);
            ("Clearance".to_string(), 0.0, [(pa[0] + pb[0]) * 0.5, (pa[1] + pb[1]) * 0.5, (pa[2] + pb[2]) * 0.5])
        }
    } else {
        let centroid = [(ix0 + ix1) * 0.5, (iy0 + iy1) * 0.5, (iz0 + iz1) * 0.5];
        if is_hard {
            let dx = (ix1 - ix0).max(0.0);
            let dy = (iy1 - iy0).max(0.0);
            let dz = (iz1 - iz0).max(0.0);
            ("Hard".to_string(), dx * dy * dz, centroid)
        } else {
            ("Clearance".to_string(), 0.0, centroid)
        }
    };
    let geometry_mode = if is_rotated { "OBB/SAT" } else { "AABB/SAT" };

    Some((geometry_mode, severity, metric_m, volume_m3, centroid_m))
}

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

fn round4(v: f64) -> f64 {
    (v * 10000.0).round() / 10000.0
}

fn sweep_clashes_cpu(
    project_name: String,
    elements: Vec<ElementBoxSnapshot>,
    existing_bcf: BTreeMap<String, String>,
    tolerance_m: f64,
    disc_a: Option<&'static str>,
    disc_b: Option<&'static str>,
    include_hosted_openings: bool,
) -> StudioClashReport {
    let mut clashes = Vec::new();
    let mut hard_clashes = 0usize;
    let mut clearance_clashes = 0usize;
    let mut rotated_obb_clashes = 0usize;
    let mut linked_bcf_count = 0usize;
    let mut truncated = false;

    'outer: for i in 0..elements.len() {
        let a = &elements[i];
        let max_x_reach = a.broad_max_m[0] + tolerance_m;
        for b in &elements[(i + 1)..] {
            // Sweep-and-prune on sorted conservative X-axis: all subsequent elements have broad_min_m[0] >= b.broad_min_m[0]
            if b.broad_min_m[0] > max_x_reach {
                break;
            }
            if !include_hosted_openings && is_expected_hosted_opening(a.category, b.category) {
                continue;
            }
            if !matches_discipline_pair(a.workset, b.workset, disc_a, disc_b) {
                continue;
            }
            if let Some((geometry_mode, severity, metric_m, vol_m3, centroid_m)) = detect_pair_clash(a, b, tolerance_m) {
                if clashes.len() >= MAX_CLASH_RESULTS {
                    truncated = true;
                    break 'outer;
                }
                let clash_key = canonical_clash_key(a.id, b.id);
                let existing_bcf_issue_id = existing_bcf.get(&clash_key).cloned();
                if severity == "Hard" {
                    hard_clashes += 1;
                } else {
                    clearance_clashes += 1;
                }
                if geometry_mode == "OBB/SAT" {
                    rotated_obb_clashes += 1;
                }
                if existing_bcf_issue_id.is_some() {
                    linked_bcf_count += 1;
                }
                // Keep element_a_id <= element_b_id for canonical ordering
                let (ea, eb) = if a.id <= b.id { (a, b) } else { (b, a) };
                clashes.push(StudioClashItem {
                    clash_key,
                    element_a_id: ea.id,
                    element_a_mark: ea.mark.clone(),
                    element_a_category: ea.category_name.to_string(),
                    element_a_workset: ea.workset.to_string(),
                    element_b_id: eb.id,
                    element_b_mark: eb.mark.clone(),
                    element_b_category: eb.category_name.to_string(),
                    element_b_workset: eb.workset.to_string(),
                    severity,
                    geometry_mode: geometry_mode.to_string(),
                    penetration_m: round4(metric_m),
                    overlap_volume_m3: round4(vol_m3),
                    centroid_m: [round3(centroid_m[0]), round3(centroid_m[1]), round3(centroid_m[2])],
                    existing_bcf_issue_id,
                });
            }
        }
    }

    // Sort Hard clashes first, then largest overlap volume / penetration, then deterministic key.
    clashes.sort_by(|x, y| {
        let sx = if x.severity == "Hard" { 0u8 } else { 1u8 };
        let sy = if y.severity == "Hard" { 0u8 } else { 1u8 };
        sx.cmp(&sy)
            .then_with(|| y.overlap_volume_m3.total_cmp(&x.overlap_volume_m3))
            .then_with(|| y.penetration_m.total_cmp(&x.penetration_m))
            .then_with(|| x.clash_key.cmp(&y.clash_key))
    });

    StudioClashReport {
        project_name,
        tolerance_m: round4(tolerance_m),
        total_clashes: clashes.len(),
        hard_clashes,
        clearance_clashes,
        rotated_obb_clashes,
        linked_bcf_count,
        truncated,
        clashes,
    }
}

pub(crate) fn snapshot_active_model_for_clashes(
    w: &revcraft_rvt_writer::RvtWriter,
    cat: &crate::phase5::StudioCatalog,
) -> (String, Vec<ElementBoxSnapshot>) {
    snapshot_3d_elements(w, cat)
}

pub(crate) fn count_clashes_from_snapshot(project_name: String, elements: Vec<ElementBoxSnapshot>) -> (usize, usize) {
    let checked = elements.len();
    let report = sweep_clashes_cpu(project_name, elements, BTreeMap::new(), 0.0, None, None, false);
    (checked, report.total_clashes)
}

pub(crate) async fn compute_clash_report_async(
    state: &StudioState,
    tolerance_m: f64,
    disc_a: Option<&'static str>,
    disc_b: Option<&'static str>,
    include_hosted_openings: bool,
) -> Result<StudioClashReport, (StatusCode, String)> {
    // Strict lock ordering: writer -> catalog, then drop both before loading workshare project.
    let (project_name, elements) = {
        let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
        let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
        snapshot_3d_elements(&w, &cat)
    };

    let project = state.workshare.store.load_project(&state.project_id).map_err(map_workshare_error)?;
    let existing_bcf = collect_open_clash_bcf_map(project.issues.values());

    tokio::task::spawn_blocking(move || {
        sweep_clashes_cpu(project_name, elements, existing_bcf, tolerance_m, disc_a, disc_b, include_hosted_openings)
    })
    .await
    .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "clash detection worker failed".to_string()))
}

pub(crate) async fn get_studio_clashes(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Query(query): Query<StudioClashQuery>,
) -> Result<Json<StudioClashReport>, (StatusCode, String)> {
    let _principal = require_studio_role(&state, &headers, Role::Viewer)?;
    let tolerance_m = validate_tolerance(query.tolerance_m)?;
    let disc_a = normalize_discipline_filter(query.discipline_a.as_deref())?;
    let disc_b = normalize_discipline_filter(query.discipline_b.as_deref())?;
    let include_hosted = query.include_hosted_openings.unwrap_or(false);
    let report = compute_clash_report_async(&state, tolerance_m, disc_a, disc_b, include_hosted).await?;
    Ok(Json(report))
}

pub(crate) async fn sync_studio_clashes_to_bcf(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<SyncClashesBcfRequest>,
) -> Result<(StatusCode, Json<SyncClashesBcfResponse>), (StatusCode, String)> {
    let principal = require_studio_role(&state, &headers, Role::Reviewer)?;
    let resp = sync_studio_clashes_to_bcf_inner(&state, &principal.user, req).await?;
    let status = if resp.created_count > 0 { StatusCode::CREATED } else { StatusCode::OK };
    Ok((status, Json(resp)))
}

pub(crate) async fn sync_studio_clashes_to_bcf_inner(
    state: &StudioState,
    actor: &str,
    req: SyncClashesBcfRequest,
) -> Result<SyncClashesBcfResponse, (StatusCode, String)> {
    let tolerance_m = validate_tolerance(req.tolerance_m)?;
    let disc_a = normalize_discipline_filter(req.discipline_a.as_deref())?;
    let disc_b = normalize_discipline_filter(req.discipline_b.as_deref())?;
    let include_hosted = req.include_hosted_openings.unwrap_or(false);
    let max_create = validate_max_create(req.max_create)?;

    let initial_report = compute_clash_report_async(state, tolerance_m, disc_a, disc_b, include_hosted).await?;
    let total_detected = initial_report.total_clashes;
    let mut created_issue_ids = Vec::new();
    let mut skipped_existing_count = 0usize;
    let mut seen_keys = BTreeSet::new();

    for item in &initial_report.clashes {
        if item.existing_bcf_issue_id.is_some() || !seen_keys.insert(item.clash_key.clone()) {
            skipped_existing_count += 1;
            continue;
        }
        if created_issue_ids.len() >= max_create {
            continue;
        }
        let raw_title = format!(
            "{} Clash: {} ({}) vs {} ({})",
            item.severity, item.element_a_mark, item.element_a_category, item.element_b_mark, item.element_b_category
        );
        let title = truncate_utf8_bytes(&raw_title, MAX_BCF_TITLE_LEN);
        let raw_desc = format!(
            "[CLASH:{}] Auto-detected {} ({}) clash between {} #{} ({}) and {} #{} ({}). Penetration/Gap: {:.3} m, Overlap Vol: {:.4} m3 at ({:.2}, {:.2}, {:.2}) m.",
            item.clash_key,
            item.severity,
            item.geometry_mode,
            item.element_a_category,
            item.element_a_id,
            item.element_a_workset,
            item.element_b_category,
            item.element_b_id,
            item.element_b_workset,
            item.penetration_m,
            item.overlap_volume_m3,
            item.centroid_m[0],
            item.centroid_m[1],
            item.centroid_m[2],
        );
        let description = truncate_utf8_bytes(&raw_desc, MAX_BCF_DESC_LEN);
        let viewpoint = build_pin_viewpoint(item.centroid_m, None)?;
        let priority = if item.severity == "Hard" { IssuePriority::High } else { IssuePriority::Medium };
        let input = CreateIssueInput {
            title,
            description,
            kind: IssueKind::Clash,
            priority,
            assignee: None,
            due_date: None,
            element_ids: vec![format!("el-{}", item.element_a_id), format!("el-{}", item.element_b_id)],
            viewpoint: Some(viewpoint),
        };
        let issue = state.workshare.store.create_issue(&state.project_id, actor, input, unix_now_s()).map_err(map_workshare_error)?;
        created_issue_ids.push(issue.id);
    }

    let created_count = created_issue_ids.len();
    if created_count > 0 {
        state.emit_studio_event("clashes_synced", actor, None, Some(format!("created:{created_count}")));
    }

    let updated_report = compute_clash_report_async(state, tolerance_m, disc_a, disc_b, include_hosted).await?;
    Ok(SyncClashesBcfResponse { total_detected, created_count, skipped_existing_count, created_issue_ids, report: updated_report })
}

pub(crate) fn export_clash_csv(report: &StudioClashReport) -> String {
    let mut out = String::from(
        "ClashKey,Severity,GeometryMode,ElementAId,ElementAMark,ElementACategory,ElementAWorkset,ElementBId,ElementBMark,ElementBCategory,ElementBWorkset,PenetrationM,OverlapVolumeM3,CentroidXM,CentroidYM,CentroidZM,BcfIssueId\r\n",
    );
    for c in &report.clashes {
        let bcf = c.existing_bcf_issue_id.as_deref().unwrap_or("");
        out.push_str(&format!(
            "{},{},{},{},{},{},{},{},{},{},{},{:.4},{:.4},{:.3},{:.3},{:.3},{}\r\n",
            escape_csv_text(&c.clash_key),
            escape_csv_text(&c.severity),
            escape_csv_text(&c.geometry_mode),
            c.element_a_id,
            escape_csv_text(&c.element_a_mark),
            escape_csv_text(&c.element_a_category),
            escape_csv_text(&c.element_a_workset),
            c.element_b_id,
            escape_csv_text(&c.element_b_mark),
            escape_csv_text(&c.element_b_category),
            escape_csv_text(&c.element_b_workset),
            c.penetration_m,
            c.overlap_volume_m3,
            c.centroid_m[0],
            c.centroid_m[1],
            c.centroid_m[2],
            escape_csv_text(bcf),
        ));
    }
    out
}

/// Generates a standards-compliant pure-Rust PDF 1.4 Clash Coordination Report
/// (US Letter Landscape 792 x 612 pt, multi-page, zero external dependencies).
pub(crate) fn export_clash_pdf(report: &StudioClashReport) -> Vec<u8> {
    let rows_per_page = 26usize;
    let total_pages = report.clashes.len().div_ceil(rows_per_page).max(1);
    let mut page_streams: Vec<String> = Vec::with_capacity(total_pages);

    for page_idx in 0..total_pages {
        let mut s = String::new();
        // Banner
        s.push_str("0.14 0.08 0.10 rg 36 556 720 30 re f\n");
        s.push_str("1 1 1 rg BT /F2 12 Tf 46 567 Td (REVCRAFT STUDIO - AUTOMATED 3D CLASH DETECTION REPORT) Tj ET\n");
        let meta_line = format!(
            "Project: {}  |  Tolerance: {:.3} m  |  Total: {} (Hard: {}, Clearance: {})  |  BCF Linked: {}  |  Page {}/{}",
            report.project_name,
            report.tolerance_m,
            report.total_clashes,
            report.hard_clashes,
            report.clearance_clashes,
            report.linked_bcf_count,
            page_idx + 1,
            total_pages
        );
        s.push_str(&format!("0.15 0.18 0.24 rg BT /F1 8.5 Tf 36 540 Td ({}) Tj ET\n", pdf_escape_ascii(&meta_line, 128)));

        // Header bar
        s.push_str("0.92 0.89 0.90 rg 36 516 720 18 re f\n");
        s.push_str("0.08 0.10 0.14 rg BT /F2 8 Tf 40 522 Td (Clash Key) Tj 82 0 Td (Severity) Tj 54 0 Td (Element A) Tj 140 0 Td (Element B) Tj 140 0 Td (Pen/Gap m) Tj 58 0 Td (Vol m3) Tj 52 0 Td (Centroid XYZ m) Tj 104 0 Td (BCF Issue) Tj ET\n");

        let start = page_idx * rows_per_page;
        let end = (start + rows_per_page).min(report.clashes.len());
        let mut y = 502.0f64;

        if report.clashes.is_empty() {
            s.push_str(
                "0.20 0.50 0.28 rg BT /F2 10 Tf 40 492 Td (Zero clashes detected at current tolerance and discipline filter.) Tj ET\n",
            );
        } else {
            for (idx, c) in report.clashes[start..end].iter().enumerate() {
                if idx % 2 == 1 {
                    s.push_str(&format!("0.97 0.96 0.97 rg 36 {:.1} 720 15 re f\n", y - 3.5));
                }
                let el_a = format!("{} #{} [{}]", c.element_a_mark, c.element_a_id, c.element_a_category);
                let el_b = format!("{} #{} [{}]", c.element_b_mark, c.element_b_id, c.element_b_category);
                let pen = format!("{:.3}", c.penetration_m);
                let vol = format!("{:.4}", c.overlap_volume_m3);
                let xyz = format!("{:.2},{:.2},{:.2}", c.centroid_m[0], c.centroid_m[1], c.centroid_m[2]);
                let bcf = c.existing_bcf_issue_id.as_deref().unwrap_or("Unlinked");
                s.push_str(&format!(
                    "0.10 0.12 0.16 rg BT /F1 7.5 Tf 40 {:.1} Td ({}) Tj 82 0 Td ({}) Tj 54 0 Td ({}) Tj 140 0 Td ({}) Tj 140 0 Td ({}) Tj 58 0 Td ({}) Tj 52 0 Td ({}) Tj 104 0 Td ({}) Tj ET\n",
                    y,
                    pdf_escape_ascii(&c.clash_key, 16),
                    pdf_escape_ascii(&c.severity, 10),
                    pdf_escape_ascii(&el_a, 28),
                    pdf_escape_ascii(&el_b, 28),
                    pdf_escape_ascii(&pen, 10),
                    pdf_escape_ascii(&vol, 10),
                    pdf_escape_ascii(&xyz, 20),
                    pdf_escape_ascii(bcf, 16),
                ));
                y -= 16.0;
            }
        }

        // Footer
        s.push_str("0.75 0.78 0.84 RG 0.5 w 36 44 m 756 44 l S\n");
        s.push_str("0.40 0.45 0.52 rg BT /F1 7.5 Tf 36 30 Td (Generated by RevCraft Studio - AABB/OBB SAT Clash Detection Engine - Clean-Room Native Export) Tj ET\n");
        page_streams.push(s);
    }

    let num_pages = page_streams.len();
    let total_objs = 4 + num_pages * 2;
    let mut pdf = Vec::<u8>::new();
    pdf.extend_from_slice(b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n");
    let mut offsets: Vec<usize> = vec![0; total_objs + 1];

    let mut write_obj = |id: usize, body: &[u8]| {
        offsets[id] = pdf.len();
        pdf.extend_from_slice(format!("{id} 0 obj\n").as_bytes());
        pdf.extend_from_slice(body);
        pdf.extend_from_slice(b"\nendobj\n");
    };

    write_obj(1, b"<< /Type /Catalog /Pages 2 0 R >>");
    let kids: Vec<String> = (0..num_pages).map(|i| format!("{} 0 R", 5 + i * 2)).collect();
    write_obj(2, format!("<< /Type /Pages /Kids [{}] /Count {} >>", kids.join(" "), num_pages).as_bytes());
    write_obj(3, b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>");
    write_obj(4, b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold >>");

    for (i, stream) in page_streams.iter().enumerate() {
        let page_id = 5 + i * 2;
        let content_id = 6 + i * 2;
        write_obj(
            page_id,
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 792 612] /Resources << /Font << /F1 3 0 R /F2 4 0 R >> >> /Contents {content_id} 0 R >>"
            )
            .as_bytes(),
        );
        let content_bytes = stream.as_bytes();
        let mut stream_body = format!("<< /Length {} >>\nstream\n", content_bytes.len()).into_bytes();
        stream_body.extend_from_slice(content_bytes);
        stream_body.extend_from_slice(b"\nendstream");
        write_obj(content_id, &stream_body);
    }

    let xref_offset = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", total_objs + 1).as_bytes());
    for off in offsets.iter().skip(1) {
        pdf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n", total_objs + 1).as_bytes());
    pdf
}

pub(crate) async fn export_studio_clash_csv(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Query(query): Query<StudioClashQuery>,
) -> Result<Response, (StatusCode, String)> {
    let _principal = require_studio_role(&state, &headers, Role::Viewer)?;
    let tolerance_m = validate_tolerance(query.tolerance_m)?;
    let disc_a = normalize_discipline_filter(query.discipline_a.as_deref())?;
    let disc_b = normalize_discipline_filter(query.discipline_b.as_deref())?;
    let include_hosted = query.include_hosted_openings.unwrap_or(false);
    let report = compute_clash_report_async(&state, tolerance_m, disc_a, disc_b, include_hosted).await?;
    let csv = export_clash_csv(&report);
    Ok((
        [
            (header::CONTENT_TYPE, "text/csv; charset=utf-8"),
            (header::CONTENT_DISPOSITION, "attachment; filename=\"revcraft-clashes.csv\""),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        csv,
    )
        .into_response())
}

pub(crate) async fn export_studio_clash_pdf(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Query(query): Query<StudioClashQuery>,
) -> Result<Response, (StatusCode, String)> {
    let _principal = require_studio_role(&state, &headers, Role::Viewer)?;
    let tolerance_m = validate_tolerance(query.tolerance_m)?;
    let disc_a = normalize_discipline_filter(query.discipline_a.as_deref())?;
    let disc_b = normalize_discipline_filter(query.discipline_b.as_deref())?;
    let include_hosted = query.include_hosted_openings.unwrap_or(false);
    let report = compute_clash_report_async(&state, tolerance_m, disc_a, disc_b, include_hosted).await?;
    let pdf = export_clash_pdf(&report);
    Ok((
        [
            (header::CONTENT_TYPE, "application/pdf"),
            (header::CONTENT_DISPOSITION, "attachment; filename=\"revcraft-clashes.pdf\""),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        pdf,
    )
        .into_response())
}
