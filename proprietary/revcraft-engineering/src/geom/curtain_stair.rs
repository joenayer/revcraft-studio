//! Wave 4 L0 Geometry: Parametric Sloped Glazing Curtain Systems & Multi-Story Stair/Railing B-Rep.
//!
//! - Sloped glazing / curtain walls on tilted 3D plane frames `(origin, u_dir, v_dir, normal)` with
//!   `FixedDistance`, `FixedNumber`, and `MaximumSpacing` grids, continuous primary mullions,
//!   trimmed secondary transoms, and inset glazing panels (zero Z-fighting / zero self-overlap).
//! - Multi-story stairs (`Straight`, `LShape`, `UShape`) with monolithic waist slabs, flush landings,
//!   42" (1,067 mm) guards, 36" (914 mm) handrails, and `< 102 mm` (4" sphere) baluster spacing.

use super::{PolyMesh, Vec2, Vec3};
use serde::{Deserialize, Serialize};

/// Curtain wall / sloped glazing grid division strategy.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum GridLayout {
    /// Fixed module spacing in metres (centered remainder).
    FixedDistance(f64),
    /// Exact number of bays (clamped to `>= 1`).
    FixedNumber(usize),
    /// Uniform bays with spacing `<= max_m`.
    MaximumSpacing(f64),
}

impl Default for GridLayout {
    fn default() -> Self {
        Self::MaximumSpacing(1.5)
    }
}

/// Computes sorted gridline stations `0 = x_0 < x_1 < ... < x_N = span`.
pub fn compute_grid_stations(span: f64, layout: GridLayout) -> Vec<f64> {
    if !span.is_finite() || span <= 1e-4 {
        return vec![0.0, span.max(0.1)];
    }
    const SLIVER_TOL: f64 = 1e-3;
    match layout {
        GridLayout::FixedNumber(n) => {
            let count = n.max(1);
            let step = span / count as f64;
            (0..=count).map(|i| if i == count { span } else { i as f64 * step }).collect()
        }
        GridLayout::MaximumSpacing(s_max) => {
            let max_s = if s_max.is_finite() && s_max > 0.05 { s_max } else { 1.5 };
            let count = (span / max_s).ceil().max(1.0) as usize;
            let step = span / count as f64;
            (0..=count).map(|i| if i == count { span } else { i as f64 * step }).collect()
        }
        GridLayout::FixedDistance(step_raw) => {
            let step = if step_raw.is_finite() && step_raw > 0.05 { step_raw } else { 1.5 };
            let k = (span / step).floor() as usize;
            if k == 0 {
                return vec![0.0, span];
            }
            let rem = span - (k as f64) * step;
            let mut out = vec![0.0];
            if rem > SLIVER_TOL {
                let half_rem = rem * 0.5;
                out.push(half_rem);
                for i in 1..=k {
                    out.push(half_rem + (i as f64) * step);
                }
                if (span - out[out.len() - 1]).abs() > SLIVER_TOL {
                    out.push(span);
                } else if let Some(last) = out.last_mut() {
                    *last = span;
                }
            } else {
                for i in 1..k {
                    out.push((i as f64) * step);
                }
                out.push(span);
            }
            out
        }
    }
}

/// Parametric specification for a vertical curtain wall or sloped glazing skylight.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CurtainSystemSpec {
    pub origin: Vec3,
    pub end_xy: Vec2,
    pub height_or_slant_m: f64,
    /// Tilt from vertical in degrees (`0.0` = vertical curtain wall, `1..=85` = sloped glazing).
    pub slope_deg: f64,
    pub u_layout: GridLayout,
    pub v_layout: GridLayout,
    pub mullion_width_m: f64,
    pub mullion_depth_m: f64,
    pub transom_height_m: f64,
    pub transom_depth_m: f64,
    pub panel_thickness_m: f64,
    pub glass_inset_m: f64,
}

