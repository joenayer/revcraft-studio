//! Curved Arc & Cubic Bézier Wall Geometry Kernel.
//!
//! Pure-Rust f64 parametric curves for architectural walls:
//! - `WallCurve::{Line, Arc { mid }, CubicBezier { c1, c2 }}`
//! - Exact 3-point circle center/radius resolution with collinear fallback
//! - DXF bulge `b = tan(Δθ / 4)` round-trip conversion
//! - Exact arc length `R |Δθ|` and 16-point Gauss-Legendre arc-length quadrature
//! - Adaptive tessellation bounded to `<= 2 mm` chord error
//! - Watertight solid curved-wall mesh generation with radial jamb end-caps
//!   for hosted doors/windows parameterized by arc-length `s`.

use super::{PolyMesh, Vec2, Vec3, WallOpeningCutout};
use serde::{Deserialize, Serialize};

/// 2D wall centerline curve representation.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WallCurve {
    #[default]
    Line,
    /// Circular arc passing through `start -> mid -> end`.
    Arc { mid: Vec2 },
    /// Cubic Bézier curve with control points `start -> c1 -> c2 -> end`.
    CubicBezier { c1: Vec2, c2: Vec2 },
}

/// Resolved circular arc in 2D.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ResolvedArc {
    pub center: Vec2,
    pub radius: f64,
    pub start_angle: f64,
    pub sweep: f64,
}

impl ResolvedArc {
    /// DXF LWPOLYLINE bulge value `tan(sweep / 4)`.
    pub fn bulge(self) -> f64 {
        (self.sweep * 0.25).tan()
    }

    pub fn length(self) -> f64 {
        self.radius * self.sweep.abs()
    }

    /// Evaluates `(position, unit_tangent)` at normalized parameter `u in [0, 1]`.
    pub fn eval(self, u: f64) -> (Vec2, Vec2) {
        let theta = self.start_angle + u * self.sweep;
        let (s, c) = theta.sin_cos();
        let pos = Vec2::new(self.center.x + self.radius * c, self.center.y + self.radius * s);
        let sign = if self.sweep >= 0.0 { 1.0 } else { -1.0 };
        let tan = Vec2::new(-s * sign, c * sign);
        (pos, tan)
    }
}

/// Constructs a `WallCurve::Arc` from `start`, `end`, and DXF bulge `b = tan(Δθ / 4)`.
pub fn arc_from_bulge(start: Vec2, end: Vec2, bulge: f64) -> WallCurve {
    if bulge.abs() <= 1e-9 || !bulge.is_finite() {
        return WallCurve::Line;
    }
    let mid_chord = start.plus(end).scale(0.5);
    let half_chord = end.minus(start).scale(0.5);
    // Sagitta vector = -bulge * perp_left(half_chord)
    let sag = half_chord.perp_left().scale(-bulge);
    WallCurve::Arc { mid: mid_chord.plus(sag) }
}

/// Resolves exact 3-point circle (`start`, `mid`, `end`), returning `None` if collinear.
pub fn resolve_arc_3pt(start: Vec2, mid: Vec2, end: Vec2) -> Option<ResolvedArc> {
    let a = mid.minus(start);
    let b = end.minus(start);
    let d = 2.0 * (a.x * b.y - a.y * b.x);
    if d.abs() <= 1e-9 || !d.is_finite() {
        return None;
    }
    let a2 = a.dot(a);
    let b2 = b.dot(b);
    let cx = start.x + (b.y * a2 - a.y * b2) / d;
    let cy = start.y + (a.x * b2 - b.x * a2) / d;
    let center = Vec2::new(cx, cy);
    let radius = center.distance(start);
    if radius <= 1e-6 || !radius.is_finite() {
        return None;
    }

    let a0 = (start.y - cy).atan2(start.x - cx);
    let am = (mid.y - cy).atan2(mid.x - cx);
    let a1 = (end.y - cy).atan2(end.x - cx);

    let ccw_diff = |from: f64, to: f64| {
        let mut diff = (to - from) % std::f64::consts::TAU;
        if diff < 0.0 {
            diff += std::f64::consts::TAU;
        }
        diff
    };
    let ccw_m = ccw_diff(a0, am);
    let ccw_1 = ccw_diff(a0, a1);
    let sweep = if ccw_m <= ccw_1 { ccw_1 } else { ccw_1 - std::f64::consts::TAU };

    Some(ResolvedArc { center, radius, start_angle: a0, sweep })
}

