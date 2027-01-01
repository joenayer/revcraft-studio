//! Pure-Rust Vector PDF 1.7 Architectural Sheet Plotter (zero external PDF crates).
//! Uses `flate2` `/FlateDecode` to emit crisp vector architectural sheets (`ANSI D`,
//! `ARCH D`, `A1`, `A3`) with double-line wall poché, cubic-Bézier door swings, window
//! glazing, dash-dot grid bubbles, room tags, dimension chains, title block, and schedule table.

use crate::bim::BimModel;
pub use crate::geom::ViewPreset;
use crate::geom::{EdgeKind, HlrConfig, Vec2, VisibilityMode, compute_hlr};
use flate2::{Compression, write::ZlibEncoder};
use std::fmt::Write as _;
use std::io::Write as _;

/// Standard architectural & ISO landscape sheet sizes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SheetSize {
    AnsiD,
    ArchD,
    Letter,
    A1,
    A3,
}

impl SheetSize {
    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "ansi-d" | "ansid" | "ansi d" => Self::AnsiD,
            "letter" | "us-letter" | "ansi-a" => Self::Letter,
            "a1" | "iso-a1" => Self::A1,
            "a3" | "iso-a3" => Self::A3,
            _ => Self::ArchD,
        }
    }

    /// Landscape `(width_pt, height_pt)` at 72 pt/in.
    pub fn dims_pt(self) -> (f64, f64) {
        match self {
            Self::AnsiD => (2448.0, 1584.0),
            Self::ArchD => (2592.0, 1728.0),
            Self::Letter => (792.0, 612.0),
            Self::A1 => (841.0 * 72.0 / 25.4, 594.0 * 72.0 / 25.4),
            Self::A3 => (420.0 * 72.0 / 25.4, 297.0 * 72.0 / 25.4),
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::AnsiD => "ANSI D (34\"x22\")",
            Self::ArchD => "ARCH D (36\"x24\")",
            Self::Letter => "US Letter (11\"x8.5\")",
            Self::A1 => "ISO A1 (841x594mm)",
            Self::A3 => "ISO A3 (420x297mm)",
        }
    }
}

struct PdfCanvas(String);

impl PdfCanvas {
    fn new() -> Self {
        Self(String::with_capacity(16 * 1024))
    }

    fn line(&mut self, x1: f64, y1: f64, x2: f64, y2: f64, lw: f64) {
        let _ = writeln!(self.0, "{lw:.2} w 0 G {x1:.2} {y1:.2} m {x2:.2} {y2:.2} l S");
    }

    fn dashed_line(&mut self, x1: f64, y1: f64, x2: f64, y2: f64, lw: f64) {
        let _ = writeln!(self.0, "q [8 3 1.5 3] 0 d {lw:.2} w 0.45 G {x1:.2} {y1:.2} m {x2:.2} {y2:.2} l S Q");
    }

    fn rect_stroke(&mut self, x: f64, y: f64, w: f64, h: f64, lw: f64) {
        let _ = writeln!(self.0, "{lw:.2} w 0 G {x:.2} {y:.2} {w:.2} {h:.2} re S");
    }

    fn rect_fill_stroke(&mut self, x: f64, y: f64, w: f64, h: f64, gray: f64, lw: f64) {
        let _ = writeln!(self.0, "q {gray:.2} g 0 G {lw:.2} w {x:.2} {y:.2} {w:.2} {h:.2} re B Q");
    }

    fn circle(&mut self, cx: f64, cy: f64, r: f64, lw: f64) {
        let k = 0.552_284_749_8 * r;
        let _ = writeln!(
            self.0,
            "q 1 g 0 G {lw:.2} w {:.2} {:.2} m \
             {:.2} {:.2} {:.2} {:.2} {:.2} {:.2} c \
             {:.2} {:.2} {:.2} {:.2} {:.2} {:.2} c \
             {:.2} {:.2} {:.2} {:.2} {:.2} {:.2} c \
             {:.2} {:.2} {:.2} {:.2} {:.2} {:.2} c h B Q",
            cx + r,
            cy,
            cx + r,
            cy + k,
            cx + k,
            cy + r,
            cx,
            cy + r,
            cx - k,
            cy + r,
            cx - r,
            cy + k,
            cx - r,
            cy,
            cx - r,
            cy - k,
            cx - k,
            cy - r,
            cx,
            cy - r,
            cx + k,
            cy - r,
            cx + r,
            cy - k,
            cx + r,
            cy,
        );
    }

