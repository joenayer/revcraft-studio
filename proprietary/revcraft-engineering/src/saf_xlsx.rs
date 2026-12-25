//! Wave 4 L2 Pure-Rust Native Binary `.xlsx` OOXML Writer for Nemetschek SAF v2.1.0.
//!
//! Zero external spreadsheet or ZIP crates: uses `flate2::write::DeflateEncoder` (raw DEFLATE,
//! method 8) + IEEE 802.3 CRC-32 + standard 32-bit ZIP headers to emit Excel / LibreOffice /
//! SCIA Engineer / RFEM compatible `.xlsx` workbooks with inline strings (`t="inlineStr"`).

use crate::saf::SafModel;
use flate2::Compression;
use flate2::write::DeflateEncoder;
use std::fmt::Write as _;
use std::io::Write as _;

/// Strongly typed OOXML worksheet cell.
#[derive(Debug, Clone)]
enum XlsxCell {
    Str(String),
    Num(f64),
}

struct XlsxSheet {
    name: String,
    rows: Vec<Vec<XlsxCell>>,
}

fn s(v: impl Into<String>) -> XlsxCell {
    XlsxCell::Str(v.into())
}

fn n(v: f64) -> XlsxCell {
    if v.is_finite() { XlsxCell::Num(v) } else { XlsxCell::Num(0.0) }
}

fn xml_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            // Strip illegal XML 1.0 control characters
            c if (c as u32) < 0x20 && !matches!(c, '\t' | '\n' | '\r') => {}
            c => out.push(c),
        }
    }
    out
}

fn col_letters(mut col_idx: usize) -> String {
    let mut chars = Vec::new();
    loop {
        let rem = col_idx % 26;
        chars.push((b'A' + rem as u8) as char);
        if col_idx < 26 {
            break;
        }
        col_idx = col_idx / 26 - 1;
    }
    chars.into_iter().rev().collect()
}

fn render_sheet_xml(sheet: &XlsxSheet) -> String {
    let mut xml = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
         <worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\">\n\
         <sheetData>\n",
    );
    for (r_idx, row) in sheet.rows.iter().enumerate() {
        let r_num = r_idx + 1;
        let _ = write!(xml, "<row r=\"{r_num}\">");
        for (c_idx, cell) in row.iter().enumerate() {
            let cell_ref = format!("{}{}", col_letters(c_idx), r_num);
            match cell {
                XlsxCell::Str(txt) => {
                    let esc = xml_escape(txt);
                    let _ = write!(xml, "<c r=\"{cell_ref}\" t=\"inlineStr\"><is><t xml:space=\"preserve\">{esc}</t></is></c>");
                }
                XlsxCell::Num(val) => {
                    let _ = write!(xml, "<c r=\"{cell_ref}\"><v>{val}</v></c>");
                }
            }
        }
        xml.push_str("</row>\n");
    }
    xml.push_str("</sheetData>\n</worksheet>\n");
    xml
}