impl Default for CurtainSystemSpec {
    fn default() -> Self {
        Self {
            origin: Vec3::new(0.0, 0.0, 0.0),
            end_xy: Vec2::new(6.0, 0.0),
            height_or_slant_m: 3.6,
            slope_deg: 0.0,
            u_layout: GridLayout::MaximumSpacing(1.5),
            v_layout: GridLayout::MaximumSpacing(1.2),
            mullion_width_m: 0.06,
            mullion_depth_m: 0.15,
            transom_height_m: 0.05,
            transom_depth_m: 0.12,
            panel_thickness_m: 0.024,
            glass_inset_m: 0.0,
        }
    }
}

/// Watertight B-Rep output of a curtain wall / sloped glazing system.
#[derive(Debug, Clone)]
pub struct CurtainGeometry {
    pub u_stations: Vec<f64>,
    pub v_stations: Vec<f64>,
    pub u_dir: Vec3,
    pub v_dir: Vec3,
    pub normal: Vec3,
    pub mullions: Vec<PolyMesh>,
    pub transoms: Vec<PolyMesh>,
    pub panels: Vec<PolyMesh>,
}

/// Builds a closed, outward-wound box in an arbitrary right-handed `(u_dir, v_dir, normal)` frame.
#[allow(clippy::too_many_arguments)]
fn oriented_box(origin: Vec3, u_dir: Vec3, v_dir: Vec3, normal: Vec3, u0: f64, u1: f64, v0: f64, v1: f64, n0: f64, n1: f64) -> PolyMesh {
    let pt = |u: f64, v: f64, n: f64| -> Vec3 {
        Vec3::new(
            origin.x + u * u_dir.x + v * v_dir.x + n * normal.x,
            origin.y + u * u_dir.y + v * v_dir.y + n * normal.y,
            origin.z + u * u_dir.z + v * v_dir.z + n * normal.z,
        )
    };
    let vertices = vec![
        pt(u0, v0, n0), // 0
        pt(u1, v0, n0), // 1
        pt(u1, v1, n0), // 2
        pt(u0, v1, n0), // 3
        pt(u0, v0, n1), // 4
        pt(u1, v0, n1), // 5
        pt(u1, v1, n1), // 6
        pt(u0, v1, n1), // 7
    ];
    let triangles = vec![
        // -n face (normal = -n)
        [0, 3, 2],
        [0, 2, 1],
        // +n face (normal = +n)
        [4, 5, 6],
        [4, 6, 7],
        // -v face (normal = -v)
        [0, 1, 5],
        [0, 5, 4],
        // +v face (normal = +v)
        [3, 7, 6],
        [3, 6, 2],
        // -u face (normal = -u)
        [0, 4, 7],
        [0, 7, 3],
        // +u face (normal = +u)
        [1, 2, 6],
        [1, 6, 5],
    ];
    PolyMesh { vertices, triangles, face_tags: vec!["curtain_stair".into(); 12], color: None }
}

