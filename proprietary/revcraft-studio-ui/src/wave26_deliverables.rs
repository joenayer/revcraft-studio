//! Wave 26 Firm Deliverables (P1 #22):
//! 1. Pure-Rust CSI MasterFormat Project Manual (`GET/POST /api/studio/export/spec-manual`, Markdown & PDF 1.7)
//! 2. NYCECC 2020 Climate Zone 4A Energy Envelope Compliance Sheet (`EN-001.00` in `dob-set/pdf` & standalone `GET /api/studio/export/en001`)
//! 3. Deterministic Pure-Rust Headless 3D Shaded Perspective Renderer (`POST /api/studio/export/render`, PNG & PDF 1.7)

use std::collections::BTreeMap;
use std::fmt::Write as _;

use axum::Json;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use revcraft_cloud_workshare::Role;
use revcraft_rvt_writer::CategoryId;
use serde::{Deserialize, Serialize};

use crate::{StudioState, ft_to_m, is_3d_model_category, require_studio_role};

const FT_TO_M: f64 = 0.3048;
const IP_TO_SI_U: f64 = 5.678_263;
const MAX_RENDER_WIDTH: u32 = 1920;
const MAX_RENDER_HEIGHT: u32 = 1080;
const MIN_RENDER_DIM: u32 = 128;
const MAX_RENDER_PIXELS: usize = 1920 * 1080;
const MAX_RENDER_BOXES: usize = 25_000;

// ============================================================================
// Shared PDF 1.7 helpers (pure safe Rust, zero external crates)
// ============================================================================

fn pdf_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for ch in s.chars() {
        let c = if ch.is_ascii() && !ch.is_ascii_control() { ch } else { ' ' };
        match c {
            '\\' => out.push_str("\\\\"),
            '(' => out.push_str("\\("),
            ')' => out.push_str("\\)"),
            _ => out.push(c),
        }
    }
    out
}

fn sanitize_header_text(raw: &str, max_len: usize, fallback: &str) -> String {
    let cleaned: String =
        raw.chars().map(|c| if c.is_control() { ' ' } else { c }).collect::<String>().trim().chars().take(max_len).collect();
    if cleaned.is_empty() { fallback.to_string() } else { cleaned }
}

fn wrap_text(text: &str, max_chars: usize) -> Vec<String> {
    let cap = max_chars.max(16);
    let mut out = Vec::new();
    for raw_line in text.lines() {
        let trimmed = raw_line.trim_end();
        if trimmed.is_empty() {
            out.push(String::new());
            continue;
        }
        let mut cur = String::new();
        for word in trimmed.split_whitespace() {
            if cur.is_empty() {
                if word.chars().count() <= cap {
                    cur.push_str(word);
                } else {
                    let mut chunk = String::new();
                    for ch in word.chars() {
                        if chunk.chars().count() >= cap {
                            out.push(std::mem::take(&mut chunk));
                        }
                        chunk.push(ch);
                    }
                    cur = chunk;
                }
            } else if cur.chars().count() + 1 + word.chars().count() <= cap {
                cur.push(' ');
                cur.push_str(word);
            } else {
                out.push(std::mem::take(&mut cur));
                cur.push_str(word);
            }
        }
        if !cur.is_empty() {
            out.push(cur);
        }
    }
    out
}

fn assemble_text_pdf_1_7(pages: &[String], page_w: f64, page_h: f64) -> Vec<u8> {
    let mut pdf = Vec::with_capacity(16_384);
    pdf.extend_from_slice(b"%PDF-1.7\n%\xE2\xE3\xCF\xD3\n");
    let mut offsets: Vec<usize> = vec![0];

    let num_pages = pages.len().max(1);
    let first_page_obj = 5usize;
    let kids: String = (0..num_pages).map(|i| format!("{} 0 R", first_page_obj + i * 2)).collect::<Vec<_>>().join(" ");

    // 1: Catalog
    offsets.push(pdf.len());
    pdf.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");
    // 2: Pages
    offsets.push(pdf.len());
    let _ = write_bytes(&mut pdf, format!("2 0 obj\n<< /Type /Pages /Kids [{kids}] /Count {num_pages} >>\nendobj\n"));
    // 3: Helvetica
    offsets.push(pdf.len());
    pdf.extend_from_slice(b"3 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>\nendobj\n");
    // 4: Helvetica-Bold
    offsets.push(pdf.len());
    pdf.extend_from_slice(b"4 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold >>\nendobj\n");

    for (idx, stream) in pages.iter().enumerate() {
        let page_id = first_page_obj + idx * 2;
        let stream_id = page_id + 1;
        offsets.push(pdf.len());
        let _ = write_bytes(
            &mut pdf,
            format!(
                "{page_id} 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {page_w:.2} {page_h:.2}] /Resources << /Font << /F1 3 0 R /F2 4 0 R >> >> /Contents {stream_id} 0 R >>\nendobj\n"
            ),
        );
        offsets.push(pdf.len());
        let bytes = stream.as_bytes();
        let _ = write_bytes(&mut pdf, format!("{stream_id} 0 obj\n<< /Length {} >>\nstream\n", bytes.len()));
        pdf.extend_from_slice(bytes);
        pdf.extend_from_slice(b"\nendstream\nendobj\n");
    }

    let xref_offset = pdf.len();
    let total_objs = offsets.len();
    let _ = write_bytes(&mut pdf, format!("xref\n0 {total_objs}\n0000000000 65535 f \n"));
    for &off in offsets.iter().skip(1) {
        let _ = write_bytes(&mut pdf, format!("{off:010} 00000 n \n"));
    }
    let _ = write_bytes(&mut pdf, format!("trailer\n<< /Size {total_objs} /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n"));
    pdf
}

fn write_bytes(buf: &mut Vec<u8>, s: String) -> Result<(), ()> {
    buf.extend_from_slice(s.as_bytes());
    Ok(())
}

// ============================================================================
// 1. Pure-Rust CSI MasterFormat Project Manual (GET/POST /api/studio/export/spec-manual)
// ============================================================================

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SpecManualRequest {
    pub(crate) format: Option<String>,
    pub(crate) project_title: Option<String>,
    pub(crate) architect: Option<String>,
    pub(crate) issue_date: Option<String>,
}

struct SpecModelSnapshot {
    project_name: String,
    level_names: Vec<String>,
    total_elements: usize,
    category_counts: BTreeMap<String, usize>,
    material_lines: Vec<String>,
    room_count: usize,
    door_count: usize,
    window_count: usize,
    wall_count: usize,
    floor_count: usize,
    ceiling_count: usize,
    roof_count: usize,
    structural_count: usize,
    plumbing_count: usize,
    hvac_count: usize,
    electrical_count: usize,
}

fn snapshot_model_for_spec_manual(state: &StudioState) -> Result<SpecModelSnapshot, (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let mats = crate::phase31::build_materials_summary(&w, &cat);

    let mut category_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut room_count = 0usize;
    let mut door_count = 0usize;
    let mut window_count = 0usize;
    let mut wall_count = 0usize;
    let mut floor_count = 0usize;
    let mut ceiling_count = 0usize;
    let mut roof_count = 0usize;
    let mut structural_count = 0usize;
    let mut plumbing_count = 0usize;
    let mut hvac_count = 0usize;
    let mut electrical_count = 0usize;
    let mut total_elements = 0usize;

    for el in w.elements.iter().filter(|e| e.placed) {
        total_elements += 1;
        *category_counts.entry(format!("{:?}", el.category)).or_insert(0) += 1;
        match el.category {
            CategoryId::Room => room_count += 1,
            CategoryId::Door => door_count += 1,
            CategoryId::Window => window_count += 1,
            CategoryId::Wall => wall_count += 1,
            CategoryId::Floor => floor_count += 1,
            CategoryId::Ceiling => ceiling_count += 1,
            CategoryId::Roof => roof_count += 1,
            CategoryId::Column | CategoryId::StructuralColumn | CategoryId::Beam | CategoryId::StructuralFoundation => {
                structural_count += 1;
            }
            CategoryId::Pipe | CategoryId::PlumbingFixture => plumbing_count += 1,
            CategoryId::Duct | CategoryId::MechanicalEquipment | CategoryId::AirTerminal => hvac_count += 1,
            CategoryId::CableTray | CategoryId::ElectricalEquipment | CategoryId::LightingFixture => {
                electrical_count += 1;
            }
            _ => {}
        }
    }

    let level_names: Vec<String> = w.levels.iter().map(|l| format!("{} ({:.2} m)", l.name, ft_to_m(l.elevation_feet))).collect();
    let material_lines: Vec<String> = mats
        .materials
        .iter()
        .take(20)
        .map(|m| {
            format!(
                "{} [{}]: density {:.0} kg/m3, k={:.2} W/mK, embodied carbon {:.2} kgCO2e/kg",
                m.name, m.material_class, m.density_kg_m3, m.thermal_conductivity_w_mk, m.embodied_carbon_kgco2e_per_kg
            )
        })
        .collect();

    Ok(SpecModelSnapshot {
        project_name: state.project_id.clone(),
        level_names,
        total_elements,
        category_counts,
        material_lines,
        room_count,
        door_count,
        window_count,
        wall_count,
        floor_count,
        ceiling_count,
        roof_count,
        structural_count,
        plumbing_count,
        hvac_count,
        electrical_count,
    })
}