    fn wall_poche(&mut self, ax: f64, ay: f64, bx: f64, by: f64, t_pt: f64) {
        let (dx, dy) = (bx - ax, by - ay);
        let len = (dx * dx + dy * dy).sqrt();
        if len <= 1e-6 {
            return;
        }
        let half = (t_pt * 0.5).max(1.2);
        let (nx, ny) = (-dy / len * half, dx / len * half);
        let _ = writeln!(
            self.0,
            "q 0.82 g 0 G 1.00 w {:.2} {:.2} m {:.2} {:.2} l {:.2} {:.2} l {:.2} {:.2} l h B Q",
            ax + nx,
            ay + ny,
            bx + nx,
            by + ny,
            bx - nx,
            by - ny,
            ax - nx,
            ay - ny
        );
    }

    fn wall_polygon(&mut self, pts: &[(f64, f64)]) {
        if pts.len() < 3 {
            return;
        }
        let _ = write!(self.0, "q 0.82 g 0 G 1.00 w {:.2} {:.2} m", pts[0].0, pts[0].1);
        for &(x, y) in &pts[1..] {
            let _ = write!(self.0, " {x:.2} {y:.2} l");
        }
        let _ = writeln!(self.0, " h B Q");
    }

    fn door_swing(&mut self, hinge: (f64, f64), dir: (f64, f64), norm: (f64, f64), r: f64) {
        let (hx, hy) = hinge;
        let (dir_x, dir_y) = dir;
        let (norm_x, norm_y) = norm;
        let k = 0.552_284_749_8 * r;
        let x1 = hx + dir_x * r;
        let y1 = hy + dir_y * r;
        let x2 = hx + norm_x * r;
        let y2 = hy + norm_y * r;
        let c1x = x1 + norm_x * k;
        let c1y = y1 + norm_y * k;
        let c2x = x2 + dir_x * k;
        let c2y = y2 + dir_y * k;
        let _ = writeln!(
            self.0,
            "q 0.50 w 0 G {hx:.2} {hy:.2} m {x2:.2} {y2:.2} l S \
             0.22 w [3 2] 0 d {x1:.2} {y1:.2} m {c1x:.2} {c1y:.2} {c2x:.2} {c2y:.2} {x2:.2} {y2:.2} c S Q"
        );
    }

    fn text(&mut self, font: &str, size: f64, x: f64, y: f64, s: &str) {
        let _ = write!(self.0, "BT /{font} {size:.2} Tf 0 g {x:.2} {y:.2} Td (");
        for b in encode_win_ansi(s) {
            if b >= 0x80 {
                // Emit pure-ASCII PDF octal escape so high WinAnsi bytes (e.g. 0xB2 = ²)
                // are never corrupted by UTF-8 multi-byte widening.
                let _ = write!(self.0, "\\{b:03o}");
            } else {
                self.0.push(b as char);
            }
        }
        let _ = writeln!(self.0, ") Tj ET");
    }

    fn finish_zlib(self) -> Vec<u8> {
        let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
        let _ = enc.write_all(self.0.as_bytes());
        enc.finish().unwrap_or_default()
    }
}

fn encode_win_ansi(s: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len());
    for ch in s.chars() {
        let b = match ch {
            '²' => 0xB2,
            '°' => 0xB0,
            '×' => 0xD7,
            '–' => 0x96,
            c if c.is_ascii() => c as u8,
            _ => b'?',
        };
        if matches!(b, b'\\' | b'(' | b')') {
            out.push(b'\\');
        }
        out.push(b);
    }
    out
}