/// Generates watertight mullions, trimmed transoms, and inset glazing panels on a tilted plane.
pub fn build_curtain_system(spec: &CurtainSystemSpec) -> CurtainGeometry {
    let sanitize = |v: f64, default: f64, lo: f64, hi: f64| -> f64 { if v.is_finite() { v.clamp(lo, hi) } else { default } };
    let dx = spec.end_xy.x - spec.origin.x;
    let dy = spec.end_xy.y - spec.origin.y;
    let raw_len = (dx * dx + dy * dy).sqrt();
    let (len_u, u_dir) = if raw_len.is_finite() && raw_len >= 1e-4 {
        (raw_len.max(0.1), Vec3::new(dx / raw_len, dy / raw_len, 0.0))
    } else {
        (0.1, Vec3::new(1.0, 0.0, 0.0))
    };
    let k_up = Vec3::new(0.0, 0.0, 1.0);
    // Horizontal outward normal: u_dir x k_up = (u_y, -u_x, 0)
    let normal_0 = Vec3::new(u_dir.y, -u_dir.x, 0.0);

    let theta = sanitize(spec.slope_deg, 0.0, 0.0, 85.0).to_radians();
    let (sin_t, cos_t) = theta.sin_cos();
    let v_dir = Vec3::new(cos_t * k_up.x - sin_t * normal_0.x, cos_t * k_up.y - sin_t * normal_0.y, cos_t * k_up.z - sin_t * normal_0.z);
    let normal = Vec3::new(sin_t * k_up.x + cos_t * normal_0.x, sin_t * k_up.y + cos_t * normal_0.y, sin_t * k_up.z + cos_t * normal_0.z);
    let len_v = sanitize(spec.height_or_slant_m, 3.0, 0.1, 200.0);

    let u_stations = compute_grid_stations(len_u, spec.u_layout);
    let v_stations = compute_grid_stations(len_v, spec.v_layout);

    let wm = sanitize(spec.mullion_width_m, 0.06, 0.02, 0.30);
    let dm = sanitize(spec.mullion_depth_m, 0.14, 0.04, 0.60);
    let ht = sanitize(spec.transom_height_m, 0.06, 0.02, 0.30);
    let dt = sanitize(spec.transom_depth_m, 0.12, 0.03, dm);
    let pt_thick = sanitize(spec.panel_thickness_m, 0.024, 0.006, dt);

    // Flush-outer-edge bounds for perimeter mullions, centered for interior mullions.
    let mullion_u_bounds = |idx: usize| -> (f64, f64) {
        if idx == 0 {
            (0.0, wm)
        } else if idx + 1 == u_stations.len() {
            ((len_u - wm).max(0.0), len_u)
        } else {
            let u = u_stations[idx];
            (u - wm * 0.5, u + wm * 0.5)
        }
    };
    let transom_v_bounds = |idx: usize| -> (f64, f64) {
        if idx == 0 {
            (0.0, ht)
        } else if idx + 1 == v_stations.len() {
            ((len_v - ht).max(0.0), len_v)
        } else {
            let v = v_stations[idx];
            (v - ht * 0.5, v + ht * 0.5)
        }
    };

    let mut mullions = Vec::with_capacity(u_stations.len());
    for i in 0..u_stations.len() {
        let (u0, u1) = mullion_u_bounds(i);
        if u1 - u0 > 1e-4 {
            mullions.push(oriented_box(spec.origin, u_dir, v_dir, normal, u0, u1, 0.0, len_v, -dm * 0.5, dm * 0.5));
        }
    }

    let mut transoms = Vec::new();
    let mut panels = Vec::new();
    for i in 0..u_stations.len().saturating_sub(1) {
        let (_, u_left_inner) = mullion_u_bounds(i);
        let (u_right_inner, _) = mullion_u_bounds(i + 1);
        if u_right_inner - u_left_inner <= 1e-4 {
            continue;
        }
        // Segmented transoms strictly between inner mullion faces
        for j in 0..v_stations.len() {
            let (v0, v1) = transom_v_bounds(j);
            if v1 - v0 > 1e-4 {
                transoms.push(oriented_box(spec.origin, u_dir, v_dir, normal, u_left_inner, u_right_inner, v0, v1, -dt * 0.5, dt * 0.5));
            }
        }
        // Inset glazing panels strictly inside each (u, v) daylight cell
        for j in 0..v_stations.len().saturating_sub(1) {
            let (_, v_bot_inner) = transom_v_bounds(j);
            let (v_top_inner, _) = transom_v_bounds(j + 1);
            if v_top_inner - v_bot_inner <= 1e-4 {
                continue;
            }
            panels.push(oriented_box(
                spec.origin,
                u_dir,
                v_dir,
                normal,
                u_left_inner,
                u_right_inner,
                v_bot_inner,
                v_top_inner,
                spec.glass_inset_m - pt_thick * 0.5,
                spec.glass_inset_m + pt_thick * 0.5,
            ));
        }
    }

    CurtainGeometry { u_stations, v_stations, u_dir, v_dir, normal, mullions, transoms, panels }
}