fn build_csi_project_manual_markdown(snap: &SpecModelSnapshot, req: &SpecManualRequest) -> String {
    let title = sanitize_header_text(req.project_title.as_deref().unwrap_or(&snap.project_name), 96, "RevCraft Studio Project");
    let architect = sanitize_header_text(
        req.architect.as_deref().unwrap_or("Registered Design Professional, RA"),
        96,
        "Registered Design Professional, RA",
    );
    let issue_date = sanitize_header_text(req.issue_date.as_deref().unwrap_or("2027-01-01"), 32, "2027-01-01");

    let mut md = String::with_capacity(8192);
    let _ = writeln!(md, "# CSI MASTERFORMAT PROJECT MANUAL");
    let _ = writeln!(md, "**Project:** {title}  ");
    let _ = writeln!(md, "**Architect of Record:** {architect}  ");
    let _ = writeln!(md, "**Issue Date:** {issue_date}  ");
    let _ = writeln!(
        md,
        "**Active BIM Scope:** {} placed elements across {} level(s) ({})\n",
        snap.total_elements,
        snap.level_names.len(),
        if snap.level_names.is_empty() { "Level 1".to_string() } else { snap.level_names.join(", ") }
    );

    let divisions: Vec<(&str, &str, String, String, String)> = vec![
        (
            "DIVISION 01 - GENERAL REQUIREMENTS",
            "SECTION 01 10 00 - SUMMARY OF WORK & SUBMITTALS",
            format!(
                "Work comprises all labor, materials, and coordination for {title} ({} modeled BIM elements across {} levels, {} rooms). Comply with NYC Building Code and NYCECC 2020.",
                snap.total_elements,
                snap.level_names.len().max(1),
                snap.room_count
            ),
            "Submit shop drawings, BIM coordination models (IFC4), COBie 2.4 handover spreadsheets, and product data electronically prior to fabrication.".to_string(),
            "Maintain record BIM model synchronized with field conditions; conduct weekly clash coordination sweeps prior to rough-in.".to_string(),
        ),
        (
            "DIVISION 03 - CONCRETE",
            "SECTION 03 30 00 - CAST-IN-PLACE CONCRETE",
            format!(
                "Furnish and place structural concrete foundations, slabs, and columns ({} floor slabs, {} structural elements modeled).",
                snap.floor_count, snap.structural_count
            ),
            "Normal-weight concrete per ACI 318: f'c = 4,000 psi (slabs) and 5,000 psi (columns/foundations), ASTM C150 Type I/II Portland cement, ASTM A615 Grade 60 reinforcing steel.".to_string(),
            "Consolidate concrete with mechanical vibrators; moist-cure minimum 7 days; perform ASTM C39 cylinder strength testing.".to_string(),
        ),
        (
            "DIVISION 04 - MASONRY",
            "SECTION 04 20 00 - UNIT MASONRY",
            format!(
                "Provide concrete unit masonry (CMU) fire-rated shaft enclosures and backup walls coordinated with {} modeled wall assemblies.",
                snap.wall_count
            ),
            "ASTM C90 load-bearing normal-weight CMU, Type S mortar per ASTM C270, ASTM C476 coarse grout, stainless-steel cavity wall ties.".to_string(),
            "Lay masonry units in running bond with 3/8-inch concave tooled joints; grout reinforced cells solid in lifts not exceeding 4 feet.".to_string(),
        ),
        (
            "DIVISION 05 - METALS",
            "SECTION 05 12 00 - STRUCTURAL STEEL FRAMING",
            format!(
                "Fabricate and erect structural steel beams, columns, and miscellaneous metals ({} structural members modeled).",
                snap.structural_count
            ),
            "ASTM A992 wide-flange shapes, ASTM A500 Grade C HSS columns, ASTM F3125 Grade A325 high-strength bolts, AWS D1.1 E70XX weld electrodes.".to_string(),
            "Erect steel plumb within AISC Code of Standard Practice tolerances; perform ultrasonic and magnetic-particle special inspections on moment welds.".to_string(),
        ),
        (
            "DIVISION 07 - THERMAL AND MOISTURE PROTECTION",
            "SECTION 07 21 00 - THERMAL INSULATION & SECTION 07 50 00 - MEMBRANE ROOFING",
            format!(
                "Provide continuous exterior thermal envelope insulation, air/vapor barrier, and roofing assemblies ({} wall assemblies, {} roof assemblies) compliant with NYCECC 2020 Climate Zone 4A.",
                snap.wall_count, snap.roof_count
            ),
            "Mineral wool continuous exterior insulation (R-15 ci minimum, ASTM C665), fluid-applied air barrier (ASTM E2357), 60-mil TPO/EPDM membrane roof over R-30 ci polyiso.".to_string(),
            "Seal all penetrations, slab edges, and window perimeters continuously; perform ASTM E779 blower-door airtightness verification.".to_string(),
        ),
        (
            "DIVISION 08 - OPENINGS",
            "SECTION 08 11 13 - HOLLOW METAL DOORS & SECTION 08 51 13 - ALUMINUM WINDOWS",
            format!(
                "Furnish and install {} modeled doors (including fire-rated egress doors) and {} modeled glazed window/curtain-wall openings.",
                snap.door_count, snap.window_count
            ),
            "16-gauge galvanized steel frames (ANSI/SDI A250.8), Grade 1 lever hardware (BHMA A156.2), thermally broken aluminum frames with Low-E insulated glazing (U <= 0.36 IP / 2.04 W/m2K, SHGC <= 0.36).".to_string(),
            "Shim frames plumb and square; verify ADA opening force (<= 5 lbf interior) and panic hardware egress operation; water-test fenestration per AAMA 501.2.".to_string(),
        ),
        (
            "DIVISION 09 - FINISHES",
            "SECTION 09 29 00 - GYPSUM BOARD, 09 51 00 - CEILINGS & 09 65 00 - FLOORING",
            format!(
                "Provide interior gypsum board partitions, acoustical ceilings ({} ceiling elements), and floor finishes across {} modeled rooms.",
                snap.ceiling_count, snap.room_count
            ),
            "5/8-inch Type X gypsum board (ASTM C1396), 20-gauge steel framing (ASTM C645), NRC >= 0.70 mineral-fiber ACT panels, low-VOC zero-phthalate resilient flooring and latex paint.".to_string(),
            "Tape and finish gypsum joints to GA-214 Level 4; level floor substrates within 3/16 inch in 10 feet prior to adhesive flooring installation.".to_string(),
        ),
        (
            "DIVISION 22 - PLUMBING",
            "SECTION 22 11 00 - WATER DISTRIBUTION & SECTION 22 40 00 - PLUMBING FIXTURES",
            format!(
                "Furnish domestic cold/hot water piping, sanitary/vent stacks, and low-flow fixtures ({} plumbing elements modeled).",
                snap.plumbing_count
            ),
            "Type L copper domestic water piping (ASTM B88), no-hub cast-iron sanitary piping (CISPI 301), EPA WaterSense fixtures (1.28 gpf water closets, 0.5 gpm lavatories).".to_string(),
            "Hydrostatically test domestic water lines at 125 psig for 4 hours; sanitize potable systems per AWWA C651 before commissioning.".to_string(),
        ),
        (
            "DIVISION 23 - HEATING, VENTILATING, AND AIR CONDITIONING (HVAC)",
            "SECTION 23 31 00 - HVAC DUCTS & SECTION 23 70 00 - CENTRAL HVAC EQUIPMENT",
            format!(
                "Provide high-efficiency HVAC air-handling equipment, supply/return ductwork, and air terminals ({} mechanical elements modeled).",
                snap.hvac_count
            ),
            "Galvanized sheet-metal ductwork per SMACNA Seal Class A, high-efficiency VRF/heat-pump air handlers with MERV-13 filtration and energy recovery ventilators (ASHRAE 90.1 / NYCECC).".to_string(),
            "Pressure-test medium-pressure ducts per SMACNA; execute NEBB/AABC testing, adjusting, and balancing (TAB) across all zones.".to_string(),
        ),
        (
            "DIVISION 26 - ELECTRICAL",
            "SECTION 26 05 36 - CABLE TRAYS, 26 24 00 - PANELBOARDS & 26 51 00 - LIGHTING",
            format!(
                "Furnish power distribution, raceways, emergency circuits, and LED interior lighting ({} electrical elements modeled).",
                snap.electrical_count
            ),
            "UL-listed copper busbar panelboards (NFPA 70 / NYC Electrical Code), aluminum ladder cable trays (NEMA VE 1), DLC-listed LED luminaires (<= 0.75 W/ft2 LPD) with occupancy/daylight dimming controls.".to_string(),
            "Megger-test feeders prior to energization; perform functional acceptance testing of lighting controls per NYCECC Section C408.".to_string(),
        ),
    ];

    for (div_hdr, sec_hdr, p1, p2, p3) in divisions {
        let _ = writeln!(md, "## {div_hdr}");
        let _ = writeln!(md, "### {sec_hdr}\n");
        let _ = writeln!(md, "#### PART 1 - GENERAL\n{p1}\n");
        let _ = writeln!(md, "#### PART 2 - PRODUCTS\n{p2}\n");
        let _ = writeln!(md, "#### PART 3 - EXECUTION\n{p3}\n");
    }

    let _ = writeln!(md, "## APPENDIX A - ACTIVE BIM MATERIAL SCHEDULE");
    if snap.material_lines.is_empty() {
        let _ = writeln!(md, "- Standard reference materials applied.");
    } else {
        for line in &snap.material_lines {
            let _ = writeln!(md, "- {line}");
        }
    }
    if !snap.category_counts.is_empty() {
        let _ = writeln!(md, "\n## APPENDIX B - MODELED ELEMENT COUNTS");
        for (cat, cnt) in &snap.category_counts {
            let _ = writeln!(md, "- {cat}: {cnt}");
        }
    }

    md
}

