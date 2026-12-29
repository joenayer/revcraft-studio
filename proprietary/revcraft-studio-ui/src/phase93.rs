//! Phase 93: Maritime, Ports, Coastal & Offshore Infrastructure Suite (279 -> 282 MCP tools).
//! - BW #280 (`revcraft_manage_breakwater_revetment`): USACE CEM Hudson armor unit sizing, Iribarren surf similarity, EurOtop run-up & overtopping.
//! - QW #281 (`revcraft_manage_quay_wall_berth`): PIANC WG 33 / BS 6349 berthing energy, Barrass squat & UKC, OCIMF wind mooring & bollard utilization.
//! - DD #282 (`revcraft_manage_drydock_graving_pump`): UFC 4-213-10 graving drydock dewatering volume/time/pump power, keel-block bearing & hydrostatic uplift safety factor.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use revcraft_cloud_workshare::Role;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{StudioCommand, StudioState, require_studio_role};

const MAX_PHASE93_ITEMS: usize = 512;
const GRAVITY_M_S2: f64 = 9.80665;
const AIR_DENSITY_KG_M3: f64 = 1.225;
const OCIMF_BEAM_WIND_DRAG_CDW: f64 = 1.1;

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

fn validate_text(field: &str, raw: &str, max_chars: usize) -> Result<String, (StatusCode, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().count() > max_chars {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must be 1..={max_chars} chars")));
    }
    if trimmed.chars().any(|c| c.is_control()) {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must not contain control characters")));
    }
    Ok(trimmed.to_string())
}

fn check_finite_range(field: &str, value: f64, min: f64, max: f64) -> Result<f64, (StatusCode, String)> {
    if !value.is_finite() || value < min || value > max {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must be finite and within [{min}, {max}]")));
    }
    Ok(value)
}

fn lock_err(name: &str) -> (StatusCode, String) {
    (StatusCode::INTERNAL_SERVER_ERROR, format!("{name} lock poisoned"))
}

fn role_rank(role: Role) -> u8 {
    match role {
        Role::Viewer => 0,
        Role::Reviewer => 1,
        Role::Editor => 2,
        Role::Admin => 3,
    }
}

