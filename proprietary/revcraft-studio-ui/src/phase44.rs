//! Phase 44: IFC4 / IFC4X3 STEP Physical File Authoring, Building Elements & Types,
//! Objectified Relationships, and Two-Pass Entity Graph / INVERSE Parser (#133-#136).
//!
//! Grounded in repo-local curated BIM/IFC skills under `.agents/skills/`:
//! - `#133` `POST /api/studio/ifc/file-skeleton` + `revcraft_generate_ifc_file_skeleton` (`ifc-impl-authoring-file`)
//! - `#134` `POST /api/studio/ifc/building-element` + `revcraft_generate_ifc_building_element` (`ifc-syntax-building-elements`)
//! - `#135` `POST /api/studio/ifc/relationship` + `revcraft_build_ifc_relationship` (`ifc-core-relationships`)
//! - `#136` `POST /api/studio/ifc/parse-graph` + `revcraft_parse_ifc_entity_graph` (`ifc-impl-reading-parsing`)

use crate::{Role, StudioState, require_studio_role};
use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode},
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

type ApiResult<T> = Result<Json<T>, (StatusCode, String)>;

const MAX_LABEL_LEN: usize = 64;
const MAX_DESC_LEN: usize = 128;
const MAX_RELATED_REFS: usize = 128;
const MAX_STEP_BYTES: usize = 262_144;
const MAX_PARSE_ENTITIES: usize = 2_000;
const MAX_TOTAL_REFS: usize = 32_768;
const DEFAULT_PARSE_ENTITIES: usize = 500;
const IFC_GUID_CHARS: &[u8; 64] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz_$";

fn bad_request(msg: impl Into<String>) -> (StatusCode, String) {
    (StatusCode::BAD_REQUEST, msg.into())
}

fn norm_zero(v: f64) -> f64 {
    if v == 0.0 { 0.0 } else { v }
}

fn fmt_step_f64(v: f64) -> String {
    let clean = if v.abs() < 5e-7 { 0.0 } else { v };
    format!("{clean:.6}")
}

fn check_finite_range(name: &str, v: f64, lo: f64, hi: f64) -> Result<f64, (StatusCode, String)> {
    if !v.is_finite() || v < lo || v > hi {
        return Err(bad_request(format!("{name} must be finite and within [{lo}, {hi}]")));
    }
    Ok(norm_zero(v))
}

fn validate_label(field: &str, s: &str, max_len: usize, allow_empty: bool) -> Result<String, (StatusCode, String)> {
    let trimmed = s.trim();
    if !allow_empty && trimmed.is_empty() {
        return Err(bad_request(format!("{field} must not be empty")));
    }
    if trimmed.chars().count() > max_len {
        return Err(bad_request(format!("{field} exceeds max length ({max_len} chars)")));
    }
    if trimmed.chars().any(|c| c.is_control()) {
        return Err(bad_request(format!("{field} contains disallowed control characters")));
    }
    Ok(trimmed.to_string())
}

fn validate_enum_token(field: &str, raw: &str, max_len: usize) -> Result<String, (StatusCode, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > max_len || trimmed.chars().any(|c| c.is_control()) {
        return Err(bad_request(format!("invalid {field}")));
    }
    Ok(trimmed.to_string())
}

/// ISO 10303-21 STEP string escaping (single quotes doubled, backslashes doubled,
/// non-ASCII code points encoded via `\X2\...\X0\` or `\X4\...\X0\`).
fn escape_step_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\'' => out.push_str("''"),
            '\\' => out.push_str("\\\\"),
            c if c.is_ascii() && !c.is_ascii_control() => out.push(c),
            c => {
                let cp = c as u32;
                if cp <= 0xFFFF {
                    let _ = write!(out, "\\X2\\{cp:04X}\\X0\\");
                } else {
                    let _ = write!(out, "\\X4\\{cp:08X}\\X0\\");
                }
            }
        }
    }
    out
}

fn opt_step_str(s: Option<&str>) -> String {
    match s {
        Some(v) if !v.is_empty() => format!("'{}'", escape_step_string(v)),
        _ => "$".to_string(),
    }
}

fn opt_step_ref(r: Option<u32>) -> String {
    match r {
        Some(id) => format!("#{id}"),
        None => "$".to_string(),
    }
}

/// Deterministic 22-character IFC Base64 GlobalId (first char in `'0'..='3'`).
fn deterministic_ifc_guid(seed: &str) -> String {
    let mut h1: u64 = 0xcbf2_9ce4_8422_2325;
    let mut h2: u64 = 0x8422_2325_cbf2_9ce4;
    for (i, &b) in seed.as_bytes().iter().enumerate() {
        h1 ^= u64::from(b).wrapping_add((i as u64).wrapping_mul(31));
        h1 = h1.wrapping_mul(0x0000_0100_0000_01b3);
        h2 ^= u64::from(b).wrapping_mul(17).wrapping_add(i as u64);
        h2 = h2.wrapping_mul(0x0000_0100_0000_01b3);
    }
    let val: u128 = (u128::from(h1) << 64) | u128::from(h2);
    let mut chars = [b'0'; 22];
    let top2 = ((val >> 126) & 0x3) as usize;
    chars[0] = IFC_GUID_CHARS[top2];
    for (i, slot) in chars.iter_mut().enumerate().skip(1) {
        let shift = 126usize.saturating_sub(i * 6);
        let idx = ((val >> shift) & 0x3F) as usize;
        *slot = IFC_GUID_CHARS[idx];
    }
    String::from_utf8_lossy(&chars).into_owned()
}

fn normalize_ifc_schema(raw: &str) -> Result<&'static str, (StatusCode, String)> {
    let tok = validate_enum_token("schema", raw, 32)?;
    match tok.to_ascii_uppercase().as_str() {
        "IFC4" => Ok("IFC4"),
        "IFC4X3" => Ok("IFC4X3"),
        "IFC4X3_ADD2" => Ok("IFC4X3_ADD2"),
        _ => Err(bad_request("schema must be one of: IFC4, IFC4X3, IFC4X3_ADD2")),
    }
}

fn validate_step_ref_opt(field: &str, r: Option<u32>) -> Result<Option<u32>, (StatusCode, String)> {
    if let Some(id) = r
        && id == 0
    {
        return Err(bad_request(format!("{field} must be >= 1")));
    }
    Ok(r)
}

fn validate_timestamp_iso(raw: &str) -> Result<String, (StatusCode, String)> {
    let trimmed = raw.trim();
    if trimmed.len() != 19 || !trimmed.is_ascii() {
        return Err(bad_request("timestamp_iso must match YYYY-MM-DDTHH:MM:SS"));
    }
    let b = trimmed.as_bytes();
    let ok = b[0..4].iter().all(u8::is_ascii_digit)
        && b[4] == b'-'
        && b[5..7].iter().all(u8::is_ascii_digit)
        && b[7] == b'-'
        && b[8..10].iter().all(u8::is_ascii_digit)
        && b[10] == b'T'
        && b[11..13].iter().all(u8::is_ascii_digit)
        && b[13] == b':'
        && b[14..16].iter().all(u8::is_ascii_digit)
        && b[16] == b':'
        && b[17..19].iter().all(u8::is_ascii_digit);
    if !ok {
        return Err(bad_request("timestamp_iso must match YYYY-MM-DDTHH:MM:SS"));
    }
    let year: u32 = trimmed[0..4].parse().map_err(|_| bad_request("invalid year in timestamp_iso"))?;
    let month: u32 = trimmed[5..7].parse().map_err(|_| bad_request("invalid month in timestamp_iso"))?;
    let day: u32 = trimmed[8..10].parse().map_err(|_| bad_request("invalid day in timestamp_iso"))?;
    let hour: u32 = trimmed[11..13].parse().map_err(|_| bad_request("invalid hour in timestamp_iso"))?;
    let minute: u32 = trimmed[14..16].parse().map_err(|_| bad_request("invalid minute in timestamp_iso"))?;
    let second: u32 = trimmed[17..19].parse().map_err(|_| bad_request("invalid second in timestamp_iso"))?;
    let is_leap = (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400);
    let max_day = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap {
                29
            } else {
                28
            }
        }
        _ => return Err(bad_request("timestamp_iso month must be within 01..=12")),
    };
    if !(1970..=2100).contains(&year) || day == 0 || day > max_day || hour > 23 || minute > 59 || second > 59 {
        return Err(bad_request("timestamp_iso must be a valid calendar date/time (1970..=2100)"));
    }
    Ok(trimmed.to_string())
}

// Helper trait to keep handler signatures clean while enforcing auth before JSON errors.
trait IntoJsonResult<T> {
    fn into_result(self) -> Result<T, (StatusCode, String)>;
}

impl<T> IntoJsonResult<T> for Result<Json<T>, axum::extract::rejection::JsonRejection> {
    fn into_result(self) -> Result<T, (StatusCode, String)> {
        match self {
            Ok(Json(v)) => Ok(v),
            Err(e) => Err(bad_request(format!("invalid request payload: {}", e.body_text()))),
        }
    }
}

async fn run_viewer_json<Req, Resp, F>(
    state: &StudioState,
    headers: &HeaderMap,
    payload: Result<Json<Req>, axum::extract::rejection::JsonRejection>,
    f: F,
) -> ApiResult<Resp>
where
    Req: Send + 'static,
    Resp: Send + 'static,
    F: FnOnce(Req) -> Result<Resp, (StatusCode, String)> + Send + 'static,
{
    require_studio_role(state, headers, Role::Viewer)?;
    let req = payload.into_result()?;
    tokio::task::spawn_blocking(move || f(req))
        .await
        .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "internal computation error".to_string()))?
        .map(Json)
}

