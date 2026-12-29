//! Phase 92: Renewable Energy, Microgrid & Utility-Scale Power Generation Systems Suite
//! (276 -> 279 MCP tools):
//! - PV #277: Utility-Scale Solar PV Array, String Voltage & Inverter Loading (IEC 61215 / NEC 690.7 / PVsyst)
//! - BS #278: Grid-Scale BESS Battery Storage, Thermal Heat Rejection & NFPA 855 Containment (NFPA 855 / UL 9540A / IFC 1207)
//! - ST #279: Utility Substation, Step-Up Transformer, IEC 60909 Short-Circuit & IEEE 80 Ground Grid (IEEE C57.12 / IEC 60909 / IEEE 80)

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use revcraft_cloud_workshare::Role;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{StudioCommand, StudioState, require_studio_role};

const MAX_PHASE92_ITEMS: usize = 512;
const KW_PER_REFRIGERATION_TON: f64 = 3.51685; // 1 US refrigeration ton = 12,000 BTU/h = 3.51685 kW

fn check_mcp_role(role: Role, required: Role, op: &str) -> Result<(), (StatusCode, String)> {
    let ok = match required {
        Role::Viewer => matches!(role, Role::Viewer | Role::Reviewer | Role::Editor | Role::Admin),
        Role::Reviewer => matches!(role, Role::Reviewer | Role::Editor | Role::Admin),
        Role::Editor => matches!(role, Role::Editor | Role::Admin),
        Role::Admin => matches!(role, Role::Admin),
    };
    if !ok {
        return Err((StatusCode::FORBIDDEN, format!("role {role:?} cannot {op}")));
    }
    Ok(())
}

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn validate_text(field: &str, value: &str, max_len: usize) -> Result<String, (StatusCode, String)> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.chars().count() > max_len {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must be 1..={max_len} non-whitespace characters")));
    }
    if trimmed.chars().any(|c| c.is_control()) {
        return Err((StatusCode::BAD_REQUEST, format!("{field} cannot contain control characters")));
    }
    Ok(trimmed.to_string())
}

fn check_finite_range(field: &str, value: f64, min: f64, max: f64) -> Result<f64, (StatusCode, String)> {
    if !value.is_finite() || value < min || value > max {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must be finite and within {min}..={max}")));
    }
    Ok(value)
}

fn lock_err(name: &str) -> (StatusCode, String) {
    (StatusCode::INTERNAL_SERVER_ERROR, format!("{name} lock poisoned"))
}