fn check_mcp_role(role: Role, min_role: Role, action: &str) -> Result<(), (StatusCode, String)> {
    if role_rank(role) < role_rank(min_role) {
        return Err((StatusCode::FORBIDDEN, format!("role {:?} requires {:?} for {action}", role, min_role)));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// 1. BW #280: Breakwater & Coastal Revetment Armor Sizing (USACE CEM / EurOtop)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BreakwaterRevetmentRecord {
    pub id: u32,
    pub name: String,
    pub category: String,
    pub sig_wave_height_m: f64,
    pub peak_wave_period_s: f64,
    pub water_depth_m: f64,
    pub armor_density_kg_m3: f64,
    pub seawater_density_kg_m3: f64,
    pub slope_cot_alpha: f64,
    pub kd_stability_coeff: f64,
    pub crest_freeboard_m: f64,
    pub armor_layers: u32,
    pub layer_coeff_k_delta: f64,
    pub design_unit_mass_t: f64,
    pub roughness_gamma_f: f64,
    pub deep_wavelength_m: f64,
    pub iribarren_number: f64,
    pub rel_buoyant_density: f64,
    pub req_hudson_mass_t: f64,
    pub nominal_dia_dn50_m: f64,
    pub armor_thickness_m: f64,
    pub wave_runup_ru2_m: f64,
    pub overtopping_q_l_s_m: f64,
    pub compliant: bool,
    pub locked: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateBreakwaterRevetmentRequest {
    pub name: String,
    pub category: String,
    pub sig_wave_height_m: f64,
    pub peak_wave_period_s: f64,
    pub water_depth_m: f64,
    pub armor_density_kg_m3: f64,
    pub seawater_density_kg_m3: f64,
    pub slope_cot_alpha: f64,
    pub kd_stability_coeff: f64,
    pub crest_freeboard_m: f64,
    pub armor_layers: u32,
    pub layer_coeff_k_delta: f64,
    pub design_unit_mass_t: f64,
    pub roughness_gamma_f: f64,
    #[serde(default)]
    pub locked: bool,
}

fn bw_category_max_overtopping(category: &str) -> Result<f64, (StatusCode, String)> {
    // Allowable mean overtopping discharge q (L/s/m) per EurOtop Manual (2018)
    match category {
        "rubble_mound_rock" => Ok(10.0),
        "dolos_armor_unit" => Ok(10.0),
        "accropode_single_layer" => Ok(10.0),
        "tetrapod_armor" => Ok(10.0),
        "caisson_vertical_wall" => Ok(5.0),
        "coastal_revetment_riprap" => Ok(2.0),
        _ => Err((StatusCode::BAD_REQUEST, format!("unsupported breakwater category '{category}'"))),
    }
}

fn build_breakwater_item(id: u32, req: &CreateBreakwaterRevetmentRequest) -> Result<BreakwaterRevetmentRecord, (StatusCode, String)> {
    let name = validate_text("name", &req.name, 120)?;
    let max_q = bw_category_max_overtopping(req.category.as_str())?;

    let hs = check_finite_range("sig_wave_height_m", req.sig_wave_height_m, 0.3, 18.0)?;
    let tp = check_finite_range("peak_wave_period_s", req.peak_wave_period_s, 3.0, 25.0)?;
    let depth = check_finite_range("water_depth_m", req.water_depth_m, 1.5, 60.0)?;
    let rho_r = check_finite_range("armor_density_kg_m3", req.armor_density_kg_m3, 2200.0, 3200.0)?;
    let rho_w = check_finite_range("seawater_density_kg_m3", req.seawater_density_kg_m3, 1000.0, 1040.0)?;
    let cot_alpha = check_finite_range("slope_cot_alpha", req.slope_cot_alpha, 1.0, 6.0)?;
    let kd = check_finite_range("kd_stability_coeff", req.kd_stability_coeff, 1.5, 35.0)?;
    let rc = check_finite_range("crest_freeboard_m", req.crest_freeboard_m, 0.5, 25.0)?;
    if !(1..=3).contains(&req.armor_layers) {
        return Err((StatusCode::BAD_REQUEST, "armor_layers must be within 1..=3".into()));
    }
    let k_delta = check_finite_range("layer_coeff_k_delta", req.layer_coeff_k_delta, 0.8, 1.4)?;
    let design_mass_t = check_finite_range("design_unit_mass_t", req.design_unit_mass_t, 0.05, 120.0)?;
    let gamma_f = check_finite_range("roughness_gamma_f", req.roughness_gamma_f, 0.35, 1.0)?;

    // Deep-water wavelength L0 = g * Tp^2 / (2*pi)
    // McCowan depth-limited breaking wave index: Hs <= 0.78 * d
    if hs > 0.78 * depth {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("sig_wave_height_m ({hs:.2} m) exceeds depth-limited breaking height 0.78 * water_depth_m ({:.2} m)", 0.78 * depth),
        ));
    }
    let l0 = (GRAVITY_M_S2 * tp * tp) / (2.0 * std::f64::consts::PI);
    let xi_m = (1.0 / cot_alpha) / (hs / l0).sqrt();
    let delta = (rho_r - rho_w) / rho_w;
    let is_caisson = req.category == "caisson_vertical_wall";

    // USACE CEM Hudson Formula for sloped armor layers; monolithic vertical caissons rely on
    // Goda sliding/overturning stability rather than sloped Hudson armor mass.
    let req_hudson_mass_t = if is_caisson { 0.0 } else { (rho_r * hs.powi(3)) / (kd * delta.powi(3) * cot_alpha) / 1000.0 };
    let dn50 = ((design_mass_t * 1000.0) / rho_r).cbrt();
    let armor_thickness = (req.armor_layers as f64) * k_delta * dn50;

    // EurOtop (2018) Design & Assessment (+1 sigma) 2% wave run-up Ru2% & mean overtopping q (L/s/m):
    // - Vertical caisson (EurOtop Ch. 7, Eq. 7.2 non-impulsive design/assessment):
    //   q / sqrt(g * Hs^3) = 0.054 * exp(-(2.12 * Rc / Hs)^1.3); standing-wave Ru2% = 1.95 * Hs
    // - Sloped armored structures (EurOtop Ch. 5/6 design/assessment +1 sigma):
    //   Ru2%/Hs = min(1.75 * gamma_f * xi_m, 1.07 * gamma_f * (4.0 - 1.5 / sqrt(xi_m)))
    //   q / sqrt(g * Hs^3) = 0.1035 * exp(-(1.35 * Rc / (Hs * gamma_f))^1.3)
    let (ru2_m, q_l_s_m) = if is_caisson {
        let ru2 = 1.95 * hs;
        let q = 1000.0 * (GRAVITY_M_S2 * hs.powi(3)).sqrt() * 0.054 * (-((2.12 * rc) / hs).powf(1.3)).exp();
        (ru2, q)
    } else {
        let ru2_breaking = 1.75 * gamma_f * xi_m;
        let ru2_nonbreaking = 1.07 * gamma_f * (4.0 - 1.5 / xi_m.sqrt()).max(0.5);
        let ru2 = hs * ru2_breaking.min(ru2_nonbreaking).max(0.5);
        let q = 1000.0 * (GRAVITY_M_S2 * hs.powi(3)).sqrt() * 0.1035 * (-((1.35 * rc) / (hs * gamma_f)).powf(1.3)).exp();
        (ru2, q)
    };

    let armor_ok = is_caisson || design_mass_t >= req_hudson_mass_t;
    let compliant = armor_ok && rc >= ru2_m * 0.85 && q_l_s_m <= max_q;

    Ok(BreakwaterRevetmentRecord {
        id,
        name,
        category: req.category.clone(),
        sig_wave_height_m: hs,
        peak_wave_period_s: tp,
        water_depth_m: depth,
        armor_density_kg_m3: rho_r,
        seawater_density_kg_m3: rho_w,
        slope_cot_alpha: cot_alpha,
        kd_stability_coeff: kd,
        crest_freeboard_m: rc,
        armor_layers: req.armor_layers,
        layer_coeff_k_delta: k_delta,
        design_unit_mass_t: design_mass_t,
        roughness_gamma_f: gamma_f,
        deep_wavelength_m: round2(l0),
        iribarren_number: round3(xi_m),
        rel_buoyant_density: round3(delta),
        req_hudson_mass_t: round3(req_hudson_mass_t),
        nominal_dia_dn50_m: round3(dn50),
        armor_thickness_m: round2(armor_thickness),
        wave_runup_ru2_m: round2(ru2_m),
        overtopping_q_l_s_m: round3(q_l_s_m),
        compliant,
        locked: req.locked,
    })
}

pub(crate) async fn api_list_breakwaters(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let cat = state.catalog.read().map_err(|_| lock_err("catalog"))?;
    Ok(Json(json!({ "items": cat.breakwater_revetments })))
}

