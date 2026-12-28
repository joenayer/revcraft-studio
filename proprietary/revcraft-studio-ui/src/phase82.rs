//! Phase 82 — Revit Construction Phasing, Logistics & Temporary Works Suite (`246 -> 249` MCP tools).
//!
//! - Tower Cranes & Hoists (`TC`): `GET/POST/DELETE /api/studio/construction/cranes`, MCP `#247 revcraft_manage_tower_cranes`
//!   (jib radius, tip/max load-moment chart checks, ASME B30.3 / OSHA 1926.1400 swing-zone overlap clearance,
//!   freestanding height tie-in check, in-service wind limit, and foundation bearing capacity).
//! - Shoring, Scaffolding & Formwork (`SF`): `GET/POST/DELETE /api/studio/construction/shoring`, MCP `#248 revcraft_manage_shoring_formwork`
//!   (OSHA 29 CFR 1926.451 4:1 safety-factor & light/medium/heavy duty checks, ACI 347R-14 SI concrete lateral pressure
//!   for wall/column formwork with hydrostatic upper bound & 30*Cw floor, and multi-level slab shoring/reshoring checks).
//! - Site Logistics, Laydown & Haul Routes (`SL`): `GET/POST/DELETE /api/studio/construction/logistics`, MCP `#249 revcraft_manage_site_logistics`
//!   (one-way/two-way haul-road width, WB-15/WB-20 turning radius, max grade limits, laydown soil bearing pressure,
//!   and gate/staging 85% queuing saturation throughput checks).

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

const MAX_TOWER_CRANES: usize = 512;
const MAX_SHORING_SYSTEMS: usize = 512;
const MAX_SITE_LOGISTICS: usize = 512;
const MAX_NAME_LEN: usize = 120;

fn validate_name(raw: &str, label: &str) -> Result<String, (StatusCode, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_NAME_LEN {
        return Err((StatusCode::BAD_REQUEST, format!("{label} name must be 1..={MAX_NAME_LEN} chars")));
    }
    Ok(trimmed.to_string())
}

fn validate_phase(raw: Option<&str>, default_phase: &str) -> Result<String, (StatusCode, String)> {
    let trimmed = raw.unwrap_or(default_phase).trim();
    if trimmed.is_empty() || trimmed.len() > MAX_NAME_LEN {
        return Err((StatusCode::BAD_REQUEST, format!("phase must be 1..={MAX_NAME_LEN} chars")));
    }
    Ok(trimmed.to_string())
}

fn check_finite_range(v: f64, min: f64, max: f64, field: &str) -> Result<f64, (StatusCode, String)> {
    if !v.is_finite() || v < min || v > max {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must be finite in [{min}, {max}]")));
    }
    Ok(v)
}

fn default_crane_wind_ms() -> f64 {
    16.0
}

fn default_duty_class() -> String {
    "medium".to_string()
}

fn default_concrete_temp_c() -> f64 {
    20.0
}

fn default_unit_weight_kn_m3() -> f64 {
    24.0
}

fn default_one() -> f64 {
    1.0
}

fn default_allowable_bearing_kpa() -> f64 {
    150.0
}

fn default_gate_capacity_trucks_hr() -> f64 {
    12.0
}

// ============================================================================
// 1. Tower Cranes & Hoists (TC, #247)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TowerCrane {
    pub id: u32,
    pub name: String,
    pub phase: String,
    pub crane_type: String,
    pub jib_radius_m: f64,
    pub rated_load_moment_tm: f64,
    pub max_capacity_t: f64,
    pub tip_capacity_t: f64,
    pub design_pick_t: f64,
    pub design_pick_radius_m: f64,
    pub capacity_at_pick_radius_t: f64,
    pub pick_utilization_pct: f64,
    pub hook_height_m: f64,
    pub freestanding_height_m: f64,
    pub tie_in_count: u32,
    pub swing_clearance_m: f64,
    pub in_service_wind_ms: f64,
    pub max_in_service_wind_ms: f64,
    pub foundation_bearing_kpa: f64,
    pub allowable_bearing_kpa: f64,
    pub load_chart_ok: bool,
    pub swing_clearance_ok: bool,
    pub tie_in_ok: bool,
    pub wind_ok: bool,
    pub foundation_ok: bool,
    pub code_compliant: bool,
    pub warnings: Vec<String>,
    pub locked: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateTowerCraneRequest {
    pub name: String,
    #[serde(default)]
    pub phase: Option<String>,
    pub crane_type: String,
    pub jib_radius_m: f64,
    pub rated_load_moment_tm: f64,
    pub max_capacity_t: f64,
    pub design_pick_t: f64,
    pub design_pick_radius_m: f64,
    pub hook_height_m: f64,
    pub freestanding_height_m: f64,
    #[serde(default)]
    pub tie_in_count: u32,
    pub swing_clearance_m: f64,
    #[serde(default = "default_crane_wind_ms")]
    pub in_service_wind_ms: f64,
    pub foundation_bearing_kpa: f64,
    pub allowable_bearing_kpa: f64,
    #[serde(default)]
    pub locked: bool,
}

fn normalize_crane_type(raw: &str) -> Result<String, (StatusCode, String)> {
    let s = raw.trim().to_ascii_lowercase();
    match s.as_str() {
        "hammerhead" | "luffing_jib" | "self_erecting" | "material_hoist" => Ok(s),
        _ => {
            Err((StatusCode::BAD_REQUEST, "crane_type must be one of: hammerhead, luffing_jib, self_erecting, material_hoist".to_string()))
        }
    }
}