// ---------------------------------------------------------------------------
// 1. PV #277 — Utility-Scale Solar PV Array & Inverter/String Sizing
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct SolarPvArrayRecord {
    pub id: u32,
    pub name: String,
    pub category: String,
    pub system_voltage_v: f64,
    pub module_pmax_w: f64,
    pub module_voc_v: f64,
    pub module_vmp_v: f64,
    pub beta_voc_pct_per_c: f64,
    pub beta_vmp_pct_per_c: f64,
    pub t_min_c: f64,
    pub t_amb_max_c: f64,
    pub noct_c: f64,
    pub modules_per_string: u32,
    pub strings_per_inverter: u32,
    pub inverter_count: u32,
    pub inverter_ac_kw: f64,
    pub mppt_min_v: f64,
    pub mppt_max_v: f64,
    pub poa_kwh_m2_yr: f64,
    pub performance_ratio: f64,
    pub gcr: f64,
    pub voc_cold_v: f64,
    pub v_string_cold_v: f64,
    pub t_cell_max_c: f64,
    pub vmp_hot_v: f64,
    pub v_string_hot_v: f64,
    pub v_string_stc_v: f64,
    pub max_modules_per_string: u32,
    pub min_modules_per_string: u32,
    pub total_dc_kwp: f64,
    pub total_ac_kw: f64,
    pub dc_ac_ilr: f64,
    pub specific_yield_kwh_kwp_yr: f64,
    pub annual_energy_mwh: f64,
    pub compliant: bool,
    pub locked: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateSolarPvArrayRequest {
    pub name: String,
    pub category: String,
    pub system_voltage_v: f64,
    pub module_pmax_w: f64,
    pub module_voc_v: f64,
    pub module_vmp_v: f64,
    pub beta_voc_pct_per_c: f64,
    pub beta_vmp_pct_per_c: f64,
    pub t_min_c: f64,
    pub t_amb_max_c: f64,
    pub noct_c: f64,
    pub modules_per_string: u32,
    pub strings_per_inverter: u32,
    pub inverter_count: u32,
    pub inverter_ac_kw: f64,
    pub mppt_min_v: f64,
    pub mppt_max_v: f64,
    pub poa_kwh_m2_yr: f64,
    pub performance_ratio: f64,
    pub gcr: f64,
    #[serde(default)]
    pub locked: bool,
}

fn pv_category_limits(category: &str) -> Result<(f64, f64, f64, f64), (StatusCode, String)> {
    // Returns (min_ilr, max_ilr, min_pr, max_gcr)
    match category {
        "fixed_tilt_ground_mount" => Ok((1.10, 1.40, 0.75, 0.55)),
        "single_axis_tracker" => Ok((1.15, 1.45, 0.75, 0.45)),
        "rooftop_ballasted" => Ok((1.05, 1.35, 0.72, 0.80)),
        "carport_canopy" => Ok((1.05, 1.35, 0.72, 0.85)),
        "agrivoltaics_elevated" => Ok((1.05, 1.35, 0.75, 0.40)),
        "floating_pv_reservoir" => Ok((1.10, 1.40, 0.75, 0.75)),
        _ => Err((StatusCode::BAD_REQUEST, format!("unsupported solar PV category '{category}'"))),
    }
}

fn ross_cell_temp_c(t_amb_max_c: f64, noct_c: f64) -> f64 {
    // Ross/NOCT model at peak 1000 W/m^2 irradiance (NOCT rated at 800 W/m^2, 20 C ambient)
    t_amb_max_c + ((noct_c - 20.0) / 800.0) * 1000.0
}

fn build_solar_pv_array_item(id: u32, req: &CreateSolarPvArrayRequest) -> Result<SolarPvArrayRecord, (StatusCode, String)> {
    let name = validate_text("name", &req.name, 120)?;
    let (min_ilr, max_ilr, min_pr, max_gcr) = pv_category_limits(req.category.as_str())?;

    let v_sys = check_finite_range("system_voltage_v", req.system_voltage_v, 600.0, 1500.0)?;
    let pmax = check_finite_range("module_pmax_w", req.module_pmax_w, 200.0, 1000.0)?;
    let voc = check_finite_range("module_voc_v", req.module_voc_v, 25.0, 80.0)?;
    let vmp = check_finite_range("module_vmp_v", req.module_vmp_v, 20.0, 70.0)?;
    if vmp >= voc {
        return Err((StatusCode::BAD_REQUEST, "module_vmp_v must be strictly less than module_voc_v".into()));
    }
    let beta_voc = check_finite_range("beta_voc_pct_per_c", req.beta_voc_pct_per_c, -0.50, -0.15)?;
    let beta_vmp = check_finite_range("beta_vmp_pct_per_c", req.beta_vmp_pct_per_c, -0.60, -0.20)?;
    let t_min = check_finite_range("t_min_c", req.t_min_c, -45.0, 25.0)?;
    let t_amb_max = check_finite_range("t_amb_max_c", req.t_amb_max_c, 15.0, 55.0)?;
    if t_amb_max <= t_min {
        return Err((StatusCode::BAD_REQUEST, "t_amb_max_c must be greater than t_min_c".into()));
    }
    let noct = check_finite_range("noct_c", req.noct_c, 38.0, 52.0)?;
    if !(4..=40).contains(&req.modules_per_string) {
        return Err((StatusCode::BAD_REQUEST, "modules_per_string must be within 4..=40".into()));
    }
    if !(1..=400).contains(&req.strings_per_inverter) {
        return Err((StatusCode::BAD_REQUEST, "strings_per_inverter must be within 1..=400".into()));
    }
    if !(1..=500).contains(&req.inverter_count) {
        return Err((StatusCode::BAD_REQUEST, "inverter_count must be within 1..=500".into()));
    }
    let inv_ac_kw = check_finite_range("inverter_ac_kw", req.inverter_ac_kw, 10.0, 6000.0)?;
    let mppt_min = check_finite_range("mppt_min_v", req.mppt_min_v, 150.0, 1100.0)?;
    let mppt_max = check_finite_range("mppt_max_v", req.mppt_max_v, 300.0, 1450.0)?;
    if mppt_max <= mppt_min || mppt_max > v_sys {
        return Err((StatusCode::BAD_REQUEST, "mppt_max_v must satisfy mppt_min_v < mppt_max_v <= system_voltage_v".into()));
    }
    let poa = check_finite_range("poa_kwh_m2_yr", req.poa_kwh_m2_yr, 800.0, 2800.0)?;
    let pr = check_finite_range("performance_ratio", req.performance_ratio, 0.60, 0.92)?;
    let gcr = check_finite_range("gcr", req.gcr, 0.20, 0.85)?;

    // NEC 690.7 cold-temperature open-circuit voltage correction
    let voc_cold = voc * (1.0 + (beta_voc / 100.0) * (t_min - 25.0));
    let v_string_cold = voc_cold * (req.modules_per_string as f64);

    // Hot cell temperature & minimum operating MPPT string voltage
    let t_cell_max = ross_cell_temp_c(t_amb_max, noct);
    let vmp_hot = vmp * (1.0 + (beta_vmp / 100.0) * (t_cell_max - 25.0));
    if vmp_hot <= 0.0 {
        return Err((StatusCode::BAD_REQUEST, "computed hot Vmp is non-positive under extreme temperature inputs".into()));
    }
    let v_string_hot = vmp_hot * (req.modules_per_string as f64);
    let v_string_stc = vmp * (req.modules_per_string as f64);

    let max_modules_per_string = (v_sys / voc_cold).floor().max(0.0) as u32;
    let min_modules_per_string = (mppt_min / vmp_hot).ceil().max(1.0) as u32;

    let total_dc_kwp = (pmax * (req.modules_per_string as f64) * (req.strings_per_inverter as f64) * (req.inverter_count as f64)) / 1000.0;
    let total_ac_kw = inv_ac_kw * (req.inverter_count as f64);
    let dc_ac_ilr = total_dc_kwp / total_ac_kw;

    let specific_yield = poa * pr;
    let annual_energy_mwh = (total_dc_kwp * specific_yield) / 1000.0;

    // NEC 690.7 cold Voc <= system voltage; Ross/NOCT hot Vmp >= MPPT min; STC Vmp <= MPPT max
    let compliant = v_string_cold <= v_sys
        && v_string_hot >= mppt_min
        && v_string_stc <= mppt_max
        && dc_ac_ilr >= min_ilr
        && dc_ac_ilr <= max_ilr
        && pr >= min_pr
        && gcr <= max_gcr;

    Ok(SolarPvArrayRecord {
        id,
        name,
        category: req.category.clone(),
        system_voltage_v: v_sys,
        module_pmax_w: pmax,
        module_voc_v: voc,
        module_vmp_v: vmp,
        beta_voc_pct_per_c: beta_voc,
        beta_vmp_pct_per_c: beta_vmp,
        t_min_c: t_min,
        t_amb_max_c: t_amb_max,
        noct_c: noct,
        modules_per_string: req.modules_per_string,
        strings_per_inverter: req.strings_per_inverter,
        inverter_count: req.inverter_count,
        inverter_ac_kw: inv_ac_kw,
        mppt_min_v: mppt_min,
        mppt_max_v: mppt_max,
        poa_kwh_m2_yr: poa,
        performance_ratio: pr,
        gcr,
        voc_cold_v: round3(voc_cold),
        v_string_cold_v: round2(v_string_cold),
        t_cell_max_c: round2(t_cell_max),
        vmp_hot_v: round3(vmp_hot),
        v_string_hot_v: round2(v_string_hot),
        v_string_stc_v: round2(v_string_stc),
        max_modules_per_string,
        min_modules_per_string,
        total_dc_kwp: round2(total_dc_kwp),
        total_ac_kw: round2(total_ac_kw),
        dc_ac_ilr: round3(dc_ac_ilr),
        specific_yield_kwh_kwp_yr: round2(specific_yield),
        annual_energy_mwh: round2(annual_energy_mwh),
        compliant,
        locked: req.locked,
    })
}

pub(crate) async fn api_list_solar_pv_arrays(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let cat = state.catalog.read().map_err(|_| lock_err("catalog"))?;
    Ok(Json(json!({ "items": cat.solar_pv_arrays })))
}

pub(crate) async fn api_create_solar_pv_array(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateSolarPvArrayRequest>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let mut item = build_solar_pv_array_item(0, &req)?;
    let mut hist = state.history.write().map_err(|_| lock_err("history"))?;
    let mut cat = state.catalog.write().map_err(|_| lock_err("catalog"))?;
    if cat.solar_pv_arrays.len() >= MAX_PHASE92_ITEMS {
        return Err((StatusCode::BAD_REQUEST, format!("solar PV array cap ({MAX_PHASE92_ITEMS}) reached")));
    }
    let next_id = cat
        .solar_pv_arrays
        .iter()
        .map(|x| x.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "solar PV array id overflow".to_string()))?;
    item.id = next_id;
    let before = cat.solar_pv_arrays.clone();
    cat.solar_pv_arrays.push(item.clone());
    let after = cat.solar_pv_arrays.clone();
    hist.push_undo(StudioCommand::SolarPvArraysReplaced { before, after });
    Ok((StatusCode::CREATED, Json(json!({ "item": item }))))
}