pub(crate) async fn api_create_breakwater(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateBreakwaterRevetmentRequest>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let mut item = build_breakwater_item(0, &req)?;
    let mut hist = state.history.write().map_err(|_| lock_err("history"))?;
    let mut cat = state.catalog.write().map_err(|_| lock_err("catalog"))?;
    if cat.breakwater_revetments.len() >= MAX_PHASE93_ITEMS {
        return Err((StatusCode::BAD_REQUEST, format!("breakwater cap ({MAX_PHASE93_ITEMS}) reached")));
    }
    let next_id = cat
        .breakwater_revetments
        .iter()
        .map(|x| x.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "breakwater id overflow".to_string()))?;
    item.id = next_id;
    let before = cat.breakwater_revetments.clone();
    cat.breakwater_revetments.push(item.clone());
    let after = cat.breakwater_revetments.clone();
    hist.push_undo(StudioCommand::BreakwaterRevetmentsReplaced { before, after });
    Ok((StatusCode::CREATED, Json(json!({ "item": item }))))
}

pub(crate) async fn api_delete_breakwater(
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
        .breakwater_revetments
        .iter()
        .position(|x| x.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("breakwater {id} not found")))?;
    if cat.breakwater_revetments[pos].locked {
        return Err((StatusCode::CONFLICT, format!("breakwater {id} is locked")));
    }
    let before = cat.breakwater_revetments.clone();
    let removed = cat.breakwater_revetments.remove(pos);
    let after = cat.breakwater_revetments.clone();
    hist.push_undo(StudioCommand::BreakwaterRevetmentsReplaced { before, after });
    Ok(Json(json!({ "deleted": removed })))
}

// ---------------------------------------------------------------------------
// 2. QW #281: Quay Wall, Fender Energy & Mooring Bollard Berth (PIANC WG 33 / OCIMF)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuayWallBerthRecord {
    pub id: u32,
    pub name: String,
    pub category: String,
    pub vessel_displacement_t: f64,
    pub berthing_velocity_m_s: f64,
    pub eccentricity_ce: f64,
    pub virtual_mass_cm: f64,
    pub softness_cs: f64,
    pub berth_config_cc: f64,
    pub abnormal_factor_cab: f64,
    pub fender_rated_energy_kj: f64,
    pub chart_depth_m: f64,
    pub vessel_draft_m: f64,
    pub block_coeff_cb: f64,
    pub approach_speed_knots: f64,
    pub wind_lateral_area_m2: f64,
    pub design_wind_m_s: f64,
    pub bollard_swl_kn: f64,
    pub active_mooring_lines: u32,
    pub normal_berthing_energy_kj: f64,
    pub abnormal_berthing_energy_kj: f64,
    pub fender_utilization_pct: f64,
    pub barrass_squat_m: f64,
    pub under_keel_clearance_m: f64,
    pub min_ukc_m: f64,
    pub wind_mooring_load_kn: f64,
    pub load_per_bollard_kn: f64,
    pub bollard_utilization_pct: f64,
    pub compliant: bool,
    pub locked: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateQuayWallBerthRequest {
    pub name: String,
    pub category: String,
    pub vessel_displacement_t: f64,
    pub berthing_velocity_m_s: f64,
    pub eccentricity_ce: f64,
    pub virtual_mass_cm: f64,
    pub softness_cs: f64,
    pub berth_config_cc: f64,
    pub abnormal_factor_cab: f64,
    pub fender_rated_energy_kj: f64,
    pub chart_depth_m: f64,
    pub vessel_draft_m: f64,
    pub block_coeff_cb: f64,
    pub approach_speed_knots: f64,
    pub wind_lateral_area_m2: f64,
    pub design_wind_m_s: f64,
    pub bollard_swl_kn: f64,
    pub active_mooring_lines: u32,
    #[serde(default)]
    pub locked: bool,
}

fn qw_category_min_ukc_ratio(category: &str) -> Result<f64, (StatusCode, String)> {
    // Minimum UKC as fraction of vessel draft per PIANC MarCom WG 121
    match category {
        "container_post_panamax" => Ok(0.15),
        "bulk_carrier_capesize" => Ok(0.15),
        "lng_cryogenic_jetty" => Ok(0.20),
        "cruise_passenger_terminal" => Ok(0.15),
        "ro_ro_ferry_berth" => Ok(0.10),
        "general_cargo_wharf" => Ok(0.10),
        _ => Err((StatusCode::BAD_REQUEST, format!("unsupported quay wall category '{category}'"))),
    }
}

