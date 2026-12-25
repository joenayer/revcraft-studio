//! BS 8666:2020 Bar Bending Schedule (BBS) engine.
//!
//! Implements official BS 8666:2020 Table 2 minimum mandrel diameters (`4d` for `d <= 16 mm`,
//! `7d` for `d > 16 mm`), scheduling radii (`r = 87 mm` for `d = 25 mm`), minimum end
//! projections `P`, Table 3 standard shape codes (`00`, `11`, `21`, `51`, `63`, `99`),
//! steel mass (`kg/m = pi * d^2 / 4 * 7850 * 1e-6`), and Markdown/CSV/JSON schedule export.

use super::BimModel;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt::Write as _;

pub const STEEL_DENSITY_KG_M3: f64 = 7850.0;

/// BS 8666:2020 reinforcement shape codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ShapeCode {
    /// `00`: Straight bar, `L = A`.
    Code00,
    /// `11`: Single 90° bend (L-bar), `L = A + (B) - 0.5r - d`.
    Code11,
    /// `21`: Two 90° bends same way (U-bar), `L = A + B + (C) - r - 2d`.
    Code21,
    /// `51`: Closed rectangular link/stirrup, `L = 2(A + B + (C)) - 2.5r - 5d`.
    Code51,
    /// `63`: Official BS 8666:2020 closed square/rectangular link with laps,
    /// `L = 2A + 3B + 2(C) - 3r - 6d`.
    Code63,
    /// Non-standard closed rectangular link with two 135° seismic hooks.
    /// Emitted as `"99"` under strict BS 8666:2020 (or `"63"` only in compat mode).
    CustomSeismicLink135,
    /// `99`: Custom non-standard shape with explicit centerline length.
    Code99,
}

impl ShapeCode {
    pub const fn code_str(self, strict_bs8666: bool) -> &'static str {
        match self {
            Self::Code00 => "00",
            Self::Code11 => "11",
            Self::Code21 => "21",
            Self::Code51 => "51",
            Self::Code63 => "63",
            Self::CustomSeismicLink135 => {
                if strict_bs8666 {
                    "99"
                } else {
                    "63"
                }
            }
            Self::Code99 => "99",
        }
    }
}

/// Cut-length rounding policy to 25 mm increments.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum RoundingMode {
    /// Ceiling up to next multiple of 25 mm (prevents short cuts on site).
    #[default]
    Ceil25,
    /// Round to nearest 25 mm.
    Nearest25,
}

impl RoundingMode {
    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "nearest" | "nearest25" => Self::Nearest25,
            _ => Self::Ceil25,
        }
    }
}

/// BS 4449 reinforcing steel ductility grade.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum SteelGrade {
    B500A,
    #[default]
    B500B,
    B500C,
}

impl SteelGrade {
    pub const fn prefix(self) -> &'static str {
        match self {
            Self::B500A => "H",
            Self::B500B => "B500B H",
            Self::B500C => "B500C H",
        }
    }
}

/// BS 8666:2020 Table 2 minimum mandrel, scheduling radius, and end projections.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct MandrelSpec {
    pub bar_diameter_mm: f64,
    pub min_mandrel_diameter_mm: f64,
    pub min_scheduling_radius_mm: f64,
    pub min_end_projection_general_mm: f64,
    pub min_end_projection_link_mm: f64,
}

