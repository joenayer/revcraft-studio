//! Phase 89 — Aviation, Rail & Transit Infrastructure Systems Suite (267 -> 270 MCP tools):
//!
//! 1. **Airport Terminal Passenger Flow & Gate/Baggage Sizing (AT, #268)**:
//!    - `GET/POST /api/studio/transit-infra/airport-terminal`
//!    - `DELETE /api/studio/transit-infra/airport-terminal/{id}`
//!    - MCP tool: `revcraft_manage_airport_terminal`
//!    - Physics/Standards: IATA ADRM (11th Ed.) / FAA AC 150/5360-13A Optimum & Suboptimum Level of
//!      Service (LoS), gate turnaround utilization, holdroom area/pax, security checkpoint throughput
//!      & congestion wait time, and baggage claim carousel frontage & hall area.
//! 2. **Transit Station Tunnel Ventilation & NFPA 130 Emergency Egress (TV, #269)**:
//!    - `GET/POST /api/studio/transit-infra/tunnel-ventilation`
//!    - `DELETE /api/studio/transit-infra/tunnel-ventilation/{id}`
//!    - MCP tool: `revcraft_manage_tunnel_ventilation`
//!    - Physics/Standards: NFPA 130 (2023) & ASHRAE Applications Ch. 15 iterative Kennedy/Froude
//!      critical velocity with grade factor, repo-local `mep-network-hardy-cross` ASHRAE Ch. 21 air
//!      properties & 3-regime Darcy-Weisbach / Swamee-Jain tunnel friction, N+1 firm jet-fan thrust,
//!      <= 11.0 m/s tenability velocity cap, and NFPA 130 §5.3.3 4-min platform / 6-min total egress.
//! 3. **Pedestrian Skybridge / Concourse Vibration & Live-Load Deck Sizing (PB, #270)**:
//!    - `GET/POST /api/studio/transit-infra/pedestrian-bridge`
//!    - `DELETE /api/studio/transit-infra/pedestrian-bridge/{id}`
//!    - MCP tool: `revcraft_manage_pedestrian_bridge`
//!    - Physics/Standards: AASHTO LRFD Guide Specifications for Design of Pedestrian Bridges (4.3 kPa
//!      uniform live load, L/360 deflection, fv >= 3.0 Hz, fh >= 1.3 Hz, clear width) & AISC DG11 /
//!      ISO 10137 synchronous walking peak vertical acceleration (% g).

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use revcraft_cloud_workshare::Role;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{StudioCommand, StudioState, require_studio_role};

const MAX_AIRPORT_TERMINALS: usize = 512;
const MAX_TUNNEL_VENTILATIONS: usize = 512;
const MAX_PEDESTRIAN_BRIDGES: usize = 512;

/// Repo-local `mep-network-hardy-cross` ASHRAE Ch. 21 standard dry air properties (20 C, 101.325 kPa).
const STD_AIR_DENSITY_KG_M3: f64 = 1.204;
const STD_AIR_VISCOSITY_PA_S: f64 = 1.81e-5;
const STD_AIR_CP_KJ_KG_K: f64 = 1.005;
const GRAVITY_M_S2: f64 = 9.80665;

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

fn validate_text(raw: &str, field: &str) -> Result<String, (StatusCode, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must not be empty")));
    }
    if trimmed.len() > 128 {
        return Err((StatusCode::BAD_REQUEST, format!("{field} exceeds 128 bytes")));
    }
    if trimmed.bytes().any(|b| b < 0x20 || b == 0x7F) {
        return Err((StatusCode::BAD_REQUEST, format!("{field} contains control characters")));
    }
    Ok(trimmed.to_string())
}

fn check_finite_range(v: f64, min: f64, max: f64, field: &str) -> Result<f64, (StatusCode, String)> {
    if !v.is_finite() || v < min || v > max {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must be finite and within {min}..={max}")));
    }
    Ok(v)
}

/// 3-regime Darcy-Weisbach friction factor per repo-local `mep-network-hardy-cross` skill:
/// laminar (Re < 2300), cubic smoothstep transition (2300..=4000), Swamee-Jain turbulent (Re > 4000).
fn darcy_friction_factor(re: f64, roughness_m: f64, d_m: f64) -> f64 {
    let re_safe = re.max(1.0);
    let swamee_jain = |r: f64| -> f64 {
        let term = (roughness_m / (3.7 * d_m)) + (5.74 / r.powf(0.9));
        0.25 / term.log10().powi(2)
    };
    if re_safe < 2300.0 {
        64.0 / re_safe
    } else if re_safe > 4000.0 {
        swamee_jain(re_safe)
    } else {
        let t = (re_safe - 2300.0) / (4000.0 - 2300.0);
        let h00 = 2.0 * t * t * t - 3.0 * t * t + 1.0;
        let h01 = -2.0 * t * t * t + 3.0 * t * t;
        h00 * (64.0 / 2300.0) + h01 * swamee_jain(4000.0)
    }
}

// ============================================================================
// 1. Airport Terminal Passenger Flow & Gate/Baggage Sizing (AT, #268)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AirportTerminalRecord {
    pub id: u32,
    pub name: String,
    pub aircraft_mix: String,
    pub target_los: String,
    pub peak_hour_departing_pax: u32,
    pub peak_hour_arriving_pax: u32,
    pub avg_seats_per_flight: u32,
    pub turnaround_min: f64,
    pub gate_count: u32,
    pub required_gates: u32,
    pub holdroom_area_m2: f64,
    pub holdroom_m2_per_pax: f64,
    pub security_lanes: u32,
    pub lane_throughput_pax_hr: f64,
    pub security_utilization_pct: f64,
    pub security_wait_min: f64,
    pub baggage_carousels: u32,
    pub carousel_claim_length_m: f64,
    pub baggage_hall_area_m2: f64,
    pub baggage_frontage_m_per_pax: f64,
    pub baggage_m2_per_pax: f64,
    pub gates_ok: bool,
    pub holdroom_ok: bool,
    pub security_ok: bool,
    pub baggage_ok: bool,
    pub code_compliant: bool,
    pub locked: bool,
    pub created_by: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateAirportTerminalRequest {
    pub name: String,
    pub aircraft_mix: String,
    pub target_los: String,
    pub peak_hour_departing_pax: u32,
    pub peak_hour_arriving_pax: u32,
    pub avg_seats_per_flight: u32,
    pub turnaround_min: f64,
    pub gate_count: u32,
    pub holdroom_area_m2: f64,
    pub security_lanes: u32,
    pub lane_throughput_pax_hr: f64,
    pub baggage_carousels: u32,
    pub carousel_claim_length_m: f64,
    pub baggage_hall_area_m2: f64,
    #[serde(default)]
    pub locked: bool,
}