fn build_quay_wall_item(id: u32, req: &CreateQuayWallBerthRequest) -> Result<QuayWallBerthRecord, (StatusCode, String)> {
    let name = validate_text("name", &req.name, 120)?;
    let ukc_ratio = qw_category_min_ukc_ratio(req.category.as_str())?;

    let disp_t = check_finite_range("vessel_displacement_t", req.vessel_displacement_t, 500.0, 400_000.0)?;
    let vb = check_finite_range("berthing_velocity_m_s", req.berthing_velocity_m_s, 0.03, 0.50)?;
    let ce = check_finite_range("eccentricity_ce", req.eccentricity_ce, 0.40, 1.00)?;
    let cm = check_finite_range("virtual_mass_cm", req.virtual_mass_cm, 1.20, 2.20)?;
    let cs = check_finite_range("softness_cs", req.softness_cs, 0.90, 1.00)?;
    let cc = check_finite_range("berth_config_cc", req.berth_config_cc, 0.80, 1.00)?;
    let cab = check_finite_range("abnormal_factor_cab", req.abnormal_factor_cab, 1.25, 2.00)?;
    let fender_kj = check_finite_range("fender_rated_energy_kj", req.fender_rated_energy_kj, 50.0, 15_000.0)?;
    let chart_depth = check_finite_range("chart_depth_m", req.chart_depth_m, 4.0, 30.0)?;
    let draft = check_finite_range("vessel_draft_m", req.vessel_draft_m, 2.0, 24.0)?;
    if draft >= chart_depth {
        return Err((StatusCode::BAD_REQUEST, "vessel_draft_m must be strictly less than chart_depth_m".into()));
    }
    let cb = check_finite_range("block_coeff_cb", req.block_coeff_cb, 0.50, 0.90)?;
    let vk = check_finite_range("approach_speed_knots", req.approach_speed_knots, 0.5, 12.0)?;
    let area_lat = check_finite_range("wind_lateral_area_m2", req.wind_lateral_area_m2, 100.0, 20_000.0)?;
    let vw = check_finite_range("design_wind_m_s", req.design_wind_m_s, 5.0, 55.0)?;
    let bollard_swl = check_finite_range("bollard_swl_kn", req.bollard_swl_kn, 100.0, 4_000.0)?;
    if !(2..=24).contains(&req.active_mooring_lines) {
        return Err((StatusCode::BAD_REQUEST, "active_mooring_lines must be within 2..=24".into()));
    }

    // PIANC WG 33 kinetic berthing energy: 1 tonne * (m/s)^2 = 1 kJ exact
    let e_normal = 0.5 * disp_t * vb * vb * ce * cm * cs * cc;
    let e_abnormal = cab * e_normal;
    let fender_util = (e_abnormal / fender_kj) * 100.0;

    // Barrass simplified open-water squat formula (m) & UKC
    let squat = (cb * vk * vk) / 100.0;
    let ukc = chart_depth - draft - squat;
    let min_ukc = draft * ukc_ratio;

    // OCIMF beam wind mooring load; half of active mooring lines share lateral resistance
    let wind_kn = 0.5 * AIR_DENSITY_KG_M3 * OCIMF_BEAM_WIND_DRAG_CDW * area_lat * vw * vw / 1000.0;
    let effective_lines = ((req.active_mooring_lines as f64) / 2.0).max(1.0);
    let load_per_bollard = wind_kn / effective_lines;
    let bollard_util = (load_per_bollard / bollard_swl) * 100.0;

    let compliant = fender_util <= 100.0 && ukc >= min_ukc && bollard_util <= 85.0;

    Ok(QuayWallBerthRecord {
        id,
        name,
        category: req.category.clone(),
        vessel_displacement_t: disp_t,
        berthing_velocity_m_s: vb,
        eccentricity_ce: ce,
        virtual_mass_cm: cm,
        softness_cs: cs,
        berth_config_cc: cc,
        abnormal_factor_cab: cab,
        fender_rated_energy_kj: fender_kj,
        chart_depth_m: chart_depth,
        vessel_draft_m: draft,
        block_coeff_cb: cb,
        approach_speed_knots: vk,
        wind_lateral_area_m2: area_lat,
        design_wind_m_s: vw,
        bollard_swl_kn: bollard_swl,
        active_mooring_lines: req.active_mooring_lines,
        normal_berthing_energy_kj: round2(e_normal),
        abnormal_berthing_energy_kj: round2(e_abnormal),
        fender_utilization_pct: round2(fender_util),
        barrass_squat_m: round3(squat),
        under_keel_clearance_m: round2(ukc),
        min_ukc_m: round2(min_ukc),
        wind_mooring_load_kn: round2(wind_kn),
        load_per_bollard_kn: round2(load_per_bollard),
        bollard_utilization_pct: round2(bollard_util),
        compliant,
        locked: req.locked,
    })
}

pub(crate) async fn api_list_quay_walls(State(state): State<StudioState>, headers: HeaderMap) -> Result<Json<Value>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let cat = state.catalog.read().map_err(|_| lock_err("catalog"))?;
    Ok(Json(json!({ "items": cat.quay_wall_berths })))
}

pub(crate) async fn api_create_quay_wall(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateQuayWallBerthRequest>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let mut item = build_quay_wall_item(0, &req)?;
    let mut hist = state.history.write().map_err(|_| lock_err("history"))?;
    let mut cat = state.catalog.write().map_err(|_| lock_err("catalog"))?;
    if cat.quay_wall_berths.len() >= MAX_PHASE93_ITEMS {
        return Err((StatusCode::BAD_REQUEST, format!("quay wall cap ({MAX_PHASE93_ITEMS}) reached")));
    }
    let next_id = cat
        .quay_wall_berths
        .iter()
        .map(|x| x.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "quay wall id overflow".to_string()))?;
    item.id = next_id;
    let before = cat.quay_wall_berths.clone();
    cat.quay_wall_berths.push(item.clone());
    let after = cat.quay_wall_berths.clone();
    hist.push_undo(StudioCommand::QuayWallBerthsReplaced { before, after });
    Ok((StatusCode::CREATED, Json(json!({ "item": item }))))
}

pub(crate) async fn api_delete_quay_wall(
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
    let pos =
        cat.quay_wall_berths.iter().position(|x| x.id == id).ok_or_else(|| (StatusCode::NOT_FOUND, format!("quay wall {id} not found")))?;
    if cat.quay_wall_berths[pos].locked {
        return Err((StatusCode::CONFLICT, format!("quay wall {id} is locked")));
    }
    let before = cat.quay_wall_berths.clone();
    let removed = cat.quay_wall_berths.remove(pos);
    let after = cat.quay_wall_berths.clone();
    hist.push_undo(StudioCommand::QuayWallBerthsReplaced { before, after });
    Ok(Json(json!({ "deleted": removed })))
}