fn build_tower_crane(id: u32, req: &CreateTowerCraneRequest) -> Result<TowerCrane, (StatusCode, String)> {
    let name = validate_name(&req.name, "Tower crane")?;
    let phase = validate_phase(req.phase.as_deref(), "Phase 1 — Structure")?;
    let crane_type = normalize_crane_type(&req.crane_type)?;
    let jib_radius_m = check_finite_range(req.jib_radius_m, 1.0, 120.0, "jib_radius_m")?;
    let rated_load_moment_tm = check_finite_range(req.rated_load_moment_tm, 1.0, 20_000.0, "rated_load_moment_tm")?;
    let max_capacity_t = check_finite_range(req.max_capacity_t, 0.2, 200.0, "max_capacity_t")?;
    let design_pick_t = check_finite_range(req.design_pick_t, 0.05, 200.0, "design_pick_t")?;
    let design_pick_radius_m = check_finite_range(req.design_pick_radius_m, 0.5, 150.0, "design_pick_radius_m")?;
    let hook_height_m = check_finite_range(req.hook_height_m, 2.0, 400.0, "hook_height_m")?;
    let freestanding_height_m = check_finite_range(req.freestanding_height_m, 2.0, 150.0, "freestanding_height_m")?;
    if req.tie_in_count > 40 {
        return Err((StatusCode::BAD_REQUEST, "tie_in_count must be <= 40".to_string()));
    }
    let swing_clearance_m = check_finite_range(req.swing_clearance_m, 0.0, 100.0, "swing_clearance_m")?;
    let in_service_wind_ms = check_finite_range(req.in_service_wind_ms, 0.0, 60.0, "in_service_wind_ms")?;
    let foundation_bearing_kpa = check_finite_range(req.foundation_bearing_kpa, 1.0, 5_000.0, "foundation_bearing_kpa")?;
    let allowable_bearing_kpa = check_finite_range(req.allowable_bearing_kpa, 1.0, 5_000.0, "allowable_bearing_kpa")?;

    let tip_capacity_t = (rated_load_moment_tm / jib_radius_m).min(max_capacity_t);
    let capacity_at_pick_radius_t =
        if design_pick_radius_m <= jib_radius_m + 1e-6 { (rated_load_moment_tm / design_pick_radius_m).min(max_capacity_t) } else { 0.0 };
    let pick_utilization_pct = if capacity_at_pick_radius_t > 0.0 { (design_pick_t / capacity_at_pick_radius_t) * 100.0 } else { 999.0 };

    let load_chart_ok = design_pick_radius_m <= jib_radius_m + 1e-6 && design_pick_t <= capacity_at_pick_radius_t + 1e-6;
    let swing_clearance_ok = swing_clearance_m >= 2.0 - 1e-6;
    let tie_in_ok = hook_height_m <= freestanding_height_m + 1e-6 || req.tie_in_count >= 1;
    let max_in_service_wind_ms = if crane_type == "material_hoist" { 15.0 } else { 20.0 };
    let wind_ok = in_service_wind_ms <= max_in_service_wind_ms + 1e-6;
    let foundation_ok = foundation_bearing_kpa <= allowable_bearing_kpa + 1e-6;

    let mut warnings = Vec::new();
    if design_pick_radius_m > jib_radius_m + 1e-6 {
        warnings.push(format!("Design pick radius {design_pick_radius_m:.1} m exceeds jib radius {jib_radius_m:.1} m"));
    } else if !load_chart_ok {
        warnings.push(format!(
            "Design pick {design_pick_t:.2} t exceeds load-chart capacity {capacity_at_pick_radius_t:.2} t at {design_pick_radius_m:.1} m"
        ));
    }
    if !swing_clearance_ok {
        warnings.push(format!("Swing/overlap clearance {swing_clearance_m:.2} m is below ASME B30.3 / OSHA 1926.1400 minimum 2.00 m"));
    }
    if !tie_in_ok {
        warnings.push(format!(
            "Hook height {hook_height_m:.1} m exceeds freestanding height {freestanding_height_m:.1} m with 0 building tie-ins"
        ));
    }
    if !wind_ok {
        warnings.push(format!(
            "In-service wind speed {in_service_wind_ms:.1} m/s exceeds {crane_type} operating limit {max_in_service_wind_ms:.1} m/s"
        ));
    }
    if !foundation_ok {
        warnings
            .push(format!("Foundation bearing {foundation_bearing_kpa:.1} kPa exceeds allowable bearing {allowable_bearing_kpa:.1} kPa"));
    }

    let code_compliant = load_chart_ok && swing_clearance_ok && tie_in_ok && wind_ok && foundation_ok;

    Ok(TowerCrane {
        id,
        name,
        phase,
        crane_type,
        jib_radius_m,
        rated_load_moment_tm,
        max_capacity_t,
        tip_capacity_t,
        design_pick_t,
        design_pick_radius_m,
        capacity_at_pick_radius_t,
        pick_utilization_pct,
        hook_height_m,
        freestanding_height_m,
        tie_in_count: req.tie_in_count,
        swing_clearance_m,
        in_service_wind_ms,
        max_in_service_wind_ms,
        foundation_bearing_kpa,
        allowable_bearing_kpa,
        load_chart_ok,
        swing_clearance_ok,
        tie_in_ok,
        wind_ok,
        foundation_ok,
        code_compliant,
        warnings,
        locked: req.locked,
    })
}

fn create_tower_crane_inner(state: &StudioState, req: &CreateTowerCraneRequest) -> Result<TowerCrane, (StatusCode, String)> {
    // Canonical lock order: history -> catalog
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "History lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Catalog lock poisoned".to_string()))?;
    if cat.tower_cranes.len() >= MAX_TOWER_CRANES {
        return Err((StatusCode::BAD_REQUEST, format!("Tower crane limit ({MAX_TOWER_CRANES}) reached")));
    }
    let next_id = cat
        .tower_cranes
        .iter()
        .map(|c| c.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "Tower crane ID overflow".to_string()))?;
    let item = build_tower_crane(next_id, req)?;
    let before = cat.tower_cranes.clone();
    cat.tower_cranes.push(item.clone());
    let after = cat.tower_cranes.clone();
    hist.push_undo(StudioCommand::SetTowerCranes { before, after });
    Ok(item)
}

