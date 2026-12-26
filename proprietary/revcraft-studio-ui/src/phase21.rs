//! Phase 21 — 4D Construction Phasing, CPM Critical Path Scheduling, 5D CSI MasterFormat QTO
//! Cost Roll-Up, Earned Value Management (EVM), Native IFC4 `IFCTASK`/`IFCCOSTITEM` Export,
//! and 1-Step Undo/Redo.

use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode},
};
use revcraft_cloud_workshare::Role;
use revcraft_rvt_writer::{CategoryId, CostRateSpec, QtoUnit, ScheduleTask4DSpec};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

use crate::{
    StudioCommand, StudioState, ensure_workset_not_locked_by_other,
    phase5::{StudioCostRateRecord, StudioScheduleTask4DRecord},
    require_studio_role,
};

pub const MAX_STUDIO_SCHEDULE_TASKS_4D: usize = 256;
const MAX_TOTAL_SCHEDULE_TASK_RECORDS: usize = MAX_STUDIO_SCHEDULE_TASKS_4D * 4;
const MAX_WRITER_SCHEDULE_TASKS_4D: usize = 2048;

pub const MAX_STUDIO_COST_RATES: usize = 128;
const MAX_TOTAL_COST_RATE_RECORDS: usize = MAX_STUDIO_COST_RATES * 4;
const MAX_WRITER_COST_RATES: usize = 1024;

const MAX_CODE_LEN: usize = 32;
const MAX_NAME_LEN: usize = 64;
const MAX_DESC_LEN: usize = 128;
const MAX_DAY_VALUE: u32 = 36_500;
const MAX_PREDECESSORS_API: usize = 64;
const MAX_ELEMENTS_API: usize = 256;
const MAX_UNIT_COST: f64 = 1_000_000_000.0;
const ALLOWED_ISO4217_CURRENCIES: &[&str] = &[
    "USD", "EUR", "GBP", "CAD", "AUD", "JPY", "CHF", "CNY", "INR", "MXN", "BRL", "SGD", "HKD", "NZD", "SEK", "NOK", "DKK", "AED", "SAR",
    "ZAR", "KRW", "PLN", "CZK", "ILS", "TRY",
];

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

fn validate_clean_str(field: &str, raw: &str, max_len: usize) -> Result<String, (StatusCode, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > max_len {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must be 1..={max_len} characters")));
    }
    if trimmed.chars().any(|c| c.is_control()) {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must not contain control characters")));
    }
    Ok(trimmed.to_string())
}

fn parse_category(raw: &str) -> Result<CategoryId, (StatusCode, String)> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "wall" | "walls" => Ok(CategoryId::Wall),
        "floor" | "floors" | "slab" => Ok(CategoryId::Floor),
        "door" | "doors" => Ok(CategoryId::Door),
        "window" | "windows" => Ok(CategoryId::Window),
        "roof" | "roofs" => Ok(CategoryId::Roof),
        "column" | "columns" => Ok(CategoryId::Column),
        "structuralcolumn" | "structural_column" => Ok(CategoryId::StructuralColumn),
        "beam" | "beams" | "framing" => Ok(CategoryId::Beam),
        "foundation" | "structuralfoundation" | "structural_foundation" => Ok(CategoryId::StructuralFoundation),
        "stair" | "stairs" => Ok(CategoryId::Stair),
        "duct" | "ducts" => Ok(CategoryId::Duct),
        "pipe" | "pipes" => Ok(CategoryId::Pipe),
        "rebar" | "reinforcingbar" | "reinforcing_bar" => Ok(CategoryId::Rebar),
        "assembly" | "assemblies" => Ok(CategoryId::Assembly),
        "structuralconnection" | "structural_connection" => Ok(CategoryId::StructuralConnection),
        "area" | "areas" => Ok(CategoryId::Area),
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported 5D cost category '{other}'"))),
    }
}

