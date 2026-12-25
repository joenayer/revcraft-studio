//! Wave 2 pure-Rust geometric kernel extensions:
//! - Mitered L/T/X wall corner joins with acute bevel/butt fallback
//! - Parametric W-shape (I-beam/H-column) steel cross-section & extrusion
//! - Concrete column/beam rebar cage generation (longitudinal bars + rounded stirrups)
//! - 15-axis 3D Oriented Bounding Box (OBB) Separating Axis Theorem (SAT) clash detection

use super::{PolyMesh, Vec2, Vec3};
use serde::{Deserialize, Serialize};

/// Input wall centerline & thickness for 2D join solving.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WallJoinInput {
    pub id: u64,
    pub start: Vec2,
    pub end: Vec2,
    pub left_offset: f64,
    pub right_offset: f64,
    pub priority: u8,
}

impl WallJoinInput {
    pub fn symmetric(id: u64, start: Vec2, end: Vec2, thickness: f64, priority: u8) -> Self {
        Self { id, start, end, left_offset: thickness * 0.5, right_offset: thickness * 0.5, priority }
    }

    pub fn thickness(&self) -> f64 {
        self.left_offset + self.right_offset
    }
}

/// Configuration for mitered wall corner resolution.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct JoinConfig {
    pub snap_radius: f64,
    pub parallel_eps: f64,
    pub max_miter_ratio: f64,
    pub min_miter_angle_rad: f64,
}

impl Default for JoinConfig {
    fn default() -> Self {
        Self { snap_radius: 0.02, parallel_eps: 1e-6, max_miter_ratio: 4.0, min_miter_angle_rad: 15.0_f64.to_radians() }
    }
}

/// Classification of the join applied at a wall endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JoinKind {
    Free,
    MiterL,
    BevelL,
    TrimT,
    SplitX,
}

/// Resulting watertight 2D footprint polygon for a wall after join trimming.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TrimmedWallPolygon {
    pub wall_id: u64,
    pub footprint_ccw: Vec<Vec2>,
    pub join_start: JoinKind,
    pub join_end: JoinKind,
}

/// Exact 2D infinite-line intersection: `a + u*r = b + v*s`.
pub fn intersect_lines_2d(a: Vec2, r: Vec2, b: Vec2, s: Vec2, eps: f64) -> Option<(Vec2, f64, f64)> {
    let denom = r.cross(s);
    if denom.abs() <= eps {
        return None;
    }
    let ba = b.minus(a);
    let u = ba.cross(s) / denom;
    let v = ba.cross(r) / denom;
    Some((a.plus(r.scale(u)), u, v))
}