/// Exact BS 8666:2020 Table 2 lookup with standard `4d`/`7d` fallback for non-nominal diameters.
pub fn mandrel_spec(d_mm: f64) -> MandrelSpec {
    let nominal = d_mm.round() as u32;
    let is_nominal = (d_mm - f64::from(nominal)).abs() < 1e-6;
    if is_nominal {
        match nominal {
            6 => {
                return MandrelSpec {
                    bar_diameter_mm: 6.0,
                    min_mandrel_diameter_mm: 24.0,
                    min_scheduling_radius_mm: 12.0,
                    min_end_projection_general_mm: 110.0,
                    min_end_projection_link_mm: 110.0,
                };
            }
            8 => {
                return MandrelSpec {
                    bar_diameter_mm: 8.0,
                    min_mandrel_diameter_mm: 32.0,
                    min_scheduling_radius_mm: 16.0,
                    min_end_projection_general_mm: 115.0,
                    min_end_projection_link_mm: 115.0,
                };
            }
            10 => {
                return MandrelSpec {
                    bar_diameter_mm: 10.0,
                    min_mandrel_diameter_mm: 40.0,
                    min_scheduling_radius_mm: 20.0,
                    min_end_projection_general_mm: 120.0,
                    min_end_projection_link_mm: 130.0,
                };
            }
            12 => {
                return MandrelSpec {
                    bar_diameter_mm: 12.0,
                    min_mandrel_diameter_mm: 48.0,
                    min_scheduling_radius_mm: 24.0,
                    min_end_projection_general_mm: 125.0,
                    min_end_projection_link_mm: 160.0,
                };
            }
            16 => {
                return MandrelSpec {
                    bar_diameter_mm: 16.0,
                    min_mandrel_diameter_mm: 64.0,
                    min_scheduling_radius_mm: 32.0,
                    min_end_projection_general_mm: 130.0,
                    min_end_projection_link_mm: 210.0,
                };
            }
            20 => {
                return MandrelSpec {
                    bar_diameter_mm: 20.0,
                    min_mandrel_diameter_mm: 140.0,
                    min_scheduling_radius_mm: 70.0,
                    min_end_projection_general_mm: 190.0,
                    min_end_projection_link_mm: 290.0,
                };
            }
            25 => {
                return MandrelSpec {
                    bar_diameter_mm: 25.0,
                    min_mandrel_diameter_mm: 175.0,
                    min_scheduling_radius_mm: 87.0,
                    min_end_projection_general_mm: 240.0,
                    min_end_projection_link_mm: 365.0,
                };
            }
            32 => {
                return MandrelSpec {
                    bar_diameter_mm: 32.0,
                    min_mandrel_diameter_mm: 224.0,
                    min_scheduling_radius_mm: 112.0,
                    min_end_projection_general_mm: 305.0,
                    min_end_projection_link_mm: 465.0,
                };
            }
            40 => {
                return MandrelSpec {
                    bar_diameter_mm: 40.0,
                    min_mandrel_diameter_mm: 280.0,
                    min_scheduling_radius_mm: 140.0,
                    min_end_projection_general_mm: 380.0,
                    min_end_projection_link_mm: 580.0,
                };
            }
            50 => {
                return MandrelSpec {
                    bar_diameter_mm: 50.0,
                    min_mandrel_diameter_mm: 350.0,
                    min_scheduling_radius_mm: 175.0,
                    min_end_projection_general_mm: 475.0,
                    min_end_projection_link_mm: 725.0,
                };
            }
            _ => {}
        }
    }
    let d_m = if d_mm <= 16.0 { 4.0 * d_mm } else { 7.0 * d_mm };
    MandrelSpec {
        bar_diameter_mm: d_mm,
        min_mandrel_diameter_mm: d_m,
        min_scheduling_radius_mm: (d_m * 0.5).floor(),
        min_end_projection_general_mm: (5.0 * d_mm).max(110.0),
        min_end_projection_link_mm: (10.0 * d_mm).max(110.0),
    }
}

/// Linear steel mass in `kg/m = (pi * d^2 / 4) * 7850 * 1e-6`.
pub fn bar_mass_kg_per_m(d_mm: f64) -> f64 {
    std::f64::consts::FRAC_PI_4 * d_mm * d_mm * STEEL_DENSITY_KG_M3 * 1e-6
}

/// Bending dimensions in millimetres per BS 8666:2020 Table 3.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ShapeDimsMm {
    pub a: f64,
    pub b: Option<f64>,
    pub c: Option<f64>,
    pub d: Option<f64>,
    pub e: Option<f64>,
    pub r_override: Option<f64>,
    pub custom_length_mm: Option<f64>,
    pub seismic_hook_ext_mm: Option<f64>,
}

/// Rounds a raw cut length (mm) to a 25 mm increment.
pub fn round_cut_length_mm(raw_mm: f64, mode: RoundingMode) -> f64 {
    match mode {
        RoundingMode::Ceil25 => (raw_mm / 25.0).ceil() * 25.0,
        RoundingMode::Nearest25 => (raw_mm / 25.0).round() * 25.0,
    }
}