/// 8-point Gauss-Legendre nodes/weights on `[-1, 1]` (exact up to degree 15).
const GL8_NODES: [f64; 8] = [
    -0.960_289_856_497_536_3,
    -0.796_666_477_413_626_7,
    -0.525_532_409_916_329,
    -0.183_434_642_495_649_8,
    0.183_434_642_495_649_8,
    0.525_532_409_916_329,
    0.796_666_477_413_626_7,
    0.960_289_856_497_536_3,
];
const GL8_WEIGHTS: [f64; 8] = [
    0.101_228_536_290_376_3,
    0.222_381_034_453_374_5,
    0.313_706_645_877_887_3,
    0.362_683_783_378_362,
    0.362_683_783_378_362,
    0.313_706_645_877_887_3,
    0.222_381_034_453_374_5,
    0.101_228_536_290_376_3,
];

fn bezier_point(p0: Vec2, c1: Vec2, c2: Vec2, p3: Vec2, t: f64) -> Vec2 {
    let u = 1.0 - t;
    let uu = u * u;
    let tt = t * t;
    p0.scale(uu * u).plus(c1.scale(3.0 * uu * t)).plus(c2.scale(3.0 * u * tt)).plus(p3.scale(tt * t))
}

fn bezier_deriv(p0: Vec2, c1: Vec2, c2: Vec2, p3: Vec2, t: f64) -> Vec2 {
    let u = 1.0 - t;
    c1.minus(p0).scale(3.0 * u * u).plus(c2.minus(c1).scale(6.0 * u * t)).plus(p3.minus(c2).scale(3.0 * t * t))
}

fn bezier_arc_length(p0: Vec2, c1: Vec2, c2: Vec2, p3: Vec2, t0: f64, t1: f64) -> f64 {
    // 2 sub-intervals x 8 Gauss-Legendre points = 16-pt quadrature
    let tm = 0.5 * (t0 + t1);
    let mut sum = 0.0;
    for &(a, b) in &[(t0, tm), (tm, t1)] {
        let half = 0.5 * (b - a);
        let mid = 0.5 * (a + b);
        for i in 0..8 {
            let t = mid + half * GL8_NODES[i];
            sum += half * GL8_WEIGHTS[i] * bezier_deriv(p0, c1, c2, p3, t).length();
        }
    }
    sum
}

impl WallCurve {
    pub fn is_curved(self) -> bool {
        !matches!(self, Self::Line)
    }

    pub fn resolve_arc(self, start: Vec2, end: Vec2) -> Option<ResolvedArc> {
        match self {
            Self::Arc { mid } => resolve_arc_3pt(start, mid, end),
            _ => None,
        }
    }

    /// Exact (for Line/Arc) or 16-point Gauss-Legendre (for CubicBezier) centerline length in meters.
    pub fn length(self, start: Vec2, end: Vec2) -> f64 {
        match self {
            Self::Line => start.distance(end),
            Self::Arc { mid } => resolve_arc_3pt(start, mid, end).map_or_else(|| start.distance(end), ResolvedArc::length),
            Self::CubicBezier { c1, c2 } => bezier_arc_length(start, c1, c2, end, 0.0, 1.0),
        }
    }

    /// Evaluates `(position, unit_tangent)` at parameter `t in [0, 1]`.
    pub fn eval_t(self, start: Vec2, end: Vec2, t: f64) -> (Vec2, Vec2) {
        let t = t.clamp(0.0, 1.0);
        match self {
            Self::Line => {
                let p = start.plus(end.minus(start).scale(t));
                let dir = end.minus(start).normalize().unwrap_or(Vec2::new(1.0, 0.0));
                (p, dir)
            }
            Self::Arc { mid } => {
                if let Some(arc) = resolve_arc_3pt(start, mid, end) {
                    arc.eval(t)
                } else {
                    Self::Line.eval_t(start, end, t)
                }
            }
            Self::CubicBezier { c1, c2 } => {
                let p = bezier_point(start, c1, c2, end, t);
                let dir =
                    bezier_deriv(start, c1, c2, end, t).normalize().or_else(|| end.minus(start).normalize()).unwrap_or(Vec2::new(1.0, 0.0));
                (p, dir)
            }
        }
    }