pub(crate) async fn api_delete_solar_pv_array(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    if id == 0 {
        return Err((StatusCode::BAD_REQUEST, "id must be >= 1".to_string()));
    }
    let mut hist = state.history.write().map_err(|_| lock_err("history"))?;
    let mut cat = state.catalog.write().map_err(|_| lock_err("catalog"))?;
    let pos = cat
        .solar_pv_arrays
        .iter()
        .position(|x| x.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("solar PV array {id} not found")))?;
    if cat.solar_pv_arrays[pos].locked {
        return Err((StatusCode::CONFLICT, format!("solar PV array {id} is locked")));
    }
    let before = cat.solar_pv_arrays.clone();
    let removed = cat.solar_pv_arrays.remove(pos);
    let after = cat.solar_pv_arrays.clone();
    hist.push_undo(StudioCommand::SolarPvArraysReplaced { before, after });
    Ok(Json(json!({ "deleted": removed })))
}

// ---------------------------------------------------------------------------
// 2. BS #278 — Grid-Scale BESS Battery Storage & NFPA 855 Thermal Containment
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct BessStorageRecord {
    pub id: u32,
    pub name: String,
    pub category: String,
    pub nameplate_mwh: f64,
    pub rated_power_mw: f64,
    pub dod_pct: f64,
    pub eol_soh_pct: f64,
    pub round_trip_eff_pct: f64,
    pub enclosure_count: u32,
    pub enclosure_floor_area_m2: f64,
    pub fire_barrier_2hr: bool,
    pub separation_setback_m: f64,
    pub exhaust_vent_l_s_m2: f64,
    pub ambient_temp_c: f64,
    pub usable_eol_mwh: f64,
    pub c_rate: f64,
    pub duration_h: f64,
    pub heat_rejection_kw: f64,
    pub cooling_tons_tr: f64,
    pub energy_per_enclosure_mwh: f64,
    pub total_exhaust_l_s: f64,
    pub required_setback_m: f64,
    pub compliant: bool,
    pub locked: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateBessStorageRequest {
    pub name: String,
    pub category: String,
    pub nameplate_mwh: f64,
    pub rated_power_mw: f64,
    pub dod_pct: f64,
    pub eol_soh_pct: f64,
    pub round_trip_eff_pct: f64,
    pub enclosure_count: u32,
    pub enclosure_floor_area_m2: f64,
    #[serde(default)]
    pub fire_barrier_2hr: bool,
    pub separation_setback_m: f64,
    pub exhaust_vent_l_s_m2: f64,
    pub ambient_temp_c: f64,
    #[serde(default)]
    pub locked: bool,
}

fn bess_category_limits(category: &str, fire_barrier_2hr: bool) -> Result<(f64, f64, f64, f64), (StatusCode, String)> {
    // Returns (req_setback_m, req_exhaust_l_s_m2, max_c_rate, max_mwh_per_enclosure)
    // Outdoor containerized enclosures cap at 6.0 MWh assuming UL 9540A large-scale fire testing; indoor NMC vaults cap at 0.60 MWh (NFPA 855).
    let li_setback = if fire_barrier_2hr { 1.5 } else { 3.0 };
    match category {
        "lfp_containerized" => Ok((li_setback, 5.1, 1.00, 6.0)),
        "nmc_indoor_vault" => Ok((li_setback, 5.1, 2.00, 0.60)),
        "vanadium_flow_battery" => Ok((0.9, 2.5, 0.50, 10.0)),
        "sodium_ion_modular" => Ok((li_setback, 5.1, 2.00, 6.0)),
        "hybrid_pv_coupled" => Ok((li_setback, 5.1, 1.00, 6.0)),
        "microgrid_peak_shaving" => Ok((li_setback, 5.1, 1.00, 6.0)),
        _ => Err((StatusCode::BAD_REQUEST, format!("unsupported BESS category '{category}'"))),
    }
}

fn build_bess_storage_item(id: u32, req: &CreateBessStorageRequest) -> Result<BessStorageRecord, (StatusCode, String)> {
    let name = validate_text("name", &req.name, 120)?;
    let (req_setback, req_exhaust, max_c_rate, max_mwh_enc) = bess_category_limits(req.category.as_str(), req.fire_barrier_2hr)?;

    let nameplate_mwh = check_finite_range("nameplate_mwh", req.nameplate_mwh, 0.1, 2000.0)?;
    let rated_power_mw = check_finite_range("rated_power_mw", req.rated_power_mw, 0.05, 500.0)?;
    let dod_pct = check_finite_range("dod_pct", req.dod_pct, 50.0, 100.0)?;
    let eol_soh_pct = check_finite_range("eol_soh_pct", req.eol_soh_pct, 60.0, 95.0)?;
    let rte_pct = check_finite_range("round_trip_eff_pct", req.round_trip_eff_pct, 60.0, 96.0)?;
    if !(1..=500).contains(&req.enclosure_count) {
        return Err((StatusCode::BAD_REQUEST, "enclosure_count must be within 1..=500".into()));
    }
    let area_m2 = check_finite_range("enclosure_floor_area_m2", req.enclosure_floor_area_m2, 4.0, 500.0)?;
    let setback_m = check_finite_range("separation_setback_m", req.separation_setback_m, 0.5, 30.0)?;
    let exhaust = check_finite_range("exhaust_vent_l_s_m2", req.exhaust_vent_l_s_m2, 0.0, 30.0)?;
    let ambient_temp_c = check_finite_range("ambient_temp_c", req.ambient_temp_c, -20.0, 55.0)?;

    let usable_eol_mwh = nameplate_mwh * (dod_pct / 100.0) * (eol_soh_pct / 100.0);
    let c_rate = rated_power_mw / nameplate_mwh;
    // DC-side usable EOL discharge duration at rated power (gross of inverter one-way conversion loss)
    let duration_h = usable_eol_mwh / rated_power_mw;

    // Exact discharge thermal heat rejection: P_out = eta_1way * P_internal => Q_heat = P_out * (1/eta_1way - 1)
    let eta_one_way = (rte_pct / 100.0).sqrt();
    let heat_rejection_kw = rated_power_mw * 1000.0 * (1.0 / eta_one_way - 1.0);
    let cooling_tons_tr = heat_rejection_kw / KW_PER_REFRIGERATION_TON;

    let energy_per_enclosure_mwh = nameplate_mwh / (req.enclosure_count as f64);
    let total_exhaust_l_s = exhaust * area_m2 * (req.enclosure_count as f64);

    let compliant = setback_m >= req_setback
        && exhaust >= req_exhaust
        && c_rate <= max_c_rate
        && energy_per_enclosure_mwh <= max_mwh_enc
        && ambient_temp_c <= 45.0;

    Ok(BessStorageRecord {
        id,
        name,
        category: req.category.clone(),
        nameplate_mwh,
        rated_power_mw,
        dod_pct,
        eol_soh_pct,
        round_trip_eff_pct: rte_pct,
        enclosure_count: req.enclosure_count,
        enclosure_floor_area_m2: area_m2,
        fire_barrier_2hr: req.fire_barrier_2hr,
        separation_setback_m: setback_m,
        exhaust_vent_l_s_m2: exhaust,
        ambient_temp_c,
        usable_eol_mwh: round2(usable_eol_mwh),
        c_rate: round3(c_rate),
        duration_h: round2(duration_h),
        heat_rejection_kw: round2(heat_rejection_kw),
        cooling_tons_tr: round2(cooling_tons_tr),
        energy_per_enclosure_mwh: round3(energy_per_enclosure_mwh),
        total_exhaust_l_s: round2(total_exhaust_l_s),
        required_setback_m: req_setback,
        compliant,
        locked: req.locked,
    })
}

pub(crate) async fn api_list_bess_storage(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let cat = state.catalog.read().map_err(|_| lock_err("catalog"))?;
    Ok(Json(json!({ "items": cat.bess_storage_systems })))
}

pub(crate) async fn api_create_bess_storage(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateBessStorageRequest>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let mut item = build_bess_storage_item(0, &req)?;
    let mut hist = state.history.write().map_err(|_| lock_err("history"))?;
    let mut cat = state.catalog.write().map_err(|_| lock_err("catalog"))?;
    if cat.bess_storage_systems.len() >= MAX_PHASE92_ITEMS {
        return Err((StatusCode::BAD_REQUEST, format!("BESS storage cap ({MAX_PHASE92_ITEMS}) reached")));
    }
    let next_id = cat
        .bess_storage_systems
        .iter()
        .map(|x| x.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "BESS storage id overflow".to_string()))?;
    item.id = next_id;
    let before = cat.bess_storage_systems.clone();
    cat.bess_storage_systems.push(item.clone());
    let after = cat.bess_storage_systems.clone();
    hist.push_undo(StudioCommand::BessStorageSystemsReplaced { before, after });
    Ok((StatusCode::CREATED, Json(json!({ "item": item }))))
}