fn category_label(cat: CategoryId) -> &'static str {
    match cat {
        CategoryId::Wall => "Wall",
        CategoryId::Floor => "Floor",
        CategoryId::Door => "Door",
        CategoryId::Window => "Window",
        CategoryId::Roof => "Roof",
        CategoryId::Column => "Column",
        CategoryId::StructuralColumn => "StructuralColumn",
        CategoryId::Beam => "Beam",
        CategoryId::StructuralFoundation => "StructuralFoundation",
        CategoryId::Stair => "Stair",
        CategoryId::Duct => "Duct",
        CategoryId::Pipe => "Pipe",
        CategoryId::Rebar => "Rebar",
        CategoryId::Assembly => "Assembly",
        CategoryId::StructuralConnection => "StructuralConnection",
        CategoryId::Area => "Area",
        _ => "Other",
    }
}

fn parse_qto_unit(raw: &str) -> Result<QtoUnit, (StatusCode, String)> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "ea" | "each" | "count" => Ok(QtoUnit::Each),
        "m" | "lm" | "linear_meter" | "linearmeter" => Ok(QtoUnit::LinearMeter),
        "m2" | "sqm" | "square_meter" | "squaremeter" => Ok(QtoUnit::SquareMeter),
        "m3" | "cum" | "cubic_meter" | "cubicmeter" => Ok(QtoUnit::CubicMeter),
        "kg" | "kilogram" | "kilograms" => Ok(QtoUnit::Kilogram),
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported 5D QTO unit '{other}' (use EA, m, m2, m3, or kg)"))),
    }
}

fn alloc_next_writer_id(w: &revcraft_rvt_writer::RvtWriter) -> Result<u32, (StatusCode, String)> {
    let max_id = w
        .elements
        .iter()
        .map(|e| e.id)
        .chain(w.levels.iter().map(|l| l.id))
        .chain(w.grids.iter().map(|g| g.id))
        .chain(w.views.iter().map(|v| v.id))
        .chain(w.sheets.iter().map(|s| s.id))
        .chain(w.symbol_names.iter().map(|s| s.symbol_id))
        .chain(w.annotation_tags.iter().map(|t| t.id))
        .chain(w.sketch_lines.iter().map(|sl| sl.id))
        .chain(w.types.iter().map(|t| t.id))
        .chain(w.materials.iter().map(|m| m.id))
        .chain(w.ducts.iter().map(|d| d.id))
        .chain(w.pipes.iter().map(|p| p.id))
        .chain(w.rebar_bar_types.iter().map(|bt| bt.id))
        .chain(w.rebars.iter().map(|r| r.id))
        .chain(w.toposurfaces.iter().map(|t| t.id))
        .chain(w.building_pads.iter().map(|p| p.id))
        .chain(w.cost_rates.iter().map(|c| c.id))
        .chain(w.schedule_tasks_4d.iter().map(|t| t.id))
        .chain(w.direct_geometry_elements.iter().map(|d| d.id))
        .max()
        .unwrap_or(2000);
    max_id.checked_add(1).ok_or_else(|| (StatusCode::CONFLICT, "element ID space exhausted".to_string()))
}