fn render_spec_manual_pdf(markdown: &str, project_title: &str) -> Vec<u8> {
    let page_w = 612.0_f64;
    let page_h = 792.0_f64;
    let margin_x = 54.0_f64;
    let top_y = page_h - 60.0;
    let bottom_y = 54.0_f64;
    let line_h = 12.5_f64;
    let max_chars = 88usize;

    let lines = wrap_text(markdown, max_chars);
    let mut pages: Vec<String> = Vec::new();
    let mut cur = String::with_capacity(4096);
    let mut y = top_y;
    let mut page_num = 1usize;

    let start_page = |buf: &mut String, pnum: usize, title: &str| {
        buf.clear();
        let _ = writeln!(buf, "0.60 w 0.3 G 54.00 756.00 m 558.00 756.00 l S");
        let _ = writeln!(buf, "BT /F2 9.0 Tf 54.00 762.00 Td ({} - CSI MASTERFORMAT PROJECT MANUAL) Tj ET", pdf_escape(title));
        let _ = writeln!(buf, "0.60 w 0.3 G 54.00 42.00 m 558.00 42.00 l S");
        let _ = writeln!(buf, "BT /F1 8.0 Tf 54.00 30.00 Td (RevCraft Studio Pure-Rust Specification Engine) Tj ET");
        let _ = writeln!(buf, "BT /F1 8.0 Tf 508.00 30.00 Td (Page {pnum}) Tj ET");
    };

    start_page(&mut cur, page_num, project_title);

    for line in &lines {
        if y < bottom_y + line_h {
            pages.push(std::mem::take(&mut cur));
            page_num += 1;
            start_page(&mut cur, page_num, project_title);
            y = top_y;
        }
        let (font, size, clean) = if let Some(rest) = line.strip_prefix("# ") {
            ("/F2", 13.0, rest)
        } else if let Some(rest) = line.strip_prefix("## ") {
            ("/F2", 11.0, rest)
        } else if let Some(rest) = line.strip_prefix("### ") {
            ("/F2", 10.0, rest)
        } else if let Some(rest) = line.strip_prefix("#### ") {
            ("/F2", 9.5, rest)
        } else {
            ("/F1", 9.0, line.as_str())
        };
        if !clean.is_empty() {
            let _ = writeln!(cur, "BT {font} {size:.1} Tf {margin_x:.2} {y:.2} Td ({}) Tj ET", pdf_escape(clean));
        }
        y -= if size >= 11.0 { line_h + 3.0 } else { line_h };
    }
    if !cur.is_empty() {
        pages.push(cur);
    }
    if pages.is_empty() {
        pages.push(String::new());
    }
    assemble_text_pdf_1_7(&pages, page_w, page_h)
}

async fn export_spec_manual_impl(state: StudioState, req: SpecManualRequest) -> Result<Response, (StatusCode, String)> {
    let format = req.format.as_deref().unwrap_or("markdown").trim().to_ascii_lowercase();
    if !matches!(format.as_str(), "markdown" | "md" | "pdf") {
        return Err((StatusCode::BAD_REQUEST, format!("unsupported spec-manual format '{format}' (use markdown or pdf)")));
    }
    let snap = snapshot_model_for_spec_manual(&state)?;
    let title = sanitize_header_text(req.project_title.as_deref().unwrap_or(&snap.project_name), 96, "RevCraft Studio Project");

    tokio::task::spawn_blocking(move || {
        let md = build_csi_project_manual_markdown(&snap, &req);
        if format == "pdf" {
            let pdf = render_spec_manual_pdf(&md, &title);
            let mut res = (StatusCode::OK, pdf).into_response();
            res.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("application/pdf"));
            res.headers_mut()
                .insert(header::CONTENT_DISPOSITION, HeaderValue::from_static("attachment; filename=\"revcraft-project-manual.pdf\""));
            res.headers_mut().insert(HeaderName::from_static("x-content-type-options"), HeaderValue::from_static("nosniff"));
            res
        } else {
            let mut res = (StatusCode::OK, md).into_response();
            res.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("text/markdown; charset=utf-8"));
            res.headers_mut()
                .insert(header::CONTENT_DISPOSITION, HeaderValue::from_static("attachment; filename=\"revcraft-project-manual.md\""));
            res.headers_mut().insert(HeaderName::from_static("x-content-type-options"), HeaderValue::from_static("nosniff"));
            res
        }
    })
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("spec-manual worker failed: {e}")))
}

pub(crate) async fn export_spec_manual_get(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Query(req): Query<SpecManualRequest>,
) -> Result<Response, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    export_spec_manual_impl(state, req).await
}

pub(crate) async fn export_spec_manual_post(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<SpecManualRequest>,
) -> Result<Response, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    export_spec_manual_impl(state, req).await
}

// ============================================================================
// 2. EN-001.00 NYCECC 2020 Energy Envelope Compliance Sheet
// ============================================================================

