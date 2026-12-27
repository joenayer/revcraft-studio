//! Phase 51 (#161-#164): Clean-Room .rvt/.rfa MS-CFB Binary Framing & Native Geometry Auditors,
//! NEC 80% Electrical Panel & AISC 360-22 LRFD Steel Connection Auditor, and Studio 3D Viewport
//! CSP / WebSocket Ticket / Section-Box / OBB-SAT Clash Guardrail Auditor.

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use revcraft_cloud_workshare::Role;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::{StudioState, require_studio_role};

fn json_no_store(status: StatusCode, body: serde_json::Value) -> Response {
    let mut resp = (status, Json(body)).into_response();
    resp.headers_mut().insert(axum::http::header::CACHE_CONTROL, axum::http::HeaderValue::from_static("no-store"));
    resp
}

const MAX_NAME_CHARS: usize = 128;
const MAX_ID_CHARS: usize = 64;
const MAX_ELEM_IDS: usize = 256;
const MAX_GUIDS: usize = 128;
const MAX_PARAMS: usize = 256;
const MAX_SOLIDS: usize = 64;
const MAX_LAYERS: usize = 64;
const MAX_NESTED_EDGES: usize = 128;
const MAX_CONNECTORS: usize = 64;
const MAX_CIRCUITS: usize = 128;
const MAX_SNIPPETS: usize = 64;
const MAX_SNIPPET_CHARS: usize = 2048;
const MAX_COORD_M: f64 = 10_000.0;
const COPLANAR_EPS_M: f64 = 0.001;

fn round3(v: f64) -> f64 {
    (v * 1_000.0).round() / 1_000.0
}

fn round6(v: f64) -> f64 {
    (v * 1_000_000.0).round() / 1_000_000.0
}

fn check_non_empty_str(field: &str, raw: &str, max_chars: usize) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(format!("{field} must not be empty"));
    }
    if trimmed.chars().count() > max_chars {
        return Err(format!("{field} exceeds {max_chars} chars"));
    }
    Ok(trimmed.to_string())
}

fn check_finite_range(field: &str, v: f64, lo: f64, hi: f64) -> Result<f64, String> {
    if !v.is_finite() || v < lo || v > hi {
        return Err(format!("{field} must be finite in [{lo}, {hi}]"));
    }
    Ok(v)
}

fn check_finite_gt(field: &str, v: f64, lo: f64, hi: f64) -> Result<f64, String> {
    if !v.is_finite() || v <= lo || v > hi {
        return Err(format!("{field} must be finite in ({lo}, {hi}]"));
    }
    Ok(v)
}

fn parse_canonical_uuid_bytes(raw: &str) -> Option<[u8; 16]> {
    let s = raw.trim();
    if s.len() != 36 {
        return None;
    }
    let bytes = s.as_bytes();
    if bytes[8] != b'-' || bytes[13] != b'-' || bytes[18] != b'-' || bytes[23] != b'-' {
        return None;
    }
    let hex_only: String = s.chars().filter(|&c| c != '-').collect();
    if hex_only.len() != 32 || !hex_only.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let mut out = [0u8; 16];
    for (i, slot) in out.iter_mut().enumerate() {
        let hi = hex_only.as_bytes()[2 * i];
        let lo = hex_only.as_bytes()[2 * i + 1];
        let h = (hi as char).to_digit(16)? as u8;
        let l = (lo as char).to_digit(16)? as u8;
        *slot = (h << 4) | l;
    }
    Some(out)
}