pub(crate) async fn api_delete_bess_storage(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    if id == 0 {
        return Err((StatusCode::BAD_REQUEST, "id must be >= 1".to_string()));
    }
    let mut hist = state.history.write().map_err(|_| lock_err("history"))?;
    let mut cat = state.catalog.write().map_err(|_| lock_err("catalog"))?;
    let pos = cat
        .bess_storage_systems
        .iter()
        .position(|x| x.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("BESS storage {id} not found")))?;
    if cat.bess_storage_systems[pos].locked {
        return Err((StatusCode::CONFLICT, format!("BESS storage {id} is locked")));
    }
    let before = cat.bess_storage_systems.clone();
    let removed = cat.bess_storage_systems.remove(pos);
    let after = cat.bess_storage_systems.clone();
    hist.push_undo(StudioCommand::BessStorageSystemsReplaced { before, after });
    Ok(Json(json!({ "deleted": removed })))
}

// ---------------------------------------------------------------------------
// 3. ST #279 — Utility Substation, Step-Up Transformer & IEC 60909 / IEEE 80
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct SubstationTransformerRecord {
    pub id: u32,
    pub name: String,
    pub category: String,
    pub rated_mva: f64,
    pub hv_kv: f64,
    pub lv_kv: f64,
    pub impedance_pct: f64,
    pub xr_ratio: f64,
    pub grid_sc_mva: f64,
    pub no_load_loss_kw: f64,
    pub load_loss_kw: f64,
    pub load_factor: f64,
    pub power_factor: f64,
    pub lv_breaker_ka: f64,
    pub soil_resistivity_ohm_m: f64,
    pub grid_area_m2: f64,
    pub buried_conductor_m: f64,
    pub i_hv_rated_a: f64,
    pub i_lv_rated_a: f64,
    pub i_sc_lv_ka: f64,
    pub kappa_peak_factor: f64,
    pub i_peak_lv_ka: f64,
    pub total_loss_kw: f64,
    pub efficiency_pct: f64,
    pub r_grid_ohm: f64,
    pub compliant: bool,
    pub locked: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateSubstationTransformerRequest {
    pub name: String,
    pub category: String,
    pub rated_mva: f64,
    pub hv_kv: f64,
    pub lv_kv: f64,
    pub impedance_pct: f64,
    pub xr_ratio: f64,
    pub grid_sc_mva: f64,
    pub no_load_loss_kw: f64,
    pub load_loss_kw: f64,
    pub load_factor: f64,
    pub power_factor: f64,
    pub lv_breaker_ka: f64,
    pub soil_resistivity_ohm_m: f64,
    pub grid_area_m2: f64,
    pub buried_conductor_m: f64,
    #[serde(default)]
    pub locked: bool,
}

fn substation_category_limits(category: &str) -> Result<(f64, f64), (StatusCode, String)> {
    // Returns (min_efficiency_pct, max_r_grid_ohm)
    match category {
        "collector_substation_gsut" => Ok((98.5, 1.0)),
        "switchyard_ais_bay" => Ok((98.5, 1.0)),
        "gas_insulated_gis" => Ok((98.5, 1.0)),
        "microgrid_pcc_interconnect" => Ok((98.0, 5.0)),
        "wind_turbine_padmount" => Ok((98.0, 5.0)),
        "hvdc_converter_station" => Ok((98.5, 1.0)),
        _ => Err((StatusCode::BAD_REQUEST, format!("unsupported substation category '{category}'"))),
    }
}

fn ieee80_sverak_grid_resistance_ohm(rho_ohm_m: f64, area_m2: f64, l_cond_m: f64) -> f64 {
    // IEEE Std 80-2013 Eq. 57 (Sverak) at standard burial depth h = 0.5 m
    let h = 0.5;
    let term_area = (20.0 * area_m2).sqrt();
    let depth_factor = 1.0 + 1.0 / (1.0 + h * (20.0 / area_m2).sqrt());
    rho_ohm_m * (1.0 / l_cond_m + (1.0 / term_area) * depth_factor)
}

fn build_substation_transformer_item(
    id: u32,
    req: &CreateSubstationTransformerRequest,
) -> Result<SubstationTransformerRecord, (StatusCode, String)> {
    let name = validate_text("name", &req.name, 120)?;
    let (min_eff, max_r_grid) = substation_category_limits(req.category.as_str())?;

    let rated_mva = check_finite_range("rated_mva", req.rated_mva, 0.5, 1500.0)?;
    let hv_kv = check_finite_range("hv_kv", req.hv_kv, 11.0, 765.0)?;
    let lv_kv = check_finite_range("lv_kv", req.lv_kv, 0.48, 230.0)?;
    if lv_kv >= hv_kv {
        return Err((StatusCode::BAD_REQUEST, "lv_kv must be strictly less than hv_kv".into()));
    }
    let z_pct = check_finite_range("impedance_pct", req.impedance_pct, 3.5, 22.0)?;
    let xr = check_finite_range("xr_ratio", req.xr_ratio, 3.0, 60.0)?;
    let grid_sc_mva = check_finite_range("grid_sc_mva", req.grid_sc_mva, 50.0, 50_000.0)?;
    let p_nl = check_finite_range("no_load_loss_kw", req.no_load_loss_kw, 0.5, 1500.0)?;
    let p_ll = check_finite_range("load_loss_kw", req.load_loss_kw, 2.0, 8000.0)?;
    let lf = check_finite_range("load_factor", req.load_factor, 0.10, 1.20)?;
    let pf = check_finite_range("power_factor", req.power_factor, 0.80, 1.00)?;
    let breaker_ka = check_finite_range("lv_breaker_ka", req.lv_breaker_ka, 10.0, 100.0)?;
    let rho = check_finite_range("soil_resistivity_ohm_m", req.soil_resistivity_ohm_m, 5.0, 2000.0)?;
    let area_m2 = check_finite_range("grid_area_m2", req.grid_area_m2, 16.0, 100_000.0)?;
    let l_cond = check_finite_range("buried_conductor_m", req.buried_conductor_m, 20.0, 50_000.0)?;

    let sqrt3 = 3.0_f64.sqrt();
    let i_hv_rated_a = (rated_mva * 1_000_000.0) / (sqrt3 * hv_kv * 1_000.0);
    let i_lv_rated_a = (rated_mva * 1_000_000.0) / (sqrt3 * lv_kv * 1_000.0);

    // IEC 60909 voltage factor c_max: 1.05 for LV <= 1 kV, 1.10 for MV/HV > 1 kV
    // Conservative scalar impedance sum (omitting c_max scaling on upstream z_Q yields ~1-2% conservative upper bound on I_sc)
    let c_max = if lv_kv <= 1.0 { 1.05 } else { 1.10 };
    let z_total_pu = (z_pct / 100.0) + (rated_mva / grid_sc_mva);
    let i_sc_lv_ka = (c_max * i_lv_rated_a / z_total_pu) / 1000.0;
    let kappa = 1.02 + 0.98 * (-3.0 / xr).exp();
    let i_peak_lv_ka = kappa * std::f64::consts::SQRT_2 * i_sc_lv_ka;

    let total_loss_kw = p_nl + p_ll * lf * lf;
    let p_out_kw = rated_mva * 1000.0 * pf * lf;
    let efficiency_pct = (p_out_kw / (p_out_kw + total_loss_kw)) * 100.0;

    let r_grid_ohm = ieee80_sverak_grid_resistance_ohm(rho, area_m2, l_cond);

    let compliant = i_sc_lv_ka <= breaker_ka && lf <= 1.00 && efficiency_pct >= min_eff && r_grid_ohm <= max_r_grid;

    Ok(SubstationTransformerRecord {
        id,
        name,
        category: req.category.clone(),
        rated_mva,
        hv_kv,
        lv_kv,
        impedance_pct: z_pct,
        xr_ratio: xr,
        grid_sc_mva,
        no_load_loss_kw: p_nl,
        load_loss_kw: p_ll,
        load_factor: lf,
        power_factor: pf,
        lv_breaker_ka: breaker_ka,
        soil_resistivity_ohm_m: rho,
        grid_area_m2: area_m2,
        buried_conductor_m: l_cond,
        i_hv_rated_a: round2(i_hv_rated_a),
        i_lv_rated_a: round2(i_lv_rated_a),
        i_sc_lv_ka: round3(i_sc_lv_ka),
        kappa_peak_factor: round3(kappa),
        i_peak_lv_ka: round2(i_peak_lv_ka),
        total_loss_kw: round2(total_loss_kw),
        efficiency_pct: round3(efficiency_pct),
        r_grid_ohm: round3(r_grid_ohm),
        compliant,
        locked: req.locked,
    })
}

pub(crate) async fn api_list_substation_transformers(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let cat = state.catalog.read().map_err(|_| lock_err("catalog"))?;
    Ok(Json(json!({ "items": cat.substation_transformers })))
}

pub(crate) async fn api_create_substation_transformer(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateSubstationTransformerRequest>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let mut item = build_substation_transformer_item(0, &req)?;
    let mut hist = state.history.write().map_err(|_| lock_err("history"))?;
    let mut cat = state.catalog.write().map_err(|_| lock_err("catalog"))?;
    if cat.substation_transformers.len() >= MAX_PHASE92_ITEMS {
        return Err((StatusCode::BAD_REQUEST, format!("substation transformer cap ({MAX_PHASE92_ITEMS}) reached")));
    }
    let next_id = cat
        .substation_transformers
        .iter()
        .map(|x| x.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "substation transformer id overflow".to_string()))?;
    item.id = next_id;
    let before = cat.substation_transformers.clone();
    cat.substation_transformers.push(item.clone());
    let after = cat.substation_transformers.clone();
    hist.push_undo(StudioCommand::SubstationTransformersReplaced { before, after });
    Ok((StatusCode::CREATED, Json(json!({ "item": item }))))
}