/// Multi-flight stair plan topology.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum StairTopology {
    #[default]
    Straight,
    /// 90-degree quarter-turn stair with square intermediate landing.
    LShape,
    /// 180-degree switchback stair with half-space landing and stairwell gap.
    UShape,
}

/// Parametric specification for a multi-story / multi-flight stair + IBC 2024 guard/handrail system.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MultiStairSpec {
    pub origin: Vec3,
    pub dir_xy: Vec2,
    pub width_m: f64,
    pub story_heights_m: Vec<f64>,
    pub topology: StairTopology,
    /// IBC 2024 §1011.5.2 commercial max riser = 0.178 m (7").
    pub max_riser_m: f64,
    /// IBC 2024 §1011.5.2 commercial min tread = 0.279 m (11").
    pub tread_depth_m: f64,
    pub waist_thickness_m: f64,
    pub landing_thickness_m: f64,
    pub stairwell_gap_m: f64,
    pub include_railings: bool,
}

/// Watertight B-Rep output of a multi-story stair & railing assembly.
#[derive(Debug, Clone)]
pub struct MultiStairGeometry {
    pub flights: Vec<PolyMesh>,
    pub landings: Vec<PolyMesh>,
    pub railings: Vec<PolyMesh>,
    pub total_risers: usize,
    pub actual_riser_m: f64,
    pub tread_depth_m: f64,
    pub baluster_clear_spacing_m: f64,
}

/// Builds a single watertight stair flight starting at `start` along unit `run_dir` (XY)
/// with left-hand width vector `width_dir = (-run_dir.y, run_dir.x)`.
fn build_flight_mesh(start: Vec3, run_dir: Vec2, width_m: f64, risers: usize, riser_h: f64, tread_d: f64, waist_t: f64) -> PolyMesh {
    let n_r = risers.max(1);
    let n_t = n_r.saturating_sub(1);
    let w_dir = Vec2::new(-run_dir.y, run_dir.x);
    let mut all = PolyMesh::default();
    let u3 = Vec3::new(run_dir.x, run_dir.y, 0.0);
    let v3 = Vec3::new(w_dir.x, w_dir.y, 0.0);
    let k3 = Vec3::new(0.0, 0.0, 1.0);

    // Each step is a closed prism from waist soffit up to tread top (guaranteed watertight & manifold)
    let pitch_slope = if n_t > 0 { riser_h / tread_d } else { 0.0 };
    let soffit_drop = waist_t * (1.0 + pitch_slope * pitch_slope).sqrt();
    for i in 0..n_r {
        let s0 = i as f64 * tread_d;
        let s1 = s0 + tread_d;
        let z_top = (i + 1) as f64 * riser_h;
        let z_bot = (i as f64 * riser_h - soffit_drop).max(0.0);
        let step = oriented_box(start, u3, v3, k3, s0, s1, 0.0, width_m, z_bot, z_top);
        merge_mesh(&mut all, &step);
    }
    all
}