fn delete_tower_crane_inner(state: &StudioState, id: u32) -> Result<TowerCrane, (StatusCode, String)> {
    // Canonical lock order: history -> catalog
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "History lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Catalog lock poisoned".to_string()))?;
    let pos =
        cat.tower_cranes.iter().position(|c| c.id == id).ok_or_else(|| (StatusCode::NOT_FOUND, format!("Tower crane {id} not found")))?;
    if cat.tower_cranes[pos].locked {
        return Err((StatusCode::CONFLICT, format!("Tower crane {id} is locked")));
    }
    let before = cat.tower_cranes.clone();
    let removed = cat.tower_cranes.remove(pos);
    let after = cat.tower_cranes.clone();
    hist.push_undo(StudioCommand::SetTowerCranes { before, after });
    Ok(removed)
}

pub(crate) async fn api_list_tower_cranes(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Catalog lock poisoned".to_string()))?;
    let items = cat.tower_cranes.clone();
    Ok((StatusCode::OK, Json(json!({ "count": items.len(), "cranes": items }))))
}

pub(crate) async fn api_create_tower_crane(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateTowerCraneRequest>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let item = create_tower_crane_inner(&state, &req)?;
    Ok((StatusCode::CREATED, Json(json!({ "crane": item }))))
}

pub(crate) async fn api_delete_tower_crane(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let removed = delete_tower_crane_inner(&state, id)?;
    Ok((StatusCode::OK, Json(json!({ "deleted": removed }))))
}

// ============================================================================
// 2. Shoring, Scaffolding & Formwork (SF, #248)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ShoringFormwork {
    pub id: u32,
    pub name: String,
    pub phase: String,
    pub system_type: String,
    pub duty_class: String,
    pub duty_limit_kpa: f64,
    pub applied_load_kpa: f64,
    pub lateral_pressure_kpa: f64,
    pub governing_demand_kpa: f64,
    pub ultimate_capacity_kpa: f64,
    pub safety_factor: f64,
    pub required_safety_factor: f64,
    pub pour_height_m: f64,
    pub pour_rate_m_hr: f64,
    pub concrete_temp_c: f64,
    pub unit_weight_kn_m3: f64,
    pub c_w: f64,
    pub c_c: f64,
    pub reshoring_levels: u32,
    pub min_reshoring_levels: u32,
    pub duty_ok: bool,
    pub safety_factor_ok: bool,
    pub reshoring_ok: bool,
    pub code_compliant: bool,
    pub warnings: Vec<String>,
    pub locked: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateShoringFormworkRequest {
    pub name: String,
    #[serde(default)]
    pub phase: Option<String>,
    pub system_type: String,
    #[serde(default = "default_duty_class")]
    pub duty_class: String,
    #[serde(default)]
    pub applied_load_kpa: f64,
    pub ultimate_capacity_kpa: f64,
    #[serde(default)]
    pub pour_height_m: f64,
    #[serde(default)]
    pub pour_rate_m_hr: f64,
    #[serde(default = "default_concrete_temp_c")]
    pub concrete_temp_c: f64,
    #[serde(default = "default_unit_weight_kn_m3")]
    pub unit_weight_kn_m3: f64,
    #[serde(default = "default_one")]
    pub c_w: f64,
    #[serde(default = "default_one")]
    pub c_c: f64,
    #[serde(default)]
    pub reshoring_levels: u32,
    #[serde(default)]
    pub min_reshoring_levels: Option<u32>,
    #[serde(default)]
    pub locked: bool,
}

fn normalize_shoring_system_type(raw: &str) -> Result<String, (StatusCode, String)> {
    let s = raw.trim().to_ascii_lowercase();
    match s.as_str() {
        "supported_scaffold" | "wall_formwork" | "column_formwork" | "slab_shoring_reshoring" => Ok(s),
        _ => Err((
            StatusCode::BAD_REQUEST,
            "system_type must be one of: supported_scaffold, wall_formwork, column_formwork, slab_shoring_reshoring".to_string(),
        )),
    }
}

fn normalize_duty_class(raw: &str) -> Result<(String, f64), (StatusCode, String)> {
    let s = raw.trim().to_ascii_lowercase();
    match s.as_str() {
        "light" => Ok((s, 1.20)),
        "medium" => Ok((s, 2.40)),
        "heavy" => Ok((s, 3.60)),
        _ => Err((StatusCode::BAD_REQUEST, "duty_class must be one of: light, medium, heavy".to_string())),
    }
}