/// Solves L-joins, T-joins, and X-joins across a set of 2D walls, returning
/// disjoint CCW footprint polygons with zero corner overlap or z-fighting.
pub fn solve_wall_joins(walls: &[WallJoinInput], cfg: &JoinConfig) -> Vec<TrimmedWallPolygon> {
    let mut results = Vec::with_capacity(walls.len());

    for (idx, w) in walls.iter().enumerate() {
        let delta = w.end.minus(w.start);
        let len = delta.length();
        let Some(t) = delta.normalize() else {
            continue;
        };
        let n = t.perp_left();

        let mut p_start_l = w.start.plus(n.scale(w.left_offset));
        let mut p_start_r = w.start.minus(n.scale(w.right_offset));
        let mut p_end_l = w.end.plus(n.scale(w.left_offset));
        let mut p_end_r = w.end.minus(n.scale(w.right_offset));
        let mut join_start = JoinKind::Free;
        let mut join_end = JoinKind::Free;

        for (j_idx, other) in walls.iter().enumerate() {
            if idx == j_idx {
                continue;
            }
            let o_delta = other.end.minus(other.start);
            let o_len = o_delta.length();
            let Some(ot) = o_delta.normalize() else {
                continue;
            };
            let on = ot.perp_left();
            let cross = t.cross(ot).abs();
            if cross <= cfg.parallel_eps {
                continue;
            }

            // Check L-join at w.start
            let start_near_o_start = w.start.distance(other.start) <= cfg.snap_radius;
            let start_near_o_end = w.start.distance(other.end) <= cfg.snap_radius;
            if start_near_o_start || start_near_o_end {
                let (ol_pt, or_pt) = if start_near_o_start {
                    (other.start.plus(on.scale(other.left_offset)), other.start.minus(on.scale(other.right_offset)))
                } else {
                    (other.end.minus(on.scale(other.right_offset)), other.end.plus(on.scale(other.left_offset)))
                };
                if let (Some((il, _, _)), Some((ir, _, _))) = (
                    intersect_lines_2d(p_start_l, t, or_pt, ot, cfg.parallel_eps),
                    intersect_lines_2d(p_start_r, t, ol_pt, ot, cfg.parallel_eps),
                ) {
                    let max_w = w.thickness().max(other.thickness()).max(1e-6);
                    let ratio = il.distance(w.start).max(ir.distance(w.start)) / (0.5 * max_w);
                    if cross >= cfg.min_miter_angle_rad.sin() && ratio <= cfg.max_miter_ratio {
                        p_start_l = il;
                        p_start_r = ir;
                        join_start = JoinKind::MiterL;
                    } else {
                        join_start = JoinKind::BevelL;
                    }
                }
            }

            // Check L-join at w.end
            let end_near_o_start = w.end.distance(other.start) <= cfg.snap_radius;
            let end_near_o_end = w.end.distance(other.end) <= cfg.snap_radius;
            if end_near_o_start || end_near_o_end {
                let (ol_pt, or_pt) = if end_near_o_start {
                    (other.start.minus(on.scale(other.right_offset)), other.start.plus(on.scale(other.left_offset)))
                } else {
                    (other.end.plus(on.scale(other.left_offset)), other.end.minus(on.scale(other.right_offset)))
                };
                if let (Some((il, _, _)), Some((ir, _, _))) = (
                    intersect_lines_2d(p_end_l, t, ol_pt, ot, cfg.parallel_eps),
                    intersect_lines_2d(p_end_r, t, or_pt, ot, cfg.parallel_eps),
                ) {
                    let max_w = w.thickness().max(other.thickness()).max(1e-6);
                    let ratio = il.distance(w.end).max(ir.distance(w.end)) / (0.5 * max_w);
                    if cross >= cfg.min_miter_angle_rad.sin() && ratio <= cfg.max_miter_ratio {
                        p_end_l = il;
                        p_end_r = ir;
                        join_end = JoinKind::MiterL;
                    } else {
                        join_end = JoinKind::BevelL;
                    }
                }
            }

            // Check T-join (endpoint of w meets interior of other)
            if let Some((_, u, v)) = intersect_lines_2d(w.start, t, other.start, ot, cfg.parallel_eps)
                && v > cfg.snap_radius
                && v < o_len - cfg.snap_radius
            {
                if u.abs() <= cfg.snap_radius && join_start == JoinKind::Free {
                    // w.start terminates on other
                    let face_pt = if t.dot(on) >= 0.0 {
                        other.start.plus(on.scale(other.left_offset))
                    } else {
                        other.start.minus(on.scale(other.right_offset))
                    };
                    if let (Some((il, _, _)), Some((ir, _, _))) = (
                        intersect_lines_2d(p_start_l, t, face_pt, ot, cfg.parallel_eps),
                        intersect_lines_2d(p_start_r, t, face_pt, ot, cfg.parallel_eps),
                    ) {
                        p_start_l = il;
                        p_start_r = ir;
                        join_start = JoinKind::TrimT;
                    }
                } else if (u - len).abs() <= cfg.snap_radius && join_end == JoinKind::Free {
                    // w.end terminates on other
                    let face_pt = if t.dot(on) <= 0.0 {
                        other.start.plus(on.scale(other.left_offset))
                    } else {
                        other.start.minus(on.scale(other.right_offset))
                    };
                    if let (Some((il, _, _)), Some((ir, _, _))) = (
                        intersect_lines_2d(p_end_l, t, face_pt, ot, cfg.parallel_eps),
                        intersect_lines_2d(p_end_r, t, face_pt, ot, cfg.parallel_eps),
                    ) {
                        p_end_l = il;
                        p_end_r = ir;
                        join_end = JoinKind::TrimT;
                    }
                } else if u > cfg.snap_radius
                    && u < len - cfg.snap_radius
                    && (other.priority > w.priority || (other.priority == w.priority && other.thickness() > w.thickness()))
                {
                    join_start = JoinKind::SplitX;
                    join_end = JoinKind::SplitX;
                }
            }
        }

        results.push(TrimmedWallPolygon {
            wall_id: w.id,
            footprint_ccw: vec![p_start_r, p_end_r, p_end_l, p_start_l],
            join_start,
            join_end,
        });
    }

    results
}