fn build_flight_railings(start: Vec3, run_dir: Vec2, width_m: f64, risers: usize, riser_h: f64, tread_d: f64) -> (Vec<PolyMesh>, f64) {
    let n_r = risers.max(1);
    let run_len = (n_r as f64) * tread_d;
    let rise_h = (n_r as f64) * riser_h;
    let w_dir = Vec2::new(-run_dir.y, run_dir.x);
    let u3 = Vec3::new(run_dir.x, run_dir.y, 0.0);
    let v3 = Vec3::new(w_dir.x, w_dir.y, 0.0);
    let k3 = Vec3::new(0.0, 0.0, 1.0);

    // IBC 2024 §1015.3 guard height = 1.067 m (42"); §1014.2 handrail = 0.914 m (36");
    // §1015.4 baluster clear opening < 0.102 m (4" sphere rule).
    let guard_h = 1.067;
    let handrail_h = 0.914;
    let bal_w = 0.025;
    let max_clear = 0.098; // strictly < 0.102 m
    let num_bays = ((run_len / (max_clear + bal_w)).ceil().max(1.0)) as usize;
    let center_step = run_len / num_bays as f64;
    let clear_spacing = (center_step - bal_w).max(0.0);

    let mut meshes = Vec::new();
    for side_y in [0.02, (width_m - 0.02).max(0.04)] {
        // Vertical balusters along flight slope
        for b in 0..=num_bays {
            let s = b as f64 * center_step;
            let z_base = (s / run_len.max(0.1)) * rise_h;
            let post_w = if b == 0 || b == num_bays { 0.04 } else { bal_w };
            meshes.push(oriented_box(
                start,
                u3,
                v3,
                k3,
                s - post_w * 0.5,
                s + post_w * 0.5,
                side_y - post_w * 0.5,
                side_y + post_w * 0.5,
                z_base,
                z_base + guard_h,
            ));
        }
        // Sloped top guard rail (42") + separate sloped handrail (36")
        let slope_len = (run_len * run_len + rise_h * rise_h).sqrt().max(0.1);
        let slope_u = Vec3::new(run_dir.x * (run_len / slope_len), run_dir.y * (run_len / slope_len), rise_h / slope_len);
        let slope_n = Vec3::new(-run_dir.x * (rise_h / slope_len), -run_dir.y * (rise_h / slope_len), run_len / slope_len);
        for (rail_h, rail_r) in [(guard_h, 0.025), (handrail_h, 0.020)] {
            let rail_origin = Vec3::new(start.x + w_dir.x * side_y, start.y + w_dir.y * side_y, start.z + rail_h);
            meshes.push(oriented_box(rail_origin, slope_u, v3, slope_n, 0.0, slope_len, -rail_r, rail_r, -rail_r, rail_r));
        }
    }

    (meshes, clear_spacing)
}

fn merge_mesh(dst: &mut PolyMesh, src: &PolyMesh) {
    let base = dst.vertices.len() as u32;
    dst.vertices.extend_from_slice(&src.vertices);
    for &[a, b, c] in &src.triangles {
        dst.triangles.push([base + a, base + b, base + c]);
    }
    dst.face_tags.extend(src.face_tags.iter().cloned());
}