fn build_shoring_formwork(id: u32, req: &CreateShoringFormworkRequest) -> Result<ShoringFormwork, (StatusCode, String)> {
    let name = validate_name(&req.name, "Shoring/formwork")?;
    let phase = validate_phase(req.phase.as_deref(), "Phase 1 — Structure")?;
    let system_type = normalize_shoring_system_type(&req.system_type)?;
    let (duty_class, duty_limit_kpa) = normalize_duty_class(&req.duty_class)?;
    let applied_load_kpa = check_finite_range(req.applied_load_kpa, 0.0, 2_000.0, "applied_load_kpa")?;
    let ultimate_capacity_kpa = check_finite_range(req.ultimate_capacity_kpa, 0.1, 10_000.0, "ultimate_capacity_kpa")?;
    let pour_height_m = check_finite_range(req.pour_height_m, 0.0, 30.0, "pour_height_m")?;
    let pour_rate_m_hr = check_finite_range(req.pour_rate_m_hr, 0.0, 30.0, "pour_rate_m_hr")?;
    let concrete_temp_c = check_finite_range(req.concrete_temp_c, 1.0, 50.0, "concrete_temp_c")?;
    let unit_weight_kn_m3 = check_finite_range(req.unit_weight_kn_m3, 15.0, 30.0, "unit_weight_kn_m3")?;
    let c_w = check_finite_range(req.c_w, 0.5, 1.5, "c_w")?;
    let c_c = check_finite_range(req.c_c, 1.0, 1.5, "c_c")?;
    if req.reshoring_levels > 10 {
        return Err((StatusCode::BAD_REQUEST, "reshoring_levels must be <= 10".to_string()));
    }
    let min_reshoring_levels = match req.min_reshoring_levels {
        Some(v) => {
            if v > 10 {
                return Err((StatusCode::BAD_REQUEST, "min_reshoring_levels must be <= 10".to_string()));
            }
            v
        }
        None => {
            if system_type == "slab_shoring_reshoring" {
                2
            } else {
                0
            }
        }
    };

    // ACI 347R-14 SI lateral concrete pressure (kPa) for wall & column formwork
    let lateral_pressure_kpa = match system_type.as_str() {
        "column_formwork" | "wall_formwork" => {
            if pour_height_m <= 0.0 {
                return Err((StatusCode::BAD_REQUEST, format!("{system_type} requires pour_height_m > 0")));
            }
            let p_hydro = unit_weight_kn_m3 * pour_height_m;
            let p_min = 30.0 * c_w;
            if system_type == "column_formwork" {
                let p_eq = c_w * c_c * (7.2 + (785.0 * pour_rate_m_hr) / (concrete_temp_c + 17.8));
                p_eq.clamp(p_min, 150.0 * c_w).min(p_hydro)
            } else if pour_rate_m_hr > 4.5 {
                p_hydro
            } else {
                let p_eq = if pour_rate_m_hr <= 2.1 && pour_height_m <= 4.2 {
                    c_w * c_c * (7.2 + (785.0 * pour_rate_m_hr) / (concrete_temp_c + 17.8))
                } else {
                    c_w * c_c * (7.2 + 1156.0 / (concrete_temp_c + 17.8) + (244.0 * pour_rate_m_hr) / (concrete_temp_c + 17.8))
                };
                p_eq.clamp(p_min, 100.0 * c_w).min(p_hydro)
            }
        }
        _ => 0.0,
    };

    let governing_demand_kpa = lateral_pressure_kpa.max(applied_load_kpa);
    if governing_demand_kpa <= 0.0 {
        return Err((StatusCode::BAD_REQUEST, format!("{system_type} requires applied_load_kpa > 0 (or formwork pour_height_m > 0)")));
    }

    let safety_factor = ultimate_capacity_kpa / governing_demand_kpa;
    let required_safety_factor = match system_type.as_str() {
        "supported_scaffold" => 4.0,
        "slab_shoring_reshoring" => 2.5,
        _ => 2.0,
    };

    let duty_ok = if system_type == "supported_scaffold" { applied_load_kpa <= duty_limit_kpa + 1e-6 } else { true };
    let safety_factor_ok = safety_factor >= required_safety_factor - 1e-6;
    let reshoring_ok = if system_type == "slab_shoring_reshoring" { req.reshoring_levels >= min_reshoring_levels } else { true };

    let mut warnings = Vec::new();
    if !duty_ok {
        warnings.push(format!(
            "Applied scaffold load {applied_load_kpa:.2} kPa exceeds OSHA 1926.451 {duty_class}-duty limit {duty_limit_kpa:.2} kPa"
        ));
    }
    if !safety_factor_ok {
        warnings.push(format!("Safety factor {safety_factor:.2} is below required minimum {required_safety_factor:.2} for {system_type}"));
    }
    if !reshoring_ok {
        warnings.push(format!(
            "Reshoring levels ({}) below required minimum ({min_reshoring_levels}) for multi-story slab cycle",
            req.reshoring_levels
        ));
    }

    let code_compliant = duty_ok && safety_factor_ok && reshoring_ok;

    Ok(ShoringFormwork {
        id,
        name,
        phase,
        system_type,
        duty_class,
        duty_limit_kpa,
        applied_load_kpa,
        lateral_pressure_kpa,
        governing_demand_kpa,
        ultimate_capacity_kpa,
        safety_factor,
        required_safety_factor,
        pour_height_m,
        pour_rate_m_hr,
        concrete_temp_c,
        unit_weight_kn_m3,
        c_w,
        c_c,
        reshoring_levels: req.reshoring_levels,
        min_reshoring_levels,
        duty_ok,
        safety_factor_ok,
        reshoring_ok,
        code_compliant,
        warnings,
        locked: req.locked,
    })
}

fn create_shoring_formwork_inner(state: &StudioState, req: &CreateShoringFormworkRequest) -> Result<ShoringFormwork, (StatusCode, String)> {
    // Canonical lock order: history -> catalog
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "History lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Catalog lock poisoned".to_string()))?;
    if cat.shoring_formwork.len() >= MAX_SHORING_SYSTEMS {
        return Err((StatusCode::BAD_REQUEST, format!("Shoring/formwork limit ({MAX_SHORING_SYSTEMS}) reached")));
    }
    let next_id = cat
        .shoring_formwork
        .iter()
        .map(|s| s.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "Shoring/formwork ID overflow".to_string()))?;
    let item = build_shoring_formwork(next_id, req)?;
    let before = cat.shoring_formwork.clone();
    cat.shoring_formwork.push(item.clone());
    let after = cat.shoring_formwork.clone();
    hist.push_undo(StudioCommand::SetShoringFormwork { before, after });
    Ok(item)
}