/// Plots a complete architectural floor plan + schedule + title block to a vector PDF 1.7 byte buffer.
pub fn export_sheet_pdf(model: &BimModel, level_filter: Option<&str>, sheet: SheetSize) -> Vec<u8> {
    let (w, h) = sheet.dims_pt();
    let margin = 36.0;
    let left_margin = 54.0;
    let tb_w = (w * 0.085).clamp(150.0, 220.0);

    let mut c = PdfCanvas::new();

    // Outer and inner architectural sheet frame
    c.rect_stroke(left_margin, margin, w - left_margin - margin, h - 2.0 * margin, 1.40);
    c.rect_stroke(left_margin + 4.0, margin + 4.0, w - left_margin - margin - 8.0, h - 2.0 * margin - 8.0, 0.70);

    // Right-hand vertical title block strip
    let tb_x = w - margin - 4.0 - tb_w;
    let tb_y = margin + 4.0;
    let tb_h = h - 2.0 * margin - 8.0;
    c.rect_stroke(tb_x, tb_y, tb_w, tb_h, 0.90);
    c.rect_fill_stroke(tb_x, tb_y + tb_h - 60.0, tb_w, 60.0, 0.92, 0.70);
    c.text("F2", 14.0, tb_x + 12.0, tb_y + tb_h - 26.0, "REVCRAFT BIM");
    c.text("F1", 8.0, tb_x + 12.0, tb_y + tb_h - 42.0, "Pure-Rust Architectural Plotter");

    let active_level =
        level_filter.map(str::to_string).or_else(|| model.levels.keys().next().cloned()).unwrap_or_else(|| "ALL".to_string());

    // Title block cells
    let cells = [
        ("PROJECT", model.project_name.as_str()),
        ("PROJECT NO.", model.project_number.as_str()),
        ("LEVEL / VIEW", active_level.as_str()),
        ("SHEET SIZE", sheet.label()),
        ("DRAWN BY", "RevCraft Engine v0.3"),
        ("DATE", "2026-12-21"),
    ];
    let mut cy = tb_y + tb_h - 90.0;
    for (lbl, val) in cells {
        c.line(tb_x, cy - 16.0, tb_x + tb_w, cy - 16.0, 0.50);
        c.text("F1", 6.5, tb_x + 10.0, cy + 8.0, lbl);
        c.text("F2", 9.0, tb_x + 10.0, cy - 8.0, val);
        cy -= 44.0;
    }

    // Sheet number block at bottom of title block
    let sheet_num = model.sheets.values().next().map_or("A101", |s| s.number.as_str());
    c.line(tb_x, tb_y + 72.0, tb_x + tb_w, tb_y + 72.0, 0.90);
    c.text("F1", 7.0, tb_x + 10.0, tb_y + 56.0, "SHEET NUMBER");
    c.text("F2", 24.0, tb_x + 12.0, tb_y + 24.0, sheet_num);

    // Viewport rectangle for scaled 2D floor plan (left 72% of drawing area)
    let draw_x = left_margin + 24.0;
    let draw_y = margin + 24.0;
    let draw_w = tb_x - draw_x - 24.0;
    let draw_h = tb_h - 40.0;
    let plan_w = draw_w * 0.72;

    // Collect filtered walls & grids to compute world bounding box
    let walls: Vec<_> = model.walls.values().filter(|wl| level_filter.is_none_or(|lf| wl.level == lf)).collect();
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for wl in &walls {
        if wl.curve.is_curved() {
            for p in wl.curve.footprint_polygon(wl.start, wl.end, wl.thickness_m, 0.01) {
                min_x = min_x.min(p.x);
                min_y = min_y.min(p.y);
                max_x = max_x.max(p.x);
                max_y = max_y.max(p.y);
            }
        } else {
            for p in [wl.start, wl.end] {
                min_x = min_x.min(p.x);
                min_y = min_y.min(p.y);
                max_x = max_x.max(p.x);
                max_y = max_y.max(p.y);
            }
        }
    }
    for gr in model.grids.values() {
        for p in [gr.start, gr.end] {
            min_x = min_x.min(p.x);
            min_y = min_y.min(p.y);
            max_x = max_x.max(p.x);
            max_y = max_y.max(p.y);
        }
    }
    if !min_x.is_finite() {
        min_x = 0.0;
        min_y = 0.0;
        max_x = 10.0;
        max_y = 10.0;
    }

    let span_x = (max_x - min_x).max(1.0);
    let span_y = (max_y - min_y).max(1.0);
    let pad = 64.0;
    let scale = ((plan_w - 2.0 * pad) / span_x).min((draw_h - 2.0 * pad) / span_y);
    let ox = draw_x + (plan_w - span_x * scale) * 0.5;
    let oy = draw_y + (draw_h - span_y * scale) * 0.5;
    let map = |p: Vec2| -> (f64, f64) { (ox + (p.x - min_x) * scale, oy + (p.y - min_y) * scale) };

    // 1. Structural Grids + Bubbles
    for gr in model.grids.values() {
        let (x1, y1) = map(gr.start);
        let (x2, y2) = map(gr.end);
        c.dashed_line(x1, y1, x2, y2, 0.25);
        c.circle(x1, y1, 10.0, 0.60);
        c.text("F2", 7.5, x1 - 3.0, y1 - 2.5, &gr.name);
    }

    // 2. Walls (double-line poché for straight walls, exact polygon poché for curved walls)
    for wl in &walls {
        if wl.curve.is_curved() {
            let poly: Vec<(f64, f64)> = wl.curve.footprint_polygon(wl.start, wl.end, wl.thickness_m, 0.01).into_iter().map(map).collect();
            c.wall_polygon(&poly);
        } else {
            let (x1, y1) = map(wl.start);
            let (x2, y2) = map(wl.end);
            c.wall_poche(x1, y1, x2, y2, wl.thickness_m * scale);
        }
    }

    // 3. Doors (cubic Bézier swing) & Windows (double glazing lines)
    for d in model.doors.values() {
        if let Some(wl) = model.walls.get(&d.host_wall)
            && level_filter.is_none_or(|lf| wl.level == lf)
        {
            let (hinge, dir) = wl.curve.sample_at_arc_length(wl.start, wl.end, d.offset_along_wall_m);
            let norm = if d.swing_left { dir.perp_left() } else { dir.perp_left().scale(-1.0) };
            let (hx, hy) = map(hinge);
            c.door_swing((hx, hy), (dir.x, dir.y), (norm.x, norm.y), d.width_m * scale);
        }
    }
    for win in model.windows.values() {
        if let Some(wl) = model.walls.get(&win.host_wall)
            && level_filter.is_none_or(|lf| wl.level == lf)
        {
            let (p0, dir0) = wl.curve.sample_at_arc_length(wl.start, wl.end, win.offset_along_wall_m);
            let (p1, dir1) = wl.curve.sample_at_arc_length(wl.start, wl.end, win.offset_along_wall_m + win.width_m);
            let n0 = dir0.perp_left().scale(0.03);
            let n1 = dir1.perp_left().scale(0.03);
            let (a1x, a1y) = map(p0.plus(n0));
            let (b1x, b1y) = map(p1.plus(n1));
            let (a2x, a2y) = map(p0.minus(n0));
            let (b2x, b2y) = map(p1.minus(n1));
            c.line(a1x, a1y, b1x, b1y, 0.45);
            c.line(a2x, a2y, b2x, b2y, 0.45);
        }
    }

    // 4. Room Tags (with WinAnsi m²)
    for rm in model.rooms.values() {
        if level_filter.is_none_or(|lf| rm.level == lf) {
            let (rx, ry) = map(rm.centroid());
            c.text("F2", 8.0, rx - 18.0, ry + 4.0, &rm.name);
            c.text("F1", 6.5, rx - 18.0, ry - 6.0, &format!("{}  {:.1} m²", rm.number, rm.area_m2()));
        }
    }

    // 5. Overall Dimension Chain (bottom & left of plan bbox)
    let dim_y = oy - 28.0;
    c.line(ox, dim_y, ox + span_x * scale, dim_y, 0.35);
    c.line(ox - 3.0, dim_y - 3.0, ox + 3.0, dim_y + 3.0, 0.90);
    c.line(ox + span_x * scale - 3.0, dim_y - 3.0, ox + span_x * scale + 3.0, dim_y + 3.0, 0.90);
    c.text("F1", 7.5, ox + span_x * scale * 0.5 - 20.0, dim_y + 5.0, &format!("{span_x:.2} m"));

    // 6. Embedded Wall/Door Schedule Table (right side of viewport, next to title block)
    let sch_x = draw_x + plan_w + 18.0;
    let sch_w = tb_x - sch_x - 16.0;
    let mut sch_y = draw_y + draw_h - 24.0;
    if sch_w > 120.0 {
        c.rect_fill_stroke(sch_x, sch_y - 18.0, sch_w, 18.0, 0.90, 0.60);
        c.text("F2", 8.5, sch_x + 6.0, sch_y - 12.0, "DOOR & WALL SCHEDULE");
        sch_y -= 18.0;
        for d in model.doors.values().take(16) {
            c.rect_stroke(sch_x, sch_y - 14.0, sch_w, 14.0, 0.35);
            c.text(
                "F1",
                6.5,
                sch_x + 6.0,
                sch_y - 10.0,
                &format!("Door {} | {} | {:.0}x{:.0}mm", d.mark, d.host_wall, d.width_m * 1000.0, d.height_m * 1000.0),
            );
            sch_y -= 14.0;
        }
        for wl in walls.iter().take(16) {
            c.rect_stroke(sch_x, sch_y - 14.0, sch_w, 14.0, 0.35);
            c.text(
                "F1",
                6.5,
                sch_x + 6.0,
                sch_y - 10.0,
                &format!("Wall {} | L={:.2}m H={:.2}m T={:.0}mm", wl.name, wl.length_m(), wl.height_m, wl.thickness_m * 1000.0),
            );
            sch_y -= 14.0;
        }
    }

    let z_stream = c.finish_zlib();
    assemble_pdf_1_7(w, h, &z_stream)
}