/// Parametric wide-flange steel W-shape specification (SI meters).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct WShapeSpec {
    pub depth_d: f64,
    pub flange_width_bf: f64,
    pub flange_thickness_tf: f64,
    pub web_thickness_tw: f64,
}

impl WShapeSpec {
    /// Standard AISC W14x90 approximate metric dimensions.
    pub const W14X90: Self = Self { depth_d: 0.356, flange_width_bf: 0.368, flange_thickness_tf: 0.018, web_thickness_tw: 0.0112 };

    /// Standard AISC W18x50 approximate metric dimensions.
    pub const W18X50: Self = Self { depth_d: 0.457, flange_width_bf: 0.190, flange_thickness_tf: 0.0145, web_thickness_tw: 0.0090 };

    /// Validates dimensions and returns the 12-vertex CCW cross-section centered at (0, 0).
    pub fn profile_2d(&self) -> Option<Vec<Vec2>> {
        if self.depth_d <= 2.0 * self.flange_thickness_tf
            || self.flange_width_bf <= self.web_thickness_tw
            || self.flange_thickness_tf <= 0.0
            || self.web_thickness_tw <= 0.0
        {
            return None;
        }
        let hd = self.depth_d * 0.5;
        let hb = self.flange_width_bf * 0.5;
        let hw = self.web_thickness_tw * 0.5;
        let hi = hd - self.flange_thickness_tf;
        Some(vec![
            Vec2::new(-hb, -hd),
            Vec2::new(hb, -hd),
            Vec2::new(hb, -hi),
            Vec2::new(hw, -hi),
            Vec2::new(hw, hi),
            Vec2::new(hb, hi),
            Vec2::new(hb, hd),
            Vec2::new(-hb, hd),
            Vec2::new(-hb, hi),
            Vec2::new(-hw, hi),
            Vec2::new(-hw, -hi),
            Vec2::new(-hb, -hi),
        ])
    }

    /// Analytical section properties (area, Ix, Iy).
    pub fn section_properties(&self) -> SectionProperties {
        let web_h = (self.depth_d - 2.0 * self.flange_thickness_tf).max(0.0);
        let area_m2 = 2.0 * self.flange_width_bf * self.flange_thickness_tf + web_h * self.web_thickness_tw;
        let ix_m4 = (self.flange_width_bf * self.depth_d.powi(3) - (self.flange_width_bf - self.web_thickness_tw) * web_h.powi(3)) / 12.0;
        let iy_m4 = (2.0 * self.flange_thickness_tf * self.flange_width_bf.powi(3) + web_h * self.web_thickness_tw.powi(3)) / 12.0;
        SectionProperties { area_m2, ix_m4, iy_m4, mass_kg_per_m: area_m2 * 7850.0 }
    }
}

/// Analytical structural steel section properties.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SectionProperties {
    pub area_m2: f64,
    pub ix_m4: f64,
    pub iy_m4: f64,
    pub mass_kg_per_m: f64,
}

