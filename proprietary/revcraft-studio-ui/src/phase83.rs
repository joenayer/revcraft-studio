//! Phase 83 — Revit Commissioning, Handover & Facilities FM Suite (`249 -> 252` MCP tools).
//!
//! - Functional Performance Testing & Cx (`CX`): `GET/POST/DELETE /api/studio/fm/commissioning`,
//!   MCP `#250 revcraft_manage_commissioning_tests` (ASHRAE Guideline 0 / Guideline 1.1
//!   commissioning test scripts, setpoint tolerances, trend stabilization, CxA witness, and
//!   pass/conditional/fail deficiency tracking).
//! - COBie Asset Handover & O&M Schedules (`OM`): `GET/POST/DELETE /api/studio/fm/cobie-handover`,
//!   MCP `#251 revcraft_manage_cobie_handover` (COBie 2.4 10-sheet schema, asset/component serial
//!   & barcode tagging, parts/labor warranty duration, spare parts, and O&M manual/training
//!   handover readiness).
//! - Preventive Maintenance & Lifecycle Replacement (`PM`): `GET/POST/DELETE /api/studio/fm/preventive-maintenance`,
//!   MCP `#252 revcraft_manage_preventive_maintenance` (ASHRAE Equipment Service Life / ISO 55000 /
//!   ASHRAE Std 180 PM interval, compliance, remaining useful life RUL, Asset Condition Index, and
//!   annualized capital replacement reserve checks).

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use revcraft_cloud_workshare::Role;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{StudioCommand, StudioState, require_studio_role};

fn ensure_editor(role: Role) -> Result<(), (StatusCode, String)> {
    if matches!(role, Role::Viewer) {
        return Err((StatusCode::FORBIDDEN, "Editor or Owner role required".to_string()));
    }
    Ok(())
}

const MAX_COMMISSIONING_TESTS: usize = 512;
const MAX_COBIE_HANDOVER_RECORDS: usize = 512;
const MAX_PM_PLANS: usize = 512;
const MAX_NAME_LEN: usize = 120;

fn validate_text(raw: &str, label: &str) -> Result<String, (StatusCode, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_NAME_LEN {
        return Err((StatusCode::BAD_REQUEST, format!("{label} must be 1..={MAX_NAME_LEN} chars")));
    }
    Ok(trimmed.to_string())
}

fn check_finite_range(v: f64, min: f64, max: f64, field: &str) -> Result<f64, (StatusCode, String)> {
    if !v.is_finite() || v < min || v > max {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must be finite in [{min}, {max}]")));
    }
    Ok(v)
}

fn default_test_stage() -> String {
    "functional_performance".to_string()
}

fn default_stabilization_min() -> f64 {
    15.0
}

fn default_true() -> bool {
    true
}

fn default_warranty_months() -> u32 {
    12
}

fn default_min_spares() -> u32 {
    1
}

fn default_cobie_sheets() -> u32 {
    10
}

fn default_criticality() -> String {
    "essential".to_string()
}

fn default_pm_compliance() -> f64 {
    95.0
}

fn default_condition_index() -> f64 {
    85.0
}

// ============================================================================
// 1. Functional Performance Testing & Cx (CX, #250)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CommissioningTest {
    pub id: u32,
    pub name: String,
    pub system_discipline: String,
    pub test_stage: String,
    pub equipment_tag: String,
    pub test_parameter: String,
    pub setpoint_value: f64,
    pub measured_value: f64,
    pub tolerance_abs: f64,
    pub deviation_abs: f64,
    pub stabilization_min: f64,
    pub min_stabilization_min: f64,
    pub open_deficiencies: u32,
    pub critical_deficiencies: u32,
    pub witnessed_by_cxa: bool,
    pub tolerance_ok: bool,
    pub stabilization_ok: bool,
    pub deficiency_ok: bool,
    pub witness_ok: bool,
    pub test_status: String,
    pub code_compliant: bool,
    pub warnings: Vec<String>,
    pub locked: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateCommissioningTestRequest {
    pub name: String,
    pub system_discipline: String,
    #[serde(default = "default_test_stage")]
    pub test_stage: String,
    pub equipment_tag: String,
    pub test_parameter: String,
    pub setpoint_value: f64,
    pub measured_value: f64,
    pub tolerance_abs: f64,
    #[serde(default = "default_stabilization_min")]
    pub stabilization_min: f64,
    #[serde(default = "default_stabilization_min")]
    pub min_stabilization_min: f64,
    #[serde(default)]
    pub open_deficiencies: u32,
    #[serde(default)]
    pub critical_deficiencies: u32,
    #[serde(default = "default_true")]
    pub witnessed_by_cxa: bool,
    #[serde(default)]
    pub locked: bool,
}

fn normalize_discipline(raw: &str) -> Result<String, (StatusCode, String)> {
    let s = raw.trim().to_ascii_lowercase();
    match s.as_str() {
        "hvac" | "electrical" | "plumbing" | "fire_life_safety" | "building_automation" | "envelope" => Ok(s),
        _ => Err((
            StatusCode::BAD_REQUEST,
            "system_discipline must be one of: hvac, electrical, plumbing, fire_life_safety, building_automation, envelope".to_string(),
        )),
    }
}

fn normalize_test_stage(raw: &str) -> Result<String, (StatusCode, String)> {
    let s = raw.trim().to_ascii_lowercase();
    match s.as_str() {
        "pre_functional" | "functional_performance" | "integrated_systems" | "seasonal_deferred" => Ok(s),
        _ => Err((
            StatusCode::BAD_REQUEST,
            "test_stage must be one of: pre_functional, functional_performance, integrated_systems, seasonal_deferred".to_string(),
        )),
    }
}