fn compute_airport_terminal(
    id: u32,
    req: &CreateAirportTerminalRequest,
    actor: &str,
) -> Result<AirportTerminalRecord, (StatusCode, String)> {
    let name = validate_text(&req.name, "name")?;
    let aircraft_mix = req.aircraft_mix.trim().to_ascii_lowercase();
    let min_turnaround_min = match aircraft_mix.as_str() {
        "regional" => 25.0,
        "narrowbody" => 40.0,
        "mixed" => 50.0,
        "widebody" => 75.0,
        _ => {
            return Err((StatusCode::BAD_REQUEST, "aircraft_mix must be one of: regional, narrowbody, mixed, widebody".into()));
        }
    };
    let target_los = req.target_los.trim().to_ascii_lowercase();
    let (min_holdroom_m2, max_sec_wait_min, min_bag_frontage_m, min_bag_m2) = match target_los.as_str() {
        "optimum" => (1.2, 10.0, 0.45, 1.5),
        "suboptimum" => (1.0, 15.0, 0.35, 1.2),
        _ => return Err((StatusCode::BAD_REQUEST, "target_los must be one of: optimum, suboptimum".into())),
    };

    if !(10..=50_000).contains(&req.peak_hour_departing_pax) {
        return Err((StatusCode::BAD_REQUEST, "peak_hour_departing_pax must be within 10..=50000".into()));
    }
    if !(10..=50_000).contains(&req.peak_hour_arriving_pax) {
        return Err((StatusCode::BAD_REQUEST, "peak_hour_arriving_pax must be within 10..=50000".into()));
    }
    if !(20..=850).contains(&req.avg_seats_per_flight) {
        return Err((StatusCode::BAD_REQUEST, "avg_seats_per_flight must be within 20..=850".into()));
    }
    if !(1..=300).contains(&req.gate_count) {
        return Err((StatusCode::BAD_REQUEST, "gate_count must be within 1..=300".into()));
    }
    if !(1..=200).contains(&req.security_lanes) {
        return Err((StatusCode::BAD_REQUEST, "security_lanes must be within 1..=200".into()));
    }
    if !(1..=100).contains(&req.baggage_carousels) {
        return Err((StatusCode::BAD_REQUEST, "baggage_carousels must be within 1..=100".into()));
    }

    let turnaround_min = check_finite_range(req.turnaround_min, 20.0, 240.0, "turnaround_min")?;
    let holdroom_area_m2 = check_finite_range(req.holdroom_area_m2, 50.0, 500_000.0, "holdroom_area_m2")?;
    let lane_throughput_pax_hr = check_finite_range(req.lane_throughput_pax_hr, 40.0, 400.0, "lane_throughput_pax_hr")?;
    let carousel_claim_length_m = check_finite_range(req.carousel_claim_length_m, 15.0, 200.0, "carousel_claim_length_m")?;
    let baggage_hall_area_m2 = check_finite_range(req.baggage_hall_area_m2, 50.0, 500_000.0, "baggage_hall_area_m2")?;

    // Gate demand at 85% load factor and 85% peak gate utilization, floored by aircraft-mix turnaround
    let eff_turnaround_min = turnaround_min.max(min_turnaround_min);
    let peak_pax = f64::from(req.peak_hour_departing_pax.max(req.peak_hour_arriving_pax));
    let peak_flights_hr = (peak_pax / (f64::from(req.avg_seats_per_flight) * 0.85)).ceil();
    let required_gates = ((peak_flights_hr * (eff_turnaround_min / 60.0)) / 0.85).ceil().max(1.0) as u32;

    // Holdroom occupancy: 80% of peak-hour departing pax staged simultaneously in holdrooms
    let holdroom_pax = 0.80 * f64::from(req.peak_hour_departing_pax);
    let holdroom_m2_per_pax = holdroom_area_m2 / holdroom_pax;

    // Security checkpoint utilization & queueing congestion wait estimate
    let sec_capacity_pax_hr = f64::from(req.security_lanes) * lane_throughput_pax_hr;
    let rho_s = f64::from(req.peak_hour_departing_pax) / sec_capacity_pax_hr;
    let security_utilization_pct = rho_s * 100.0;
    let security_wait_min =
        if rho_s < 0.98 { (60.0 / lane_throughput_pax_hr) * (1.0 + 2.5 * rho_s / (1.0 - rho_s).max(0.05)) } else { 99.9 };

    // Baggage claim simultaneous dwell (35% of peak-hour arriving pax = ~21 min dwell)
    let claiming_pax = 0.35 * f64::from(req.peak_hour_arriving_pax);
    let total_carousel_length_m = f64::from(req.baggage_carousels) * carousel_claim_length_m;
    let baggage_frontage_m_per_pax = total_carousel_length_m / claiming_pax;
    let baggage_m2_per_pax = baggage_hall_area_m2 / claiming_pax;

    let gates_ok = req.gate_count >= required_gates;
    let holdroom_ok = holdroom_m2_per_pax >= min_holdroom_m2 - 1e-6;
    let security_ok = rho_s <= 0.90 + 1e-6 && security_wait_min <= max_sec_wait_min + 1e-6;
    let baggage_ok = baggage_frontage_m_per_pax >= min_bag_frontage_m - 1e-6 && baggage_m2_per_pax >= min_bag_m2 - 1e-6;
    let code_compliant = gates_ok && holdroom_ok && security_ok && baggage_ok;

    Ok(AirportTerminalRecord {
        id,
        name,
        aircraft_mix,
        target_los,
        peak_hour_departing_pax: req.peak_hour_departing_pax,
        peak_hour_arriving_pax: req.peak_hour_arriving_pax,
        avg_seats_per_flight: req.avg_seats_per_flight,
        turnaround_min: round2(turnaround_min),
        gate_count: req.gate_count,
        required_gates,
        holdroom_area_m2: round2(holdroom_area_m2),
        holdroom_m2_per_pax: round3(holdroom_m2_per_pax),
        security_lanes: req.security_lanes,
        lane_throughput_pax_hr: round2(lane_throughput_pax_hr),
        security_utilization_pct: round2(security_utilization_pct),
        security_wait_min: round2(security_wait_min),
        baggage_carousels: req.baggage_carousels,
        carousel_claim_length_m: round2(carousel_claim_length_m),
        baggage_hall_area_m2: round2(baggage_hall_area_m2),
        baggage_frontage_m_per_pax: round3(baggage_frontage_m_per_pax),
        baggage_m2_per_pax: round3(baggage_m2_per_pax),
        gates_ok,
        holdroom_ok,
        security_ok,
        baggage_ok,
        code_compliant,
        locked: req.locked,
        created_by: actor.to_string(),
    })
}