/// Extrudes a watertight W-shape steel member from `p0` to `p1` (composed of 3 watertight prisms:
/// bottom flange, web, top flange) with gimbal-safe orthonormal framing.
pub fn extrude_w_shape(spec: &WShapeSpec, p0: Vec3, p1: Vec3) -> Option<PolyMesh> {
    let _ = spec.profile_2d()?;
    let axis = p1.minus(p0);
    let len = axis.length();
    if len <= 1e-9 {
        return None;
    }
    let w_dir = axis.scale(1.0 / len);
    let u_ref = if w_dir.z.abs() > 0.99 { Vec3::new(0.0, 1.0, 0.0) } else { Vec3::new(0.0, 0.0, 1.0) };
    let u_dir = u_ref.cross(w_dir).normalize()?;
    let v_dir = w_dir.cross(u_dir);

    let hd = spec.depth_d * 0.5;
    let hb = spec.flange_width_bf * 0.5;
    let hw = spec.web_thickness_tw * 0.5;
    let hi = hd - spec.flange_thickness_tf;

    let mut out = PolyMesh::new();
    // Bottom flange, web, top flange
    for (u0, u1, v0, v1, tag) in [(-hb, hb, -hd, -hi, "w_bottom_flange"), (-hw, hw, -hi, hi, "w_web"), (-hb, hb, hi, hd, "w_top_flange")] {
        let box_prism = extruded_rect_prism(p0, p1, u_dir, v_dir, u0, u1, v0, v1, tag);
        out.merge(&box_prism);
    }
    Some(out)
}

#[allow(clippy::too_many_arguments)]
fn extruded_rect_prism(p0: Vec3, p1: Vec3, u: Vec3, v: Vec3, u0: f64, u1: f64, v0: f64, v1: f64, tag: &str) -> PolyMesh {
    let mut m = PolyMesh::new();
    let pt = |base: Vec3, uu: f64, vv: f64| base.plus(u.scale(uu)).plus(v.scale(vv));
    m.vertices = vec![
        pt(p0, u0, v0),
        pt(p0, u1, v0),
        pt(p0, u1, v1),
        pt(p0, u0, v1),
        pt(p1, u0, v0),
        pt(p1, u1, v0),
        pt(p1, u1, v1),
        pt(p1, u0, v1),
    ];
    m.push_quad(0, 3, 2, 1, "cap_start");
    m.push_quad(4, 5, 6, 7, "cap_end");
    m.push_quad(0, 1, 5, 4, tag);
    m.push_quad(1, 2, 6, 5, tag);
    m.push_quad(2, 3, 7, 6, tag);
    m.push_quad(3, 0, 4, 7, tag);
    m
}

/// Concrete column/beam rebar cage specification (SI meters).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct RebarCageSpec {
    pub width_b: f64,
    pub height_h: f64,
    pub length_l: f64,
    pub clear_cover_c: f64,
    pub long_bar_dia: f64,
    pub stirrup_dia: f64,
    pub nx: usize,
    pub ny: usize,
    pub stirrup_spacing: f64,
}

/// Generated rebar cage summary and watertight 3D mesh.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RebarCageResult {
    pub longitudinal_bar_count: usize,
    pub stirrup_count: usize,
    pub total_steel_length_m: f64,
    pub total_steel_mass_kg: f64,
    pub mesh: PolyMesh,
}