fn build_commissioning_test(id: u32, req: &CreateCommissioningTestRequest) -> Result<CommissioningTest, (StatusCode, String)> {
    let name = validate_text(&req.name, "Commissioning test name")?;
    let system_discipline = normalize_discipline(&req.system_discipline)?;
    let test_stage = normalize_test_stage(&req.test_stage)?;
    let equipment_tag = validate_text(&req.equipment_tag, "equipment_tag")?;
    let test_parameter = validate_text(&req.test_parameter, "test_parameter")?;
    let setpoint_value = check_finite_range(req.setpoint_value, -1_000.0, 100_000.0, "setpoint_value")?;
    let measured_value = check_finite_range(req.measured_value, -1_000.0, 100_000.0, "measured_value")?;
    let tolerance_abs = check_finite_range(req.tolerance_abs, 0.001, 10_000.0, "tolerance_abs")?;
    let stabilization_min = check_finite_range(req.stabilization_min, 0.0, 1_440.0, "stabilization_min")?;
    let min_stabilization_min = check_finite_range(req.min_stabilization_min, 0.0, 1_440.0, "min_stabilization_min")?;
    if req.open_deficiencies > 500 || req.critical_deficiencies > 500 {
        return Err((StatusCode::BAD_REQUEST, "deficiency counts must be <= 500".to_string()));
    }
    if req.critical_deficiencies > req.open_deficiencies {
        return Err((StatusCode::BAD_REQUEST, "critical_deficiencies cannot exceed open_deficiencies".to_string()));
    }

    let deviation_abs = (measured_value - setpoint_value).abs();
    let tolerance_ok = deviation_abs <= tolerance_abs + 1e-6;
    let stabilization_ok = stabilization_min >= min_stabilization_min - 1e-6;
    let deficiency_ok = req.open_deficiencies == 0 && req.critical_deficiencies == 0;
    let witness_ok = req.witnessed_by_cxa || test_stage == "pre_functional";

    let mut warnings = Vec::new();
    if !tolerance_ok {
        warnings.push(format!(
            "Measured {measured_value:.3} deviates from setpoint {setpoint_value:.3} by {deviation_abs:.3} > tolerance {tolerance_abs:.3}"
        ));
    }
    if !stabilization_ok {
        warnings.push(format!(
            "Trend stabilization {stabilization_min:.1} min is below ASHRAE Guideline 1.1 minimum {min_stabilization_min:.1} min"
        ));
    }
    if !deficiency_ok {
        warnings.push(format!(
            "{} open commissioning deficiency(ies) ({} critical) remain unresolved",
            req.open_deficiencies, req.critical_deficiencies
        ));
    }
    if !witness_ok {
        warnings.push(format!("ASHRAE Guideline 0 requires Commissioning Authority (CxA) witness for '{test_stage}' tests"));
    }

    let code_compliant = tolerance_ok && stabilization_ok && deficiency_ok && witness_ok;
    let life_safety_unwitnessed = system_discipline == "fire_life_safety" && !witness_ok;
    let test_status = if code_compliant {
        "passed".to_string()
    } else if tolerance_ok && stabilization_ok && req.critical_deficiencies == 0 && !life_safety_unwitnessed {
        "conditional".to_string()
    } else {
        "failed".to_string()
    };

    Ok(CommissioningTest {
        id,
        name,
        system_discipline,
        test_stage,
        equipment_tag,
        test_parameter,
        setpoint_value,
        measured_value,
        tolerance_abs,
        deviation_abs,
        stabilization_min,
        min_stabilization_min,
        open_deficiencies: req.open_deficiencies,
        critical_deficiencies: req.critical_deficiencies,
        witnessed_by_cxa: req.witnessed_by_cxa,
        tolerance_ok,
        stabilization_ok,
        deficiency_ok,
        witness_ok,
        test_status,
        code_compliant,
        warnings,
        locked: req.locked,
    })
}

fn create_commissioning_test_inner(
    state: &StudioState,
    req: &CreateCommissioningTestRequest,
) -> Result<CommissioningTest, (StatusCode, String)> {
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "History lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Catalog lock poisoned".to_string()))?;
    if cat.commissioning_tests.len() >= MAX_COMMISSIONING_TESTS {
        return Err((StatusCode::BAD_REQUEST, format!("Maximum commissioning tests ({MAX_COMMISSIONING_TESTS}) reached")));
    }
    let next_id = cat
        .commissioning_tests
        .iter()
        .map(|c| c.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "Commissioning test ID overflow".to_string()))?;
    let item = build_commissioning_test(next_id, req)?;
    let before = cat.commissioning_tests.clone();
    cat.commissioning_tests.push(item.clone());
    let after = cat.commissioning_tests.clone();
    hist.push_undo(StudioCommand::SetCommissioningTests { before, after });
    Ok(item)
}

fn delete_commissioning_test_inner(state: &StudioState, id: u32) -> Result<CommissioningTest, (StatusCode, String)> {
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "History lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Catalog lock poisoned".to_string()))?;
    let pos = cat
        .commissioning_tests
        .iter()
        .position(|c| c.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("Commissioning test #{id} not found")))?;
    if cat.commissioning_tests[pos].locked {
        return Err((StatusCode::CONFLICT, format!("Commissioning test #{id} is locked and cannot be deleted")));
    }
    let before = cat.commissioning_tests.clone();
    let removed = cat.commissioning_tests.remove(pos);
    let after = cat.commissioning_tests.clone();
    hist.push_undo(StudioCommand::SetCommissioningTests { before, after });
    Ok(removed)
}

