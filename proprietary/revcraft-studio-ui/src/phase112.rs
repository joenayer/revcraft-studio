//! Phase 112: Vertical Transportation, Elevator Traffic & Escalator/Fire-Service Hoistway Systems Suite
//! (336 -> 339 MCP tools):
//! - EL #337: `revcraft_manage_elevator_bank` (`/api/studio/vertical-transport/elevator-banks`)
//!   CIBSE Guide D / ISO 8100-32 / ASME A17.1 / EN 81-20 elevator bank traffic & shaft engineering:
//!   exact Barney probable stops `S = N*(1 - (1 - 1/N)^P)` and highest reversal floor
//!   `H = N - sum_{i=1}^{N-1} (i/N)^P`, kinematic trapezoidal/triangular single-floor flight time,
//!   round-trip time (RTT), interval (`I = RTT / L`), 5-minute handling capacity (`%HC5`), traction
//!   motor power with counterweight balance ratio, ASME A17.1 speed-dependent pit depth & overhead
//!   clearance, and hydraulic drive rise/speed envelope (`<= 1.0 m/s`, `<= 24.0 m`).
//! - ES #338: `revcraft_manage_escalator_walkway` (`/api/studio/vertical-transport/escalators`)
//!   ASME A17.1 §6.1–§6.2 / EN 115-1 / NFPA 130 escalator & moving-walkway engineering:
//!   inclination & speed code envelopes (30 deg standard, 35 deg only when rise <= 6.0 m and speed
//!   <= 0.50 m/s; <= 12 deg inclined walkway; 0 deg horizontal walkway), truss span, EN 115-1 Table 3
//!   theoretical & practical capacity (persons/hr), 5.0 kN/m^2 live + dead truss support reactions,
//!   inclined lift + step-chain friction drive motor power, and headroom clearance (`>= 2.30 m`).
//! - FS #339: `revcraft_manage_fire_service_hoistway` (`/api/studio/vertical-transport/fire-hoistways`)
//!   IBC §3007 (FSAE) / IBC §3008 (OEE) / NFPA 92 hoistway pressurization & smoke control:
//!   orifice-equation leakage airflow (`Q = Cd * A_leak * sqrt(2*dP/rho) * 1.15`), differential
//!   pressure window (`25..=75 Pa`), NFPA 92 §4.4.2.1.2 door-opening force (`<= 133.4 N` / 30 lbf),
//!   FSAE/OEE lobby area minimums (`>= 13.94 m^2` / `>= 20.0 m^2`), fire-resistance rating (`>= 2.0 hr`),
//!   multiple-injection requirement for shafts > 30.0 m, and standby generator power sizing (kVA).

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use revcraft_cloud_workshare::Role;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{StudioCommand, StudioState, require_studio_role, require_studio_role_with_member_role};

const MAX_RECORDS: usize = 512;
const GRAVITY_M_S2: f64 = 9.80665;
const AIR_DENSITY_KG_M3: f64 = 1.20;
const ORIFICE_CD: f64 = 0.65;
const DOOR_HANDLE_SETBACK_M: f64 = 0.076; // 3 in standard hardware setback (NFPA 92 §4.4.2.1.2)
const MAX_DOOR_OPENING_FORCE_N: f64 = 133.4; // 30 lbf max (IBC / NFPA 92)

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

fn validate_name(raw: &str) -> Result<String, (StatusCode, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 120 {
        return Err((StatusCode::BAD_REQUEST, "name must be 1..=120 characters".to_string()));
    }
    if trimmed.chars().any(|c| c.is_control()) {
        return Err((StatusCode::BAD_REQUEST, "name must not contain control characters".to_string()));
    }
    Ok(trimmed.to_string())
}

fn check_range(val: f64, min: f64, max: f64, field: &str) -> Result<(), (StatusCode, String)> {
    if !val.is_finite() {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must be finite")));
    }
    if val < min || val > max {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must be in {min}..={max}")));
    }
    Ok(())
}

fn err_resp(status: StatusCode, msg: String) -> (StatusCode, Json<Value>) {
    (status, Json(json!({ "error": msg })))
}

fn next_id<T>(items: &[T], get_id: fn(&T) -> u32) -> Result<u32, (StatusCode, String)> {
    items
        .iter()
        .map(get_id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "id space exhausted".to_string()))
}

fn require_editor(role: Role) -> Result<(), (StatusCode, String)> {
    match role {
        Role::Admin | Role::Editor => Ok(()),
        Role::Viewer | Role::Reviewer => Err((StatusCode::FORBIDDEN, "Editor or Admin role required".to_string())),
    }
}

fn parse_mcp_id(args: &Value) -> Result<u32, (StatusCode, String)> {
    let obj = args.as_object().ok_or_else(|| (StatusCode::BAD_REQUEST, "arguments must be an object".to_string()))?;
    if obj.len() != 1 {
        return Err((StatusCode::BAD_REQUEST, "delete action accepts only { action, id }".to_string()));
    }
    let raw =
        obj.get("id").and_then(|v| v.as_u64()).ok_or_else(|| (StatusCode::BAD_REQUEST, "id must be a positive integer".to_string()))?;
    let id = u32::try_from(raw).map_err(|_| (StatusCode::BAD_REQUEST, "id out of u32 range".to_string()))?;
    if id == 0 {
        return Err((StatusCode::BAD_REQUEST, "id must be >= 1".to_string()));
    }
    Ok(id)
}

// ============================================================================
// EL #337: Elevator Bank Traffic & Shaft Engineering (CIBSE Guide D / ASME A17.1)
// ============================================================================

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ElevatorDriveType {
    GearedTraction,
    GearlessTraction,
    MrlPermanentMagnet,
    HydraulicRoped,
}

impl ElevatorDriveType {
    fn counterweight_ratio(self) -> f64 {
        match self {
            Self::GearedTraction | Self::GearlessTraction | Self::MrlPermanentMagnet => 0.50,
            Self::HydraulicRoped => 0.0,
        }
    }

    fn mechanical_efficiency(self) -> f64 {
        match self {
            Self::GearlessTraction | Self::MrlPermanentMagnet => 0.85,
            Self::GearedTraction => 0.75,
            Self::HydraulicRoped => 0.65,
        }
    }

