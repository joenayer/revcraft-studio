//! Phase 47 — Curated BIM/IFC Skills Suite (`#145`–`#148`, 148 MCP tools):
//! 1. `#145` Revit Quantity Takeoff (`POST /api/studio/revit/quantity-takeoff`)
//! 2. `#146` Room Acoustics RT60 (Sabine/Eyring-Norris + ISO 9613-1) & IEC 60268-16 STI (`POST /api/studio/acoustics/rt60-sti`)
//! 3. `#147` IFC4X3 Alignment + 14-Slot `IfcReinforcingBar` Infrastructure Auditor (`POST /api/studio/ifc43/alignment-rebar-audit`)
//! 4. `#148` Clean-Room RVT Binary Forensics & Semantic Stream-Coverage Grader (`POST /api/studio/rvt/forensics-grade`)

use axum::{
    body::Bytes,
    extract::State,
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use revcraft_cloud_workshare::Role;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use crate::{StudioState, require_studio_role};

const MAX_NAME_CHARS: usize = 256;
const MAX_ID_CHARS: usize = 128;

// #145 caps
const MAX_QTO_ELEMENTS: usize = 5_000;
const MAX_QTO_FILTERS: usize = 64;
const MAX_QTO_LINKS: usize = 128;
const MAX_QTO_MEASURE_M: f64 = 1e9;
const MAX_SCHEDULE_ROW_COUNT: usize = 10_000_000;

// #146 caps & constants
const MAX_ACOUSTIC_SURFACES: usize = 256;
const MIN_ROOM_VOLUME_M3: f64 = 1.0;
const MAX_ROOM_VOLUME_M3: f64 = 1_000_000.0;
const MAX_SURFACE_AREA_M2: f64 = 1_000_000.0;
const OCTAVE_BANDS_HZ: [u32; 6] = [125, 250, 500, 1000, 2000, 4000];
// ISO 9613-1 at 20 °C, 50% RH: 4m(f) in m^-1 across 125 Hz..4 kHz
const AIR_ABSORPTION_4M: [f64; 6] = [0.0003, 0.0011, 0.0028, 0.0046, 0.010, 0.028];
// IEC 60268-16 14 modulation frequencies (Hz)
const STI_MOD_FREQS_HZ: [f64; 14] = [0.63, 0.80, 1.00, 1.25, 1.60, 2.00, 2.50, 3.15, 4.00, 5.00, 6.30, 8.00, 10.0, 12.5];
// Simplified 6-band (125 Hz..4 kHz) normalized STI weights (omits 8 kHz band and adjacent-band beta redundancy factors)
const STI_BAND_WEIGHTS: [f64; 6] = [0.129, 0.143, 0.114, 0.114, 0.186, 0.314];

// #147 caps
const MAX_IFC43_STEP_BYTES: usize = 262_144;
const MAX_IFC43_ENTITIES: usize = 4_000;

// #148 caps & constants
const MAX_RVT_STREAMS: usize = 256;
const MAX_HEX_CHARS: usize = 128;
const REVIT_PAGE_TOTAL: u64 = 65_249;
const REVIT_PAGE_PAYLOAD: u64 = 64_896;
const REVIT_PAGE_ECC: u64 = 353;
const MAX_RAW_STREAM_BYTES: u64 = 16 * 1024 * 1024 * 1024; // 16 GiB metadata cap

fn check_str_cap(field: &str, s: &str, max_chars: usize) -> Result<(), String> {
    if s.chars().count() > max_chars {
        return Err(format!("{field} exceeds maximum length of {max_chars} chars"));
    }
    Ok(())
}

fn escape_md_cell(s: &str) -> String {
    s.replace('\\', "\\\\").replace('|', "\\|").replace('<', "&lt;").replace('>', "&gt;").replace('\r', "").replace('\n', " ")
}

fn json_no_store<T: Serialize>(value: &T) -> Response {
    let mut res = (StatusCode::OK, axum::Json(value)).into_response();
    res.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    res.headers_mut().insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    res
}

// ============================================================================
// #145 POST /api/studio/revit/quantity-takeoff
// ============================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QtoElementInput {
    pub id: String,
    pub category: String,
    #[serde(default)]
    pub family: String,
    #[serde(default)]
    pub type_name: String,
    #[serde(default)]
    pub level: String,
    #[serde(default)]
    pub material: String,
    #[serde(default)]
    pub length_m: Option<f64>,
    #[serde(default)]
    pub area_m2: Option<f64>,
    #[serde(default)]
    pub volume_m3: Option<f64>,
    #[serde(default)]
    pub demolished: bool,
    #[serde(default)]
    pub nested: bool,
    #[serde(default)]
    pub non_primary_design_option: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QtoLinkedModelInput {
    pub name: String,
    pub element_count: usize,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QtoScheduleCrossCheckInput {
    pub schedule_name: String,
    pub row_count: usize,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RevitQuantityTakeoffRequest {
    pub project_name: String,
    pub units: String,
    pub group_by: String,
    pub measure: String,
    #[serde(default)]
    pub categories: Vec<String>,
    #[serde(default)]
    pub levels: Vec<String>,
    pub elements: Vec<QtoElementInput>,
    #[serde(default)]
    pub linked_models: Vec<QtoLinkedModelInput>,
    #[serde(default)]
    pub schedule_cross_check: Option<QtoScheduleCrossCheckInput>,
}

#[derive(Debug, Clone, Serialize)]
pub struct QtoExcludedCounts {
    pub demolished: usize,
    pub nested: usize,
    pub non_primary_design_option: usize,
    pub total: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct QtoGroupRow {
    pub category: String,
    pub group_key: String,
    pub count: usize,
    pub elements_with_measure: usize,
    pub missing_measure_count: usize,
    pub quantity: f64,
    pub unit_label: String,
    pub families: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct QtoLinkedModelSummary {
    pub name: String,
    pub element_count: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct QtoScheduleCrossCheckResult {
    pub schedule_name: String,
    pub schedule_row_count: usize,
    pub takeoff_physical_count: usize,
    pub delta: i64,
    pub explanation: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct RevitQuantityTakeoffResponse {
    pub project_name: String,
    pub units: String,
    pub group_by: String,
    pub measure: String,
    pub unit_label: String,
    pub count_physical_only: usize,
    pub count_with_non_physical: usize,
    pub non_physical_count: usize,
    pub non_physical_families: Vec<String>,
    pub material_count_sum_suppressed: bool,
    pub total_count: Option<usize>,
    pub total_quantity: f64,
    pub excluded: QtoExcludedCounts,
    pub groups: Vec<QtoGroupRow>,
    pub linked_models: Vec<QtoLinkedModelSummary>,
    pub linked_models_total: usize,
    pub schedule_cross_check: Option<QtoScheduleCrossCheckResult>,
    pub notes: Vec<String>,
    pub markdown_table: String,
}

fn is_non_physical_family(family: &str, type_name: &str) -> bool {
    let combined = format!("{family} {type_name}").to_lowercase();
    let tokens: Vec<&str> = combined.split(|c: char| !c.is_alphanumeric()).filter(|t| !t.is_empty()).collect();
    // Exact Revit non-physical phrase: "opening cut"
    if tokens.windows(2).any(|w| w == ["opening", "cut"]) {
        return true;
    }
    // Standalone "void" token (excluding physical "void-form" / "void form" / "void slab")
    for (idx, &tok) in tokens.iter().enumerate() {
        if tok == "void" {
            let next = tokens.get(idx + 1).copied();
            if !matches!(next, Some("form" | "forms" | "slab" | "concrete" | "deck")) {
                return true;
            }
        }
    }
    // "schematic" only when standalone or paired with helper/diagram/symbol/detail/line/placeholder
    if tokens.len() == 1 && tokens[0] == "schematic" {
        return true;
    }
    if tokens.contains(&"schematic")
        && tokens.iter().any(|t| matches!(*t, "symbol" | "diagram" | "line" | "placeholder" | "detail" | "helper"))
    {
        return true;
    }
    false
}

fn qto_unit_conversion(units: &str, measure: &str) -> Result<(f64, &'static str), String> {
    match (units, measure) {
        ("m", "count") | ("mm", "count") | ("ft", "count") => Ok((1.0, "EA")),
        ("m", "length") => Ok((1.0, "m")),
        ("mm", "length") => Ok((1_000.0, "mm")),
        ("ft", "length") => Ok((1.0 / 0.3048, "ft")),
        ("m", "area") => Ok((1.0, "m2")),
        ("mm", "area") => Ok((1_000_000.0, "mm2")),
        ("ft", "area") => Ok((1.0 / (0.3048 * 0.3048), "ft2")),
        ("m", "volume") => Ok((1.0, "m3")),
        ("mm", "volume") => Ok((1_000_000_000.0, "mm3")),
        ("ft", "volume") => Ok((1.0 / (0.3048 * 0.3048 * 0.3048), "ft3")),
        _ => Err("unsupported units or measure combination".to_string()),
    }
}

pub fn run_revit_quantity_takeoff_inner(req: RevitQuantityTakeoffRequest) -> Result<RevitQuantityTakeoffResponse, String> {
    let project_name = req.project_name.trim().to_string();
    if project_name.is_empty() || project_name.chars().count() > MAX_ID_CHARS {
        return Err("project_name must be a non-empty string (<= 128 chars)".to_string());
    }
    let units = req.units.trim().to_ascii_lowercase();
    if !matches!(units.as_str(), "m" | "mm" | "ft") {
        return Err("unsupported units (expected m|mm|ft)".to_string());
    }
    let group_by = req.group_by.trim().to_ascii_lowercase();
    if !matches!(group_by.as_str(), "type" | "level" | "material") {
        return Err("unsupported group_by (expected type|level|material)".to_string());
    }
    let measure = req.measure.trim().to_ascii_lowercase();
    if !matches!(measure.as_str(), "count" | "length" | "area" | "volume") {
        return Err("unsupported measure (expected count|length|area|volume)".to_string());
    }
    if req.categories.len() > MAX_QTO_FILTERS {
        return Err(format!("categories exceeds maximum of {MAX_QTO_FILTERS}"));
    }
    if req.levels.len() > MAX_QTO_FILTERS {
        return Err(format!("levels exceeds maximum of {MAX_QTO_FILTERS}"));
    }
    if req.elements.len() > MAX_QTO_ELEMENTS {
        return Err(format!("elements exceeds maximum of {MAX_QTO_ELEMENTS}"));
    }
    if req.linked_models.len() > MAX_QTO_LINKS {
        return Err(format!("linked_models exceeds maximum of {MAX_QTO_LINKS}"));
    }

    let mut cat_filter: BTreeSet<String> = BTreeSet::new();
    for c in &req.categories {
        check_str_cap("categories[]", c, MAX_NAME_CHARS)?;
        let t = c.trim().to_lowercase();
        if !t.is_empty() {
            cat_filter.insert(t);
        }
    }
    let mut lvl_filter: BTreeSet<String> = BTreeSet::new();
    for l in &req.levels {
        check_str_cap("levels[]", l, MAX_NAME_CHARS)?;
        let t = l.trim().to_lowercase();
        if !t.is_empty() {
            lvl_filter.insert(t);
        }
    }

    let (scale, unit_label) = qto_unit_conversion(&units, &measure)?;

    let mut excluded_demolished = 0usize;
    let mut excluded_nested = 0usize;
    let mut excluded_design_opt = 0usize;
    let mut excluded_total = 0usize;
    let mut multi_flag_exclusions = 0usize;

    let mut count_physical_only = 0usize;
    let mut non_physical_count = 0usize;
    let mut non_physical_families: BTreeSet<String> = BTreeSet::new();
    let mut seen_physical_ids: BTreeSet<String> = BTreeSet::new();
    let mut duplicate_id_count = 0usize;

    struct GroupAcc {
        display_category: String,
        display_group_key: String,
        count: usize,
        elements_with_measure: usize,
        missing_measure_count: usize,
        quantity: f64,
        families: BTreeSet<String>,
    }
    let mut groups_map: BTreeMap<(String, String), GroupAcc> = BTreeMap::new();

    for (idx, el) in req.elements.iter().enumerate() {
        check_str_cap("elements[].id", &el.id, MAX_ID_CHARS)?;
        check_str_cap("elements[].category", &el.category, MAX_NAME_CHARS)?;
        check_str_cap("elements[].family", &el.family, MAX_NAME_CHARS)?;
        check_str_cap("elements[].type_name", &el.type_name, MAX_NAME_CHARS)?;
        check_str_cap("elements[].level", &el.level, MAX_NAME_CHARS)?;
        check_str_cap("elements[].material", &el.material, MAX_NAME_CHARS)?;

        for (mname, mval) in [("length_m", el.length_m), ("area_m2", el.area_m2), ("volume_m3", el.volume_m3)] {
            if let Some(v) = mval
                && (!v.is_finite() || v < 0.0 || v > MAX_QTO_MEASURE_M)
            {
                return Err(format!("element[{idx}] {mname} must be finite and within [0, {MAX_QTO_MEASURE_M}]"));
            }
        }

        let cat_clean = el.category.trim();
        let lvl_clean = el.level.trim();
        if !cat_filter.is_empty() && !cat_filter.contains(&cat_clean.to_lowercase()) {
            continue;
        }
        if !lvl_filter.is_empty() && !lvl_filter.contains(&lvl_clean.to_lowercase()) {
            continue;
        }

        if el.demolished || el.nested || el.non_primary_design_option {
            excluded_total += 1;
            let mut flags = 0usize;
            if el.demolished {
                excluded_demolished += 1;
                flags += 1;
            }
            if el.nested {
                excluded_nested += 1;
                flags += 1;
            }
            if el.non_primary_design_option {
                excluded_design_opt += 1;
                flags += 1;
            }
            if flags > 1 {
                multi_flag_exclusions += 1;
            }
            continue;
        }

        if is_non_physical_family(&el.family, &el.type_name) {
            non_physical_count += 1;
            let fam_label = if !el.family.trim().is_empty() { el.family.trim().to_string() } else { el.type_name.trim().to_string() };
            if !fam_label.is_empty() {
                non_physical_families.insert(fam_label);
            }
            continue;
        }

        let id_clean = el.id.trim();
        if group_by != "material" && !id_clean.is_empty() && !seen_physical_ids.insert(id_clean.to_string()) {
            duplicate_id_count += 1;
        }

        count_physical_only += 1;
        let cat_display = if cat_clean.is_empty() { "(Uncategorized)".to_string() } else { cat_clean.to_string() };
        let grp_display = match group_by.as_str() {
            "type" => {
                let tn = el.type_name.trim();
                if tn.is_empty() { "(Unnamed Type)".to_string() } else { tn.to_string() }
            }
            "level" => {
                if lvl_clean.is_empty() {
                    "(Unassigned Level)".to_string()
                } else {
                    lvl_clean.to_string()
                }
            }
            _ => {
                let mat = el.material.trim();
                if mat.is_empty() { "(Unassigned Material)".to_string() } else { mat.to_string() }
            }
        };

        let map_key = (cat_display.to_lowercase(), grp_display.to_lowercase());
        let acc = groups_map.entry(map_key).or_insert_with(|| GroupAcc {
            display_category: cat_display,
            display_group_key: grp_display,
            count: 0,
            elements_with_measure: 0,
            missing_measure_count: 0,
            quantity: 0.0,
            families: BTreeSet::new(),
        });
        acc.count += 1;
        let fam_t = el.family.trim();
        let type_t = el.type_name.trim();
        if !fam_t.is_empty() || !type_t.is_empty() {
            acc.families.insert(if fam_t.is_empty() {
                type_t.to_string()
            } else if type_t.is_empty() {
                fam_t.to_string()
            } else {
                format!("{fam_t}: {type_t}")
            });
        }

        let raw_val = match measure.as_str() {
            "count" => Some(1.0),
            "length" => el.length_m,
            "area" => el.area_m2,
            "volume" => el.volume_m3,
            _ => None,
        };
        if let Some(v) = raw_val {
            let scaled = v * scale;
            if !scaled.is_finite() || !(acc.quantity + scaled).is_finite() {
                return Err(format!("element[{idx}] quantity overflowed finite bounds"));
            }
            acc.elements_with_measure += 1;
            acc.quantity += scaled;
        } else {
            acc.missing_measure_count += 1;
        }
    }

    let safe_round4 = |v: f64| -> f64 { if v.abs() < 1e11 { (v * 10_000.0).round() / 10_000.0 } else { v } };

    let mut groups: Vec<QtoGroupRow> = Vec::with_capacity(groups_map.len());
    let mut total_quantity_raw = 0.0f64;
    let mut has_missing_measure = false;
    for (_, acc) in groups_map {
        if acc.missing_measure_count > 0 {
            has_missing_measure = true;
        }
        if !(total_quantity_raw + acc.quantity).is_finite() {
            return Err("total quantity overflowed finite bounds".to_string());
        }
        total_quantity_raw += acc.quantity;
        groups.push(QtoGroupRow {
            category: acc.display_category,
            group_key: acc.display_group_key,
            count: acc.count,
            elements_with_measure: acc.elements_with_measure,
            missing_measure_count: acc.missing_measure_count,
            quantity: safe_round4(acc.quantity),
            unit_label: unit_label.to_string(),
            families: acc.families.into_iter().collect(),
        });
    }
    let total_quantity = safe_round4(total_quantity_raw);

    let mut linked_models: Vec<QtoLinkedModelSummary> = Vec::with_capacity(req.linked_models.len());
    let mut linked_models_total = 0usize;
    for (idx, lm) in req.linked_models.iter().enumerate() {
        check_str_cap("linked_models[].name", &lm.name, MAX_NAME_CHARS)?;
        if lm.element_count > MAX_SCHEDULE_ROW_COUNT {
            return Err(format!("linked_models[{idx}] element_count exceeds maximum of {MAX_SCHEDULE_ROW_COUNT}"));
        }
        linked_models_total = linked_models_total.saturating_add(lm.element_count);
        linked_models.push(QtoLinkedModelSummary { name: lm.name.trim().to_string(), element_count: lm.element_count });
    }

    let schedule_cross_check = if let Some(ref sc) = req.schedule_cross_check {
        check_str_cap("schedule_cross_check.schedule_name", &sc.schedule_name, MAX_NAME_CHARS)?;
        if sc.row_count > MAX_SCHEDULE_ROW_COUNT {
            return Err(format!("schedule_cross_check.row_count exceeds maximum of {MAX_SCHEDULE_ROW_COUNT}"));
        }
        let delta = (count_physical_only as i64) - (sc.row_count as i64);
        let explanation = if delta == 0 {
            "Active physical takeoff count matches the Revit schedule row count exactly.".to_string()
        } else if delta < 0 {
            "Takeoff count is lower than schedule rows (likely due to excluded demolished/nested/non-primary elements, non-physical families, or linked-model inclusion in the schedule).".to_string()
        } else {
            "Takeoff count is higher than schedule rows (likely due to schedule phase/level filters or itemize-every-instance disabled)."
                .to_string()
        };
        Some(QtoScheduleCrossCheckResult {
            schedule_name: sc.schedule_name.trim().to_string(),
            schedule_row_count: sc.row_count,
            takeoff_physical_count: count_physical_only,
            delta,
            explanation,
        })
    } else {
        None
    };

    let material_count_sum_suppressed = group_by == "material";
    let total_count = if material_count_sum_suppressed { None } else { Some(count_physical_only) };
    let count_with_non_physical = count_physical_only.saturating_add(non_physical_count);

    let mut notes: Vec<String> = Vec::new();
    notes.push("Active document placed instances only; linked models are reported separately and never merged silently.".to_string());
    if measure == "area" {
        notes.push("Wall Area is net of openings and counts one face.".to_string());
    }
    if non_physical_count > 0 {
        notes.push(format!(
            "Leading with physical-only count ({count_physical_only}); {non_physical_count} non-physical helper instance(s) (Opening Cut / Schematic / Void) reported separately (combined: {count_with_non_physical})."
        ));
    }
    if has_missing_measure {
        notes.push("Some groups have elements_with_measure < count; a null measure means no data, not zero.".to_string());
    }
    if material_count_sum_suppressed {
        notes.push("group_by='material': element counts are not summed across material rows because multi-layer assemblies span multiple materials.".to_string());
    }
    if multi_flag_exclusions > 0 {
        notes.push(format!(
            "{multi_flag_exclusions} excluded element(s) carried multiple exclusion flags; excluded.total counts unique excluded instances while individual flag counters may overlap."
        ));
    }
    if duplicate_id_count > 0 {
        notes.push(format!(
            "Detected {duplicate_id_count} duplicate physical element ID(s) in input; verify upstream extraction did not emit duplicate instances."
        ));
    }

    let mut md = String::new();
    let _ = writeln!(md, "| Category | {} | Count | With Measure | Quantity ({unit_label}) |", escape_md_cell(&group_by));
    let _ = writeln!(md, "| --- | --- | ---: | ---: | ---: |");
    for g in &groups {
        let _ = writeln!(
            md,
            "| {} | {} | {} | {} | {:.4} |",
            escape_md_cell(&g.category),
            escape_md_cell(&g.group_key),
            g.count,
            g.elements_with_measure,
            g.quantity
        );
    }

    Ok(RevitQuantityTakeoffResponse {
        project_name,
        units,
        group_by,
        measure,
        unit_label: unit_label.to_string(),
        count_physical_only,
        count_with_non_physical,
        non_physical_count,
        non_physical_families: non_physical_families.into_iter().collect(),
        material_count_sum_suppressed,
        total_count,
        total_quantity,
        excluded: QtoExcludedCounts {
            demolished: excluded_demolished,
            nested: excluded_nested,
            non_primary_design_option: excluded_design_opt,
            total: excluded_total,
        },
        groups,
        linked_models,
        linked_models_total,
        schedule_cross_check,
        notes,
        markdown_table: md,
    })
}

pub(crate) async fn handle_studio_revit_quantity_takeoff(
    State(state): State<StudioState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, (StatusCode, String)> {
    let _principal = require_studio_role(&state, &headers, Role::Viewer)?;
    let req: RevitQuantityTakeoffRequest =
        serde_json::from_slice(&body).map_err(|_| (StatusCode::BAD_REQUEST, "invalid quantity takeoff payload".to_string()))?;
    let resp = tokio::task::spawn_blocking(move || run_revit_quantity_takeoff_inner(req))
        .await
        .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "internal task execution error".to_string()))?
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    Ok(json_no_store(&resp))
}

// ============================================================================
// #146 POST /api/studio/acoustics/rt60-sti
// ============================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AcousticSurfaceInput {
    pub name: String,
    pub area_m2: f64,
    pub alpha_bands: [f64; 6],
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoomRt60StiRequest {
    pub room_name: String,
    pub volume_m3: f64,
    #[serde(default = "default_space_standard")]
    pub space_standard: String,
    #[serde(default = "default_snr_db")]
    pub snr_db: f64,
    pub surfaces: Vec<AcousticSurfaceInput>,
}

fn default_space_standard() -> String {
    "ansi_s12_60_classroom".to_string()
}

fn default_snr_db() -> f64 {
    15.0
}

#[derive(Debug, Clone, Serialize)]
pub struct OctaveBandRt60Result {
    pub freq_hz: u32,
    pub total_absorption_sabins: f64,
    pub alpha_bar: f64,
    pub air_absorption_4m: f64,
    pub rt60_sabine_s: f64,
    pub rt60_eyring_s: f64,
    pub recommended_model: String,
    pub recommended_rt60_s: f64,
    pub c80_db: f64,
    pub d50_pct: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct RoomRt60StiResponse {
    pub room_name: String,
    pub volume_m3: f64,
    pub total_surface_area_m2: f64,
    pub space_standard: String,
    pub snr_db: f64,
    pub target_rt60_min_s: Option<f64>,
    pub target_rt60_max_s: f64,
    pub speech_band_rt60_avg_s: f64,
    pub compliant: bool,
    pub sti: f64,
    pub sti_rating: String,
    pub sti_method: String,
    pub bands: Vec<OctaveBandRt60Result>,
    pub recommendations: Vec<String>,
}

fn round4(v: f64) -> f64 {
    (v * 10_000.0).round() / 10_000.0
}

pub fn evaluate_room_rt60_sti_inner(req: RoomRt60StiRequest) -> Result<RoomRt60StiResponse, String> {
    let room_name = req.room_name.trim().to_string();
    if room_name.is_empty() || room_name.chars().count() > MAX_ID_CHARS {
        return Err("room_name must be a non-empty string (<= 128 chars)".to_string());
    }
    if !req.volume_m3.is_finite() || req.volume_m3 < MIN_ROOM_VOLUME_M3 || req.volume_m3 > MAX_ROOM_VOLUME_M3 {
        return Err(format!("volume_m3 must be finite and within [{MIN_ROOM_VOLUME_M3}, {MAX_ROOM_VOLUME_M3}]"));
    }
    if !req.snr_db.is_finite() || req.snr_db < -15.0 || req.snr_db > 45.0 {
        return Err("snr_db must be finite and within [-15.0, 45.0]".to_string());
    }
    let std_norm = req.space_standard.trim().to_ascii_lowercase();
    if !matches!(std_norm.as_str(), "ansi_s12_60_classroom" | "iso_3382_3_open_office" | "conference_room") {
        return Err("unsupported space_standard (expected ansi_s12_60_classroom|iso_3382_3_open_office|conference_room)".to_string());
    }
    if req.surfaces.is_empty() || req.surfaces.len() > MAX_ACOUSTIC_SURFACES {
        return Err(format!("surfaces must contain 1..={MAX_ACOUSTIC_SURFACES} entries"));
    }

    let mut total_area = 0.0f64;
    let mut band_absorption = [0.0f64; 6];
    for (idx, s) in req.surfaces.iter().enumerate() {
        check_str_cap("surfaces[].name", &s.name, MAX_NAME_CHARS)?;
        if s.name.trim().is_empty() {
            return Err(format!("surface[{idx}] name must be non-empty"));
        }
        if !s.area_m2.is_finite() || s.area_m2 <= 0.0 || s.area_m2 > MAX_SURFACE_AREA_M2 {
            return Err(format!("surface[{idx}] area_m2 must be finite and within (0, {MAX_SURFACE_AREA_M2}]"));
        }
        total_area += s.area_m2;
        for (b, slot) in band_absorption.iter_mut().enumerate() {
            let a = s.alpha_bands[b];
            if !a.is_finite() || !(0.0..=1.0).contains(&a) {
                return Err(format!("surface[{idx}] alpha_bands[{b}] must be finite and within [0.0, 1.0]"));
            }
            *slot += s.area_m2 * a;
        }
    }
    if !total_area.is_finite() || total_area <= 0.0 {
        return Err("total surface area must be positive and finite".to_string());
    }

    let mut bands = Vec::with_capacity(6);
    let mut mti_weighted_sum = 0.0f64;
    let snr_factor = 1.0 / (1.0 + 10.0f64.powf(-req.snr_db / 10.0));

    for b in 0..6 {
        let a_f = band_absorption[b];
        if a_f <= 1e-9 {
            return Err(format!("band {} Hz has zero total surface absorption (cannot compute finite RT60)", OCTAVE_BANDS_HZ[b]));
        }
        let alpha_bar = (a_f / total_area).clamp(0.0, 1.0);
        let air_4m = AIR_ABSORPTION_4M[b];
        let air_term = air_4m * req.volume_m3;
        let sabine_denom = a_f + air_term;
        let rt60_sabine = (0.161 * req.volume_m3) / sabine_denom;

        // Eyring-Norris: -S * ln(1 - alpha_bar) + 4mV; clamp alpha_bar at 0.9999 to avoid ln(0)
        let alpha_clamped = alpha_bar.min(0.9999);
        let eyring_denom = -total_area * (1.0 - alpha_clamped).ln() + air_term;
        let rt60_eyring = if eyring_denom > 1e-9 { (0.161 * req.volume_m3) / eyring_denom } else { rt60_sabine };

        let (rec_model, rec_rt60) = if alpha_bar < 0.25 { ("sabine", rt60_sabine) } else { ("eyring_norris", rt60_eyring) };

        // ISO 3382-1 diffuse-field analytical C80 & D50 from exponential decay exp(-13.8 * t / T60)
        let decay_80 = (-13.8 * 0.080 / rec_rt60.max(0.01)).exp();
        let c80_db = if decay_80 > 1e-12 && (1.0 - decay_80) > 1e-12 { 10.0 * ((1.0 - decay_80) / decay_80).log10() } else { 30.0 };
        let decay_50 = (-13.8 * 0.050 / rec_rt60.max(0.01)).exp();
        let d50_pct = ((1.0 - decay_50) * 100.0).clamp(0.0, 100.0);

        // IEC 60268-16 MTF across 14 modulation frequencies
        let mut ti_sum = 0.0f64;
        for &fm in &STI_MOD_FREQS_HZ {
            let rev_term = 2.0 * std::f64::consts::PI * fm * rec_rt60 / 13.8;
            let m_f = (1.0 / (1.0 + rev_term * rev_term).sqrt()) * snr_factor;
            let m_clamped = m_f.clamp(1e-6, 1.0 - 1e-6);
            let snr_eff = (10.0 * (m_clamped / (1.0 - m_clamped)).log10()).clamp(-15.0, 15.0);
            let ti = (snr_eff + 15.0) / 30.0;
            ti_sum += ti;
        }
        let mti_band = ti_sum / (STI_MOD_FREQS_HZ.len() as f64);
        mti_weighted_sum += STI_BAND_WEIGHTS[b] * mti_band;

        bands.push(OctaveBandRt60Result {
            freq_hz: OCTAVE_BANDS_HZ[b],
            total_absorption_sabins: round4(a_f),
            alpha_bar: round4(alpha_bar),
            air_absorption_4m: air_4m,
            rt60_sabine_s: round4(rt60_sabine),
            rt60_eyring_s: round4(rt60_eyring),
            recommended_model: rec_model.to_string(),
            recommended_rt60_s: round4(rec_rt60),
            c80_db: round4(c80_db),
            d50_pct: round4(d50_pct),
        });
    }

    // Speech bands: 500 Hz (idx 2), 1000 Hz (idx 3), 2000 Hz (idx 4)
    let speech_avg = (bands[2].recommended_rt60_s + bands[3].recommended_rt60_s + bands[4].recommended_rt60_s) / 3.0;
    let mut recommendations = Vec::new();
    let (target_min, target_max) = match std_norm.as_str() {
        "ansi_s12_60_classroom" => {
            if req.volume_m3 <= 283.0 {
                (None, 0.6)
            } else if req.volume_m3 <= 566.0 {
                (None, 0.7)
            } else {
                recommendations.push(
                    "Room volume exceeds 566 m3 (20,000 ft3): ANSI S12.60 defers large learning spaces to acoustical consultant guidance; using 0.70 s advisory target."
                        .to_string(),
                );
                (None, 0.7)
            }
        }
        "conference_room" => {
            if req.volume_m3 <= 250.0 {
                (None, 0.6)
            } else {
                (None, 0.7)
            }
        }
        _ => (Some(0.4), 0.6), // ISO 3382-3 open-plan office
    };

    let compliant = match target_min {
        Some(lo) => speech_avg >= lo && speech_avg <= target_max,
        None => speech_avg <= target_max,
    };

    let sti = round4(mti_weighted_sum.clamp(0.0, 1.0));
    let sti_rating = if sti >= 0.75 {
        "Excellent"
    } else if sti >= 0.60 {
        "Good"
    } else if sti >= 0.45 {
        "Fair"
    } else if sti >= 0.30 {
        "Poor"
    } else {
        "Bad"
    };

    if speech_avg > target_max {
        recommendations.push(format!(
            "Speech-band RT60 ({speech_avg:.3} s) exceeds {std_norm} limit ({target_max:.2} s); add NRC >= 0.80 acoustic ceiling tiles or wall panels."
        ));
    }
    if let Some(lo) = target_min
        && speech_avg < lo
    {
        recommendations
            .push(format!("Speech-band RT60 ({speech_avg:.3} s) is below {lo:.2} s; room may feel overly dead without sound masking."));
    }
    if sti < 0.60 {
        recommendations.push(
            "STI is below 0.60 ('Good' speech intelligibility threshold); reduce reverberation or improve background SNR.".to_string(),
        );
    }

    Ok(RoomRt60StiResponse {
        room_name,
        volume_m3: req.volume_m3,
        total_surface_area_m2: round4(total_area),
        space_standard: std_norm,
        snr_db: req.snr_db,
        target_rt60_min_s: target_min,
        target_rt60_max_s: target_max,
        speech_band_rt60_avg_s: round4(speech_avg),
        compliant,
        sti,
        sti_rating: sti_rating.to_string(),
        sti_method: "iec_60268_16_6band_simplified_approximation".to_string(),
        bands,
        recommendations,
    })
}

pub(crate) async fn handle_studio_acoustics_rt60_sti(
    State(state): State<StudioState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, (StatusCode, String)> {
    let _principal = require_studio_role(&state, &headers, Role::Viewer)?;
    let req: RoomRt60StiRequest =
        serde_json::from_slice(&body).map_err(|_| (StatusCode::BAD_REQUEST, "invalid acoustics payload".to_string()))?;
    let resp = tokio::task::spawn_blocking(move || evaluate_room_rt60_sti_inner(req))
        .await
        .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "internal task execution error".to_string()))?
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    Ok(json_no_store(&resp))
}

// ============================================================================
// #147 POST /api/studio/ifc43/alignment-rebar-audit
// ============================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ifc43AlignmentRebarAuditRequest {
    pub step_text: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Ifc43AuditIssue {
    pub severity: String,
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Ifc43AlignmentRebarAuditResponse {
    pub valid: bool,
    pub entity_count: usize,
    pub has_projected_crs: bool,
    pub has_map_conversion: bool,
    pub alignment_count: usize,
    pub horizontal_segment_count: usize,
    pub vertical_segment_count: usize,
    pub has_zero_length_terminator: bool,
    pub linear_placement_chain_complete: bool,
    pub rebar_total_count: usize,
    pub rebar_14_slot_valid_count: usize,
    pub error_count: usize,
    pub warning_count: usize,
    pub issues: Vec<Ifc43AuditIssue>,
}

fn strip_step_comments(input: &str) -> Result<String, String> {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    let mut in_str = false;
    while i < bytes.len() {
        if !in_str && i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            i += 2;
            let mut closed = false;
            while i + 1 < bytes.len() {
                if bytes[i] == b'*' && bytes[i + 1] == b'/' {
                    i += 2;
                    closed = true;
                    break;
                }
                i += 1;
            }
            if !closed {
                return Err("unclosed STEP block comment (/* without matching */)".to_string());
            }
            out.push(' ');
            continue;
        }
        if bytes[i] == b'\'' {
            out.push('\'');
            if in_str && i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                out.push('\'');
                i += 2;
                continue;
            }
            in_str = !in_str;
            i += 1;
            continue;
        }
        let ch = input[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }
    if in_str {
        return Err("unclosed STEP string literal (')".to_string());
    }
    Ok(out)
}

fn split_step_top_level_args(args: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut cur = String::new();
    let mut depth = 0usize;
    let mut in_str = false;
    let mut chars = args.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\'' {
            cur.push(ch);
            if in_str && chars.peek() == Some(&'\'') {
                if let Some(esc) = chars.next() {
                    cur.push(esc);
                }
            } else {
                in_str = !in_str;
            }
            continue;
        }
        if !in_str {
            if ch == '(' {
                depth += 1;
            } else if ch == ')' {
                depth = depth.saturating_sub(1);
            } else if ch == ',' && depth == 0 {
                parts.push(cur.trim().to_string());
                cur.clear();
                continue;
            }
        }
        cur.push(ch);
    }
    if !cur.trim().is_empty() || !parts.is_empty() {
        parts.push(cur.trim().to_string());
    }
    parts
}

fn extract_step_refs(s: &str) -> Vec<u64> {
    let mut refs = Vec::new();
    let bytes = s.as_bytes();
    let mut i = 0usize;
    let mut in_str = false;
    while i < bytes.len() {
        if bytes[i] == b'\'' {
            if in_str && i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                i += 2;
                continue;
            }
            in_str = !in_str;
            i += 1;
            continue;
        }
        if !in_str && bytes[i] == b'#' {
            i += 1;
            let start = i;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            if i > start
                && let Ok(id) = s[start..i].parse::<u64>()
            {
                refs.push(id);
            }
            continue;
        }
        i += 1;
    }
    refs
}

pub fn audit_ifc43_alignment_rebar_inner(req: Ifc43AlignmentRebarAuditRequest) -> Result<Ifc43AlignmentRebarAuditResponse, String> {
    if req.step_text.trim().is_empty() || req.step_text.len() > MAX_IFC43_STEP_BYTES {
        return Err(format!("step_text must be non-empty and <= {MAX_IFC43_STEP_BYTES} bytes"));
    }

    let cleaned = strip_step_comments(&req.step_text)?;
    // Split on top-level ';' outside strings
    let mut statements: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut in_str = false;
    let mut chars = cleaned.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\'' {
            cur.push(ch);
            if in_str && chars.peek() == Some(&'\'') {
                if let Some(esc) = chars.next() {
                    cur.push(esc);
                }
            } else {
                in_str = !in_str;
            }
            continue;
        }
        if !in_str && ch == ';' {
            let trimmed = cur.trim();
            if !trimmed.is_empty() {
                statements.push(trimmed.to_string());
            }
            cur.clear();
            continue;
        }
        cur.push(ch);
    }
    if in_str {
        return Err("unclosed STEP string literal (')".to_string());
    }
    if !cur.trim().is_empty() {
        return Err("unterminated STEP statement (missing trailing ';')".to_string());
    }

    let mut issues: Vec<Ifc43AuditIssue> = Vec::new();
    let mut entities: BTreeMap<u64, (String, Vec<String>)> = BTreeMap::new();
    for stmt in &statements {
        if !stmt.starts_with('#') {
            continue;
        }
        let Some((lhs, rhs)) = stmt.split_once('=') else {
            continue;
        };
        let Ok(id) = lhs.trim().trim_start_matches('#').parse::<u64>() else {
            continue;
        };
        let rhs_t = rhs.trim();
        let Some(open_idx) = rhs_t.find('(') else {
            continue;
        };
        let Some(close_idx) = rhs_t.rfind(')') else {
            continue;
        };
        if close_idx <= open_idx {
            continue;
        }
        let etype = rhs_t[..open_idx].trim().to_ascii_uppercase();
        let args = split_step_top_level_args(&rhs_t[open_idx + 1..close_idx]);
        if !entities.contains_key(&id) && entities.len() >= MAX_IFC43_ENTITIES {
            return Err(format!("STEP payload exceeds maximum of {MAX_IFC43_ENTITIES} entities"));
        }
        if entities.insert(id, (etype, args)).is_some() {
            issues.push(Ifc43AuditIssue {
                severity: "warning".to_string(),
                code: "DUPLICATE_ENTITY_ID".to_string(),
                message: format!("#{id} is defined more than once in STEP payload; later definition overwrote earlier one"),
            });
        }
    }

    let mut has_projected_crs = false;
    let mut has_map_conversion = false;
    let mut alignment_ids: BTreeSet<u64> = BTreeSet::new();
    let mut layout_ids: BTreeSet<u64> = BTreeSet::new();
    let mut horiz_seg_count = 0usize;
    let mut vert_seg_count = 0usize;
    let mut horiz_zero_found = false;
    let mut vert_zero_found = false;
    let mut seg_is_zero_len: BTreeMap<u64, bool> = BTreeMap::new();
    let mut alignment_seg_design: BTreeMap<u64, u64> = BTreeMap::new();
    let mut nests_map: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
    let mut point_by_dist_ids: BTreeSet<u64> = BTreeSet::new();
    let mut axis2_linear_loc: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
    let mut linear_placement_rel: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
    let mut rebar_total_count = 0usize;
    let mut rebar_14_slot_valid_count = 0usize;

    for (&id, (etype, args)) in &entities {
        match etype.as_str() {
            "IFCPROJECTEDCRS" => has_projected_crs = true,
            "IFCMAPCONVERSION" => {
                has_map_conversion = true;
                if args.len() != 8 {
                    issues.push(Ifc43AuditIssue {
                        severity: "error".to_string(),
                        code: "MAP_CONVERSION_ARITY".to_string(),
                        message: format!("#{id} IFCMAPCONVERSION must have exactly 8 attributes (found {})", args.len()),
                    });
                } else {
                    if args[5] != "$" || args[6] != "$" {
                        let x_ab = args[5].parse::<f64>().ok();
                        let x_ord = args[6].parse::<f64>().ok();
                        match (x_ab, x_ord) {
                            (Some(xa), Some(xo)) if xa.is_finite() && xo.is_finite() => {
                                let norm = (xa * xa + xo * xo).sqrt();
                                if !norm.is_finite() || (norm - 1.0).abs() > 1e-3 {
                                    issues.push(Ifc43AuditIssue {
                                        severity: "error".to_string(),
                                        code: "MAP_CONVERSION_NON_UNIT_ROTATION".to_string(),
                                        message: format!(
                                            "#{id} IFCMAPCONVERSION (XAxisAbscissa, XAxisOrdinate) must form a unit vector (norm={norm:.4})"
                                        ),
                                    });
                                }
                            }
                            _ => {
                                issues.push(Ifc43AuditIssue {
                                    severity: "error".to_string(),
                                    code: "MAP_CONVERSION_INVALID_ROTATION".to_string(),
                                    message: format!("#{id} IFCMAPCONVERSION (XAxisAbscissa, XAxisOrdinate) must be finite numbers"),
                                });
                            }
                        }
                    }
                    if args[7] != "$" {
                        match args[7].parse::<f64>() {
                            Ok(sc) if sc.is_finite() && sc > 0.0 => {}
                            _ => {
                                issues.push(Ifc43AuditIssue {
                                    severity: "error".to_string(),
                                    code: "MAP_CONVERSION_INVALID_SCALE".to_string(),
                                    message: format!("#{id} IFCMAPCONVERSION Scale must be a positive finite number"),
                                });
                            }
                        }
                    }
                }
            }
            "IFCALIGNMENT" => {
                alignment_ids.insert(id);
            }
            "IFCALIGNMENTHORIZONTAL" | "IFCALIGNMENTVERTICAL" => {
                layout_ids.insert(id);
            }
            "IFCALIGNMENTSEGMENT" => {
                if let Some(design_arg) = args.get(7)
                    && let Some(&design_ref) = extract_step_refs(design_arg).first()
                {
                    alignment_seg_design.insert(id, design_ref);
                }
            }
            "IFCALIGNMENTHORIZONTALSEGMENT" => {
                horiz_seg_count += 1;
                // Attribute 7 (0-indexed 6) is SegmentLength
                let is_zero = args.get(6).and_then(|s| s.parse::<f64>().ok()).is_some_and(|v| v.is_finite() && v.abs() < 1e-9);
                seg_is_zero_len.insert(id, is_zero);
                if is_zero {
                    horiz_zero_found = true;
                }
            }
            "IFCALIGNMENTVERTICALSEGMENT" => {
                vert_seg_count += 1;
                // Attribute 4 (0-indexed 3) is HorizontalLength
                let is_zero = args.get(3).and_then(|s| s.parse::<f64>().ok()).is_some_and(|v| v.is_finite() && v.abs() < 1e-9);
                seg_is_zero_len.insert(id, is_zero);
                if is_zero {
                    vert_zero_found = true;
                }
            }
            "IFCRELNESTS" => {
                if args.len() >= 6 {
                    let relating = extract_step_refs(&args[4]);
                    let related = extract_step_refs(&args[5]);
                    for r in relating {
                        nests_map.entry(r).or_default().extend(related.iter().copied());
                    }
                }
            }
            "IFCPOINTBYDISTANCEEXPRESSION" => {
                point_by_dist_ids.insert(id);
            }
            "IFCAXIS2PLACEMENTLINEAR" => {
                let loc_refs = args.first().map(|a| extract_step_refs(a)).unwrap_or_default();
                axis2_linear_loc.insert(id, loc_refs);
            }
            "IFCLINEARPLACEMENT" => {
                let rel_refs = args.get(1).map(|a| extract_step_refs(a)).unwrap_or_default();
                linear_placement_rel.insert(id, rel_refs);
            }
            "IFCREINFORCINGBAR" => {
                rebar_total_count += 1;
                if args.len() != 14 {
                    issues.push(Ifc43AuditIssue {
                        severity: "error".to_string(),
                        code: "REBAR_14_SLOT_ARITY".to_string(),
                        message: format!("#{id} IFCREINFORCINGBAR must have 14 ISO 16739-1:2024 attributes (found {})", args.len()),
                    });
                } else {
                    let mut bar_ok = true;
                    for (slot_idx, slot_name) in [(9, "NominalDiameter"), (10, "CrossSectionArea"), (11, "BarLength")] {
                        if args[slot_idx] != "$" {
                            match args[slot_idx].parse::<f64>() {
                                Ok(v) if v.is_finite() && v > 0.0 => {}
                                _ => {
                                    bar_ok = false;
                                    issues.push(Ifc43AuditIssue {
                                        severity: "error".to_string(),
                                        code: "REBAR_INVALID_ATTRIBUTE".to_string(),
                                        message: format!("#{id} IFCREINFORCINGBAR {slot_name} must be a positive finite number"),
                                    });
                                }
                            }
                        }
                    }
                    if args[12] != "$" && !(args[12].starts_with('.') && args[12].ends_with('.') && args[12].len() > 2) {
                        bar_ok = false;
                        issues.push(Ifc43AuditIssue {
                            severity: "error".to_string(),
                            code: "REBAR_INVALID_ATTRIBUTE".to_string(),
                            message: format!("#{id} IFCREINFORCINGBAR PredefinedType must be a valid STEP enum literal"),
                        });
                    }
                    if bar_ok {
                        rebar_14_slot_valid_count += 1;
                    }
                }
            }
            _ => {}
        }
    }

    // Check IFCRELAGGREGATES misuse on alignment entities (must use IFCRELNESTS!)
    for (&id, (etype, args)) in &entities {
        if etype == "IFCRELAGGREGATES" && args.len() >= 6 {
            let relating_refs = extract_step_refs(&args[4]);
            let related_refs = extract_step_refs(&args[5]);
            let touches_alignment = relating_refs.iter().any(|r| alignment_ids.contains(r) || layout_ids.contains(r))
                || related_refs.iter().any(|r| layout_ids.contains(r));
            if touches_alignment {
                issues.push(Ifc43AuditIssue {
                    severity: "error".to_string(),
                    code: "ALIGNMENT_USES_AGGREGATES_INSTEAD_OF_NESTS".to_string(),
                    message: format!(
                        "#{id} IFCRELAGGREGATES illegally links alignment/layout entities; ISO 16739-1:2024 mandates IFCRELNESTS"
                    ),
                });
            }
        }
    }

    // Verify IFCRELNESTS links alignments to layouts when both exist
    if !alignment_ids.is_empty() && !layout_ids.is_empty() {
        let any_align_nests_layout =
            alignment_ids.iter().any(|aid| nests_map.get(aid).is_some_and(|kids| kids.iter().any(|k| layout_ids.contains(k))));
        if !any_align_nests_layout {
            issues.push(Ifc43AuditIssue {
                severity: "error".to_string(),
                code: "MISSING_ALIGNMENT_REL_NESTS".to_string(),
                message: "IFCALIGNMENT and alignment layouts are present without an IFCRELNESTS relationship linking them".to_string(),
            });
        }
    }

    // Verify per-layout zero-length terminator at the final nested segment (fallback to per-type check if un-nested)
    let mut nested_layouts_checked = 0usize;
    let mut all_nested_layouts_terminated = true;
    for &lid in &layout_ids {
        if let Some(kids) = nests_map.get(&lid)
            && !kids.is_empty()
        {
            nested_layouts_checked += 1;
            let last_kid = *kids.last().unwrap_or(&0);
            let target_seg = alignment_seg_design.get(&last_kid).copied().unwrap_or(last_kid);
            let last_is_zero = seg_is_zero_len.get(&target_seg).copied().unwrap_or(false);
            if !last_is_zero {
                all_nested_layouts_terminated = false;
                issues.push(Ifc43AuditIssue {
                    severity: "error".to_string(),
                    code: "MISSING_ZERO_LENGTH_TERMINATOR".to_string(),
                    message: format!("Alignment layout #{lid} final nested segment #{last_kid} is not a mandatory zero-length terminator"),
                });
            }
        }
    }

    let has_zero_length_terminator = if nested_layouts_checked > 0 {
        all_nested_layouts_terminated
    } else if horiz_seg_count + vert_seg_count > 0 {
        let h_ok = horiz_seg_count == 0 || horiz_zero_found;
        let v_ok = vert_seg_count == 0 || vert_zero_found;
        h_ok && v_ok
    } else {
        false
    };

    if nested_layouts_checked == 0 && !alignment_ids.is_empty() && (horiz_seg_count + vert_seg_count > 0) && !has_zero_length_terminator {
        issues.push(Ifc43AuditIssue {
            severity: "error".to_string(),
            code: "MISSING_ZERO_LENGTH_TERMINATOR".to_string(),
            message: "Alignment layout is missing the mandatory zero-length terminating segment (SegmentLength/HorizontalLength = 0.)"
                .to_string(),
        });
    }
    if has_map_conversion && !has_projected_crs {
        issues.push(Ifc43AuditIssue {
            severity: "warning".to_string(),
            code: "MAP_CONVERSION_WITHOUT_PROJECTED_CRS".to_string(),
            message: "IFCMAPCONVERSION present without an IFCPROJECTEDCRS entity in the same STEP fragment".to_string(),
        });
    }

    let any_linear_entity = !point_by_dist_ids.is_empty() || !axis2_linear_loc.is_empty() || !linear_placement_rel.is_empty();
    let linear_placement_chain_complete = linear_placement_rel.values().any(|rel_ids| {
        rel_ids
            .iter()
            .any(|ax_id| axis2_linear_loc.get(ax_id).is_some_and(|loc_ids| loc_ids.iter().any(|pt_id| point_by_dist_ids.contains(pt_id))))
    });
    if any_linear_entity && !linear_placement_chain_complete {
        issues.push(Ifc43AuditIssue {
            severity: "warning".to_string(),
            code: "INCOMPLETE_LINEAR_PLACEMENT_CHAIN".to_string(),
            message: "Incomplete or unlinked IFCLINEARPLACEMENT 3-entity chain (requires IFCLINEARPLACEMENT -> IFCAXIS2PLACEMENTLINEAR -> IFCPOINTBYDISTANCEEXPRESSION)".to_string(),
        });
    }

    let error_count = issues.iter().filter(|i| i.severity == "error").count();
    let warning_count = issues.iter().filter(|i| i.severity == "warning").count();

    Ok(Ifc43AlignmentRebarAuditResponse {
        valid: error_count == 0,
        entity_count: entities.len(),
        has_projected_crs,
        has_map_conversion,
        alignment_count: alignment_ids.len(),
        horizontal_segment_count: horiz_seg_count,
        vertical_segment_count: vert_seg_count,
        has_zero_length_terminator,
        linear_placement_chain_complete,
        rebar_total_count,
        rebar_14_slot_valid_count,
        error_count,
        warning_count,
        issues,
    })
}

pub(crate) async fn handle_studio_ifc43_alignment_rebar_audit(
    State(state): State<StudioState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, (StatusCode, String)> {
    let _principal = require_studio_role(&state, &headers, Role::Viewer)?;
    let req: Ifc43AlignmentRebarAuditRequest =
        serde_json::from_slice(&body).map_err(|_| (StatusCode::BAD_REQUEST, "invalid IFC4X3 audit payload".to_string()))?;
    let resp = tokio::task::spawn_blocking(move || audit_ifc43_alignment_rebar_inner(req))
        .await
        .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "internal task execution error".to_string()))?
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    Ok(json_no_store(&resp))
}

// ============================================================================
// #148 POST /api/studio/rvt/forensics-grade
// ============================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RvtElemTableInput {
    pub record_count: u32,
    pub payload_bytes: u64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RvtStreamProbeInput {
    pub name: String,
    pub raw_bytes: u64,
    #[serde(default)]
    pub header_hex: Option<String>,
    #[serde(default)]
    pub parsed_format_year: bool,
    #[serde(default)]
    pub parsed_revit_build: bool,
    #[serde(default)]
    pub semantic_records_parsed: usize,
    #[serde(default)]
    pub gstep_marker_count: usize,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RvtForensicsGradeRequest {
    pub file_name: String,
    #[serde(default = "default_cfb_magic")]
    pub cfb_magic_hex: String,
    pub major_version: u16,
    pub sector_shift: u16,
    #[serde(default)]
    pub episode_guid_hex: Option<String>,
    #[serde(default)]
    pub sample_element_id: Option<i64>,
    #[serde(default)]
    pub elem_table: Option<RvtElemTableInput>,
    pub streams: Vec<RvtStreamProbeInput>,
}

fn default_cfb_magic() -> String {
    "D0CF11E0A1B11AE1".to_string()
}

#[derive(Debug, Clone, Serialize)]
pub struct RvtStreamDepagingSummary {
    pub raw_bytes: u64,
    pub checksum_paged: bool,
    pub full_pages: u64,
    pub stripped_ecc_bytes: u64,
    pub payload_bytes: u64,
    pub compression_framing: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct RvtForensicsGradeResponse {
    pub file_name: String,
    pub cfb_valid: bool,
    pub sector_size_bytes: u32,
    pub elem_table_stride: String,
    pub synthesized_unique_id: Option<String>,
    pub stream_grades: BTreeMap<String, String>,
    pub depaging_summary: BTreeMap<String, RvtStreamDepagingSummary>,
    pub notes: Vec<String>,
}

fn decode_hex_bytes(raw: &str) -> Result<Vec<u8>, String> {
    if raw.len() > MAX_HEX_CHARS * 4 {
        return Err("hex byte string exceeds maximum length".to_string());
    }
    let mut cleaned = String::with_capacity(raw.len().min(MAX_HEX_CHARS));
    for ch in raw.chars() {
        if ch.is_ascii_whitespace() {
            continue;
        }
        if cleaned.len() >= MAX_HEX_CHARS || !ch.is_ascii_hexdigit() {
            return Err("invalid hex byte string".to_string());
        }
        cleaned.push(ch);
    }
    if !cleaned.len().is_multiple_of(2) {
        return Err("invalid hex byte string".to_string());
    }
    let mut out = Vec::with_capacity(cleaned.len() / 2);
    for pair in cleaned.as_bytes().as_chunks::<2>().0 {
        let s = std::str::from_utf8(pair).map_err(|_| "invalid hex utf8".to_string())?;
        let b = u8::from_str_radix(s, 16).map_err(|_| "invalid hex byte".to_string())?;
        out.push(b);
    }
    Ok(out)
}

fn format_ms_dtyp_guid(b: &[u8]) -> String {
    let d1 = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    let d2 = u16::from_le_bytes([b[4], b[5]]);
    let d3 = u16::from_le_bytes([b[6], b[7]]);
    format!(
        "{d1:08x}-{d2:04x}-{d3:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]
    )
}

fn detect_compression_framing(header: &[u8]) -> &'static str {
    if header.len() >= 4 && header[0] == 0x04 && header[1] == 0x22 && header[2] == 0x4D && header[3] == 0x18 {
        return "lz4_frame";
    }
    if header.len() >= 3 && header[0] == 0x1F && header[1] == 0x8B && header[2] == 0x08 {
        return "gzip_or_truncated_gzip";
    }
    if header.len() >= 2 {
        let cmf = header[0];
        let flg = header[1];
        let cm = cmf & 0x0F;
        let cinfo = cmf >> 4;
        if cm == 8 && cinfo <= 7 && ((cmf as u16) * 256 + (flg as u16)).is_multiple_of(31) {
            return "rfc1950_zlib";
        }
    }
    "uncompressed_or_unknown"
}

fn is_checksum_paged_stream(name: &str) -> bool {
    name.starts_with("Partitions/") || name.starts_with("Global/") || name == "Formats/Latest"
}

fn stream_class_key(name: &str) -> Option<&'static str> {
    if name == "BasicFileInfo" {
        Some("BasicFileInfo")
    } else if name == "Global/ElemTable" {
        Some("Global/ElemTable")
    } else if name == "Formats/Latest" {
        Some("Formats/Latest")
    } else if name == "Global/PartitionTable" {
        Some("Global/PartitionTable")
    } else if name == "Global/History" {
        Some("Global/History")
    } else if name.starts_with("Partitions/") {
        Some("Partitions/*")
    } else if name == "PartAtom" {
        Some("PartAtom")
    } else {
        None
    }
}

fn grade_rank(g: &str) -> u8 {
    match g {
        "Full" => 3,
        "Partial" => 2,
        "Detected" => 1,
        _ => 0,
    }
}

pub fn grade_rvt_stream_forensics_inner(req: RvtForensicsGradeRequest) -> Result<RvtForensicsGradeResponse, String> {
    let file_name = req.file_name.trim().to_string();
    if file_name.is_empty() || file_name.chars().count() > MAX_NAME_CHARS {
        return Err("file_name must be a non-empty string (<= 256 chars)".to_string());
    }
    if req.streams.is_empty() || req.streams.len() > MAX_RVT_STREAMS {
        return Err(format!("streams must contain 1..={MAX_RVT_STREAMS} entries"));
    }
    let magic = decode_hex_bytes(&req.cfb_magic_hex)?;
    if magic.len() != 8 {
        return Err("cfb_magic_hex must decode to exactly 8 bytes".to_string());
    }
    let magic_ok = magic == [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];
    let version_shift_ok = (req.major_version == 3 && req.sector_shift == 9) || (req.major_version == 4 && req.sector_shift == 12);
    let cfb_valid = magic_ok && version_shift_ok;
    let sector_size_bytes: u32 = match req.sector_shift {
        9 => 512,
        12 => 4096,
        _ => 0,
    };

    let elem_table_stride = if let Some(ref et) = req.elem_table {
        if et.record_count > 100_000_000 {
            return Err("elem_table.record_count exceeds maximum of 100000000".to_string());
        }
        if et.payload_bytes > MAX_RAW_STREAM_BYTES {
            return Err(format!("elem_table.payload_bytes exceeds maximum of {MAX_RAW_STREAM_BYTES}"));
        }
        if et.record_count == 0 {
            "Unknown(0)".to_string()
        } else {
            let cnt = et.record_count as u64;
            if et.payload_bytes % cnt == 0 && cnt <= et.payload_bytes / 12 {
                match et.payload_bytes / cnt {
                    12 => "Compact12".to_string(),
                    28 => "Legacy28".to_string(),
                    40 => "Revit2024Plus40".to_string(),
                    other => format!("Unknown({other})"),
                }
            } else {
                "Unknown(unaligned)".to_string()
            }
        }
    } else {
        "NotProvided".to_string()
    };

    let synthesized_unique_id = if let Some(ref ghex) = req.episode_guid_hex {
        let gbytes = decode_hex_bytes(ghex)?;
        if gbytes.len() != 16 {
            return Err("episode_guid_hex must decode to exactly 16 bytes (MS-DTYP GUID)".to_string());
        }
        let guid_str = format_ms_dtyp_guid(&gbytes);
        let eid = req.sample_element_id.unwrap_or(0);
        if (0..=u32::MAX as i64).contains(&eid) {
            Some(format!("{guid_str}-{:08x}", eid as u32))
        } else if eid > u32::MAX as i64 {
            Some(format!("{guid_str}-{:016x}", eid as u64))
        } else {
            Some(format!("{guid_str}-neg-{:016x}", eid.unsigned_abs()))
        }
    } else {
        None
    };

    let mut stream_grades: BTreeMap<String, String> = BTreeMap::new();
    for cls in
        ["BasicFileInfo", "Global/ElemTable", "Formats/Latest", "Global/PartitionTable", "Global/History", "Partitions/*", "PartAtom"]
    {
        stream_grades.insert(cls.to_string(), "None".to_string());
    }

    let mut depaging_summary: BTreeMap<String, RvtStreamDepagingSummary> = BTreeMap::new();
    for (idx, sp) in req.streams.iter().enumerate() {
        check_str_cap("streams[].name", &sp.name, MAX_NAME_CHARS)?;
        let sname = sp.name.trim();
        if sname.is_empty() {
            return Err(format!("streams[{idx}] name must be non-empty"));
        }
        if sp.raw_bytes > MAX_RAW_STREAM_BYTES {
            return Err(format!("streams[{idx}] raw_bytes exceeds maximum of {MAX_RAW_STREAM_BYTES}"));
        }

        if depaging_summary.contains_key(sname) {
            return Err(format!("duplicate stream name at streams[{idx}]"));
        }

        let paged = is_checksum_paged_stream(sname);
        let (full_pages, stripped_ecc_bytes, payload_bytes) = if paged {
            let pages = sp.raw_bytes / REVIT_PAGE_TOTAL;
            let rem = sp.raw_bytes % REVIT_PAGE_TOTAL;
            let rem_payload = rem.min(REVIT_PAGE_PAYLOAD);
            let rem_ecc = rem.saturating_sub(REVIT_PAGE_PAYLOAD);
            let ecc = pages.saturating_mul(REVIT_PAGE_ECC).saturating_add(rem_ecc);
            let payload = pages.saturating_mul(REVIT_PAGE_PAYLOAD).saturating_add(rem_payload);
            (pages, ecc, payload)
        } else {
            (0, 0, sp.raw_bytes)
        };

        let framing = if let Some(ref hhex) = sp.header_hex {
            let hbytes = decode_hex_bytes(hhex)?;
            detect_compression_framing(&hbytes)
        } else {
            "uncompressed_or_unknown"
        };

        depaging_summary.insert(
            sname.to_string(),
            RvtStreamDepagingSummary {
                raw_bytes: sp.raw_bytes,
                checksum_paged: paged,
                full_pages,
                stripped_ecc_bytes,
                payload_bytes,
                compression_framing: framing.to_string(),
            },
        );

        if let Some(cls) = stream_class_key(sname) {
            let grade = match cls {
                "BasicFileInfo" => {
                    if sp.parsed_format_year || sp.parsed_revit_build {
                        "Full"
                    } else if sp.raw_bytes > 0 {
                        "Detected"
                    } else {
                        "None"
                    }
                }
                "Partitions/*" => {
                    if sp.semantic_records_parsed > 0 {
                        "Full"
                    } else if sp.gstep_marker_count > 0 {
                        "Partial"
                    } else if sp.raw_bytes > 0 {
                        "Detected"
                    } else {
                        "None"
                    }
                }
                _ => {
                    if sp.semantic_records_parsed > 0 {
                        "Full"
                    } else if sp.raw_bytes > 0 {
                        "Detected"
                    } else {
                        "None"
                    }
                }
            };
            let cur = stream_grades.get(cls).map(String::as_str).unwrap_or("None");
            if grade_rank(grade) > grade_rank(cur) {
                stream_grades.insert(cls.to_string(), grade.to_string());
            }
        }
    }

    let mut notes = vec![
        "Graded strictly by semantic decoding depth (Full | Partial | Detected | None); byte-percentage coverage is intentionally omitted."
            .to_string(),
    ];
    if !cfb_valid {
        notes.push("MS-CFB header failed magic (D0 CF 11 E0 A1 B1 1A E1) or version/sector_shift (v3/9 or v4/12) check.".to_string());
    }

    Ok(RvtForensicsGradeResponse {
        file_name,
        cfb_valid,
        sector_size_bytes,
        elem_table_stride,
        synthesized_unique_id,
        stream_grades,
        depaging_summary,
        notes,
    })
}

pub(crate) async fn handle_studio_rvt_forensics_grade(
    State(state): State<StudioState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, (StatusCode, String)> {
    let _principal = require_studio_role(&state, &headers, Role::Viewer)?;
    let req: RvtForensicsGradeRequest =
        serde_json::from_slice(&body).map_err(|_| (StatusCode::BAD_REQUEST, "invalid RVT forensics payload".to_string()))?;
    let resp = tokio::task::spawn_blocking(move || grade_rvt_stream_forensics_inner(req))
        .await
        .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "internal task execution error".to_string()))?
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    Ok(json_no_store(&resp))
}