fn encode_ms_dtyp_epis_hex(uuid: [u8; 16]) -> String {
    // MS-DTYP §2.3.4.2 mixed-endian GUID:
    // Data1 (u32 LE): bytes 3,2,1,0
    // Data2 (u16 LE): bytes 5,4
    // Data3 (u16 LE): bytes 7,6
    // Data4 (8 bytes BE): bytes 8..16
    let mixed = [
        uuid[3], uuid[2], uuid[1], uuid[0], uuid[5], uuid[4], uuid[7], uuid[6], uuid[8], uuid[9], uuid[10], uuid[11], uuid[12], uuid[13],
        uuid[14], uuid[15],
    ];
    let mut s = String::from("45504953"); // "EPIS"
    for b in mixed {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

fn is_valid_omniclass(raw: &str) -> bool {
    let s = raw.trim();
    if s.is_empty() || s.len() > 32 {
        return false;
    }
    let parts: Vec<&str> = s.split('.').collect();
    parts.len() >= 2 && parts.iter().all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
}

// ============================================================================
// #161 Clean-Room .rvt/.rfa MS-CFB Binary Framing & Stream Layout Auditor
// ============================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BasicFileInfoAuditInput {
    pub revit_year: u16,
    pub format_label: String,
    pub username: String,
    #[serde(default)]
    pub central_path: Option<String>,
    pub elem_table_stride_bytes: u16,
    pub element_ids: Vec<u64>,
    pub partition_id: u32,
    pub partition_payload_bytes: u64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ParameterSetItemInput {
    pub name: String,
    pub kind: String, // "length" | "area" | "volume" | "angle_deg"
    pub value_si: f64,
    #[serde(default)]
    pub shared_guid: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PartAtomSolidInput {
    pub kind: String, // "extrusion" | "sweep" | "revolve" | "blend"
    pub width_m: f64,
    pub depth_m: f64,
    pub height_m: f64,
    #[serde(default)]
    pub revolve_angle_deg: Option<f64>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PartAtomAuditInput {
    pub family_name: String,
    pub omniclass_number: String,
    pub solids: Vec<PartAtomSolidInput>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RvtCfbBinaryAuditRequest {
    pub container_name: String,
    #[serde(default)]
    pub basic_file_info: Option<BasicFileInfoAuditInput>,
    #[serde(default)]
    pub history_guids: Option<Vec<String>>,
    #[serde(default)]
    pub parameter_set: Option<Vec<ParameterSetItemInput>>,
    #[serde(default)]
    pub part_atom_solids: Option<PartAtomAuditInput>,
}

#[derive(Debug, Clone, Serialize)]
pub struct BasicFileInfoAuditOutput {
    pub valid: bool,
    pub expected_stride_bytes: u16,
    pub is_64bit_element_id: bool,
    pub page_trailer_count: u64,
    pub total_paged_stream_bytes: u64,
    pub violations: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct HistoryGuidsAuditOutput {
    pub valid: bool,
    pub encoded_epis_hex: Vec<String>,
    pub violations: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ConvertedParameterOutput {
    pub name: String,
    pub kind: String,
    pub internal_unit: String,
    pub internal_value: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ParameterSetAuditOutput {
    pub valid: bool,
    pub converted: Vec<ConvertedParameterOutput>,
    pub violations: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PartAtomAuditOutput {
    pub valid: bool,
    pub escaped_family_xml: String,
    pub solid_count: usize,
    pub violations: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RvtCfbBinaryAuditResponse {
    pub container_name: String,
    pub overall_valid: bool,
    pub basic_file_info_result: Option<BasicFileInfoAuditOutput>,
    pub history_guids_result: Option<HistoryGuidsAuditOutput>,
    pub parameter_set_result: Option<ParameterSetAuditOutput>,
    pub part_atom_result: Option<PartAtomAuditOutput>,
    pub markdown_summary: String,
}

fn escape_xml_attr(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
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

pub fn compute_rvt_cfb_binary_audit(req: &RvtCfbBinaryAuditRequest) -> Result<RvtCfbBinaryAuditResponse, String> {
    let container_name = check_non_empty_str("container_name", &req.container_name, MAX_NAME_CHARS)?;
    if req.basic_file_info.is_none() && req.history_guids.is_none() && req.parameter_set.is_none() && req.part_atom_solids.is_none() {
        return Err("at least one of basic_file_info, history_guids, parameter_set, or part_atom_solids must be provided".to_string());
    }

    let mut overall_valid = true;

    let basic_file_info_result = if let Some(b) = &req.basic_file_info {
        if !(2018..=2026).contains(&b.revit_year) {
            return Err("basic_file_info.revit_year must be in 2018..=2026".to_string());
        }
        if b.format_label.trim().is_empty() || b.format_label.chars().count() > 128 {
            return Err("basic_file_info.format_label must be 1..=128 chars".to_string());
        }
        if b.username.trim().is_empty() || b.username.chars().count() > 128 {
            return Err("basic_file_info.username must be 1..=128 chars".to_string());
        }
        if !(1..=256).contains(&b.elem_table_stride_bytes) {
            return Err("basic_file_info.elem_table_stride_bytes must be in 1..=256".to_string());
        }
        if let Some(cp) = &b.central_path
            && cp.chars().count() > 512
        {
            return Err("basic_file_info.central_path exceeds 512 chars".to_string());
        }
        if b.element_ids.len() > MAX_ELEM_IDS {
            return Err(format!("basic_file_info.element_ids exceeds {MAX_ELEM_IDS}"));
        }

        let mut violations = Vec::new();
        let is_64 = b.revit_year >= 2024;
        let expected_stride = if is_64 { 40u16 } else { 28u16 };
        if b.elem_table_stride_bytes != expected_stride {
            violations.push(format!(
                "ElemTable stride {}B does not match Revit {} expected {}B",
                b.elem_table_stride_bytes, b.revit_year, expected_stride
            ));
        }
        if b.format_label.contains(['\r', '\n', '\0']) {
            violations.push("BasicFileInfo format_label contains forbidden CR/LF/NUL injection bytes".to_string());
        }
        if b.username.contains(['\r', '\n', '\0']) {
            violations.push("BasicFileInfo username contains forbidden CR/LF/NUL injection bytes".to_string());
        }
        if let Some(cp) = &b.central_path
            && cp.contains(['\r', '\n', '\0'])
        {
            violations.push("BasicFileInfo central_path contains forbidden CR/LF/NUL injection bytes".to_string());
        }
        if b.partition_id < 21 {
            violations.push(format!("Partition id {} is below minimum allowed partition 21", b.partition_id));
        }
        let mut seen_ids = BTreeSet::new();
        for &eid in &b.element_ids {
            if eid == 0 || eid == u64::from(u32::MAX) || eid == u64::MAX {
                violations.push(format!("ElementId {eid} is reserved (0, u32::MAX, or u64::MAX forbidden)"));
            }
            if !is_64 && eid > u64::from(u32::MAX) {
                violations.push(format!("ElementId {eid} overflows 32-bit target Revit {}", b.revit_year));
            }
            if !seen_ids.insert(eid) {
                violations.push(format!("Duplicate ElementId {eid} in ElemTable"));
            }
        }

        // 16-byte page trailer after every 32,768-byte payload chunk (PAGE_STORED = 32,784)
        let page_trailer_count = b.partition_payload_bytes / 32_768;
        let trailer_bytes = page_trailer_count
            .checked_mul(16)
            .ok_or_else(|| "basic_file_info.partition_payload_bytes trailer byte calculation overflow".to_string())?;
        let total_paged_stream_bytes = b
            .partition_payload_bytes
            .checked_add(trailer_bytes)
            .ok_or_else(|| "basic_file_info.partition_payload_bytes total paged stream size overflow".to_string())?;
        let valid = violations.is_empty();
        if !valid {
            overall_valid = false;
        }
        Some(BasicFileInfoAuditOutput {
            valid,
            expected_stride_bytes: expected_stride,
            is_64bit_element_id: is_64,
            page_trailer_count,
            total_paged_stream_bytes,
            violations,
        })
    } else {
        None
    };

    let history_guids_result = if let Some(guids) = &req.history_guids {
        if guids.is_empty() || guids.len() > MAX_GUIDS {
            return Err(format!("history_guids must have 1..={MAX_GUIDS} items"));
        }
        let mut encoded = Vec::with_capacity(guids.len());
        let mut violations = Vec::new();
        for (idx, g) in guids.iter().enumerate() {
            if g.is_empty() || g.chars().count() > 64 {
                return Err(format!("history_guids[{idx}] must be 1..=64 chars"));
            }
            if let Some(bytes) = parse_canonical_uuid_bytes(g) {
                encoded.push(encode_ms_dtyp_epis_hex(bytes));
            } else {
                violations.push(format!("history_guids[{idx}] '{}' is not a canonical RFC 4122 UUID", g.trim()));
            }
        }
        let valid = violations.is_empty();
        if !valid {
            overall_valid = false;
        }
        Some(HistoryGuidsAuditOutput { valid, encoded_epis_hex: encoded, violations })
    } else {
        None
    };

    let parameter_set_result = if let Some(params) = &req.parameter_set {
        if params.is_empty() || params.len() > MAX_PARAMS {
            return Err(format!("parameter_set must have 1..={MAX_PARAMS} items"));
        }
        let mut converted = Vec::with_capacity(params.len());
        let mut violations = Vec::new();
        for (idx, p) in params.iter().enumerate() {
            let name = check_non_empty_str(&format!("parameter_set[{idx}].name"), &p.name, MAX_ID_CHARS)?;
            if !p.value_si.is_finite() || p.value_si.abs() > 1e12 {
                return Err(format!("parameter_set[{idx}].value_si must be finite within +-1e12"));
            }
            if let Some(sg) = &p.shared_guid {
                if sg.chars().count() > 64 {
                    return Err(format!("parameter_set[{idx}].shared_guid exceeds 64 chars"));
                }
                if parse_canonical_uuid_bytes(sg).is_none() {
                    violations.push(format!("parameter_set[{idx}] shared_guid '{}' is not a valid UUID", sg.trim()));
                }
            }
            let kind_lc = p.kind.trim().to_ascii_lowercase();
            let (unit, val) = match kind_lc.as_str() {
                "length" => ("ft", p.value_si / 0.3048),
                "area" => ("sq_ft", p.value_si / (0.3048 * 0.3048)),
                "volume" => ("cu_ft", p.value_si / (0.3048 * 0.3048 * 0.3048)),
                "angle_deg" => ("rad", p.value_si.to_radians()),
                _ => {
                    return Err(format!("parameter_set[{idx}].kind must be one of length, area, volume, angle_deg"));
                }
            };
            converted.push(ConvertedParameterOutput { name, kind: kind_lc, internal_unit: unit.to_string(), internal_value: round6(val) });
        }
        let valid = violations.is_empty();
        if !valid {
            overall_valid = false;
        }
        Some(ParameterSetAuditOutput { valid, converted, violations })
    } else {
        None
    };

    let part_atom_result = if let Some(pa) = &req.part_atom_solids {
        let fam = check_non_empty_str("part_atom_solids.family_name", &pa.family_name, MAX_NAME_CHARS)?;
        let oc = check_non_empty_str("part_atom_solids.omniclass_number", &pa.omniclass_number, 32)?;
        if pa.solids.is_empty() || pa.solids.len() > MAX_SOLIDS {
            return Err(format!("part_atom_solids.solids must have 1..={MAX_SOLIDS} items"));
        }
        let mut violations = Vec::new();
        if !is_valid_omniclass(&oc) {
            violations.push(format!("Invalid dotted numeric OmniClass term '{oc}'"));
        }
        for (idx, s) in pa.solids.iter().enumerate() {
            let k = s.kind.trim().to_ascii_lowercase();
            if !matches!(k.as_str(), "extrusion" | "sweep" | "revolve" | "blend") {
                return Err(format!("part_atom_solids.solids[{idx}].kind must be extrusion, sweep, revolve, or blend"));
            }
            let _ = check_finite_gt(&format!("part_atom_solids.solids[{idx}].width_m"), s.width_m, 0.0, 1000.0)?;
            let _ = check_finite_gt(&format!("part_atom_solids.solids[{idx}].depth_m"), s.depth_m, 0.0, 1000.0)?;
            let _ = check_finite_gt(&format!("part_atom_solids.solids[{idx}].height_m"), s.height_m, 0.0, 1000.0)?;
            if let Some(ang) = s.revolve_angle_deg {
                let _ = check_finite_range(&format!("part_atom_solids.solids[{idx}].revolve_angle_deg"), ang, -3600.0, 3600.0)?;
                if k != "revolve" {
                    return Err(format!("part_atom_solids.solids[{idx}].revolve_angle_deg is only valid for revolve solids"));
                }
            }
            if k == "revolve" {
                match s.revolve_angle_deg {
                    Some(ang) if ang > 0.0 && ang <= 360.0 => {}
                    Some(ang) => violations.push(format!("Revolve solid [{idx}] angle {ang} deg outside (0, 360]")),
                    None => violations.push(format!("Revolve solid [{idx}] missing revolve_angle_deg")),
                }
            }
        }
        let valid = violations.is_empty();
        if !valid {
            overall_valid = false;
        }
        Some(PartAtomAuditOutput { valid, escaped_family_xml: escape_xml_attr(&fam), solid_count: pa.solids.len(), violations })
    } else {
        None
    };

    let md = format!("### Clean-Room .rvt/.rfa MS-CFB Binary Framing Audit — {container_name}\n- Overall valid: `{overall_valid}`");

    Ok(RvtCfbBinaryAuditResponse {
        container_name,
        overall_valid,
        basic_file_info_result,
        history_guids_result,
        parameter_set_result,
        part_atom_result,
        markdown_summary: md,
    })
}

pub async fn api_rvt_cfb_binary_audit(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(raw): Json<serde_json::Value>,
) -> Response {
    if let Err((status, msg)) = require_studio_role(&state, &headers, Role::Viewer) {
        return json_no_store(status, serde_json::json!({ "error": msg }));
    }
    let req: RvtCfbBinaryAuditRequest = match serde_json::from_value(raw) {
        Ok(r) => r,
        Err(e) => return json_no_store(StatusCode::BAD_REQUEST, serde_json::json!({ "error": format!("invalid request: {e}") })),
    };
    match tokio::task::spawn_blocking(move || compute_rvt_cfb_binary_audit(&req)).await {
        Ok(Ok(resp)) => json_no_store(StatusCode::OK, serde_json::to_value(&resp).unwrap_or_default()),
        Ok(Err(msg)) => json_no_store(StatusCode::BAD_REQUEST, serde_json::json!({ "error": msg })),
        Err(_) => json_no_store(StatusCode::INTERNAL_SERVER_ERROR, serde_json::json!({ "error": "RVT CFB audit task panicked" })),
    }
}

// ============================================================================
// #162 Clean-Room .rvt Native Geometry, GElement Transform3D & MEP Connector Auditor
// ============================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompoundLayerItemInput {
    pub material_id: u64,
    pub thickness_mm: f64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompoundLayersAuditInput {
    pub revit_year: u16,
    pub record_size_bytes: u16,
    pub layers: Vec<CompoundLayerItemInput>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GElementTransformAuditInput {
    pub basis_x: [f64; 3],
    pub basis_y: [f64; 3],
    pub basis_z: [f64; 3],
    pub origin_m: [f64; 3],
    pub local_min_m: [f64; 3],
    pub local_max_m: [f64; 3],
    #[serde(default)]
    pub nested_symbol_edges: Vec<[String; 2]>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MepConnectorsAuditInput {
    pub kind: String, // "duct" | "cable_tray" | "pipe"
    #[serde(default)]
    pub width_ft: Option<f64>,
    #[serde(default)]
    pub height_ft: Option<f64>,
    #[serde(default)]
    pub diameter_ft: Option<f64>,
    #[serde(default)]
    pub direction_unit: Option<[f64; 3]>,
    pub connector_indices: Vec<u32>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StructuralBeamMullionAuditInput {
    pub kind: String, // "beam" | "mullion_vertical" | "transom_panel"
    pub length_m: f64,
    pub width_m: f64,
    pub depth_m: f64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RvtNativeGeometryAuditRequest {
    pub assembly_name: String,
    #[serde(default)]
    pub compound_layers: Option<CompoundLayersAuditInput>,
    #[serde(default)]
    pub gelement_transform: Option<GElementTransformAuditInput>,
    #[serde(default)]
    pub mep_connectors: Option<MepConnectorsAuditInput>,
    #[serde(default)]
    pub structural_beam_mullion: Option<StructuralBeamMullionAuditInput>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CompoundLayersAuditOutput {
    pub valid: bool,
    pub expected_record_bytes: u16,
    pub total_thickness_mm: f64,
    pub violations: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct GElementTransformAuditOutput {
    pub valid: bool,
    pub orthonormal: bool,
    pub determinant: f64,
    pub world_min_m: [f64; 3],
    pub world_max_m: [f64; 3],
    pub max_nesting_depth: usize,
    pub violations: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MepConnectorsAuditOutput {
    pub valid: bool,
    pub pipe_bbox_pad_ft: Option<[f64; 3]>,
    pub violations: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct StructuralBeamMullionAuditOutput {
    pub valid: bool,
    pub violations: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RvtNativeGeometryAuditResponse {
    pub assembly_name: String,
    pub overall_valid: bool,
    pub compound_layers_result: Option<CompoundLayersAuditOutput>,
    pub gelement_result: Option<GElementTransformAuditOutput>,
    pub mep_connectors_result: Option<MepConnectorsAuditOutput>,
    pub structural_beam_mullion_result: Option<StructuralBeamMullionAuditOutput>,
    pub markdown_summary: String,
}

fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn det3(bx: [f64; 3], by: [f64; 3], bz: [f64; 3]) -> f64 {
    bx[0] * (by[1] * bz[2] - by[2] * bz[1]) - by[0] * (bx[1] * bz[2] - bx[2] * bz[1]) + bz[0] * (bx[1] * by[2] - bx[2] * by[1])
}

pub fn compute_rvt_native_geometry_audit(req: &RvtNativeGeometryAuditRequest) -> Result<RvtNativeGeometryAuditResponse, String> {
    let assembly_name = check_non_empty_str("assembly_name", &req.assembly_name, MAX_NAME_CHARS)?;
    if req.compound_layers.is_none()
        && req.gelement_transform.is_none()
        && req.mep_connectors.is_none()
        && req.structural_beam_mullion.is_none()
    {
        return Err(
            "at least one of compound_layers, gelement_transform, mep_connectors, or structural_beam_mullion must be provided".to_string()
        );
    }

    let mut overall_valid = true;

    let compound_layers_result = if let Some(cl) = &req.compound_layers {
        if !(2018..=2026).contains(&cl.revit_year) {
            return Err("compound_layers.revit_year must be in 2018..=2026".to_string());
        }
        if !(1..=256).contains(&cl.record_size_bytes) {
            return Err("compound_layers.record_size_bytes must be in 1..=256".to_string());
        }
        if cl.layers.is_empty() || cl.layers.len() > MAX_LAYERS {
            return Err(format!("compound_layers.layers must have 1..={MAX_LAYERS} items"));
        }
        let expected_bytes = if cl.revit_year <= 2023 {
            29u16
        } else if cl.revit_year <= 2025 {
            37u16
        } else {
            41u16
        };
        let mut violations = Vec::new();
        if cl.record_size_bytes != expected_bytes {
            violations.push(format!(
                "VerticalRegionsStructure record size {}B != expected {}B for Revit {}",
                cl.record_size_bytes, expected_bytes, cl.revit_year
            ));
        }
        let mut total_t = 0.0_f64;
        for (i, l) in cl.layers.iter().enumerate() {
            if l.material_id == 0 {
                violations.push(format!("compound_layers.layers[{i}].material_id must be > 0"));
            }
            let t = check_finite_gt(&format!("compound_layers.layers[{i}].thickness_mm"), l.thickness_mm, 0.0, 5000.0)?;
            total_t += t;
        }
        let valid = violations.is_empty();
        if !valid {
            overall_valid = false;
        }
        Some(CompoundLayersAuditOutput { valid, expected_record_bytes: expected_bytes, total_thickness_mm: round3(total_t), violations })
    } else {
        None
    };

    let gelement_result = if let Some(ge) = &req.gelement_transform {
        for (name, v) in [("basis_x", ge.basis_x), ("basis_y", ge.basis_y), ("basis_z", ge.basis_z)] {
            for c in v {
                let _ = check_finite_range(name, c, -10.0, 10.0)?;
            }
        }
        for (name, v) in [("origin_m", ge.origin_m), ("local_min_m", ge.local_min_m), ("local_max_m", ge.local_max_m)] {
            for c in v {
                let _ = check_finite_range(name, c, -MAX_COORD_M, MAX_COORD_M)?;
            }
        }
        for ax in 0..3 {
            if ge.local_min_m[ax] > ge.local_max_m[ax] {
                return Err(format!("gelement_transform.local_min_m[{ax}] > local_max_m[{ax}]"));
            }
        }
        if ge.nested_symbol_edges.len() > MAX_NESTED_EDGES {
            return Err(format!("gelement_transform.nested_symbol_edges exceeds {MAX_NESTED_EDGES}"));
        }

        let mut violations = Vec::new();
        let nx = dot3(ge.basis_x, ge.basis_x).sqrt();
        let ny = dot3(ge.basis_y, ge.basis_y).sqrt();
        let nz = dot3(ge.basis_z, ge.basis_z).sqrt();
        let dxy = dot3(ge.basis_x, ge.basis_y).abs();
        let dxz = dot3(ge.basis_x, ge.basis_z).abs();
        let dyz = dot3(ge.basis_y, ge.basis_z).abs();
        let det = det3(ge.basis_x, ge.basis_y, ge.basis_z);
        let orthonormal = (nx - 1.0).abs() <= 1e-6
            && (ny - 1.0).abs() <= 1e-6
            && (nz - 1.0).abs() <= 1e-6
            && dxy <= 1e-6
            && dxz <= 1e-6
            && dyz <= 1e-6
            && (det - 1.0).abs() <= 1e-6;
        if !orthonormal {
            violations.push(format!("Transform3D basis is not right-handed orthonormal (norms=({nx:.6},{ny:.6},{nz:.6}), det={det:.6})"));
        }

        // Exact transformed world AABB over all 8 local corners
        let mut wmin = [f64::INFINITY; 3];
        let mut wmax = [f64::NEG_INFINITY; 3];
        for ix in 0..2 {
            let lx = if ix == 0 { ge.local_min_m[0] } else { ge.local_max_m[0] };
            for iy in 0..2 {
                let ly = if iy == 0 { ge.local_min_m[1] } else { ge.local_max_m[1] };
                for iz in 0..2 {
                    let lz = if iz == 0 { ge.local_min_m[2] } else { ge.local_max_m[2] };
                    for r in 0..3 {
                        let wr = ge.origin_m[r] + ge.basis_x[r] * lx + ge.basis_y[r] * ly + ge.basis_z[r] * lz;
                        if wr < wmin[r] {
                            wmin[r] = wr;
                        }
                        if wr > wmax[r] {
                            wmax[r] = wr;
                        }
                    }
                }
            }
        }

        // Acyclic nested symbol DAG + depth <= 8 (Kahn topological longest path)
        let mut nodes: BTreeSet<String> = BTreeSet::new();
        let mut adj: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut indeg: BTreeMap<String, usize> = BTreeMap::new();
        for (idx, edge) in ge.nested_symbol_edges.iter().enumerate() {
            let u = check_non_empty_str(&format!("nested_symbol_edges[{idx}][0]"), &edge[0], MAX_ID_CHARS)?;
            let v = check_non_empty_str(&format!("nested_symbol_edges[{idx}][1]"), &edge[1], MAX_ID_CHARS)?;
            nodes.insert(u.clone());
            nodes.insert(v.clone());
            adj.entry(u).or_default().push(v.clone());
            *indeg.entry(v).or_insert(0) += 1;
        }
        let mut q = VecDeque::new();
        let mut depth: BTreeMap<String, usize> = BTreeMap::new();
        for n in &nodes {
            if indeg.get(n).copied().unwrap_or(0) == 0 {
                q.push_back(n.clone());
                depth.insert(n.clone(), 0);
            }
        }
        let mut visited = 0usize;
        let mut max_depth = 0usize;
        while let Some(u) = q.pop_front() {
            visited += 1;
            let du = depth.get(&u).copied().unwrap_or(0);
            if du > max_depth {
                max_depth = du;
            }
            if let Some(children) = adj.get(&u) {
                for v in children {
                    let cand = du + 1;
                    let entry = depth.entry(v.clone()).or_insert(0);
                    if cand > *entry {
                        *entry = cand;
                    }
                    if let Some(d) = indeg.get_mut(v) {
                        *d -= 1;
                        if *d == 0 {
                            q.push_back(v.clone());
                        }
                    }
                }
            }
        }
        if visited != nodes.len() {
            violations.push("Nested GElement family symbol graph contains a cycle".to_string());
        } else if max_depth > 8 {
            violations.push(format!("Nested GElement symbol depth {max_depth} exceeds cap of 8"));
        }

        let valid = violations.is_empty();
        if !valid {
            overall_valid = false;
        }
        Some(GElementTransformAuditOutput {
            valid,
            orthonormal,
            determinant: round6(det),
            world_min_m: [round6(wmin[0]), round6(wmin[1]), round6(wmin[2])],
            world_max_m: [round6(wmax[0]), round6(wmax[1]), round6(wmax[2])],
            max_nesting_depth: max_depth,
            violations,
        })
    } else {
        None
    };

    let mep_connectors_result = if let Some(mc) = &req.mep_connectors {
        if mc.connector_indices.is_empty() || mc.connector_indices.len() > MAX_CONNECTORS {
            return Err(format!("mep_connectors.connector_indices must have 1..={MAX_CONNECTORS} items"));
        }
        let k = mc.kind.trim().to_ascii_lowercase();
        if !matches!(k.as_str(), "duct" | "cable_tray" | "pipe") {
            return Err("mep_connectors.kind must be duct, cable_tray, or pipe".to_string());
        }
        let mut violations = Vec::new();
        let mut pad_out = None;
        match k.as_str() {
            "duct" | "cable_tray" => {
                match mc.width_ft {
                    Some(w) if w.is_finite() && w > 1e-3 && w <= 30.0 => {}
                    _ => violations.push("duct/cable_tray width_ft must be finite in (1e-3, 30.0]".to_string()),
                }
                match mc.height_ft {
                    Some(h) if h.is_finite() && h > 1e-3 && h <= 30.0 => {}
                    _ => violations.push("duct/cable_tray height_ft must be finite in (1e-3, 30.0]".to_string()),
                }
            }
            "pipe" => {
                if let Some(d) = mc.diameter_ft {
                    if !d.is_finite() || d <= 1e-3 || d >= 20.0 {
                        violations.push("pipe diameter_ft must be finite in (1e-3, 20.0)".to_string());
                    } else if let Some(u) = mc.direction_unit {
                        for c in u {
                            let _ = check_finite_range("mep_connectors.direction_unit", c, -10.0, 10.0)?;
                        }
                        let norm = dot3(u, u).sqrt();
                        if (norm - 1.0).abs() > 1e-4 {
                            violations.push(format!("pipe direction_unit must be unit length (got {norm:.6})"));
                        } else {
                            let px = 0.5 * d * (1.0 - (u[0] * u[0]).min(1.0)).sqrt();
                            let py = 0.5 * d * (1.0 - (u[1] * u[1]).min(1.0)).sqrt();
                            let pz = 0.5 * d * (1.0 - (u[2] * u[2]).min(1.0)).sqrt();
                            pad_out = Some([round6(px), round6(py), round6(pz)]);
                        }
                    }
                } else {
                    violations.push("pipe requires diameter_ft".to_string());
                }
            }
            _ => {}
        }

        let mut sorted = mc.connector_indices.clone();
        sorted.sort_unstable();
        for (expected, &actual) in sorted.iter().enumerate() {
            if actual as usize != expected {
                violations.push("mep_connectors.connector_indices must be unique contiguous 0..N".to_string());
                break;
            }
        }
        let valid = violations.is_empty();
        if !valid {
            overall_valid = false;
        }
        Some(MepConnectorsAuditOutput { valid, pipe_bbox_pad_ft: pad_out, violations })
    } else {
        None
    };

    let structural_beam_mullion_result = if let Some(sb) = &req.structural_beam_mullion {
        let k = sb.kind.trim().to_ascii_lowercase();
        if !matches!(k.as_str(), "beam" | "mullion_vertical" | "transom_panel") {
            return Err("structural_beam_mullion.kind must be beam, mullion_vertical, or transom_panel".to_string());
        }
        let len = check_finite_gt("structural_beam_mullion.length_m", sb.length_m, 0.0, 500.0)?;
        let w = check_finite_gt("structural_beam_mullion.width_m", sb.width_m, 0.0, 500.0)?;
        let d = check_finite_gt("structural_beam_mullion.depth_m", sb.depth_m, 0.0, 500.0)?;
        let mut violations = Vec::new();
        match k.as_str() {
            "beam" => {
                if w > len / 3.0 {
                    violations.push(format!("Beam width ({w} m) exceeds length/3 ({:.3} m)", len / 3.0));
                }
                if d >= len {
                    violations.push(format!("Beam depth ({d} m) must be strictly less than length ({len} m)"));
                }
            }
            "mullion_vertical" => {
                // Vertical mullion: horizontal extent (width_m) <= vertical dz (depth_m) / 4
                if w > d / 4.0 {
                    violations.push(format!("Vertical mullion plan length ({w} m) exceeds height/4 ({:.3} m)", d / 4.0));
                }
            }
            "transom_panel" if w > len / 3.0 => {
                violations.push(format!("Transom/panel thickness ({w} m) exceeds span/3 ({:.3} m)", len / 3.0));
            }
            _ => {}
        }
        let valid = violations.is_empty();
        if !valid {
            overall_valid = false;
        }
        Some(StructuralBeamMullionAuditOutput { valid, violations })
    } else {
        None
    };

    let md = format!("### Clean-Room .rvt Native Geometry & GElement Audit — {assembly_name}\n- Overall valid: `{overall_valid}`");

    Ok(RvtNativeGeometryAuditResponse {
        assembly_name,
        overall_valid,
        compound_layers_result,
        gelement_result,
        mep_connectors_result,
        structural_beam_mullion_result,
        markdown_summary: md,
    })
}

pub async fn api_rvt_native_geometry_audit(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(raw): Json<serde_json::Value>,
) -> Response {
    if let Err((status, msg)) = require_studio_role(&state, &headers, Role::Viewer) {
        return json_no_store(status, serde_json::json!({ "error": msg }));
    }
    let req: RvtNativeGeometryAuditRequest = match serde_json::from_value(raw) {
        Ok(r) => r,
        Err(e) => return json_no_store(StatusCode::BAD_REQUEST, serde_json::json!({ "error": format!("invalid request: {e}") })),
    };
    match tokio::task::spawn_blocking(move || compute_rvt_native_geometry_audit(&req)).await {
        Ok(Ok(resp)) => json_no_store(StatusCode::OK, serde_json::to_value(&resp).unwrap_or_default()),
        Ok(Err(msg)) => json_no_store(StatusCode::BAD_REQUEST, serde_json::json!({ "error": msg })),
        Err(_) => json_no_store(StatusCode::INTERNAL_SERVER_ERROR, serde_json::json!({ "error": "RVT geometry audit task panicked" })),
    }
}

// ============================================================================
// #163 NEC 80% Electrical Panel Schedule & AISC 360-22 LRFD Steel Connection Auditor
// ============================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ElectricalCircuitInput {
    pub circuit_id: String,
    pub phase: String, // "A" | "B" | "C" | "ABC"
    pub load_va: f64,
    #[serde(default)]
    pub continuous: bool,
    pub breaker_amps: f64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ElectricalPanelAuditInput {
    pub panel_name: String,
    pub phases: u8, // 1 or 3
    pub line_voltage_v: f64,
    pub main_breaker_amps: f64,
    pub circuits: Vec<ElectricalCircuitInput>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SteelConnectionAuditInput {
    pub connection_id: String,
    pub bolt_grade: String, // "A325" | "A490"
    pub bolt_diameter_mm: f64,
    pub bolt_count: usize,
    pub factored_shear_kn: f64,
    #[serde(default)]
    pub factored_tension_kn: f64,
    #[serde(default)]
    pub weld_fexx_mpa: Option<f64>,
    #[serde(default)]
    pub weld_leg_mm: Option<f64>,
    #[serde(default)]
    pub weld_length_mm: Option<f64>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ElectricalSteelAuditRequest {
    pub project_name: String,
    #[serde(default)]
    pub electrical_panel: Option<ElectricalPanelAuditInput>,
    #[serde(default)]
    pub steel_connection: Option<SteelConnectionAuditInput>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ElectricalPanelAuditOutput {
    pub panel_name: String,
    pub nec_compliant: bool,
    pub total_connected_va: f64,
    pub effective_demand_va: f64,
    pub effective_line_amps: f64,
    pub main_utilization_pct: f64,
    pub phase_va: [f64; 3],
    pub phase_imbalance_pct: f64,
    pub violations: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SteelConnectionAuditOutput {
    pub connection_id: String,
    pub aisc_pass: bool,
    pub bolt_shear_utilization: f64,
    pub bolt_tension_utilization: f64,
    pub bolt_interaction_ratio: f64,
    pub weld_capacity_kn: Option<f64>,
    pub weld_utilization: Option<f64>,
    pub violations: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ElectricalSteelAuditResponse {
    pub project_name: String,
    pub overall_pass: bool,
    pub electrical_result: Option<ElectricalPanelAuditOutput>,
    pub steel_result: Option<SteelConnectionAuditOutput>,
    pub markdown_summary: String,
}

pub fn compute_electrical_steel_audit(req: &ElectricalSteelAuditRequest) -> Result<ElectricalSteelAuditResponse, String> {
    let project_name = check_non_empty_str("project_name", &req.project_name, MAX_NAME_CHARS)?;
    if req.electrical_panel.is_none() && req.steel_connection.is_none() {
        return Err("at least one of electrical_panel or steel_connection must be provided".to_string());
    }

    let mut overall_pass = true;

    let electrical_result = if let Some(ep) = &req.electrical_panel {
        let panel_name = check_non_empty_str("electrical_panel.panel_name", &ep.panel_name, MAX_ID_CHARS)?;
        if ep.phases != 1 && ep.phases != 3 {
            return Err("electrical_panel.phases must be 1 or 3".to_string());
        }
        let v_line = check_finite_gt("electrical_panel.line_voltage_v", ep.line_voltage_v, 10.0, 50_000.0)?;
        let main_a = check_finite_gt("electrical_panel.main_breaker_amps", ep.main_breaker_amps, 1.0, 10_000.0)?;
        if ep.circuits.is_empty() || ep.circuits.len() > MAX_CIRCUITS {
            return Err(format!("electrical_panel.circuits must have 1..={MAX_CIRCUITS} items"));
        }

        let v_ln = if ep.phases == 3 { v_line / 3.0_f64.sqrt() } else { v_line };
        let mut seen_c = BTreeSet::new();
        let mut total_va = 0.0_f64;
        let mut eff_va = 0.0_f64;
        let mut phase_va = [0.0_f64; 3];
        let mut violations = Vec::new();

        for (i, c) in ep.circuits.iter().enumerate() {
            let cid = check_non_empty_str(&format!("electrical_panel.circuits[{i}].circuit_id"), &c.circuit_id, MAX_ID_CHARS)?;
            if !seen_c.insert(cid.clone()) {
                return Err(format!("duplicate circuit_id '{cid}'"));
            }
            let va = check_finite_range(&format!("electrical_panel.circuits[{i}].load_va"), c.load_va, 0.0, 1e8)?;
            let brk = check_finite_gt(&format!("electrical_panel.circuits[{i}].breaker_amps"), c.breaker_amps, 1.0, 5000.0)?;
            let ph = c.phase.trim().to_ascii_uppercase();
            let factor = if c.continuous { 1.25 } else { 1.0 };
            let c_eff_va = va * factor;
            total_va += va;
            eff_va += c_eff_va;

            let c_amps = match ph.as_str() {
                "A" => {
                    phase_va[0] += va;
                    c_eff_va / v_ln
                }
                "B" => {
                    if ep.phases == 1 {
                        return Err(format!("circuit '{cid}' phase B invalid on 1-phase panel"));
                    }
                    phase_va[1] += va;
                    c_eff_va / v_ln
                }
                "C" => {
                    if ep.phases == 1 {
                        return Err(format!("circuit '{cid}' phase C invalid on 1-phase panel"));
                    }
                    phase_va[2] += va;
                    c_eff_va / v_ln
                }
                "ABC" => {
                    if ep.phases != 3 {
                        return Err(format!("circuit '{cid}' phase ABC requires 3-phase panel"));
                    }
                    let third = va / 3.0;
                    phase_va[0] += third;
                    phase_va[1] += third;
                    phase_va[2] += third;
                    c_eff_va / (v_line * 3.0_f64.sqrt())
                }
                _ => return Err(format!("circuit '{cid}' phase must be A, B, C, or ABC")),
            };
            if c_amps > brk {
                violations.push(format!("Circuit '{cid}' NEC factored current ({c_amps:.2} A) exceeds breaker rating ({brk:.1} A)"));
            }
        }

        let eff_line_amps = if ep.phases == 3 { eff_va / (v_line * 3.0_f64.sqrt()) } else { eff_va / v_line };
        let util_pct = (eff_line_amps / main_a) * 100.0;
        if eff_line_amps > main_a {
            violations.push(format!("Panel '{panel_name}' NEC factored load ({eff_line_amps:.2} A) exceeds main breaker ({main_a:.1} A)"));
        }

        let imbalance_pct = if ep.phases == 3 {
            let avg = (phase_va[0] + phase_va[1] + phase_va[2]) / 3.0;
            if avg > 1e-6 {
                let mx = phase_va[0].max(phase_va[1]).max(phase_va[2]);
                let mn = phase_va[0].min(phase_va[1]).min(phase_va[2]);
                ((mx - mn) / avg) * 100.0
            } else {
                0.0
            }
        } else {
            0.0
        };
        if imbalance_pct > 20.0 {
            violations.push(format!("Panel '{panel_name}' 3-phase imbalance {imbalance_pct:.1}% exceeds 20% guideline"));
        }

        let nec_compliant = violations.is_empty();
        if !nec_compliant {
            overall_pass = false;
        }
        Some(ElectricalPanelAuditOutput {
            panel_name,
            nec_compliant,
            total_connected_va: round3(total_va),
            effective_demand_va: round3(eff_va),
            effective_line_amps: round3(eff_line_amps),
            main_utilization_pct: round3(util_pct),
            phase_va: [round3(phase_va[0]), round3(phase_va[1]), round3(phase_va[2])],
            phase_imbalance_pct: round3(imbalance_pct),
            violations,
        })
    } else {
        None
    };

    let steel_result = if let Some(sc) = &req.steel_connection {
        let connection_id = check_non_empty_str("steel_connection.connection_id", &sc.connection_id, MAX_ID_CHARS)?;
        let grade = sc.bolt_grade.trim().to_ascii_uppercase();
        // AISC 360-22 Table J3.2 nominal strengths (MPa, threads included N-type conservative)
        let (fnt_mpa, fnv_mpa) = match grade.as_str() {
            "A325" => (620.0_f64, 372.0_f64),
            "A490" => (780.0_f64, 469.0_f64),
            _ => return Err("steel_connection.bolt_grade must be 'A325' or 'A490'".to_string()),
        };
        let d_mm = check_finite_gt("steel_connection.bolt_diameter_mm", sc.bolt_diameter_mm, 6.0, 64.0)?;
        if sc.bolt_count == 0 || sc.bolt_count > 100 {
            return Err("steel_connection.bolt_count must be in 1..=100".to_string());
        }
        let vu_kn = check_finite_range("steel_connection.factored_shear_kn", sc.factored_shear_kn, 0.0, 50_000.0)?;
        let tu_kn = check_finite_range("steel_connection.factored_tension_kn", sc.factored_tension_kn, 0.0, 50_000.0)?;

        let phi = 0.75_f64;
        let ab_mm2 = 0.25 * std::f64::consts::PI * d_mm * d_mm;
        let n_bolts = sc.bolt_count as f64;
        // Per-bolt required stress (MPa = N/mm^2 = kN*1000/mm^2)
        let fv = (vu_kn * 1000.0) / (n_bolts * ab_mm2);
        let ft = (tu_kn * 1000.0) / (n_bolts * ab_mm2);
        let shear_util = fv / (phi * fnv_mpa);
        let tension_util = ft / (phi * fnt_mpa);
        // AISC 360-22 Eq. J3-3a modified nominal tensile stress F'_nt
        let fnt_prime = (1.3 * fnt_mpa - (fnt_mpa / (phi * fnv_mpa)) * fv).clamp(0.0, fnt_mpa);
        let interaction = if tu_kn <= 1e-9 {
            shear_util
        } else if fnt_prime <= 1e-9 {
            999.0
        } else {
            (ft / (phi * fnt_prime)).max(shear_util).max(tension_util)
        };

        let mut violations = Vec::new();
        if shear_util > 1.0 {
            violations.push(format!("Bolt shear utilization {shear_util:.3} exceeds 1.0 (AISC J3.6)"));
        }
        if tension_util > 1.0 {
            violations.push(format!("Bolt tension utilization {tension_util:.3} exceeds 1.0 (AISC J3.6)"));
        }
        if interaction > 1.0 {
            violations.push(format!("Bolt combined shear-tension interaction {interaction:.3} exceeds 1.0 (AISC J3.7)"));
        }

        let (weld_cap_kn, weld_util) = if let (Some(fexx), Some(leg), Some(wlen)) = (sc.weld_fexx_mpa, sc.weld_leg_mm, sc.weld_length_mm) {
            let fexx_v = check_finite_gt("steel_connection.weld_fexx_mpa", fexx, 200.0, 1000.0)?;
            let leg_v = check_finite_gt("steel_connection.weld_leg_mm", leg, 2.0, 50.0)?;
            let len_v = check_finite_gt("steel_connection.weld_length_mm", wlen, 10.0, 20_000.0)?;
            // AISC J2.4 fillet weld: phi * 0.60 * FEXX * (0.707 * leg * L)
            let cap_kn = phi * 0.60 * fexx_v * (std::f64::consts::FRAC_1_SQRT_2 * leg_v * len_v) / 1000.0;
            let resultant_kn = (vu_kn * vu_kn + tu_kn * tu_kn).sqrt();
            let wu = resultant_kn / cap_kn;
            if wu > 1.0 {
                violations.push(format!("Fillet weld utilization {wu:.3} exceeds 1.0 (AISC J2.4)"));
            }
            (Some(round3(cap_kn)), Some(round3(wu)))
        } else if sc.weld_fexx_mpa.is_some() || sc.weld_leg_mm.is_some() || sc.weld_length_mm.is_some() {
            return Err("steel_connection weld audit requires all three of weld_fexx_mpa, weld_leg_mm, weld_length_mm".to_string());
        } else {
            (None, None)
        };

        let aisc_pass = violations.is_empty();
        if !aisc_pass {
            overall_pass = false;
        }
        Some(SteelConnectionAuditOutput {
            connection_id,
            aisc_pass,
            bolt_shear_utilization: round3(shear_util),
            bolt_tension_utilization: round3(tension_util),
            bolt_interaction_ratio: round3(interaction),
            weld_capacity_kn: weld_cap_kn,
            weld_utilization: weld_util,
            violations,
        })
    } else {
        None
    };

    let md = format!("### NEC Electrical Panel & AISC 360-22 LRFD Steel Audit — {project_name}\n- Overall pass: `{overall_pass}`");

    Ok(ElectricalSteelAuditResponse { project_name, overall_pass, electrical_result, steel_result, markdown_summary: md })
}

pub async fn api_electrical_steel_audit(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(raw): Json<serde_json::Value>,
) -> Response {
    if let Err((status, msg)) = require_studio_role(&state, &headers, Role::Viewer) {
        return json_no_store(status, serde_json::json!({ "error": msg }));
    }
    let req: ElectricalSteelAuditRequest = match serde_json::from_value(raw) {
        Ok(r) => r,
        Err(e) => return json_no_store(StatusCode::BAD_REQUEST, serde_json::json!({ "error": format!("invalid request: {e}") })),
    };
    match tokio::task::spawn_blocking(move || compute_electrical_steel_audit(&req)).await {
        Ok(Ok(resp)) => json_no_store(StatusCode::OK, serde_json::to_value(&resp).unwrap_or_default()),
        Ok(Err(msg)) => json_no_store(StatusCode::BAD_REQUEST, serde_json::json!({ "error": msg })),
        Err(_) => json_no_store(StatusCode::INTERNAL_SERVER_ERROR, serde_json::json!({ "error": "electrical/steel audit task panicked" })),
    }
}

// ============================================================================
// #164 Studio 3D Viewport CSP, WS Ticket, Section-Box & OBB/SAT Clash Guardrail Auditor
// ============================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CspAuditInput {
    pub csp_header: String,
    #[serde(default)]
    pub source_snippets: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WsTicketAuditInput {
    pub ticket_hex_len: usize,
    pub ttl_s: u64,
    pub per_user_active: usize,
    pub global_active: usize,
    pub hashed_sha256_storage: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SectionBoxClipInput {
    pub box_min_m: [f64; 3],
    pub box_max_m: [f64; 3],
    pub elem_min_m: [f64; 3],
    pub elem_max_m: [f64; 3],
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ObbBoxInput {
    pub center_m: [f64; 3],
    pub half_extents_m: [f64; 3],
    pub yaw_deg: f64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ObbSatClashInput {
    pub box_a: ObbBoxInput,
    pub box_b: ObbBoxInput,
    #[serde(default)]
    pub clearance_tolerance_m: f64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StudioViewportCspAuditRequest {
    pub surface_name: String,
    #[serde(default)]
    pub csp_audit: Option<CspAuditInput>,
    #[serde(default)]
    pub ws_ticket_audit: Option<WsTicketAuditInput>,
    #[serde(default)]
    pub section_box_clip: Option<SectionBoxClipInput>,
    #[serde(default)]
    pub obb_sat_clash: Option<ObbSatClashInput>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CspAuditOutput {
    pub strict_pass: bool,
    pub violations: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct WsTicketAuditOutput {
    pub valid: bool,
    pub entropy_bits: usize,
    pub violations: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SectionBoxClipOutput {
    pub intersects: bool,
    pub clipped_min_m: Option<[f64; 3]>,
    pub clipped_max_m: Option<[f64; 3]>,
    pub clipped_volume_m3: f64,
    pub retained_volume_fraction: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ObbSatClashOutput {
    pub classification: String, // "HardClash" | "ClearanceViolation" | "Clear"
    pub signed_separation_m: f64,
    pub world_aabb_overlap: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct StudioViewportCspAuditResponse {
    pub surface_name: String,
    pub overall_secure: bool,
    pub csp_result: Option<CspAuditOutput>,
    pub ws_ticket_result: Option<WsTicketAuditOutput>,
    pub section_box_result: Option<SectionBoxClipOutput>,
    pub obb_sat_result: Option<ObbSatClashOutput>,
    pub markdown_summary: String,
}

fn obb_axes(yaw_deg: f64) -> [[f64; 3]; 3] {
    let rad = yaw_deg.to_radians();
    let (s, c) = rad.sin_cos();
    [[c, s, 0.0], [-s, c, 0.0], [0.0, 0.0, 1.0]]
}

fn cross3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn obb_world_aabb(b: &ObbBoxInput) -> ([f64; 3], [f64; 3]) {
    let axes = obb_axes(b.yaw_deg);
    let mut half = [0.0_f64; 3];
    for r in 0..3 {
        half[r] = axes[0][r].abs() * b.half_extents_m[0] + axes[1][r].abs() * b.half_extents_m[1] + axes[2][r].abs() * b.half_extents_m[2];
    }
    (
        [b.center_m[0] - half[0], b.center_m[1] - half[1], b.center_m[2] - half[2]],
        [b.center_m[0] + half[0], b.center_m[1] + half[1], b.center_m[2] + half[2]],
    )
}

fn evaluate_obb_sat(a: &ObbBoxInput, b: &ObbBoxInput) -> f64 {
    let ax_a = obb_axes(a.yaw_deg);
    let ax_b = obb_axes(b.yaw_deg);
    let d = [b.center_m[0] - a.center_m[0], b.center_m[1] - a.center_m[1], b.center_m[2] - a.center_m[2]];

    let mut axes: Vec<[f64; 3]> = Vec::with_capacity(15);
    axes.extend_from_slice(&ax_a);
    axes.extend_from_slice(&ax_b);
    for ua in &ax_a {
        for ub in &ax_b {
            let cr = cross3(*ua, *ub);
            let len = dot3(cr, cr).sqrt();
            if len > 1e-8 {
                axes.push([cr[0] / len, cr[1] / len, cr[2] / len]);
            }
        }
    }

    let mut max_sep = f64::NEG_INFINITY;
    for axis in axes {
        let ra = a.half_extents_m[0] * dot3(axis, ax_a[0]).abs()
            + a.half_extents_m[1] * dot3(axis, ax_a[1]).abs()
            + a.half_extents_m[2] * dot3(axis, ax_a[2]).abs();
        let rb = b.half_extents_m[0] * dot3(axis, ax_b[0]).abs()
            + b.half_extents_m[1] * dot3(axis, ax_b[1]).abs()
            + b.half_extents_m[2] * dot3(axis, ax_b[2]).abs();
        let dist = dot3(d, axis).abs();
        let sep = dist - (ra + rb);
        if sep > max_sep {
            max_sep = sep;
        }
    }
    max_sep
}

pub fn compute_studio_viewport_csp_audit(req: &StudioViewportCspAuditRequest) -> Result<StudioViewportCspAuditResponse, String> {
    let surface_name = check_non_empty_str("surface_name", &req.surface_name, MAX_NAME_CHARS)?;
    if req.csp_audit.is_none() && req.ws_ticket_audit.is_none() && req.section_box_clip.is_none() && req.obb_sat_clash.is_none() {
        return Err("at least one of csp_audit, ws_ticket_audit, section_box_clip, or obb_sat_clash must be provided".to_string());
    }

    let mut overall_secure = true;

    let csp_result = if let Some(csp) = &req.csp_audit {
        let header = check_non_empty_str("csp_audit.csp_header", &csp.csp_header, 2048)?;
        if header.contains(['\r', '\n', '\0']) {
            return Err("csp_audit.csp_header must not contain CR/LF/NUL control characters".to_string());
        }
        if csp.source_snippets.len() > MAX_SNIPPETS {
            return Err(format!("csp_audit.source_snippets exceeds {MAX_SNIPPETS}"));
        }
        let mut violations = Vec::new();
        let mut directives: BTreeMap<String, String> = BTreeMap::new();
        for part in header.split(';') {
            let trimmed = part.trim();
            if trimmed.is_empty() {
                continue;
            }
            let mut it = trimmed.splitn(2, char::is_whitespace);
            if let Some(name) = it.next() {
                let key = name.to_ascii_lowercase();
                let val = it.next().unwrap_or("").trim().to_ascii_lowercase();
                // W3C CSP Level 3 §2.2.1: first occurrence wins; duplicate directives are a security violation
                match directives.entry(key) {
                    std::collections::btree_map::Entry::Vacant(e) => {
                        e.insert(val);
                    }
                    std::collections::btree_map::Entry::Occupied(e) => {
                        violations.push(format!("CSP contains duplicate directive '{}' (first-wins policy forbids duplicates)", e.key()));
                    }
                }
            }
        }
        if directives.get("default-src").map(String::as_str) != Some("'self'") {
            violations.push("CSP must set default-src 'self'".to_string());
        }
        match directives.get("script-src") {
            Some(s) if s == "'self'" => {}
            Some(s) => violations.push(format!("CSP script-src must be strictly 'self' (got '{s}')")),
            None => violations.push("CSP missing script-src 'self'".to_string()),
        }
        if directives.get("frame-ancestors").map(String::as_str) != Some("'none'") {
            violations.push("CSP must set frame-ancestors 'none'".to_string());
        }
        let header_lc = header.to_ascii_lowercase();
        if header_lc.contains("http://") || header_lc.contains("https://") {
            violations.push("CSP contains external CDN/HTTP(S) origin (zero-CDN policy)".to_string());
        }
        for strict_dir in ["default-src", "script-src", "script-src-elem", "script-src-attr", "object-src", "base-uri"] {
            if let Some(val) = directives.get(strict_dir) {
                for tok in val.split_whitespace() {
                    if tok.starts_with("//") {
                        violations.push(format!("CSP directive '{strict_dir}' contains protocol-relative origin '{tok}'"));
                    } else if tok.contains('*') {
                        violations.push(format!("CSP directive '{strict_dir}' contains wildcard '{tok}'"));
                    } else {
                        for bad in ["data:", "blob:", "javascript:", "filesystem:"] {
                            if tok.starts_with(bad) {
                                violations.push(format!("CSP directive '{strict_dir}' contains forbidden scheme '{bad}'"));
                            }
                        }
                    }
                }
            }
        }

        const FORBIDDEN_SINKS: [&str; 14] = [
            "innerhtml",
            "outerhtml",
            "insertadjacenthtml",
            "dangerouslysetinnerhtml",
            "document.write(",
            "eval(",
            "newfunction",
            "onclick=",
            "onchange=",
            "oninput=",
            "onerror=",
            "onload=",
            "onfocus=",
            "<script",
        ];
        for (idx, snip) in csp.source_snippets.iter().enumerate() {
            if snip.chars().count() > MAX_SNIPPET_CHARS {
                return Err(format!("csp_audit.source_snippets[{idx}] exceeds {MAX_SNIPPET_CHARS} chars"));
            }
            let compact: String = snip.to_ascii_lowercase().chars().filter(|c| !c.is_ascii_whitespace()).collect();
            for sink in FORBIDDEN_SINKS {
                if compact.contains(sink) {
                    violations.push(format!("Source snippet [{idx}] contains forbidden DOM/CSP sink '{sink}'"));
                }
            }
        }
        let strict_pass = violations.is_empty();
        if !strict_pass {
            overall_secure = false;
        }
        Some(CspAuditOutput { strict_pass, violations })
    } else {
        None
    };

    let ws_ticket_result = if let Some(wt) = &req.ws_ticket_audit {
        if wt.ticket_hex_len > 1024 {
            return Err("ws_ticket_audit.ticket_hex_len exceeds 1024".to_string());
        }
        if wt.ttl_s > 86_400 {
            return Err("ws_ticket_audit.ttl_s exceeds 86400".to_string());
        }
        if wt.per_user_active > 10_000 {
            return Err("ws_ticket_audit.per_user_active exceeds 10000".to_string());
        }
        if wt.global_active > 100_000 {
            return Err("ws_ticket_audit.global_active exceeds 100000".to_string());
        }
        let mut violations = Vec::new();
        let entropy_bits = wt.ticket_hex_len.saturating_mul(4);
        if wt.ticket_hex_len < 48 {
            violations.push(format!("WS ticket hex length {} < 48 (requires >= 192-bit CSPRNG entropy)", wt.ticket_hex_len));
        }
        if !(10..=600).contains(&wt.ttl_s) {
            violations.push(format!("WS ticket ttl_s {} outside allowed 10..=600s", wt.ttl_s));
        }
        if wt.per_user_active > 16 {
            violations.push(format!("WS per_user_active {} exceeds cap of 16", wt.per_user_active));
        }
        if wt.global_active > 1024 {
            violations.push(format!("WS global_active {} exceeds cap of 1024", wt.global_active));
        }
        if !wt.hashed_sha256_storage {
            violations.push("WS tickets must be stored strictly as SHA-256 hashes (never plaintext)".to_string());
        }
        let valid = violations.is_empty();
        if !valid {
            overall_secure = false;
        }
        Some(WsTicketAuditOutput { valid, entropy_bits, violations })
    } else {
        None
    };

    let section_box_result = if let Some(sb) = &req.section_box_clip {
        for (name, v) in
            [("box_min_m", sb.box_min_m), ("box_max_m", sb.box_max_m), ("elem_min_m", sb.elem_min_m), ("elem_max_m", sb.elem_max_m)]
        {
            for c in v {
                let _ = check_finite_range(name, c, -MAX_COORD_M, MAX_COORD_M)?;
            }
        }
        for ax in 0..3 {
            if sb.box_min_m[ax] >= sb.box_max_m[ax] {
                return Err(format!("section_box_clip.box_min_m[{ax}] must be < box_max_m[{ax}]"));
            }
            if sb.elem_min_m[ax] >= sb.elem_max_m[ax] {
                return Err(format!("section_box_clip.elem_min_m[{ax}] must be < elem_max_m[{ax}]"));
            }
        }
        let cmin = [sb.box_min_m[0].max(sb.elem_min_m[0]), sb.box_min_m[1].max(sb.elem_min_m[1]), sb.box_min_m[2].max(sb.elem_min_m[2])];
        let cmax = [sb.box_max_m[0].min(sb.elem_max_m[0]), sb.box_max_m[1].min(sb.elem_max_m[1]), sb.box_max_m[2].min(sb.elem_max_m[2])];
        let intersects = cmin[0] < cmax[0] && cmin[1] < cmax[1] && cmin[2] < cmax[2];
        let elem_vol =
            (sb.elem_max_m[0] - sb.elem_min_m[0]) * (sb.elem_max_m[1] - sb.elem_min_m[1]) * (sb.elem_max_m[2] - sb.elem_min_m[2]);
        let clipped_vol = if intersects { (cmax[0] - cmin[0]) * (cmax[1] - cmin[1]) * (cmax[2] - cmin[2]) } else { 0.0 };
        let frac = if elem_vol > 1e-12 { clipped_vol / elem_vol } else { 0.0 };
        Some(SectionBoxClipOutput {
            intersects,
            clipped_min_m: if intersects { Some([round6(cmin[0]), round6(cmin[1]), round6(cmin[2])]) } else { None },
            clipped_max_m: if intersects { Some([round6(cmax[0]), round6(cmax[1]), round6(cmax[2])]) } else { None },
            clipped_volume_m3: round6(clipped_vol),
            retained_volume_fraction: round6(frac),
        })
    } else {
        None
    };

    let obb_sat_result = if let Some(oc) = &req.obb_sat_clash {
        let tol = check_finite_range("obb_sat_clash.clearance_tolerance_m", oc.clearance_tolerance_m, 0.0, 1.0)?;
        for (label, b) in [("box_a", &oc.box_a), ("box_b", &oc.box_b)] {
            for c in b.center_m {
                let _ = check_finite_range(&format!("{label}.center_m"), c, -MAX_COORD_M, MAX_COORD_M)?;
            }
            for e in b.half_extents_m {
                let _ = check_finite_gt(&format!("{label}.half_extents_m"), e, 0.0, 250.0)?;
            }
            let _ = check_finite_range(&format!("{label}.yaw_deg"), b.yaw_deg, -360.0, 360.0)?;
        }
        let (amin, amax) = obb_world_aabb(&oc.box_a);
        let (bmin, bmax) = obb_world_aabb(&oc.box_b);
        let aabb_overlap = amin[0] <= bmax[0] + tol
            && amax[0] + tol >= bmin[0]
            && amin[1] <= bmax[1] + tol
            && amax[1] + tol >= bmin[1]
            && amin[2] <= bmax[2] + tol
            && amax[2] + tol >= bmin[2];
        let sep = evaluate_obb_sat(&oc.box_a, &oc.box_b);
        let classification = if sep < -COPLANAR_EPS_M {
            "HardClash"
        } else if sep < tol {
            "ClearanceViolation"
        } else {
            "Clear"
        };
        Some(ObbSatClashOutput {
            classification: classification.to_string(),
            signed_separation_m: round6(sep),
            world_aabb_overlap: aabb_overlap,
        })
    } else {
        None
    };

    let md = format!("### Studio 3D Viewport CSP, WS Ticket & OBB/SAT Audit — {surface_name}\n- Overall secure: `{overall_secure}`");

    Ok(StudioViewportCspAuditResponse {
        surface_name,
        overall_secure,
        csp_result,
        ws_ticket_result,
        section_box_result,
        obb_sat_result,
        markdown_summary: md,
    })
}

pub async fn api_studio_viewport_csp_audit(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(raw): Json<serde_json::Value>,
) -> Response {
    if let Err((status, msg)) = require_studio_role(&state, &headers, Role::Viewer) {
        return json_no_store(status, serde_json::json!({ "error": msg }));
    }
    let req: StudioViewportCspAuditRequest = match serde_json::from_value(raw) {
        Ok(r) => r,
        Err(e) => return json_no_store(StatusCode::BAD_REQUEST, serde_json::json!({ "error": format!("invalid request: {e}") })),
    };
    match tokio::task::spawn_blocking(move || compute_studio_viewport_csp_audit(&req)).await {
        Ok(Ok(resp)) => json_no_store(StatusCode::OK, serde_json::to_value(&resp).unwrap_or_default()),
        Ok(Err(msg)) => json_no_store(StatusCode::BAD_REQUEST, serde_json::json!({ "error": msg })),
        Err(_) => json_no_store(StatusCode::INTERNAL_SERVER_ERROR, serde_json::json!({ "error": "viewport/CSP audit task panicked" })),
    }
}