fn delete_shoring_formwork_inner(state: &StudioState, id: u32) -> Result<ShoringFormwork, (StatusCode, String)> {
    // Canonical lock order: history -> catalog
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "History lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Catalog lock poisoned".to_string()))?;
    let pos = cat
        .shoring_formwork
        .iter()
        .position(|s| s.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("Shoring/formwork {id} not found")))?;
    if cat.shoring_formwork[pos].locked {
        return Err((StatusCode::CONFLICT, format!("Shoring/formwork {id} is locked")));
    }
    let before = cat.shoring_formwork.clone();
    let removed = cat.shoring_formwork.remove(pos);
    let after = cat.shoring_formwork.clone();
    hist.push_undo(StudioCommand::SetShoringFormwork { before, after });
    Ok(removed)
}

pub(crate) async fn api_list_shoring_formwork(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Catalog lock poisoned".to_string()))?;
    let items = cat.shoring_formwork.clone();
    Ok((StatusCode::OK, Json(json!({ "count": items.len(), "shoring_systems": items }))))
}

pub(crate) async fn api_create_shoring_formwork(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateShoringFormworkRequest>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let item = create_shoring_formwork_inner(&state, &req)?;
    Ok((StatusCode::CREATED, Json(json!({ "shoring": item }))))
}

pub(crate) async fn api_delete_shoring_formwork(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let removed = delete_shoring_formwork_inner(&state, id)?;
    Ok((StatusCode::OK, Json(json!({ "deleted": removed }))))
}

// ============================================================================
// 3. Site Logistics, Laydown & Haul Routes (SL, #249)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SiteLogisticsZone {
    pub id: u32,
    pub name: String,
    pub phase: String,
    pub zone_type: String,
    pub road_width_m: f64,
    pub min_road_width_m: f64,
    pub turning_radius_m: f64,
    pub road_grade_pct: f64,
    pub laydown_area_m2: f64,
    pub laydown_load_kpa: f64,
    pub allowable_bearing_kpa: f64,
    pub peak_trucks_per_hr: f64,
    pub gate_capacity_trucks_hr: f64,
    pub gate_utilization_pct: f64,
    pub geometry_ok: bool,
    pub bearing_ok: bool,
    pub throughput_ok: bool,
    pub code_compliant: bool,
    pub warnings: Vec<String>,
    pub locked: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateSiteLogisticsRequest {
    pub name: String,
    #[serde(default)]
    pub phase: Option<String>,
    pub zone_type: String,
    #[serde(default)]
    pub road_width_m: f64,
    #[serde(default)]
    pub turning_radius_m: f64,
    #[serde(default)]
    pub road_grade_pct: f64,
    #[serde(default)]
    pub laydown_area_m2: f64,
    #[serde(default)]
    pub laydown_load_kpa: f64,
    #[serde(default = "default_allowable_bearing_kpa")]
    pub allowable_bearing_kpa: f64,
    #[serde(default)]
    pub peak_trucks_per_hr: f64,
    #[serde(default = "default_gate_capacity_trucks_hr")]
    pub gate_capacity_trucks_hr: f64,
    #[serde(default)]
    pub locked: bool,
}

fn normalize_logistics_zone_type(raw: &str) -> Result<String, (StatusCode, String)> {
    let s = raw.trim().to_ascii_lowercase();
    match s.as_str() {
        "haul_road_one_way" | "haul_road_two_way" | "laydown_yard" | "gate_staging" => Ok(s),
        _ => Err((
            StatusCode::BAD_REQUEST,
            "zone_type must be one of: haul_road_one_way, haul_road_two_way, laydown_yard, gate_staging".to_string(),
        )),
    }
}