pub(crate) async fn api_list_commissioning_tests(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Catalog lock poisoned".to_string()))?;
    let items = cat.commissioning_tests.clone();
    Ok(Json(json!({ "count": items.len(), "commissioning_tests": items })))
}

pub(crate) async fn api_create_commissioning_test(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateCommissioningTestRequest>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let item = create_commissioning_test_inner(&state, &req)?;
    Ok((StatusCode::CREATED, Json(json!({ "commissioning_test": item }))))
}

pub(crate) async fn api_delete_commissioning_test(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let removed = delete_commissioning_test_inner(&state, id)?;
    Ok(Json(json!({ "deleted": removed })))
}

// ============================================================================
// 2. COBie Asset Handover & O&M Schedules (OM, #251)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CobieHandoverRecord {
    pub id: u32,
    pub name: String,
    pub asset_category: String,
    pub cobie_space: String,
    pub cobie_type_name: String,
    pub component_count: u32,
    pub serial_tagged_count: u32,
    pub barcode_tagged_count: u32,
    pub serial_completeness_pct: f64,
    pub barcode_completeness_pct: f64,
    pub warranty_parts_months: u32,
    pub warranty_labor_months: u32,
    pub spare_parts_listed: u32,
    pub min_spare_parts_required: u32,
    pub om_manual_attached: bool,
    pub training_completed: bool,
    pub cobie_sheets_populated: u32,
    pub sheet_completeness_pct: f64,
    pub overall_completeness_pct: f64,
    pub asset_tagging_ok: bool,
    pub warranty_ok: bool,
    pub spares_ok: bool,
    pub om_docs_ok: bool,
    pub cobie_schema_ok: bool,
    pub handover_ready: bool,
    pub code_compliant: bool,
    pub warnings: Vec<String>,
    pub locked: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateCobieHandoverRequest {
    pub name: String,
    pub asset_category: String,
    pub cobie_space: String,
    pub cobie_type_name: String,
    pub component_count: u32,
    pub serial_tagged_count: u32,
    pub barcode_tagged_count: u32,
    #[serde(default = "default_warranty_months")]
    pub warranty_parts_months: u32,
    #[serde(default = "default_warranty_months")]
    pub warranty_labor_months: u32,
    #[serde(default)]
    pub spare_parts_listed: u32,
    #[serde(default = "default_min_spares")]
    pub min_spare_parts_required: u32,
    #[serde(default = "default_true")]
    pub om_manual_attached: bool,
    #[serde(default = "default_true")]
    pub training_completed: bool,
    #[serde(default = "default_cobie_sheets")]
    pub cobie_sheets_populated: u32,
    #[serde(default)]
    pub locked: bool,
}

fn normalize_asset_category(raw: &str) -> Result<String, (StatusCode, String)> {
    let s = raw.trim().to_ascii_lowercase();
    match s.as_str() {
        "hvac_equipment" | "electrical_switchgear" | "plumbing_pumps" | "fire_protection" | "vertical_transport" | "building_envelope" => {
            Ok(s)
        }
        _ => Err((
            StatusCode::BAD_REQUEST,
            "asset_category must be one of: hvac_equipment, electrical_switchgear, plumbing_pumps, fire_protection, vertical_transport, building_envelope".to_string(),
        )),
    }
}