pub(crate) async fn api_list_airport_terminal(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, String)> {
    let _principal = require_studio_role(&state, &headers, Role::Viewer)?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let items = cat.airport_terminals.clone();
    Ok(Json(json!({ "count": items.len(), "airport_terminals": items })))
}

pub(crate) async fn api_create_airport_terminal(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateAirportTerminalRequest>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let principal = require_studio_role(&state, &headers, Role::Editor)?;
    let actor = principal.user;
    let rec = create_airport_terminal_inner(&state, &actor, req)?;
    Ok((StatusCode::CREATED, Json(json!({ "airport_terminal": rec }))))
}

fn create_airport_terminal_inner(
    state: &StudioState,
    actor: &str,
    req: CreateAirportTerminalRequest,
) -> Result<AirportTerminalRecord, (StatusCode, String)> {
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    if cat.airport_terminals.len() >= MAX_AIRPORT_TERMINALS {
        return Err((StatusCode::BAD_REQUEST, format!("airport_terminals cap ({MAX_AIRPORT_TERMINALS}) reached")));
    }
    let next_id = cat
        .airport_terminals
        .iter()
        .map(|r| r.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "airport_terminal id overflow".to_string()))?;
    let rec = compute_airport_terminal(next_id, &req, actor)?;
    let before = cat.airport_terminals.clone();
    cat.airport_terminals.push(rec.clone());
    let after = cat.airport_terminals.clone();
    hist.push_undo(StudioCommand::SetAirportTerminals { before, after });
    Ok(rec)
}

pub(crate) async fn api_delete_airport_terminal(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let _principal = require_studio_role(&state, &headers, Role::Editor)?;
    delete_airport_terminal_inner(&state, id)?;
    Ok(Json(json!({ "deleted_id": id })))
}

fn delete_airport_terminal_inner(state: &StudioState, id: u32) -> Result<(), (StatusCode, String)> {
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let pos = cat
        .airport_terminals
        .iter()
        .position(|r| r.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("airport_terminal #{id} not found")))?;
    if cat.airport_terminals[pos].locked {
        return Err((StatusCode::CONFLICT, format!("airport_terminal #{id} is locked")));
    }
    let before = cat.airport_terminals.clone();
    cat.airport_terminals.remove(pos);
    let after = cat.airport_terminals.clone();
    hist.push_undo(StudioCommand::SetAirportTerminals { before, after });
    Ok(())
}

// ============================================================================
// 2. Transit Station Tunnel Ventilation & NFPA 130 Emergency Egress (TV, #269)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TunnelVentilationRecord {
    pub id: u32,
    pub name: String,
    pub lining_material: String,
    pub tunnel_length_m: f64,
    pub tunnel_area_m2: f64,
    pub tunnel_height_m: f64,
    pub tunnel_grade_pct: f64,
    pub design_fire_mw: f64,
    pub hydraulic_diameter_m: f64,
    pub darcy_friction_factor: f64,
    pub critical_velocity_m_s: f64,
    pub achieved_velocity_m_s: f64,
    pub required_thrust_n: f64,
    pub firm_thrust_n: f64,
    pub jet_fan_thrust_n: f64,
    pub jet_fan_count: u32,
    pub platform_occupant_load: u32,
    pub platform_egress_width_m: f64,
    pub total_egress_width_m: f64,
    pub max_travel_distance_m: f64,
    pub platform_evac_time_min: f64,
    pub total_evac_time_min: f64,
    pub critical_velocity_ok: bool,
    pub tenability_velocity_ok: bool,
    pub ventilation_thrust_ok: bool,
    pub platform_egress_ok: bool,
    pub total_egress_ok: bool,
    pub code_compliant: bool,
    pub locked: bool,
    pub created_by: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateTunnelVentilationRequest {
    pub name: String,
    pub lining_material: String,
    pub tunnel_length_m: f64,
    pub tunnel_area_m2: f64,
    pub tunnel_height_m: f64,
    pub tunnel_grade_pct: f64,
    pub design_fire_mw: f64,
    pub jet_fan_thrust_n: f64,
    pub jet_fan_count: u32,
    pub platform_occupant_load: u32,
    pub platform_egress_width_m: f64,
    pub total_egress_width_m: f64,
    pub max_travel_distance_m: f64,
    #[serde(default)]
    pub locked: bool,
}

fn tunnel_lining_roughness_m(material: &str) -> Result<f64, (StatusCode, String)> {
    match material {
        "smooth_precast" => Ok(0.001),
        "concrete_lined" => Ok(0.003),
        "shotcrete" => Ok(0.015),
        _ => Err((StatusCode::BAD_REQUEST, "lining_material must be one of: smooth_precast, concrete_lined, shotcrete".into())),
    }
}