/// Computes unrounded centerline cut length `L` in millimetres per BS 8666:2020 Table 3.
pub fn raw_cut_length_mm(code: ShapeCode, d_mm: f64, dims: &ShapeDimsMm) -> Result<f64, String> {
    if d_mm <= 0.0 || !d_mm.is_finite() {
        return Err("bar diameter must be finite and positive".into());
    }
    if !dims.a.is_finite() || dims.a < 0.0 {
        return Err("dimension A must be finite and non-negative".into());
    }
    let ms = mandrel_spec(d_mm);
    let r = dims.r_override.unwrap_or(ms.min_scheduling_radius_mm);
    let b = dims.b.unwrap_or(0.0);
    let c = dims.c.unwrap_or(0.0);
    if !r.is_finite() || r < 0.0 || !b.is_finite() || b < 0.0 || !c.is_finite() || c < 0.0 {
        return Err("shape dimensions and mandrel radius must be finite and non-negative".into());
    }
    let raw = match code {
        ShapeCode::Code00 => dims.a,
        ShapeCode::Code11 => dims.a + b - 0.5 * r - d_mm,
        ShapeCode::Code21 => dims.a + b + c - r - 2.0 * d_mm,
        ShapeCode::Code51 => {
            if dims.c.is_some() {
                2.0 * (dims.a + b + c) - 2.5 * r - 5.0 * d_mm
            } else {
                2.0 * dims.a + 2.0 * b + (16.0 * d_mm).max(160.0)
            }
        }
        ShapeCode::Code63 => {
            if dims.c.is_some() {
                2.0 * dims.a + 3.0 * b + 2.0 * c - 3.0 * r - 6.0 * d_mm
            } else {
                2.0 * dims.a + 3.0 * b + (14.0 * d_mm).max(150.0)
            }
        }
        ShapeCode::CustomSeismicLink135 => {
            let hook = dims.seismic_hook_ext_mm.unwrap_or((10.0 * d_mm).max(75.0));
            if !hook.is_finite() || hook < 0.0 {
                return Err("seismic_hook_ext_mm must be finite and non-negative".into());
            }
            2.0 * (dims.a + b) + 2.0 * hook - 2.5 * r - 5.0 * d_mm
        }
        ShapeCode::Code99 => {
            let len = dims.custom_length_mm.ok_or_else(|| "ShapeCode 99 requires custom_length_mm".to_string())?;
            if !len.is_finite() || len < 0.0 {
                return Err("custom_length_mm must be finite and non-negative".into());
            }
            len
        }
    };
    if !raw.is_finite() || raw < 0.0 {
        return Err(format!("computed cut length ({raw:.1} mm) must be finite and non-negative"));
    }
    Ok(raw)
}

/// Single Bar Bending Schedule line item.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BbsRow {
    pub member: String,
    pub bar_mark: String,
    pub type_and_size: String,
    pub bar_diameter_mm: f64,
    pub no_of_members: u32,
    pub no_in_each: u32,
    pub total_no: u32,
    pub shape_code: String,
    pub dims: ShapeDimsMm,
    pub raw_length_mm: f64,
    pub cut_length_mm: f64,
    pub unit_mass_kg_m: f64,
    pub total_length_m: f64,
    pub total_mass_kg: f64,
    pub warnings: Vec<String>,
}

/// Complete BS 8666:2020 Bar Bending Schedule.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BbsSchedule {
    pub standard: String,
    pub rounding_mode: RoundingMode,
    pub rows: Vec<BbsRow>,
    pub summary_by_diameter: BTreeMap<u32, f64>,
    pub grand_total_mass_kg: f64,
}

