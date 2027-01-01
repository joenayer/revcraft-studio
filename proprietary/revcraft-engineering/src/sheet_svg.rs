//! Pure-Rust 2D Architectural Floor Plan & Titleblock SVG Drafter.
//! Renders cut-plane walls with hatching, door swings, window glazing, grid
//! bubbles, room area tags, structural columns, MEP overlays, and titleblock.

use crate::bim::BimModel;
use crate::geom::WallCurve;
use crate::geom::hlr::{EdgeKind, HlrConfig, VisibilityMode, compute_hlr};
use crate::sheet_pdf::ViewPreset;
use std::fmt::Write as _;

/// Renders a crisp architectural 2D floor plan SVG with titleblock.
pub fn draw_floor_plan_svg(model: &BimModel, level_filter: Option<&str>) -> String {
    let width_px = 1200.0_f64;
    let height_px = 860.0_f64;
    let pad = 90.0_f64;

    // Determine 2D extents (scoped to level_filter when set, with unfiltered fallback)
    let mut min_x = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    let mut has_bounds = false;
    {
        let mut extend = |x: f64, y: f64| {
            min_x = min_x.min(x);
            max_x = max_x.max(x);
            min_y = min_y.min(y);
            max_y = max_y.max(y);
            has_bounds = true;
        };
        let matches_level = |lvl: &str| level_filter.is_none_or(|lf| lvl == lf);
        for w in model.walls.values().filter(|w| matches_level(&w.level)) {
            extend(w.start.x, w.start.y);
            extend(w.end.x, w.end.y);
            match w.curve {
                WallCurve::Arc { mid } => extend(mid.x, mid.y),
                WallCurve::CubicBezier { c1, c2 } => {
                    extend(c1.x, c1.y);
                    extend(c2.x, c2.y);
                }
                WallCurve::Line => {}
            }
        }
        for r in model.rooms.values().filter(|r| matches_level(&r.level)) {
            for p in &r.boundary {
                extend(p.x, p.y);
            }
        }
        for fl in model.floors.values().filter(|fl| matches_level(&fl.level)) {
            for p in &fl.boundary {
                extend(p.x, p.y);
            }
        }
    }
    if !has_bounds {
        let mut extend = |x: f64, y: f64| {
            min_x = min_x.min(x);
            max_x = max_x.max(x);
            min_y = min_y.min(y);
            max_y = max_y.max(y);
        };
        for w in model.walls.values() {
            extend(w.start.x, w.start.y);
            extend(w.end.x, w.end.y);
        }
        for fl in model.floors.values() {
            for p in &fl.boundary {
                extend(p.x, p.y);
            }
        }
    }
    for g in model.grids.values() {
        min_x = min_x.min(g.start.x).min(g.end.x);
        max_x = max_x.max(g.start.x).max(g.end.x);
        min_y = min_y.min(g.start.y).min(g.end.y);
        max_y = max_y.max(g.start.y).max(g.end.y);
    }
    if !min_x.is_finite() {
        min_x = 0.0;
        max_x = 10.0;
        min_y = 0.0;
        max_y = 10.0;
    }
    let span_x = (max_x - min_x).max(1.0);
    let span_y = (max_y - min_y).max(1.0);
    let scale = ((width_px - 2.0 * pad) / span_x).min((height_px - 2.0 * pad - 70.0) / span_y);
    let sx = |x: f64| pad + (x - min_x) * scale;
    let sy = |y: f64| (height_px - pad - 70.0) - (y - min_y) * scale;

    let active_level = level_filter.map(String::from).or_else(|| model.levels.keys().next().cloned()).unwrap_or_else(|| "ALL".to_string());

    let mut out = String::with_capacity(8192);
    let _ = writeln!(
        out,
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {width_px} {height_px}\" width=\"{width_px}\" height=\"{height_px}\">"
    );
    let _ = writeln!(
        out,
        "<defs><pattern id=\"wallHatch\" width=\"6\" height=\"6\" patternUnits=\"userSpaceOnUse\" patternTransform=\"rotate(45)\"><rect width=\"6\" height=\"6\" fill=\"#CBD5E1\"/><line x1=\"0\" y1=\"0\" x2=\"0\" y2=\"6\" stroke=\"#475569\" stroke-width=\"0.6\"/></pattern></defs>"
    );
    let _ = writeln!(
        out,
        "<rect width=\"100%\" height=\"100%\" fill=\"#FAF9F6\"/><rect x=\"16\" y=\"16\" width=\"{}\" height=\"{}\" fill=\"none\" stroke=\"#1E242B\" stroke-width=\"2\"/>",
        width_px - 32.0,
        height_px - 32.0
    );

    // Rooms (subtle tint + tag)
    for r in model.rooms.values() {
        if let Some(lf) = level_filter
            && r.level != lf
        {
            continue;
        }
        if r.boundary.len() >= 3 {
            let pts: Vec<String> = r.boundary.iter().map(|p| format!("{:.1},{:.1}", sx(p.x), sy(p.y))).collect();
            let _ = writeln!(out, "<polygon points=\"{}\" fill=\"#E6F0EC\" fill-opacity=\"0.55\" stroke=\"none\"/>", pts.join(" "));
            let c = r.centroid();
            let _ = writeln!(
                out,
                "<text x=\"{:.1}\" y=\"{:.1}\" font-family=\"monospace\" font-size=\"12\" text-anchor=\"middle\" fill=\"#1E242B\" font-weight=\"bold\">{} {}</text>",
                sx(c.x),
                sy(c.y) - 4.0,
                escape_xml(&r.number),
                escape_xml(&r.name)
            );
            let _ = writeln!(
                out,
                "<text x=\"{:.1}\" y=\"{:.1}\" font-family=\"monospace\" font-size=\"10\" text-anchor=\"middle\" fill=\"#4A5568\">{:.1} m²</text>",
                sx(c.x),
                sy(c.y) + 12.0,
                r.area_m2()
            );
        }
    }

    // Grids + Bubbles
    for g in model.grids.values() {
        let (x0, y0, x1, y1) = (sx(g.start.x), sy(g.start.y), sx(g.end.x), sy(g.end.y));
        let _ = writeln!(
            out,
            "<line x1=\"{x0:.1}\" y1=\"{y0:.1}\" x2=\"{x1:.1}\" y2=\"{y1:.1}\" stroke=\"#8A94A6\" stroke-width=\"1\" stroke-dasharray=\"8,4,2,4\"/>"
        );
        let _ = writeln!(
            out,
            "<circle cx=\"{x0:.1}\" cy=\"{y0:.1}\" r=\"12\" fill=\"#FAF9F6\" stroke=\"#1E242B\" stroke-width=\"1.2\"/><text x=\"{x0:.1}\" y=\"{:.1}\" font-family=\"monospace\" font-size=\"11\" text-anchor=\"middle\" fill=\"#1E242B\">{}</text>",
            y0 + 4.0,
            escape_xml(&g.name)
        );
    }

    // Walls (cut-plane double line + hatch; supports straight, arc & cubic Bezier walls)
    for w in model.walls.values() {
        if let Some(lf) = level_filter
            && w.level != lf
        {
            continue;
        }
        let fill = if w.is_curtain { "#BCE3FA" } else { "url(#wallHatch)" };
        match w.curve {
            WallCurve::Arc { mid } => {
                // Quadratic Bezier passing through `mid` at t=0.5 has control point Q = 2*mid - 0.5*(start + end).
                let ctrl = mid.scale(2.0).minus(w.start.plus(w.end).scale(0.5));
                let half_t = (0.5 * w.thickness_m).max(0.02);
                let chord = w.end.minus(w.start);
                let n0 = ctrl
                    .minus(w.start)
                    .normalize()
                    .or_else(|| chord.normalize())
                    .map_or(crate::geom::Vec2::new(0.0, 1.0), |t| t.perp_left());
                let n1 =
                    w.end.minus(ctrl).normalize().or_else(|| chord.normalize()).map_or(crate::geom::Vec2::new(0.0, 1.0), |t| t.perp_left());
                let nm = chord.normalize().map_or(n0, |t| t.perp_left());
                let os = w.start.plus(n0.scale(half_t));
                let oe = w.end.plus(n1.scale(half_t));
                let oc = ctrl.plus(nm.scale(half_t));
                let is_ = w.start.minus(n0.scale(half_t));
                let ie = w.end.minus(n1.scale(half_t));
                let ic = ctrl.minus(nm.scale(half_t));
                let _ = writeln!(
                    out,
                    "<path data-poche=\"wall\" data-wall-curve=\"arc\" d=\"M {:.1} {:.1} Q {:.1} {:.1} {:.1} {:.1} L {:.1} {:.1} Q {:.1} {:.1} {:.1} {:.1} Z\" fill=\"{fill}\" stroke=\"#0F172A\" stroke-width=\"2.2\"/>",
                    sx(os.x),
                    sy(os.y),
                    sx(oc.x),
                    sy(oc.y),
                    sx(oe.x),
                    sy(oe.y),
                    sx(ie.x),
                    sy(ie.y),
                    sx(ic.x),
                    sy(ic.y),
                    sx(is_.x),
                    sy(is_.y),
                );
            }
            WallCurve::CubicBezier { .. } => {
                let pts = w.curve.footprint_polygon(w.start, w.end, w.thickness_m, 0.005);
                if pts.len() >= 3 {
                    let mut d = format!("M {:.1} {:.1}", sx(pts[0].x), sy(pts[0].y));
                    for p in &pts[1..] {
                        let _ = write!(d, " L {:.1} {:.1}", sx(p.x), sy(p.y));
                    }
                    d.push_str(" Z");
                    let _ = writeln!(
                        out,
                        "<path data-poche=\"wall\" data-wall-curve=\"bezier\" d=\"{d}\" fill=\"{fill}\" stroke=\"#0F172A\" stroke-width=\"2.2\"/>"
                    );
                }
            }
            WallCurve::Line => {
                let pts = w.curve.footprint_polygon(w.start, w.end, w.thickness_m, 0.005);
                if pts.len() >= 3 {
                    let pstr: Vec<String> = pts.iter().map(|p| format!("{:.1},{:.1}", sx(p.x), sy(p.y))).collect();
                    let _ = writeln!(
                        out,
                        "<polygon data-poche=\"wall\" points=\"{}\" fill=\"{fill}\" stroke=\"#0F172A\" stroke-width=\"2.2\"/>",
                        pstr.join(" ")
                    );
                }
            }
        }
    }

    // Doors (jamb break in wall poche + jamb caps + door leaf + 90-deg swing arc)
    for d in model.doors.values() {
        if let Some(w) = model.walls.get(&d.host_wall) {
            if let Some(lf) = level_filter
                && w.level != lf
            {
                continue;
            }
            if let Some(dir) = w.end.minus(w.start).normalize() {
                let p0 = w.start.plus(dir.scale(d.offset_along_wall_m));
                let p1 = w.start.plus(dir.scale(d.offset_along_wall_m + d.width_m));
                let perp = dir.perp_left();
                let half_t = (0.5 * w.thickness_m).max(0.05);
                let swing_n = perp.scale(if d.swing_left { d.width_m } else { -d.width_m });
                let tip = p0.plus(swing_n);
                // Clear break in wall poche
                let _ = writeln!(
                    out,
                    "<line data-symbol=\"door-break\" x1=\"{:.1}\" y1=\"{:.1}\" x2=\"{:.1}\" y2=\"{:.1}\" stroke=\"#FAF9F6\" stroke-width=\"{:.1}\"/>",
                    sx(p0.x),
                    sy(p0.y),
                    sx(p1.x),
                    sy(p1.y),
                    (w.thickness_m * scale).max(5.0) + 2.0
                );
                // Jamb caps at p0 and p1
                for jp in [p0, p1] {
                    let ja = jp.plus(perp.scale(half_t));
                    let jb = jp.minus(perp.scale(half_t));
                    let _ = writeln!(
                        out,
                        "<line x1=\"{:.1}\" y1=\"{:.1}\" x2=\"{:.1}\" y2=\"{:.1}\" stroke=\"#0F172A\" stroke-width=\"1.2\"/>",
                        sx(ja.x),
                        sy(ja.y),
                        sx(jb.x),
                        sy(jb.y)
                    );
                }
                // Door leaf panel (AIA medium projection 0.25mm)
                let _ = writeln!(
                    out,
                    "<line data-symbol=\"door-leaf\" x1=\"{:.1}\" y1=\"{:.1}\" x2=\"{:.1}\" y2=\"{:.1}\" stroke=\"#0F172A\" stroke-width=\"1.2\"/>",
                    sx(p0.x),
                    sy(p0.y),
                    sx(tip.x),
                    sy(tip.y)
                );
                // 90-degree swing arc (AIA thin 0.13mm)
                let r_px = (d.width_m * scale).max(2.0);
                let sweep = if d.swing_left { 1 } else { 0 };
                let _ = writeln!(
                    out,
                    "<path data-symbol=\"door-swing\" d=\"M {:.1} {:.1} A {r_px:.1} {r_px:.1} 0 0 {sweep} {:.1} {:.1}\" fill=\"none\" stroke=\"#334155\" stroke-width=\"0.6\" stroke-dasharray=\"3,2\"/>",
                    sx(tip.x),
                    sy(tip.y),
                    sx(p1.x),
                    sy(p1.y)
                );
            }
        }
    }

    // Windows (wall break + outer/inner sill lines + jamb frames + center glazing + mullions)
    for win in model.windows.values() {
        if let Some(w) = model.walls.get(&win.host_wall) {
            if let Some(lf) = level_filter
                && w.level != lf
            {
                continue;
            }
            if let Some(dir) = w.end.minus(w.start).normalize() {
                let p0 = w.start.plus(dir.scale(win.offset_along_wall_m));
                let p1 = w.start.plus(dir.scale(win.offset_along_wall_m + win.width_m));
                let perp = dir.perp_left();
                let half_t = (0.5 * w.thickness_m).max(0.05);
                // Clear wall poche opening
                let _ = writeln!(
                    out,
                    "<line x1=\"{:.1}\" y1=\"{:.1}\" x2=\"{:.1}\" y2=\"{:.1}\" stroke=\"#FAF9F6\" stroke-width=\"{:.1}\"/>",
                    sx(p0.x),
                    sy(p0.y),
                    sx(p1.x),
                    sy(p1.y),
                    (w.thickness_m * scale).max(5.0) + 1.5
                );
                // Exterior & interior sill lines
                for sign in [-1.0_f64, 1.0_f64] {
                    let s0 = p0.plus(perp.scale(sign * half_t));
                    let s1 = p1.plus(perp.scale(sign * half_t));
                    let _ = writeln!(
                        out,
                        "<line data-symbol=\"window-sill\" x1=\"{:.1}\" y1=\"{:.1}\" x2=\"{:.1}\" y2=\"{:.1}\" stroke=\"#1E293B\" stroke-width=\"1.2\"/>",
                        sx(s0.x),
                        sy(s0.y),
                        sx(s1.x),
                        sy(s1.y)
                    );
                }
                // Jamb frames at p0, p1 + intermediate mullions
                let divisions = if win.width_m >= 2.4 {
                    3
                } else if win.width_m >= 1.2 {
                    2
                } else {
                    1
                };
                for idx in 0..=divisions {
                    let frac = idx as f64 / divisions as f64;
                    let mp = p0.plus(dir.scale(win.width_m * frac));
                    let ma = mp.plus(perp.scale(half_t));
                    let mb = mp.minus(perp.scale(half_t));
                    let _ = writeln!(
                        out,
                        "<line data-symbol=\"window-mullion\" x1=\"{:.1}\" y1=\"{:.1}\" x2=\"{:.1}\" y2=\"{:.1}\" stroke=\"#0F172A\" stroke-width=\"1.2\"/>",
                        sx(ma.x),
                        sy(ma.y),
                        sx(mb.x),
                        sy(mb.y)
                    );
                }
                // Center glazing line
                let _ = writeln!(
                    out,
                    "<line data-symbol=\"window-glazing\" x1=\"{:.1}\" y1=\"{:.1}\" x2=\"{:.1}\" y2=\"{:.1}\" stroke=\"#2B6CB0\" stroke-width=\"1.2\"/>",
                    sx(p0.x),
                    sy(p0.y),
                    sx(p1.x),
                    sy(p1.y)
                );
            }
        }
    }

    // Architectural Stairs (stringer outline + treads + diagonal cut break + UP arrow)
    for st in model.stairs.values() {
        if let Some(lf) = level_filter
            && st.base_level != lf
        {
            continue;
        }
        let run = st.end.minus(st.start);
        let run_len = run.length();
        if run_len <= 1e-4 {
            continue;
        }
        let dir = run.scale(1.0 / run_len);
        let perp = dir.perp_left();
        let half_w = (0.5 * st.width_m).max(0.4);
        let c0 = st.start.plus(perp.scale(half_w));
        let c1 = st.end.plus(perp.scale(half_w));
        let c2 = st.end.minus(perp.scale(half_w));
        let c3 = st.start.minus(perp.scale(half_w));
        let _ = writeln!(
            out,
            "<polygon data-symbol=\"stair-outline\" points=\"{:.1},{:.1} {:.1},{:.1} {:.1},{:.1} {:.1},{:.1}\" fill=\"#F8FAFC\" stroke=\"#0F172A\" stroke-width=\"1.2\"/>",
            sx(c0.x),
            sy(c0.y),
            sx(c1.x),
            sy(c1.y),
            sx(c2.x),
            sy(c2.y),
            sx(c3.x),
            sy(c3.y)
        );
        let treads = st.risers.clamp(4, 24);
        for ti in 1..treads {
            let t = ti as f64 / treads as f64;
            let tp = st.start.plus(dir.scale(run_len * t));
            let ta = tp.plus(perp.scale(half_w));
            let tb = tp.minus(perp.scale(half_w));
            let _ = writeln!(
                out,
                "<line data-symbol=\"stair-tread\" x1=\"{:.1}\" y1=\"{:.1}\" x2=\"{:.1}\" y2=\"{:.1}\" stroke=\"#334155\" stroke-width=\"0.6\"/>",
                sx(ta.x),
                sy(ta.y),
                sx(tb.x),
                sy(tb.y)
            );
        }
        // Diagonal cut break line across mid-flight
        let mid = st.start.plus(dir.scale(run_len * 0.5));
        let ca = mid.plus(perp.scale(half_w * 1.1)).minus(dir.scale(run_len * 0.08));
        let cb = mid.minus(perp.scale(half_w * 1.1)).plus(dir.scale(run_len * 0.08));
        let _ = writeln!(
            out,
            "<line data-symbol=\"stair-cut\" x1=\"{:.1}\" y1=\"{:.1}\" x2=\"{:.1}\" y2=\"{:.1}\" stroke=\"#0F172A\" stroke-width=\"1.2\"/>",
            sx(ca.x),
            sy(ca.y),
            sx(cb.x),
            sy(cb.y)
        );
        // UP directional arrow along centerline
        let a0 = st.start.plus(dir.scale(run_len * 0.15));
        let a1 = st.start.plus(dir.scale(run_len * 0.82));
        let _ = writeln!(
            out,
            "<line data-symbol=\"stair-up\" x1=\"{:.1}\" y1=\"{:.1}\" x2=\"{:.1}\" y2=\"{:.1}\" stroke=\"#0F172A\" stroke-width=\"1.2\"/>",
            sx(a0.x),
            sy(a0.y),
            sx(a1.x),
            sy(a1.y)
        );
        let tip_l = a1.minus(dir.scale((run_len * 0.10).min(0.35))).plus(perp.scale((half_w * 0.35).min(0.22)));
        let tip_r = a1.minus(dir.scale((run_len * 0.10).min(0.35))).minus(perp.scale((half_w * 0.35).min(0.22)));
        let _ = writeln!(
            out,
            "<polygon points=\"{:.1},{:.1} {:.1},{:.1} {:.1},{:.1}\" fill=\"#0F172A\"/>",
            sx(a1.x),
            sy(a1.y),
            sx(tip_l.x),
            sy(tip_l.y),
            sx(tip_r.x),
            sy(tip_r.y)
        );
        let lbl = st.start.plus(dir.scale(run_len * 0.32));
        let _ = writeln!(
            out,
            "<text x=\"{:.1}\" y=\"{:.1}\" font-family=\"monospace\" font-size=\"10\" font-weight=\"bold\" text-anchor=\"middle\" fill=\"#0F172A\">UP</text>",
            sx(lbl.x),
            sy(lbl.y) - 4.0
        );
    }

    // Structural Columns
    for c in model.columns.values() {
        if let Some(lf) = level_filter
            && c.base_level != lf
        {
            continue;
        }
        let w = (c.width_m * scale).max(6.0);
        let h = (c.depth_m * scale).max(6.0);
        let _ = writeln!(
            out,
            "<rect x=\"{:.1}\" y=\"{:.1}\" width=\"{w:.1}\" height=\"{h:.1}\" fill=\"#2D3748\" stroke=\"#000\" stroke-width=\"1\"/>",
            sx(c.position.x) - w * 0.5,
            sy(c.position.y) - h * 0.5
        );
    }

    // MEP Ducts (cyan) & Pipes (green)
    for d in model.ducts.values() {
        if let Some(lf) = level_filter
            && d.level != lf
        {
            continue;
        }
        let _ = writeln!(
            out,
            "<line x1=\"{:.1}\" y1=\"{:.1}\" x2=\"{:.1}\" y2=\"{:.1}\" stroke=\"#00A3C4\" stroke-width=\"4\" stroke-opacity=\"0.75\"/>",
            sx(d.start.x),
            sy(d.start.y),
            sx(d.end.x),
            sy(d.end.y)
        );
    }
    for p in model.pipes.values() {
        if let Some(lf) = level_filter
            && p.level != lf
        {
            continue;
        }
        let _ = writeln!(
            out,
            "<line x1=\"{:.1}\" y1=\"{:.1}\" x2=\"{:.1}\" y2=\"{:.1}\" stroke=\"#2F855A\" stroke-width=\"2.5\" stroke-dasharray=\"5,3\"/>",
            sx(p.start.x),
            sy(p.start.y),
            sx(p.end.x),
            sy(p.end.y)
        );
    }

    // Titleblock bar
    let tb_y = height_px - 76.0;
    let _ = writeln!(
        out,
        "<rect x=\"16\" y=\"{tb_y}\" width=\"{}\" height=\"60\" fill=\"#F0EFEA\" stroke=\"#1E242B\" stroke-width=\"1.5\"/>",
        width_px - 32.0
    );
    let _ = writeln!(
        out,
        "<text x=\"32\" y=\"{}\" font-family=\"monospace\" font-size=\"16\" font-weight=\"bold\" fill=\"#1E242B\">{} — FLOOR PLAN ({})</text>",
        tb_y + 26.0,
        escape_xml(&model.project_name),
        escape_xml(&active_level)
    );
    let _ = writeln!(
        out,
        "<text x=\"32\" y=\"{}\" font-family=\"monospace\" font-size=\"11\" fill=\"#4A5568\">PROJECT: {} | ELEMENTS: {} | ENGINE: RevCraft Pure-Rust BIM | SCALE: 1:{:.0}</text>",
        tb_y + 46.0,
        escape_xml(&model.project_number),
        model.total_elements(),
        (1000.0 / scale.max(1.0)).round()
    );
    let _ = writeln!(out, "</svg>");
    out
}