/// IEEE 802.3 CRC-32 (polynomial 0xEDB88320).
fn crc32(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

/// Packs `(path, raw_bytes)` entries into a valid standard 32-bit ZIP archive using raw DEFLATE.
fn build_zip(entries: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();

    for (path, raw) in entries {
        let local_offset = out.len() as u32;
        let crc = crc32(raw);
        let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
        let _ = enc.write_all(raw);
        let compressed = enc.finish().unwrap_or_default();

        let name_bytes = path.as_bytes();
        let name_len = name_bytes.len() as u16;
        let comp_len = compressed.len() as u32;
        let uncomp_len = raw.len() as u32;

        // Local file header (PK\x03\x04)
        out.extend_from_slice(&0x0403_4B50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed 2.0
        out.extend_from_slice(&0u16.to_le_bytes()); // flags
        out.extend_from_slice(&8u16.to_le_bytes()); // method 8 = raw DEFLATE
        out.extend_from_slice(&0u16.to_le_bytes()); // mod time
        out.extend_from_slice(&0u16.to_le_bytes()); // mod date
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&comp_len.to_le_bytes());
        out.extend_from_slice(&uncomp_len.to_le_bytes());
        out.extend_from_slice(&name_len.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra len
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(&compressed);

        // Central directory header (PK\x01\x02)
        central.extend_from_slice(&0x0201_4B50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes()); // version made by
        central.extend_from_slice(&20u16.to_le_bytes()); // version needed
        central.extend_from_slice(&0u16.to_le_bytes()); // flags
        central.extend_from_slice(&8u16.to_le_bytes()); // method 8 = raw DEFLATE
        central.extend_from_slice(&0u16.to_le_bytes()); // mod time
        central.extend_from_slice(&0u16.to_le_bytes()); // mod date
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&comp_len.to_le_bytes());
        central.extend_from_slice(&uncomp_len.to_le_bytes());
        central.extend_from_slice(&name_len.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes()); // extra len
        central.extend_from_slice(&0u16.to_le_bytes()); // comment len
        central.extend_from_slice(&0u16.to_le_bytes()); // disk number
        central.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
        central.extend_from_slice(&0u32.to_le_bytes()); // external attrs
        central.extend_from_slice(&local_offset.to_le_bytes());
        central.extend_from_slice(name_bytes);
    }

    let cd_offset = out.len() as u32;
    let cd_size = central.len() as u32;
    let count = entries.len() as u16;
    out.extend_from_slice(&central);

    // End of central directory record (PK\x05\x06)
    out.extend_from_slice(&0x0605_4B50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // disk
    out.extend_from_slice(&0u16.to_le_bytes()); // cd start disk
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // comment len
    out
}

fn build_saf_sheets(saf: &SafModel) -> Vec<XlsxSheet> {
    // 1. Mandatory row-oriented Model metadata sheet (SAF v2.1.0)
    let model_sheet = XlsxSheet {
        name: "Model".into(),
        rows: vec![
            vec![s("Name"), s("RevCraft Analytical Model")],
            vec![s("Discipline"), s("Load-bearing structure")],
            vec![s("Source type"), s("Structural analysis model")],
            vec![s("Source application"), s("RevCraft")],
            vec![s("SAF Version"), s(&saf.schema_version)],
            vec![s("Global coordinate system"), s("Z vertical")],
            vec![s("LCS of cross-section"), s("ZYX")],
            vec![s("System of units"), s(&saf.units)],
            vec![s("National code"), s("EC-Standard-EN")],
            vec![s("Created"), s("2026-12-21")],
            vec![s("Last update"), s("2026-12-21")],
        ],
    };

    // 2. StructuralMaterial
    let mut mat_rows = vec![vec![
        s("Name"),
        s("Type"),
        s("Subtype"),
        s("Quality"),
        s("Unit mass [kg/m3]"),
        s("E modulus [MPa]"),
        s("G modulus [MPa]"),
        s("Poisson Coefficient"),
        s("Thermal expansion [1/K]"),
        s("Id"),
    ]];
    for m in &saf.materials {
        mat_rows.push(vec![
            s(&m.name),
            s(&m.mat_type),
            s(m.subtype.as_deref().unwrap_or("")),
            s(&m.quality),
            n(m.unit_mass_kg_m3),
            n(m.e_modulus_mpa),
            n(m.g_modulus_mpa),
            n(m.poisson),
            n(m.thermal_expansion_per_k),
            s(&m.id),
        ]);
    }

    // 3. StructuralCrossSection
    let mut cs_rows = vec![vec![
        s("Name"),
        s("Material"),
        s("Cross-section type"),
        s("Shape"),
        s("Parameters [mm]"),
        s("A [m2]"),
        s("Iy [m4]"),
        s("Iz [m4]"),
        s("Id"),
    ]];
    for cs in &saf.cross_sections {
        cs_rows.push(vec![
            s(&cs.name),
            s(&cs.material),
            s(&cs.section_type),
            s(&cs.shape),
            s(&cs.parameters_mm),
            n(cs.area_m2),
            n(cs.iy_m4),
            n(cs.iz_m4),
            s(&cs.id),
        ]);
    }

    // 4. StructuralPointConnection
    let mut node_rows = vec![vec![s("Name"), s("Coordinate X [m]"), s("Coordinate Y [m]"), s("Coordinate Z [m]"), s("Id")]];
    for pt in &saf.point_connections {
        node_rows.push(vec![s(&pt.name), n(pt.x_m), n(pt.y_m), n(pt.z_m), s(&pt.id)]);
    }

    // 5. StructuralCurveMember
    let mut cm_rows = vec![vec![
        s("Name"),
        s("Type"),
        s("Cross section"),
        s("Nodes"),
        s("Segments"),
        s("Begin node"),
        s("End node"),
        s("Length [m]"),
        s("Geometrical shape"),
        s("LCS"),
        s("LCS Rotation [deg]"),
        s("Coordinate X [m]"),
        s("Coordinate Y [m]"),
        s("Coordinate Z [m]"),
        s("System line"),
        s("Layer"),
        s("Id"),
    ]];
    for c in &saf.curve_members {
        cm_rows.push(vec![
            s(&c.name),
            s(&c.member_type),
            s(&c.cross_section),
            s(c.nodes.join("; ")),
            s(c.segments.join("; ")),
            s(&c.begin_node),
            s(&c.end_node),
            n(c.length_m),
            s(&c.geometrical_shape),
            s(&c.lcs),
            n(c.lcs_rotation_deg),
            n(c.lcs_vec_x),
            n(c.lcs_vec_y),
            n(c.lcs_vec_z),
            s(&c.system_line),
            s(c.layer.as_deref().unwrap_or("")),
            s(&c.id),
        ]);
    }

    // 6. StructuralSurfaceMember
    let mut sm_rows = vec![vec![
        s("Name"),
        s("Type"),
        s("Material"),
        s("Thickness type"),
        s("Thickness [mm]"),
        s("System plane at"),
        s("Nodes"),
        s("Edges"),
        s("Area [m2]"),
        s("Layer"),
        s("LCS Type"),
        s("Coordinate X [m]"),
        s("Coordinate Y [m]"),
        s("Coordinate Z [m]"),
        s("LCS Rotation [deg]"),
        s("Analysis Z Eccentricity [mm]"),
        s("Shape"),
        s("Behavior in analysis"),
        s("Id"),
    ]];
    for sm in &saf.surface_members {
        sm_rows.push(vec![
            s(&sm.name),
            s(&sm.member_type),
            s(&sm.material),
            s(&sm.thickness_type),
            s(&sm.thickness_mm),
            s(&sm.system_plane_at),
            s(sm.nodes.join("; ")),
            s(sm.edges.join("; ")),
            n(sm.area_m2),
            s(sm.layer.as_deref().unwrap_or("")),
            s(&sm.lcs_type),
            n(sm.lcs_vec_x),
            n(sm.lcs_vec_y),
            n(sm.lcs_vec_z),
            n(sm.lcs_rotation_deg),
            n(sm.analysis_z_ecc_mm),
            s(&sm.shape),
            s(&sm.behavior_in_analysis),
            s(&sm.id),
        ]);
    }

    // 7. StructuralPointSupport
    let mut sup_rows = vec![vec![
        s("Name"),
        s("Type"),
        s("Boundary condition"),
        s("Node"),
        s("ux"),
        s("uy"),
        s("uz"),
        s("fix"),
        s("fiy"),
        s("fiz"),
        s("Id"),
    ]];
    for sup in &saf.point_supports {
        sup_rows.push(vec![
            s(&sup.name),
            s(&sup.support_type),
            s(&sup.boundary_condition),
            s(&sup.node),
            s(&sup.ux),
            s(&sup.uy),
            s(&sup.uz),
            s(&sup.fix),
            s(&sup.fiy),
            s(&sup.fiz),
            s(&sup.id),
        ]);
    }

    // 8. StructuralLoadCase
    let mut lc_rows = vec![vec![s("Name"), s("Description"), s("Action type"), s("Load group"), s("Load type"), s("Duration"), s("Id")]];
    for lc in &saf.load_cases {
        lc_rows.push(vec![
            s(&lc.name),
            s(&lc.description),
            s(&lc.action_type),
            s(&lc.load_group),
            s(&lc.load_type),
            s(lc.duration.as_deref().unwrap_or("")),
            s(&lc.id),
        ]);
    }

    vec![
        model_sheet,
        XlsxSheet { name: "StructuralMaterial".into(), rows: mat_rows },
        XlsxSheet { name: "StructuralCrossSection".into(), rows: cs_rows },
        XlsxSheet { name: "StructuralPointConnection".into(), rows: node_rows },
        XlsxSheet { name: "StructuralCurveMember".into(), rows: cm_rows },
        XlsxSheet { name: "StructuralSurfaceMember".into(), rows: sm_rows },
        XlsxSheet { name: "StructuralPointSupport".into(), rows: sup_rows },
        XlsxSheet { name: "StructuralLoadCase".into(), rows: lc_rows },
    ]
}

/// Exports a `SafModel` directly to a standards-compliant binary OOXML `.xlsx` byte buffer.
pub fn export_saf_xlsx(saf: &SafModel) -> Vec<u8> {
    let sheets = build_saf_sheets(saf);

    let mut content_types = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
         <Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">\n\
         <Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>\n\
         <Default Extension=\"xml\" ContentType=\"application/xml\"/>\n\
         <Override PartName=\"/xl/workbook.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml\"/>\n\
         <Override PartName=\"/xl/styles.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml\"/>\n",
    );
    let mut wb_xml = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
         <workbook xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\" \
         xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\">\n\
         <sheets>\n",
    );
    let mut wb_rels = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
         <Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\n",
    );

    let mut sheet_entries: Vec<(String, Vec<u8>)> = Vec::with_capacity(sheets.len());
    for (idx, sh) in sheets.iter().enumerate() {
        let i = idx + 1;
        let safe_name: String = sh.name.chars().take(31).collect();
        let _ = writeln!(
            content_types,
            "<Override PartName=\"/xl/worksheets/sheet{i}.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml\"/>"
        );
        let _ = writeln!(wb_xml, "<sheet name=\"{}\" sheetId=\"{i}\" r:id=\"rId{i}\"/>", xml_escape(&safe_name));
        let _ = writeln!(
            wb_rels,
            "<Relationship Id=\"rId{i}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet\" Target=\"worksheets/sheet{i}.xml\"/>"
        );
        sheet_entries.push((format!("xl/worksheets/sheet{i}.xml"), render_sheet_xml(sh).into_bytes()));
    }
    let style_rid = sheets.len() + 1;
    let _ = writeln!(
        wb_rels,
        "<Relationship Id=\"rId{style_rid}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles\" Target=\"styles.xml\"/>"
    );
    content_types.push_str("</Types>\n");
    wb_xml.push_str("</sheets>\n</workbook>\n");
    wb_rels.push_str("</Relationships>\n");

    let root_rels = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
        <Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\n\
        <Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"xl/workbook.xml\"/>\n\
        </Relationships>\n";

    let styles_xml = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
        <styleSheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\">\n\
        <fonts count=\"1\"><font><sz val=\"11\"/><name val=\"Calibri\"/></font></fonts>\n\
        <fills count=\"2\"><fill><patternFill patternType=\"none\"/></fill><fill><patternFill patternType=\"gray125\"/></fill></fills>\n\
        <borders count=\"1\"><border><left/><right/><top/><bottom/><diagonal/></border></borders>\n\
        <cellStyleXfs count=\"1\"><xf numFmtId=\"0\" fontId=\"0\" fillId=\"0\" borderId=\"0\"/></cellStyleXfs>\n\
        <cellXfs count=\"1\"><xf numFmtId=\"0\" fontId=\"0\" fillId=\"0\" borderId=\"0\" xfId=\"0\"/></cellXfs>\n\
        </styleSheet>\n";

    let mut entries: Vec<(&str, Vec<u8>)> = vec![
        ("[Content_Types].xml", content_types.into_bytes()),
        ("_rels/.rels", root_rels.as_bytes().to_vec()),
        ("xl/workbook.xml", wb_xml.into_bytes()),
        ("xl/_rels/workbook.xml.rels", wb_rels.into_bytes()),
        ("xl/styles.xml", styles_xml.as_bytes().to_vec()),
    ];
    for (path, bytes) in &sheet_entries {
        entries.push((path.as_str(), bytes.clone()));
    }
    build_zip(&entries)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bim::{BimModel, Level, StructuralBeam, StructuralColumn};
    use crate::geom::{Vec2, Vec3};
    use crate::saf::extract_saf_model;
    use flate2::read::DeflateDecoder;
    use std::io::Read as _;

    #[test]
    fn saf_xlsx_emits_valid_ooxml_zip_with_8_sheets_and_deflated_xml() {
        let mut model = BimModel::new("XLSX SAF Test");
        let l1_id = model.alloc_id();
        model.levels.insert("L1".into(), Level { id: l1_id, name: "L1".into(), elevation_m: 0.0 });
        let c1_id = model.alloc_id();
        model.columns.insert(
            "C1".into(),
            StructuralColumn {
                id: c1_id,
                name: "C1".into(),
                mark: "C1".into(),
                base_level: "L1".into(),
                top_level: None,
                position: Vec2::new(0.0, 0.0),
                width_m: 0.4,
                depth_m: 0.4,
                height_m: 3.2,
                circular: false,
                material: "Concrete".into(),
                phase: "New Construction".into(),
            },
        );
        let b1_id = model.alloc_id();
        model.beams.insert(
            "B1".into(),
            StructuralBeam {
                id: b1_id,
                name: "B1".into(),
                mark: "B1".into(),
                level: "L1".into(),
                start: Vec3::new(0.0, 0.0, 3.2),
                end: Vec3::new(6.0, 0.0, 3.2),
                width_m: 0.3,
                depth_m: 0.5,
                profile: "RC300x500".into(),
                material: "Concrete".into(),
                phase: "New Construction".into(),
            },
        );

        let saf = extract_saf_model(&model, 0.01, "fixed");
        let bytes = export_saf_xlsx(&saf);
        assert!(bytes.len() > 500);
        assert_eq!(&bytes[0..4], b"PK\x03\x04");

        // Verify EOCD marker exists and decompress first entry ([Content_Types].xml)
        let eocd_pos = bytes.windows(4).rposition(|w| w == b"PK\x05\x06").expect("EOCD marker must exist");
        let total_entries = u16::from_le_bytes([bytes[eocd_pos + 10], bytes[eocd_pos + 11]]);
        assert_eq!(total_entries, 13); // 5 OOXML metadata files + 8 SAF sheets

        let name_len = u16::from_le_bytes([bytes[26], bytes[27]]) as usize;
        let comp_len = u32::from_le_bytes([bytes[18], bytes[19], bytes[20], bytes[21]]) as usize;
        let data_start = 30 + name_len;
        let mut dec = DeflateDecoder::new(&bytes[data_start..data_start + comp_len]);
        let mut xml = String::new();
        dec.read_to_string(&mut xml).expect("valid raw deflate");
        assert!(xml.contains("sheet8.xml"));
    }
}