#[derive(Debug, Clone, Serialize)]
pub struct EnergyEnvelopeRow {
    pub assembly: String,
    pub area_m2: f64,
    pub proposed_u_si: f64,
    pub proposed_u_ip: f64,
    pub limit_u_si: f64,
    pub limit_u_ip: f64,
    pub shgc: Option<f64>,
    pub shgc_limit: Option<f64>,
    pub status: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct EnergyEnvelopeSheetSummary {
    pub sheet_number: String,
    pub project_name: String,
    pub code_standard: String,
    pub climate_zone: String,
    pub wall_area_m2: f64,
    pub roof_area_m2: f64,
    pub glazing_area_m2: f64,
    pub wwr_pct: f64,
    pub wwr_limit_pct: f64,
    pub wwr_pass: bool,
    pub overall_pass: bool,
    pub rows: Vec<EnergyEnvelopeRow>,
}

fn round3(v: f64) -> f64 {
    if v.is_finite() { (v * 1000.0).round() / 1000.0 } else { 0.0 }
}

fn round2(v: f64) -> f64 {
    if v.is_finite() { (v * 100.0).round() / 100.0 } else { 0.0 }
}

pub(crate) fn compute_energy_envelope_summary(state: &StudioState) -> Result<EnergyEnvelopeSheetSummary, (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;

    // NYCECC 2020 Climate Zone 4A (Table C402.1.4 / C402.4) limits
    let wall_u_limit_ip = 0.055_f64;
    let roof_u_limit_ip = 0.032_f64;
    let glaz_u_limit_ip = 0.360_f64;
    let shgc_limit = 0.36_f64;
    let wwr_limit_pct = 40.0_f64;

    let wall_u_limit_si = wall_u_limit_ip * IP_TO_SI_U;
    let roof_u_limit_si = roof_u_limit_ip * IP_TO_SI_U;
    let glaz_u_limit_si = glaz_u_limit_ip * IP_TO_SI_U;

    // Accumulate from explicit energy_spaces if present; otherwise derive from active 3D model geometry
    let mut wall_area = 0.0_f64;
    let mut wall_ua = 0.0_f64;
    let mut roof_area = 0.0_f64;
    let mut roof_ua = 0.0_f64;
    let mut glaz_area = 0.0_f64;
    let mut glaz_ua = 0.0_f64;
    let mut glaz_shgc_area = 0.0_f64;

    for sp in &w.energy_spaces {
        for sf in &sp.envelope_surfaces {
            if !sf.area_m2.is_finite() || sf.area_m2 <= 0.0 || !sf.u_value_w_m2k.is_finite() || sf.u_value_w_m2k <= 0.0 {
                continue;
            }
            if sf.kind.is_fenestration() {
                glaz_area += sf.area_m2;
                glaz_ua += sf.area_m2 * sf.u_value_w_m2k;
                let shgc = sf.shgc.filter(|v| v.is_finite() && *v > 0.0).unwrap_or(0.32);
                glaz_shgc_area += sf.area_m2 * shgc;
            } else if format!("{:?}", sf.kind).to_ascii_lowercase().contains("roof") {
                roof_area += sf.area_m2;
                roof_ua += sf.area_m2 * sf.u_value_w_m2k;
            } else {
                wall_area += sf.area_m2;
                wall_ua += sf.area_m2 * sf.u_value_w_m2k;
            }
        }
    }

    // Fall back to active BIM model geometry for any assembly category with zero explicit energy_spaces area
    let mut geom_wall = 0.0_f64;
    let mut geom_roof = 0.0_f64;
    let mut geom_glaz = 0.0_f64;
    let mut geom_floor = 0.0_f64;
    for el in w.elements.iter().filter(|e| e.placed) {
        let dx = (el.bbox.max[0] - el.bbox.min[0]).abs() * FT_TO_M;
        let dy = (el.bbox.max[1] - el.bbox.min[1]).abs() * FT_TO_M;
        let dz = (el.bbox.max[2] - el.bbox.min[2]).abs() * FT_TO_M;
        if !dx.is_finite() || !dy.is_finite() || !dz.is_finite() {
            continue;
        }
        match el.category {
            CategoryId::Wall => geom_wall += dx.max(dy) * dz.max(2.4),
            CategoryId::Roof => geom_roof += (dx * dy).max(1.0),
            CategoryId::Window => geom_glaz += dx.max(dy) * dz.max(0.8),
            CategoryId::Floor => geom_floor += (dx * dy).max(1.0),
            _ => {}
        }
    }

    let (wall_u_si, wall_assumed) = if wall_area > 1e-6 {
        (wall_ua / wall_area, false)
    } else {
        wall_area = geom_wall.max(10.0);
        (0.285, true) // Compliant insulated exterior wall assembly (R-20 ci)
    };
    let (roof_u_si, roof_assumed) = if roof_area > 1e-6 {
        (roof_ua / roof_area, false)
    } else {
        roof_area = if geom_roof > 1e-6 { geom_roof } else { geom_floor.max(10.0) };
        (0.165, true) // Compliant R-30 ci membrane roof assembly
    };
    let (glaz_u_si, glaz_shgc, glaz_assumed) = if glaz_area > 1e-6 {
        (glaz_ua / glaz_area, glaz_shgc_area / glaz_area, false)
    } else {
        glaz_area = geom_glaz;
        (1.874, 0.32, true) // Compliant double-glazed Low-E thermally broken aluminum (U=0.33 IP)
    };

    let gross_wall = wall_area + glaz_area;
    let wwr_pct = if gross_wall > 1e-6 && glaz_area.is_finite() { (glaz_area / gross_wall) * 100.0 } else { 0.0 };
    let wwr_pass = wwr_pct <= wwr_limit_pct + 1e-6;

    let wall_pass = wall_u_si <= wall_u_limit_si + 1e-6;
    let roof_pass = roof_u_si <= roof_u_limit_si + 1e-6;
    let glaz_pass = glaz_u_si <= glaz_u_limit_si + 1e-6 && glaz_shgc <= shgc_limit + 1e-6;

    let rows = vec![
        EnergyEnvelopeRow {
            assembly: if wall_assumed {
                "OPAQUE EXTERIOR WALLS [ASSUMED DEFAULT]".to_string()
            } else {
                "OPAQUE EXTERIOR WALLS (MASS / STEEL FRAME)".to_string()
            },
            area_m2: round2(wall_area),
            proposed_u_si: round3(wall_u_si),
            proposed_u_ip: round3(wall_u_si / IP_TO_SI_U),
            limit_u_si: round3(wall_u_limit_si),
            limit_u_ip: round3(wall_u_limit_ip),
            shgc: None,
            shgc_limit: None,
            status: if wall_pass { "PASS".to_string() } else { "FAIL".to_string() },
        },
        EnergyEnvelopeRow {
            assembly: if roof_assumed {
                "ROOF INSULATION ABOVE DECK [ASSUMED DEFAULT]".to_string()
            } else {
                "INSULATION ENTIRELY ABOVE ROOF DECK".to_string()
            },
            area_m2: round2(roof_area),
            proposed_u_si: round3(roof_u_si),
            proposed_u_ip: round3(roof_u_si / IP_TO_SI_U),
            limit_u_si: round3(roof_u_limit_si),
            limit_u_ip: round3(roof_u_limit_ip),
            shgc: None,
            shgc_limit: None,
            status: if roof_pass { "PASS".to_string() } else { "FAIL".to_string() },
        },
        EnergyEnvelopeRow {
            assembly: if glaz_assumed {
                "VERTICAL FENESTRATION [ASSUMED DEFAULT]".to_string()
            } else {
                "VERTICAL FENESTRATION (FIXED / OPERABLE GLAZING)".to_string()
            },
            area_m2: round2(glaz_area),
            proposed_u_si: round3(glaz_u_si),
            proposed_u_ip: round3(glaz_u_si / IP_TO_SI_U),
            limit_u_si: round3(glaz_u_limit_si),
            limit_u_ip: round3(glaz_u_limit_ip),
            shgc: Some(round2(glaz_shgc)),
            shgc_limit: Some(shgc_limit),
            status: if glaz_pass { "PASS".to_string() } else { "FAIL".to_string() },
        },
        EnergyEnvelopeRow {
            assembly: "WINDOW-TO-WALL RATIO (WWR %)".to_string(),
            area_m2: round2(gross_wall),
            proposed_u_si: round2(wwr_pct),
            proposed_u_ip: round2(wwr_pct),
            limit_u_si: wwr_limit_pct,
            limit_u_ip: wwr_limit_pct,
            shgc: None,
            shgc_limit: None,
            status: if wwr_pass { "PASS".to_string() } else { "FAIL".to_string() },
        },
    ];

    Ok(EnergyEnvelopeSheetSummary {
        sheet_number: "EN-001.00".to_string(),
        project_name: state.project_id.clone(),
        code_standard: "NYCECC 2020 (Table C402.1.4 / C402.4)".to_string(),
        climate_zone: "CLIMATE ZONE 4A (NEW YORK CITY)".to_string(),
        wall_area_m2: round2(wall_area),
        roof_area_m2: round2(roof_area),
        glazing_area_m2: round2(glaz_area),
        wwr_pct: round2(wwr_pct),
        wwr_limit_pct,
        wwr_pass,
        overall_pass: wall_pass && roof_pass && glaz_pass && wwr_pass,
        rows,
    })
}

pub(crate) fn draw_en001_sheet_in_rect(s: &mut String, summary: &EnergyEnvelopeSheetSummary, x: f64, y: f64, w: f64, h: f64) {
    let _ = writeln!(s, "q {x:.2} {y:.2} {w:.2} {h:.2} re W n");
    let pad = 16.0_f64;
    let mut cy = y + h - 26.0;

    let _ = writeln!(s, "BT /F2 14.0 Tf {:.2} {cy:.2} Td (EN-001.00 - NYCECC 2020 ENERGY ENVELOPE COMPLIANCE SUMMARY) Tj ET", x + pad);
    cy -= 18.0;
    let _ = writeln!(
        s,
        "BT /F1 9.5 Tf {:.2} {cy:.2} Td (PROJECT: {} | CODE: {} | {}) Tj ET",
        x + pad,
        pdf_escape(&summary.project_name),
        pdf_escape(&summary.code_standard),
        pdf_escape(&summary.climate_zone)
    );
    cy -= 18.0;
    let verdict =
        if summary.overall_pass { "OVERALL ENVELOPE STATUS: PASS (COMPLIANT)" } else { "OVERALL ENVELOPE STATUS: FAIL (ACTION REQUIRED)" };
    let _ = writeln!(s, "BT /F2 10.5 Tf {:.2} {cy:.2} Td ({verdict}) Tj ET", x + pad);
    cy -= 22.0;

    // Table header
    let tbl_w = (w - 2.0 * pad).max(200.0);
    let col_fracs = [0.34, 0.11, 0.12, 0.12, 0.11, 0.10, 0.10];
    let headers = ["ENVELOPE ASSEMBLY", "AREA (m2)", "PROP U (IP)", "MAX U (IP)", "PROP U (SI)", "SHGC", "STATUS"];
    let row_h = 22.0_f64;

    let _ = writeln!(s, "0.92 g {:.2} {:.2} {tbl_w:.2} {row_h:.2} re f 0 g", x + pad, cy - row_h);
    let _ = writeln!(s, "0.80 w 0 G {:.2} {:.2} {tbl_w:.2} {row_h:.2} re S", x + pad, cy - row_h);
    let mut cx = x + pad;
    for (idx, hdr) in headers.iter().enumerate() {
        let cw = tbl_w * col_fracs[idx];
        let _ = writeln!(s, "BT /F2 8.2 Tf {:.2} {:.2} Td ({hdr}) Tj ET", cx + 4.0, cy - 14.5);
        if idx > 0 {
            let _ = writeln!(s, "0.50 w 0 G {cx:.2} {cy:.2} m {cx:.2} {:.2} l S", cy - row_h);
        }
        cx += cw;
    }
    cy -= row_h;

    for row in &summary.rows {
        let _ = writeln!(s, "0.60 w 0 G {:.2} {:.2} {tbl_w:.2} {row_h:.2} re S", x + pad, cy - row_h);
        let is_wwr = row.assembly.contains("WWR");
        let cells = [
            row.assembly.clone(),
            format!("{:.1}", row.area_m2),
            if is_wwr { format!("{:.1}%", row.proposed_u_ip) } else { format!("{:.3}", row.proposed_u_ip) },
            if is_wwr { format!("{:.1}%", row.limit_u_ip) } else { format!("{:.3}", row.limit_u_ip) },
            if is_wwr { format!("{:.1}%", row.proposed_u_si) } else { format!("{:.3}", row.proposed_u_si) },
            match (row.shgc, row.shgc_limit) {
                (Some(s_val), Some(s_lim)) => format!("{s_val:.2}/{s_lim:.2}"),
                _ => "N/A".to_string(),
            },
            row.status.clone(),
        ];
        let mut rcx = x + pad;
        for (idx, val) in cells.iter().enumerate() {
            let cw = tbl_w * col_fracs[idx];
            let font = if idx == 6 { "/F2" } else { "/F1" };
            let _ = writeln!(s, "BT {font} 8.0 Tf {:.2} {:.2} Td ({}) Tj ET", rcx + 4.0, cy - 14.5, pdf_escape(val));
            if idx > 0 {
                let _ = writeln!(s, "0.40 w 0 G {rcx:.2} {cy:.2} m {rcx:.2} {:.2} l S", cy - row_h);
            }
            rcx += cw;
        }
        cy -= row_h;
    }

    cy -= 20.0;
    let notes = [
        "ENERGY CODE COMPLIANCE NOTES (NYCECC 2020 - CLIMATE ZONE 4A):",
        "1. Thermal envelope calculations reflect active BIM wall, roof, and vertical fenestration geometry.",
        "2. Continuous air barrier required per NYCECC Section C402.5 (max 0.40 cfm/ft2 @ 75 Pa).",
        "3. Commissioning & functional testing of HVAC and lighting controls required per Section C408.",
        &format!(
            "4. Summary: Opaque Wall {:.1} m2 | Roof {:.1} m2 | Glazing {:.1} m2 | WWR {:.1}% (Limit {:.1}%).",
            summary.wall_area_m2, summary.roof_area_m2, summary.glazing_area_m2, summary.wwr_pct, summary.wwr_limit_pct
        ),
    ];
    for (idx, note) in notes.iter().enumerate() {
        let font = if idx == 0 { "/F2" } else { "/F1" };
        let _ = writeln!(s, "BT {font} 8.5 Tf {:.2} {cy:.2} Td ({}) Tj ET", x + pad, pdf_escape(note));
        cy -= 14.0;
    }
    let _ = writeln!(s, "Q");
}

#[derive(Debug, Default, Deserialize)]
pub(crate) struct En001Query {
    pub(crate) format: Option<String>,
}

pub(crate) async fn export_en001_standalone(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Query(q): Query<En001Query>,
) -> Result<Response, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let fmt = q.format.as_deref().unwrap_or("pdf").trim().to_ascii_lowercase();
    if !matches!(fmt.as_str(), "pdf" | "json") {
        return Err((StatusCode::BAD_REQUEST, format!("unsupported en001 format '{fmt}' (use pdf or json)")));
    }
    let summary = compute_energy_envelope_summary(&state)?;
    if fmt == "json" {
        return Ok(Json(summary).into_response());
    }
    tokio::task::spawn_blocking(move || {
        let page_w = 792.0_f64;
        let page_h = 612.0_f64;
        let mut stream = String::with_capacity(4096);
        let _ = writeln!(stream, "1.50 w 0 G 20.00 20.00 752.00 572.00 re S");
        draw_en001_sheet_in_rect(&mut stream, &summary, 28.0, 28.0, 736.0, 556.0);
        let pdf = assemble_text_pdf_1_7(&[stream], page_w, page_h);
        let mut res = (StatusCode::OK, pdf).into_response();
        res.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("application/pdf"));
        res.headers_mut().insert(header::CONTENT_DISPOSITION, HeaderValue::from_static("attachment; filename=\"EN-001.00-nycecc.pdf\""));
        res.headers_mut().insert(HeaderName::from_static("x-content-type-options"), HeaderValue::from_static("nosniff"));
        res
    })
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("en001 pdf worker failed: {e}")))
}