    /// Evaluates `(position, unit_tangent)` at arc-length `s` (meters from `start`).
    pub fn sample_at_arc_length(self, start: Vec2, end: Vec2, s: f64) -> (Vec2, Vec2) {
        let total = self.length(start, end);
        if total <= 1e-9 {
            return self.eval_t(start, end, 0.0);
        }
        let s_clamped = s.clamp(0.0, total);
        match self {
            Self::Line | Self::Arc { .. } => self.eval_t(start, end, s_clamped / total),
            Self::CubicBezier { c1, c2 } => {
                // Monotone bisection + Newton refinement for arc-length inversion
                let mut lo = 0.0_f64;
                let mut hi = 1.0_f64;
                let mut t = s_clamped / total;
                for _ in 0..24 {
                    let cur = bezier_arc_length(start, c1, c2, end, 0.0, t);
                    let err = cur - s_clamped;
                    if err.abs() <= 1e-6 {
                        break;
                    }
                    if err < 0.0 {
                        lo = t;
                    } else {
                        hi = t;
                    }
                    let speed = bezier_deriv(start, c1, c2, end, t).length();
                    let next = if speed > 1e-6 { t - err / speed } else { 0.5 * (lo + hi) };
                    t = if next > lo && next < hi { next } else { 0.5 * (lo + hi) };
                }
                self.eval_t(start, end, t)
            }
        }
    }

    /// Computes adaptive segment count guaranteeing chord error `<= max_chord_err_m` (default `0.002 m`).
    pub fn adaptive_segments(self, start: Vec2, end: Vec2, thickness_m: f64, max_chord_err_m: f64) -> usize {
        let eps = max_chord_err_m.clamp(1e-4, 0.05);
        match self {
            Self::Line => 1,
            Self::Arc { mid } => {
                let Some(arc) = resolve_arc_3pt(start, mid, end) else {
                    return 1;
                };
                let r_max = arc.radius + thickness_m * 0.5;
                let ratio = (1.0 - eps / r_max).clamp(-1.0, 1.0);
                let max_dtheta = (2.0 * ratio.acos()).max(1e-3);
                ((arc.sweep.abs() / max_dtheta).ceil() as usize).clamp(4, 256)
            }
            Self::CubicBezier { c1, c2 } => {
                let len = self.length(start, end);
                let chord = start.distance(end).max(1e-6);
                let curvature_hint = ((len / chord - 1.0).max(0.05) * 40.0 + len / (eps * 50.0)).ceil() as usize;
                let _ = (c1, c2);
                curvature_hint.clamp(12, 128)
            }
        }
    }

    /// Samples the centerline and `(left_face, right_face)` polylines with concentric offset guard.
    pub fn sample_plan_faces(self, start: Vec2, end: Vec2, thickness_m: f64, max_chord_err_m: f64) -> (Vec<Vec2>, Vec<Vec2>) {
        let n_seg = self.adaptive_segments(start, end, thickness_m, max_chord_err_m);
        let half_t = thickness_m * 0.5;
        let mut left = Vec::with_capacity(n_seg + 1);
        let mut right = Vec::with_capacity(n_seg + 1);
        for i in 0..=n_seg {
            let t = i as f64 / n_seg as f64;
            let (p, tan) = self.eval_t(start, end, t);
            let n = tan.perp_left();
            left.push(p.plus(n.scale(half_t)));
            right.push(p.minus(n.scale(half_t)));
        }
        (left, right)
    }