fn build_cobie_handover(id: u32, req: &CreateCobieHandoverRequest) -> Result<CobieHandoverRecord, (StatusCode, String)> {
    let name = validate_text(&req.name, "COBie handover record name")?;
    let asset_category = normalize_asset_category(&req.asset_category)?;
    let cobie_space = validate_text(&req.cobie_space, "cobie_space")?;
    let cobie_type_name = validate_text(&req.cobie_type_name, "cobie_type_name")?;
    if req.component_count == 0 || req.component_count > 50_000 {
        return Err((StatusCode::BAD_REQUEST, "component_count must be in 1..=50000".to_string()));
    }
    if req.serial_tagged_count > req.component_count {
        return Err((StatusCode::BAD_REQUEST, "serial_tagged_count cannot exceed component_count".to_string()));
    }
    if req.barcode_tagged_count > req.component_count {
        return Err((StatusCode::BAD_REQUEST, "barcode_tagged_count cannot exceed component_count".to_string()));
    }
    if req.warranty_parts_months > 360 || req.warranty_labor_months > 360 {
        return Err((StatusCode::BAD_REQUEST, "warranty months must be <= 360".to_string()));
    }
    if req.spare_parts_listed > 10_000 || req.min_spare_parts_required > 10_000 {
        return Err((StatusCode::BAD_REQUEST, "spare parts counts must be <= 10000".to_string()));
    }
    if req.cobie_sheets_populated > 10 {
        return Err((StatusCode::BAD_REQUEST, "cobie_sheets_populated must be in 0..=10".to_string()));
    }

    let serial_completeness_pct = (req.serial_tagged_count as f64 / req.component_count as f64) * 100.0;
    let barcode_completeness_pct = (req.barcode_tagged_count as f64 / req.component_count as f64) * 100.0;
    let sheet_completeness_pct = (req.cobie_sheets_populated as f64 / 10.0) * 100.0;

    let asset_tagging_ok = req.serial_tagged_count == req.component_count && req.barcode_tagged_count == req.component_count;
    let warranty_ok = req.warranty_parts_months >= 12 && req.warranty_labor_months >= 12;
    let spares_ok = req.spare_parts_listed >= req.min_spare_parts_required;
    let om_docs_ok = req.om_manual_attached && req.training_completed;
    let cobie_schema_ok = req.cobie_sheets_populated == 10;

    let warranty_score = if warranty_ok {
        100.0
    } else if req.warranty_parts_months >= 12 || req.warranty_labor_months >= 12 {
        50.0
    } else {
        0.0
    };
    let spares_score = if spares_ok || req.min_spare_parts_required == 0 {
        100.0
    } else {
        ((req.spare_parts_listed as f64 / req.min_spare_parts_required as f64) * 100.0).min(100.0)
    };
    let om_score = match (req.om_manual_attached, req.training_completed) {
        (true, true) => 100.0,
        (true, false) | (false, true) => 50.0,
        (false, false) => 0.0,
    };
    let overall_completeness_pct =
        (serial_completeness_pct + barcode_completeness_pct + sheet_completeness_pct + warranty_score + spares_score + om_score) / 6.0;

    let mut warnings = Vec::new();
    if !asset_tagging_ok {
        warnings.push(format!(
            "COBie Component tagging incomplete: serial {}/{} ({serial_completeness_pct:.1}%), barcode {}/{} ({barcode_completeness_pct:.1}%)",
            req.serial_tagged_count, req.component_count, req.barcode_tagged_count, req.component_count
        ));
    }
    if !warranty_ok {
        warnings.push(format!(
            "COBie Type warranty duration ({} mo parts / {} mo labor) is below standard 12-month minimum",
            req.warranty_parts_months, req.warranty_labor_months
        ));
    }
    if !spares_ok {
        warnings.push(format!(
            "COBie Spare schedule lists {} spare part(s) < required minimum {}",
            req.spare_parts_listed, req.min_spare_parts_required
        ));
    }
    if !om_docs_ok {
        warnings.push(format!(
            "O&M handover incomplete (manual_attached={}, training_completed={})",
            req.om_manual_attached, req.training_completed
        ));
    }
    if !cobie_schema_ok {
        warnings.push(format!(
            "COBie 2.4 core workbook populates only {}/10 core spatial/asset sheets (Facility..Coordinate; O&M Spare/Warranty/Document gates checked separately)",
            req.cobie_sheets_populated
        ));
    }

    let handover_ready = asset_tagging_ok && warranty_ok && spares_ok && om_docs_ok && cobie_schema_ok;

    Ok(CobieHandoverRecord {
        id,
        name,
        asset_category,
        cobie_space,
        cobie_type_name,
        component_count: req.component_count,
        serial_tagged_count: req.serial_tagged_count,
        barcode_tagged_count: req.barcode_tagged_count,
        serial_completeness_pct,
        barcode_completeness_pct,
        warranty_parts_months: req.warranty_parts_months,
        warranty_labor_months: req.warranty_labor_months,
        spare_parts_listed: req.spare_parts_listed,
        min_spare_parts_required: req.min_spare_parts_required,
        om_manual_attached: req.om_manual_attached,
        training_completed: req.training_completed,
        cobie_sheets_populated: req.cobie_sheets_populated,
        sheet_completeness_pct,
        overall_completeness_pct,
        asset_tagging_ok,
        warranty_ok,
        spares_ok,
        om_docs_ok,
        cobie_schema_ok,
        handover_ready,
        code_compliant: handover_ready,
        warnings,
        locked: req.locked,
    })
}

fn create_cobie_handover_inner(state: &StudioState, req: &CreateCobieHandoverRequest) -> Result<CobieHandoverRecord, (StatusCode, String)> {
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "History lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Catalog lock poisoned".to_string()))?;
    if cat.cobie_handover_records.len() >= MAX_COBIE_HANDOVER_RECORDS {
        return Err((StatusCode::BAD_REQUEST, format!("Maximum COBie handover records ({MAX_COBIE_HANDOVER_RECORDS}) reached")));
    }
    let next_id = cat
        .cobie_handover_records
        .iter()
        .map(|r| r.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "COBie handover ID overflow".to_string()))?;
    let item = build_cobie_handover(next_id, req)?;
    let before = cat.cobie_handover_records.clone();
    cat.cobie_handover_records.push(item.clone());
    let after = cat.cobie_handover_records.clone();
    hist.push_undo(StudioCommand::SetCobieHandover { before, after });
    Ok(item)
}

fn delete_cobie_handover_inner(state: &StudioState, id: u32) -> Result<CobieHandoverRecord, (StatusCode, String)> {
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "History lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Catalog lock poisoned".to_string()))?;
    let pos = cat
        .cobie_handover_records
        .iter()
        .position(|r| r.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("COBie handover record #{id} not found")))?;
    if cat.cobie_handover_records[pos].locked {
        return Err((StatusCode::CONFLICT, format!("COBie handover record #{id} is locked and cannot be deleted")));
    }
    let before = cat.cobie_handover_records.clone();
    let removed = cat.cobie_handover_records.remove(pos);
    let after = cat.cobie_handover_records.clone();
    hist.push_undo(StudioCommand::SetCobieHandover { before, after });
    Ok(removed)
}

pub(crate) async fn api_list_cobie_handover(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Catalog lock poisoned".to_string()))?;
    let items = cat.cobie_handover_records.clone();
    Ok(Json(json!({ "count": items.len(), "cobie_handover_records": items })))
}

pub(crate) async fn api_create_cobie_handover(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateCobieHandoverRequest>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let item = create_cobie_handover_inner(&state, &req)?;
    Ok((StatusCode::CREATED, Json(json!({ "cobie_handover": item }))))
}