/// Constructs a validated `BbsRow` with BS 8666 Table 2 projection warnings.
#[allow(clippy::too_many_arguments)]
pub fn build_bbs_row(
    member: &str,
    bar_mark: &str,
    grade: SteelGrade,
    d_mm: f64,
    no_of_members: u32,
    no_in_each: u32,
    code: ShapeCode,
    dims: ShapeDimsMm,
    rounding: RoundingMode,
    strict_bs8666: bool,
) -> Result<BbsRow, String> {
    let ms = mandrel_spec(d_mm);
    let raw = raw_cut_length_mm(code, d_mm, &dims)?;
    let cut = round_cut_length_mm(raw, rounding);
    let total_no = no_of_members.saturating_mul(no_in_each);
    let unit_mass = bar_mass_kg_per_m(d_mm);
    let total_length_m = f64::from(total_no) * (cut * 1e-3);
    let total_mass_kg = total_length_m * unit_mass;

    let mut warnings = Vec::new();
    match code {
        ShapeCode::Code11 => {
            if dims.a < ms.min_end_projection_general_mm {
                warnings.push(format!("leg A ({:.0} mm) < BS 8666 Table 2 min P ({:.0} mm)", dims.a, ms.min_end_projection_general_mm));
            }
            if let Some(b) = dims.b
                && b < ms.min_end_projection_general_mm
            {
                warnings.push(format!("leg B ({b:.0} mm) < BS 8666 Table 2 min P ({:.0} mm)", ms.min_end_projection_general_mm));
            }
        }
        ShapeCode::Code21 => {
            if dims.a < ms.min_end_projection_general_mm {
                warnings.push(format!("leg A ({:.0} mm) < BS 8666 Table 2 min P ({:.0} mm)", dims.a, ms.min_end_projection_general_mm));
            }
            if let Some(c) = dims.c
                && c < ms.min_end_projection_general_mm
            {
                warnings.push(format!("leg C ({c:.0} mm) < BS 8666 Table 2 min P ({:.0} mm)", ms.min_end_projection_general_mm));
            }
        }
        ShapeCode::CustomSeismicLink135 => {
            warnings.push("135-deg seismic link is non-standard in BS 8666:2020 (requires dimensioned sketch under Shape Code 99)".into());
        }
        _ => {}
    }

    Ok(BbsRow {
        member: member.to_string(),
        bar_mark: bar_mark.to_string(),
        type_and_size: format!("{}{:.0}", grade.prefix(), d_mm),
        bar_diameter_mm: d_mm,
        no_of_members,
        no_in_each,
        total_no,
        shape_code: code.code_str(strict_bs8666).to_string(),
        dims,
        raw_length_mm: raw,
        cut_length_mm: cut,
        unit_mass_kg_m: unit_mass,
        total_length_m,
        total_mass_kg,
        warnings,
    })
}

/// Generates a deterministic BS 8666:2020 Bar Bending Schedule from all concrete structural
/// elements (`columns`, `beams`, `foundations`) in `model`.
pub fn generate_bbs_for_model(model: &BimModel, rounding: RoundingMode, strict_bs8666: bool) -> BbsSchedule {
    let mut rows = Vec::new();
    let mut mark_idx: u32 = 1;

    // 1. Structural columns (4 main longitudinal bars + closed rectangular links Shape 51)
    for col in model.columns.values() {
        let z0 = model.level_elevation(&col.base_level).unwrap_or(0.0);
        let z1 = col.top_level.as_deref().and_then(|tl| model.level_elevation(tl)).unwrap_or(z0 + col.height_m);
        let h_mm = ((z1 - z0).max(0.5) * 1000.0).round();
        let cover_mm = 40.0;
        let a_mm = (col.width_m * 1000.0 - 2.0 * cover_mm).max(120.0);
        let b_mm = (col.depth_m * 1000.0 - 2.0 * cover_mm).max(120.0);

        if let Ok(main_row) = build_bbs_row(
            &col.name,
            &format!("{mark_idx:02}"),
            SteelGrade::B500B,
            16.0,
            1,
            4,
            ShapeCode::Code00,
            ShapeDimsMm { a: h_mm, ..ShapeDimsMm::default() },
            rounding,
            strict_bs8666,
        ) {
            rows.push(main_row);
            mark_idx += 1;
        }

        let tie_count = ((h_mm / 200.0).floor() as u32).max(2) + 1;
        if let Ok(tie_row) = build_bbs_row(
            &col.name,
            &format!("{mark_idx:02}"),
            SteelGrade::B500B,
            10.0,
            1,
            tie_count,
            ShapeCode::Code51,
            ShapeDimsMm { a: a_mm, b: Some(b_mm), ..ShapeDimsMm::default() },
            rounding,
            strict_bs8666,
        ) {
            rows.push(tie_row);
            mark_idx += 1;
        }
    }

    // 2. Structural beams (top/bottom longitudinal bars + stirrups Shape 51)
    for bm in model.beams.values() {
        let span_mm = (bm.start.distance(bm.end).max(0.5) * 1000.0).round();
        let cover_mm = 35.0;
        let a_mm = (bm.width_m * 1000.0 - 2.0 * cover_mm).max(120.0);
        let b_mm = (bm.depth_m * 1000.0 - 2.0 * cover_mm).max(150.0);

        if let Ok(main_row) = build_bbs_row(
            &bm.name,
            &format!("{mark_idx:02}"),
            SteelGrade::B500B,
            20.0,
            1,
            4,
            ShapeCode::Code00,
            ShapeDimsMm { a: span_mm, ..ShapeDimsMm::default() },
            rounding,
            strict_bs8666,
        ) {
            rows.push(main_row);
            mark_idx += 1;
        }

        let stirrup_count = ((span_mm / 200.0).floor() as u32).max(2) + 1;
        if let Ok(tie_row) = build_bbs_row(
            &bm.name,
            &format!("{mark_idx:02}"),
            SteelGrade::B500B,
            10.0,
            1,
            stirrup_count,
            ShapeCode::Code51,
            ShapeDimsMm { a: a_mm, b: Some(b_mm), ..ShapeDimsMm::default() },
            rounding,
            strict_bs8666,
        ) {
            rows.push(tie_row);
            mark_idx += 1;
        }
    }

    // 3. Structural foundations (bottom mat U-bars Shape 21)
    for fd in model.foundations.values() {
        let cover_mm = 50.0;
        let b_mm = (fd.width_m * 1000.0 - 2.0 * cover_mm).max(300.0);
        let leg_mm = (fd.depth_m * 1000.0 - 2.0 * cover_mm).max(150.0);
        let bars_per_dir = ((fd.length_m * 1000.0 / 200.0).floor() as u32).max(3);
        if let Ok(mat_row) = build_bbs_row(
            &fd.name,
            &format!("{mark_idx:02}"),
            SteelGrade::B500B,
            16.0,
            1,
            bars_per_dir * 2,
            ShapeCode::Code21,
            ShapeDimsMm { a: leg_mm, b: Some(b_mm), c: Some(leg_mm), ..ShapeDimsMm::default() },
            rounding,
            strict_bs8666,
        ) {
            rows.push(mat_row);
            mark_idx += 1;
        }
    }

    rows.sort_by(|a, b| a.member.cmp(&b.member).then_with(|| a.bar_mark.cmp(&b.bar_mark)));

    let mut summary_by_diameter: BTreeMap<u32, f64> = BTreeMap::new();
    let mut grand_total_mass_kg = 0.0;
    for r in &rows {
        let d_key = r.bar_diameter_mm.round() as u32;
        *summary_by_diameter.entry(d_key).or_insert(0.0) += r.total_mass_kg;
        grand_total_mass_kg += r.total_mass_kg;
    }

    BbsSchedule { standard: "BS 8666:2020".to_string(), rounding_mode: rounding, rows, summary_by_diameter, grand_total_mass_kg }
}