pub(crate) async fn api_delete_substation_transformer(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    if id == 0 {
        return Err((StatusCode::BAD_REQUEST, "id must be >= 1".to_string()));
    }
    let mut hist = state.history.write().map_err(|_| lock_err("history"))?;
    let mut cat = state.catalog.write().map_err(|_| lock_err("catalog"))?;
    let pos = cat
        .substation_transformers
        .iter()
        .position(|x| x.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("substation transformer {id} not found")))?;
    if cat.substation_transformers[pos].locked {
        return Err((StatusCode::CONFLICT, format!("substation transformer {id} is locked")));
    }
    let before = cat.substation_transformers.clone();
    let removed = cat.substation_transformers.remove(pos);
    let after = cat.substation_transformers.clone();
    hist.push_undo(StudioCommand::SubstationTransformersReplaced { before, after });
    Ok(Json(json!({ "deleted": removed })))
}

// ---------------------------------------------------------------------------
// MCP 2025-03-26 Dispatchers (Tools #277, #278, #279)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct McpListArgs {
    #[allow(dead_code)]
    action: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct McpDeleteArgs {
    #[allow(dead_code)]
    action: String,
    id: u32,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct McpCreateSolarPvArgs {
    #[allow(dead_code)]
    action: String,
    #[serde(flatten)]
    req: CreateSolarPvArrayRequest,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct McpCreateBessArgs {
    #[allow(dead_code)]
    action: String,
    #[serde(flatten)]
    req: CreateBessStorageRequest,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct McpCreateSubstationArgs {
    #[allow(dead_code)]
    action: String,
    #[serde(flatten)]
    req: CreateSubstationTransformerRequest,
}

pub(crate) fn mcp_manage_solar_pv_array(state: &StudioState, _actor: &str, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let action = args
        .get("action")
        .and_then(Value::as_str)
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "missing action (list|create|delete)".to_string()))?;
    match action {
        "list" => {
            check_mcp_role(role, Role::Viewer, "list solar PV arrays")?;
            let _: McpListArgs = serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid list args: {e}")))?;
            let cat = state.catalog.read().map_err(|_| lock_err("catalog"))?;
            Ok(json!({ "items": cat.solar_pv_arrays }))
        }
        "create" => {
            check_mcp_role(role, Role::Editor, "create solar PV array")?;
            let parsed: McpCreateSolarPvArgs =
                serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid create args: {e}")))?;
            let mut item = build_solar_pv_array_item(0, &parsed.req)?;
            let mut hist = state.history.write().map_err(|_| lock_err("history"))?;
            let mut cat = state.catalog.write().map_err(|_| lock_err("catalog"))?;
            if cat.solar_pv_arrays.len() >= MAX_PHASE92_ITEMS {
                return Err((StatusCode::BAD_REQUEST, format!("solar PV array cap ({MAX_PHASE92_ITEMS}) reached")));
            }
            let next_id = cat
                .solar_pv_arrays
                .iter()
                .map(|x| x.id)
                .max()
                .unwrap_or(0)
                .checked_add(1)
                .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "solar PV array id overflow".to_string()))?;
            item.id = next_id;
            let before = cat.solar_pv_arrays.clone();
            cat.solar_pv_arrays.push(item.clone());
            let after = cat.solar_pv_arrays.clone();
            hist.push_undo(StudioCommand::SolarPvArraysReplaced { before, after });
            Ok(json!({ "item": item }))
        }
        "delete" => {
            check_mcp_role(role, Role::Editor, "delete solar PV array")?;
            let parsed: McpDeleteArgs =
                serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid delete args: {e}")))?;
            if parsed.id == 0 {
                return Err((StatusCode::BAD_REQUEST, "id must be >= 1".to_string()));
            }
            let mut hist = state.history.write().map_err(|_| lock_err("history"))?;
            let mut cat = state.catalog.write().map_err(|_| lock_err("catalog"))?;
            let pos = cat
                .solar_pv_arrays
                .iter()
                .position(|x| x.id == parsed.id)
                .ok_or_else(|| (StatusCode::NOT_FOUND, format!("solar PV array {} not found", parsed.id)))?;
            if cat.solar_pv_arrays[pos].locked {
                return Err((StatusCode::CONFLICT, format!("solar PV array {} is locked", parsed.id)));
            }
            let before = cat.solar_pv_arrays.clone();
            let removed = cat.solar_pv_arrays.remove(pos);
            let after = cat.solar_pv_arrays.clone();
            hist.push_undo(StudioCommand::SolarPvArraysReplaced { before, after });
            Ok(json!({ "deleted": removed }))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{other}' (expected list|create|delete)"))),
    }
}