fn build_site_logistics(id: u32, req: &CreateSiteLogisticsRequest) -> Result<SiteLogisticsZone, (StatusCode, String)> {
    let name = validate_name(&req.name, "Site logistics zone")?;
    let phase = validate_phase(req.phase.as_deref(), "Phase 1 — Mobilization")?;
    let zone_type = normalize_logistics_zone_type(&req.zone_type)?;
    let road_width_m = check_finite_range(req.road_width_m, 0.0, 50.0, "road_width_m")?;
    let turning_radius_m = check_finite_range(req.turning_radius_m, 0.0, 100.0, "turning_radius_m")?;
    let road_grade_pct = check_finite_range(req.road_grade_pct, 0.0, 30.0, "road_grade_pct")?;
    let laydown_area_m2 = check_finite_range(req.laydown_area_m2, 0.0, 500_000.0, "laydown_area_m2")?;
    let laydown_load_kpa = check_finite_range(req.laydown_load_kpa, 0.0, 5_000.0, "laydown_load_kpa")?;
    let allowable_bearing_kpa = check_finite_range(req.allowable_bearing_kpa, 1.0, 5_000.0, "allowable_bearing_kpa")?;
    let peak_trucks_per_hr = check_finite_range(req.peak_trucks_per_hr, 0.0, 500.0, "peak_trucks_per_hr")?;
    let gate_capacity_trucks_hr = check_finite_range(req.gate_capacity_trucks_hr, 0.0, 500.0, "gate_capacity_trucks_hr")?;

    let min_road_width_m = match zone_type.as_str() {
        "haul_road_two_way" => 7.3,
        "haul_road_one_way" | "gate_staging" => 4.0,
        _ => 0.0,
    };

    let mut warnings = Vec::new();
    let geometry_ok = match zone_type.as_str() {
        "haul_road_one_way" | "haul_road_two_way" => {
            let w_ok = road_width_m >= min_road_width_m - 1e-6;
            let r_ok = turning_radius_m >= 12.0 - 1e-6;
            let g_ok = road_grade_pct <= 10.0 + 1e-6;
            if !w_ok {
                warnings.push(format!("Haul road width {road_width_m:.2} m is below {zone_type} minimum {min_road_width_m:.2} m"));
            }
            if !r_ok {
                warnings.push(format!("Turning radius {turning_radius_m:.2} m is below WB-15/WB-20 minimum 12.00 m"));
            }
            if !g_ok {
                warnings.push(format!("Haul road grade {road_grade_pct:.1}% exceeds maximum 10.0%"));
            }
            w_ok && r_ok && g_ok
        }
        "laydown_yard" => {
            if laydown_area_m2 <= 0.0 {
                warnings.push("Laydown yard requires laydown_area_m2 > 0".to_string());
                false
            } else {
                true
            }
        }
        "gate_staging" => {
            let mut ok = true;
            if road_width_m > 0.0 && road_width_m < min_road_width_m - 1e-6 {
                warnings.push(format!("Gate approach width {road_width_m:.2} m is below minimum {min_road_width_m:.2} m"));
                ok = false;
            }
            if turning_radius_m > 0.0 && turning_radius_m < 12.0 - 1e-6 {
                warnings.push(format!("Gate turning radius {turning_radius_m:.2} m is below WB-15/WB-20 minimum 12.00 m"));
                ok = false;
            }
            if road_grade_pct > 10.0 + 1e-6 {
                warnings.push(format!("Gate approach grade {road_grade_pct:.1}% exceeds maximum 10.0%"));
                ok = false;
            }
            ok
        }
        _ => true,
    };

    let bearing_ok = if zone_type == "laydown_yard" || laydown_load_kpa > 0.0 {
        let ok = laydown_load_kpa <= allowable_bearing_kpa + 1e-6;
        if !ok {
            warnings.push(format!(
                "Laydown bearing pressure {laydown_load_kpa:.1} kPa exceeds allowable bearing {allowable_bearing_kpa:.1} kPa"
            ));
        }
        ok
    } else {
        true
    };

    let gate_utilization_pct = if gate_capacity_trucks_hr > 0.0 {
        (peak_trucks_per_hr / gate_capacity_trucks_hr) * 100.0
    } else if peak_trucks_per_hr > 0.0 {
        999.0
    } else {
        0.0
    };

    let throughput_ok = if zone_type == "gate_staging" || peak_trucks_per_hr > 0.0 {
        let ok = gate_capacity_trucks_hr > 0.0 && peak_trucks_per_hr <= gate_capacity_trucks_hr * 0.85 + 1e-6;
        if !ok {
            warnings.push(format!(
                "Gate throughput {peak_trucks_per_hr:.1} trucks/hr ({gate_utilization_pct:.1}% of {gate_capacity_trucks_hr:.1}/hr) exceeds 85% saturation threshold"
            ));
        }
        ok
    } else {
        true
    };

    let code_compliant = geometry_ok && bearing_ok && throughput_ok;

    Ok(SiteLogisticsZone {
        id,
        name,
        phase,
        zone_type,
        road_width_m,
        min_road_width_m,
        turning_radius_m,
        road_grade_pct,
        laydown_area_m2,
        laydown_load_kpa,
        allowable_bearing_kpa,
        peak_trucks_per_hr,
        gate_capacity_trucks_hr,
        gate_utilization_pct,
        geometry_ok,
        bearing_ok,
        throughput_ok,
        code_compliant,
        warnings,
        locked: req.locked,
    })
}

fn create_site_logistics_inner(state: &StudioState, req: &CreateSiteLogisticsRequest) -> Result<SiteLogisticsZone, (StatusCode, String)> {
    // Canonical lock order: history -> catalog
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "History lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Catalog lock poisoned".to_string()))?;
    if cat.site_logistics.len() >= MAX_SITE_LOGISTICS {
        return Err((StatusCode::BAD_REQUEST, format!("Site logistics limit ({MAX_SITE_LOGISTICS}) reached")));
    }
    let next_id = cat
        .site_logistics
        .iter()
        .map(|z| z.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "Site logistics ID overflow".to_string()))?;
    let item = build_site_logistics(next_id, req)?;
    let before = cat.site_logistics.clone();
    cat.site_logistics.push(item.clone());
    let after = cat.site_logistics.clone();
    hist.push_undo(StudioCommand::SetSiteLogistics { before, after });
    Ok(item)
}

fn delete_site_logistics_inner(state: &StudioState, id: u32) -> Result<SiteLogisticsZone, (StatusCode, String)> {
    // Canonical lock order: history -> catalog
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "History lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Catalog lock poisoned".to_string()))?;
    let pos = cat
        .site_logistics
        .iter()
        .position(|z| z.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("Site logistics zone {id} not found")))?;
    if cat.site_logistics[pos].locked {
        return Err((StatusCode::CONFLICT, format!("Site logistics zone {id} is locked")));
    }
    let before = cat.site_logistics.clone();
    let removed = cat.site_logistics.remove(pos);
    let after = cat.site_logistics.clone();
    hist.push_undo(StudioCommand::SetSiteLogistics { before, after });
    Ok(removed)
}

pub(crate) async fn api_list_site_logistics(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Catalog lock poisoned".to_string()))?;
    let items = cat.site_logistics.clone();
    Ok((StatusCode::OK, Json(json!({ "count": items.len(), "logistics_zones": items }))))
}

pub(crate) async fn api_create_site_logistics(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateSiteLogisticsRequest>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let item = create_site_logistics_inner(&state, &req)?;
    Ok((StatusCode::CREATED, Json(json!({ "logistics": item }))))
}