// ============================================================================
// #133 Complete IFC4 / IFC4X3 STEP Physical File (SPF) Skeleton Authoring
// ============================================================================

fn default_schema() -> String {
    "IFC4".to_string()
}

fn default_file_name() -> String {
    "model.ifc".to_string()
}

fn default_given_name() -> String {
    "Engineer".to_string()
}

fn default_family_name() -> String {
    "RevCraft".to_string()
}

fn default_org() -> String {
    "RevCraft Studio".to_string()
}

fn default_app_name() -> String {
    "RevCraft Studio".to_string()
}

fn default_app_version() -> String {
    "0.1.0".to_string()
}

fn default_app_id() -> String {
    "REVCRAFT".to_string()
}

fn default_timestamp_iso() -> String {
    "2026-01-01T00:00:00".to_string()
}

fn default_creation_unix() -> i64 {
    1_767_225_600
}

fn default_length_unit() -> String {
    "metre".to_string()
}

fn default_true() -> bool {
    true
}

fn default_site_name() -> String {
    "Default Site".to_string()
}

fn default_building_name() -> String {
    "Default Building".to_string()
}

fn default_storey_name() -> String {
    "Ground Floor".to_string()
}

fn default_base_step_id_1() -> u32 {
    1
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct GenerateIfcFileSkeletonRequest {
    #[serde(default = "default_schema")]
    pub schema: String,
    pub project_name: String,
    #[serde(default)]
    pub project_description: Option<String>,
    #[serde(default = "default_file_name")]
    pub file_name: String,
    #[serde(default = "default_given_name")]
    pub author_given_name: String,
    #[serde(default = "default_family_name")]
    pub author_family_name: String,
    #[serde(default = "default_org")]
    pub organization: String,
    #[serde(default = "default_app_name")]
    pub application_name: String,
    #[serde(default = "default_app_version")]
    pub application_version: String,
    #[serde(default = "default_app_id")]
    pub application_id: String,
    #[serde(default = "default_timestamp_iso")]
    pub timestamp_iso: String,
    #[serde(default = "default_creation_unix")]
    pub creation_timestamp_unix: i64,
    #[serde(default = "default_length_unit")]
    pub length_unit: String,
    #[serde(default = "default_true")]
    pub include_default_spatial_tree: bool,
    #[serde(default = "default_site_name")]
    pub site_name: String,
    #[serde(default = "default_building_name")]
    pub building_name: String,
    #[serde(default = "default_storey_name")]
    pub storey_name: String,
    #[serde(default)]
    pub storey_elevation: f64,
    #[serde(default = "default_base_step_id_1")]
    pub base_step_id: u32,
}

#[derive(Debug, Serialize)]
pub(crate) struct GenerateIfcFileSkeletonResponse {
    pub schema: String,
    pub length_unit: String,
    pub entity_count: usize,
    pub owner_history_step_id: u32,
    pub unit_assignment_step_id: u32,
    pub model_context_step_id: u32,
    pub body_subcontext_step_id: u32,
    pub project_step_id: u32,
    pub site_step_id: Option<u32>,
    pub building_step_id: Option<u32>,
    pub storey_step_id: Option<u32>,
    pub next_step_id: u32,
    pub step_file: String,
}

pub(crate) fn generate_ifc_file_skeleton_inner(
    req: GenerateIfcFileSkeletonRequest,
) -> Result<GenerateIfcFileSkeletonResponse, (StatusCode, String)> {
    let schema = normalize_ifc_schema(&req.schema)?;
    let project_name = validate_label("project_name", &req.project_name, MAX_LABEL_LEN, false)?;
    let project_desc = match req.project_description.as_deref() {
        Some(d) => Some(validate_label("project_description", d, MAX_DESC_LEN, true)?),
        None => None,
    };
    let file_name = validate_label("file_name", &req.file_name, MAX_LABEL_LEN, false)?;
    let given_name = validate_label("author_given_name", &req.author_given_name, MAX_LABEL_LEN, false)?;
    let family_name = validate_label("author_family_name", &req.author_family_name, MAX_LABEL_LEN, false)?;
    let organization = validate_label("organization", &req.organization, MAX_LABEL_LEN, false)?;
    let app_name = validate_label("application_name", &req.application_name, MAX_LABEL_LEN, false)?;
    let app_version = validate_label("application_version", &req.application_version, 32, false)?;
    let app_id = validate_label("application_id", &req.application_id, 32, false)?;
    let timestamp_iso = validate_timestamp_iso(&req.timestamp_iso)?;
    if !(0..=4_102_444_800).contains(&req.creation_timestamp_unix) {
        return Err(bad_request("creation_timestamp_unix must be within [0, 4102444800]"));
    }
    let unit_tok = validate_enum_token("length_unit", &req.length_unit, 32)?;
    let (length_unit_norm, length_prefix) = match unit_tok.to_ascii_lowercase().as_str() {
        "metre" | "meter" | "m" => ("metre", "$"),
        "millimetre" | "millimeter" | "mm" => ("millimetre", ".MILLI."),
        _ => return Err(bad_request("length_unit must be one of: metre, millimetre")),
    };
    let site_name = validate_label("site_name", &req.site_name, MAX_LABEL_LEN, false)?;
    let building_name = validate_label("building_name", &req.building_name, MAX_LABEL_LEN, false)?;
    let storey_name = validate_label("storey_name", &req.storey_name, MAX_LABEL_LEN, false)?;
    let storey_elev = check_finite_range("storey_elevation", req.storey_elevation, -1_000.0, 10_000.0)?;
    if req.base_step_id == 0 || req.base_step_id > u32::MAX - 100 {
        return Err(bad_request("base_step_id must be within [1, u32::MAX - 100]"));
    }

    let mut next_id = req.base_step_id;
    let mut alloc = || {
        let id = next_id;
        next_id += 1;
        id
    };

    let view_def = if schema == "IFC4" { "ViewDefinition [ReferenceView_V1.2]" } else { "ViewDefinition [Alignment-basedReferenceView]" };

    let mut step = String::with_capacity(2048);
    let _ = writeln!(step, "ISO-10303-21;");
    let _ = writeln!(step, "HEADER;");
    let _ = writeln!(step, "FILE_DESCRIPTION(('{view_def}'),'2;1');");
    let _ = writeln!(
        step,
        "FILE_NAME('{}','{}',('{} {}'),('{}'),'{}','{}','');",
        escape_step_string(&file_name),
        timestamp_iso,
        escape_step_string(&given_name),
        escape_step_string(&family_name),
        escape_step_string(&organization),
        escape_step_string(&app_name),
        escape_step_string(&app_name),
    );
    let _ = writeln!(step, "FILE_SCHEMA(('{schema}'));");
    let _ = writeln!(step, "ENDSEC;");
    let _ = writeln!(step, "DATA;");

    // Ownership chain (#1..#5)
    let id_person = alloc();
    let id_org = alloc();
    let id_person_org = alloc();
    let id_app = alloc();
    let id_owner_hist = alloc();
    let _ =
        writeln!(step, "#{id_person}=IFCPERSON($,'{}','{}',$,$,$,$,$);", escape_step_string(&family_name), escape_step_string(&given_name));
    let _ = writeln!(step, "#{id_org}=IFCORGANIZATION($,'{}',$,$,$);", escape_step_string(&organization));
    let _ = writeln!(step, "#{id_person_org}=IFCPERSONANDORGANIZATION(#{id_person},#{id_org},$);");
    let _ = writeln!(
        step,
        "#{id_app}=IFCAPPLICATION(#{id_org},'{}','{}','{}');",
        escape_step_string(&app_version),
        escape_step_string(&app_name),
        escape_step_string(&app_id)
    );
    let _ = writeln!(step, "#{id_owner_hist}=IFCOWNERHISTORY(#{id_person_org},#{id_app},$,.ADDED.,$,$,$,{});", req.creation_timestamp_unix);

    // SI Units (#6..#10)
    let id_u_len = alloc();
    let id_u_area = alloc();
    let id_u_vol = alloc();
    let id_u_ang = alloc();
    let id_units = alloc();
    let _ = writeln!(step, "#{id_u_len}=IFCSIUNIT(*,.LENGTHUNIT.,{length_prefix},.METRE.);");
    let _ = writeln!(step, "#{id_u_area}=IFCSIUNIT(*,.AREAUNIT.,$,.SQUARE_METRE.);");
    let _ = writeln!(step, "#{id_u_vol}=IFCSIUNIT(*,.VOLUMEUNIT.,$,.CUBIC_METRE.);");
    let _ = writeln!(step, "#{id_u_ang}=IFCSIUNIT(*,.PLANEANGLEUNIT.,$,.RADIAN.);");
    let _ = writeln!(step, "#{id_units}=IFCUNITASSIGNMENT((#{id_u_len},#{id_u_area},#{id_u_vol},#{id_u_ang}));");

    // Geometric context + Body subcontext (#11..#14)
    let id_origin = alloc();
    let id_wcs = alloc();
    let id_ctx = alloc();
    let id_body_subctx = alloc();
    let _ = writeln!(step, "#{id_origin}=IFCCARTESIANPOINT((0.,0.,0.));");
    let _ = writeln!(step, "#{id_wcs}=IFCAXIS2PLACEMENT3D(#{id_origin},$,$);");
    let _ = writeln!(step, "#{id_ctx}=IFCGEOMETRICREPRESENTATIONCONTEXT($,'Model',3,1.E-05,#{id_wcs},$);");
    let _ = writeln!(step, "#{id_body_subctx}=IFCGEOMETRICREPRESENTATIONSUBCONTEXT('Body','Model',*,*,*,*,#{id_ctx},$,.MODEL_VIEW.,$);");

    // Root IfcProject (RepresentationContexts MUST reference parent context #id_ctx, never subcontext)
    let id_project = alloc();
    let gid_proj = deterministic_ifc_guid(&format!("p44:project:{schema}:{project_name}:{id_project}"));
    let _ = writeln!(
        step,
        "#{id_project}=IFCPROJECT('{gid_proj}',#{id_owner_hist},'{}',{},$,$,$,(#{id_ctx}),#{id_units});",
        escape_step_string(&project_name),
        opt_step_str(project_desc.as_deref())
    );

    let (site_step_id, building_step_id, storey_step_id) = if req.include_default_spatial_tree {
        let id_pl_site = alloc();
        let id_site = alloc();
        let id_pl_bldg = alloc();
        let id_bldg = alloc();
        let id_pl_storey = alloc();
        let id_storey = alloc();
        let id_agg_ps = alloc();
        let id_agg_sb = alloc();
        let id_agg_bs = alloc();

        let gid_site = deterministic_ifc_guid(&format!("p44:site:{site_name}:{id_site}"));
        let gid_bldg = deterministic_ifc_guid(&format!("p44:bldg:{building_name}:{id_bldg}"));
        let gid_storey = deterministic_ifc_guid(&format!("p44:storey:{storey_name}:{id_storey}"));
        let gid_agg_ps = deterministic_ifc_guid(&format!("p44:agg:{id_project}:{id_site}"));
        let gid_agg_sb = deterministic_ifc_guid(&format!("p44:agg:{id_site}:{id_bldg}"));
        let gid_agg_bs = deterministic_ifc_guid(&format!("p44:agg:{id_bldg}:{id_storey}"));

        let _ = writeln!(step, "#{id_pl_site}=IFCLOCALPLACEMENT($,#{id_wcs});");
        let _ = writeln!(
            step,
            "#{id_site}=IFCSITE('{gid_site}',#{id_owner_hist},'{}',$,$,#{id_pl_site},$,$,.ELEMENT.,$,$,$,$,$);",
            escape_step_string(&site_name)
        );
        let _ = writeln!(step, "#{id_pl_bldg}=IFCLOCALPLACEMENT(#{id_pl_site},#{id_wcs});");
        let _ = writeln!(
            step,
            "#{id_bldg}=IFCBUILDING('{gid_bldg}',#{id_owner_hist},'{}',$,$,#{id_pl_bldg},$,$,.ELEMENT.,$,$,$);",
            escape_step_string(&building_name)
        );
        let _ = writeln!(step, "#{id_pl_storey}=IFCLOCALPLACEMENT(#{id_pl_bldg},#{id_wcs});");
        let _ = writeln!(
            step,
            "#{id_storey}=IFCBUILDINGSTOREY('{gid_storey}',#{id_owner_hist},'{}',$,$,#{id_pl_storey},$,$,.ELEMENT.,{});",
            escape_step_string(&storey_name),
            fmt_step_f64(storey_elev)
        );
        let _ = writeln!(step, "#{id_agg_ps}=IFCRELAGGREGATES('{gid_agg_ps}',#{id_owner_hist},$,$,#{id_project},(#{id_site}));");
        let _ = writeln!(step, "#{id_agg_sb}=IFCRELAGGREGATES('{gid_agg_sb}',#{id_owner_hist},$,$,#{id_site},(#{id_bldg}));");
        let _ = writeln!(step, "#{id_agg_bs}=IFCRELAGGREGATES('{gid_agg_bs}',#{id_owner_hist},$,$,#{id_bldg},(#{id_storey}));");
        (Some(id_site), Some(id_bldg), Some(id_storey))
    } else {
        (None, None, None)
    };

    let _ = writeln!(step, "ENDSEC;");
    let _ = writeln!(step, "END-ISO-10303-21;");

    let entity_count = (next_id - req.base_step_id) as usize;
    Ok(GenerateIfcFileSkeletonResponse {
        schema: schema.to_string(),
        length_unit: length_unit_norm.to_string(),
        entity_count,
        owner_history_step_id: id_owner_hist,
        unit_assignment_step_id: id_units,
        model_context_step_id: id_ctx,
        body_subcontext_step_id: id_body_subctx,
        project_step_id: id_project,
        site_step_id,
        building_step_id,
        storey_step_id,
        next_step_id: next_id,
        step_file: step,
    })
}

pub(crate) async fn handle_studio_ifc_file_skeleton(
    State(state): State<StudioState>,
    headers: HeaderMap,
    payload: Result<Json<GenerateIfcFileSkeletonRequest>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<GenerateIfcFileSkeletonResponse> {
    run_viewer_json(&state, &headers, payload, generate_ifc_file_skeleton_inner).await
}

// ============================================================================
// #134 IFC4 / IFC4X3 Building Element + Matching Type Object Generator
// ============================================================================

fn default_base_step_id_100() -> u32 {
    100
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct GenerateIfcBuildingElementRequest {
    #[serde(default = "default_schema")]
    pub schema: String,
    pub element_class: String,
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub object_type: Option<String>,
    #[serde(default)]
    pub tag: Option<String>,
    #[serde(default)]
    pub predefined_type: Option<String>,
    #[serde(default)]
    pub overall_height_m: Option<f64>,
    #[serde(default)]
    pub overall_width_m: Option<f64>,
    #[serde(default)]
    pub operation_type: Option<String>,
    #[serde(default)]
    pub user_defined_operation_type: Option<String>,
    #[serde(default)]
    pub partitioning_type: Option<String>,
    #[serde(default)]
    pub user_defined_partitioning_type: Option<String>,
    #[serde(default)]
    pub parameter_takes_precedence: Option<bool>,
    #[serde(default)]
    pub create_type_object: bool,
    #[serde(default)]
    pub type_name: Option<String>,
    #[serde(default)]
    pub owner_history_step_ref: Option<u32>,
    #[serde(default)]
    pub placement_step_ref: Option<u32>,
    #[serde(default)]
    pub representation_step_ref: Option<u32>,
    #[serde(default)]
    pub storey_step_ref: Option<u32>,
    #[serde(default = "default_base_step_id_100")]
    pub base_step_id: u32,
}

#[derive(Debug, Serialize)]
pub(crate) struct GenerateIfcBuildingElementResponse {
    pub schema: String,
    pub entity_type: String,
    pub element_step_id: u32,
    pub global_id: String,
    pub predefined_type: String,
    pub type_entity_type: Option<String>,
    pub type_step_id: Option<u32>,
    pub type_rel_step_id: Option<u32>,
    pub containment_rel_step_id: Option<u32>,
    pub next_step_id: u32,
    pub step_fragment: String,
}

struct ElementSpec {
    entity_upper: &'static str,
    type_upper: &'static str,
    predefined_enum: &'static [&'static str],
    is_door: bool,
    is_window: bool,
}

const WALL_ENUM: &[&str] = &[
    "ELEMENTEDWALL",
    "MOVABLE",
    "PARAPET",
    "PARTITIONING",
    "PLUMBINGWALL",
    "POLYGONAL",
    "RETAININGWALL",
    "SHEAR",
    "SOLIDWALL",
    "STANDARD",
    "WAVEWALL",
    "USERDEFINED",
    "NOTDEFINED",
];
const SLAB_ENUM: &[&str] =
    &["APPROACH_SLAB", "BASESLAB", "FLOOR", "LANDING", "PAVING", "ROOF", "SIDEWALK", "TRACKSLAB", "WEARING", "USERDEFINED", "NOTDEFINED"];
const BEAM_ENUM: &[&str] = &[
    "BEAM",
    "CORNICE",
    "DIAPHRAGM",
    "EDGEBEAM",
    "GIRDER_SEGMENT",
    "HATSTONE",
    "HOLLOWCORE",
    "JOIST",
    "LINTEL",
    "PIERCAP",
    "SPANDREL",
    "T_BEAM",
    "USERDEFINED",
    "NOTDEFINED",
];
const COLUMN_ENUM: &[&str] = &["COLUMN", "PIERSTEM", "PIERSTEM_SEGMENT", "PILASTER", "STANDCOLUMN", "USERDEFINED", "NOTDEFINED"];
const MEMBER_ENUM: &[&str] = &[
    "ARCH_SEGMENT",
    "BRACE",
    "CHORD",
    "COLLAR",
    "MEMBER",
    "MULLION",
    "PLATE",
    "POST",
    "PURLIN",
    "RAFTER",
    "STAY_CABLE",
    "STIFFENING_RIB",
    "STRINGER",
    "STRUCTURALCABLE",
    "STRUT",
    "STUD",
    "SUSPENDER",
    "SUSPENSION_CABLE",
    "TIEBAR",
    "USERDEFINED",
    "NOTDEFINED",
];
const PLATE_ENUM: &[&str] = &[
    "BASE_PLATE",
    "COVER_PLATE",
    "CURTAIN_PANEL",
    "FLANGE_PLATE",
    "GUSSET_PLATE",
    "SHEET",
    "SPLICE_PLATE",
    "STIFFENER_PLATE",
    "WEB_PLATE",
    "USERDEFINED",
    "NOTDEFINED",
];
const DOOR_ENUM: &[&str] = &["BOOM_BARRIER", "DOOR", "GATE", "TRAPDOOR", "TURNSTILE", "USERDEFINED", "NOTDEFINED"];
const DOOR_OP_ENUM: &[&str] = &[
    "DOUBLE_DOOR_DOUBLE_SWING",
    "DOUBLE_DOOR_FOLDING",
    "DOUBLE_DOOR_LIFTING_VERTICAL",
    "DOUBLE_DOOR_SINGLE_SWING",
    "DOUBLE_DOOR_SINGLE_SWING_OPPOSITE_LEFT",
    "DOUBLE_DOOR_SINGLE_SWING_OPPOSITE_RIGHT",
    "DOUBLE_DOOR_SLIDING",
    "DOUBLE_SWING_LEFT",
    "DOUBLE_SWING_RIGHT",
    "FOLDING_TO_LEFT",
    "FOLDING_TO_RIGHT",
    "LIFTING_HORIZONTAL",
    "LIFTING_VERTICAL_LEFT",
    "LIFTING_VERTICAL_RIGHT",
    "REVOLVING",
    "REVOLVING_VERTICAL",
    "ROLLINGUP",
    "SINGLE_SWING_LEFT",
    "SINGLE_SWING_RIGHT",
    "SLIDING_TO_LEFT",
    "SLIDING_TO_RIGHT",
    "SWING_FIXED_LEFT",
    "SWING_FIXED_RIGHT",
    "USERDEFINED",
    "NOTDEFINED",
];
const WINDOW_ENUM: &[&str] = &["LIGHTDOME", "SKYLIGHT", "WINDOW", "USERDEFINED", "NOTDEFINED"];
const WINDOW_PART_ENUM: &[&str] = &[
    "DOUBLE_PANEL_HORIZONTAL",
    "DOUBLE_PANEL_VERTICAL",
    "SINGLE_PANEL",
    "TRIPLE_PANEL_BOTTOM",
    "TRIPLE_PANEL_HORIZONTAL",
    "TRIPLE_PANEL_LEFT",
    "TRIPLE_PANEL_RIGHT",
    "TRIPLE_PANEL_TOP",
    "TRIPLE_PANEL_VERTICAL",
    "USERDEFINED",
    "NOTDEFINED",
];
const ROOF_ENUM: &[&str] = &[
    "BARREL_ROOF",
    "BUTTERFLY_ROOF",
    "DOME_ROOF",
    "FLAT_ROOF",
    "FREEFORM",
    "GABLE_ROOF",
    "GAMBREL_ROOF",
    "HIPPED_GABLE_ROOF",
    "HIP_ROOF",
    "MANSARD_ROOF",
    "PAVILION_ROOF",
    "RAINBOW_ROOF",
    "SHED_ROOF",
    "USERDEFINED",
    "NOTDEFINED",
];
const COVERING_ENUM: &[&str] = &[
    "CEILING",
    "CLADDING",
    "COPING",
    "FLOORING",
    "INSULATION",
    "MEMBRANE",
    "MOLDING",
    "ROOFING",
    "SKIRTINGBOARD",
    "SLEEVING",
    "TOPPING",
    "WRAPPING",
    "USERDEFINED",
    "NOTDEFINED",
];
const STAIR_ENUM: &[&str] = &[
    "CURVED_RUN_STAIR",
    "DOUBLE_RETURN_STAIR",
    "HALF_TURN_STAIR",
    "HALF_WINDING_STAIR",
    "LADDER",
    "QUARTER_TURN_STAIR",
    "QUARTER_WINDING_STAIR",
    "SPIRAL_STAIR",
    "STRAIGHT_RUN_STAIR",
    "THREE_QUARTER_TURN_STAIR",
    "THREE_QUARTER_WINDING_STAIR",
    "TWO_CURVED_RUN_STAIR",
    "TWO_QUARTER_TURN_STAIR",
    "TWO_QUARTER_WINDING_STAIR",
    "TWO_STRAIGHT_RUN_STAIR",
    "USERDEFINED",
    "NOTDEFINED",
];
const RAILING_ENUM: &[&str] = &["BALUSTRADE", "FENCE", "GUARDRAIL", "HANDRAIL", "USERDEFINED", "NOTDEFINED"];
const FOOTING_ENUM: &[&str] =
    &["CAISSON_FOUNDATION", "FOOTING_BEAM", "PAD_FOOTING", "PILE_CAP", "STRIP_FOOTING", "USERDEFINED", "NOTDEFINED"];
const PROXY_ENUM: &[&str] = &["COMPLEX", "ELEMENT", "PARTIAL", "PROVISIONFORSPACE", "PROVISIONFORVOID", "USERDEFINED", "NOTDEFINED"];

fn lookup_element_spec(raw: &str) -> Result<ElementSpec, (StatusCode, String)> {
    let tok = validate_enum_token("element_class", raw, 40)?;
    match tok.to_ascii_uppercase().as_str() {
        "IFCWALL" | "WALL" => Ok(ElementSpec {
            entity_upper: "IFCWALL",
            type_upper: "IFCWALLTYPE",
            predefined_enum: WALL_ENUM,
            is_door: false,
            is_window: false,
        }),
        "IFCSLAB" | "SLAB" => Ok(ElementSpec {
            entity_upper: "IFCSLAB",
            type_upper: "IFCSLABTYPE",
            predefined_enum: SLAB_ENUM,
            is_door: false,
            is_window: false,
        }),
        "IFCBEAM" | "BEAM" => Ok(ElementSpec {
            entity_upper: "IFCBEAM",
            type_upper: "IFCBEAMTYPE",
            predefined_enum: BEAM_ENUM,
            is_door: false,
            is_window: false,
        }),
        "IFCCOLUMN" | "COLUMN" => Ok(ElementSpec {
            entity_upper: "IFCCOLUMN",
            type_upper: "IFCCOLUMNTYPE",
            predefined_enum: COLUMN_ENUM,
            is_door: false,
            is_window: false,
        }),
        "IFCMEMBER" | "MEMBER" => Ok(ElementSpec {
            entity_upper: "IFCMEMBER",
            type_upper: "IFCMEMBERTYPE",
            predefined_enum: MEMBER_ENUM,
            is_door: false,
            is_window: false,
        }),
        "IFCPLATE" | "PLATE" => Ok(ElementSpec {
            entity_upper: "IFCPLATE",
            type_upper: "IFCPLATETYPE",
            predefined_enum: PLATE_ENUM,
            is_door: false,
            is_window: false,
        }),
        "IFCDOOR" | "DOOR" => Ok(ElementSpec {
            entity_upper: "IFCDOOR",
            type_upper: "IFCDOORTYPE",
            predefined_enum: DOOR_ENUM,
            is_door: true,
            is_window: false,
        }),
        "IFCWINDOW" | "WINDOW" => Ok(ElementSpec {
            entity_upper: "IFCWINDOW",
            type_upper: "IFCWINDOWTYPE",
            predefined_enum: WINDOW_ENUM,
            is_door: false,
            is_window: true,
        }),
        "IFCROOF" | "ROOF" => Ok(ElementSpec {
            entity_upper: "IFCROOF",
            type_upper: "IFCROOFTYPE",
            predefined_enum: ROOF_ENUM,
            is_door: false,
            is_window: false,
        }),
        "IFCCOVERING" | "COVERING" => Ok(ElementSpec {
            entity_upper: "IFCCOVERING",
            type_upper: "IFCCOVERINGTYPE",
            predefined_enum: COVERING_ENUM,
            is_door: false,
            is_window: false,
        }),
        "IFCSTAIR" | "STAIR" => Ok(ElementSpec {
            entity_upper: "IFCSTAIR",
            type_upper: "IFCSTAIRTYPE",
            predefined_enum: STAIR_ENUM,
            is_door: false,
            is_window: false,
        }),
        "IFCRAILING" | "RAILING" => Ok(ElementSpec {
            entity_upper: "IFCRAILING",
            type_upper: "IFCRAILINGTYPE",
            predefined_enum: RAILING_ENUM,
            is_door: false,
            is_window: false,
        }),
        "IFCFOOTING" | "FOOTING" => Ok(ElementSpec {
            entity_upper: "IFCFOOTING",
            type_upper: "IFCFOOTINGTYPE",
            predefined_enum: FOOTING_ENUM,
            is_door: false,
            is_window: false,
        }),
        "IFCBUILDINGELEMENTPROXY" | "BUILDINGELEMENTPROXY" | "PROXY" => Ok(ElementSpec {
            entity_upper: "IFCBUILDINGELEMENTPROXY",
            type_upper: "IFCBUILDINGELEMENTPROXYTYPE",
            predefined_enum: PROXY_ENUM,
            is_door: false,
            is_window: false,
        }),
        _ => Err(bad_request(
            "element_class must be a supported IFC4/IFC4X3 building element (IfcWall, IfcSlab, IfcBeam, IfcColumn, IfcMember, IfcPlate, IfcDoor, IfcWindow, IfcRoof, IfcCovering, IfcStair, IfcRailing, IfcFooting, IfcBuildingElementProxy)",
        )),
    }
}

fn is_ifc4x3_only_predefined_type(entity_upper: &str, pt_upper: &str) -> bool {
    matches!(
        (entity_upper, pt_upper),
        ("IFCWALL", "RETAININGWALL" | "WAVEWALL")
            | ("IFCSLAB", "APPROACH_SLAB" | "PAVING" | "SIDEWALK" | "TRACKSLAB" | "WEARING")
            | ("IFCBEAM", "CORNICE" | "DIAPHRAGM" | "EDGEBEAM" | "GIRDER_SEGMENT" | "HATSTONE" | "PIERCAP")
            | ("IFCCOLUMN", "PIERSTEM" | "PIERSTEM_SEGMENT" | "STANDCOLUMN")
            | (
                "IFCMEMBER",
                "ARCH_SEGMENT" | "STAY_CABLE" | "STIFFENING_RIB" | "STRUCTURALCABLE" | "SUSPENDER" | "SUSPENSION_CABLE" | "TIEBAR"
            )
            | (
                "IFCPLATE",
                "BASE_PLATE" | "COVER_PLATE" | "FLANGE_PLATE" | "GUSSET_PLATE" | "SPLICE_PLATE" | "STIFFENER_PLATE" | "WEB_PLATE"
            )
            | ("IFCDOOR", "BOOM_BARRIER" | "TURNSTILE")
            | ("IFCCOVERING", "TOPPING")
            | ("IFCSTAIR", "LADDER")
            | ("IFCRAILING", "FENCE")
    )
}

pub(crate) fn generate_ifc_building_element_inner(
    req: GenerateIfcBuildingElementRequest,
) -> Result<GenerateIfcBuildingElementResponse, (StatusCode, String)> {
    let schema = normalize_ifc_schema(&req.schema)?;
    let spec = lookup_element_spec(&req.element_class)?;
    let name = validate_label("name", &req.name, MAX_LABEL_LEN, false)?;
    let desc = match req.description.as_deref() {
        Some(d) => Some(validate_label("description", d, MAX_DESC_LEN, true)?),
        None => None,
    };
    let object_type = match req.object_type.as_deref() {
        Some(ot) => Some(validate_label("object_type", ot, MAX_LABEL_LEN, false)?),
        None => None,
    };
    let tag = match req.tag.as_deref() {
        Some(t) => Some(validate_label("tag", t, MAX_LABEL_LEN, false)?),
        None => None,
    };
    let predefined_type = match req.predefined_type.as_deref() {
        Some(pt) => {
            let up = validate_enum_token("predefined_type", pt, 48)?.to_ascii_uppercase();
            if !spec.predefined_enum.contains(&up.as_str()) {
                return Err(bad_request(format!("invalid predefined_type for {}", spec.entity_upper)));
            }
            if schema == "IFC4" && is_ifc4x3_only_predefined_type(spec.entity_upper, &up) {
                return Err(bad_request(format!("predefined_type for {} requires IFC4X3 or IFC4X3_ADD2 schema", spec.entity_upper)));
            }
            up
        }
        None => "NOTDEFINED".to_string(),
    };
    // Enforce IFC WHERE rule CorrectPredefinedType
    if predefined_type == "USERDEFINED" && object_type.is_none() {
        return Err(bad_request("CorrectPredefinedType violation: object_type is required when predefined_type is USERDEFINED"));
    }

    // Door / Window specific attributes
    if !spec.is_door && (req.operation_type.is_some() || req.user_defined_operation_type.is_some()) {
        return Err(bad_request("operation_type and user_defined_operation_type are only valid for IfcDoor"));
    }
    if !spec.is_window && (req.partitioning_type.is_some() || req.user_defined_partitioning_type.is_some()) {
        return Err(bad_request("partitioning_type and user_defined_partitioning_type are only valid for IfcWindow"));
    }
    if !spec.is_door
        && !spec.is_window
        && (req.overall_height_m.is_some() || req.overall_width_m.is_some() || req.parameter_takes_precedence.is_some())
    {
        return Err(bad_request(
            "overall_height_m, overall_width_m, and parameter_takes_precedence are only valid for IfcDoor or IfcWindow",
        ));
    }

    let overall_h = match req.overall_height_m {
        Some(h) => Some(check_finite_range("overall_height_m", h, 0.01, 100.0)?),
        None => None,
    };
    let overall_w = match req.overall_width_m {
        Some(w) => Some(check_finite_range("overall_width_m", w, 0.01, 100.0)?),
        None => None,
    };
    let operation_type = match req.operation_type.as_deref() {
        Some(op) => {
            let up = validate_enum_token("operation_type", op, 64)?.to_ascii_uppercase();
            if !DOOR_OP_ENUM.contains(&up.as_str()) {
                return Err(bad_request("invalid operation_type for IfcDoor"));
            }
            up
        }
        None => "NOTDEFINED".to_string(),
    };
    let user_op = match req.user_defined_operation_type.as_deref() {
        Some(u) => Some(validate_label("user_defined_operation_type", u, MAX_LABEL_LEN, false)?),
        None => None,
    };
    if spec.is_door && operation_type == "USERDEFINED" && user_op.is_none() {
        return Err(bad_request("user_defined_operation_type is required when operation_type is USERDEFINED"));
    }
    if spec.is_door && operation_type != "USERDEFINED" && user_op.is_some() {
        return Err(bad_request("user_defined_operation_type may only be provided when operation_type is USERDEFINED"));
    }
    let partitioning_type = match req.partitioning_type.as_deref() {
        Some(pt) => {
            let up = validate_enum_token("partitioning_type", pt, 64)?.to_ascii_uppercase();
            if !WINDOW_PART_ENUM.contains(&up.as_str()) {
                return Err(bad_request("invalid partitioning_type for IfcWindow"));
            }
            up
        }
        None => "NOTDEFINED".to_string(),
    };
    let user_part = match req.user_defined_partitioning_type.as_deref() {
        Some(u) => Some(validate_label("user_defined_partitioning_type", u, MAX_LABEL_LEN, false)?),
        None => None,
    };
    if spec.is_window && partitioning_type == "USERDEFINED" && user_part.is_none() {
        return Err(bad_request("user_defined_partitioning_type is required when partitioning_type is USERDEFINED"));
    }
    if spec.is_window && partitioning_type != "USERDEFINED" && user_part.is_some() {
        return Err(bad_request("user_defined_partitioning_type may only be provided when partitioning_type is USERDEFINED"));
    }

    let owner_ref = validate_step_ref_opt("owner_history_step_ref", req.owner_history_step_ref)?;
    let place_ref = validate_step_ref_opt("placement_step_ref", req.placement_step_ref)?;
    let repr_ref = validate_step_ref_opt("representation_step_ref", req.representation_step_ref)?;
    let storey_ref = validate_step_ref_opt("storey_step_ref", req.storey_step_ref)?;

    if req.base_step_id == 0 || req.base_step_id > u32::MAX - 20 {
        return Err(bad_request("base_step_id must be within [1, u32::MAX - 20]"));
    }

    let expected_count: u32 = 1 + if req.create_type_object { 2 } else { 0 } + if storey_ref.is_some() { 1 } else { 0 };
    let end_id = req.base_step_id + expected_count - 1;
    for (label, ext_ref) in [
        ("owner_history_step_ref", owner_ref),
        ("placement_step_ref", place_ref),
        ("representation_step_ref", repr_ref),
        ("storey_step_ref", storey_ref),
    ] {
        if let Some(id) = ext_ref
            && id >= req.base_step_id
            && id <= end_id
        {
            return Err(bad_request(format!("{label} (#{id}) collides with generated step IDs #{}..=#{end_id}", req.base_step_id)));
        }
    }

    let type_name_val = if req.create_type_object {
        match req.type_name.as_deref() {
            Some(tn) => Some(validate_label("type_name", tn, MAX_LABEL_LEN, false)?),
            None => Some(validate_label("type_name", &format!("{name} Type"), MAX_LABEL_LEN, false)?),
        }
    } else {
        None
    };

    let mut next_id = req.base_step_id;
    let mut alloc = || {
        let id = next_id;
        next_id += 1;
        id
    };

    let elem_id = alloc();
    let elem_gid = deterministic_ifc_guid(&format!("p44:elem:{}:{name}:{elem_id}", spec.entity_upper));
    let mut step = String::with_capacity(512);

    if spec.is_door {
        // IfcDoor: 13 positional attributes in IFC4 / IFC4X3
        let h_str = overall_h.map(fmt_step_f64).unwrap_or_else(|| "$".to_string());
        let w_str = overall_w.map(fmt_step_f64).unwrap_or_else(|| "$".to_string());
        let _ = writeln!(
            step,
            "#{elem_id}=IFCDOOR('{elem_gid}',{},'{}',{},{},{},{},{},{h_str},{w_str},.{predefined_type}.,.{operation_type}.,{});",
            opt_step_ref(owner_ref),
            escape_step_string(&name),
            opt_step_str(desc.as_deref()),
            opt_step_str(object_type.as_deref()),
            opt_step_ref(place_ref),
            opt_step_ref(repr_ref),
            opt_step_str(tag.as_deref()),
            opt_step_str(user_op.as_deref()),
        );
    } else if spec.is_window {
        // IfcWindow: 13 positional attributes in IFC4 / IFC4X3
        let h_str = overall_h.map(fmt_step_f64).unwrap_or_else(|| "$".to_string());
        let w_str = overall_w.map(fmt_step_f64).unwrap_or_else(|| "$".to_string());
        let _ = writeln!(
            step,
            "#{elem_id}=IFCWINDOW('{elem_gid}',{},'{}',{},{},{},{},{},{h_str},{w_str},.{predefined_type}.,.{partitioning_type}.,{});",
            opt_step_ref(owner_ref),
            escape_step_string(&name),
            opt_step_str(desc.as_deref()),
            opt_step_str(object_type.as_deref()),
            opt_step_ref(place_ref),
            opt_step_ref(repr_ref),
            opt_step_str(tag.as_deref()),
            opt_step_str(user_part.as_deref()),
        );
    } else {
        // Standard IfcBuiltElement concrete subtypes: 9 positional attributes
        let _ = writeln!(
            step,
            "#{elem_id}={}('{elem_gid}',{},'{}',{},{},{},{},{},.{predefined_type}.);",
            spec.entity_upper,
            opt_step_ref(owner_ref),
            escape_step_string(&name),
            opt_step_str(desc.as_deref()),
            opt_step_str(object_type.as_deref()),
            opt_step_ref(place_ref),
            opt_step_ref(repr_ref),
            opt_step_str(tag.as_deref()),
        );
    }

    let (type_entity_type, type_step_id, type_rel_step_id) = if let Some(tn) = type_name_val {
        let tid = alloc();
        let rel_id = alloc();
        let tgid = deterministic_ifc_guid(&format!("p44:type:{}:{tn}:{tid}", spec.type_upper));
        let rgid = deterministic_ifc_guid(&format!("p44:reltype:{elem_id}:{tid}:{rel_id}"));
        let elem_type_str = opt_step_str(object_type.as_deref());
        let ptp_flag = if req.parameter_takes_precedence.unwrap_or(false) { ".T." } else { ".F." };
        if spec.is_door {
            // IfcDoorType: 13 attrs (GlobalId, OwnerHistory, Name, Description, ApplicableOccurrence,
            // HasPropertySets, RepresentationMaps, Tag, ElementType, PredefinedType, OperationType,
            // ParameterTakesPrecedence, UserDefinedOperationType)
            let _ = writeln!(
                step,
                "#{tid}=IFCDOORTYPE('{tgid}',{},'{}',$,$,$,$,$,{elem_type_str},.{predefined_type}.,.{operation_type}.,{ptp_flag},{});",
                opt_step_ref(owner_ref),
                escape_step_string(&tn),
                opt_step_str(user_op.as_deref()),
            );
        } else if spec.is_window {
            // IfcWindowType: 13 attrs
            let _ = writeln!(
                step,
                "#{tid}=IFCWINDOWTYPE('{tgid}',{},'{}',$,$,$,$,$,{elem_type_str},.{predefined_type}.,.{partitioning_type}.,{ptp_flag},{});",
                opt_step_ref(owner_ref),
                escape_step_string(&tn),
                opt_step_str(user_part.as_deref()),
            );
        } else {
            // Standard Ifc*Type: 10 attrs (GlobalId, OwnerHistory, Name, Description, ApplicableOccurrence,
            // HasPropertySets, RepresentationMaps, Tag, ElementType, PredefinedType)
            let _ = writeln!(
                step,
                "#{tid}={}('{tgid}',{},'{}',$,$,$,$,$,{elem_type_str},.{predefined_type}.);",
                spec.type_upper,
                opt_step_ref(owner_ref),
                escape_step_string(&tn),
            );
        }
        // IfcRelDefinesByType: attr 5 = RelatedObjects, attr 6 = RelatingType
        let _ = writeln!(step, "#{rel_id}=IFCRELDEFINESBYTYPE('{rgid}',{},$,$,(#{elem_id}),#{tid});", opt_step_ref(owner_ref));
        (Some(spec.type_upper.to_string()), Some(tid), Some(rel_id))
    } else {
        (None, None, None)
    };

    let containment_rel_step_id = if let Some(sref) = storey_ref {
        let cid = alloc();
        let cgid = deterministic_ifc_guid(&format!("p44:contain:{elem_id}:{sref}:{cid}"));
        // IfcRelContainedInSpatialStructure: attr 5 = RelatedElements, attr 6 = RelatingStructure
        let _ = writeln!(step, "#{cid}=IFCRELCONTAINEDINSPATIALSTRUCTURE('{cgid}',{},$,$,(#{elem_id}),#{sref});", opt_step_ref(owner_ref));
        Some(cid)
    } else {
        None
    };

    Ok(GenerateIfcBuildingElementResponse {
        schema: schema.to_string(),
        entity_type: spec.entity_upper.to_string(),
        element_step_id: elem_id,
        global_id: elem_gid,
        predefined_type,
        type_entity_type,
        type_step_id,
        type_rel_step_id,
        containment_rel_step_id,
        next_step_id: next_id,
        step_fragment: step,
    })
}

pub(crate) async fn handle_studio_ifc_building_element(
    State(state): State<StudioState>,
    headers: HeaderMap,
    payload: Result<Json<GenerateIfcBuildingElementRequest>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<GenerateIfcBuildingElementResponse> {
    run_viewer_json(&state, &headers, payload, generate_ifc_building_element_inner).await
}

// ============================================================================
// #135 IFC4 / IFC4X3 Objectified Relationship Builder
// ============================================================================

fn default_base_step_id_500() -> u32 {
    500
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct BuildIfcRelationshipRequest {
    pub relationship_kind: String,
    pub relating_step_ref: u32,
    pub related_step_refs: Vec<u32>,
    #[serde(default)]
    pub related_objects_type: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub owner_history_step_ref: Option<u32>,
    #[serde(default = "default_base_step_id_500")]
    pub base_step_id: u32,
}

#[derive(Debug, Serialize)]
pub(crate) struct BuildIfcRelationshipResponse {
    pub relationship_kind: String,
    pub entity_type: String,
    pub relationship_step_id: u32,
    pub global_id: String,
    pub relating_step_ref: u32,
    pub related_step_refs: Vec<u32>,
    pub next_step_id: u32,
    pub step_fragment: String,
}

const OBJECT_TYPE_ENUM: &[&str] = &["PRODUCT", "PROCESS", "CONTROL", "RESOURCE", "ACTOR", "GROUP", "PROJECT", "NOTDEFINED"];

pub(crate) fn build_ifc_relationship_inner(req: BuildIfcRelationshipRequest) -> Result<BuildIfcRelationshipResponse, (StatusCode, String)> {
    let kind_tok = validate_enum_token("relationship_kind", &req.relationship_kind, 40)?.to_ascii_lowercase();
    let entity_type = match kind_tok.as_str() {
        "defines_by_type" => "IFCRELDEFINESBYTYPE",
        "defines_by_properties" => "IFCRELDEFINESBYPROPERTIES",
        "associates_material" => "IFCRELASSOCIATESMATERIAL",
        "associates_classification" => "IFCRELASSOCIATESCLASSIFICATION",
        "assigns_to_group" => "IFCRELASSIGNSTOGROUP",
        "aggregates" => "IFCRELAGGREGATES",
        "nests" => "IFCRELNESTS",
        "connects_elements" => "IFCRELCONNECTSELEMENTS",
        "declares" => "IFCRELDECLARES",
        _ => {
            return Err(bad_request(
                "relationship_kind must be one of: defines_by_type, defines_by_properties, associates_material, associates_classification, assigns_to_group, aggregates, nests, connects_elements, declares",
            ));
        }
    };

    if req.relating_step_ref == 0 {
        return Err(bad_request("relating_step_ref must be >= 1"));
    }
    if req.related_step_refs.is_empty() || req.related_step_refs.len() > MAX_RELATED_REFS {
        return Err(bad_request(format!("related_step_refs must contain between 1 and {MAX_RELATED_REFS} step IDs")));
    }
    if kind_tok == "connects_elements" && req.related_step_refs.len() != 1 {
        return Err(bad_request("connects_elements requires exactly 1 related_step_ref"));
    }
    let owner_ref = validate_step_ref_opt("owner_history_step_ref", req.owner_history_step_ref)?;
    if req.base_step_id == 0 || req.base_step_id > u32::MAX - 10 {
        return Err(bad_request("base_step_id must be within [1, u32::MAX - 10]"));
    }
    if req.base_step_id == req.relating_step_ref || Some(req.base_step_id) == owner_ref {
        return Err(bad_request("base_step_id collides with relating_step_ref or owner_history_step_ref"));
    }

    let mut seen = BTreeSet::new();
    for &r in &req.related_step_refs {
        if r == 0 {
            return Err(bad_request("related_step_refs entries must be >= 1"));
        }
        if r == req.relating_step_ref {
            return Err(bad_request("self-reference violation: relating_step_ref cannot appear in related_step_refs"));
        }
        if r == req.base_step_id {
            return Err(bad_request("base_step_id collides with an entry in related_step_refs"));
        }
        if !seen.insert(r) {
            return Err(bad_request("related_step_refs must not contain duplicate step IDs"));
        }
    }

    let related_obj_type = match req.related_objects_type.as_deref() {
        Some(ot) => {
            if kind_tok != "assigns_to_group" {
                return Err(bad_request("related_objects_type is only valid for assigns_to_group"));
            }
            let up = validate_enum_token("related_objects_type", ot, 32)?.to_ascii_uppercase();
            if !OBJECT_TYPE_ENUM.contains(&up.as_str()) {
                return Err(bad_request(
                    "related_objects_type must be one of: PRODUCT, PROCESS, CONTROL, RESOURCE, ACTOR, GROUP, PROJECT, NOTDEFINED",
                ));
            }
            format!(".{up}.")
        }
        None => "$".to_string(),
    };

    let name = match req.name.as_deref() {
        Some(n) => Some(validate_label("name", n, MAX_LABEL_LEN, true)?),
        None => None,
    };
    let desc = match req.description.as_deref() {
        Some(d) => Some(validate_label("description", d, MAX_DESC_LEN, true)?),
        None => None,
    };

    let rel_id = req.base_step_id;
    let gid = deterministic_ifc_guid(&format!("p44:rel:{entity_type}:{}:{:?}:{rel_id}", req.relating_step_ref, req.related_step_refs));
    let related_list = req.related_step_refs.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(",");
    let oh = opt_step_ref(owner_ref);
    let n_str = opt_step_str(name.as_deref());
    let d_str = opt_step_str(desc.as_deref());

    let step_line = match kind_tok.as_str() {
        // RelatedObjects precedes Relating* in IfcRelDefines*, IfcRelAssociates*, IfcRelAssigns*
        "defines_by_type" | "defines_by_properties" | "associates_material" | "associates_classification" => {
            format!("#{rel_id}={entity_type}('{gid}',{oh},{n_str},{d_str},({related_list}),#{});\n", req.relating_step_ref)
        }
        "assigns_to_group" => {
            format!(
                "#{rel_id}=IFCRELASSIGNSTOGROUP('{gid}',{oh},{n_str},{d_str},({related_list}),{related_obj_type},#{});\n",
                req.relating_step_ref
            )
        }
        // Relating* precedes Related* in IfcRelAggregates, IfcRelNests, IfcRelDeclares
        "aggregates" | "nests" | "declares" => {
            format!("#{rel_id}={entity_type}('{gid}',{oh},{n_str},{d_str},#{},({related_list}));\n", req.relating_step_ref)
        }
        // IfcRelConnectsElements: attr 5 = ConnectionGeometry ($), attr 6 = RelatingElement, attr 7 = RelatedElement
        "connects_elements" => {
            format!(
                "#{rel_id}=IFCRELCONNECTSELEMENTS('{gid}',{oh},{n_str},{d_str},$,#{},#{});\n",
                req.relating_step_ref, req.related_step_refs[0]
            )
        }
        _ => unreachable!(),
    };

    Ok(BuildIfcRelationshipResponse {
        relationship_kind: kind_tok,
        entity_type: entity_type.to_string(),
        relationship_step_id: rel_id,
        global_id: gid,
        relating_step_ref: req.relating_step_ref,
        related_step_refs: req.related_step_refs,
        next_step_id: rel_id + 1,
        step_fragment: step_line,
    })
}

pub(crate) async fn handle_studio_ifc_relationship(
    State(state): State<StudioState>,
    headers: HeaderMap,
    payload: Result<Json<BuildIfcRelationshipRequest>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<BuildIfcRelationshipResponse> {
    run_viewer_json(&state, &headers, payload, build_ifc_relationship_inner).await
}

// ============================================================================
// #136 Two-Pass IFC STEP Entity Graph & INVERSE Attribute Parser
// ============================================================================

fn default_max_parse_entities() -> usize {
    DEFAULT_PARSE_ENTITIES
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ParseIfcEntityGraphRequest {
    pub step_text: String,
    #[serde(default = "default_max_parse_entities")]
    pub max_entities: usize,
}

#[derive(Debug, Serialize)]
pub(crate) struct ParsedIfcEntitySummary {
    pub step_id: u32,
    pub entity_type: String,
    pub global_id: Option<String>,
    pub name: Option<String>,
    pub attr_count: usize,
    pub outgoing_refs: Vec<u32>,
}

#[derive(Debug, Serialize, Default)]
pub(crate) struct ComputedIfcInverseNode {
    pub step_id: u32,
    pub entity_type: String,
    pub is_defined_by: Vec<u32>,
    pub is_typed_by: Vec<u32>,
    pub contained_in_structure: Vec<u32>,
    pub has_associations: Vec<u32>,
    pub is_decomposed_by: Vec<u32>,
    pub decomposes: Vec<u32>,
    pub has_openings: Vec<u32>,
    pub has_fillings: Vec<u32>,
}

#[derive(Debug, Serialize)]
pub(crate) struct ParseIfcEntityGraphResponse {
    pub detected_schema: Option<String>,
    pub entity_count: usize,
    pub relationship_count: usize,
    pub truncated: bool,
    pub entity_type_counts: BTreeMap<String, usize>,
    pub dangling_refs: Vec<u32>,
    pub entities: Vec<ParsedIfcEntitySummary>,
    pub inverse_graph: Vec<ComputedIfcInverseNode>,
}

/// Strip ISO 10303-21 `/* ... */` block comments outside STEP strings, replacing
/// each comment with a single space separator (preventing token fusion) while preserving `\n`.
fn strip_step_block_comments_safe(raw: &str) -> Result<String, (StatusCode, String)> {
    let bytes = raw.as_bytes();
    let mut out = String::with_capacity(raw.len());
    let mut i = 0usize;
    let mut in_str = false;
    let mut in_comment = false;

    while i < bytes.len() {
        if in_comment {
            if bytes[i] == b'*' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
                in_comment = false;
                out.push(' ');
                i += 2;
            } else {
                if bytes[i] == b'\n' {
                    out.push('\n');
                }
                i += 1;
            }
            continue;
        }
        if in_str {
            let ch = raw[i..].chars().next().unwrap_or('\0');
            out.push(ch);
            if ch == '\'' {
                if i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                    out.push('\'');
                    i += 2;
                    continue;
                }
                in_str = false;
            }
            i += ch.len_utf8();
            continue;
        }
        if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            in_comment = true;
            i += 2;
            continue;
        }
        let ch = raw[i..].chars().next().unwrap_or('\0');
        if ch == '\'' {
            in_str = true;
        }
        out.push(ch);
        i += ch.len_utf8();
    }

    if in_comment {
        return Err(bad_request("unclosed STEP block comment '/*'"));
    }
    if in_str {
        return Err(bad_request("unclosed STEP string literal"));
    }
    Ok(out)
}

/// Split STEP text into semicolon-terminated statements outside string literals.
fn split_step_statements(cleaned: &str) -> Vec<&str> {
    let bytes = cleaned.as_bytes();
    let mut stmts = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    let mut in_str = false;

    while i < bytes.len() {
        if in_str {
            if bytes[i] == b'\'' {
                if i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                    i += 2;
                    continue;
                }
                in_str = false;
            }
            i += 1;
            continue;
        }
        match bytes[i] {
            b'\'' => in_str = true,
            b';' => {
                let stmt = cleaned[start..i].trim();
                if !stmt.is_empty() {
                    stmts.push(stmt);
                }
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    stmts
}

/// Split top-level comma-separated positional arguments inside `(...)`, preserving `$` and `*`.
fn split_top_level_args(args: &str) -> Result<Vec<&str>, (StatusCode, String)> {
    let trimmed = args.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let bytes = args.as_bytes();
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut depth: i32 = 0;
    let mut in_str = false;
    let mut i = 0usize;

    while i < bytes.len() {
        if in_str {
            if bytes[i] == b'\'' {
                if i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                    i += 2;
                    continue;
                }
                in_str = false;
            }
            i += 1;
            continue;
        }
        match bytes[i] {
            b'\'' => in_str = true,
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth < 0 {
                    return Err(bad_request("unbalanced parentheses in STEP entity arguments"));
                }
            }
            b',' if depth == 0 => {
                out.push(args[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    if depth != 0 {
        return Err(bad_request("unbalanced parentheses in STEP entity arguments"));
    }
    out.push(args[start..].trim());
    Ok(out)
}

fn unquote_step_string(tok: &str) -> Option<String> {
    let t = tok.trim();
    if t.len() < 2 || !t.starts_with('\'') || !t.ends_with('\'') {
        return None;
    }
    let inner = &t[1..t.len() - 1];
    Some(inner.replace("''", "'"))
}

/// Extract all `#id` references outside STEP strings, rejecting `#0`, `#001`, or `#42abc`.
fn extract_step_refs_strict(s: &str) -> Result<Vec<u32>, (StatusCode, String)> {
    let bytes = s.as_bytes();
    let mut refs = Vec::new();
    let mut i = 0usize;
    let mut in_str = false;

    while i < bytes.len() {
        if in_str {
            if bytes[i] == b'\'' {
                if i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                    i += 2;
                    continue;
                }
                in_str = false;
            }
            i += 1;
            continue;
        }
        if bytes[i] == b'\'' {
            in_str = true;
            i += 1;
            continue;
        }
        if bytes[i] == b'#' {
            let start = i + 1;
            let mut j = start;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
            if j == start {
                return Err(bad_request("malformed STEP entity reference: bare '#'"));
            }
            if j < bytes.len() && (bytes[j].is_ascii_alphabetic() || bytes[j] == b'_') {
                return Err(bad_request("malformed STEP entity reference: trailing identifier characters"));
            }
            let digits = &s[start..j];
            if digits.starts_with('0') || digits.len() > 10 {
                return Err(bad_request("malformed STEP entity reference: must be positive integer without leading zeros"));
            }
            let id: u32 = digits.parse().map_err(|_| bad_request("malformed STEP entity reference: exceeds u32"))?;
            refs.push(id);
            i = j;
            continue;
        }
        i += 1;
    }
    Ok(refs)
}

fn detect_file_schema(stmt: &str) -> Result<Option<String>, (StatusCode, String)> {
    let upper_prefix = stmt.get(..11).map(|p| p.to_ascii_uppercase());
    if upper_prefix.as_deref() != Some("FILE_SCHEMA") {
        return Ok(None);
    }
    let Some(first_q) = stmt.find('\'') else {
        return Err(bad_request("malformed FILE_SCHEMA header statement"));
    };
    let rest = &stmt[first_q + 1..];
    let Some(end_q) = rest.find('\'') else {
        return Err(bad_request("unclosed FILE_SCHEMA string"));
    };
    let schema_raw = rest[..end_q].trim().to_ascii_uppercase();
    match schema_raw.as_str() {
        "IFC2X3" | "IFC4" | "IFC4X3" | "IFC4X3_ADD2" => Ok(Some(schema_raw)),
        _ => Err(bad_request("unsupported FILE_SCHEMA: must be IFC2X3, IFC4, IFC4X3, or IFC4X3_ADD2")),
    }
}

struct IndexedEntity<'a> {
    step_id: u32,
    entity_type: String,
    args: Vec<&'a str>,
    global_id: Option<String>,
    name: Option<String>,
    outgoing_refs: Vec<u32>,
}

fn ensure_inv_node<'m>(
    inv_map: &'m mut BTreeMap<u32, ComputedIfcInverseNode>,
    target_id: u32,
    idx: &BTreeMap<u32, IndexedEntity<'_>>,
) -> &'m mut ComputedIfcInverseNode {
    let etype = idx.get(&target_id).map(|e| e.entity_type.clone()).unwrap_or_else(|| "UNKNOWN".to_string());
    inv_map.entry(target_id).or_insert_with(|| ComputedIfcInverseNode {
        step_id: target_id,
        entity_type: etype,
        ..ComputedIfcInverseNode::default()
    })
}

pub(crate) fn parse_ifc_entity_graph_inner(req: ParseIfcEntityGraphRequest) -> Result<ParseIfcEntityGraphResponse, (StatusCode, String)> {
    if req.step_text.trim().is_empty() {
        return Err(bad_request("step_text must not be empty"));
    }
    if req.step_text.len() > MAX_STEP_BYTES {
        return Err(bad_request(format!("step_text exceeds maximum allowed size ({MAX_STEP_BYTES} bytes)")));
    }
    if req.max_entities == 0 || req.max_entities > MAX_PARSE_ENTITIES {
        return Err(bad_request(format!("max_entities must be within [1, {MAX_PARSE_ENTITIES}]")));
    }

    let cleaned = strip_step_block_comments_safe(&req.step_text)?;
    let stmts = split_step_statements(&cleaned);

    let mut detected_schema: Option<String> = None;
    let mut index: BTreeMap<u32, IndexedEntity<'_>> = BTreeMap::new();
    let mut entity_type_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut relationship_count = 0usize;
    let mut total_refs = 0usize;

    // PASS 1: Index every #<id>=KEYWORD(args); instance without resolving references yet.
    for stmt in stmts {
        if let Some(sc) = detect_file_schema(stmt)? {
            detected_schema = Some(sc);
            continue;
        }
        if !stmt.starts_with('#') {
            continue;
        }
        let Some(eq_pos) = stmt.find('=') else {
            return Err(bad_request("malformed STEP entity line: missing '='"));
        };
        let id_str = stmt[1..eq_pos].trim();
        if id_str.is_empty() || id_str.starts_with('0') || !id_str.bytes().all(|b| b.is_ascii_digit()) {
            return Err(bad_request("malformed STEP entity ID on LHS"));
        }
        let step_id: u32 = id_str.parse().map_err(|_| bad_request("STEP entity ID exceeds u32"))?;
        if index.contains_key(&step_id) {
            return Err(bad_request(format!("duplicate STEP entity ID #{step_id}")));
        }

        let rhs = stmt[eq_pos + 1..].trim();
        let Some(open_paren) = rhs.find('(') else {
            return Err(bad_request(format!("malformed STEP entity #{step_id}: missing '('")));
        };
        if !rhs.ends_with(')') {
            return Err(bad_request(format!("malformed STEP entity #{step_id}: missing closing ')'")));
        }
        let kw = rhs[..open_paren].trim().to_ascii_uppercase();
        if kw.is_empty() || !kw.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
            return Err(bad_request(format!("malformed STEP entity keyword on #{step_id}")));
        }
        let args_str = &rhs[open_paren + 1..rhs.len() - 1];
        let args = split_top_level_args(args_str)?;
        let outgoing_refs = extract_step_refs_strict(args_str)?;
        total_refs = total_refs.saturating_add(outgoing_refs.len());
        if total_refs > MAX_TOTAL_REFS {
            return Err(bad_request(format!("step_text exceeds maximum allowed #id references ({MAX_TOTAL_REFS})")));
        }

        let global_id = args.first().and_then(|t| unquote_step_string(t));
        let name = args.get(2).and_then(|t| unquote_step_string(t));

        *entity_type_counts.entry(kw.clone()).or_insert(0) += 1;
        if kw.starts_with("IFCREL") {
            relationship_count += 1;
        }
        index.insert(step_id, IndexedEntity { step_id, entity_type: kw, args, global_id, name, outgoing_refs });
    }

    // PASS 2: Resolve all references, detect dangling refs, and compute INVERSE attributes.
    let mut dangling_set: BTreeSet<u32> = BTreeSet::new();
    let mut inv_map: BTreeMap<u32, ComputedIfcInverseNode> = BTreeMap::new();
    let is_ifc2x3 = detected_schema.as_deref() == Some("IFC2X3");

    for ent in index.values() {
        for &r in &ent.outgoing_refs {
            if !index.contains_key(&r) {
                dangling_set.insert(r);
            }
        }

        // Compute INVERSE edges from objectified IfcRel* entities
        match ent.entity_type.as_str() {
            "IFCRELDEFINESBYPROPERTIES" => {
                if ent.args.len() >= 6 {
                    let related = extract_step_refs_strict(ent.args[4])?;
                    let relating = extract_step_refs_strict(ent.args[5])?;
                    for obj_id in related {
                        let node = ensure_inv_node(&mut inv_map, obj_id, &index);
                        for &pset_id in &relating {
                            if !node.is_defined_by.contains(&pset_id) {
                                node.is_defined_by.push(pset_id);
                            }
                        }
                    }
                }
            }
            "IFCRELDEFINESBYTYPE" => {
                if ent.args.len() >= 6 {
                    let related = extract_step_refs_strict(ent.args[4])?;
                    let relating = extract_step_refs_strict(ent.args[5])?;
                    for obj_id in related {
                        let node = ensure_inv_node(&mut inv_map, obj_id, &index);
                        for &type_id in &relating {
                            if is_ifc2x3 {
                                if !node.is_defined_by.contains(&type_id) {
                                    node.is_defined_by.push(type_id);
                                }
                            } else if !node.is_typed_by.contains(&type_id) {
                                node.is_typed_by.push(type_id);
                            }
                        }
                    }
                }
            }
            "IFCRELCONTAINEDINSPATIALSTRUCTURE" => {
                if ent.args.len() >= 6 {
                    let related = extract_step_refs_strict(ent.args[4])?;
                    let relating = extract_step_refs_strict(ent.args[5])?;
                    for elem_id in related {
                        let node = ensure_inv_node(&mut inv_map, elem_id, &index);
                        for &container_id in &relating {
                            if !node.contained_in_structure.contains(&container_id) {
                                node.contained_in_structure.push(container_id);
                            }
                        }
                    }
                }
            }
            "IFCRELASSOCIATESMATERIAL" | "IFCRELASSOCIATESCLASSIFICATION" | "IFCRELASSOCIATESDOCUMENT" => {
                if ent.args.len() >= 6 {
                    let related = extract_step_refs_strict(ent.args[4])?;
                    let relating = extract_step_refs_strict(ent.args[5])?;
                    for obj_id in related {
                        let node = ensure_inv_node(&mut inv_map, obj_id, &index);
                        for &assoc_id in &relating {
                            if !node.has_associations.contains(&assoc_id) {
                                node.has_associations.push(assoc_id);
                            }
                        }
                    }
                }
            }
            "IFCRELAGGREGATES" => {
                if ent.args.len() >= 6 {
                    let relating = extract_step_refs_strict(ent.args[4])?;
                    let related = extract_step_refs_strict(ent.args[5])?;
                    for &whole_id in &relating {
                        let wnode = ensure_inv_node(&mut inv_map, whole_id, &index);
                        for &part_id in &related {
                            if !wnode.is_decomposed_by.contains(&part_id) {
                                wnode.is_decomposed_by.push(part_id);
                            }
                        }
                    }
                    for &part_id in &related {
                        let pnode = ensure_inv_node(&mut inv_map, part_id, &index);
                        for &whole_id in &relating {
                            if !pnode.decomposes.contains(&whole_id) {
                                pnode.decomposes.push(whole_id);
                            }
                        }
                    }
                }
            }
            "IFCRELVOIDSELEMENT" => {
                if ent.args.len() >= 6 {
                    let hosts = extract_step_refs_strict(ent.args[4])?;
                    let openings = extract_step_refs_strict(ent.args[5])?;
                    for &host_id in &hosts {
                        let hnode = ensure_inv_node(&mut inv_map, host_id, &index);
                        for &op_id in &openings {
                            if !hnode.has_openings.contains(&op_id) {
                                hnode.has_openings.push(op_id);
                            }
                        }
                    }
                }
            }
            "IFCRELFILLSELEMENT" if ent.args.len() >= 6 => {
                let openings = extract_step_refs_strict(ent.args[4])?;
                let fillings = extract_step_refs_strict(ent.args[5])?;
                for &op_id in &openings {
                    let onode = ensure_inv_node(&mut inv_map, op_id, &index);
                    for &fill_id in &fillings {
                        if !onode.has_fillings.contains(&fill_id) {
                            onode.has_fillings.push(fill_id);
                        }
                    }
                }
            }
            _ => {}
        }
    }

    let entity_count = index.len();
    let truncated = entity_count > req.max_entities;
    let entities: Vec<ParsedIfcEntitySummary> = index
        .values()
        .take(req.max_entities)
        .map(|e| ParsedIfcEntitySummary {
            step_id: e.step_id,
            entity_type: e.entity_type.clone(),
            global_id: e.global_id.clone(),
            name: e.name.clone(),
            attr_count: e.args.len(),
            outgoing_refs: e.outgoing_refs.clone(),
        })
        .collect();

    let mut inverse_graph: Vec<ComputedIfcInverseNode> = inv_map.into_values().collect();
    for node in &mut inverse_graph {
        node.is_defined_by.sort_unstable();
        node.is_typed_by.sort_unstable();
        node.contained_in_structure.sort_unstable();
        node.has_associations.sort_unstable();
        node.is_decomposed_by.sort_unstable();
        node.decomposes.sort_unstable();
        node.has_openings.sort_unstable();
        node.has_fillings.sort_unstable();
    }

    Ok(ParseIfcEntityGraphResponse {
        detected_schema,
        entity_count,
        relationship_count,
        truncated,
        entity_type_counts,
        dangling_refs: dangling_set.into_iter().collect(),
        entities,
        inverse_graph,
    })
}

pub(crate) async fn handle_studio_ifc_parse_graph(
    State(state): State<StudioState>,
    headers: HeaderMap,
    payload: Result<Json<ParseIfcEntityGraphRequest>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<ParseIfcEntityGraphResponse> {
    run_viewer_json(&state, &headers, payload, parse_ifc_entity_graph_inner).await
}