fn default_currency() -> String {
    "USD".to_string()
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateScheduleTask4DRequest {
    pub wbs_code: String,
    pub name: String,
    #[serde(default)]
    pub start_day: u32,
    pub duration_days: u32,
    #[serde(default)]
    pub predecessor_task_ids: Vec<u32>,
    #[serde(default)]
    pub element_ids: Vec<u32>,
    #[serde(default)]
    pub percent_complete: f64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateCostRateRequest {
    pub classification_code: String,
    pub description: String,
    pub category: String,
    pub unit: String,
    pub unit_cost: f64,
    #[serde(default = "default_currency")]
    pub currency: String,
    #[serde(default)]
    pub waste_factor_pct: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ScheduleTask4DSummary {
    pub id: u32,
    pub task_id: u32,
    pub wbs_code: String,
    pub name: String,
    pub start_day: u32,
    pub duration_days: u32,
    pub predecessor_task_ids: Vec<u32>,
    pub element_ids: Vec<u32>,
    pub percent_complete: f64,
    pub early_start: u32,
    pub early_finish: u32,
    pub late_start: u32,
    pub late_finish: u32,
    pub total_float: u32,
    pub is_critical: bool,
    pub active: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct CostRateSummary {
    pub id: u32,
    pub cost_rate_id: u32,
    pub classification_code: String,
    pub description: String,
    pub category: String,
    pub unit: String,
    pub unit_cost: f64,
    pub currency: String,
    pub waste_factor_pct: f64,
    pub matched_element_count: usize,
    pub net_quantity: f64,
    pub gross_quantity_with_waste: f64,
    pub total_cost: f64,
    pub active: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct CreateScheduleTask4DResponse {
    pub task: ScheduleTask4DSummary,
    pub project_duration_days: u32,
    pub critical_task_ids: Vec<u32>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CreateCostRateResponse {
    pub cost_rate: CostRateSummary,
    pub totals_by_currency: BTreeMap<String, f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Studio4D5DScheduleResponse {
    pub task_count: usize,
    pub critical_task_count: usize,
    pub project_duration_days: u32,
    pub critical_task_ids: Vec<u32>,
    pub weighted_percent_complete: f64,
    pub tasks: Vec<ScheduleTask4DSummary>,
    pub cost_rate_count: usize,
    pub cost_rates: Vec<CostRateSummary>,
    pub totals_by_currency: BTreeMap<String, f64>,
    /// Schedule-weighted earned value proxy per ISO-4217 currency: `BAC_currency * (weighted_percent_complete / 100.0)`.
    pub schedule_weighted_earned_value_by_currency: BTreeMap<String, f64>,
}

fn build_4d5d_schedule_inner(w: &revcraft_rvt_writer::RvtWriter) -> Result<Studio4D5DScheduleResponse, (StatusCode, String)> {
    let report = w.evaluate_4d_5d_qto().map_err(|e| (StatusCode::BAD_REQUEST, format!("4D/5D evaluation failed: {e}")))?;

    let spec_by_id: BTreeMap<u32, &ScheduleTask4DSpec> = w.schedule_tasks_4d.iter().map(|t| (t.id, t)).collect();
    let mut tasks = Vec::with_capacity(report.cpm_tasks.len());
    let mut total_dur_days: u64 = 0;
    let mut weighted_pct_num: f64 = 0.0;

    for row in &report.cpm_tasks {
        let spec = spec_by_id.get(&row.task_id);
        let dur = u64::from(row.duration_days);
        total_dur_days = total_dur_days.saturating_add(dur);
        weighted_pct_num += (dur as f64) * row.percent_complete;
        tasks.push(ScheduleTask4DSummary {
            id: row.task_id,
            task_id: row.task_id,
            wbs_code: row.wbs_code.clone(),
            name: row.name.clone(),
            start_day: spec.map(|s| s.start_day).unwrap_or(0),
            duration_days: row.duration_days,
            predecessor_task_ids: spec.map(|s| s.predecessor_task_ids.clone()).unwrap_or_default(),
            element_ids: spec.map(|s| s.element_ids.clone()).unwrap_or_default(),
            percent_complete: round2(row.percent_complete),
            early_start: row.early_start,
            early_finish: row.early_finish,
            late_start: row.late_start,
            late_finish: row.late_finish,
            total_float: row.total_float,
            is_critical: row.is_critical,
            active: true,
        });
    }

    let weighted_percent_complete = if total_dur_days == 0 { 0.0 } else { round2(weighted_pct_num / (total_dur_days as f64)) };

    let cr_by_id: BTreeMap<u32, &CostRateSpec> = w.cost_rates.iter().map(|c| (c.id, c)).collect();
    let mut cost_rates = Vec::with_capacity(report.qto_lines.len());
    for line in &report.qto_lines {
        let waste_pct = cr_by_id.get(&line.cost_rate_id).map(|c| c.waste_factor_pct).unwrap_or(0.0);
        cost_rates.push(CostRateSummary {
            id: line.cost_rate_id,
            cost_rate_id: line.cost_rate_id,
            classification_code: line.classification_code.clone(),
            description: line.description.clone(),
            category: category_label(line.category).to_string(),
            unit: line.unit.label().to_string(),
            unit_cost: round2(line.unit_cost),
            currency: line.currency.clone(),
            waste_factor_pct: round2(waste_pct),
            matched_element_count: line.matched_element_count,
            net_quantity: round3(line.net_quantity),
            gross_quantity_with_waste: round3(line.gross_quantity_with_waste),
            total_cost: round2(line.total_cost),
            active: true,
        });
    }

    let mut totals_by_currency: BTreeMap<String, f64> = BTreeMap::new();
    let mut schedule_weighted_earned_value_by_currency: BTreeMap<String, f64> = BTreeMap::new();
    for (curr, &tot) in &report.totals_by_currency {
        let rounded_tot = round2(tot);
        totals_by_currency.insert(curr.clone(), rounded_tot);
        schedule_weighted_earned_value_by_currency.insert(curr.clone(), round2(rounded_tot * (weighted_percent_complete / 100.0)));
    }

    Ok(Studio4D5DScheduleResponse {
        task_count: tasks.len(),
        critical_task_count: report.critical_task_ids.len(),
        project_duration_days: report.project_duration_days,
        critical_task_ids: report.critical_task_ids,
        weighted_percent_complete,
        tasks,
        cost_rate_count: cost_rates.len(),
        cost_rates,
        totals_by_currency,
        schedule_weighted_earned_value_by_currency,
    })
}

pub(crate) fn create_studio_schedule_task_4d_inner(
    state: &StudioState,
    actor: &str,
    req: CreateScheduleTask4DRequest,
) -> Result<CreateScheduleTask4DResponse, (StatusCode, String)> {
    let wbs_code = validate_clean_str("wbs_code", &req.wbs_code, MAX_CODE_LEN)?;
    let name = validate_clean_str("name", &req.name, MAX_NAME_LEN)?;
    if req.start_day > MAX_DAY_VALUE {
        return Err((StatusCode::BAD_REQUEST, format!("start_day must be <= {MAX_DAY_VALUE}")));
    }
    if req.duration_days == 0 || req.duration_days > MAX_DAY_VALUE {
        return Err((StatusCode::BAD_REQUEST, format!("duration_days must be in 1..={MAX_DAY_VALUE}")));
    }
    if !req.percent_complete.is_finite() || !(0.0..=100.0).contains(&req.percent_complete) {
        return Err((StatusCode::BAD_REQUEST, "percent_complete must be finite in [0.0, 100.0]".to_string()));
    }
    if req.predecessor_task_ids.len() > MAX_PREDECESSORS_API {
        return Err((StatusCode::BAD_REQUEST, format!("predecessor_task_ids exceeds cap {MAX_PREDECESSORS_API}")));
    }
    if req.element_ids.len() > MAX_ELEMENTS_API {
        return Err((StatusCode::BAD_REQUEST, format!("element_ids exceeds cap {MAX_ELEMENTS_API}")));
    }

    let mut seen_pred = BTreeSet::new();
    for &pid in &req.predecessor_task_ids {
        if pid == 0 || !seen_pred.insert(pid) {
            return Err((StatusCode::BAD_REQUEST, format!("invalid or duplicate predecessor_task_id {pid}")));
        }
    }
    let mut seen_el = BTreeSet::new();
    for &eid in &req.element_ids {
        if eid == 0 || !seen_el.insert(eid) {
            return Err((StatusCode::BAD_REQUEST, format!("invalid or duplicate element_id {eid}")));
        }
    }

    // Pre-validate ScheduleTask4DSpec before acquiring workset lease or write locks (fail-fast).
    let probe_spec = ScheduleTask4DSpec {
        id: 1,
        wbs_code: wbs_code.clone(),
        name: name.clone(),
        phase_id: None,
        start_day: req.start_day,
        duration_days: req.duration_days,
        predecessor_task_ids: req.predecessor_task_ids.clone(),
        element_ids: req.element_ids.clone(),
        percent_complete: req.percent_complete,
    };
    probe_spec.validate().map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid 4D task: {e}")))?;

    // Check Architecture workset lease BEFORE acquiring writer/history/catalog write locks.
    ensure_workset_not_locked_by_other(state, actor, "Architecture")?;

    let mut w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut h = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    if w.schedule_tasks_4d.len() >= MAX_STUDIO_SCHEDULE_TASKS_4D
        || w.schedule_tasks_4d.len() >= MAX_WRITER_SCHEDULE_TASKS_4D
        || cat.schedule_tasks_4d.len() >= MAX_TOTAL_SCHEDULE_TASK_RECORDS
    {
        return Err((StatusCode::CONFLICT, format!("4D schedule task cap ({MAX_STUDIO_SCHEDULE_TASKS_4D}) reached")));
    }

    let wbs_lower = wbs_code.to_ascii_lowercase();
    if w.schedule_tasks_4d.iter().any(|t| t.wbs_code.to_ascii_lowercase() == wbs_lower) {
        return Err((StatusCode::CONFLICT, format!("4D task with wbs_code '{wbs_code}' already exists")));
    }

    let active_task_ids: BTreeSet<u32> = w.schedule_tasks_4d.iter().map(|t| t.id).collect();
    for &pid in &req.predecessor_task_ids {
        if !active_task_ids.contains(&pid) {
            return Err((StatusCode::BAD_REQUEST, format!("unknown predecessor_task_id {pid}")));
        }
    }

    let mut known_model_ids: BTreeSet<u32> = w.elements.iter().filter(|e| e.placed).map(|e| e.id).collect();
    known_model_ids.extend(w.rebars.iter().map(|r| r.id));
    known_model_ids.extend(w.assemblies.iter().map(|a| a.id));
    known_model_ids.extend(w.structural_connections.iter().map(|sc| sc.id));
    known_model_ids.extend(w.model_group_instances.iter().map(|g| g.id));
    known_model_ids.extend(w.toposurfaces.iter().map(|t| t.id));
    known_model_ids.extend(w.building_pads.iter().map(|p| p.id));

    for &eid in &req.element_ids {
        if !known_model_ids.contains(&eid) {
            return Err((StatusCode::BAD_REQUEST, format!("unknown or unplaced element_id {eid}")));
        }
    }

    let task_id = alloc_next_writer_id(&w)?;
    let spec = ScheduleTask4DSpec {
        id: task_id,
        wbs_code: wbs_code.clone(),
        name: name.clone(),
        phase_id: None,
        start_day: req.start_day,
        duration_days: req.duration_days,
        predecessor_task_ids: req.predecessor_task_ids,
        element_ids: req.element_ids,
        percent_complete: req.percent_complete,
    };
    spec.validate().map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid 4D task: {e}")))?;

    // Push, evaluate CPM (validates DAG & overflow), and roll back on error.
    w.schedule_tasks_4d.push(spec.clone());
    let eval = match build_4d5d_schedule_inner(&w) {
        Ok(r) => r,
        Err(e) => {
            w.schedule_tasks_4d.pop();
            return Err(e);
        }
    };

    let record = StudioScheduleTask4DRecord { id: task_id };
    cat.schedule_tasks_4d.insert(record.id, record.clone());
    h.push_undo(StudioCommand::ScheduleTask4DCreated { record, spec });

    drop(cat);
    drop(h);
    drop(w);

    let task = eval
        .tasks
        .into_iter()
        .find(|t| t.task_id == task_id)
        .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "created 4D task missing from CPM report".to_string()))?;

    state.emit_studio_event("schedule_task_4d_created", actor, Some(task_id), Some("4D".to_string()));
    Ok(CreateScheduleTask4DResponse { task, project_duration_days: eval.project_duration_days, critical_task_ids: eval.critical_task_ids })
}

pub(crate) fn create_studio_cost_rate_inner(
    state: &StudioState,
    actor: &str,
    req: CreateCostRateRequest,
) -> Result<CreateCostRateResponse, (StatusCode, String)> {
    let classification_code = validate_clean_str("classification_code", &req.classification_code, MAX_CODE_LEN)?;
    let description = validate_clean_str("description", &req.description, MAX_DESC_LEN)?;
    let category = parse_category(&req.category)?;
    let unit = parse_qto_unit(&req.unit)?;
    if !req.unit_cost.is_finite() || req.unit_cost < 0.0 || req.unit_cost > MAX_UNIT_COST {
        return Err((StatusCode::BAD_REQUEST, format!("unit_cost must be finite in [0.0, {MAX_UNIT_COST}]")));
    }
    let currency = req.currency.trim().to_string();
    if currency.len() != 3 || !ALLOWED_ISO4217_CURRENCIES.contains(&currency.as_str()) {
        return Err((StatusCode::BAD_REQUEST, format!("currency '{currency}' must be a supported ISO-4217 code (e.g. USD, EUR, GBP)")));
    }
    if !req.waste_factor_pct.is_finite() || !(0.0..=100.0).contains(&req.waste_factor_pct) {
        return Err((StatusCode::BAD_REQUEST, "waste_factor_pct must be finite in [0.0, 100.0]".to_string()));
    }

    // Pre-validate CostRateSpec before acquiring workset lease or write locks (fail-fast).
    let probe_spec = CostRateSpec {
        id: 1,
        classification_code: classification_code.clone(),
        description: description.clone(),
        category,
        unit,
        unit_cost: req.unit_cost,
        currency: currency.clone(),
        waste_factor_pct: req.waste_factor_pct,
    };
    probe_spec.validate().map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid 5D cost rate: {e}")))?;

    // Check Architecture workset lease BEFORE acquiring writer/history/catalog write locks.
    ensure_workset_not_locked_by_other(state, actor, "Architecture")?;

    let mut w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut h = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    if w.cost_rates.len() >= MAX_STUDIO_COST_RATES
        || w.cost_rates.len() >= MAX_WRITER_COST_RATES
        || cat.cost_rates.len() >= MAX_TOTAL_COST_RATE_RECORDS
    {
        return Err((StatusCode::CONFLICT, format!("5D cost rate cap ({MAX_STUDIO_COST_RATES}) reached")));
    }

    let code_lower = classification_code.to_ascii_lowercase();
    if w.cost_rates.iter().any(|c| c.classification_code.to_ascii_lowercase() == code_lower) {
        return Err((StatusCode::CONFLICT, format!("cost rate with classification_code '{classification_code}' already exists")));
    }

    let cost_rate_id = alloc_next_writer_id(&w)?;
    let spec = CostRateSpec {
        id: cost_rate_id,
        classification_code: classification_code.clone(),
        description: description.clone(),
        category,
        unit,
        unit_cost: req.unit_cost,
        currency,
        waste_factor_pct: req.waste_factor_pct,
    };
    spec.validate().map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid 5D cost rate: {e}")))?;

    w.cost_rates.push(spec.clone());
    let eval = match build_4d5d_schedule_inner(&w) {
        Ok(r) => r,
        Err(e) => {
            w.cost_rates.pop();
            return Err(e);
        }
    };

    let record = StudioCostRateRecord { id: cost_rate_id };
    cat.cost_rates.insert(record.id, record.clone());
    h.push_undo(StudioCommand::CostRateCreated { record, spec });

    drop(cat);
    drop(h);
    drop(w);

    let cost_rate = eval
        .cost_rates
        .into_iter()
        .find(|c| c.cost_rate_id == cost_rate_id)
        .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "created 5D cost rate missing from QTO report".to_string()))?;

    state.emit_studio_event("cost_rate_created", actor, Some(cost_rate_id), Some("5D".to_string()));
    Ok(CreateCostRateResponse { cost_rate, totals_by_currency: eval.totals_by_currency })
}

pub(crate) fn get_studio_4d5d_schedule_inner(state: &StudioState) -> Result<Studio4D5DScheduleResponse, (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    build_4d5d_schedule_inner(&w)
}

pub(crate) async fn create_studio_schedule_task_4d(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateScheduleTask4DRequest>,
) -> Result<(StatusCode, Json<CreateScheduleTask4DResponse>), (StatusCode, String)> {
    let principal = require_studio_role(&state, &headers, Role::Editor)?;
    let resp = create_studio_schedule_task_4d_inner(&state, &principal.user, req)?;
    Ok((StatusCode::CREATED, Json(resp)))
}

pub(crate) async fn create_studio_cost_rate(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateCostRateRequest>,
) -> Result<(StatusCode, Json<CreateCostRateResponse>), (StatusCode, String)> {
    let principal = require_studio_role(&state, &headers, Role::Editor)?;
    let resp = create_studio_cost_rate_inner(&state, &principal.user, req)?;
    Ok((StatusCode::CREATED, Json(resp)))
}

pub(crate) async fn get_studio_4d5d_schedule(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Studio4D5DScheduleResponse>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(get_studio_4d5d_schedule_inner(&state)?))
}