fn compute_tunnel_ventilation(
    id: u32,
    req: &CreateTunnelVentilationRequest,
    actor: &str,
) -> Result<TunnelVentilationRecord, (StatusCode, String)> {
    let name = validate_text(&req.name, "name")?;
    let lining_material = req.lining_material.trim().to_ascii_lowercase();
    let roughness_m = tunnel_lining_roughness_m(&lining_material)?;
    if !(1..=128).contains(&req.jet_fan_count) {
        return Err((StatusCode::BAD_REQUEST, "jet_fan_count must be within 1..=128".into()));
    }
    if !(10..=25_000).contains(&req.platform_occupant_load) {
        return Err((StatusCode::BAD_REQUEST, "platform_occupant_load must be within 10..=25000".into()));
    }

    let tunnel_length_m = check_finite_range(req.tunnel_length_m, 50.0, 25_000.0, "tunnel_length_m")?;
    let tunnel_area_m2 = check_finite_range(req.tunnel_area_m2, 10.0, 250.0, "tunnel_area_m2")?;
    let tunnel_height_m = check_finite_range(req.tunnel_height_m, 3.0, 20.0, "tunnel_height_m")?;
    let tunnel_grade_pct = check_finite_range(req.tunnel_grade_pct, -8.0, 8.0, "tunnel_grade_pct")?;
    let design_fire_mw = check_finite_range(req.design_fire_mw, 5.0, 150.0, "design_fire_mw")?;
    let jet_fan_thrust_n = check_finite_range(req.jet_fan_thrust_n, 100.0, 20_000.0, "jet_fan_thrust_n")?;
    let platform_egress_width_m = check_finite_range(req.platform_egress_width_m, 0.8, 80.0, "platform_egress_width_m")?;
    let total_egress_width_m = check_finite_range(req.total_egress_width_m, 0.8, 120.0, "total_egress_width_m")?;
    let max_travel_distance_m = check_finite_range(req.max_travel_distance_m, 10.0, 600.0, "max_travel_distance_m")?;

    // NFPA 130 Annex B / Kennedy iterative critical velocity for smoke backlayering control
    let q_conv_kw = 0.70 * design_fire_mw * 1000.0;
    let downhill_grade = (-tunnel_grade_pct).max(0.0);
    let k_g = 1.0 + 0.0374 * downhill_grade.powf(0.8);
    let t0_k = 293.15;
    let mut vc = 2.5_f64;
    for _ in 0..8 {
        let tf_k = (t0_k + q_conv_kw / (STD_AIR_DENSITY_KG_M3 * STD_AIR_CP_KJ_KG_K * tunnel_area_m2 * vc.max(0.5))).clamp(t0_k, 1200.0);
        vc = 0.606
            * k_g
            * ((GRAVITY_M_S2 * tunnel_height_m * q_conv_kw) / (STD_AIR_DENSITY_KG_M3 * STD_AIR_CP_KJ_KG_K * tunnel_area_m2 * tf_k)).cbrt();
    }

    // Tunnel hydraulic diameter & 3-regime Darcy-Weisbach / Swamee-Jain friction (mep-network-hardy-cross)
    let eff_width = tunnel_area_m2 / tunnel_height_m;
    let perimeter_m = 2.0 * (tunnel_height_m + eff_width);
    let d_h = (4.0 * tunnel_area_m2) / perimeter_m;
    let design_v = (vc * 1.10).max(2.5);
    let re = (STD_AIR_DENSITY_KG_M3 * design_v * d_h) / STD_AIR_VISCOSITY_PA_S;
    let f = darcy_friction_factor(re, roughness_m, d_h);
    let total_loss_coeff = f * (tunnel_length_m / d_h) + 1.5; // portal entry + exit + blockage minor loss
    let req_dp_pa = total_loss_coeff * 0.5 * STD_AIR_DENSITY_KG_M3 * design_v * design_v;
    let required_thrust_n = req_dp_pa * tunnel_area_m2;

    // Firm N+1 jet-fan thrust with 0.85 wall-proximity installation efficiency factor
    let firm_fans = req.jet_fan_count.saturating_sub(1);
    let firm_thrust_n = 0.85 * f64::from(firm_fans) * jet_fan_thrust_n;
    let achieved_velocity_m_s = ((2.0 * firm_thrust_n) / (STD_AIR_DENSITY_KG_M3 * tunnel_area_m2 * total_loss_coeff)).max(0.0).sqrt();

    // NFPA 130 §5.3.3 Emergency Egress: 35 p/min/m stair flow, 61 m/min (200 fpm) walking speed
    let walk_min = max_travel_distance_m / 61.0;
    let platform_evac_time_min = f64::from(req.platform_occupant_load) / (platform_egress_width_m * 35.0) + walk_min;
    let total_evac_time_min = f64::from(req.platform_occupant_load) / (total_egress_width_m * 35.0) + walk_min + 1.0;

    let critical_velocity_ok = achieved_velocity_m_s >= vc - 1e-6;
    let tenability_velocity_ok = achieved_velocity_m_s <= 11.0 + 1e-6; // NFPA 130 §7.2.4
    let ventilation_thrust_ok = req.jet_fan_count >= 2 && firm_thrust_n >= required_thrust_n - 1e-6;
    let platform_egress_ok = platform_egress_width_m >= 1.12 - 1e-6 && platform_evac_time_min <= 4.0 + 1e-6;
    let total_egress_ok = total_egress_width_m >= 1.12 - 1e-6 && total_evac_time_min <= 6.0 + 1e-6;
    let code_compliant = critical_velocity_ok && tenability_velocity_ok && ventilation_thrust_ok && platform_egress_ok && total_egress_ok;

    Ok(TunnelVentilationRecord {
        id,
        name,
        lining_material,
        tunnel_length_m: round2(tunnel_length_m),
        tunnel_area_m2: round2(tunnel_area_m2),
        tunnel_height_m: round2(tunnel_height_m),
        tunnel_grade_pct: round2(tunnel_grade_pct),
        design_fire_mw: round2(design_fire_mw),
        hydraulic_diameter_m: round3(d_h),
        darcy_friction_factor: round3(f),
        critical_velocity_m_s: round3(vc),
        achieved_velocity_m_s: round3(achieved_velocity_m_s),
        required_thrust_n: round2(required_thrust_n),
        firm_thrust_n: round2(firm_thrust_n),
        jet_fan_thrust_n: round2(jet_fan_thrust_n),
        jet_fan_count: req.jet_fan_count,
        platform_occupant_load: req.platform_occupant_load,
        platform_egress_width_m: round2(platform_egress_width_m),
        total_egress_width_m: round2(total_egress_width_m),
        max_travel_distance_m: round2(max_travel_distance_m),
        platform_evac_time_min: round2(platform_evac_time_min),
        total_evac_time_min: round2(total_evac_time_min),
        critical_velocity_ok,
        tenability_velocity_ok,
        ventilation_thrust_ok,
        platform_egress_ok,
        total_egress_ok,
        code_compliant,
        locked: req.locked,
        created_by: actor.to_string(),
    })
}

pub(crate) async fn api_list_tunnel_ventilation(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, String)> {
    let _principal = require_studio_role(&state, &headers, Role::Viewer)?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let items = cat.tunnel_ventilations.clone();
    Ok(Json(json!({ "count": items.len(), "tunnel_ventilations": items })))
}