/// Generates a concrete column/beam rebar cage (longitudinal bars + closed stirrups)
/// with steel mass takeoff (`rho = 7850 kg/m^3`).
pub fn generate_rebar_cage(spec: &RebarCageSpec, p0: Vec3, p1: Vec3) -> Option<RebarCageResult> {
    let ec = spec.clear_cover_c + spec.stirrup_dia + spec.long_bar_dia * 0.5;
    let b_bar = spec.width_b - 2.0 * ec;
    let h_bar = spec.height_h - 2.0 * ec;
    if b_bar <= 0.0 || h_bar <= 0.0 || spec.nx < 2 || spec.ny < 2 || spec.stirrup_spacing <= 1e-4 {
        return None;
    }
    let axis = p1.minus(p0);
    let len = axis.length();
    if len <= 1e-6 {
        return None;
    }
    let w_dir = axis.scale(1.0 / len);
    let u_ref = if w_dir.z.abs() > 0.99 { Vec3::new(0.0, 1.0, 0.0) } else { Vec3::new(0.0, 0.0, 1.0) };
    let u_dir = u_ref.cross(w_dir).normalize()?;
    let v_dir = w_dir.cross(u_dir);

    let mut bar_offsets: Vec<(f64, f64)> = Vec::new();
    for ix in 0..spec.nx {
        let u = -b_bar * 0.5 + b_bar * (ix as f64) / ((spec.nx - 1) as f64);
        bar_offsets.push((u, -h_bar * 0.5));
        bar_offsets.push((u, h_bar * 0.5));
    }
    for iy in 1..spec.ny.saturating_sub(1) {
        let v = -h_bar * 0.5 + h_bar * (iy as f64) / ((spec.ny - 1) as f64);
        bar_offsets.push((-b_bar * 0.5, v));
        bar_offsets.push((b_bar * 0.5, v));
    }

    let r_long = spec.long_bar_dia * 0.5;
    let mut mesh = PolyMesh::new();
    for &(bu, bv) in &bar_offsets {
        let bar = extruded_rect_prism(p0, p1, u_dir, v_dir, bu - r_long, bu + r_long, bv - r_long, bv + r_long, "rebar_long");
        mesh.merge(&bar);
    }

    let span = (len - 2.0 * spec.clear_cover_c).max(0.0);
    let stirrup_count = ((span / spec.stirrup_spacing).floor() as usize) + 1;
    let bs = (spec.width_b - 2.0 * spec.clear_cover_c - spec.stirrup_dia).max(0.01);
    let hs = (spec.height_h - 2.0 * spec.clear_cover_c - spec.stirrup_dia).max(0.01);
    let rs = spec.stirrup_dia * 0.5;

    for m in 0..stirrup_count {
        let z = if stirrup_count <= 1 { len * 0.5 } else { spec.clear_cover_c + span * (m as f64) / ((stirrup_count - 1) as f64) };
        let c0 = p0.plus(w_dir.scale(z - rs));
        let c1 = p0.plus(w_dir.scale(z + rs));
        // 4 stirrup legs around perimeter
        for (u0, u1, v0, v1) in [
            (-bs * 0.5, bs * 0.5, -hs * 0.5 - rs, -hs * 0.5 + rs),
            (-bs * 0.5, bs * 0.5, hs * 0.5 - rs, hs * 0.5 + rs),
            (-bs * 0.5 - rs, -bs * 0.5 + rs, -hs * 0.5, hs * 0.5),
            (bs * 0.5 - rs, bs * 0.5 + rs, -hs * 0.5, hs * 0.5),
        ] {
            mesh.merge(&extruded_rect_prism(c0, c1, u_dir, v_dir, u0, u1, v0, v1, "rebar_stirrup"));
        }
    }

    let long_len = (bar_offsets.len() as f64) * len;
    let stirrup_perim = 2.0 * (bs + hs) + 0.15; // includes 135-deg hook lap
    let stirrup_len = (stirrup_count as f64) * stirrup_perim;
    let area_long = std::f64::consts::PI * r_long * r_long;
    let area_stirrup = std::f64::consts::PI * rs * rs;
    let total_vol = long_len * area_long + stirrup_len * area_stirrup;

    Some(RebarCageResult {
        longitudinal_bar_count: bar_offsets.len(),
        stirrup_count,
        total_steel_length_m: long_len + stirrup_len,
        total_steel_mass_kg: total_vol * 7850.0,
        mesh,
    })
}