pub(crate) async fn api_delete_site_logistics(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let removed = delete_site_logistics_inner(&state, id)?;
    Ok((StatusCode::OK, Json(json!({ "deleted": removed }))))
}

// ============================================================================
// 4. MCP Handlers (#247, #248, #249)
// ============================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TowerCraneMcpRequest {
    pub action: String,
    pub crane_id: Option<u32>,
    pub name: Option<String>,
    pub phase: Option<String>,
    pub crane_type: Option<String>,
    pub jib_radius_m: Option<f64>,
    pub rated_load_moment_tm: Option<f64>,
    pub max_capacity_t: Option<f64>,
    pub design_pick_t: Option<f64>,
    pub design_pick_radius_m: Option<f64>,
    pub hook_height_m: Option<f64>,
    pub freestanding_height_m: Option<f64>,
    pub tie_in_count: Option<u32>,
    pub swing_clearance_m: Option<f64>,
    pub in_service_wind_ms: Option<f64>,
    pub foundation_bearing_kpa: Option<f64>,
    pub allowable_bearing_kpa: Option<f64>,
    pub locked: Option<bool>,
}

pub(crate) fn mcp_manage_tower_cranes(
    state: &StudioState,
    _actor: &str,
    role: Role,
    req: TowerCraneMcpRequest,
) -> Result<(Value, String), (StatusCode, String)> {
    match req.action.trim().to_ascii_lowercase().as_str() {
        "list" => {
            let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Catalog lock poisoned".to_string()))?;
            let items = cat.tower_cranes.clone();
            let summary = format!("Listed {} tower crane/hoist record(s).", items.len());
            Ok((json!({ "count": items.len(), "cranes": items }), summary))
        }
        "create" => {
            ensure_editor(role)?;
            let create_req = CreateTowerCraneRequest {
                name: req.name.ok_or_else(|| (StatusCode::BAD_REQUEST, "name is required for create".to_string()))?,
                phase: req.phase,
                crane_type: req.crane_type.unwrap_or_else(|| "hammerhead".to_string()),
                jib_radius_m: req.jib_radius_m.ok_or_else(|| (StatusCode::BAD_REQUEST, "jib_radius_m is required".to_string()))?,
                rated_load_moment_tm: req
                    .rated_load_moment_tm
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "rated_load_moment_tm is required".to_string()))?,
                max_capacity_t: req.max_capacity_t.ok_or_else(|| (StatusCode::BAD_REQUEST, "max_capacity_t is required".to_string()))?,
                design_pick_t: req.design_pick_t.ok_or_else(|| (StatusCode::BAD_REQUEST, "design_pick_t is required".to_string()))?,
                design_pick_radius_m: req
                    .design_pick_radius_m
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "design_pick_radius_m is required".to_string()))?,
                hook_height_m: req.hook_height_m.ok_or_else(|| (StatusCode::BAD_REQUEST, "hook_height_m is required".to_string()))?,
                freestanding_height_m: req
                    .freestanding_height_m
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "freestanding_height_m is required".to_string()))?,
                tie_in_count: req.tie_in_count.unwrap_or(0),
                swing_clearance_m: req.swing_clearance_m.unwrap_or(3.0),
                in_service_wind_ms: req.in_service_wind_ms.unwrap_or_else(default_crane_wind_ms),
                foundation_bearing_kpa: req
                    .foundation_bearing_kpa
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "foundation_bearing_kpa is required".to_string()))?,
                allowable_bearing_kpa: req
                    .allowable_bearing_kpa
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "allowable_bearing_kpa is required".to_string()))?,
                locked: req.locked.unwrap_or(false),
            };
            let item = create_tower_crane_inner(state, &create_req)?;
            let summary = format!(
                "Created tower crane #{} '{}' ({}, tip {:.2} t, pick util {:.1}%, {}).",
                item.id,
                item.name,
                item.crane_type,
                item.tip_capacity_t,
                item.pick_utilization_pct,
                if item.code_compliant { "OK" } else { "NON-COMPLIANT" }
            );
            Ok((json!({ "crane": item }), summary))
        }
        "delete" => {
            ensure_editor(role)?;
            let id = req.crane_id.ok_or_else(|| (StatusCode::BAD_REQUEST, "crane_id is required for delete".to_string()))?;
            let removed = delete_tower_crane_inner(state, id)?;
            let summary = format!("Deleted tower crane #{} '{}'.", removed.id, removed.name);
            Ok((json!({ "deleted": removed }), summary))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("Unknown tower crane action '{other}' (expected list|create|delete)"))),
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShoringFormworkMcpRequest {
    pub action: String,
    pub shoring_id: Option<u32>,
    pub name: Option<String>,
    pub phase: Option<String>,
    pub system_type: Option<String>,
    pub duty_class: Option<String>,
    pub applied_load_kpa: Option<f64>,
    pub ultimate_capacity_kpa: Option<f64>,
    pub pour_height_m: Option<f64>,
    pub pour_rate_m_hr: Option<f64>,
    pub concrete_temp_c: Option<f64>,
    pub unit_weight_kn_m3: Option<f64>,
    pub c_w: Option<f64>,
    pub c_c: Option<f64>,
    pub reshoring_levels: Option<u32>,
    pub min_reshoring_levels: Option<u32>,
    pub locked: Option<bool>,
}