pub(crate) async fn api_create_tunnel_ventilation(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateTunnelVentilationRequest>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let principal = require_studio_role(&state, &headers, Role::Editor)?;
    let actor = principal.user;
    let rec = create_tunnel_ventilation_inner(&state, &actor, req)?;
    Ok((StatusCode::CREATED, Json(json!({ "tunnel_ventilation": rec }))))
}

fn create_tunnel_ventilation_inner(
    state: &StudioState,
    actor: &str,
    req: CreateTunnelVentilationRequest,
) -> Result<TunnelVentilationRecord, (StatusCode, String)> {
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    if cat.tunnel_ventilations.len() >= MAX_TUNNEL_VENTILATIONS {
        return Err((StatusCode::BAD_REQUEST, format!("tunnel_ventilations cap ({MAX_TUNNEL_VENTILATIONS}) reached")));
    }
    let next_id = cat
        .tunnel_ventilations
        .iter()
        .map(|r| r.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "tunnel_ventilation id overflow".to_string()))?;
    let rec = compute_tunnel_ventilation(next_id, &req, actor)?;
    let before = cat.tunnel_ventilations.clone();
    cat.tunnel_ventilations.push(rec.clone());
    let after = cat.tunnel_ventilations.clone();
    hist.push_undo(StudioCommand::SetTunnelVentilations { before, after });
    Ok(rec)
}

pub(crate) async fn api_delete_tunnel_ventilation(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let _principal = require_studio_role(&state, &headers, Role::Editor)?;
    delete_tunnel_ventilation_inner(&state, id)?;
    Ok(Json(json!({ "deleted_id": id })))
}

fn delete_tunnel_ventilation_inner(state: &StudioState, id: u32) -> Result<(), (StatusCode, String)> {
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let pos = cat
        .tunnel_ventilations
        .iter()
        .position(|r| r.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("tunnel_ventilation #{id} not found")))?;
    if cat.tunnel_ventilations[pos].locked {
        return Err((StatusCode::CONFLICT, format!("tunnel_ventilation #{id} is locked")));
    }
    let before = cat.tunnel_ventilations.clone();
    cat.tunnel_ventilations.remove(pos);
    let after = cat.tunnel_ventilations.clone();
    hist.push_undo(StudioCommand::SetTunnelVentilations { before, after });
    Ok(())
}

// ============================================================================
// 3. Pedestrian Skybridge / Concourse Vibration & Live-Load Deck Sizing (PB, #270)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PedestrianBridgeRecord {
    pub id: u32,
    pub name: String,
    pub support_condition: String,
    pub environment_class: String,
    pub span_length_m: f64,
    pub deck_clear_width_m: f64,
    pub dead_load_kpa: f64,
    pub design_live_load_kpa: f64,
    pub flexural_rigidity_ei_mn_m2: f64,
    pub linear_mass_kg_m: f64,
    pub vertical_frequency_hz: f64,
    pub lateral_frequency_hz: f64,
    pub damping_ratio: f64,
    pub peak_vertical_accel_pct_g: f64,
    pub max_allowable_accel_pct_g: f64,
    pub live_load_deflection_mm: f64,
    pub allowable_deflection_mm: f64,
    pub live_load_ok: bool,
    pub clear_width_ok: bool,
    pub vertical_freq_ok: bool,
    pub lateral_freq_ok: bool,
    pub acceleration_ok: bool,
    pub deflection_ok: bool,
    pub code_compliant: bool,
    pub locked: bool,
    pub created_by: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreatePedestrianBridgeRequest {
    pub name: String,
    pub support_condition: String,
    pub environment_class: String,
    pub span_length_m: f64,
    pub deck_clear_width_m: f64,
    pub dead_load_kpa: f64,
    pub design_live_load_kpa: f64,
    pub flexural_rigidity_ei_mn_m2: f64,
    pub lateral_frequency_hz: f64,
    pub damping_ratio: f64,
    #[serde(default)]
    pub locked: bool,
}