/// Formats a `BbsSchedule` as a Markdown table + diameter summary.
pub fn bbs_to_markdown(schedule: &BbsSchedule) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "# Bar Bending Schedule ({})\n", schedule.standard);
    let _ = writeln!(out, "| Member | Mark | Type & Size | Members | Each | Total | Cut Length (mm) | Shape | A | B | C | Mass (kg) |");
    let _ = writeln!(out, "|---|---|---|---:|---:|---:|---:|---|---:|---:|---:|---:|");
    for r in &schedule.rows {
        let b_str = r.dims.b.map_or_else(|| "-".into(), |v| format!("{v:.0}"));
        let c_str = r.dims.c.map_or_else(|| "-".into(), |v| format!("{v:.0}"));
        let _ = writeln!(
            out,
            "| {} | {} | {} | {} | {} | {} | {:.0} | {} | {:.0} | {} | {} | {:.2} |",
            r.member,
            r.bar_mark,
            r.type_and_size,
            r.no_of_members,
            r.no_in_each,
            r.total_no,
            r.cut_length_mm,
            r.shape_code,
            r.dims.a,
            b_str,
            c_str,
            r.total_mass_kg
        );
    }
    let _ = writeln!(out, "\n## Summary by Bar Diameter\n");
    let _ = writeln!(out, "| Diameter (mm) | Total Mass (kg) |");
    let _ = writeln!(out, "|---:|---:|");
    for (d, mass) in &schedule.summary_by_diameter {
        let _ = writeln!(out, "| H{d} | {mass:.2} |");
    }
    let _ = writeln!(out, "| **TOTAL** | **{:.2}** |", schedule.grand_total_mass_kg);
    out
}