/// Renders an analytic Hidden-Line-Removed (HLR) orthographic section or elevation SVG
/// from a standard [`ViewPreset`].
pub fn draw_hlr_section_svg(model: &BimModel, preset: ViewPreset, show_hidden: bool) -> String {
    let bbox =
        model.model_bbox().unwrap_or_else(|| crate::geom::Aabb3::new(crate::geom::Vec3::ZERO, crate::geom::Vec3::new(10.0, 10.0, 3.0)));
    let plane = preset.section_plane(bbox);
    let clip_front = matches!(preset, ViewPreset::SectionAA);
    draw_hlr_custom_section_svg(model, &plane, clip_front, show_hidden)
}

/// Renders an analytic Hidden-Line-Removed (HLR) orthographic section or elevation SVG
/// for an arbitrary [`crate::geom::SectionPlane`] with level datum markers and floor-to-floor heights.
pub fn draw_hlr_custom_section_svg(model: &BimModel, plane: &crate::geom::SectionPlane, clip_front: bool, show_hidden: bool) -> String {
    let width_px = 1200.0_f64;
    let height_px = 820.0_f64;
    let pad = 80.0_f64;
    let tb_h = 60.0_f64;

    let built = model.build_meshes();
    let mesh_refs: Vec<(String, &crate::geom::PolyMesh)> = built.iter().map(|(name, _, _, mesh)| (name.clone(), mesh)).collect();
    let cfg = HlrConfig {
        visibility: if show_hidden { VisibilityMode::KeepHiddenDashed } else { VisibilityMode::CullHidden },
        clip_front,
        ..HlrConfig::default()
    };
    let hlr = compute_hlr(&mesh_refs, plane, &cfg);

    let span_u = (hlr.max_uv.x - hlr.min_uv.x).max(1.0);
    let span_v = (hlr.max_uv.y - hlr.min_uv.y).max(1.0);
    let vp_w = width_px - 2.0 * pad;
    let vp_h = height_px - 2.0 * pad - tb_h;
    let scale = (vp_w / span_u).min(vp_h / span_v);
    let ox = pad + (vp_w - span_u * scale) * 0.5 - hlr.min_uv.x * scale;
    let oy = (height_px - pad - tb_h) - (vp_h - span_v * scale) * 0.5 + hlr.min_uv.y * scale;
    let sx = |u: f64| ox + u * scale;
    let sy = |v: f64| oy - v * scale;

    let view_kind = if clip_front { "section" } else { "elevation" };
    let mut out = String::with_capacity(8192);
    let _ = writeln!(
        out,
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {width_px} {height_px}\" width=\"{width_px}\" height=\"{height_px}\" data-view-kind=\"{view_kind}\" data-section-label=\"{}\">",
        escape_xml(&plane.name)
    );
    let _ = writeln!(
        out,
        "<rect width=\"100%\" height=\"100%\" fill=\"#FAF9F6\"/><rect x=\"16\" y=\"16\" width=\"{}\" height=\"{}\" fill=\"none\" stroke=\"#1E242B\" stroke-width=\"2\"/>",
        width_px - 32.0,
        height_px - 32.0
    );

    // 1. Cut-loop poché fills
    for cl in &hlr.cut_loops {
        if cl.points.len() >= 3 {
            let pts: Vec<String> = cl.points.iter().map(|p| format!("{:.1},{:.1}", sx(p.x), sy(p.y))).collect();
            let _ = writeln!(
                out,
                "<polygon data-poche=\"cut\" points=\"{}\" fill=\"#CBD5E1\" fill-rule=\"evenodd\" stroke=\"#0F172A\" stroke-width=\"2.2\"/>",
                pts.join(" ")
            );
        }
    }

    // 1b. Section cut floor slabs & roof assemblies poché
    if clip_front {
        let level_elev = |name: &str| model.levels.get(name).map_or(0.0, |l| l.elevation_m);
        for fl in model.floors.values() {
            if fl.boundary.is_empty() {
                continue;
            }
            let z_top = level_elev(&fl.level);
            let z_bot = z_top - fl.thickness_m.max(0.15);
            let mut u_min = f64::INFINITY;
            let mut u_max = f64::NEG_INFINITY;
            for p in &fl.boundary {
                let (u, _, _) = plane.project(crate::geom::Vec3::new(p.x, p.y, z_top));
                u_min = u_min.min(u);
                u_max = u_max.max(u);
            }
            if u_min.is_finite() && u_max > u_min {
                let (_, v_top, _) = plane.project(crate::geom::Vec3::new(plane.origin.x, plane.origin.y, z_top));
                let (_, v_bot, _) = plane.project(crate::geom::Vec3::new(plane.origin.x, plane.origin.y, z_bot));
                let rx = sx(u_min);
                let rw = (sx(u_max) - rx).max(2.0);
                let ry = sy(v_top);
                let rh = (sy(v_bot) - ry).abs().max(3.0);
                let _ = writeln!(
                    out,
                    "<rect data-poche=\"slab\" x=\"{rx:.1}\" y=\"{ry:.1}\" width=\"{rw:.1}\" height=\"{rh:.1}\" fill=\"#CBD5E1\" stroke=\"#0F172A\" stroke-width=\"2.2\"/>"
                );
            }
        }
        for rf in model.roofs.values() {
            if rf.boundary.is_empty() {
                continue;
            }
            let z_bot = level_elev(&rf.level) + 3.0;
            let z_top = z_bot + rf.thickness_m.max(0.2);
            let mut u_min = f64::INFINITY;
            let mut u_max = f64::NEG_INFINITY;
            for p in &rf.boundary {
                let (u, _, _) = plane.project(crate::geom::Vec3::new(p.x, p.y, z_top));
                u_min = u_min.min(u);
                u_max = u_max.max(u);
            }
            if u_min.is_finite() && u_max > u_min {
                let (_, v_top, _) = plane.project(crate::geom::Vec3::new(plane.origin.x, plane.origin.y, z_top));
                let (_, v_bot, _) = plane.project(crate::geom::Vec3::new(plane.origin.x, plane.origin.y, z_bot));
                let rx = sx(u_min);
                let rw = (sx(u_max) - rx).max(2.0);
                let ry = sy(v_top);
                let rh = (sy(v_bot) - ry).abs().max(3.0);
                let _ = writeln!(
                    out,
                    "<rect data-poche=\"roof\" x=\"{rx:.1}\" y=\"{ry:.1}\" width=\"{rw:.1}\" height=\"{rh:.1}\" fill=\"#94A3B8\" stroke=\"#0F172A\" stroke-width=\"2.2\"/>"
                );
            }
        }
    }

    // 1c. Heavy Ground / Grade Line & Earth Hatch below grade
    {
        let grade_z = model.levels.values().map(|l| l.elevation_m).fold(f64::INFINITY, f64::min);
        let grade_z = if grade_z.is_finite() { grade_z } else { 0.0 };
        let (_, v_grade, _) = plane.project(crate::geom::Vec3::new(plane.origin.x, plane.origin.y, grade_z));
        let gy = sy(v_grade).clamp(40.0, height_px - tb_h - 32.0);
        let gx0 = 36.0;
        let gx1 = width_px - 164.0;
        let _ = writeln!(
            out,
            "<line data-symbol=\"grade-line\" x1=\"{gx0:.1}\" y1=\"{gy:.1}\" x2=\"{gx1:.1}\" y2=\"{gy:.1}\" stroke=\"#0F172A\" stroke-width=\"2.6\"/>"
        );
        let mut hx = gx0 + 10.0;
        while hx + 12.0 < gx1 {
            let _ = writeln!(
                out,
                "<line data-symbol=\"earth-hatch\" x1=\"{hx:.1}\" y1=\"{gy:.1}\" x2=\"{:.1}\" y2=\"{:.1}\" stroke=\"#475569\" stroke-width=\"0.7\"/>",
                hx - 10.0,
                gy + 12.0
            );
            hx += 18.0;
        }
    }

    // 2. Level datum lines + floor-to-floor height callouts
    let mut sorted_levels: Vec<&crate::bim::Level> = model.levels.values().collect();
    sorted_levels.sort_by(|a, b| a.elevation_m.total_cmp(&b.elevation_m).then_with(|| a.name.cmp(&b.name)));
    let mut prev_y_elev: Option<(f64, f64)> = None;
    for lvl in sorted_levels {
        let (_, v_lvl, _) = plane.project(crate::geom::Vec3::new(plane.origin.x, plane.origin.y, lvl.elevation_m));
        let y = sy(v_lvl);
        if y >= 28.0 && y <= height_px - tb_h - 24.0 {
            let _ = writeln!(
                out,
                "<line x1=\"32\" y1=\"{y:.1}\" x2=\"{:.1}\" y2=\"{y:.1}\" stroke=\"#64748B\" stroke-width=\"1\" stroke-dasharray=\"10,4,2,4\"/>",
                width_px - 160.0
            );
            let _ = writeln!(
                out,
                "<text x=\"{:.1}\" y=\"{:.1}\" font-family=\"monospace\" font-size=\"11\" fill=\"#334155\">{} {:+.2}m</text>",
                width_px - 152.0,
                y + 4.0,
                escape_xml(&lvl.name),
                lvl.elevation_m
            );
            if let Some((py, pe)) = prev_y_elev {
                let dh = (lvl.elevation_m - pe).abs();
                if dh > 0.01 && (py - y).abs() >= 14.0 {
                    let mid_y = 0.5 * (py + y);
                    let _ = writeln!(
                        out,
                        "<text x=\"36\" y=\"{mid_y:.1}\" font-family=\"monospace\" font-size=\"10\" fill=\"#475569\">dH={dh:.2}m</text>"
                    );
                }
            }
            prev_y_elev = Some((y, lvl.elevation_m));
        }
    }

    // 3. Projected HLR segments
    for seg in &hlr.segments {
        let (x1, y1, x2, y2) = (sx(seg.a.x), sy(seg.a.y), sx(seg.b.x), sy(seg.b.y));
        if !seg.visible {
            let _ = writeln!(
                out,
                "<line x1=\"{x1:.1}\" y1=\"{y1:.1}\" x2=\"{x2:.1}\" y2=\"{y2:.1}\" stroke=\"#94A3B8\" stroke-width=\"0.8\" stroke-dasharray=\"4,3\"/>"
            );
        } else {
            let (sw, col) = match seg.kind {
                EdgeKind::CutContour => ("2.2", "#0F172A"),
                EdgeKind::Boundary | EdgeKind::Silhouette => ("1.3", "#1E293B"),
                EdgeKind::Crease => ("0.85", "#475569"),
            };
            let _ =
                writeln!(out, "<line x1=\"{x1:.1}\" y1=\"{y1:.1}\" x2=\"{x2:.1}\" y2=\"{y2:.1}\" stroke=\"{col}\" stroke-width=\"{sw}\"/>");
        }
    }

    // 4. Titleblock
    let tb_y = height_px - tb_h - 16.0;
    let _ = writeln!(
        out,
        "<rect x=\"16\" y=\"{tb_y}\" width=\"{}\" height=\"{tb_h}\" fill=\"#F0EFEA\" stroke=\"#1E242B\" stroke-width=\"1.5\"/>",
        width_px - 32.0
    );
    let _ = writeln!(
        out,
        "<text x=\"32\" y=\"{}\" font-family=\"monospace\" font-size=\"15\" font-weight=\"bold\" fill=\"#1E242B\">{} — {} (ANALYTIC HLR)</text>",
        tb_y + 24.0,
        escape_xml(&model.project_name),
        escape_xml(&plane.name)
    );
    let _ = writeln!(
        out,
        "<text x=\"32\" y=\"{}\" font-family=\"monospace\" font-size=\"11\" fill=\"#4A5568\">SEGMENTS: {} | CUT LOOPS: {} | HIDDEN: {} | ENGINE: RevCraft Pure-Rust HLR</text>",
        tb_y + 44.0,
        hlr.segments.len(),
        hlr.cut_loops.len(),
        if show_hidden { "DASHED" } else { "CULLED" }
    );
    let _ = writeln!(out, "</svg>");
    out
}

fn escape_xml(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bim::Level;

    #[test]
    fn svg_escapes_xml_special_chars_in_project_and_level_names() {
        let mut model = BimModel::new("A & B <HQ> \"2026\"");
        model.levels.insert("L1 & <Base>".into(), Level { id: 1, name: "L1 & <Base>".into(), elevation_m: 0.0 });
        let plan = draw_floor_plan_svg(&model, None);
        assert!(plan.contains("A &amp; B &lt;HQ&gt; &quot;2026&quot;"));
        assert!(!plan.contains("A & B <HQ>"));

        let sec = draw_hlr_section_svg(&model, ViewPreset::SectionAA, false);
        assert!(sec.contains("A &amp; B &lt;HQ&gt; &quot;2026&quot;"));
        assert!(!sec.contains("L1 & <Base>"));
    }
}