fn compute_pedestrian_bridge(
    id: u32,
    req: &CreatePedestrianBridgeRequest,
    actor: &str,
) -> Result<PedestrianBridgeRecord, (StatusCode, String)> {
    let name = validate_text(&req.name, "name")?;
    let support_condition = req.support_condition.trim().to_ascii_lowercase();
    let (lambda1, k_defl) = match support_condition.as_str() {
        "simply_supported" => (std::f64::consts::PI * std::f64::consts::PI, 5.0 / 384.0),
        // Uniform equal two-span continuous beam: antisymmetric 1st mode lambda1 = pi^2, max UDL deflection coeff = 0.00541
        "continuous_two_span" => (std::f64::consts::PI * std::f64::consts::PI, 0.00541),
        "fixed_fixed" => (22.37, 1.0 / 384.0),
        _ => {
            return Err((
                StatusCode::BAD_REQUEST,
                "support_condition must be one of: simply_supported, continuous_two_span, fixed_fixed".into(),
            ));
        }
    };
    let environment_class = req.environment_class.trim().to_ascii_lowercase();
    let (max_allowable_accel_pct_g, min_clear_width_m) = match environment_class.as_str() {
        "indoor_concourse" => (1.5, 3.05),
        "outdoor_skybridge" => (5.0, 2.44),
        _ => {
            return Err((StatusCode::BAD_REQUEST, "environment_class must be one of: indoor_concourse, outdoor_skybridge".into()));
        }
    };

    let span_length_m = check_finite_range(req.span_length_m, 4.0, 150.0, "span_length_m")?;
    let deck_clear_width_m = check_finite_range(req.deck_clear_width_m, 1.2, 30.0, "deck_clear_width_m")?;
    let dead_load_kpa = check_finite_range(req.dead_load_kpa, 1.0, 30.0, "dead_load_kpa")?;
    let design_live_load_kpa = check_finite_range(req.design_live_load_kpa, 1.0, 15.0, "design_live_load_kpa")?;
    let flexural_rigidity_ei_mn_m2 = check_finite_range(req.flexural_rigidity_ei_mn_m2, 10.0, 500_000.0, "flexural_rigidity_ei_mn_m2")?;
    let lateral_frequency_hz = check_finite_range(req.lateral_frequency_hz, 0.2, 20.0, "lateral_frequency_hz")?;
    let damping_ratio = check_finite_range(req.damping_ratio, 0.004, 0.08, "damping_ratio")?;

    // Linear mass (dead + 25% pedestrian crowd mass per ISO 10137 / AISC DG11)
    let linear_mass_kg_m = ((dead_load_kpa + 0.25 * design_live_load_kpa) * deck_clear_width_m * 1000.0) / GRAVITY_M_S2;
    let ei_n_m2 = flexural_rigidity_ei_mn_m2 * 1.0e6;
    let vertical_frequency_hz =
        (lambda1 / (2.0 * std::f64::consts::PI * span_length_m * span_length_m)) * (ei_n_m2 / linear_mass_kg_m).sqrt();

    // AISC Design Guide 11 footbridge walking force amplitude P_0 = 0.41 kN (92 lbf)
    let effective_modal_weight_kn = (0.5 * linear_mass_kg_m * GRAVITY_M_S2 * span_length_m) / 1000.0;
    let p0_kn = 0.41;
    let peak_vertical_accel_pct_g = ((p0_kn * (-0.35 * vertical_frequency_hz).exp()) / (damping_ratio * effective_modal_weight_kn)) * 100.0;

    // AASHTO LRFD §5.1 SLS live-load deflection vs L/360
    let w_ll_n_m = design_live_load_kpa * deck_clear_width_m * 1000.0;
    let live_load_deflection_mm = (k_defl * w_ll_n_m * span_length_m.powi(4) / ei_n_m2) * 1000.0;
    let allowable_deflection_mm = (span_length_m * 1000.0) / 360.0;

    let live_load_ok = design_live_load_kpa >= 4.3 - 1e-6; // AASHTO LRFD §3.1 (90 psf = 4.3 kPa)
    let clear_width_ok = deck_clear_width_m >= min_clear_width_m - 1e-6;
    let vertical_freq_ok = vertical_frequency_hz >= 3.0 - 1e-6; // AASHTO LRFD §6.2
    let lateral_freq_ok = lateral_frequency_hz >= 1.3 - 1e-6; // AASHTO LRFD §6.2
    let acceleration_ok = peak_vertical_accel_pct_g <= max_allowable_accel_pct_g + 1e-6;
    let deflection_ok = live_load_deflection_mm <= allowable_deflection_mm + 1e-6;
    let code_compliant = live_load_ok && clear_width_ok && vertical_freq_ok && lateral_freq_ok && acceleration_ok && deflection_ok;

    Ok(PedestrianBridgeRecord {
        id,
        name,
        support_condition,
        environment_class,
        span_length_m: round2(span_length_m),
        deck_clear_width_m: round2(deck_clear_width_m),
        dead_load_kpa: round2(dead_load_kpa),
        design_live_load_kpa: round2(design_live_load_kpa),
        flexural_rigidity_ei_mn_m2: round2(flexural_rigidity_ei_mn_m2),
        linear_mass_kg_m: round2(linear_mass_kg_m),
        vertical_frequency_hz: round3(vertical_frequency_hz),
        lateral_frequency_hz: round3(lateral_frequency_hz),
        damping_ratio: round3(damping_ratio),
        peak_vertical_accel_pct_g: round3(peak_vertical_accel_pct_g),
        max_allowable_accel_pct_g,
        live_load_deflection_mm: round2(live_load_deflection_mm),
        allowable_deflection_mm: round2(allowable_deflection_mm),
        live_load_ok,
        clear_width_ok,
        vertical_freq_ok,
        lateral_freq_ok,
        acceleration_ok,
        deflection_ok,
        code_compliant,
        locked: req.locked,
        created_by: actor.to_string(),
    })
}

pub(crate) async fn api_list_pedestrian_bridge(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, String)> {
    let _principal = require_studio_role(&state, &headers, Role::Viewer)?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let items = cat.pedestrian_bridges.clone();
    Ok(Json(json!({ "count": items.len(), "pedestrian_bridges": items })))
}

pub(crate) async fn api_create_pedestrian_bridge(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreatePedestrianBridgeRequest>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let principal = require_studio_role(&state, &headers, Role::Editor)?;
    let actor = principal.user;
    let rec = create_pedestrian_bridge_inner(&state, &actor, req)?;
    Ok((StatusCode::CREATED, Json(json!({ "pedestrian_bridge": rec }))))
}

fn create_pedestrian_bridge_inner(
    state: &StudioState,
    actor: &str,
    req: CreatePedestrianBridgeRequest,
) -> Result<PedestrianBridgeRecord, (StatusCode, String)> {
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    if cat.pedestrian_bridges.len() >= MAX_PEDESTRIAN_BRIDGES {
        return Err((StatusCode::BAD_REQUEST, format!("pedestrian_bridges cap ({MAX_PEDESTRIAN_BRIDGES}) reached")));
    }
    let next_id = cat
        .pedestrian_bridges
        .iter()
        .map(|r| r.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "pedestrian_bridge id overflow".to_string()))?;
    let rec = compute_pedestrian_bridge(next_id, &req, actor)?;
    let before = cat.pedestrian_bridges.clone();
    cat.pedestrian_bridges.push(rec.clone());
    let after = cat.pedestrian_bridges.clone();
    hist.push_undo(StudioCommand::SetPedestrianBridges { before, after });
    Ok(rec)
}

pub(crate) async fn api_delete_pedestrian_bridge(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let _principal = require_studio_role(&state, &headers, Role::Editor)?;
    delete_pedestrian_bridge_inner(&state, id)?;
    Ok(Json(json!({ "deleted_id": id })))
}

fn delete_pedestrian_bridge_inner(state: &StudioState, id: u32) -> Result<(), (StatusCode, String)> {
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let pos = cat
        .pedestrian_bridges
        .iter()
        .position(|r| r.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("pedestrian_bridge #{id} not found")))?;
    if cat.pedestrian_bridges[pos].locked {
        return Err((StatusCode::CONFLICT, format!("pedestrian_bridge #{id} is locked")));
    }
    let before = cat.pedestrian_bridges.clone();
    cat.pedestrian_bridges.remove(pos);
    let after = cat.pedestrian_bridges.clone();
    hist.push_undo(StudioCommand::SetPedestrianBridges { before, after });
    Ok(())
}

// ============================================================================
// MCP Tool Dispatchers (#268, #269, #270)
// ============================================================================