/// Generates a multi-story, multi-flight stair + landing + IBC 2024 guard/handrail assembly.
pub fn build_multi_story_stair(spec: &MultiStairSpec) -> MultiStairGeometry {
    let run_dir = spec.dir_xy.normalize().unwrap_or(Vec2::new(1.0, 0.0));
    let w_dir = Vec2::new(-run_dir.y, run_dir.x);
    let u3 = Vec3::new(run_dir.x, run_dir.y, 0.0);
    let v3 = Vec3::new(w_dir.x, w_dir.y, 0.0);
    let k3 = Vec3::new(0.0, 0.0, 1.0);

    let width = spec.width_m.max(0.914);
    let max_riser = spec.max_riser_m.clamp(0.102, 0.178);
    let tread = spec.tread_depth_m.max(0.279);
    let waist = spec.waist_thickness_m.clamp(0.10, 0.35);
    let landing_t = spec.landing_thickness_m.clamp(0.12, 0.40);
    let gap = spec.stairwell_gap_m.max(0.0);

    let mut flights = Vec::new();
    let mut landings = Vec::new();
    let mut railings = Vec::new();
    let mut total_risers = 0usize;
    let mut last_riser_h = max_riser;
    let mut baluster_clear = 0.098;

    let mut z_cursor = spec.origin.z;
    for &story_h_raw in &spec.story_heights_m {
        let story_h = story_h_raw.max(0.5);
        let n_r = (story_h / max_riser).ceil().max(2.0) as usize;
        let riser_h = story_h / n_r as f64;
        last_riser_h = riser_h;
        total_risers += n_r;

        match spec.topology {
            StairTopology::Straight => {
                let start = Vec3::new(spec.origin.x, spec.origin.y, z_cursor);
                flights.push(build_flight_mesh(start, run_dir, width, n_r, riser_h, tread, waist));
                if spec.include_railings {
                    let (r, clear) = build_flight_railings(start, run_dir, width, n_r, riser_h, tread);
                    baluster_clear = clear;
                    railings.extend(r);
                }
                let run_len = n_r as f64 * tread;
                let land_d = width.min(1.219);
                landings.push(oriented_box(
                    Vec3::new(spec.origin.x, spec.origin.y, z_cursor + story_h),
                    u3,
                    v3,
                    k3,
                    run_len,
                    run_len + land_d,
                    0.0,
                    width,
                    -landing_t,
                    0.0,
                ));
            }
            StairTopology::LShape => {
                let n1 = n_r / 2;
                let n2 = n_r - n1;
                let run1 = n1 as f64 * tread;
                let z_mid = z_cursor + n1 as f64 * riser_h;
                let start1 = Vec3::new(spec.origin.x, spec.origin.y, z_cursor);
                flights.push(build_flight_mesh(start1, run_dir, width, n1, riser_h, tread, waist));
                if spec.include_railings {
                    let (r, clear) = build_flight_railings(start1, run_dir, width, n1, riser_h, tread);
                    baluster_clear = clear;
                    railings.extend(r);
                }
                // Quarter-space landing [run1, run1 + width] x [0, width]
                landings.push(oriented_box(
                    Vec3::new(spec.origin.x, spec.origin.y, z_mid),
                    u3,
                    v3,
                    k3,
                    run1,
                    run1 + width,
                    0.0,
                    width,
                    -landing_t,
                    0.0,
                ));
                // Flight 2 turns +90 deg along w_dir
                let start2 = Vec3::new(
                    spec.origin.x + run_dir.x * (run1 + width) + w_dir.x * width,
                    spec.origin.y + run_dir.y * (run1 + width) + w_dir.y * width,
                    z_mid,
                );
                flights.push(build_flight_mesh(start2, w_dir, width, n2, riser_h, tread, waist));
                if spec.include_railings {
                    let (r, _) = build_flight_railings(start2, w_dir, width, n2, riser_h, tread);
                    railings.extend(r);
                }
                // Upper floor landing connecting Flight 2 top to next story
                let run2 = n2 as f64 * tread;
                landings.push(oriented_box(
                    Vec3::new(spec.origin.x, spec.origin.y, z_cursor + story_h),
                    u3,
                    v3,
                    k3,
                    run1,
                    run1 + width,
                    width + run2,
                    width + run2 + width,
                    -landing_t,
                    0.0,
                ));
            }
            StairTopology::UShape => {
                let n1 = n_r / 2;
                let n2 = n_r - n1;
                let run1 = n1 as f64 * tread;
                let z_mid = z_cursor + n1 as f64 * riser_h;
                let start1 = Vec3::new(spec.origin.x, spec.origin.y, z_cursor);
                flights.push(build_flight_mesh(start1, run_dir, width, n1, riser_h, tread, waist));
                if spec.include_railings {
                    let (r, clear) = build_flight_railings(start1, run_dir, width, n1, riser_h, tread);
                    baluster_clear = clear;
                    railings.extend(r);
                }
                // Half-space landing [run1, run1 + width] x [0, 2*width + gap]
                landings.push(oriented_box(
                    Vec3::new(spec.origin.x, spec.origin.y, z_mid),
                    u3,
                    v3,
                    k3,
                    run1,
                    run1 + width,
                    0.0,
                    2.0 * width + gap,
                    -landing_t,
                    0.0,
                ));
                // Flight 2 returns along -run_dir on the far side of the stairwell gap
                let ret_dir = Vec2::new(-run_dir.x, -run_dir.y);
                let start2 = Vec3::new(
                    spec.origin.x + run_dir.x * run1 + w_dir.x * (2.0 * width + gap),
                    spec.origin.y + run_dir.y * run1 + w_dir.y * (2.0 * width + gap),
                    z_mid,
                );
                // Upper floor landing at z_cursor + story_h bridging Flight 2 top back to Flight 1 start
                landings.push(oriented_box(
                    Vec3::new(spec.origin.x, spec.origin.y, z_cursor + story_h),
                    u3,
                    v3,
                    k3,
                    -width,
                    0.0,
                    0.0,
                    2.0 * width + gap,
                    -landing_t,
                    0.0,
                ));
                flights.push(build_flight_mesh(start2, ret_dir, width, n2, riser_h, tread, waist));
                if spec.include_railings {
                    let (r, _) = build_flight_railings(start2, ret_dir, width, n2, riser_h, tread);
                    railings.extend(r);
                }
            }
        }
        z_cursor += story_h;
    }

    MultiStairGeometry {
        flights,
        landings,
        railings,
        total_risers,
        actual_riser_m: last_riser_h,
        tread_depth_m: tread,
        baluster_clear_spacing_m: baluster_clear,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sloped_glazing_curtain_system_is_watertight_with_trimmed_transoms() {
        let spec = CurtainSystemSpec {
            origin: Vec3::new(0.0, 0.0, 3.0),
            end_xy: Vec2::new(6.0, 0.0),
            height_or_slant_m: 4.0,
            slope_deg: 30.0,
            u_layout: GridLayout::FixedNumber(4),
            v_layout: GridLayout::MaximumSpacing(1.5),
            ..CurtainSystemSpec::default()
        };
        let geom = build_curtain_system(&spec);
        assert_eq!(geom.u_stations.len(), 5); // 4 bays -> 5 mullions
        assert_eq!(geom.mullions.len(), 5);
        assert_eq!(geom.v_stations.len(), 4); // ceil(4.0 / 1.5) = 3 bays -> 4 transoms
        assert_eq!(geom.transoms.len(), 4 * 4);
        assert_eq!(geom.panels.len(), 4 * 3);
        for m in geom.mullions.iter().chain(&geom.transoms).chain(&geom.panels) {
            let inv = m.invariants();
            assert!(inv.watertight, "curtain element must be watertight");
            assert!(inv.volume > 0.0);
        }
    }

    #[test]
    fn multi_story_u_shape_stair_meets_ibc_2024_limits_and_is_watertight() {
        let spec = MultiStairSpec {
            origin: Vec3::new(0.0, 0.0, 0.0),
            dir_xy: Vec2::new(1.0, 0.0),
            width_m: 1.20,
            story_heights_m: vec![3.2, 3.2],
            topology: StairTopology::UShape,
            max_riser_m: 0.178,
            tread_depth_m: 0.280,
            waist_thickness_m: 0.18,
            landing_thickness_m: 0.20,
            stairwell_gap_m: 0.20,
            include_railings: true,
        };
        let out = build_multi_story_stair(&spec);
        assert_eq!(out.flights.len(), 4); // 2 flights per story x 2 stories
        assert_eq!(out.landings.len(), 4); // 2 mid-landings + 2 upper floor landings
        assert!(!out.railings.is_empty());
        assert!(out.actual_riser_m <= 0.178 + 1e-6);
        assert!(out.actual_riser_m >= 0.102);
        assert!(out.baluster_clear_spacing_m < 0.102);
        for m in out.flights.iter().chain(&out.landings).chain(&out.railings) {
            let inv = m.invariants();
            assert!(inv.watertight, "stair/railing solid must be watertight");
            assert!(inv.volume > 0.0);
        }
    }
}