pub(crate) async fn api_delete_cobie_handover(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let removed = delete_cobie_handover_inner(&state, id)?;
    Ok(Json(json!({ "deleted": removed })))
}

// ============================================================================
// 3. Preventive Maintenance & Lifecycle Replacement (PM, #252)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PreventiveMaintenancePlan {
    pub id: u32,
    pub name: String,
    pub equipment_class: String,
    pub criticality: String,
    pub expected_service_life_yr: f64,
    pub current_age_yr: f64,
    pub remaining_useful_life_yr: f64,
    pub pm_interval_days: u32,
    pub max_recommended_pm_interval_days: u32,
    pub pm_compliance_pct: f64,
    pub min_pm_compliance_pct: f64,
    pub replacement_cost_usd: f64,
    pub accumulated_reserve_usd: f64,
    pub unfunded_replacement_usd: f64,
    pub required_annual_reserve_usd: f64,
    pub annual_reserve_funded_usd: f64,
    pub reserve_funding_ratio_pct: f64,
    pub condition_index: f64,
    pub pm_interval_ok: bool,
    pub pm_compliance_ok: bool,
    pub rul_ok: bool,
    pub condition_ok: bool,
    pub reserve_funded_ok: bool,
    pub code_compliant: bool,
    pub warnings: Vec<String>,
    pub locked: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreatePreventiveMaintenanceRequest {
    pub name: String,
    pub equipment_class: String,
    #[serde(default = "default_criticality")]
    pub criticality: String,
    #[serde(default)]
    pub expected_service_life_yr: Option<f64>,
    pub current_age_yr: f64,
    pub pm_interval_days: u32,
    #[serde(default)]
    pub max_recommended_pm_interval_days: Option<u32>,
    #[serde(default = "default_pm_compliance")]
    pub pm_compliance_pct: f64,
    pub replacement_cost_usd: f64,
    #[serde(default)]
    pub accumulated_reserve_usd: f64,
    pub annual_reserve_funded_usd: f64,
    #[serde(default = "default_condition_index")]
    pub condition_index: f64,
    #[serde(default)]
    pub locked: bool,
}

fn ashrae_default_service_life(equipment_class: &str) -> Result<f64, (StatusCode, String)> {
    match equipment_class {
        "chiller_centrifugal" => Ok(23.0),
        "boiler_steel" => Ok(25.0),
        "ahu_rooftop" => Ok(15.0),
        "cooling_tower" => Ok(20.0),
        "switchgear_mv" => Ok(30.0),
        "emergency_generator" => Ok(25.0),
        "elevator_traction" => Ok(25.0),
        "pump_centrifugal" => Ok(20.0),
        _ => Err((
            StatusCode::BAD_REQUEST,
            "equipment_class must be one of: chiller_centrifugal, boiler_steel, ahu_rooftop, cooling_tower, switchgear_mv, emergency_generator, elevator_traction, pump_centrifugal".to_string(),
        )),
    }
}

fn normalize_criticality(raw: &str) -> Result<String, (StatusCode, String)> {
    let s = raw.trim().to_ascii_lowercase();
    match s.as_str() {
        "mission_critical" | "essential" | "standard" => Ok(s),
        _ => Err((StatusCode::BAD_REQUEST, "criticality must be one of: mission_critical, essential, standard".to_string())),
    }
}