pub(crate) fn mcp_manage_bess_storage(state: &StudioState, _actor: &str, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let action = args
        .get("action")
        .and_then(Value::as_str)
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "missing action (list|create|delete)".to_string()))?;
    match action {
        "list" => {
            check_mcp_role(role, Role::Viewer, "list BESS storage systems")?;
            let _: McpListArgs = serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid list args: {e}")))?;
            let cat = state.catalog.read().map_err(|_| lock_err("catalog"))?;
            Ok(json!({ "items": cat.bess_storage_systems }))
        }
        "create" => {
            check_mcp_role(role, Role::Editor, "create BESS storage system")?;
            let parsed: McpCreateBessArgs =
                serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid create args: {e}")))?;
            let mut item = build_bess_storage_item(0, &parsed.req)?;
            let mut hist = state.history.write().map_err(|_| lock_err("history"))?;
            let mut cat = state.catalog.write().map_err(|_| lock_err("catalog"))?;
            if cat.bess_storage_systems.len() >= MAX_PHASE92_ITEMS {
                return Err((StatusCode::BAD_REQUEST, format!("BESS storage cap ({MAX_PHASE92_ITEMS}) reached")));
            }
            let next_id = cat
                .bess_storage_systems
                .iter()
                .map(|x| x.id)
                .max()
                .unwrap_or(0)
                .checked_add(1)
                .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "BESS storage id overflow".to_string()))?;
            item.id = next_id;
            let before = cat.bess_storage_systems.clone();
            cat.bess_storage_systems.push(item.clone());
            let after = cat.bess_storage_systems.clone();
            hist.push_undo(StudioCommand::BessStorageSystemsReplaced { before, after });
            Ok(json!({ "item": item }))
        }
        "delete" => {
            check_mcp_role(role, Role::Editor, "delete BESS storage system")?;
            let parsed: McpDeleteArgs =
                serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid delete args: {e}")))?;
            if parsed.id == 0 {
                return Err((StatusCode::BAD_REQUEST, "id must be >= 1".to_string()));
            }
            let mut hist = state.history.write().map_err(|_| lock_err("history"))?;
            let mut cat = state.catalog.write().map_err(|_| lock_err("catalog"))?;
            let pos = cat
                .bess_storage_systems
                .iter()
                .position(|x| x.id == parsed.id)
                .ok_or_else(|| (StatusCode::NOT_FOUND, format!("BESS storage {} not found", parsed.id)))?;
            if cat.bess_storage_systems[pos].locked {
                return Err((StatusCode::CONFLICT, format!("BESS storage {} is locked", parsed.id)));
            }
            let before = cat.bess_storage_systems.clone();
            let removed = cat.bess_storage_systems.remove(pos);
            let after = cat.bess_storage_systems.clone();
            hist.push_undo(StudioCommand::BessStorageSystemsReplaced { before, after });
            Ok(json!({ "deleted": removed }))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{other}' (expected list|create|delete)"))),
    }
}