fn ensure_editor(role: Role) -> Result<(), (StatusCode, String)> {
    if matches!(role, Role::Editor | Role::Admin) {
        Ok(())
    } else {
        Err((StatusCode::FORBIDDEN, "FORBIDDEN_ROLE: editor or admin role required".to_string()))
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct McpAirportTerminalArgs {
    action: String,
    id: Option<u32>,
    name: Option<String>,
    aircraft_mix: Option<String>,
    target_los: Option<String>,
    peak_hour_departing_pax: Option<u32>,
    peak_hour_arriving_pax: Option<u32>,
    avg_seats_per_flight: Option<u32>,
    turnaround_min: Option<f64>,
    gate_count: Option<u32>,
    holdroom_area_m2: Option<f64>,
    security_lanes: Option<u32>,
    lane_throughput_pax_hr: Option<f64>,
    baggage_carousels: Option<u32>,
    carousel_claim_length_m: Option<f64>,
    baggage_hall_area_m2: Option<f64>,
    #[serde(default)]
    locked: bool,
}

pub(crate) fn mcp_manage_airport_terminal(
    state: &StudioState,
    actor: &str,
    role: Role,
    args: Value,
) -> Result<Value, (StatusCode, String)> {
    let parsed: McpAirportTerminalArgs =
        serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, format!("UNKNOWN_FIELD / INVALID_PARAMS: {e}")))?;
    match parsed.action.trim().to_ascii_lowercase().as_str() {
        "list" => {
            let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
            Ok(json!({ "count": cat.airport_terminals.len(), "airport_terminals": cat.airport_terminals }))
        }
        "create" => {
            ensure_editor(role)?;
            let req = CreateAirportTerminalRequest {
                name: parsed.name.ok_or_else(|| (StatusCode::BAD_REQUEST, "INVALID_PARAMS: name is required".to_string()))?,
                aircraft_mix: parsed
                    .aircraft_mix
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "INVALID_PARAMS: aircraft_mix is required".to_string()))?,
                target_los: parsed
                    .target_los
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "INVALID_PARAMS: target_los is required".to_string()))?,
                peak_hour_departing_pax: parsed
                    .peak_hour_departing_pax
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "INVALID_PARAMS: peak_hour_departing_pax is required".to_string()))?,
                peak_hour_arriving_pax: parsed
                    .peak_hour_arriving_pax
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "INVALID_PARAMS: peak_hour_arriving_pax is required".to_string()))?,
                avg_seats_per_flight: parsed
                    .avg_seats_per_flight
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "INVALID_PARAMS: avg_seats_per_flight is required".to_string()))?,
                turnaround_min: parsed
                    .turnaround_min
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "INVALID_PARAMS: turnaround_min is required".to_string()))?,
                gate_count: parsed
                    .gate_count
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "INVALID_PARAMS: gate_count is required".to_string()))?,
                holdroom_area_m2: parsed
                    .holdroom_area_m2
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "INVALID_PARAMS: holdroom_area_m2 is required".to_string()))?,
                security_lanes: parsed
                    .security_lanes
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "INVALID_PARAMS: security_lanes is required".to_string()))?,
                lane_throughput_pax_hr: parsed
                    .lane_throughput_pax_hr
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "INVALID_PARAMS: lane_throughput_pax_hr is required".to_string()))?,
                baggage_carousels: parsed
                    .baggage_carousels
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "INVALID_PARAMS: baggage_carousels is required".to_string()))?,
                carousel_claim_length_m: parsed
                    .carousel_claim_length_m
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "INVALID_PARAMS: carousel_claim_length_m is required".to_string()))?,
                baggage_hall_area_m2: parsed
                    .baggage_hall_area_m2
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "INVALID_PARAMS: baggage_hall_area_m2 is required".to_string()))?,
                locked: parsed.locked,
            };
            let rec = create_airport_terminal_inner(state, actor, req)?;
            Ok(json!({ "airport_terminal": rec }))
        }
        "delete" => {
            ensure_editor(role)?;
            let id = parsed.id.ok_or_else(|| (StatusCode::BAD_REQUEST, "INVALID_PARAMS: id is required".to_string()))?;
            delete_airport_terminal_inner(state, id)?;
            Ok(json!({ "deleted_id": id }))
        }
        _ => Err((StatusCode::BAD_REQUEST, "INVALID_PARAMS: action must be list, create, or delete".to_string())),
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct McpTunnelVentilationArgs {
    action: String,
    id: Option<u32>,
    name: Option<String>,
    lining_material: Option<String>,
    tunnel_length_m: Option<f64>,
    tunnel_area_m2: Option<f64>,
    tunnel_height_m: Option<f64>,
    tunnel_grade_pct: Option<f64>,
    design_fire_mw: Option<f64>,
    jet_fan_thrust_n: Option<f64>,
    jet_fan_count: Option<u32>,
    platform_occupant_load: Option<u32>,
    platform_egress_width_m: Option<f64>,
    total_egress_width_m: Option<f64>,
    max_travel_distance_m: Option<f64>,
    #[serde(default)]
    locked: bool,
}