fn build_preventive_maintenance(
    id: u32,
    req: &CreatePreventiveMaintenanceRequest,
) -> Result<PreventiveMaintenancePlan, (StatusCode, String)> {
    let name = validate_text(&req.name, "Preventive maintenance plan name")?;
    let equipment_class = req.equipment_class.trim().to_ascii_lowercase();
    let default_life = ashrae_default_service_life(&equipment_class)?;
    let expected_service_life_yr = match req.expected_service_life_yr {
        Some(v) => check_finite_range(v, 1.0, 100.0, "expected_service_life_yr")?,
        None => default_life,
    };
    let criticality = normalize_criticality(&req.criticality)?;
    let current_age_yr = check_finite_range(req.current_age_yr, 0.0, 100.0, "current_age_yr")?;
    if req.pm_interval_days == 0 || req.pm_interval_days > 1_825 {
        return Err((StatusCode::BAD_REQUEST, "pm_interval_days must be in 1..=1825".to_string()));
    }
    let default_max_interval = if equipment_class == "emergency_generator" {
        30 // NFPA 110 monthly loaded exercise
    } else {
        match criticality.as_str() {
            "mission_critical" => 90,
            "essential" => 180,
            _ => 365,
        }
    };
    let max_recommended_pm_interval_days = match req.max_recommended_pm_interval_days {
        Some(v) if (1..=1_825).contains(&v) => v,
        Some(_) => return Err((StatusCode::BAD_REQUEST, "max_recommended_pm_interval_days must be in 1..=1825".to_string())),
        None => default_max_interval,
    };
    let pm_compliance_pct = check_finite_range(req.pm_compliance_pct, 0.0, 100.0, "pm_compliance_pct")?;
    let replacement_cost_usd = check_finite_range(req.replacement_cost_usd, 100.0, 100_000_000.0, "replacement_cost_usd")?;
    let accumulated_reserve_usd = check_finite_range(req.accumulated_reserve_usd, 0.0, 100_000_000.0, "accumulated_reserve_usd")?;
    let annual_reserve_funded_usd = check_finite_range(req.annual_reserve_funded_usd, 0.0, 100_000_000.0, "annual_reserve_funded_usd")?;
    let condition_index = check_finite_range(req.condition_index, 0.0, 100.0, "condition_index")?;

    let remaining_useful_life_yr = (expected_service_life_yr - current_age_yr).max(0.0);
    let unfunded_replacement_usd = (replacement_cost_usd - accumulated_reserve_usd).max(0.0);
    let required_annual_reserve_usd =
        if remaining_useful_life_yr >= 1.0 { unfunded_replacement_usd / remaining_useful_life_yr } else { unfunded_replacement_usd };
    let reserve_funding_ratio_pct =
        if required_annual_reserve_usd <= 1e-6 { 100.0 } else { (annual_reserve_funded_usd / required_annual_reserve_usd) * 100.0 };

    let min_pm_compliance_pct = if criticality == "standard" { 80.0 } else { 90.0 };
    let pm_interval_ok = req.pm_interval_days <= max_recommended_pm_interval_days;
    let pm_compliance_ok = pm_compliance_pct >= min_pm_compliance_pct - 1e-6;
    let rul_ok = remaining_useful_life_yr >= 2.0 - 1e-6;
    let condition_ok = condition_index >= 50.0 - 1e-6;
    let reserve_funded_ok = annual_reserve_funded_usd >= required_annual_reserve_usd - 1e-2;

    let mut warnings = Vec::new();
    if !pm_interval_ok {
        warnings.push(format!(
            "PM interval {} days exceeds ISO 55000 / ASHRAE Std 180 recommended max {} days for '{criticality}' asset",
            req.pm_interval_days, max_recommended_pm_interval_days
        ));
    }
    if !pm_compliance_ok {
        warnings.push(format!("PM compliance {pm_compliance_pct:.1}% is below target minimum {min_pm_compliance_pct:.1}%"));
    }
    if !rul_ok {
        warnings.push(format!(
            "Remaining useful life {remaining_useful_life_yr:.1} yr (ASHRAE service life {expected_service_life_yr:.1} yr) is below 2.0 yr renewal horizon"
        ));
    }
    if !condition_ok {
        warnings.push(format!("Asset Condition Index {condition_index:.1} is below 50.0 (priority capital renewal required)"));
    }
    if !reserve_funded_ok {
        warnings.push(format!(
            "Annual capital reserve ${annual_reserve_funded_usd:.0} is below required ${required_annual_reserve_usd:.0}/yr ({reserve_funding_ratio_pct:.1}% funded)"
        ));
    }

    let code_compliant = pm_interval_ok && pm_compliance_ok && rul_ok && condition_ok && reserve_funded_ok;

    Ok(PreventiveMaintenancePlan {
        id,
        name,
        equipment_class,
        criticality,
        expected_service_life_yr,
        current_age_yr,
        remaining_useful_life_yr,
        pm_interval_days: req.pm_interval_days,
        max_recommended_pm_interval_days,
        pm_compliance_pct,
        min_pm_compliance_pct,
        replacement_cost_usd,
        accumulated_reserve_usd,
        unfunded_replacement_usd,
        required_annual_reserve_usd,
        annual_reserve_funded_usd,
        reserve_funding_ratio_pct,
        condition_index,
        pm_interval_ok,
        pm_compliance_ok,
        rul_ok,
        condition_ok,
        reserve_funded_ok,
        code_compliant,
        warnings,
        locked: req.locked,
    })
}

fn create_preventive_maintenance_inner(
    state: &StudioState,
    req: &CreatePreventiveMaintenanceRequest,
) -> Result<PreventiveMaintenancePlan, (StatusCode, String)> {
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "History lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Catalog lock poisoned".to_string()))?;
    if cat.preventive_maintenance_plans.len() >= MAX_PM_PLANS {
        return Err((StatusCode::BAD_REQUEST, format!("Maximum preventive maintenance plans ({MAX_PM_PLANS}) reached")));
    }
    let next_id = cat
        .preventive_maintenance_plans
        .iter()
        .map(|p| p.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "Preventive maintenance plan ID overflow".to_string()))?;
    let item = build_preventive_maintenance(next_id, req)?;
    let before = cat.preventive_maintenance_plans.clone();
    cat.preventive_maintenance_plans.push(item.clone());
    let after = cat.preventive_maintenance_plans.clone();
    hist.push_undo(StudioCommand::SetPreventiveMaintenance { before, after });
    Ok(item)
}

fn delete_preventive_maintenance_inner(state: &StudioState, id: u32) -> Result<PreventiveMaintenancePlan, (StatusCode, String)> {
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "History lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Catalog lock poisoned".to_string()))?;
    let pos = cat
        .preventive_maintenance_plans
        .iter()
        .position(|p| p.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("Preventive maintenance plan #{id} not found")))?;
    if cat.preventive_maintenance_plans[pos].locked {
        return Err((StatusCode::CONFLICT, format!("Preventive maintenance plan #{id} is locked and cannot be deleted")));
    }
    let before = cat.preventive_maintenance_plans.clone();
    let removed = cat.preventive_maintenance_plans.remove(pos);
    let after = cat.preventive_maintenance_plans.clone();
    hist.push_undo(StudioCommand::SetPreventiveMaintenance { before, after });
    Ok(removed)
}

pub(crate) async fn api_list_preventive_maintenance(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Catalog lock poisoned".to_string()))?;
    let items = cat.preventive_maintenance_plans.clone();
    Ok(Json(json!({ "count": items.len(), "preventive_maintenance_plans": items })))
}

pub(crate) async fn api_create_preventive_maintenance(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreatePreventiveMaintenanceRequest>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let item = create_preventive_maintenance_inner(&state, &req)?;
    Ok((StatusCode::CREATED, Json(json!({ "preventive_maintenance": item }))))
}