/// Renders an orthographic analytic HLR architectural section or elevation sheet to Vector PDF 1.7.
/// Emits cut-plane contours (`0.60 w`), poché fill, visible HLR edges (`0.20 w`), optional hidden
/// dashed edges (`0.15 w [2 1.5] 0 d`), level datum lines (`0.22 w [6 2] 0 d`) with elevation tags,
/// and architectural title block.
pub fn export_hlr_section_pdf(model: &BimModel, preset: ViewPreset, sheet: SheetSize, show_hidden: bool) -> Vec<u8> {
    let (w, h) = sheet.dims_pt();
    let margin = 36.0;
    let tb_w = 240.0;
    let vp_x = margin + 16.0;
    let vp_y = margin + 24.0;
    let vp_w = w - 2.0 * margin - tb_w - 32.0;
    let vp_h = h - 2.0 * margin - 48.0;

    let built = model.build_meshes();
    let mesh_refs: Vec<(String, &crate::geom::PolyMesh)> = built.iter().map(|(name, _, _, mesh)| (name.clone(), mesh)).collect();
    let bbox =
        model.model_bbox().unwrap_or_else(|| crate::geom::Aabb3::new(crate::geom::Vec3::ZERO, crate::geom::Vec3::new(10.0, 10.0, 3.0)));
    let plane = preset.section_plane(bbox);
    let cfg = HlrConfig {
        visibility: if show_hidden { VisibilityMode::KeepHiddenDashed } else { VisibilityMode::CullHidden },
        clip_front: matches!(preset, ViewPreset::SectionAA),
        ..HlrConfig::default()
    };
    let hlr = compute_hlr(&mesh_refs, &plane, &cfg);

    let span_u = (hlr.max_uv.x - hlr.min_uv.x).max(1.0);
    let span_v = (hlr.max_uv.y - hlr.min_uv.y).max(1.0);
    let pad_pt = 60.0;
    let scale = ((vp_w - 2.0 * pad_pt) / span_u).min((vp_h - 2.0 * pad_pt) / span_v);
    let ox = vp_x + (vp_w - span_u * scale) * 0.5 - hlr.min_uv.x * scale;
    let oy = vp_y + (vp_h - span_v * scale) * 0.5 - hlr.min_uv.y * scale;
    let px = |u: f64| ox + u * scale;
    let py = |v: f64| oy + v * scale;

    let mut c = PdfCanvas::new();
    // Sheet border & viewport frame
    c.rect_stroke(margin, margin, w - 2.0 * margin, h - 2.0 * margin, 1.5);
    c.rect_stroke(vp_x, vp_y, vp_w, vp_h, 0.75);

    // 1. Cut-loop poché fills (even-odd fill + heavy 0.60 w cut contour)
    for cl in &hlr.cut_loops {
        if cl.points.len() >= 3 {
            let _ = write!(c.0, "q 0.86 g 0 G 0.60 w ");
            let p0 = cl.points[0];
            let _ = write!(c.0, "{:.2} {:.2} m ", px(p0.x), py(p0.y));
            for p in &cl.points[1..] {
                let _ = write!(c.0, "{:.2} {:.2} l ", px(p.x), py(p.y));
            }
            let _ = writeln!(c.0, "h B* Q");
        }
    }

    // 2. Level datum lines (0.22 w [6 2] 0 d) with elevation markers
    for lvl in model.levels.values() {
        let (_, v_lvl, _) = plane.project(crate::geom::Vec3::new(plane.origin.x, plane.origin.y, lvl.elevation_m));
        let y_pt = py(v_lvl);
        if y_pt >= vp_y + 10.0 && y_pt <= vp_y + vp_h - 10.0 {
            let _ = writeln!(c.0, "q [6 2] 0 d 0.22 w 0.35 G {:.2} {:.2} m {:.2} {:.2} l S Q", vp_x + 12.0, y_pt, vp_x + vp_w - 75.0, y_pt);
            c.text("F1", 7.5, vp_x + vp_w - 70.0, y_pt - 3.0, &format!("{} {:+.2}m", lvl.name, lvl.elevation_m));
        }
    }

    // 3. Projected HLR segments (hidden dashed, visible edges, heavy cut contours)
    for seg in &hlr.segments {
        let (x1, y1, x2, y2) = (px(seg.a.x), py(seg.a.y), px(seg.b.x), py(seg.b.y));
        if !seg.visible {
            let _ = writeln!(c.0, "q [2 1.5] 0 d 0.15 w 0.55 G {x1:.2} {y1:.2} m {x2:.2} {y2:.2} l S Q");
        } else {
            let lw = match seg.kind {
                EdgeKind::CutContour => 0.60,
                EdgeKind::Boundary | EdgeKind::Silhouette => 0.30,
                EdgeKind::Crease => 0.20,
            };
            c.line(x1, y1, x2, y2, lw);
        }
    }

    // 4. Title block
    let tb_x = w - margin - tb_w;
    c.rect_stroke(tb_x, margin, tb_w, h - 2.0 * margin, 1.0);
    c.text("F2", 12.0, tb_x + 12.0, margin + 120.0, &model.project_name);
    c.text("F2", 10.0, tb_x + 12.0, margin + 100.0, preset.label());
    c.text("F1", 8.5, tb_x + 12.0, margin + 80.0, &format!("SHEET: {} (HLR VECTOR PDF 1.7)", sheet.label()));
    c.text("F1", 8.0, tb_x + 12.0, margin + 62.0, &format!("SEGMENTS: {} | CUT LOOPS: {}", hlr.segments.len(), hlr.cut_loops.len()));
    c.text("F1", 8.0, tb_x + 12.0, margin + 44.0, "ENGINE: RevCraft Pure-Rust Analytic HLR");

    let z_stream = c.finish_zlib();
    assemble_pdf_1_7(w, h, &z_stream)
}