// ---------------------------------------------------------------------------
// 3. DD #282: Graving Drydock Dewatering, Keel-Block & Uplift (UFC 4-213-10)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DrydockGravingPumpRecord {
    pub id: u32,
    pub name: String,
    pub category: String,
    pub basin_length_m: f64,
    pub basin_width_m: f64,
    pub water_depth_over_sill_m: f64,
    pub vessel_displacement_t: f64,
    pub seawater_density_kg_m3: f64,
    pub pump_flow_m3_h: f64,
    pub pump_tdh_m: f64,
    pub pump_efficiency: f64,
    pub keel_block_count: u32,
    pub keel_block_area_m2: f64,
    pub floor_slab_thickness_m: f64,
    pub concrete_density_kg_m3: f64,
    pub anchor_uplift_capacity_kn: f64,
    pub max_dewater_time_h: f64,
    pub gross_basin_volume_m3: f64,
    pub displaced_hull_volume_m3: f64,
    pub net_dewater_volume_m3: f64,
    pub dewater_time_h: f64,
    pub pump_shaft_power_kw: f64,
    pub keel_block_stress_kpa: f64,
    pub hydrostatic_uplift_kn: f64,
    pub slab_dead_weight_kn: f64,
    pub uplift_safety_factor: f64,
    pub compliant: bool,
    pub locked: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateDrydockGravingPumpRequest {
    pub name: String,
    pub category: String,
    pub basin_length_m: f64,
    pub basin_width_m: f64,
    pub water_depth_over_sill_m: f64,
    pub vessel_displacement_t: f64,
    pub seawater_density_kg_m3: f64,
    pub pump_flow_m3_h: f64,
    pub pump_tdh_m: f64,
    pub pump_efficiency: f64,
    pub keel_block_count: u32,
    pub keel_block_area_m2: f64,
    pub floor_slab_thickness_m: f64,
    pub concrete_density_kg_m3: f64,
    pub anchor_uplift_capacity_kn: f64,
    pub max_dewater_time_h: f64,
    #[serde(default)]
    pub locked: bool,
}

fn dd_category_limits(category: &str) -> Result<(f64, f64), (StatusCode, String)> {
    // Returns (max_keel_block_kpa, min_uplift_safety_factor) per UFC 4-213-10 / BS 6349-3
    match category {
        "graving_drydock_concrete" => Ok((2500.0, 1.25)),
        "floating_drydock_steel" => Ok((2500.0, 1.15)),
        "synchrolift_shiplift" => Ok((2200.0, 1.15)),
        "slipway_marine_railway" => Ok((2000.0, 1.15)),
        "submersible_barge_dock" => Ok((2200.0, 1.15)),
        "naval_repair_basin" => Ok((2500.0, 1.30)),
        _ => Err((StatusCode::BAD_REQUEST, format!("unsupported drydock category '{category}'"))),
    }
}

fn build_drydock_item(id: u32, req: &CreateDrydockGravingPumpRequest) -> Result<DrydockGravingPumpRecord, (StatusCode, String)> {
    let name = validate_text("name", &req.name, 120)?;
    let (max_kb_kpa, min_uplift_fs) = dd_category_limits(req.category.as_str())?;

    let len = check_finite_range("basin_length_m", req.basin_length_m, 30.0, 500.0)?;
    let wid = check_finite_range("basin_width_m", req.basin_width_m, 10.0, 100.0)?;
    let depth = check_finite_range("water_depth_over_sill_m", req.water_depth_over_sill_m, 3.0, 22.0)?;
    let disp_t = check_finite_range("vessel_displacement_t", req.vessel_displacement_t, 500.0, 400_000.0)?;
    let rho_w = check_finite_range("seawater_density_kg_m3", req.seawater_density_kg_m3, 1000.0, 1040.0)?;
    let q_pump = check_finite_range("pump_flow_m3_h", req.pump_flow_m3_h, 500.0, 120_000.0)?;
    let tdh = check_finite_range("pump_tdh_m", req.pump_tdh_m, 4.0, 35.0)?;
    let eta = check_finite_range("pump_efficiency", req.pump_efficiency, 0.50, 0.92)?;
    if !(10..=1000).contains(&req.keel_block_count) {
        return Err((StatusCode::BAD_REQUEST, "keel_block_count must be within 10..=1000".into()));
    }
    let kb_area = check_finite_range("keel_block_area_m2", req.keel_block_area_m2, 0.25, 6.0)?;
    let slab_t = check_finite_range("floor_slab_thickness_m", req.floor_slab_thickness_m, 0.5, 8.0)?;
    let rho_c = check_finite_range("concrete_density_kg_m3", req.concrete_density_kg_m3, 2200.0, 2600.0)?;
    let anchor_kn = check_finite_range("anchor_uplift_capacity_kn", req.anchor_uplift_capacity_kn, 0.0, 5_000_000.0)?;
    let max_t_h = check_finite_range("max_dewater_time_h", req.max_dewater_time_h, 1.0, 24.0)?;

    let v_gross = len * wid * depth;
    let v_hull = (disp_t * 1000.0) / rho_w;
    if v_hull >= v_gross {
        return Err((StatusCode::BAD_REQUEST, "displaced vessel hull volume must be strictly less than gross basin volume".into()));
    }
    let v_net = v_gross - v_hull;
    let dewater_h = v_net / q_pump;
    let shaft_kw = (rho_w * GRAVITY_M_S2 * (q_pump / 3600.0) * tdh) / (1000.0 * eta);
    let kb_stress_kpa = (disp_t * GRAVITY_M_S2) / ((req.keel_block_count as f64) * kb_area);

    let floor_area = len * wid;
    let uplift_kn = (rho_w * GRAVITY_M_S2 * (depth + slab_t) * floor_area) / 1000.0;
    let slab_wt_kn = (rho_c * GRAVITY_M_S2 * slab_t * floor_area) / 1000.0;
    let uplift_fs = (slab_wt_kn + anchor_kn) / uplift_kn;

    let compliant = dewater_h <= max_t_h && kb_stress_kpa <= max_kb_kpa && uplift_fs >= min_uplift_fs;

    Ok(DrydockGravingPumpRecord {
        id,
        name,
        category: req.category.clone(),
        basin_length_m: len,
        basin_width_m: wid,
        water_depth_over_sill_m: depth,
        vessel_displacement_t: disp_t,
        seawater_density_kg_m3: rho_w,
        pump_flow_m3_h: q_pump,
        pump_tdh_m: tdh,
        pump_efficiency: eta,
        keel_block_count: req.keel_block_count,
        keel_block_area_m2: kb_area,
        floor_slab_thickness_m: slab_t,
        concrete_density_kg_m3: rho_c,
        anchor_uplift_capacity_kn: anchor_kn,
        max_dewater_time_h: max_t_h,
        gross_basin_volume_m3: round2(v_gross),
        displaced_hull_volume_m3: round2(v_hull),
        net_dewater_volume_m3: round2(v_net),
        dewater_time_h: round2(dewater_h),
        pump_shaft_power_kw: round2(shaft_kw),
        keel_block_stress_kpa: round2(kb_stress_kpa),
        hydrostatic_uplift_kn: round2(uplift_kn),
        slab_dead_weight_kn: round2(slab_wt_kn),
        uplift_safety_factor: round3(uplift_fs),
        compliant,
        locked: req.locked,
    })
}