pub(crate) async fn api_delete_preventive_maintenance(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let removed = delete_preventive_maintenance_inner(&state, id)?;
    Ok(Json(json!({ "deleted": removed })))
}

// ============================================================================
// 4. MCP Adapters (#250, #251, #252)
// ============================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommissioningTestMcpRequest {
    pub action: String,
    pub test_id: Option<u32>,
    pub name: Option<String>,
    pub system_discipline: Option<String>,
    pub test_stage: Option<String>,
    pub equipment_tag: Option<String>,
    pub test_parameter: Option<String>,
    pub setpoint_value: Option<f64>,
    pub measured_value: Option<f64>,
    pub tolerance_abs: Option<f64>,
    pub stabilization_min: Option<f64>,
    pub min_stabilization_min: Option<f64>,
    pub open_deficiencies: Option<u32>,
    pub critical_deficiencies: Option<u32>,
    pub witnessed_by_cxa: Option<bool>,
    pub locked: Option<bool>,
}

pub(crate) fn mcp_manage_commissioning_tests(
    state: &StudioState,
    _actor: &str,
    role: Role,
    req: CommissioningTestMcpRequest,
) -> Result<(Value, String), (StatusCode, String)> {
    match req.action.trim().to_ascii_lowercase().as_str() {
        "list" => {
            let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Catalog lock poisoned".to_string()))?;
            let items = cat.commissioning_tests.clone();
            let summary = format!("Listed {} commissioning test(s).", items.len());
            Ok((json!({ "count": items.len(), "commissioning_tests": items }), summary))
        }
        "create" => {
            ensure_editor(role)?;
            let create_req = CreateCommissioningTestRequest {
                name: req.name.ok_or_else(|| (StatusCode::BAD_REQUEST, "name is required for create".to_string()))?,
                system_discipline: req.system_discipline.unwrap_or_else(|| "hvac".to_string()),
                test_stage: req.test_stage.unwrap_or_else(default_test_stage),
                equipment_tag: req
                    .equipment_tag
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "equipment_tag is required for create".to_string()))?,
                test_parameter: req
                    .test_parameter
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "test_parameter is required for create".to_string()))?,
                setpoint_value: req
                    .setpoint_value
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "setpoint_value is required for create".to_string()))?,
                measured_value: req
                    .measured_value
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "measured_value is required for create".to_string()))?,
                tolerance_abs: req
                    .tolerance_abs
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "tolerance_abs is required for create".to_string()))?,
                stabilization_min: req.stabilization_min.unwrap_or_else(default_stabilization_min),
                min_stabilization_min: req.min_stabilization_min.unwrap_or_else(default_stabilization_min),
                open_deficiencies: req.open_deficiencies.unwrap_or(0),
                critical_deficiencies: req.critical_deficiencies.unwrap_or(0),
                witnessed_by_cxa: req.witnessed_by_cxa.unwrap_or(true),
                locked: req.locked.unwrap_or(false),
            };
            let item = create_commissioning_test_inner(state, &create_req)?;
            let summary = format!(
                "Created commissioning test #{} '{}' ({}, {}, status={}).",
                item.id, item.name, item.equipment_tag, item.system_discipline, item.test_status
            );
            Ok((json!({ "commissioning_test": item }), summary))
        }
        "delete" => {
            ensure_editor(role)?;
            let id = req.test_id.ok_or_else(|| (StatusCode::BAD_REQUEST, "test_id is required for delete".to_string()))?;
            let removed = delete_commissioning_test_inner(state, id)?;
            let summary = format!("Deleted commissioning test #{} '{}'.", removed.id, removed.name);
            Ok((json!({ "deleted": removed }), summary))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("Unknown commissioning action '{other}' (expected list|create|delete)"))),
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CobieHandoverMcpRequest {
    pub action: String,
    pub handover_id: Option<u32>,
    pub name: Option<String>,
    pub asset_category: Option<String>,
    pub cobie_space: Option<String>,
    pub cobie_type_name: Option<String>,
    pub component_count: Option<u32>,
    pub serial_tagged_count: Option<u32>,
    pub barcode_tagged_count: Option<u32>,
    pub warranty_parts_months: Option<u32>,
    pub warranty_labor_months: Option<u32>,
    pub spare_parts_listed: Option<u32>,
    pub min_spare_parts_required: Option<u32>,
    pub om_manual_attached: Option<bool>,
    pub training_completed: Option<bool>,
    pub cobie_sheets_populated: Option<u32>,
    pub locked: Option<bool>,
}