fn assemble_pdf_1_7(w: f64, h: f64, content_zlib: &[u8]) -> Vec<u8> {
    let mut pdf = Vec::with_capacity(content_zlib.len() + 1024);
    pdf.extend_from_slice(b"%PDF-1.7\n%\xE2\xE3\xCF\xD3\n");
    let mut offsets = [0usize; 7];

    let push_obj = |pdf: &mut Vec<u8>, offsets: &mut [usize; 7], id: usize, body: &str| {
        offsets[id] = pdf.len();
        let _ = write!(pdf, "{id} 0 obj\n{body}\nendobj\n");
    };

    push_obj(&mut pdf, &mut offsets, 1, "<< /Type /Catalog /Pages 2 0 R >>");
    push_obj(&mut pdf, &mut offsets, 2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
    push_obj(
        &mut pdf,
        &mut offsets,
        3,
        &format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {w:.2} {h:.2}] \
             /Resources << /Font << /F1 4 0 R /F2 5 0 R >> >> /Contents 6 0 R >>"
        ),
    );
    push_obj(&mut pdf, &mut offsets, 4, "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>");
    push_obj(&mut pdf, &mut offsets, 5, "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold /Encoding /WinAnsiEncoding >>");

    offsets[6] = pdf.len();
    let _ = write!(pdf, "6 0 obj\n<< /Length {} /Filter /FlateDecode >>\nstream\n", content_zlib.len());
    pdf.extend_from_slice(content_zlib);
    pdf.extend_from_slice(b"\nendstream\nendobj\n");

    let xref_offset = pdf.len();
    pdf.extend_from_slice(b"xref\n0 7\n0000000000 65535 f \n");
    for &off in &offsets[1..] {
        let _ = writeln!(pdf, "{off:010} 00000 n ");
    }
    let _ = write!(pdf, "trailer\n<< /Size 7 /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n");
    pdf
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bim::{Level, Wall};
    use std::collections::BTreeMap;

    #[test]
    fn generates_valid_vector_pdf_1_7_sheet() {
        let mut model = BimModel::new("PDF Test Tower");
        model.levels.insert("L1".to_string(), Level { id: 1, name: "L1".to_string(), elevation_m: 0.0 });
        model.walls.insert(
            "W1".to_string(),
            Wall {
                id: 2,
                name: "W1".to_string(),
                mark: "W1".to_string(),
                level: "L1".to_string(),
                top_level: None,
                start: Vec2::new(0.0, 0.0),
                end: Vec2::new(8.0, 0.0),
                curve: crate::geom::WallCurve::Line,
                height_m: 3.2,
                thickness_m: 0.25,
                assembly_type: "Ext".to_string(),
                is_curtain: false,
                structural: false,
                phase: "New".to_string(),
                workset: "Arch".to_string(),
                params: BTreeMap::new(),
            },
        );
        let bytes = export_sheet_pdf(&model, Some("L1"), SheetSize::ArchD);
        assert!(bytes.starts_with(b"%PDF-1.7\n"));
        assert!(bytes.ends_with(b"%%EOF\n"));
        let text = String::from_utf8_lossy(&bytes);
        assert!(text.contains("/Filter /FlateDecode"));
        assert!(text.contains("/MediaBox [0 0 2592.00 1728.00]"));
        assert!(text.contains("xref\n0 7\n"));

        let sec_pdf = export_hlr_section_pdf(&model, ViewPreset::SectionAA, SheetSize::ArchD, true);
        assert!(sec_pdf.starts_with(b"%PDF-1.7\n"));
        assert!(sec_pdf.ends_with(b"%%EOF\n"));
    }
}