    fn max_speed_and_rise(self) -> (f64, f64) {
        match self {
            Self::HydraulicRoped => (1.0, 24.0),
            Self::GearedTraction => (2.5, 90.0),
            Self::MrlPermanentMagnet => (4.0, 140.0),
            Self::GearlessTraction => (18.0, 600.0),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BuildingTrafficClass {
    CommercialOfficePrestige,
    CommercialOfficeStandard,
    HospitalClinical,
    ResidentialHighrise,
}

impl BuildingTrafficClass {
    /// CIBSE Guide D target (max_interval_s, min_hc5_pct)
    fn targets(self) -> (f64, f64) {
        match self {
            Self::CommercialOfficePrestige => (30.0, 15.0),
            Self::CommercialOfficeStandard => (35.0, 12.0),
            Self::HospitalClinical => (40.0, 10.0),
            Self::ResidentialHighrise => (60.0, 7.0),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateElevatorBankRequest {
    pub name: String,
    pub drive_type: ElevatorDriveType,
    pub building_class: BuildingTrafficClass,
    pub cars_in_group: u32,
    pub served_floors: u32,
    pub floor_to_floor_m: f64,
    pub rated_capacity_kg: f64,
    pub rated_speed_m_s: f64,
    pub accel_m_s2: f64,
    pub door_cycle_time_s: f64,
    pub population_served: u32,
    pub pit_depth_m: f64,
    pub overhead_clearance_m: f64,
    #[serde(default)]
    pub locked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ElevatorBankRecord {
    pub id: u32,
    pub name: String,
    pub drive_type: ElevatorDriveType,
    pub building_class: BuildingTrafficClass,
    pub cars_in_group: u32,
    pub served_floors: u32,
    pub floor_to_floor_m: f64,
    pub total_rise_m: f64,
    pub rated_capacity_kg: f64,
    pub car_capacity_persons: u32,
    pub avg_loaded_persons: f64,
    pub rated_speed_m_s: f64,
    pub accel_m_s2: f64,
    pub door_cycle_time_s: f64,
    pub population_served: u32,
    pub pit_depth_m: f64,
    pub min_pit_depth_m: f64,
    pub overhead_clearance_m: f64,
    pub min_overhead_clearance_m: f64,
    pub probable_stops: f64,
    pub highest_reversal_floor: f64,
    pub single_floor_flight_s: f64,
    pub round_trip_time_s: f64,
    pub interval_s: f64,
    pub handling_capacity_5min_pct: f64,
    pub motor_power_kw: f64,
    pub interval_compliant: bool,
    pub hc5_compliant: bool,
    pub pit_overhead_compliant: bool,
    pub drive_envelope_compliant: bool,
    pub cibse_asme_a17_compliant: bool,
    pub locked: bool,
}

pub fn compute_elevator_bank(id: u32, req: &CreateElevatorBankRequest) -> Result<ElevatorBankRecord, (StatusCode, String)> {
    let name = validate_name(&req.name)?;
    if req.cars_in_group == 0 || req.cars_in_group > 12 {
        return Err((StatusCode::BAD_REQUEST, "cars_in_group must be in 1..=12".to_string()));
    }
    if req.served_floors < 2 || req.served_floors > 120 {
        return Err((StatusCode::BAD_REQUEST, "served_floors must be in 2..=120".to_string()));
    }
    if req.population_served < 20 || req.population_served > 15_000 {
        return Err((StatusCode::BAD_REQUEST, "population_served must be in 20..=15000".to_string()));
    }
    check_range(req.floor_to_floor_m, 2.6, 8.0, "floor_to_floor_m")?;
    check_range(req.rated_capacity_kg, 450.0, 5000.0, "rated_capacity_kg")?;
    check_range(req.rated_speed_m_s, 0.5, 18.0, "rated_speed_m_s")?;
    check_range(req.accel_m_s2, 0.4, 1.8, "accel_m_s2")?;
    check_range(req.door_cycle_time_s, 3.0, 12.0, "door_cycle_time_s")?;
    check_range(req.pit_depth_m, 1.0, 12.0, "pit_depth_m")?;
    check_range(req.overhead_clearance_m, 3.2, 15.0, "overhead_clearance_m")?;

    let n_above = f64::from(req.served_floors - 1);
    let total_rise_m = n_above * req.floor_to_floor_m;

    // ISO 8100-32 nominal 75 kg/person, 80% average car load during up-peak
    let car_capacity_persons = (req.rated_capacity_kg / 75.0).floor().max(1.0) as u32;
    let p_avg = (0.80 * f64::from(car_capacity_persons)).max(1.0);

    // Exact Barney / CIBSE Guide D probable stops S and highest reversal floor H
    let probable_stops = n_above * (1.0 - (1.0 - 1.0 / n_above).powf(p_avg));
    let mut h_sum = 0.0;
    for i in 1..(req.served_floors - 1) {
        h_sum += (f64::from(i) / n_above).powf(p_avg);
    }
    let highest_reversal_floor = n_above - h_sum;

    // Kinematic single-floor flight time (trapezoidal vs triangular profile)
    let df = req.floor_to_floor_m;
    let v = req.rated_speed_m_s;
    let a = req.accel_m_s2;
    let single_floor_flight_s = if df >= (v * v) / a { df / v + v / a } else { 2.0 * (df / a).sqrt() };
    let tv = df / v;
    let ts = (single_floor_flight_s - tv).max(0.0) + req.door_cycle_time_s;
    let t_xfer = 1.2; // CIBSE Guide D 1.2 s passenger transfer (board + alight = 2 * 1.2 s)

    let round_trip_time_s = 2.0 * highest_reversal_floor * tv + (probable_stops + 1.0) * ts + 2.0 * p_avg * t_xfer;
    let interval_s = round_trip_time_s / f64::from(req.cars_in_group);
    let handling_capacity_5min_pct =
        (300.0 * p_avg * f64::from(req.cars_in_group)) / (round_trip_time_s * f64::from(req.population_served)) * 100.0;

    // Traction / hydraulic drive motor power (kW)
    let cw = req.drive_type.counterweight_ratio();
    let eta = req.drive_type.mechanical_efficiency();
    let motor_power_kw = ((1.0 - cw) * req.rated_capacity_kg * GRAVITY_M_S2 * v) / (1000.0 * eta);

    // ASME A17.1 / EN 81-20 speed-dependent pit & overhead clearance minimums
    let min_pit_depth_m = (1.5 + 0.35 * v).max(1.5);
    let min_overhead_clearance_m = (3.8 + 0.30 * v).max(3.8);

    let (max_interval, min_hc5) = req.building_class.targets();
    let (max_drive_speed, max_drive_rise) = req.drive_type.max_speed_and_rise();

    let interval_compliant = interval_s <= max_interval;
    let hc5_compliant = handling_capacity_5min_pct >= min_hc5;
    let pit_overhead_compliant = req.pit_depth_m >= min_pit_depth_m && req.overhead_clearance_m >= min_overhead_clearance_m;
    let drive_envelope_compliant = v <= max_drive_speed && total_rise_m <= max_drive_rise;
    let cibse_asme_a17_compliant = interval_compliant && hc5_compliant && pit_overhead_compliant && drive_envelope_compliant;

    Ok(ElevatorBankRecord {
        id,
        name,
        drive_type: req.drive_type,
        building_class: req.building_class,
        cars_in_group: req.cars_in_group,
        served_floors: req.served_floors,
        floor_to_floor_m: round2(req.floor_to_floor_m),
        total_rise_m: round2(total_rise_m),
        rated_capacity_kg: round2(req.rated_capacity_kg),
        car_capacity_persons,
        avg_loaded_persons: round2(p_avg),
        rated_speed_m_s: round2(v),
        accel_m_s2: round2(a),
        door_cycle_time_s: round2(req.door_cycle_time_s),
        population_served: req.population_served,
        pit_depth_m: round2(req.pit_depth_m),
        min_pit_depth_m: round2(min_pit_depth_m),
        overhead_clearance_m: round2(req.overhead_clearance_m),
        min_overhead_clearance_m: round2(min_overhead_clearance_m),
        probable_stops: round2(probable_stops),
        highest_reversal_floor: round2(highest_reversal_floor),
        single_floor_flight_s: round2(single_floor_flight_s),
        round_trip_time_s: round2(round_trip_time_s),
        interval_s: round2(interval_s),
        handling_capacity_5min_pct: round2(handling_capacity_5min_pct),
        motor_power_kw: round2(motor_power_kw),
        interval_compliant,
        hc5_compliant,
        pit_overhead_compliant,
        drive_envelope_compliant,
        cibse_asme_a17_compliant,
        locked: req.locked,
    })
}

// ============================================================================
// ES #338: Escalator & Moving-Walkway Engineering (ASME A17.1 / EN 115-1)
// ============================================================================

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum EscalatorSystemType {
    CommercialEscalator,
    HeavyTransitEscalator,
    InclinedMovingWalkway,
    HorizontalMovingWalkway,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum StepPalletWidth {
    #[serde(rename = "width_600_mm")]
    W600,
    #[serde(rename = "width_800_mm")]
    W800,
    #[serde(rename = "width_1000_mm")]
    W1000,
}

impl StepPalletWidth {
    fn width_m(self) -> f64 {
        match self {
            Self::W600 => 0.60,
            Self::W800 => 0.80,
            Self::W1000 => 1.00,
        }
    }

    /// EN 115-1 Table 3 persons-per-step factor (0.40 m step pitch)
    fn capacity_factor(self) -> f64 {
        match self {
            Self::W600 => 1.0,
            Self::W800 => 1.5,
            Self::W1000 => 2.0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateEscalatorWalkwayRequest {
    pub name: String,
    pub system_type: EscalatorSystemType,
    pub step_width: StepPalletWidth,
    pub vertical_rise_m: f64,
    pub inclination_deg: f64,
    pub horizontal_run_m: f64,
    pub rated_speed_m_s: f64,
    pub headroom_clearance_m: f64,
    pub truss_dead_load_kn_m: f64,
    pub motor_efficiency: f64,
    #[serde(default)]
    pub locked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EscalatorWalkwayRecord {
    pub id: u32,
    pub name: String,
    pub system_type: EscalatorSystemType,
    pub step_width: StepPalletWidth,
    pub vertical_rise_m: f64,
    pub inclination_deg: f64,
    pub truss_span_m: f64,
    pub rated_speed_m_s: f64,
    pub theoretical_capacity_pph: f64,
    pub practical_capacity_pph: f64,
    pub live_load_kn_m: f64,
    pub total_truss_load_kn: f64,
    pub support_reaction_kn: f64,
    pub drive_power_kw: f64,
    pub headroom_clearance_m: f64,
    pub geometry_compliant: bool,
    pub speed_compliant: bool,
    pub headroom_compliant: bool,
    pub en115_asme_a17_compliant: bool,
    pub locked: bool,
}

pub fn compute_escalator_walkway(id: u32, req: &CreateEscalatorWalkwayRequest) -> Result<EscalatorWalkwayRecord, (StatusCode, String)> {
    let name = validate_name(&req.name)?;
    check_range(req.vertical_rise_m, 0.0, 30.0, "vertical_rise_m")?;
    check_range(req.inclination_deg, 0.0, 45.0, "inclination_deg")?;
    check_range(req.horizontal_run_m, 0.0, 150.0, "horizontal_run_m")?;
    check_range(req.rated_speed_m_s, 0.30, 0.90, "rated_speed_m_s")?;
    check_range(req.headroom_clearance_m, 1.80, 6.00, "headroom_clearance_m")?;
    check_range(req.truss_dead_load_kn_m, 4.0, 35.0, "truss_dead_load_kn_m")?;
    check_range(req.motor_efficiency, 0.50, 0.95, "motor_efficiency")?;

    let theta_rad = req.inclination_deg.to_radians();
    let landing_allowance_m = match req.system_type {
        EscalatorSystemType::HeavyTransitEscalator => 5.4,
        EscalatorSystemType::CommercialEscalator => 4.6,
        EscalatorSystemType::InclinedMovingWalkway => 4.2,
        EscalatorSystemType::HorizontalMovingWalkway => 3.6,
    };
    let inclined_run_m = if req.inclination_deg > 0.5 && req.vertical_rise_m > 0.0 {
        req.vertical_rise_m / theta_rad.tan()
    } else {
        req.horizontal_run_m.max(6.0)
    };
    let truss_span_m = inclined_run_m.max(req.horizontal_run_m) + landing_allowance_m;

    // EN 115-1 Table 3 theoretical & practical pedestrian throughput (persons/hr)
    let theoretical_capacity_pph = (3600.0 * req.rated_speed_m_s * req.step_width.capacity_factor()) / 0.40;
    let practical_capacity_pph = 0.75 * theoretical_capacity_pph;

    // EN 115-1 5000 N/m^2 (5.0 kN/m^2) live load on step/pallet band
    let live_load_kn_m = 5.0 * req.step_width.width_m();
    let total_truss_load_kn = (req.truss_dead_load_kn_m + live_load_kn_m) * truss_span_m;
    let support_reaction_kn = total_truss_load_kn / 2.0;

    // Drive motor power (kW): live elevation lift + step-chain rolling friction (mu = 0.04) + no-load loss (1.8 kW)
    // Along the inclined slope length L_s = H / sin(theta), L_s * sin(theta) = H and L_s * cos(theta) = inclined_run_m.
    let slope_len_m =
        if req.inclination_deg > 0.5 && req.vertical_rise_m > 0.0 { req.vertical_rise_m / theta_rad.sin() } else { inclined_run_m };
    let live_force_kn = live_load_kn_m * slope_len_m;
    let mech_kw = live_force_kn * (theta_rad.sin() + 0.04 * theta_rad.cos()) * req.rated_speed_m_s + 1.8;
    let drive_power_kw = mech_kw / req.motor_efficiency;

    // EN 115-1 / ASME A17.1 geometry & speed compliance
    let geometry_compliant = match req.system_type {
        EscalatorSystemType::CommercialEscalator | EscalatorSystemType::HeavyTransitEscalator => {
            req.vertical_rise_m >= 1.5
                && (req.inclination_deg <= 30.0
                    || (req.inclination_deg <= 35.0 && req.vertical_rise_m <= 6.0 && req.rated_speed_m_s <= 0.50))
        }
        EscalatorSystemType::InclinedMovingWalkway => req.vertical_rise_m > 0.0 && req.inclination_deg > 0.5 && req.inclination_deg <= 12.0,
        EscalatorSystemType::HorizontalMovingWalkway => req.inclination_deg <= 0.5 && req.vertical_rise_m <= 0.1,
    };
    let speed_compliant = match req.system_type {
        EscalatorSystemType::CommercialEscalator => req.rated_speed_m_s <= 0.65,
        EscalatorSystemType::HeavyTransitEscalator => req.rated_speed_m_s <= 0.75,
        EscalatorSystemType::InclinedMovingWalkway => req.rated_speed_m_s <= 0.75,
        EscalatorSystemType::HorizontalMovingWalkway => req.rated_speed_m_s <= 0.75,
    };
    let headroom_compliant = req.headroom_clearance_m >= 2.30;
    let en115_asme_a17_compliant = geometry_compliant && speed_compliant && headroom_compliant;

    Ok(EscalatorWalkwayRecord {
        id,
        name,
        system_type: req.system_type,
        step_width: req.step_width,
        vertical_rise_m: round2(req.vertical_rise_m),
        inclination_deg: round2(req.inclination_deg),
        truss_span_m: round2(truss_span_m),
        rated_speed_m_s: round2(req.rated_speed_m_s),
        theoretical_capacity_pph: round2(theoretical_capacity_pph),
        practical_capacity_pph: round2(practical_capacity_pph),
        live_load_kn_m: round2(live_load_kn_m),
        total_truss_load_kn: round2(total_truss_load_kn),
        support_reaction_kn: round2(support_reaction_kn),
        drive_power_kw: round2(drive_power_kw),
        headroom_clearance_m: round2(req.headroom_clearance_m),
        geometry_compliant,
        speed_compliant,
        headroom_compliant,
        en115_asme_a17_compliant,
        locked: req.locked,
    })
}

// ============================================================================
// FS #339: Fire-Service Access & Occupant Evacuation Hoistway (IBC §3007-3008 / NFPA 92)
// ============================================================================

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HoistwayFireClass {
    #[serde(rename = "fsae_ibc_3007")]
    FsaeIbc3007,
    #[serde(rename = "oee_ibc_3008")]
    OeeIbc3008,
    StandardPressurizedShaft,
}

impl HoistwayFireClass {
    fn min_lobby_area_m2(self) -> f64 {
        match self {
            Self::FsaeIbc3007 => 13.94, // 150 sq ft per IBC §3007.6.4
            Self::OeeIbc3008 => 20.0,   // Occupant refuge lobby per IBC §3008.6.4
            Self::StandardPressurizedShaft => 6.0,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PressurizationInjection {
    #[serde(rename = "top_injection")]
    Top,
    #[serde(rename = "bottom_injection")]
    Bottom,
    #[serde(rename = "multiple_injection")]
    Multiple,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateFireServiceHoistwayRequest {
    pub name: String,
    pub hoistway_class: HoistwayFireClass,
    pub injection_type: PressurizationInjection,
    pub shaft_height_m: f64,
    pub served_floors: u32,
    pub cars_in_hoistway: u32,
    pub design_pressure_pa: f64,
    pub installed_fan_airflow_m3_s: f64,
    pub lobby_area_m2: f64,
    pub door_width_m: f64,
    pub door_height_m: f64,
    pub door_closer_force_n: f64,
    pub shaft_fire_rating_hr: f64,
    pub standby_power_kva: f64,
    #[serde(default)]
    pub locked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FireServiceHoistwayRecord {
    pub id: u32,
    pub name: String,
    pub hoistway_class: HoistwayFireClass,
    pub injection_type: PressurizationInjection,
    pub shaft_height_m: f64,
    pub served_floors: u32,
    pub cars_in_hoistway: u32,
    pub design_pressure_pa: f64,
    pub total_leakage_area_m2: f64,
    pub required_pressurization_airflow_m3_s: f64,
    pub installed_fan_airflow_m3_s: f64,
    pub door_opening_force_n: f64,
    pub lobby_area_m2: f64,
    pub shaft_fire_rating_hr: f64,
    pub required_standby_power_kva: f64,
    pub standby_power_kva: f64,
    pub pressure_compliant: bool,
    pub airflow_compliant: bool,
    pub door_force_compliant: bool,
    pub lobby_compliant: bool,
    pub fire_rating_compliant: bool,
    pub injection_compliant: bool,
    pub standby_power_compliant: bool,
    pub ibc_nfpa92_compliant: bool,
    pub locked: bool,
}

pub fn compute_fire_service_hoistway(
    id: u32,
    req: &CreateFireServiceHoistwayRequest,
) -> Result<FireServiceHoistwayRecord, (StatusCode, String)> {
    let name = validate_name(&req.name)?;
    if req.served_floors < 2 || req.served_floors > 120 {
        return Err((StatusCode::BAD_REQUEST, "served_floors must be in 2..=120".to_string()));
    }
    if req.cars_in_hoistway == 0 || req.cars_in_hoistway > 6 {
        return Err((StatusCode::BAD_REQUEST, "cars_in_hoistway must be in 1..=6".to_string()));
    }
    check_range(req.shaft_height_m, 6.0, 400.0, "shaft_height_m")?;
    check_range(req.design_pressure_pa, 5.0, 120.0, "design_pressure_pa")?;
    check_range(req.installed_fan_airflow_m3_s, 0.5, 60.0, "installed_fan_airflow_m3_s")?;
    check_range(req.lobby_area_m2, 4.0, 200.0, "lobby_area_m2")?;
    check_range(req.door_width_m, 0.80, 1.40, "door_width_m")?;
    check_range(req.door_height_m, 1.95, 2.60, "door_height_m")?;
    check_range(req.door_closer_force_n, 15.0, 80.0, "door_closer_force_n")?;
    check_range(req.shaft_fire_rating_hr, 0.5, 4.0, "shaft_fire_rating_hr")?;
    check_range(req.standby_power_kva, 10.0, 2000.0, "standby_power_kva")?;

    // NFPA 92 hoistway leakage area: 0.045 m^2/elevator door + 0.010 m^2/floor shaft wall crack
    let total_leakage_area_m2 = f64::from(req.served_floors) * (0.045 * f64::from(req.cars_in_hoistway) + 0.010);
    // Orifice equation with 15% duct/safety allowance
    let required_pressurization_airflow_m3_s =
        ORIFICE_CD * total_leakage_area_m2 * (2.0 * req.design_pressure_pa / AIR_DENSITY_KG_M3).sqrt() * 1.15;

    // NFPA 92 §4.4.2.1.2 door-opening force at latch handle
    let door_area_m2 = req.door_width_m * req.door_height_m;
    let lever_arm_m = (req.door_width_m - DOOR_HANDLE_SETBACK_M).max(0.5);
    let door_opening_force_n = req.door_closer_force_n + (req.door_width_m * door_area_m2 * req.design_pressure_pa) / (2.0 * lever_arm_m);

    // Standby generator capacity: 45 kVA per car + 2.5 kVA per m^3/s pressurization fan airflow
    let required_standby_power_kva = f64::from(req.cars_in_hoistway) * 45.0 + req.installed_fan_airflow_m3_s * 2.5;

    let pressure_compliant = (25.0..=75.0).contains(&req.design_pressure_pa);
    let airflow_compliant = req.installed_fan_airflow_m3_s >= required_pressurization_airflow_m3_s;
    let door_force_compliant = door_opening_force_n <= MAX_DOOR_OPENING_FORCE_N;
    let lobby_compliant = req.lobby_area_m2 >= req.hoistway_class.min_lobby_area_m2();
    let fire_rating_compliant = req.shaft_fire_rating_hr >= 2.0;
    let injection_compliant = req.shaft_height_m <= 30.0 || req.injection_type == PressurizationInjection::Multiple;
    let standby_power_compliant = req.standby_power_kva >= required_standby_power_kva;
    let ibc_nfpa92_compliant = pressure_compliant
        && airflow_compliant
        && door_force_compliant
        && lobby_compliant
        && fire_rating_compliant
        && injection_compliant
        && standby_power_compliant;

    Ok(FireServiceHoistwayRecord {
        id,
        name,
        hoistway_class: req.hoistway_class,
        injection_type: req.injection_type,
        shaft_height_m: round2(req.shaft_height_m),
        served_floors: req.served_floors,
        cars_in_hoistway: req.cars_in_hoistway,
        design_pressure_pa: round2(req.design_pressure_pa),
        total_leakage_area_m2: round3(total_leakage_area_m2),
        required_pressurization_airflow_m3_s: round2(required_pressurization_airflow_m3_s),
        installed_fan_airflow_m3_s: round2(req.installed_fan_airflow_m3_s),
        door_opening_force_n: round2(door_opening_force_n),
        lobby_area_m2: round2(req.lobby_area_m2),
        shaft_fire_rating_hr: round2(req.shaft_fire_rating_hr),
        required_standby_power_kva: round2(required_standby_power_kva),
        standby_power_kva: round2(req.standby_power_kva),
        pressure_compliant,
        airflow_compliant,
        door_force_compliant,
        lobby_compliant,
        fire_rating_compliant,
        injection_compliant,
        standby_power_compliant,
        ibc_nfpa92_compliant,
        locked: req.locked,
    })
}

// ============================================================================
// Inner CRUD (Canonical lock order: history.write() -> catalog.write())
// ============================================================================

pub fn list_elevator_banks_inner(state: &StudioState) -> Vec<ElevatorBankRecord> {
    state.catalog.read().unwrap_or_else(|e| e.into_inner()).elevator_banks.clone()
}

pub fn create_elevator_bank_inner(
    state: &StudioState,
    role: Role,
    req: CreateElevatorBankRequest,
) -> Result<ElevatorBankRecord, (StatusCode, String)> {
    require_editor(role)?;
    let mut record = compute_elevator_bank(0, &req)?;
    let mut hist = state.history.write().unwrap_or_else(|e| e.into_inner());
    let mut cat = state.catalog.write().unwrap_or_else(|e| e.into_inner());
    if cat.elevator_banks.len() >= MAX_RECORDS {
        return Err((StatusCode::BAD_REQUEST, format!("elevator_banks cap ({MAX_RECORDS}) reached")));
    }
    record.id = next_id(&cat.elevator_banks, |r| r.id)?;
    let before = cat.elevator_banks.clone();
    cat.elevator_banks.push(record.clone());
    let after = cat.elevator_banks.clone();
    hist.push_undo(StudioCommand::ElevatorBanksChanged { before, after });
    Ok(record)
}

pub fn delete_elevator_bank_inner(state: &StudioState, role: Role, id: u32) -> Result<ElevatorBankRecord, (StatusCode, String)> {
    require_editor(role)?;
    if id == 0 {
        return Err((StatusCode::BAD_REQUEST, "id must be >= 1".to_string()));
    }
    let mut hist = state.history.write().unwrap_or_else(|e| e.into_inner());
    let mut cat = state.catalog.write().unwrap_or_else(|e| e.into_inner());
    let idx = cat
        .elevator_banks
        .iter()
        .position(|r| r.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("elevator bank {id} not found")))?;
    if cat.elevator_banks[idx].locked {
        return Err((StatusCode::CONFLICT, format!("elevator bank {id} is locked")));
    }
    let before = cat.elevator_banks.clone();
    let removed = cat.elevator_banks.remove(idx);
    let after = cat.elevator_banks.clone();
    hist.push_undo(StudioCommand::ElevatorBanksChanged { before, after });
    Ok(removed)
}

pub fn list_escalator_walkways_inner(state: &StudioState) -> Vec<EscalatorWalkwayRecord> {
    state.catalog.read().unwrap_or_else(|e| e.into_inner()).escalator_walkways.clone()
}

pub fn create_escalator_walkway_inner(
    state: &StudioState,
    role: Role,
    req: CreateEscalatorWalkwayRequest,
) -> Result<EscalatorWalkwayRecord, (StatusCode, String)> {
    require_editor(role)?;
    let mut record = compute_escalator_walkway(0, &req)?;
    let mut hist = state.history.write().unwrap_or_else(|e| e.into_inner());
    let mut cat = state.catalog.write().unwrap_or_else(|e| e.into_inner());
    if cat.escalator_walkways.len() >= MAX_RECORDS {
        return Err((StatusCode::BAD_REQUEST, format!("escalator_walkways cap ({MAX_RECORDS}) reached")));
    }
    record.id = next_id(&cat.escalator_walkways, |r| r.id)?;
    let before = cat.escalator_walkways.clone();
    cat.escalator_walkways.push(record.clone());
    let after = cat.escalator_walkways.clone();
    hist.push_undo(StudioCommand::EscalatorWalkwaysChanged { before, after });
    Ok(record)
}

pub fn delete_escalator_walkway_inner(state: &StudioState, role: Role, id: u32) -> Result<EscalatorWalkwayRecord, (StatusCode, String)> {
    require_editor(role)?;
    if id == 0 {
        return Err((StatusCode::BAD_REQUEST, "id must be >= 1".to_string()));
    }
    let mut hist = state.history.write().unwrap_or_else(|e| e.into_inner());
    let mut cat = state.catalog.write().unwrap_or_else(|e| e.into_inner());
    let idx = cat
        .escalator_walkways
        .iter()
        .position(|r| r.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("escalator walkway {id} not found")))?;
    if cat.escalator_walkways[idx].locked {
        return Err((StatusCode::CONFLICT, format!("escalator walkway {id} is locked")));
    }
    let before = cat.escalator_walkways.clone();
    let removed = cat.escalator_walkways.remove(idx);
    let after = cat.escalator_walkways.clone();
    hist.push_undo(StudioCommand::EscalatorWalkwaysChanged { before, after });
    Ok(removed)
}

pub fn list_fire_service_hoistways_inner(state: &StudioState) -> Vec<FireServiceHoistwayRecord> {
    state.catalog.read().unwrap_or_else(|e| e.into_inner()).fire_service_hoistways.clone()
}

pub fn create_fire_service_hoistway_inner(
    state: &StudioState,
    role: Role,
    req: CreateFireServiceHoistwayRequest,
) -> Result<FireServiceHoistwayRecord, (StatusCode, String)> {
    require_editor(role)?;
    let mut record = compute_fire_service_hoistway(0, &req)?;
    let mut hist = state.history.write().unwrap_or_else(|e| e.into_inner());
    let mut cat = state.catalog.write().unwrap_or_else(|e| e.into_inner());
    if cat.fire_service_hoistways.len() >= MAX_RECORDS {
        return Err((StatusCode::BAD_REQUEST, format!("fire_service_hoistways cap ({MAX_RECORDS}) reached")));
    }
    record.id = next_id(&cat.fire_service_hoistways, |r| r.id)?;
    let before = cat.fire_service_hoistways.clone();
    cat.fire_service_hoistways.push(record.clone());
    let after = cat.fire_service_hoistways.clone();
    hist.push_undo(StudioCommand::FireServiceHoistwaysChanged { before, after });
    Ok(record)
}

pub fn delete_fire_service_hoistway_inner(
    state: &StudioState,
    role: Role,
    id: u32,
) -> Result<FireServiceHoistwayRecord, (StatusCode, String)> {
    require_editor(role)?;
    if id == 0 {
        return Err((StatusCode::BAD_REQUEST, "id must be >= 1".to_string()));
    }
    let mut hist = state.history.write().unwrap_or_else(|e| e.into_inner());
    let mut cat = state.catalog.write().unwrap_or_else(|e| e.into_inner());
    let idx = cat
        .fire_service_hoistways
        .iter()
        .position(|r| r.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("fire service hoistway {id} not found")))?;
    if cat.fire_service_hoistways[idx].locked {
        return Err((StatusCode::CONFLICT, format!("fire service hoistway {id} is locked")));
    }
    let before = cat.fire_service_hoistways.clone();
    let removed = cat.fire_service_hoistways.remove(idx);
    let after = cat.fire_service_hoistways.clone();
    hist.push_undo(StudioCommand::FireServiceHoistwaysChanged { before, after });
    Ok(removed)
}

// ============================================================================
// REST Handlers
// ============================================================================

pub async fn api_list_elevator_banks(State(state): State<StudioState>, headers: HeaderMap) -> (StatusCode, Json<Value>) {
    if let Err((st, msg)) = require_studio_role(&state, &headers, Role::Viewer) {
        return err_resp(st, msg);
    }
    (StatusCode::OK, Json(json!(list_elevator_banks_inner(&state))))
}

pub async fn api_create_elevator_bank(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateElevatorBankRequest>,
) -> (StatusCode, Json<Value>) {
    let (_principal, role) = match require_studio_role_with_member_role(&state, &headers, Role::Editor) {
        Ok(v) => v,
        Err((st, msg)) => return err_resp(st, msg),
    };
    match create_elevator_bank_inner(&state, role, req) {
        Ok(rec) => (StatusCode::CREATED, Json(json!(rec))),
        Err((st, msg)) => err_resp(st, msg),
    }
}

pub async fn api_delete_elevator_bank(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> (StatusCode, Json<Value>) {
    let (_principal, role) = match require_studio_role_with_member_role(&state, &headers, Role::Editor) {
        Ok(v) => v,
        Err((st, msg)) => return err_resp(st, msg),
    };
    match delete_elevator_bank_inner(&state, role, id) {
        Ok(removed) => (StatusCode::OK, Json(json!({ "deleted": removed }))),
        Err((st, msg)) => err_resp(st, msg),
    }
}

pub async fn api_list_escalator_walkways(State(state): State<StudioState>, headers: HeaderMap) -> (StatusCode, Json<Value>) {
    if let Err((st, msg)) = require_studio_role(&state, &headers, Role::Viewer) {
        return err_resp(st, msg);
    }
    (StatusCode::OK, Json(json!(list_escalator_walkways_inner(&state))))
}

pub async fn api_create_escalator_walkway(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateEscalatorWalkwayRequest>,
) -> (StatusCode, Json<Value>) {
    let (_principal, role) = match require_studio_role_with_member_role(&state, &headers, Role::Editor) {
        Ok(v) => v,
        Err((st, msg)) => return err_resp(st, msg),
    };
    match create_escalator_walkway_inner(&state, role, req) {
        Ok(rec) => (StatusCode::CREATED, Json(json!(rec))),
        Err((st, msg)) => err_resp(st, msg),
    }
}

pub async fn api_delete_escalator_walkway(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> (StatusCode, Json<Value>) {
    let (_principal, role) = match require_studio_role_with_member_role(&state, &headers, Role::Editor) {
        Ok(v) => v,
        Err((st, msg)) => return err_resp(st, msg),
    };
    match delete_escalator_walkway_inner(&state, role, id) {
        Ok(removed) => (StatusCode::OK, Json(json!({ "deleted": removed }))),
        Err((st, msg)) => err_resp(st, msg),
    }
}

pub async fn api_list_fire_service_hoistways(State(state): State<StudioState>, headers: HeaderMap) -> (StatusCode, Json<Value>) {
    if let Err((st, msg)) = require_studio_role(&state, &headers, Role::Viewer) {
        return err_resp(st, msg);
    }
    (StatusCode::OK, Json(json!(list_fire_service_hoistways_inner(&state))))
}

pub async fn api_create_fire_service_hoistway(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateFireServiceHoistwayRequest>,
) -> (StatusCode, Json<Value>) {
    let (_principal, role) = match require_studio_role_with_member_role(&state, &headers, Role::Editor) {
        Ok(v) => v,
        Err((st, msg)) => return err_resp(st, msg),
    };
    match create_fire_service_hoistway_inner(&state, role, req) {
        Ok(rec) => (StatusCode::CREATED, Json(json!(rec))),
        Err((st, msg)) => err_resp(st, msg),
    }
}

pub async fn api_delete_fire_service_hoistway(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> (StatusCode, Json<Value>) {
    let (_principal, role) = match require_studio_role_with_member_role(&state, &headers, Role::Editor) {
        Ok(v) => v,
        Err((st, msg)) => return err_resp(st, msg),
    };
    match delete_fire_service_hoistway_inner(&state, role, id) {
        Ok(removed) => (StatusCode::OK, Json(json!({ "deleted": removed }))),
        Err((st, msg)) => err_resp(st, msg),
    }
}

// ============================================================================
// MCP Tool Dispatchers (EL #337, ES #338, FS #339)
// ============================================================================

pub fn mcp_manage_elevator_bank(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let mut obj = args.as_object().cloned().ok_or_else(|| (StatusCode::BAD_REQUEST, "arguments must be an object".to_string()))?;
    let action = obj
        .remove("action")
        .and_then(|v| v.as_str().map(str::to_string))
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "missing action (list|create|delete)".to_string()))?;
    match action.as_str() {
        "list" => {
            if !obj.is_empty() {
                return Err((StatusCode::BAD_REQUEST, "list action does not accept extra fields".to_string()));
            }
            Ok(json!({ "items": list_elevator_banks_inner(state) }))
        }
        "create" => {
            let req: CreateElevatorBankRequest = serde_json::from_value(Value::Object(obj))
                .map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid create payload: {e}")))?;
            let rec = create_elevator_bank_inner(state, role, req)?;
            Ok(json!(rec))
        }
        "delete" => {
            let id = parse_mcp_id(&Value::Object(obj))?;
            let removed = delete_elevator_bank_inner(state, role, id)?;
            Ok(json!({ "deleted": removed }))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{other}' (expected list|create|delete)"))),
    }
}

pub fn mcp_manage_escalator_walkway(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let mut obj = args.as_object().cloned().ok_or_else(|| (StatusCode::BAD_REQUEST, "arguments must be an object".to_string()))?;
    let action = obj
        .remove("action")
        .and_then(|v| v.as_str().map(str::to_string))
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "missing action (list|create|delete)".to_string()))?;
    match action.as_str() {
        "list" => {
            if !obj.is_empty() {
                return Err((StatusCode::BAD_REQUEST, "list action does not accept extra fields".to_string()));
            }
            Ok(json!({ "items": list_escalator_walkways_inner(state) }))
        }
        "create" => {
            let req: CreateEscalatorWalkwayRequest = serde_json::from_value(Value::Object(obj))
                .map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid create payload: {e}")))?;
            let rec = create_escalator_walkway_inner(state, role, req)?;
            Ok(json!(rec))
        }
        "delete" => {
            let id = parse_mcp_id(&Value::Object(obj))?;
            let removed = delete_escalator_walkway_inner(state, role, id)?;
            Ok(json!({ "deleted": removed }))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{other}' (expected list|create|delete)"))),
    }
}

pub fn mcp_manage_fire_service_hoistway(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let mut obj = args.as_object().cloned().ok_or_else(|| (StatusCode::BAD_REQUEST, "arguments must be an object".to_string()))?;
    let action = obj
        .remove("action")
        .and_then(|v| v.as_str().map(str::to_string))
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "missing action (list|create|delete)".to_string()))?;
    match action.as_str() {
        "list" => {
            if !obj.is_empty() {
                return Err((StatusCode::BAD_REQUEST, "list action does not accept extra fields".to_string()));
            }
            Ok(json!({ "items": list_fire_service_hoistways_inner(state) }))
        }
        "create" => {
            let req: CreateFireServiceHoistwayRequest = serde_json::from_value(Value::Object(obj))
                .map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid create payload: {e}")))?;
            let rec = create_fire_service_hoistway_inner(state, role, req)?;
            Ok(json!(rec))
        }
        "delete" => {
            let id = parse_mcp_id(&Value::Object(obj))?;
            let removed = delete_fire_service_hoistway_inner(state, role, id)?;
            Ok(json!({ "deleted": removed }))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{other}' (expected list|create|delete)"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phase112_unit_nan_inf_sweep_barney_en115_and_nfpa92_boundaries() {
        let base_el = CreateElevatorBankRequest {
            name: "EL-Unit".to_string(),
            drive_type: ElevatorDriveType::GearlessTraction,
            building_class: BuildingTrafficClass::CommercialOfficePrestige,
            cars_in_group: 6,
            served_floors: 16,
            floor_to_floor_m: 4.0,
            rated_capacity_kg: 1600.0,
            rated_speed_m_s: 4.0,
            accel_m_s2: 1.2,
            door_cycle_time_s: 5.5,
            population_served: 1000,
            pit_depth_m: 3.2,
            overhead_clearance_m: 5.6,
            locked: false,
        };
        let rec = compute_elevator_bank(1, &base_el).unwrap();
        assert!(rec.cibse_asme_a17_compliant);
        assert!(rec.probable_stops > 8.0 && rec.probable_stops < 15.0);
        assert!(rec.highest_reversal_floor > 12.0 && rec.highest_reversal_floor <= 15.0);

        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let mut r = base_el.clone();
            r.rated_speed_m_s = bad;
            assert!(compute_elevator_bank(1, &r).is_err());
            let mut r = base_el.clone();
            r.accel_m_s2 = bad;
            assert!(compute_elevator_bank(1, &r).is_err());
            let mut r = base_el.clone();
            r.floor_to_floor_m = bad;
            assert!(compute_elevator_bank(1, &r).is_err());
        }

        // EN 115-1 35 deg allowed at rise=6.0 m & speed=0.50 m/s, rejected at rise=6.1 m
        let mut es_35 = CreateEscalatorWalkwayRequest {
            name: "ES-35-Boundary".to_string(),
            system_type: EscalatorSystemType::CommercialEscalator,
            step_width: StepPalletWidth::W1000,
            vertical_rise_m: 6.0,
            inclination_deg: 35.0,
            horizontal_run_m: 0.0,
            rated_speed_m_s: 0.50,
            headroom_clearance_m: 2.30,
            truss_dead_load_kn_m: 14.0,
            motor_efficiency: 0.82,
            locked: false,
        };
        let es_rec = compute_escalator_walkway(1, &es_35).unwrap();
        assert!(es_rec.en115_asme_a17_compliant);
        // Exact inclined lift power: (5.0*6.0*0.50 + 0.04*5.0*(6.0/tan(35°))*0.50 + 1.8) / 0.82 ≈ 21.53 kW
        assert!(es_rec.drive_power_kw > 21.0 && es_rec.drive_power_kw < 22.0, "got {}", es_rec.drive_power_kw);
        es_35.vertical_rise_m = 6.1;
        assert!(!compute_escalator_walkway(1, &es_35).unwrap().en115_asme_a17_compliant);

        for bad in [f64::NAN, f64::INFINITY] {
            let mut r = es_35.clone();
            r.motor_efficiency = bad;
            assert!(compute_escalator_walkway(1, &r).is_err());
        }

        // NFPA 92 FSAE lobby 13.94 m^2 boundary & NaN sweep
        let mut fs = CreateFireServiceHoistwayRequest {
            name: "FS-Boundary".to_string(),
            hoistway_class: HoistwayFireClass::FsaeIbc3007,
            injection_type: PressurizationInjection::Multiple,
            shaft_height_m: 60.0,
            served_floors: 15,
            cars_in_hoistway: 2,
            design_pressure_pa: 35.0,
            installed_fan_airflow_m3_s: 10.0,
            lobby_area_m2: 13.94,
            door_width_m: 0.915,
            door_height_m: 2.134,
            door_closer_force_n: 35.0,
            shaft_fire_rating_hr: 2.0,
            standby_power_kva: 150.0,
            locked: false,
        };
        assert!(compute_fire_service_hoistway(1, &fs).unwrap().ibc_nfpa92_compliant);
        fs.lobby_area_m2 = 13.93;
        assert!(!compute_fire_service_hoistway(1, &fs).unwrap().ibc_nfpa92_compliant);

        for bad in [f64::NAN, f64::INFINITY] {
            let mut r = fs.clone();
            r.design_pressure_pa = bad;
            assert!(compute_fire_service_hoistway(1, &r).is_err());
        }
    }
}