pub(crate) fn mcp_manage_tunnel_ventilation(
    state: &StudioState,
    actor: &str,
    role: Role,
    args: Value,
) -> Result<Value, (StatusCode, String)> {
    let parsed: McpTunnelVentilationArgs =
        serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, format!("UNKNOWN_FIELD / INVALID_PARAMS: {e}")))?;
    match parsed.action.trim().to_ascii_lowercase().as_str() {
        "list" => {
            let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
            Ok(json!({ "count": cat.tunnel_ventilations.len(), "tunnel_ventilations": cat.tunnel_ventilations }))
        }
        "create" => {
            ensure_editor(role)?;
            let req = CreateTunnelVentilationRequest {
                name: parsed.name.ok_or_else(|| (StatusCode::BAD_REQUEST, "INVALID_PARAMS: name is required".to_string()))?,
                lining_material: parsed
                    .lining_material
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "INVALID_PARAMS: lining_material is required".to_string()))?,
                tunnel_length_m: parsed
                    .tunnel_length_m
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "INVALID_PARAMS: tunnel_length_m is required".to_string()))?,
                tunnel_area_m2: parsed
                    .tunnel_area_m2
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "INVALID_PARAMS: tunnel_area_m2 is required".to_string()))?,
                tunnel_height_m: parsed
                    .tunnel_height_m
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "INVALID_PARAMS: tunnel_height_m is required".to_string()))?,
                tunnel_grade_pct: parsed
                    .tunnel_grade_pct
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "INVALID_PARAMS: tunnel_grade_pct is required".to_string()))?,
                design_fire_mw: parsed
                    .design_fire_mw
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "INVALID_PARAMS: design_fire_mw is required".to_string()))?,
                jet_fan_thrust_n: parsed
                    .jet_fan_thrust_n
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "INVALID_PARAMS: jet_fan_thrust_n is required".to_string()))?,
                jet_fan_count: parsed
                    .jet_fan_count
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "INVALID_PARAMS: jet_fan_count is required".to_string()))?,
                platform_occupant_load: parsed
                    .platform_occupant_load
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "INVALID_PARAMS: platform_occupant_load is required".to_string()))?,
                platform_egress_width_m: parsed
                    .platform_egress_width_m
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "INVALID_PARAMS: platform_egress_width_m is required".to_string()))?,
                total_egress_width_m: parsed
                    .total_egress_width_m
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "INVALID_PARAMS: total_egress_width_m is required".to_string()))?,
                max_travel_distance_m: parsed
                    .max_travel_distance_m
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "INVALID_PARAMS: max_travel_distance_m is required".to_string()))?,
                locked: parsed.locked,
            };
            let rec = create_tunnel_ventilation_inner(state, actor, req)?;
            Ok(json!({ "tunnel_ventilation": rec }))
        }
        "delete" => {
            ensure_editor(role)?;
            let id = parsed.id.ok_or_else(|| (StatusCode::BAD_REQUEST, "INVALID_PARAMS: id is required".to_string()))?;
            delete_tunnel_ventilation_inner(state, id)?;
            Ok(json!({ "deleted_id": id }))
        }
        _ => Err((StatusCode::BAD_REQUEST, "INVALID_PARAMS: action must be list, create, or delete".to_string())),
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct McpPedestrianBridgeArgs {
    action: String,
    id: Option<u32>,
    name: Option<String>,
    support_condition: Option<String>,
    environment_class: Option<String>,
    span_length_m: Option<f64>,
    deck_clear_width_m: Option<f64>,
    dead_load_kpa: Option<f64>,
    design_live_load_kpa: Option<f64>,
    flexural_rigidity_ei_mn_m2: Option<f64>,
    lateral_frequency_hz: Option<f64>,
    damping_ratio: Option<f64>,
    #[serde(default)]
    locked: bool,
}

pub(crate) fn mcp_manage_pedestrian_bridge(
    state: &StudioState,
    actor: &str,
    role: Role,
    args: Value,
) -> Result<Value, (StatusCode, String)> {
    let parsed: McpPedestrianBridgeArgs =
        serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, format!("UNKNOWN_FIELD / INVALID_PARAMS: {e}")))?;
    match parsed.action.trim().to_ascii_lowercase().as_str() {
        "list" => {
            let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
            Ok(json!({ "count": cat.pedestrian_bridges.len(), "pedestrian_bridges": cat.pedestrian_bridges }))
        }
        "create" => {
            ensure_editor(role)?;
            let req = CreatePedestrianBridgeRequest {
                name: parsed.name.ok_or_else(|| (StatusCode::BAD_REQUEST, "INVALID_PARAMS: name is required".to_string()))?,
                support_condition: parsed
                    .support_condition
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "INVALID_PARAMS: support_condition is required".to_string()))?,
                environment_class: parsed
                    .environment_class
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "INVALID_PARAMS: environment_class is required".to_string()))?,
                span_length_m: parsed
                    .span_length_m
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "INVALID_PARAMS: span_length_m is required".to_string()))?,
                deck_clear_width_m: parsed
                    .deck_clear_width_m
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "INVALID_PARAMS: deck_clear_width_m is required".to_string()))?,
                dead_load_kpa: parsed
                    .dead_load_kpa
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "INVALID_PARAMS: dead_load_kpa is required".to_string()))?,
                design_live_load_kpa: parsed
                    .design_live_load_kpa
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "INVALID_PARAMS: design_live_load_kpa is required".to_string()))?,
                flexural_rigidity_ei_mn_m2: parsed
                    .flexural_rigidity_ei_mn_m2
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "INVALID_PARAMS: flexural_rigidity_ei_mn_m2 is required".to_string()))?,
                lateral_frequency_hz: parsed
                    .lateral_frequency_hz
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "INVALID_PARAMS: lateral_frequency_hz is required".to_string()))?,
                damping_ratio: parsed
                    .damping_ratio
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "INVALID_PARAMS: damping_ratio is required".to_string()))?,
                locked: parsed.locked,
            };
            let rec = create_pedestrian_bridge_inner(state, actor, req)?;
            Ok(json!({ "pedestrian_bridge": rec }))
        }
        "delete" => {
            ensure_editor(role)?;
            let id = parsed.id.ok_or_else(|| (StatusCode::BAD_REQUEST, "INVALID_PARAMS: id is required".to_string()))?;
            delete_pedestrian_bridge_inner(state, id)?;
            Ok(json!({ "deleted_id": id }))
        }
        _ => Err((StatusCode::BAD_REQUEST, "INVALID_PARAMS: action must be list, create, or delete".to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phase89_check_finite_range_and_validate_text_reject_edge_cases() {
        assert!(check_finite_range(f64::NAN, 0.0, 10.0, "x").is_err());
        assert!(check_finite_range(f64::INFINITY, 0.0, 10.0, "x").is_err());
        assert!(check_finite_range(f64::NEG_INFINITY, 0.0, 10.0, "x").is_err());
        assert!(check_finite_range(-0.1, 0.0, 10.0, "x").is_err());
        assert!(check_finite_range(10.1, 0.0, 10.0, "x").is_err());
        assert_eq!(check_finite_range(5.0, 0.0, 10.0, "x").ok(), Some(5.0));

        assert!(validate_text("", "name").is_err());
        assert!(validate_text("   ", "name").is_err());
        assert!(validate_text(&"a".repeat(129), "name").is_err());
        assert!(validate_text("bad\x07ctrl", "name").is_err());
        assert_eq!(validate_text("  Valid Name  ", "name").ok(), Some("Valid Name".to_string()));
    }
}