pub(crate) fn mcp_manage_shoring_formwork(
    state: &StudioState,
    _actor: &str,
    role: Role,
    req: ShoringFormworkMcpRequest,
) -> Result<(Value, String), (StatusCode, String)> {
    match req.action.trim().to_ascii_lowercase().as_str() {
        "list" => {
            let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Catalog lock poisoned".to_string()))?;
            let items = cat.shoring_formwork.clone();
            let summary = format!("Listed {} shoring/scaffolding/formwork record(s).", items.len());
            Ok((json!({ "count": items.len(), "shoring_systems": items }), summary))
        }
        "create" => {
            ensure_editor(role)?;
            let create_req = CreateShoringFormworkRequest {
                name: req.name.ok_or_else(|| (StatusCode::BAD_REQUEST, "name is required for create".to_string()))?,
                phase: req.phase,
                system_type: req.system_type.unwrap_or_else(|| "supported_scaffold".to_string()),
                duty_class: req.duty_class.unwrap_or_else(default_duty_class),
                applied_load_kpa: req.applied_load_kpa.unwrap_or(0.0),
                ultimate_capacity_kpa: req
                    .ultimate_capacity_kpa
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "ultimate_capacity_kpa is required".to_string()))?,
                pour_height_m: req.pour_height_m.unwrap_or(0.0),
                pour_rate_m_hr: req.pour_rate_m_hr.unwrap_or(0.0),
                concrete_temp_c: req.concrete_temp_c.unwrap_or_else(default_concrete_temp_c),
                unit_weight_kn_m3: req.unit_weight_kn_m3.unwrap_or_else(default_unit_weight_kn_m3),
                c_w: req.c_w.unwrap_or_else(default_one),
                c_c: req.c_c.unwrap_or_else(default_one),
                reshoring_levels: req.reshoring_levels.unwrap_or(0),
                min_reshoring_levels: req.min_reshoring_levels,
                locked: req.locked.unwrap_or(false),
            };
            let item = create_shoring_formwork_inner(state, &create_req)?;
            let summary = format!(
                "Created shoring/formwork #{} '{}' ({}, SF {:.2}/{:.2}, {}).",
                item.id,
                item.name,
                item.system_type,
                item.safety_factor,
                item.required_safety_factor,
                if item.code_compliant { "OK" } else { "NON-COMPLIANT" }
            );
            Ok((json!({ "shoring": item }), summary))
        }
        "delete" => {
            ensure_editor(role)?;
            let id = req.shoring_id.ok_or_else(|| (StatusCode::BAD_REQUEST, "shoring_id is required for delete".to_string()))?;
            let removed = delete_shoring_formwork_inner(state, id)?;
            let summary = format!("Deleted shoring/formwork #{} '{}'.", removed.id, removed.name);
            Ok((json!({ "deleted": removed }), summary))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("Unknown shoring/formwork action '{other}' (expected list|create|delete)"))),
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SiteLogisticsMcpRequest {
    pub action: String,
    pub logistics_id: Option<u32>,
    pub name: Option<String>,
    pub phase: Option<String>,
    pub zone_type: Option<String>,
    pub road_width_m: Option<f64>,
    pub turning_radius_m: Option<f64>,
    pub road_grade_pct: Option<f64>,
    pub laydown_area_m2: Option<f64>,
    pub laydown_load_kpa: Option<f64>,
    pub allowable_bearing_kpa: Option<f64>,
    pub peak_trucks_per_hr: Option<f64>,
    pub gate_capacity_trucks_hr: Option<f64>,
    pub locked: Option<bool>,
}

pub(crate) fn mcp_manage_site_logistics(
    state: &StudioState,
    _actor: &str,
    role: Role,
    req: SiteLogisticsMcpRequest,
) -> Result<(Value, String), (StatusCode, String)> {
    match req.action.trim().to_ascii_lowercase().as_str() {
        "list" => {
            let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Catalog lock poisoned".to_string()))?;
            let items = cat.site_logistics.clone();
            let summary = format!("Listed {} site logistics/laydown/haul-route record(s).", items.len());
            Ok((json!({ "count": items.len(), "logistics_zones": items }), summary))
        }
        "create" => {
            ensure_editor(role)?;
            let create_req = CreateSiteLogisticsRequest {
                name: req.name.ok_or_else(|| (StatusCode::BAD_REQUEST, "name is required for create".to_string()))?,
                phase: req.phase,
                zone_type: req.zone_type.unwrap_or_else(|| "haul_road_two_way".to_string()),
                road_width_m: req.road_width_m.unwrap_or(0.0),
                turning_radius_m: req.turning_radius_m.unwrap_or(0.0),
                road_grade_pct: req.road_grade_pct.unwrap_or(0.0),
                laydown_area_m2: req.laydown_area_m2.unwrap_or(0.0),
                laydown_load_kpa: req.laydown_load_kpa.unwrap_or(0.0),
                allowable_bearing_kpa: req.allowable_bearing_kpa.unwrap_or_else(default_allowable_bearing_kpa),
                peak_trucks_per_hr: req.peak_trucks_per_hr.unwrap_or(0.0),
                gate_capacity_trucks_hr: req.gate_capacity_trucks_hr.unwrap_or_else(default_gate_capacity_trucks_hr),
                locked: req.locked.unwrap_or(false),
            };
            let item = create_site_logistics_inner(state, &create_req)?;
            let summary = format!(
                "Created site logistics zone #{} '{}' ({}, {}).",
                item.id,
                item.name,
                item.zone_type,
                if item.code_compliant { "OK" } else { "NON-COMPLIANT" }
            );
            Ok((json!({ "logistics": item }), summary))
        }
        "delete" => {
            ensure_editor(role)?;
            let id = req.logistics_id.ok_or_else(|| (StatusCode::BAD_REQUEST, "logistics_id is required for delete".to_string()))?;
            let removed = delete_site_logistics_inner(state, id)?;
            let summary = format!("Deleted site logistics zone #{} '{}'.", removed.id, removed.name);
            Ok((json!({ "deleted": removed }), summary))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("Unknown site logistics action '{other}' (expected list|create|delete)"))),
    }
}