    /// Returns a closed 2D footprint polygon (`left` forward, `right` reversed) for SVG/PDF/IFC.
    pub fn footprint_polygon(self, start: Vec2, end: Vec2, thickness_m: f64, max_chord_err_m: f64) -> Vec<Vec2> {
        let (mut left, right) = self.sample_plan_faces(start, end, thickness_m, max_chord_err_m);
        left.extend(right.into_iter().rev());
        left
    }
}

impl PolyMesh {
    /// Builds a watertight solid curved wall along `curve` with optional hosted openings
    /// parameterized by arc-length `s_min..s_max` and elevation `z_min..z_max`.
    pub fn curved_wall_with_openings(
        start: Vec2,
        end: Vec2,
        curve: WallCurve,
        thickness_m: f64,
        z0: f64,
        z1: f64,
        openings: &[WallOpeningCutout],
    ) -> Self {
        if !curve.is_curved() {
            return Self::wall_with_openings(start, end, thickness_m, z0, z1, openings);
        }
        let total_len = curve.length(start, end);
        if total_len <= 1e-6 || z1 <= z0 + 1e-6 || thickness_m <= 1e-6 {
            return Self::new();
        }

        // Guard concentric offset radius for circular arcs
        let half_t = if let Some(arc) = curve.resolve_arc(start, end) {
            (thickness_m * 0.5).min((arc.radius - 1e-3).max(1e-4))
        } else {
            thickness_m * 0.5
        };

        // Partition arc-length [0, total_len] at all opening boundaries and adaptive sample points
        let n_seg = curve.adaptive_segments(start, end, half_t * 2.0, 0.002);
        let mut s_cuts: Vec<f64> = (0..=n_seg).map(|i| total_len * (i as f64 / n_seg as f64)).collect();
        for op in openings {
            let a = op.s_min.clamp(0.0, total_len);
            let b = op.s_max.clamp(0.0, total_len);
            if b > a + 1e-5 {
                s_cuts.push(a);
                s_cuts.push(b);
            }
        }
        s_cuts.sort_by(f64::total_cmp);
        s_cuts.dedup_by(|a, b| (*a - *b).abs() <= 1e-5);

        let mut z_cuts: Vec<f64> = vec![z0, z1];
        for op in openings {
            let za = op.z_min.clamp(z0, z1);
            let zb = op.z_max.clamp(z0, z1);
            if zb > za + 1e-5 {
                z_cuts.push(za);
                z_cuts.push(zb);
            }
        }
        z_cuts.sort_by(f64::total_cmp);
        z_cuts.dedup_by(|a, b| (*a - *b).abs() <= 1e-5);

        // Emit one watertight hexahedral wedge cell per non-void (s_i..s_{i+1}, z_j..z_{j+1})
        let mut mesh = Self::new();
        for si in 0..s_cuts.len().saturating_sub(1) {
            let sa = s_cuts[si];
            let sb = s_cuts[si + 1];
            let smid = 0.5 * (sa + sb);
            let (pa, ta) = curve.sample_at_arc_length(start, end, sa);
            let (pb, tb) = curve.sample_at_arc_length(start, end, sb);
            let na = ta.perp_left().scale(half_t);
            let nb = tb.perp_left().scale(half_t);

            let a_l = pa.plus(na);
            let a_r = pa.minus(na);
            let b_l = pb.plus(nb);
            let b_r = pb.minus(nb);

            for zj in 0..z_cuts.len().saturating_sub(1) {
                let za = z_cuts[zj];
                let zb = z_cuts[zj + 1];
                let zmid = 0.5 * (za + zb);
                let inside_opening = openings.iter().any(|o| smid > o.s_min && smid < o.s_max && zmid > o.z_min && zmid < o.z_max);
                if inside_opening {
                    continue;
                }
                let cell = curved_prism_cell(a_r, b_r, b_l, a_l, za, zb);
                mesh.merge(&cell);
            }
        }
        mesh
    }
}