/// Formats a `BbsSchedule` as deterministic RFC 4180 CSV.
pub fn bbs_to_csv(schedule: &BbsSchedule) -> String {
    let mut out = String::from(
        "Member,BarMark,TypeAndSize,DiameterMm,NoOfMembers,NoInEach,TotalNo,ShapeCode,A_mm,B_mm,C_mm,RawLength_mm,CutLength_mm,UnitMass_kg_m,TotalMass_kg\n",
    );
    for r in &schedule.rows {
        let b_str = r.dims.b.map_or_else(String::new, |v| format!("{v:.0}"));
        let c_str = r.dims.c.map_or_else(String::new, |v| format!("{v:.0}"));
        let _ = writeln!(
            out,
            "{},{},{},{:.0},{},{},{},{},{:.0},{},{},{:.1},{:.0},{:.4},{:.3}",
            r.member,
            r.bar_mark,
            r.type_and_size,
            r.bar_diameter_mm,
            r.no_of_members,
            r.no_in_each,
            r.total_no,
            r.shape_code,
            r.dims.a,
            b_str,
            c_str,
            r.raw_length_mm,
            r.cut_length_mm,
            r.unit_mass_kg_m,
            r.total_mass_kg
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bs8666_mandrel_table2_and_mass_formulas_match_standard() {
        assert_eq!(mandrel_spec(12.0).min_mandrel_diameter_mm, 48.0);
        assert_eq!(mandrel_spec(16.0).min_mandrel_diameter_mm, 64.0);
        assert_eq!(mandrel_spec(20.0).min_mandrel_diameter_mm, 140.0);
        assert_eq!(mandrel_spec(25.0).min_mandrel_diameter_mm, 175.0);
        assert_eq!(mandrel_spec(25.0).min_scheduling_radius_mm, 87.0);

        assert!((bar_mass_kg_per_m(12.0) - 0.888).abs() < 0.002);
        assert!((bar_mass_kg_per_m(16.0) - 1.578).abs() < 0.002);
        assert!((bar_mass_kg_per_m(25.0) - 3.853).abs() < 0.002);
        assert!((bar_mass_kg_per_m(32.0) - 6.313).abs() < 0.002);
    }

    #[test]
    fn bs8666_shape_codes_00_11_21_51_63_and_rounding_exact() {
        // Shape 00
        let l00 = raw_cut_length_mm(ShapeCode::Code00, 16.0, &ShapeDimsMm { a: 3000.0, ..ShapeDimsMm::default() }).unwrap();
        assert_eq!(l00, 3000.0);

        // Shape 11: d=12 (r=24), A=1000, B=200 => 1000 + 200 - 12 - 12 = 1176
        let l11 = raw_cut_length_mm(ShapeCode::Code11, 12.0, &ShapeDimsMm { a: 1000.0, b: Some(200.0), ..ShapeDimsMm::default() }).unwrap();
        assert_eq!(l11, 1176.0);
        assert_eq!(round_cut_length_mm(l11, RoundingMode::Ceil25), 1200.0);
        assert_eq!(round_cut_length_mm(l11, RoundingMode::Nearest25), 1175.0);

        // Shape 21: d=16 (r=32), A=300, B=800, C=300 => 1400 - 32 - 32 = 1336
        let l21 =
            raw_cut_length_mm(ShapeCode::Code21, 16.0, &ShapeDimsMm { a: 300.0, b: Some(800.0), c: Some(300.0), ..ShapeDimsMm::default() })
                .unwrap();
        assert_eq!(l21, 1336.0);
        assert_eq!(round_cut_length_mm(l21, RoundingMode::Ceil25), 1350.0);

        // Shape 51 minimized: d=10, A=250, B=450 => 500 + 900 + 160 = 1560
        let l51 = raw_cut_length_mm(ShapeCode::Code51, 10.0, &ShapeDimsMm { a: 250.0, b: Some(450.0), ..ShapeDimsMm::default() }).unwrap();
        assert_eq!(l51, 1560.0);
        assert_eq!(round_cut_length_mm(l51, RoundingMode::Ceil25), 1575.0);

        // Shape 63 minimized: d=10, A=250, B=450 => 500 + 1350 + 150 = 2000
        let l63 = raw_cut_length_mm(ShapeCode::Code63, 10.0, &ShapeDimsMm { a: 250.0, b: Some(450.0), ..ShapeDimsMm::default() }).unwrap();
        assert_eq!(l63, 2000.0);

        // Seismic 135 link emits "99" in strict BS 8666 mode with warning
        let row = build_bbs_row(
            "C1",
            "05",
            SteelGrade::B500B,
            10.0,
            1,
            10,
            ShapeCode::CustomSeismicLink135,
            ShapeDimsMm { a: 320.0, b: Some(320.0), ..ShapeDimsMm::default() },
            RoundingMode::Ceil25,
            true,
        )
        .unwrap();
        assert_eq!(row.shape_code, "99");
        assert!(!row.warnings.is_empty());
    }
}