// ============================================================================
// 3. Deterministic Pure-Rust Headless 3D Shaded Perspective Renderer
// ============================================================================

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct StudioRenderRequest {
    pub(crate) camera: Option<String>,
    pub(crate) room_id: Option<u32>,
    pub(crate) width: Option<u32>,
    pub(crate) height: Option<u32>,
    pub(crate) format: Option<String>,
    pub(crate) sun_azimuth_deg: Option<f64>,
    pub(crate) sun_elevation_deg: Option<f64>,
}

#[derive(Clone)]
struct RenderBox {
    min: [f64; 3],
    max: [f64; 3],
    color: [f32; 3],
}

fn category_albedo_rgb(cat: CategoryId) -> [f32; 3] {
    match cat {
        CategoryId::Wall => [0.84, 0.82, 0.78],
        CategoryId::Floor => [0.68, 0.67, 0.65],
        CategoryId::Roof => [0.44, 0.48, 0.54],
        CategoryId::Ceiling => [0.92, 0.92, 0.90],
        CategoryId::Window => [0.42, 0.68, 0.86],
        CategoryId::Door => [0.58, 0.38, 0.24],
        CategoryId::Column | CategoryId::StructuralColumn | CategoryId::Beam | CategoryId::StructuralFoundation => [0.52, 0.55, 0.60],
        CategoryId::Duct | CategoryId::MechanicalEquipment | CategoryId::AirTerminal => [0.22, 0.58, 0.82],
        CategoryId::Pipe | CategoryId::PlumbingFixture => [0.20, 0.66, 0.48],
        CategoryId::CableTray | CategoryId::ElectricalEquipment | CategoryId::LightingFixture => [0.86, 0.62, 0.18],
        _ => [0.72, 0.74, 0.76],
    }
}