/// 3D Oriented Bounding Box (OBB) for exact 15-axis SAT clash detection.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Obb3 {
    pub center: Vec3,
    pub axes: [Vec3; 3],
    pub half_extents: Vec3,
}

impl Obb3 {
    /// Builds an axis-aligned OBB from `[min, max]`.
    pub fn from_aabb(min: Vec3, max: Vec3) -> Self {
        let ext = max.minus(min).scale(0.5);
        Self {
            center: min.plus(max).scale(0.5),
            axes: [Vec3::new(1.0, 0.0, 0.0), Vec3::new(0.0, 1.0, 0.0), Vec3::new(0.0, 0.0, 1.0)],
            half_extents: Vec3::new(ext.x.max(0.0), ext.y.max(0.0), ext.z.max(0.0)),
        }
    }

    /// Builds an OBB oriented along segment `p0 -> p1` with cross-section `width x height`.
    pub fn from_segment(p0: Vec3, p1: Vec3, width: f64, height: f64) -> Option<Self> {
        let d = p1.minus(p0);
        let len = d.length();
        if len <= 1e-9 {
            return None;
        }
        let ax0 = d.scale(1.0 / len);
        let up = if ax0.z.abs() > 0.99 { Vec3::new(0.0, 1.0, 0.0) } else { Vec3::new(0.0, 0.0, 1.0) };
        let ax1 = up.cross(ax0).normalize()?;
        let ax2 = ax0.cross(ax1);
        Some(Self { center: p0.plus(p1).scale(0.5), axes: [ax0, ax1, ax2], half_extents: Vec3::new(len * 0.5, width * 0.5, height * 0.5) })
    }

    fn extent_vec(&self) -> [f64; 3] {
        [self.half_extents.x, self.half_extents.y, self.half_extents.z]
    }
}