pub(crate) fn mcp_manage_cobie_handover(
    state: &StudioState,
    _actor: &str,
    role: Role,
    req: CobieHandoverMcpRequest,
) -> Result<(Value, String), (StatusCode, String)> {
    match req.action.trim().to_ascii_lowercase().as_str() {
        "list" => {
            let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Catalog lock poisoned".to_string()))?;
            let items = cat.cobie_handover_records.clone();
            let summary = format!("Listed {} COBie asset handover record(s).", items.len());
            Ok((json!({ "count": items.len(), "cobie_handover_records": items }), summary))
        }
        "create" => {
            ensure_editor(role)?;
            let component_count =
                req.component_count.ok_or_else(|| (StatusCode::BAD_REQUEST, "component_count is required for create".to_string()))?;
            let create_req = CreateCobieHandoverRequest {
                name: req.name.ok_or_else(|| (StatusCode::BAD_REQUEST, "name is required for create".to_string()))?,
                asset_category: req.asset_category.unwrap_or_else(|| "hvac_equipment".to_string()),
                cobie_space: req.cobie_space.ok_or_else(|| (StatusCode::BAD_REQUEST, "cobie_space is required for create".to_string()))?,
                cobie_type_name: req
                    .cobie_type_name
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "cobie_type_name is required for create".to_string()))?,
                component_count,
                serial_tagged_count: req.serial_tagged_count.unwrap_or(0),
                barcode_tagged_count: req.barcode_tagged_count.unwrap_or(0),
                warranty_parts_months: req.warranty_parts_months.unwrap_or_else(default_warranty_months),
                warranty_labor_months: req.warranty_labor_months.unwrap_or_else(default_warranty_months),
                spare_parts_listed: req.spare_parts_listed.unwrap_or(0),
                min_spare_parts_required: req.min_spare_parts_required.unwrap_or_else(default_min_spares),
                om_manual_attached: req.om_manual_attached.unwrap_or(true),
                training_completed: req.training_completed.unwrap_or(true),
                cobie_sheets_populated: req.cobie_sheets_populated.unwrap_or_else(default_cobie_sheets),
                locked: req.locked.unwrap_or(false),
            };
            let item = create_cobie_handover_inner(state, &create_req)?;
            let summary = format!(
                "Created COBie handover #{} '{}' ({:.1}% complete, {}).",
                item.id,
                item.name,
                item.overall_completeness_pct,
                if item.handover_ready { "READY" } else { "GAPS" }
            );
            Ok((json!({ "cobie_handover": item }), summary))
        }
        "delete" => {
            ensure_editor(role)?;
            let id = req.handover_id.ok_or_else(|| (StatusCode::BAD_REQUEST, "handover_id is required for delete".to_string()))?;
            let removed = delete_cobie_handover_inner(state, id)?;
            let summary = format!("Deleted COBie handover record #{} '{}'.", removed.id, removed.name);
            Ok((json!({ "deleted": removed }), summary))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("Unknown COBie handover action '{other}' (expected list|create|delete)"))),
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreventiveMaintenanceMcpRequest {
    pub action: String,
    pub pm_id: Option<u32>,
    pub name: Option<String>,
    pub equipment_class: Option<String>,
    pub criticality: Option<String>,
    pub expected_service_life_yr: Option<f64>,
    pub current_age_yr: Option<f64>,
    pub pm_interval_days: Option<u32>,
    pub max_recommended_pm_interval_days: Option<u32>,
    pub pm_compliance_pct: Option<f64>,
    pub replacement_cost_usd: Option<f64>,
    pub accumulated_reserve_usd: Option<f64>,
    pub annual_reserve_funded_usd: Option<f64>,
    pub condition_index: Option<f64>,
    pub locked: Option<bool>,
}

pub(crate) fn mcp_manage_preventive_maintenance(
    state: &StudioState,
    _actor: &str,
    role: Role,
    req: PreventiveMaintenanceMcpRequest,
) -> Result<(Value, String), (StatusCode, String)> {
    match req.action.trim().to_ascii_lowercase().as_str() {
        "list" => {
            let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Catalog lock poisoned".to_string()))?;
            let items = cat.preventive_maintenance_plans.clone();
            let summary = format!("Listed {} preventive maintenance plan(s).", items.len());
            Ok((json!({ "count": items.len(), "preventive_maintenance_plans": items }), summary))
        }
        "create" => {
            ensure_editor(role)?;
            let create_req = CreatePreventiveMaintenanceRequest {
                name: req.name.ok_or_else(|| (StatusCode::BAD_REQUEST, "name is required for create".to_string()))?,
                equipment_class: req.equipment_class.unwrap_or_else(|| "chiller_centrifugal".to_string()),
                criticality: req.criticality.unwrap_or_else(default_criticality),
                expected_service_life_yr: req.expected_service_life_yr,
                current_age_yr: req
                    .current_age_yr
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "current_age_yr is required for create".to_string()))?,
                pm_interval_days: req
                    .pm_interval_days
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "pm_interval_days is required for create".to_string()))?,
                max_recommended_pm_interval_days: req.max_recommended_pm_interval_days,
                pm_compliance_pct: req.pm_compliance_pct.unwrap_or_else(default_pm_compliance),
                replacement_cost_usd: req
                    .replacement_cost_usd
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "replacement_cost_usd is required for create".to_string()))?,
                accumulated_reserve_usd: req.accumulated_reserve_usd.unwrap_or(0.0),
                annual_reserve_funded_usd: req
                    .annual_reserve_funded_usd
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "annual_reserve_funded_usd is required for create".to_string()))?,
                condition_index: req.condition_index.unwrap_or_else(default_condition_index),
                locked: req.locked.unwrap_or(false),
            };
            let item = create_preventive_maintenance_inner(state, &create_req)?;
            let summary = format!(
                "Created PM plan #{} '{}' (RUL {:.1} yr, reserve {:.0}%, {}).",
                item.id,
                item.name,
                item.remaining_useful_life_yr,
                item.reserve_funding_ratio_pct,
                if item.code_compliant { "OK" } else { "NON-COMPLIANT" }
            );
            Ok((json!({ "preventive_maintenance": item }), summary))
        }
        "delete" => {
            ensure_editor(role)?;
            let id = req.pm_id.ok_or_else(|| (StatusCode::BAD_REQUEST, "pm_id is required for delete".to_string()))?;
            let removed = delete_preventive_maintenance_inner(state, id)?;
            let summary = format!("Deleted preventive maintenance plan #{} '{}'.", removed.id, removed.name);
            Ok((json!({ "deleted": removed }), summary))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("Unknown preventive maintenance action '{other}' (expected list|create|delete)"))),
    }
}