fn vec3_sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn vec3_dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn vec3_cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn vec3_norm(a: [f64; 3]) -> [f64; 3] {
    let len = (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt();
    if len > 1e-12 { [a[0] / len, a[1] / len, a[2] / len] } else { [0.0, 0.0, 1.0] }
}

fn rasterize_scene_rgb(boxes: &[RenderBox], width: usize, height: usize, eye: [f64; 3], target: [f64; 3], sun_dir: [f64; 3]) -> Vec<u8> {
    let mut rgb = vec![0u8; width * height * 3];
    let mut zbuf = vec![f32::INFINITY; width * height];

    // Sky-to-ground gradient backdrop
    for y in 0..height {
        let t = (y as f32) / (height.max(1) as f32);
        let (r, g, b) = if t < 0.56 {
            let k = t / 0.56;
            (0.60 + 0.30 * k, 0.77 + 0.16 * k, 0.94 + 0.04 * k)
        } else {
            let k = (t - 0.56) / 0.44;
            (0.76 - 0.14 * k, 0.75 - 0.13 * k, 0.71 - 0.12 * k)
        };
        let row = y * width * 3;
        for x in 0..width {
            let i = row + x * 3;
            rgb[i] = (r.clamp(0.0, 1.0) * 255.0) as u8;
            rgb[i + 1] = (g.clamp(0.0, 1.0) * 255.0) as u8;
            rgb[i + 2] = (b.clamp(0.0, 1.0) * 255.0) as u8;
        }
    }

    // Camera basis (Z-up architectural world)
    let forward = vec3_norm(vec3_sub(target, eye));
    let world_up = if forward[2].abs() > 0.98 { [0.0, 1.0, 0.0] } else { [0.0, 0.0, 1.0] };
    let right = vec3_norm(vec3_cross(forward, world_up));
    let up = vec3_norm(vec3_cross(right, forward));

    let fov_y = 48.0_f64.to_radians();
    let focal = 0.5 * (height as f64) / (0.5 * fov_y).tan();
    let cx = 0.5 * (width as f64);
    let cy = 0.5 * (height as f64);
    let near = 0.15_f64;

    let to_cam = |p: [f64; 3]| -> [f64; 3] {
        let d = vec3_sub(p, eye);
        [vec3_dot(d, right), vec3_dot(d, up), vec3_dot(d, forward)]
    };

    let project_cam = |v: [f64; 3]| -> [f64; 3] {
        let inv_z = 1.0 / v[2];
        let sx = cx + (v[0] * inv_z) * focal;
        let sy = cy - (v[1] * inv_z) * focal;
        [sx, sy, v[2]]
    };

    // Sutherland-Hodgman near-plane clip (z >= near) in camera space
    let clip_tri_near = |v0: [f64; 3], v1: [f64; 3], v2: [f64; 3]| -> ([[f64; 3]; 4], usize) {
        let input = [v0, v1, v2];
        let mut out = [[0.0_f64; 3]; 4];
        let mut n = 0usize;
        for i in 0..3 {
            let a = input[i];
            let b = input[(i + 1) % 3];
            let in_a = a[2] >= near;
            let in_b = b[2] >= near;
            if in_a && n < 4 {
                out[n] = a;
                n += 1;
            }
            if in_a != in_b && n < 4 {
                let denom = b[2] - a[2];
                if denom.abs() > 1e-12 {
                    let t = ((near - a[2]) / denom).clamp(0.0, 1.0);
                    out[n] = [a[0] + t * (b[0] - a[0]), a[1] + t * (b[1] - a[1]), near];
                    n += 1;
                }
            }
        }
        (out, n)
    };

    // 6 faces of an AABB (outward normals + quad vertex indices)
    let faces: [([usize; 4], [f64; 3]); 6] = [
        ([0, 1, 2, 3], [0.0, 0.0, -1.0]), // bottom
        ([4, 7, 6, 5], [0.0, 0.0, 1.0]),  // top
        ([0, 4, 5, 1], [0.0, -1.0, 0.0]), // south
        ([2, 6, 7, 3], [0.0, 1.0, 0.0]),  // north
        ([0, 3, 7, 4], [-1.0, 0.0, 0.0]), // west
        ([1, 5, 6, 2], [1.0, 0.0, 0.0]),  // east
    ];

    let max_x_f = (width.saturating_sub(1)) as f64;
    let max_y_f = (height.saturating_sub(1)) as f64;

    for b in boxes {
        let cam_corners = [
            to_cam([b.min[0], b.min[1], b.min[2]]),
            to_cam([b.max[0], b.min[1], b.min[2]]),
            to_cam([b.max[0], b.max[1], b.min[2]]),
            to_cam([b.min[0], b.max[1], b.min[2]]),
            to_cam([b.min[0], b.min[1], b.max[2]]),
            to_cam([b.max[0], b.min[1], b.max[2]]),
            to_cam([b.max[0], b.max[1], b.max[2]]),
            to_cam([b.min[0], b.max[1], b.max[2]]),
        ];

        for (quad, normal) in &faces {
            // Lambertian sun + hemisphere sky/ground ambient lighting
            let ndotl = vec3_dot(*normal, sun_dir).max(0.0) as f32;
            let hemi = 0.28 + 0.14 * ((normal[2] as f32) * 0.5 + 0.5);
            let shade = (hemi + 0.65 * ndotl).clamp(0.15, 1.0);
            let cr = (b.color[0] * shade * 255.0).clamp(0.0, 255.0) as u8;
            let cg = (b.color[1] * shade * 255.0).clamp(0.0, 255.0) as u8;
            let cb = (b.color[2] * shade * 255.0).clamp(0.0, 255.0) as u8;

            let tris = [[quad[0], quad[1], quad[2]], [quad[0], quad[2], quad[3]]];
            for tri in tris {
                let (clipped, count) = clip_tri_near(cam_corners[tri[0]], cam_corners[tri[1]], cam_corners[tri[2]]);
                if count < 3 {
                    continue;
                }
                let sub_tris = [
                    Some((clipped[0], clipped[1], clipped[2])),
                    if count == 4 { Some((clipped[0], clipped[2], clipped[3])) } else { None },
                ];
                for sub in sub_tris.into_iter().flatten() {
                    let p0 = project_cam(sub.0);
                    let p1 = project_cam(sub.1);
                    let p2 = project_cam(sub.2);
                    if !p0.iter().chain(p1.iter()).chain(p2.iter()).all(|v| v.is_finite()) {
                        continue;
                    }
                    let raw_min_x = p0[0].min(p1[0]).min(p2[0]).floor();
                    let raw_max_x = p0[0].max(p1[0]).max(p2[0]).ceil();
                    let raw_min_y = p0[1].min(p1[1]).min(p2[1]).floor();
                    let raw_max_y = p0[1].max(p1[1]).max(p2[1]).ceil();
                    if raw_max_x < 0.0 || raw_min_x > max_x_f || raw_max_y < 0.0 || raw_min_y > max_y_f {
                        continue;
                    }
                    let min_x = raw_min_x.clamp(0.0, max_x_f) as usize;
                    let max_x = raw_max_x.clamp(0.0, max_x_f) as usize;
                    let min_y = raw_min_y.clamp(0.0, max_y_f) as usize;
                    let max_y = raw_max_y.clamp(0.0, max_y_f) as usize;
                    if min_x > max_x || min_y > max_y {
                        continue;
                    }
                    let area = (p1[0] - p0[0]) * (p2[1] - p0[1]) - (p2[0] - p0[0]) * (p1[1] - p0[1]);
                    if area.abs() < 1e-5 {
                        continue;
                    }
                    let inv_area = 1.0 / area;

                    for py in min_y..=max_y {
                        let y_s = py as f64 + 0.5;
                        let row_off = py * width;
                        for px in min_x..=max_x {
                            let x_s = px as f64 + 0.5;
                            let w0 = ((p1[0] - x_s) * (p2[1] - y_s) - (p2[0] - x_s) * (p1[1] - y_s)) * inv_area;
                            let w1 = ((p2[0] - x_s) * (p0[1] - y_s) - (p0[0] - x_s) * (p2[1] - y_s)) * inv_area;
                            let w2 = 1.0 - w0 - w1;
                            if w0 >= 0.0 && w1 >= 0.0 && w2 >= 0.0 {
                                let z = (w0 * p0[2] + w1 * p1[2] + w2 * p2[2]) as f32;
                                let idx = row_off + px;
                                if z < zbuf[idx] {
                                    zbuf[idx] = z;
                                    let c_off = idx * 3;
                                    rgb[c_off] = cr;
                                    rgb[c_off + 1] = cg;
                                    rgb[c_off + 2] = cb;
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    rgb
}

fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFF_u32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            if crc & 1 != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

fn adler32(data: &[u8]) -> u32 {
    const MOD: u32 = 65_521;
    let mut s1 = 1u32;
    let mut s2 = 0u32;
    for &b in data {
        s1 = (s1 + u32::from(b)) % MOD;
        s2 = (s2 + s1) % MOD;
    }
    (s2 << 16) | s1
}

fn push_png_chunk(out: &mut Vec<u8>, kind: &[u8; 4], payload: &[u8]) {
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    let start = out.len();
    out.extend_from_slice(kind);
    out.extend_from_slice(payload);
    let crc = crc32_ieee(&out[start..]);
    out.extend_from_slice(&crc.to_be_bytes());
}

fn encode_rgb_png(rgb: &[u8], width: u32, height: u32) -> Vec<u8> {
    let row_bytes = (width as usize) * 3;
    let mut raw = Vec::with_capacity((row_bytes + 1) * (height as usize));
    for y in 0..(height as usize) {
        raw.push(0u8); // PNG filter type 0 (None)
        let start = y * row_bytes;
        raw.extend_from_slice(&rgb[start..start + row_bytes]);
    }

    // Wrap raw scanlines in RFC 1950 zlib stream with RFC 1951 uncompressed DEFLATE blocks
    let mut zlib = Vec::with_capacity(raw.len() + (raw.len() / 65_535 + 1) * 5 + 6);
    zlib.push(0x78); // CMF (deflate, 32K window)
    zlib.push(0x01); // FLG (no dict, FCHECK valid: 0x7801 % 31 == 0)
    let mut pos = 0usize;
    while pos < raw.len() {
        let rem = raw.len() - pos;
        let len = rem.min(65_535);
        let is_final = if pos + len >= raw.len() { 1u8 } else { 0u8 };
        zlib.push(is_final);
        let l16 = len as u16;
        zlib.extend_from_slice(&l16.to_le_bytes());
        zlib.extend_from_slice(&(!l16).to_le_bytes());
        zlib.extend_from_slice(&raw[pos..pos + len]);
        pos += len;
    }
    zlib.extend_from_slice(&adler32(&raw).to_be_bytes());

    let mut png = Vec::with_capacity(zlib.len() + 64);
    png.extend_from_slice(b"\x89PNG\r\n\x1a\n");

    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&height.to_be_bytes());
    ihdr[8] = 8; // bit depth
    ihdr[9] = 2; // RGB
    push_png_chunk(&mut png, b"IHDR", &ihdr);
    push_png_chunk(&mut png, b"IDAT", &zlib);
    push_png_chunk(&mut png, b"IEND", &[]);
    png
}

fn encode_render_presentation_pdf(rgb: &[u8], img_w: u32, img_h: u32, project_name: &str, camera_label: &str) -> Vec<u8> {
    let page_w = 792.0_f64;
    let page_h = 612.0_f64;
    let margin = 36.0_f64;
    let box_w = page_w - 2.0 * margin;
    let box_h = page_h - 2.0 * margin - 48.0;
    let aspect = (img_w as f64) / (img_h.max(1) as f64);
    let (draw_w, draw_h) = if box_w / box_h > aspect { (box_h * aspect, box_h) } else { (box_w, box_w / aspect) };
    let draw_x = margin + (box_w - draw_w) * 0.5;
    let draw_y = margin + 40.0 + (box_h - draw_h) * 0.5;

    let mut content = String::with_capacity(512);
    let _ = writeln!(content, "1.20 w 0 G 24.00 24.00 744.00 564.00 re S");
    let _ = writeln!(content, "q {draw_w:.2} 0 0 {draw_h:.2} {draw_x:.2} {draw_y:.2} cm /Im1 Do Q");
    let _ = writeln!(
        content,
        "BT /F2 12.0 Tf 36.00 44.00 Td ({} - 3D ARCHITECTURAL RENDERING ({})) Tj ET",
        pdf_escape(project_name),
        pdf_escape(camera_label)
    );
    let _ = writeln!(
        content,
        "BT /F1 8.5 Tf 36.00 30.00 Td (Resolution: {img_w}x{img_h} px | Pure-Rust Deterministic Shaded Perspective Renderer) Tj ET"
    );

    let mut pdf = Vec::with_capacity(rgb.len() + 2048);
    pdf.extend_from_slice(b"%PDF-1.7\n%\xE2\xE3\xCF\xD3\n");
    let mut offsets = vec![0usize];

    offsets.push(pdf.len());
    pdf.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");
    offsets.push(pdf.len());
    pdf.extend_from_slice(b"2 0 obj\n<< /Type /Pages /Kids [5 0 R] /Count 1 >>\nendobj\n");
    offsets.push(pdf.len());
    pdf.extend_from_slice(b"3 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>\nendobj\n");
    offsets.push(pdf.len());
    pdf.extend_from_slice(b"4 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold >>\nendobj\n");
    offsets.push(pdf.len());
    let _ = write_bytes(
        &mut pdf,
        format!(
            "5 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {page_w:.2} {page_h:.2}] /Resources << /Font << /F1 3 0 R /F2 4 0 R >> /XObject << /Im1 7 0 R >> >> /Contents 6 0 R >>\nendobj\n"
        ),
    );
    offsets.push(pdf.len());
    let _ = write_bytes(&mut pdf, format!("6 0 obj\n<< /Length {} >>\nstream\n", content.len()));
    pdf.extend_from_slice(content.as_bytes());
    pdf.extend_from_slice(b"\nendstream\nendobj\n");
    offsets.push(pdf.len());
    let _ = write_bytes(
        &mut pdf,
        format!(
            "7 0 obj\n<< /Type /XObject /Subtype /Image /Width {img_w} /Height {img_h} /ColorSpace /DeviceRGB /BitsPerComponent 8 /Length {} >>\nstream\n",
            rgb.len()
        ),
    );
    pdf.extend_from_slice(rgb);
    pdf.extend_from_slice(b"\nendstream\nendobj\n");

    let xref_offset = pdf.len();
    let total_objs = offsets.len();
    let _ = write_bytes(&mut pdf, format!("xref\n0 {total_objs}\n0000000000 65535 f \n"));
    for &off in offsets.iter().skip(1) {
        let _ = write_bytes(&mut pdf, format!("{off:010} 00000 n \n"));
    }
    let _ = write_bytes(&mut pdf, format!("trailer\n<< /Size {total_objs} /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n"));
    pdf
}

pub(crate) async fn export_studio_render(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<StudioRenderRequest>,
) -> Result<Response, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;

    let width = req.width.unwrap_or(960);
    let height = req.height.unwrap_or(540);
    if !(MIN_RENDER_DIM..=MAX_RENDER_WIDTH).contains(&width) || !(MIN_RENDER_DIM..=MAX_RENDER_HEIGHT).contains(&height) {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("render dimensions must be within {MIN_RENDER_DIM}..={MAX_RENDER_WIDTH} x {MIN_RENDER_DIM}..={MAX_RENDER_HEIGHT}"),
        ));
    }
    if (width as usize).saturating_mul(height as usize) > MAX_RENDER_PIXELS {
        return Err((StatusCode::BAD_REQUEST, "render pixel count exceeds maximum budget".to_string()));
    }

    let camera = req.camera.as_deref().unwrap_or("exterior_hero").trim().to_ascii_lowercase();
    if !matches!(camera.as_str(), "exterior_hero" | "exterior_nw" | "exterior_se" | "interior_room") {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("unsupported camera '{camera}' (use exterior_hero, exterior_nw, exterior_se, or interior_room)"),
        ));
    }

    let format = req.format.as_deref().unwrap_or("png").trim().to_ascii_lowercase();
    if !matches!(format.as_str(), "png" | "pdf") {
        return Err((StatusCode::BAD_REQUEST, format!("unsupported render format '{format}' (use png or pdf)")));
    }

    let az_deg = req.sun_azimuth_deg.unwrap_or(145.0);
    let el_deg = req.sun_elevation_deg.unwrap_or(42.0);
    if !az_deg.is_finite() || !el_deg.is_finite() || !(5.0..=89.0).contains(&el_deg) {
        return Err((StatusCode::BAD_REQUEST, "sun_azimuth_deg must be finite and sun_elevation_deg in 5.0..=89.0".to_string()));
    }

    // Snapshot 3D boxes & room centroid under read lock, then drop lock before CPU rasterization
    let (project_name, boxes, room_box) = {
        let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
        let mut boxes = Vec::with_capacity(w.elements.len());
        let mut target_room: Option<([f64; 3], [f64; 3])> = None;
        for el in w.elements.iter().filter(|e| e.placed) {
            let bmin = [ft_to_m(el.bbox.min[0]), ft_to_m(el.bbox.min[1]), ft_to_m(el.bbox.min[2])];
            let bmax = [ft_to_m(el.bbox.max[0]), ft_to_m(el.bbox.max[1]), ft_to_m(el.bbox.max[2])];
            if !bmin.iter().chain(bmax.iter()).all(|v| v.is_finite()) {
                continue;
            }
            if el.category == CategoryId::Room {
                if req.room_id.map_or(target_room.is_none(), |rid| rid == el.id) {
                    target_room = Some((bmin, bmax));
                }
                continue;
            }
            if is_3d_model_category(el.category) {
                if boxes.len() >= MAX_RENDER_BOXES {
                    return Err((
                        StatusCode::PAYLOAD_TOO_LARGE,
                        format!("active model exceeds render geometry limit of {MAX_RENDER_BOXES} 3D elements"),
                    ));
                }
                boxes.push(RenderBox { min: bmin, max: bmax, color: category_albedo_rgb(el.category) });
            }
        }
        (state.project_id.clone(), boxes, target_room)
    };

    tokio::task::spawn_blocking(move || {
        let mut scene_min = [f64::INFINITY; 3];
        let mut scene_max = [f64::NEG_INFINITY; 3];
        for b in &boxes {
            for k in 0..3 {
                scene_min[k] = scene_min[k].min(b.min[k]);
                scene_max[k] = scene_max[k].max(b.max[k]);
            }
        }
        if !scene_min[0].is_finite() {
            scene_min = [0.0, 0.0, 0.0];
            scene_max = [10.0, 10.0, 4.0];
        }
        let center = [0.5 * (scene_min[0] + scene_max[0]), 0.5 * (scene_min[1] + scene_max[1]), 0.5 * (scene_min[2] + scene_max[2])];
        let diag = ((scene_max[0] - scene_min[0]).powi(2) + (scene_max[1] - scene_min[1]).powi(2) + (scene_max[2] - scene_min[2]).powi(2))
            .sqrt()
            .max(6.0);

        let (eye, target) = match camera.as_str() {
            "exterior_nw" => ([center[0] - diag * 0.95, center[1] + diag * 0.95, center[2] + diag * 0.55], center),
            "exterior_se" => ([center[0] + diag * 0.95, center[1] - diag * 0.95, center[2] + diag * 0.55], center),
            "interior_room" => {
                if let Some((rmin, rmax)) = room_box {
                    let eye_z = (rmin[2] + 1.6).min(rmax[2] - 0.3).max(rmin[2] + 0.5);
                    let eye_p = [rmin[0] + (rmax[0] - rmin[0]) * 0.2, rmin[1] + (rmax[1] - rmin[1]) * 0.2, eye_z];
                    let tgt_p = [rmin[0] + (rmax[0] - rmin[0]) * 0.8, rmin[1] + (rmax[1] - rmin[1]) * 0.8, eye_z];
                    (eye_p, tgt_p)
                } else {
                    let eye_z = scene_min[2] + 1.6;
                    ([scene_min[0] + 1.2, scene_min[1] + 1.2, eye_z], [center[0], center[1], eye_z])
                }
            }
            _ => ([center[0] - diag * 0.90, center[1] - diag * 0.95, center[2] + diag * 0.52], center),
        };

        let az = az_deg.to_radians();
        let el = el_deg.to_radians();
        let sun_dir = vec3_norm([el.cos() * az.cos(), el.cos() * az.sin(), el.sin()]);

        let rgb = rasterize_scene_rgb(&boxes, width as usize, height as usize, eye, target, sun_dir);
        if format == "pdf" {
            let pdf = encode_render_presentation_pdf(&rgb, width, height, &project_name, &camera);
            let mut res = (StatusCode::OK, pdf).into_response();
            res.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("application/pdf"));
            res.headers_mut().insert(header::CONTENT_DISPOSITION, HeaderValue::from_static("attachment; filename=\"revcraft-render.pdf\""));
            res.headers_mut().insert(HeaderName::from_static("x-content-type-options"), HeaderValue::from_static("nosniff"));
            res
        } else {
            let png = encode_rgb_png(&rgb, width, height);
            let mut res = (StatusCode::OK, png).into_response();
            res.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("image/png"));
            res.headers_mut().insert(header::CONTENT_DISPOSITION, HeaderValue::from_static("attachment; filename=\"revcraft-render.png\""));
            res.headers_mut().insert(HeaderName::from_static("x-content-type-options"), HeaderValue::from_static("nosniff"));
            res
        }
    })
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("3D render worker failed: {e}")))
}