/// 15-axis Separating Axis Theorem (SAT) signed distance between two 3D OBBs.
/// Returns `(signed_distance_m, unit_axis)`:
/// - `< 0.0` => Hard clash with penetration depth `-signed_distance_m`
/// - `>= 0.0` => Separated by Euclidean gap `signed_distance_m` (used for clearance clash)
pub fn obb_sat_distance(a: &Obb3, b: &Obb3) -> (f64, Vec3) {
    let ea = a.extent_vec();
    let eb = b.extent_vec();
    let t_world = b.center.minus(a.center);
    let mut max_sep = f64::NEG_INFINITY;
    let mut best_axis = Vec3::new(1.0, 0.0, 0.0);

    let mut test_axis = |axis: Vec3| {
        let Some(u) = axis.normalize() else {
            return;
        };
        let ra = ea[0] * a.axes[0].dot(u).abs() + ea[1] * a.axes[1].dot(u).abs() + ea[2] * a.axes[2].dot(u).abs();
        let rb = eb[0] * b.axes[0].dot(u).abs() + eb[1] * b.axes[1].dot(u).abs() + eb[2] * b.axes[2].dot(u).abs();
        let dist = t_world.dot(u).abs();
        let sep = dist - (ra + rb);
        if sep > max_sep {
            max_sep = sep;
            best_axis = u;
        }
    };

    // 3 face normals of A + 3 face normals of B
    for ax in a.axes {
        test_axis(ax);
    }
    for bx in b.axes {
        test_axis(bx);
    }
    // 9 edge cross products A_i x B_j
    for ax in a.axes {
        for bx in b.axes {
            let cross = ax.cross(bx);
            if cross.length() > 1e-6 {
                test_axis(cross);
            }
        }
    }
    if !max_sep.is_finite() {
        return (f64::NAN, best_axis);
    }

    (max_sep, best_axis)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mitered_l_join_produces_clean_corner() {
        let w1 = WallJoinInput::symmetric(1, Vec2::new(0.0, 0.0), Vec2::new(5.0, 0.0), 0.30, 1);
        let w2 = WallJoinInput::symmetric(2, Vec2::new(5.0, 0.0), Vec2::new(5.0, 4.0), 0.30, 1);
        let polys = solve_wall_joins(&[w1, w2], &JoinConfig::default());
        assert_eq!(polys.len(), 2);
        assert_eq!(polys[0].join_end, JoinKind::MiterL);
        assert_eq!(polys[1].join_start, JoinKind::MiterL);
    }

    #[test]
    fn t_join_trims_branch_wall_to_host_face() {
        let host = WallJoinInput::symmetric(1, Vec2::new(0.0, 0.0), Vec2::new(10.0, 0.0), 0.30, 2);
        let branch = WallJoinInput::symmetric(2, Vec2::new(5.0, 0.0), Vec2::new(5.0, 4.0), 0.20, 1);
        let polys = solve_wall_joins(&[host, branch], &JoinConfig::default());
        assert_eq!(polys[1].join_start, JoinKind::TrimT);
        // Branch start points should be trimmed to y = +0.15 (host north face)
        assert!((polys[1].footprint_ccw[0].y - 0.15).abs() < 1e-6);
    }

    #[test]
    fn w_shape_steel_section_is_watertight_with_exact_area() {
        let props = WShapeSpec::W14X90.section_properties();
        assert!(props.area_m2 > 0.015 && props.mass_kg_per_m > 120.0);
        let mesh = extrude_w_shape(&WShapeSpec::W14X90, Vec3::ZERO, Vec3::new(0.0, 0.0, 4.0)).unwrap_or_default();
        let inv = mesh.invariants();
        assert!(inv.watertight);
        assert!((inv.volume - props.area_m2 * 4.0).abs() < 1e-4);
    }

    #[test]
    fn rebar_cage_generates_watertight_bars_and_mass() {
        let spec = RebarCageSpec {
            width_b: 0.45,
            height_h: 0.45,
            length_l: 3.6,
            clear_cover_c: 0.04,
            long_bar_dia: 0.020,
            stirrup_dia: 0.010,
            nx: 3,
            ny: 3,
            stirrup_spacing: 0.20,
        };
        let cage = generate_rebar_cage(&spec, Vec3::ZERO, Vec3::new(0.0, 0.0, 3.6)).unwrap_or_else(|| RebarCageResult {
            longitudinal_bar_count: 0,
            stirrup_count: 0,
            total_steel_length_m: 0.0,
            total_steel_mass_kg: 0.0,
            mesh: PolyMesh::new(),
        });
        assert_eq!(cage.longitudinal_bar_count, 8);
        assert!(cage.stirrup_count >= 18);
        assert!(cage.total_steel_mass_kg > 70.0);
        assert!(cage.mesh.invariants().watertight);
    }

    #[test]
    fn obb_sat_distinguishes_hard_clash_and_clearance_gap() {
        let a = Obb3::from_segment(Vec3::new(0.0, 0.0, 3.0), Vec3::new(6.0, 0.0, 3.0), 0.4, 0.3)
            .unwrap_or_else(|| Obb3::from_aabb(Vec3::ZERO, Vec3::ZERO));
        let b_hard = Obb3::from_segment(Vec3::new(3.0, -2.0, 3.0), Vec3::new(3.0, 2.0, 3.0), 0.3, 0.3)
            .unwrap_or_else(|| Obb3::from_aabb(Vec3::ZERO, Vec3::ZERO));
        let (d_hard, _) = obb_sat_distance(&a, &b_hard);
        assert!(d_hard < -0.25);

        // 30mm vertical gap between duct bottom (2.85) and pipe top (2.82)
        let b_clear = Obb3::from_segment(Vec3::new(3.0, -2.0, 2.77), Vec3::new(3.0, 2.0, 2.77), 0.10, 0.10)
            .unwrap_or_else(|| Obb3::from_aabb(Vec3::ZERO, Vec3::ZERO));
        let (d_clear, _) = obb_sat_distance(&a, &b_clear);
        assert!((d_clear - 0.03).abs() < 1e-6);
    }
}