pub(crate) async fn api_list_drydocks(State(state): State<StudioState>, headers: HeaderMap) -> Result<Json<Value>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let cat = state.catalog.read().map_err(|_| lock_err("catalog"))?;
    Ok(Json(json!({ "items": cat.drydock_graving_pumps })))
}

pub(crate) async fn api_create_drydock(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateDrydockGravingPumpRequest>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let mut item = build_drydock_item(0, &req)?;
    let mut hist = state.history.write().map_err(|_| lock_err("history"))?;
    let mut cat = state.catalog.write().map_err(|_| lock_err("catalog"))?;
    if cat.drydock_graving_pumps.len() >= MAX_PHASE93_ITEMS {
        return Err((StatusCode::BAD_REQUEST, format!("drydock cap ({MAX_PHASE93_ITEMS}) reached")));
    }
    let next_id = cat
        .drydock_graving_pumps
        .iter()
        .map(|x| x.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "drydock id overflow".to_string()))?;
    item.id = next_id;
    let before = cat.drydock_graving_pumps.clone();
    cat.drydock_graving_pumps.push(item.clone());
    let after = cat.drydock_graving_pumps.clone();
    hist.push_undo(StudioCommand::DrydockGravingPumpsReplaced { before, after });
    Ok((StatusCode::CREATED, Json(json!({ "item": item }))))
}

pub(crate) async fn api_delete_drydock(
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
        .drydock_graving_pumps
        .iter()
        .position(|x| x.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("drydock {id} not found")))?;
    if cat.drydock_graving_pumps[pos].locked {
        return Err((StatusCode::CONFLICT, format!("drydock {id} is locked")));
    }
    let before = cat.drydock_graving_pumps.clone();
    let removed = cat.drydock_graving_pumps.remove(pos);
    let after = cat.drydock_graving_pumps.clone();
    hist.push_undo(StudioCommand::DrydockGravingPumpsReplaced { before, after });
    Ok(Json(json!({ "deleted": removed })))
}