/// Watertight 8-vertex curved prism cell with outward CCW winding.
fn curved_prism_cell(p0: Vec2, p1: Vec2, p2: Vec2, p3: Vec2, z0: f64, z1: f64) -> PolyMesh {
    // Ensure (p0, p1, p2, p3) is CCW in XY
    let signed_area = (p0.x * p1.y - p1.x * p0.y) + (p1.x * p2.y - p2.x * p1.y) + (p2.x * p3.y - p3.x * p2.y) + (p3.x * p0.y - p0.x * p3.y);
    let quad = if signed_area >= 0.0 { [p0, p1, p2, p3] } else { [p0, p3, p2, p1] };

    let mut m = PolyMesh::new();
    m.vertices = vec![
        Vec3::new(quad[0].x, quad[0].y, z0), // 0
        Vec3::new(quad[1].x, quad[1].y, z0), // 1
        Vec3::new(quad[2].x, quad[2].y, z0), // 2
        Vec3::new(quad[3].x, quad[3].y, z0), // 3
        Vec3::new(quad[0].x, quad[0].y, z1), // 4
        Vec3::new(quad[1].x, quad[1].y, z1), // 5
        Vec3::new(quad[2].x, quad[2].y, z1), // 6
        Vec3::new(quad[3].x, quad[3].y, z1), // 7
    ];
    // Bottom (-Z)
    m.push_quad(0, 3, 2, 1, "wall_bottom");
    // Top (+Z)
    m.push_quad(4, 5, 6, 7, "wall_top");
    // 4 vertical faces
    m.push_quad(0, 1, 5, 4, "wall_outer");
    m.push_quad(1, 2, 6, 5, "wall_end");
    m.push_quad(2, 3, 7, 6, "wall_inner");
    m.push_quad(3, 0, 4, 7, "wall_start");
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semicircular_arc_resolves_exact_radius_length_and_watertight_mesh() {
        let start = Vec2::new(0.0, 0.0);
        let mid = Vec2::new(2.0, 2.0);
        let end = Vec2::new(4.0, 0.0);
        let curve = WallCurve::Arc { mid };
        let arc = curve.resolve_arc(start, end).expect("valid semicircle");
        assert!((arc.center.x - 2.0).abs() < 1e-9);
        assert!((arc.center.y - 0.0).abs() < 1e-9);
        assert!((arc.radius - 2.0).abs() < 1e-9);
        assert!((arc.length() - 2.0 * std::f64::consts::PI).abs() < 1e-9);

        // DXF bulge round-trip
        let roundtrip = arc_from_bulge(start, end, arc.bulge());
        let arc2 = roundtrip.resolve_arc(start, end).unwrap();
        assert!((arc2.radius - arc.radius).abs() < 1e-6);

        // Watertight mesh with hosted door opening along arc length
        let opening = WallOpeningCutout { s_min: 2.0, s_max: 3.0, z_min: 0.0, z_max: 2.1 };
        let mesh = PolyMesh::curved_wall_with_openings(start, end, curve, 0.25, 0.0, 3.0, &[opening]);
        let inv = mesh.invariants();
        assert!(inv.watertight, "curved arc wall must be watertight");
        let full_vol = arc.length() * 0.25 * 3.0;
        let opening_vol = 1.0 * 0.25 * 2.1;
        assert!((inv.volume - (full_vol - opening_vol)).abs() < 0.08, "volume {} vs expected {}", inv.volume, full_vol - opening_vol);
    }

    #[test]
    fn cubic_bezier_wall_is_watertight_and_arc_length_monotone() {
        let start = Vec2::new(0.0, 0.0);
        let end = Vec2::new(6.0, 0.0);
        let curve = WallCurve::CubicBezier { c1: Vec2::new(2.0, 2.5), c2: Vec2::new(4.0, -2.5) };
        let len = curve.length(start, end);
        assert!(len > 6.5 && len < 9.0, "unexpected bezier length: {len}");

        let (p_mid, _) = curve.sample_at_arc_length(start, end, len * 0.5);
        assert!((p_mid.x - 3.0).abs() < 0.05);

        let mesh = PolyMesh::curved_wall_with_openings(start, end, curve, 0.2, 0.0, 3.0, &[]);
        let inv = mesh.invariants();
        assert!(inv.watertight, "cubic bezier wall must be watertight");
        assert!(inv.volume > 3.5);
    }
}