pub(crate) fn mcp_manage_substation_transformer(
    state: &StudioState,
    _actor: &str,
    role: Role,
    args: Value,
) -> Result<Value, (StatusCode, String)> {
    let action = args
        .get("action")
        .and_then(Value::as_str)
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "missing action (list|create|delete)".to_string()))?;
    match action {
        "list" => {
            check_mcp_role(role, Role::Viewer, "list substation transformers")?;
            let _: McpListArgs = serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid list args: {e}")))?;
            let cat = state.catalog.read().map_err(|_| lock_err("catalog"))?;
            Ok(json!({ "items": cat.substation_transformers }))
        }
        "create" => {
            check_mcp_role(role, Role::Editor, "create substation transformer")?;
            let parsed: McpCreateSubstationArgs =
                serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid create args: {e}")))?;
            let mut item = build_substation_transformer_item(0, &parsed.req)?;
            let mut hist = state.history.write().map_err(|_| lock_err("history"))?;
            let mut cat = state.catalog.write().map_err(|_| lock_err("catalog"))?;
            if cat.substation_transformers.len() >= MAX_PHASE92_ITEMS {
                return Err((StatusCode::BAD_REQUEST, format!("substation transformer cap ({MAX_PHASE92_ITEMS}) reached")));
            }
            let next_id = cat
                .substation_transformers
                .iter()
                .map(|x| x.id)
                .max()
                .unwrap_or(0)
                .checked_add(1)
                .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "substation transformer id overflow".to_string()))?;
            item.id = next_id;
            let before = cat.substation_transformers.clone();
            cat.substation_transformers.push(item.clone());
            let after = cat.substation_transformers.clone();
            hist.push_undo(StudioCommand::SubstationTransformersReplaced { before, after });
            Ok(json!({ "item": item }))
        }
        "delete" => {
            check_mcp_role(role, Role::Editor, "delete substation transformer")?;
            let parsed: McpDeleteArgs =
                serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid delete args: {e}")))?;
            if parsed.id == 0 {
                return Err((StatusCode::BAD_REQUEST, "id must be >= 1".to_string()));
            }
            let mut hist = state.history.write().map_err(|_| lock_err("history"))?;
            let mut cat = state.catalog.write().map_err(|_| lock_err("catalog"))?;
            let pos = cat
                .substation_transformers
                .iter()
                .position(|x| x.id == parsed.id)
                .ok_or_else(|| (StatusCode::NOT_FOUND, format!("substation transformer {} not found", parsed.id)))?;
            if cat.substation_transformers[pos].locked {
                return Err((StatusCode::CONFLICT, format!("substation transformer {} is locked", parsed.id)));
            }
            let before = cat.substation_transformers.clone();
            let removed = cat.substation_transformers.remove(pos);
            let after = cat.substation_transformers.clone();
            hist.push_undo(StudioCommand::SubstationTransformersReplaced { before, after });
            Ok(json!({ "deleted": removed }))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{other}' (expected list|create|delete)"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phase92_helpers_rbac_ross_noct_and_ieee80_edge_cases() {
        // Unicode char-count enforcement (120 chars OK, 121 chars rejected)
        let ok_unicode = "é".repeat(120);
        assert!(validate_text("name", &ok_unicode, 120).is_ok());
        let too_long_unicode = "é".repeat(121);
        assert!(validate_text("name", &too_long_unicode, 120).is_err());
        assert!(validate_text("name", "  \t  ", 120).is_err());
        assert!(validate_text("name", "bad\u{0007}ctrl", 120).is_err());

        // check_finite_range
        assert!(check_finite_range("x", f64::NAN, 0.0, 10.0).is_err());
        assert!(check_finite_range("x", f64::INFINITY, 0.0, 10.0).is_err());
        assert!(check_finite_range("x", -0.1, 0.0, 10.0).is_err());
        assert!(check_finite_range("x", 10.0, 0.0, 10.0).is_ok());

        // Full RBAC matrix
        assert!(check_mcp_role(Role::Viewer, Role::Viewer, "op").is_ok());
        assert!(check_mcp_role(Role::Viewer, Role::Reviewer, "op").is_err());
        assert!(check_mcp_role(Role::Reviewer, Role::Reviewer, "op").is_ok());
        assert!(check_mcp_role(Role::Reviewer, Role::Editor, "op").is_err());
        assert!(check_mcp_role(Role::Editor, Role::Editor, "op").is_ok());
        assert!(check_mcp_role(Role::Editor, Role::Admin, "op").is_err());
        assert!(check_mcp_role(Role::Admin, Role::Admin, "op").is_ok());

        // Ross NOCT & IEEE 80 Sverak sanity
        assert!((ross_cell_temp_c(40.0, 45.0) - 71.25).abs() < 1e-9);
        let r = ieee80_sverak_grid_resistance_ohm(60.0, 4900.0, 1800.0);
        assert!((r - 0.409).abs() < 0.005, "unexpected r={r}");

        // Cap constant & overflow guard sanity
        assert_eq!(MAX_PHASE92_ITEMS, 512);
        assert!(u32::MAX.checked_add(1).is_none());

        // Cross-field PV invariants & LV <= 1 kV IEC 60909 c_max=1.05 branch
        let mut pv_bad_mppt = CreateSolarPvArrayRequest {
            name: "PV-MPPT".into(),
            category: "single_axis_tracker".into(),
            system_voltage_v: 1500.0,
            module_pmax_w: 550.0,
            module_voc_v: 49.6,
            module_vmp_v: 41.8,
            beta_voc_pct_per_c: -0.26,
            beta_vmp_pct_per_c: -0.34,
            t_min_c: -10.0,
            t_amb_max_c: 40.0,
            noct_c: 45.0,
            modules_per_string: 26,
            strings_per_inverter: 240,
            inverter_count: 10,
            inverter_ac_kw: 2880.0,
            mppt_min_v: 1000.0,
            mppt_max_v: 900.0,
            poa_kwh_m2_yr: 2100.0,
            performance_ratio: 0.835,
            gcr: 0.36,
            locked: false,
        };
        assert_eq!(build_solar_pv_array_item(1, &pv_bad_mppt).unwrap_err().0, StatusCode::BAD_REQUEST);
        pv_bad_mppt.mppt_max_v = 1600.0;
        assert_eq!(build_solar_pv_array_item(1, &pv_bad_mppt).unwrap_err().0, StatusCode::BAD_REQUEST);

        let lv_st = CreateSubstationTransformerRequest {
            name: "LV-Padmount".into(),
            category: "wind_turbine_padmount".into(),
            rated_mva: 2.5,
            hv_kv: 34.5,
            lv_kv: 0.48,
            impedance_pct: 5.75,
            xr_ratio: 10.0,
            grid_sc_mva: 500.0,
            no_load_loss_kw: 3.5,
            load_loss_kw: 22.0,
            load_factor: 0.80,
            power_factor: 0.95,
            lv_breaker_ka: 65.0,
            soil_resistivity_ohm_m: 80.0,
            grid_area_m2: 100.0,
            buried_conductor_m: 120.0,
            locked: false,
        };
        let lv_rec = build_substation_transformer_item(1, &lv_st).expect("lv padmount");
        // I_lv = 2.5e6 / (sqrt(3)*480) = 3007.07 A; z_tot = 0.0575 + 2.5/500 = 0.0625; c_max=1.05 => I_sc = 50.519 kA
        assert!((lv_rec.i_sc_lv_ka - 50.52).abs() < 0.05, "unexpected lv i_sc={}", lv_rec.i_sc_lv_ka);
        assert!(lv_rec.compliant);
    }
}