// ---------------------------------------------------------------------------
// MCP 2025-03-26 Dispatchers (Tools #280, #281, #282)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct McpListArgs {
    action: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct McpDeleteArgs {
    action: String,
    id: u32,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct McpCreateBreakwaterArgs {
    action: String,
    #[serde(flatten)]
    req: CreateBreakwaterRevetmentRequest,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct McpCreateQuayWallArgs {
    action: String,
    #[serde(flatten)]
    req: CreateQuayWallBerthRequest,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct McpCreateDrydockArgs {
    action: String,
    #[serde(flatten)]
    req: CreateDrydockGravingPumpRequest,
}

pub(crate) fn mcp_manage_breakwater_revetment(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let action = args.get("action").and_then(|v| v.as_str()).unwrap_or("");
    match action {
        "list" => {
            check_mcp_role(role, Role::Viewer, "list breakwaters")?;
            let parsed: McpListArgs =
                serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid list args: {e}")))?;
            let _ = parsed.action.as_str();
            let cat = state.catalog.read().map_err(|_| lock_err("catalog"))?;
            Ok(json!({ "items": cat.breakwater_revetments }))
        }
        "create" => {
            check_mcp_role(role, Role::Editor, "create breakwater")?;
            let parsed: McpCreateBreakwaterArgs =
                serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid create args: {e}")))?;
            let _ = parsed.action.as_str();
            let mut item = build_breakwater_item(0, &parsed.req)?;
            let mut hist = state.history.write().map_err(|_| lock_err("history"))?;
            let mut cat = state.catalog.write().map_err(|_| lock_err("catalog"))?;
            if cat.breakwater_revetments.len() >= MAX_PHASE93_ITEMS {
                return Err((StatusCode::BAD_REQUEST, format!("breakwater cap ({MAX_PHASE93_ITEMS}) reached")));
            }
            let next_id = cat
                .breakwater_revetments
                .iter()
                .map(|x| x.id)
                .max()
                .unwrap_or(0)
                .checked_add(1)
                .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "breakwater id overflow".to_string()))?;
            item.id = next_id;
            let before = cat.breakwater_revetments.clone();
            cat.breakwater_revetments.push(item.clone());
            let after = cat.breakwater_revetments.clone();
            hist.push_undo(StudioCommand::BreakwaterRevetmentsReplaced { before, after });
            Ok(json!({ "item": item }))
        }
        "delete" => {
            check_mcp_role(role, Role::Editor, "delete breakwater")?;
            let parsed: McpDeleteArgs =
                serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid delete args: {e}")))?;
            let _ = parsed.action.as_str();
            if parsed.id == 0 {
                return Err((StatusCode::BAD_REQUEST, "id must be >= 1".to_string()));
            }
            let mut hist = state.history.write().map_err(|_| lock_err("history"))?;
            let mut cat = state.catalog.write().map_err(|_| lock_err("catalog"))?;
            let pos = cat
                .breakwater_revetments
                .iter()
                .position(|x| x.id == parsed.id)
                .ok_or_else(|| (StatusCode::NOT_FOUND, format!("breakwater {} not found", parsed.id)))?;
            if cat.breakwater_revetments[pos].locked {
                return Err((StatusCode::CONFLICT, format!("breakwater {} is locked", parsed.id)));
            }
            let before = cat.breakwater_revetments.clone();
            let removed = cat.breakwater_revetments.remove(pos);
            let after = cat.breakwater_revetments.clone();
            hist.push_undo(StudioCommand::BreakwaterRevetmentsReplaced { before, after });
            Ok(json!({ "deleted": removed }))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{other}' (expected list|create|delete)"))),
    }
}

pub(crate) fn mcp_manage_quay_wall_berth(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let action = args.get("action").and_then(|v| v.as_str()).unwrap_or("");
    match action {
        "list" => {
            check_mcp_role(role, Role::Viewer, "list quay walls")?;
            let parsed: McpListArgs =
                serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid list args: {e}")))?;
            let _ = parsed.action.as_str();
            let cat = state.catalog.read().map_err(|_| lock_err("catalog"))?;
            Ok(json!({ "items": cat.quay_wall_berths }))
        }
        "create" => {
            check_mcp_role(role, Role::Editor, "create quay wall")?;
            let parsed: McpCreateQuayWallArgs =
                serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid create args: {e}")))?;
            let _ = parsed.action.as_str();
            let mut item = build_quay_wall_item(0, &parsed.req)?;
            let mut hist = state.history.write().map_err(|_| lock_err("history"))?;
            let mut cat = state.catalog.write().map_err(|_| lock_err("catalog"))?;
            if cat.quay_wall_berths.len() >= MAX_PHASE93_ITEMS {
                return Err((StatusCode::BAD_REQUEST, format!("quay wall cap ({MAX_PHASE93_ITEMS}) reached")));
            }
            let next_id = cat
                .quay_wall_berths
                .iter()
                .map(|x| x.id)
                .max()
                .unwrap_or(0)
                .checked_add(1)
                .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "quay wall id overflow".to_string()))?;
            item.id = next_id;
            let before = cat.quay_wall_berths.clone();
            cat.quay_wall_berths.push(item.clone());
            let after = cat.quay_wall_berths.clone();
            hist.push_undo(StudioCommand::QuayWallBerthsReplaced { before, after });
            Ok(json!({ "item": item }))
        }
        "delete" => {
            check_mcp_role(role, Role::Editor, "delete quay wall")?;
            let parsed: McpDeleteArgs =
                serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid delete args: {e}")))?;
            if parsed.id == 0 {
                return Err((StatusCode::BAD_REQUEST, "id must be >= 1".to_string()));
            }
            let mut hist = state.history.write().map_err(|_| lock_err("history"))?;
            let mut cat = state.catalog.write().map_err(|_| lock_err("catalog"))?;
            let pos = cat
                .quay_wall_berths
                .iter()
                .position(|x| x.id == parsed.id)
                .ok_or_else(|| (StatusCode::NOT_FOUND, format!("quay wall {} not found", parsed.id)))?;
            if cat.quay_wall_berths[pos].locked {
                return Err((StatusCode::CONFLICT, format!("quay wall {} is locked", parsed.id)));
            }
            let before = cat.quay_wall_berths.clone();
            let removed = cat.quay_wall_berths.remove(pos);
            let after = cat.quay_wall_berths.clone();
            hist.push_undo(StudioCommand::QuayWallBerthsReplaced { before, after });
            Ok(json!({ "deleted": removed }))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{other}' (expected list|create|delete)"))),
    }
}

pub(crate) fn mcp_manage_drydock_graving_pump(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let action = args.get("action").and_then(|v| v.as_str()).unwrap_or("");
    match action {
        "list" => {
            check_mcp_role(role, Role::Viewer, "list drydocks")?;
            let parsed: McpListArgs =
                serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid list args: {e}")))?;
            let _ = parsed.action.as_str();
            let cat = state.catalog.read().map_err(|_| lock_err("catalog"))?;
            Ok(json!({ "items": cat.drydock_graving_pumps }))
        }
        "create" => {
            check_mcp_role(role, Role::Editor, "create drydock")?;
            let parsed: McpCreateDrydockArgs =
                serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid create args: {e}")))?;
            let _ = parsed.action.as_str();
            let mut item = build_drydock_item(0, &parsed.req)?;
            let mut hist = state.history.write().map_err(|_| lock_err("history"))?;
            let mut cat = state.catalog.write().map_err(|_| lock_err("catalog"))?;
            if cat.drydock_graving_pumps.len() >= MAX_PHASE93_ITEMS {
                return Err((StatusCode::BAD_REQUEST, format!("drydock cap ({MAX_PHASE93_ITEMS}) reached")));
            }
            let next_id = cat
                .drydock_graving_pumps
                .iter()
                .map(|x| x.id)
                .max()
                .unwrap_or(0)
                .checked_add(1)
                .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "drydock id overflow".to_string()))?;
            item.id = next_id;
            let before = cat.drydock_graving_pumps.clone();
            cat.drydock_graving_pumps.push(item.clone());
            let after = cat.drydock_graving_pumps.clone();
            hist.push_undo(StudioCommand::DrydockGravingPumpsReplaced { before, after });
            Ok(json!({ "item": item }))
        }
        "delete" => {
            check_mcp_role(role, Role::Editor, "delete drydock")?;
            let parsed: McpDeleteArgs =
                serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid delete args: {e}")))?;
            if parsed.id == 0 {
                return Err((StatusCode::BAD_REQUEST, "id must be >= 1".to_string()));
            }
            let mut hist = state.history.write().map_err(|_| lock_err("history"))?;
            let mut cat = state.catalog.write().map_err(|_| lock_err("catalog"))?;
            let pos = cat
                .drydock_graving_pumps
                .iter()
                .position(|x| x.id == parsed.id)
                .ok_or_else(|| (StatusCode::NOT_FOUND, format!("drydock {} not found", parsed.id)))?;
            if cat.drydock_graving_pumps[pos].locked {
                return Err((StatusCode::CONFLICT, format!("drydock {} is locked", parsed.id)));
            }
            let before = cat.drydock_graving_pumps.clone();
            let removed = cat.drydock_graving_pumps.remove(pos);
            let after = cat.drydock_graving_pumps.clone();
            hist.push_undo(StudioCommand::DrydockGravingPumpsReplaced { before, after });
            Ok(json!({ "deleted": removed }))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{other}' (expected list|create|delete)"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phase93_helpers_rbac_and_maritime_edge_cases() {
        let ok_unicode = "é".repeat(120);
        assert!(validate_text("name", &ok_unicode, 120).is_ok());
        assert!(validate_text("name", &"é".repeat(121), 120).is_err());
        assert!(validate_text("name", "  \t ", 120).is_err());
        assert!(validate_text("name", "a\x07b", 120).is_err());

        assert!(check_finite_range("x", f64::NAN, 0.0, 10.0).is_err());
        assert!(check_finite_range("x", f64::INFINITY, 0.0, 10.0).is_err());
        assert!(check_finite_range("x", 5.0, 0.0, 10.0).is_ok());

        assert!(check_mcp_role(Role::Viewer, Role::Viewer, "op").is_ok());
        assert!(check_mcp_role(Role::Viewer, Role::Reviewer, "op").is_err());
        assert!(check_mcp_role(Role::Reviewer, Role::Editor, "op").is_err());
        assert!(check_mcp_role(Role::Editor, Role::Editor, "op").is_ok());
        assert!(check_mcp_role(Role::Admin, Role::Admin, "op").is_ok());

        assert_eq!(MAX_PHASE93_ITEMS, 512);
        assert!(u32::MAX.checked_add(1).is_none());
    }

    #[test]
    fn phase93_eurotop_design_plus_1sigma_and_caisson_ch7_unit_physics() {
        let sloped = build_breakwater_item(
            1,
            &CreateBreakwaterRevetmentRequest {
                name: "BW-Sloped".into(),
                category: "rubble_mound_rock".into(),
                sig_wave_height_m: 4.0,
                peak_wave_period_s: 10.0,
                water_depth_m: 12.0,
                armor_density_kg_m3: 2650.0,
                seawater_density_kg_m3: 1025.0,
                slope_cot_alpha: 2.0,
                kd_stability_coeff: 4.0,
                crest_freeboard_m: 7.0,
                armor_layers: 2,
                layer_coeff_k_delta: 1.15,
                design_unit_mass_t: 10.0,
                roughness_gamma_f: 0.55,
                locked: false,
            },
        )
        .expect("sloped bw");
        assert!(sloped.compliant);
        assert!((sloped.wave_runup_ru2_m - 7.42).abs() < 0.05);
        assert!((sloped.overtopping_q_l_s_m - 3.366).abs() < 0.05);

        let caisson = build_breakwater_item(
            2,
            &CreateBreakwaterRevetmentRequest {
                name: "BW-Caisson".into(),
                category: "caisson_vertical_wall".into(),
                sig_wave_height_m: 4.0,
                peak_wave_period_s: 10.0,
                water_depth_m: 12.0,
                armor_density_kg_m3: 2650.0,
                seawater_density_kg_m3: 1025.0,
                slope_cot_alpha: 1.0,
                kd_stability_coeff: 4.0,
                crest_freeboard_m: 7.5,
                armor_layers: 1,
                layer_coeff_k_delta: 1.0,
                design_unit_mass_t: 1.0, // Hudson does not fail vertical caisson
                roughness_gamma_f: 1.0,
                locked: false,
            },
        )
        .expect("caisson bw");
        assert_eq!(caisson.req_hudson_mass_t, 0.0);
        assert!((caisson.wave_runup_ru2_m - 7.80).abs() < 0.05);
        assert!((caisson.overtopping_q_l_s_m - 3.32).abs() < 0.1);
        assert!(caisson.compliant);

        // Depth-limited breaking wave rejection (Hs > 0.78 * d)
        let broken = build_breakwater_item(
            3,
            &CreateBreakwaterRevetmentRequest {
                name: "BW-Broken".into(),
                category: "rubble_mound_rock".into(),
                sig_wave_height_m: 10.0,
                peak_wave_period_s: 10.0,
                water_depth_m: 10.0,
                armor_density_kg_m3: 2650.0,
                seawater_density_kg_m3: 1025.0,
                slope_cot_alpha: 2.0,
                kd_stability_coeff: 4.0,
                crest_freeboard_m: 15.0,
                armor_layers: 2,
                layer_coeff_k_delta: 1.15,
                design_unit_mass_t: 100.0,
                roughness_gamma_f: 0.55,
                locked: false,
            },
        );
        assert!(broken.is_err());
    }
}
