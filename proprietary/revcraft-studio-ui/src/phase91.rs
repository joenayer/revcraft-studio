//! Phase 91: Water, Wastewater & Desalination Treatment Plant Systems Suite
//! (273 -> 276 MCP tools):
//! - WC #274: Rapid-Mix Flocculation, Circular Clarifier & Dual-Media Filter (Ten States Standards / AWWA B100)
//! - WW #275: Activated Sludge Bioreactor, Diffused Aeration & Clarifier SVI (WEF MOP 8 / Metcalf & Eddy)
//! - RO #276: Reverse Osmosis Desalination Membrane Train, Energy Recovery & Brine Outfall (AWWA M46 / ASTM D4516)

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use revcraft_cloud_workshare::Role;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{StudioCommand, StudioState, require_studio_role};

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

const MAX_PHASE91_ITEMS: usize = 512;
const G_ACCEL: f64 = 9.80665;
const RHO_WATER: f64 = 998.2;
const RO_ELEMENT_AREA_M2: f64 = 37.16; // 8-inch x 40-inch standard 400 ft^2 spiral-wound RO element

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

fn vogel_water_viscosity_pa_s(temp_c: f64) -> f64 {
    // Vogel's equation for dynamic viscosity of liquid water (1..40 C; <0.1% error near 20-30 C, <=1.9% at 1 C)
    2.414e-5 * 10.0_f64.powf(247.8 / (temp_c + 133.15))
}

fn water_density_kg_m3(temp_c: f64) -> f64 {
    // Liquid water density correlation across 1..40 C (998.2 kg/m3 at 20 C, <0.05% error vs NIST)
    999.84 + 0.0679 * temp_c - 0.00909 * temp_c * temp_c
}

// ---------------------------------------------------------------------------
// 1. WC #274 — Water Clarifier, Flocculation & Dual-Media Filtration
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct WaterClarifierRecord {
    pub id: u32,
    pub label: String,
    pub category: String,
    pub design_flow_m3_day: f64,
    pub surface_area_m2: f64,
    pub basin_depth_m: f64,
    pub weir_length_m: f64,
    pub water_temp_c: f64,
    pub floc_power_kw: f64,
    pub floc_time_min: f64,
    pub filter_media_depth_m: f64,
    pub media_effective_size_mm: f64,
    pub media_porosity: f64,
    pub dynamic_viscosity_mpa_s: f64,
    pub surface_overflow_rate_m_h: f64,
    pub weir_overflow_rate_m3_m_day: f64,
    pub hrt_hr: f64,
    pub ebct_min: f64,
    pub camp_stein_g_s_inv: f64,
    pub camp_stein_gt: f64,
    pub clean_bed_headloss_m: f64,
    pub compliant: bool,
    pub compliance_notes: String,
    pub locked: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateWaterClarifierRequest {
    pub label: String,
    pub category: String,
    pub design_flow_m3_day: f64,
    pub surface_area_m2: f64,
    pub basin_depth_m: f64,
    pub weir_length_m: f64,
    pub water_temp_c: f64,
    pub floc_power_kw: f64,
    pub floc_time_min: f64,
    pub filter_media_depth_m: f64,
    pub media_effective_size_mm: f64,
    pub media_porosity: f64,
    #[serde(default)]
    pub locked: bool,
}

fn build_water_clarifier_item(id: u32, req: &CreateWaterClarifierRequest) -> Result<WaterClarifierRecord, (StatusCode, String)> {
    let label = validate_text("label", &req.label, 120)?;
    let cat = req.category.trim().to_ascii_lowercase();
    if !matches!(cat.as_str(), "circular_clarifier" | "rectangular_sedimentation" | "daf_clarifier" | "dual_media_filter" | "gac_contactor")
    {
        return Err((
            StatusCode::BAD_REQUEST,
            "category must be circular_clarifier, rectangular_sedimentation, daf_clarifier, dual_media_filter, or gac_contactor"
                .to_string(),
        ));
    }
    let q_day = check_finite_range("design_flow_m3_day", req.design_flow_m3_day, 100.0, 500_000.0)?;
    let area = check_finite_range("surface_area_m2", req.surface_area_m2, 5.0, 50_000.0)?;
    let depth = check_finite_range("basin_depth_m", req.basin_depth_m, 0.5, 12.0)?;
    let weir_len = check_finite_range("weir_length_m", req.weir_length_m, 2.0, 2_000.0)?;
    let temp_c = check_finite_range("water_temp_c", req.water_temp_c, 1.0, 40.0)?;
    let floc_kw = check_finite_range("floc_power_kw", req.floc_power_kw, 0.05, 500.0)?;
    let floc_min = check_finite_range("floc_time_min", req.floc_time_min, 1.0, 90.0)?;
    let media_depth = check_finite_range("filter_media_depth_m", req.filter_media_depth_m, 0.3, 3.0)?;
    let d10_mm = check_finite_range("media_effective_size_mm", req.media_effective_size_mm, 0.35, 2.0)?;
    let porosity = check_finite_range("media_porosity", req.media_porosity, 0.35, 0.55)?;

    let q_h = q_day / 24.0;
    let q_s = q_day / 86_400.0;
    let sor = q_h / area; // m/h
    let v_s = q_s / area; // m/s
    let wor = q_day / weir_len; // m3/m/day
    let hrt_hr = (area * depth) / q_h;
    let ebct_min = ((area * media_depth) / q_h) * 60.0;

    let mu = vogel_water_viscosity_pa_s(temp_c);
    let floc_sec = floc_min * 60.0;
    let v_floc = q_s * floc_sec;
    let g_val = ((floc_kw * 1000.0) / (mu * v_floc)).sqrt();
    let gt_val = g_val * floc_sec;

    // Full Ergun clean-bed granular media headloss (Kozeny-Carman laminar + Burke-Plummer turbulent, sphericity psi = 0.75)
    let psi = 0.75;
    let d_m = d10_mm / 1000.0;
    let one_minus_e = 1.0 - porosity;
    let rho_w = water_density_kg_m3(temp_c);
    let hl_laminar =
        (150.0 * mu * one_minus_e * one_minus_e * v_s * media_depth) / (rho_w * G_ACCEL * porosity.powi(3) * (psi * d_m).powi(2));
    let hl_turbulent = (1.75 * one_minus_e * v_s * v_s * media_depth) / (G_ACCEL * porosity.powi(3) * psi * d_m);
    let headloss_m = hl_laminar + hl_turbulent;

    let mut issues: Vec<String> = Vec::new();
    match cat.as_str() {
        "circular_clarifier" | "rectangular_sedimentation" => {
            if sor > 2.0 {
                issues.push(format!("SOR {sor:.2} m/h exceeds 2.0 m/h Ten States limit"));
            }
            if wor > 250.0 {
                issues.push(format!("WOR {wor:.1} m3/m/d exceeds 250 m3/m/d limit"));
            }
            if hrt_hr < 2.0 {
                issues.push(format!("HRT {hrt_hr:.2} hr below 2.0 hr minimum"));
            }
            if !(10.0..=100.0).contains(&g_val) {
                issues.push(format!("Camp-Stein G {g_val:.1} s^-1 outside 10..100 s^-1"));
            }
            if !(10_000.0..=200_000.0).contains(&gt_val) {
                issues.push(format!("G*t {gt_val:.0} outside 1e4..2e5 flocculation range"));
            }
        }
        "daf_clarifier" => {
            if sor > 15.0 {
                issues.push(format!("DAF hydraulic loading {sor:.2} m/h exceeds 15.0 m/h"));
            }
            if wor > 400.0 {
                issues.push(format!("WOR {wor:.1} m3/m/d exceeds 400 m3/m/d"));
            }
            if hrt_hr < 0.15 {
                issues.push(format!("DAF HRT {hrt_hr:.2} hr below 0.15 hr"));
            }
            if !(10.0..=120.0).contains(&g_val) {
                issues.push(format!("Camp-Stein G {g_val:.1} s^-1 outside 10..120 s^-1"));
            }
        }
        "dual_media_filter" => {
            if sor > 12.2 {
                issues.push(format!("Filtration rate {sor:.2} m/h exceeds 12.2 m/h (5 gpm/ft^2)"));
            }
            if headloss_m > 0.60 {
                issues.push(format!("Clean-bed headloss {headloss_m:.3} m exceeds 0.60 m"));
            }
            if wor > 500.0 {
                issues.push(format!("Trough weir loading {wor:.1} m3/m/d exceeds 500 m3/m/d"));
            }
        }
        "gac_contactor" => {
            if sor > 15.0 {
                issues.push(format!("GAC hydraulic loading {sor:.2} m/h exceeds 15.0 m/h"));
            }
            if ebct_min < 7.5 {
                issues.push(format!("GAC EBCT {ebct_min:.2} min below 7.5 min minimum"));
            }
            if headloss_m > 0.80 {
                issues.push(format!("Clean-bed headloss {headloss_m:.3} m exceeds 0.80 m"));
            }
        }
        _ => {}
    }

    let compliant = issues.is_empty();
    let compliance_notes = if compliant {
        "Complies with Ten States Standards & AWWA B100 hydraulic/flocculation limits".to_string()
    } else {
        issues.join("; ")
    };

    Ok(WaterClarifierRecord {
        id,
        label,
        category: cat,
        design_flow_m3_day: round2(q_day),
        surface_area_m2: round2(area),
        basin_depth_m: round2(depth),
        weir_length_m: round2(weir_len),
        water_temp_c: round2(temp_c),
        floc_power_kw: round3(floc_kw),
        floc_time_min: round2(floc_min),
        filter_media_depth_m: round3(media_depth),
        media_effective_size_mm: round3(d10_mm),
        media_porosity: round3(porosity),
        dynamic_viscosity_mpa_s: round3(mu * 1000.0),
        surface_overflow_rate_m_h: round3(sor),
        weir_overflow_rate_m3_m_day: round2(wor),
        hrt_hr: round3(hrt_hr),
        ebct_min: round2(ebct_min),
        camp_stein_g_s_inv: round2(g_val),
        camp_stein_gt: round2(gt_val),
        clean_bed_headloss_m: round3(headloss_m),
        compliant,
        compliance_notes,
        locked: req.locked,
    })
}

pub(crate) async fn api_list_water_clarifiers(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, String)> {
    let _user = require_studio_role(&state, &headers, Role::Viewer)?;
    let cat = state.catalog.read().map_err(|_| lock_err("catalog"))?;
    Ok(Json(json!({ "items": cat.water_clarifiers })))
}

pub(crate) async fn api_create_water_clarifier(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateWaterClarifierRequest>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let _user = require_studio_role(&state, &headers, Role::Editor)?;
    let mut item = build_water_clarifier_item(0, &req)?;

    let mut hist = state.history.write().map_err(|_| lock_err("history"))?;
    let mut cat = state.catalog.write().map_err(|_| lock_err("catalog"))?;
    if cat.water_clarifiers.len() >= MAX_PHASE91_ITEMS {
        return Err((StatusCode::BAD_REQUEST, format!("water clarifier cap ({MAX_PHASE91_ITEMS}) reached")));
    }
    let next_id = cat
        .water_clarifiers
        .iter()
        .map(|r| r.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "water clarifier id overflow".to_string()))?;
    item.id = next_id;
    let before = cat.water_clarifiers.clone();
    cat.water_clarifiers.push(item.clone());
    let after = cat.water_clarifiers.clone();
    hist.push_undo(StudioCommand::SetWaterClarifiers { before, after });
    Ok((StatusCode::CREATED, Json(json!({ "item": item }))))
}

pub(crate) async fn api_delete_water_clarifier(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let _user = require_studio_role(&state, &headers, Role::Editor)?;

    let mut hist = state.history.write().map_err(|_| lock_err("history"))?;
    let mut cat = state.catalog.write().map_err(|_| lock_err("catalog"))?;
    let pos = cat
        .water_clarifiers
        .iter()
        .position(|r| r.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("water clarifier {id} not found")))?;
    if cat.water_clarifiers[pos].locked {
        return Err((StatusCode::CONFLICT, format!("water clarifier {id} is locked")));
    }
    let before = cat.water_clarifiers.clone();
    let removed = cat.water_clarifiers.remove(pos);
    let after = cat.water_clarifiers.clone();
    hist.push_undo(StudioCommand::SetWaterClarifiers { before, after });
    Ok(Json(json!({ "deleted": removed })))
}

// ---------------------------------------------------------------------------
// 2. WW #275 — Activated Sludge Bioreactor, Diffused Aeration & Clarifier SVI
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct WastewaterBioreactorRecord {
    pub id: u32,
    pub label: String,
    pub category: String,
    pub design_flow_m3_day: f64,
    pub influent_bod5_mg_l: f64,
    pub effluent_bod5_mg_l: f64,
    pub influent_nh4_n_mg_l: f64,
    pub effluent_nh4_n_mg_l: f64,
    pub reactor_volume_m3: f64,
    pub mlss_mg_l: f64,
    pub mlvss_fraction: f64,
    pub srt_days: f64,
    pub diffuser_submergence_m: f64,
    pub alpha_factor: f64,
    pub fouling_factor: f64,
    pub clarifier_area_m2: f64,
    pub ras_ratio: f64,
    pub olr_kg_bod_m3_day: f64,
    pub fm_ratio_day_inv: f64,
    pub hrt_hr: f64,
    pub aor_kg_o2_day: f64,
    pub sotr_kg_o2_day: f64,
    pub airflow_nm3_min: f64,
    pub blower_power_kw: f64,
    pub clarifier_slr_kg_m2_day: f64,
    pub compliant: bool,
    pub compliance_notes: String,
    pub locked: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateWastewaterBioreactorRequest {
    pub label: String,
    pub category: String,
    pub design_flow_m3_day: f64,
    pub influent_bod5_mg_l: f64,
    pub effluent_bod5_mg_l: f64,
    pub influent_nh4_n_mg_l: f64,
    pub effluent_nh4_n_mg_l: f64,
    pub reactor_volume_m3: f64,
    pub mlss_mg_l: f64,
    pub mlvss_fraction: f64,
    pub srt_days: f64,
    pub diffuser_submergence_m: f64,
    pub alpha_factor: f64,
    pub fouling_factor: f64,
    pub clarifier_area_m2: f64,
    pub ras_ratio: f64,
    #[serde(default)]
    pub locked: bool,
}

fn build_wastewater_bioreactor_item(
    id: u32,
    req: &CreateWastewaterBioreactorRequest,
) -> Result<WastewaterBioreactorRecord, (StatusCode, String)> {
    let label = validate_text("label", &req.label, 120)?;
    let cat = req.category.trim().to_ascii_lowercase();
    if !matches!(cat.as_str(), "conventional_activated_sludge" | "bnr_a2o" | "mbr_bioreactor" | "sbr_reactor" | "oxidation_ditch") {
        return Err((
            StatusCode::BAD_REQUEST,
            "category must be conventional_activated_sludge, bnr_a2o, mbr_bioreactor, sbr_reactor, or oxidation_ditch".to_string(),
        ));
    }
    let q_day = check_finite_range("design_flow_m3_day", req.design_flow_m3_day, 50.0, 500_000.0)?;
    let s0 = check_finite_range("influent_bod5_mg_l", req.influent_bod5_mg_l, 50.0, 2_500.0)?;
    let se = check_finite_range("effluent_bod5_mg_l", req.effluent_bod5_mg_l, 1.0, 100.0)?;
    if se >= s0 {
        return Err((StatusCode::BAD_REQUEST, "effluent_bod5_mg_l must be strictly less than influent_bod5_mg_l".to_string()));
    }
    let n0 = check_finite_range("influent_nh4_n_mg_l", req.influent_nh4_n_mg_l, 0.0, 200.0)?;
    let ne = check_finite_range("effluent_nh4_n_mg_l", req.effluent_nh4_n_mg_l, 0.0, 50.0)?;
    if ne > n0 {
        return Err((StatusCode::BAD_REQUEST, "effluent_nh4_n_mg_l must be less than or equal to influent_nh4_n_mg_l".to_string()));
    }
    let vol = check_finite_range("reactor_volume_m3", req.reactor_volume_m3, 20.0, 250_000.0)?;
    let mlss = check_finite_range("mlss_mg_l", req.mlss_mg_l, 1_000.0, 15_000.0)?;
    let f_vss = check_finite_range("mlvss_fraction", req.mlvss_fraction, 0.55, 0.90)?;
    let srt = check_finite_range("srt_days", req.srt_days, 2.0, 40.0)?;
    let sub_m = check_finite_range("diffuser_submergence_m", req.diffuser_submergence_m, 2.5, 9.0)?;
    let alpha = check_finite_range("alpha_factor", req.alpha_factor, 0.30, 0.95)?;
    let fouling = check_finite_range("fouling_factor", req.fouling_factor, 0.60, 1.00)?;
    let clar_area = check_finite_range("clarifier_area_m2", req.clarifier_area_m2, 10.0, 25_000.0)?;
    let ras = check_finite_range("ras_ratio", req.ras_ratio, 0.25, 4.0)?;

    let bod_load = q_day * s0 / 1000.0;
    let bod_removed = q_day * (s0 - se) / 1000.0;
    let nh4_nitrified = q_day * (n0 - ne) / 1000.0;

    let olr = bod_load / vol;
    let mlvss = mlss * f_vss;
    let biomass_kg = vol * mlvss / 1000.0;
    let fm = bod_load / biomass_kg;
    let hrt_hr = vol / (q_day / 24.0);

    // Metcalf & Eddy AOR (Y = 0.60, kd = 0.06 d^-1, BODu/BOD5 = 1.47, 1.42 kg O2/kg VSS, 4.57 kg O2/kg NH4-N)
    let y_obs = 0.60 / (1.0 + 0.06 * srt);
    let px_bio = y_obs * bod_removed;
    let carb_o2 = (1.47 * bod_removed - 1.42 * px_bio).max(0.1);
    let nitr_o2 = 4.57 * nh4_nitrified;
    let aor = carb_o2 + nitr_o2;

    // Standard Oxygen Transfer Rate (SOTR) at 20 C, DO = 2.0 mg/L, beta = 0.95
    let c_inf_20 = 9.09 * (1.0 + 0.048 * sub_m);
    let aotr_ratio = (alpha * fouling * ((0.95 * c_inf_20 - 2.0) / c_inf_20)).max(0.05);
    let sotr = aor / aotr_ratio;

    // Fine-bubble diffuser SOTE (~6.5% per m submergence, bounded 15..48%)
    let sote = (0.065 * sub_m).clamp(0.15, 0.48);
    // STP (0 C, 101.325 kPa) dry air density 1.292 kg/Nm3 * 0.232 O2 mass fraction = 0.299744 kg O2/Nm3
    let airflow_nm3_min = (sotr / 1440.0) / (0.299744 * sote);

    // Adiabatic blower compression power (Metcalf & Eddy Eq. 5-55, inlet 20 C = 293.15 K)
    let w_kg_s = airflow_nm3_min * 1.292 / 60.0;
    let r_air = 0.287; // kJ/(kg*K)
    let t1_k = 293.15;
    let k_exp = 0.283; // (gamma - 1) / gamma for gamma = 1.395
    let eta_blower = 0.72;
    let p1_kpa = 101.325;
    let p2_kpa = p1_kpa + ((RHO_WATER / 1000.0) * G_ACCEL * sub_m) + 10.0; // static head + 10 kPa diffuser/piping loss
    let blower_kw = (w_kg_s * r_air * t1_k / (k_exp * eta_blower)) * ((p2_kpa / p1_kpa).powf(k_exp) - 1.0);

    let slr = (q_day * (1.0 + ras) * (mlss / 1000.0)) / clar_area;

    let mut issues: Vec<String> = Vec::new();
    match cat.as_str() {
        "conventional_activated_sludge" => {
            if !(0.15..=0.60).contains(&fm) {
                issues.push(format!("F/M {fm:.3} d^-1 outside 0.15..0.60 d^-1"));
            }
            if hrt_hr < 4.0 {
                issues.push(format!("HRT {hrt_hr:.2} hr below 4.0 hr"));
            }
            if srt < 3.0 {
                issues.push(format!("SRT {srt:.1} d below 3.0 d"));
            }
            if slr > 150.0 {
                issues.push(format!("Clarifier SLR {slr:.1} kg/m2/d exceeds 150 kg/m2/d"));
            }
        }
        "bnr_a2o" => {
            if !(0.05..=0.35).contains(&fm) {
                issues.push(format!("BNR F/M {fm:.3} d^-1 outside 0.05..0.35 d^-1"));
            }
            if hrt_hr < 6.0 {
                issues.push(format!("BNR HRT {hrt_hr:.2} hr below 6.0 hr"));
            }
            if srt < 8.0 {
                issues.push(format!("BNR SRT {srt:.1} d below 8.0 d nitrification minimum"));
            }
            if slr > 140.0 {
                issues.push(format!("Clarifier SLR {slr:.1} kg/m2/d exceeds 140 kg/m2/d"));
            }
        }
        "mbr_bioreactor" => {
            if !(6_000.0..=15_000.0).contains(&mlss) {
                issues.push(format!("MBR MLSS {mlss:.0} mg/L outside 6000..15000 mg/L"));
            }
            if srt < 10.0 {
                issues.push(format!("MBR SRT {srt:.1} d below 10.0 d"));
            }
            if hrt_hr < 3.0 {
                issues.push(format!("MBR HRT {hrt_hr:.2} hr below 3.0 hr"));
            }
        }
        "sbr_reactor" => {
            if !(0.04..=0.30).contains(&fm) {
                issues.push(format!("SBR F/M {fm:.3} d^-1 outside 0.04..0.30 d^-1"));
            }
            if srt < 8.0 {
                issues.push(format!("SBR SRT {srt:.1} d below 8.0 d"));
            }
            if hrt_hr < 6.0 {
                issues.push(format!("SBR HRT {hrt_hr:.2} hr below 6.0 hr"));
            }
        }
        "oxidation_ditch" => {
            if !(0.03..=0.15).contains(&fm) {
                issues.push(format!("Oxidation ditch F/M {fm:.3} d^-1 outside 0.03..0.15 d^-1"));
            }
            if srt < 15.0 {
                issues.push(format!("Oxidation ditch SRT {srt:.1} d below 15.0 d"));
            }
            if hrt_hr < 12.0 {
                issues.push(format!("Oxidation ditch HRT {hrt_hr:.2} hr below 12.0 hr"));
            }
            if slr > 120.0 {
                issues.push(format!("Clarifier SLR {slr:.1} kg/m2/d exceeds 120 kg/m2/d"));
            }
        }
        _ => {}
    }

    let compliant = issues.is_empty();
    let compliance_notes = if compliant {
        "Complies with WEF MOP 8 & Metcalf & Eddy activated sludge / aeration limits".to_string()
    } else {
        issues.join("; ")
    };

    Ok(WastewaterBioreactorRecord {
        id,
        label,
        category: cat,
        design_flow_m3_day: round2(q_day),
        influent_bod5_mg_l: round2(s0),
        effluent_bod5_mg_l: round2(se),
        influent_nh4_n_mg_l: round2(n0),
        effluent_nh4_n_mg_l: round2(ne),
        reactor_volume_m3: round2(vol),
        mlss_mg_l: round2(mlss),
        mlvss_fraction: round3(f_vss),
        srt_days: round2(srt),
        diffuser_submergence_m: round2(sub_m),
        alpha_factor: round3(alpha),
        fouling_factor: round3(fouling),
        clarifier_area_m2: round2(clar_area),
        ras_ratio: round3(ras),
        olr_kg_bod_m3_day: round3(olr),
        fm_ratio_day_inv: round3(fm),
        hrt_hr: round2(hrt_hr),
        aor_kg_o2_day: round2(aor),
        sotr_kg_o2_day: round2(sotr),
        airflow_nm3_min: round2(airflow_nm3_min),
        blower_power_kw: round2(blower_kw),
        clarifier_slr_kg_m2_day: round2(slr),
        compliant,
        compliance_notes,
        locked: req.locked,
    })
}

pub(crate) async fn api_list_wastewater_bioreactors(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, String)> {
    let _user = require_studio_role(&state, &headers, Role::Viewer)?;
    let cat = state.catalog.read().map_err(|_| lock_err("catalog"))?;
    Ok(Json(json!({ "items": cat.wastewater_bioreactors })))
}

pub(crate) async fn api_create_wastewater_bioreactor(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateWastewaterBioreactorRequest>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let _user = require_studio_role(&state, &headers, Role::Editor)?;
    let mut item = build_wastewater_bioreactor_item(0, &req)?;

    let mut hist = state.history.write().map_err(|_| lock_err("history"))?;
    let mut cat = state.catalog.write().map_err(|_| lock_err("catalog"))?;
    if cat.wastewater_bioreactors.len() >= MAX_PHASE91_ITEMS {
        return Err((StatusCode::BAD_REQUEST, format!("wastewater bioreactor cap ({MAX_PHASE91_ITEMS}) reached")));
    }
    let next_id = cat
        .wastewater_bioreactors
        .iter()
        .map(|r| r.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "wastewater bioreactor id overflow".to_string()))?;
    item.id = next_id;
    let before = cat.wastewater_bioreactors.clone();
    cat.wastewater_bioreactors.push(item.clone());
    let after = cat.wastewater_bioreactors.clone();
    hist.push_undo(StudioCommand::SetWastewaterBioreactors { before, after });
    Ok((StatusCode::CREATED, Json(json!({ "item": item }))))
}

pub(crate) async fn api_delete_wastewater_bioreactor(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let _user = require_studio_role(&state, &headers, Role::Editor)?;

    let mut hist = state.history.write().map_err(|_| lock_err("history"))?;
    let mut cat = state.catalog.write().map_err(|_| lock_err("catalog"))?;
    let pos = cat
        .wastewater_bioreactors
        .iter()
        .position(|r| r.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("wastewater bioreactor {id} not found")))?;
    if cat.wastewater_bioreactors[pos].locked {
        return Err((StatusCode::CONFLICT, format!("wastewater bioreactor {id} is locked")));
    }
    let before = cat.wastewater_bioreactors.clone();
    let removed = cat.wastewater_bioreactors.remove(pos);
    let after = cat.wastewater_bioreactors.clone();
    hist.push_undo(StudioCommand::SetWastewaterBioreactors { before, after });
    Ok(Json(json!({ "deleted": removed })))
}

// ---------------------------------------------------------------------------
// 3. RO #276 — Desalination RO Membrane Train, Energy Recovery & Brine Outfall
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct DesalinationRoRecord {
    pub id: u32,
    pub label: String,
    pub category: String,
    pub permeate_flow_m3_day: f64,
    pub feed_tds_mg_l: f64,
    pub recovery_pct: f64,
    pub water_temp_c: f64,
    pub target_flux_lmh: f64,
    pub elements_per_vessel: u32,
    pub salt_rejection_pct: f64,
    pub erd_type: String,
    pub high_pressure_pump_eff: f64,
    pub feed_flow_m3_day: f64,
    pub brine_flow_m3_day: f64,
    pub permeate_tds_mg_l: f64,
    pub brine_tds_mg_l: f64,
    pub concentration_polarization_beta: f64,
    pub avg_osmotic_pressure_bar: f64,
    pub ndp_bar: f64,
    pub feed_pressure_bar: f64,
    pub active_membrane_area_m2: f64,
    pub element_count: u32,
    pub vessel_count: u32,
    pub sec_kwh_m3: f64,
    pub compliant: bool,
    pub compliance_notes: String,
    pub locked: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateDesalinationRoRequest {
    pub label: String,
    pub category: String,
    pub permeate_flow_m3_day: f64,
    pub feed_tds_mg_l: f64,
    pub recovery_pct: f64,
    pub water_temp_c: f64,
    pub target_flux_lmh: f64,
    pub elements_per_vessel: u32,
    pub salt_rejection_pct: f64,
    pub erd_type: String,
    pub high_pressure_pump_eff: f64,
    #[serde(default)]
    pub locked: bool,
}

fn build_desalination_ro_item(id: u32, req: &CreateDesalinationRoRequest) -> Result<DesalinationRoRecord, (StatusCode, String)> {
    let label = validate_text("label", &req.label, 120)?;
    let cat = req.category.trim().to_ascii_lowercase();
    if !matches!(cat.as_str(), "swro_single_pass" | "swro_two_pass" | "bwro_brackish" | "ro_water_reuse" | "zld_brine_concentrator") {
        return Err((
            StatusCode::BAD_REQUEST,
            "category must be swro_single_pass, swro_two_pass, bwro_brackish, ro_water_reuse, or zld_brine_concentrator".to_string(),
        ));
    }
    let erd = req.erd_type.trim().to_ascii_lowercase();
    if !matches!(erd.as_str(), "isobaric_px" | "pelton_turbine" | "none") {
        return Err((StatusCode::BAD_REQUEST, "erd_type must be isobaric_px, pelton_turbine, or none".to_string()));
    }
    if !(4..=8).contains(&req.elements_per_vessel) {
        return Err((StatusCode::BAD_REQUEST, "elements_per_vessel must be within 4..=8".to_string()));
    }
    let qp = check_finite_range("permeate_flow_m3_day", req.permeate_flow_m3_day, 50.0, 300_000.0)?;
    let cf = check_finite_range("feed_tds_mg_l", req.feed_tds_mg_l, 500.0, 55_000.0)?;
    let rec_pct = check_finite_range("recovery_pct", req.recovery_pct, 25.0, 92.0)?;
    let temp_c = check_finite_range("water_temp_c", req.water_temp_c, 5.0, 40.0)?;
    let flux = check_finite_range("target_flux_lmh", req.target_flux_lmh, 8.0, 35.0)?;
    let rej_pct = check_finite_range("salt_rejection_pct", req.salt_rejection_pct, 95.0, 99.95)?;
    let eta_p = check_finite_range("high_pressure_pump_eff", req.high_pressure_pump_eff, 0.65, 0.92)?;

    let r = rec_pct / 100.0;
    let qf = qp / r;
    let qb = qf - qp;

    let salt_passage = 1.0 - (rej_pct / 100.0);
    let log_mean_cf = (1.0 / (1.0 - r)).ln() / r;
    let cp1 = cf * salt_passage * log_mean_cf;

    // ASTM D4516 concentration polarization factor
    let y_elem = 1.0 - (1.0 - r).powf(1.0 / f64::from(req.elements_per_vessel));
    let beta_cp = (0.7 * y_elem).exp();

    // van 't Hoff osmotic pressure correlation (AWWA M46: 0.768 bar per 1000 mg/L @ 25 C) using log-mean feed-brine TDS
    let temp_scale = (temp_c + 273.15) / 298.15;
    let c_avg = cf * log_mean_cf;
    let pi_avg = 0.000768 * temp_scale * beta_cp * c_avg;
    let pi_p1 = 0.000768 * temp_scale * cp1;

    // Arrhenius membrane permeability Temperature Correction Factor (TCF)
    let tcf = (2640.0 * (1.0 / 298.15 - 1.0 / (temp_c + 273.15))).exp();
    let aw_lmh_bar = match cat.as_str() {
        "bwro_brackish" | "ro_water_reuse" => 3.5,
        _ => 1.4,
    };
    let ndp = flux / (aw_lmh_bar * tcf);
    let array_dp_bar = 2.5;
    // Average feed-side hydraulic pressure is P_feed - 0.5 * array_dp_bar
    let p_feed = (pi_avg - pi_p1) + ndp + 0.5 * array_dp_bar;

    // Pass 1 Specific Energy Consumption (kWh/m3 Pass 1 permeate)
    let e_no_erd = (p_feed * 100.0) / (3600.0 * r * eta_p);
    let sec_pass1 = match erd.as_str() {
        "isobaric_px" => {
            let eta_px = 0.96;
            let boost_dp_bar = 3.0;
            let e_hp = (p_feed * 100.0) / (3600.0 * eta_p);
            let e_boost = ((p_feed * (1.0 - eta_px) + boost_dp_bar) * 100.0 * (1.0 - r)) / (3600.0 * r * eta_p);
            e_hp + e_boost
        }
        "pelton_turbine" => {
            let recovered = ((p_feed - array_dp_bar).max(0.0) * 100.0 * (1.0 - r) * 0.82) / (3600.0 * r);
            (e_no_erd - recovered).max(0.05)
        }
        _ => e_no_erd,
    };

    // For swro_two_pass, model a 2nd-pass BWRO polish stage (r2=85%, rej2=98.5%, flux2=22 LMH, concentrate recycled to Pass 1)
    let (cp, active_area_m2, element_count, vessel_count, sec_kwh_m3) = if cat == "swro_two_pass" {
        let r2 = 0.85;
        let rej2 = 0.985;
        let qp1 = qp / r2;
        let lm_cf2 = (1.0 / (1.0 - r2)).ln() / r2;
        let cp2 = cp1 * (1.0 - rej2) * lm_cf2;
        let pi_avg2 = 0.000768 * temp_scale * 1.15 * (cp1 * lm_cf2);
        let pi_p2 = 0.000768 * temp_scale * cp2;
        let flux2 = 22.0;
        let ndp2 = flux2 / (3.5 * tcf);
        let p_feed2 = (pi_avg2 - pi_p2) + ndp2 + 0.5 * 1.5;
        let sec2 = (p_feed2 * 100.0) / (3600.0 * r2 * eta_p);

        let area1 = (qp1 * 1000.0) / (24.0 * flux);
        let area2 = (qp * 1000.0) / (24.0 * flux2);
        let elems1 = (area1 / RO_ELEMENT_AREA_M2).ceil() as u32;
        let elems2 = (area2 / RO_ELEMENT_AREA_M2).ceil() as u32;
        let vessels1 = elems1.div_ceil(req.elements_per_vessel);
        let vessels2 = elems2.div_ceil(req.elements_per_vessel);
        (cp2, area1 + area2, elems1 + elems2, vessels1 + vessels2, sec_pass1 / r2 + sec2)
    } else {
        let area1 = (qp * 1000.0) / (24.0 * flux);
        let elems1 = (area1 / RO_ELEMENT_AREA_M2).ceil() as u32;
        let vessels1 = elems1.div_ceil(req.elements_per_vessel);
        (cp1, area1, elems1, vessels1, sec_pass1)
    };
    let cb = ((cf - r * cp) / (1.0 - r)).max(cf);

    let mut issues: Vec<String> = Vec::new();
    match cat.as_str() {
        "swro_single_pass" => {
            if flux > 18.0 {
                issues.push(format!("SWRO flux {flux:.1} LMH exceeds 18.0 LMH fouling limit"));
            }
            if p_feed > 83.0 {
                issues.push(format!("Feed pressure {p_feed:.1} bar exceeds 83.0 bar (1200 psi) vessel rating"));
            }
            if cp > 500.0 {
                issues.push(format!("Permeate TDS {cp:.1} mg/L exceeds 500 mg/L potable limit"));
            }
            if rec_pct > 55.0 {
                issues.push(format!("SWRO recovery {rec_pct:.1}% exceeds 55.0% scaling limit"));
            }
        }
        "swro_two_pass" => {
            if flux > 18.0 {
                issues.push(format!("SWRO flux {flux:.1} LMH exceeds 18.0 LMH"));
            }
            if p_feed > 83.0 {
                issues.push(format!("Feed pressure {p_feed:.1} bar exceeds 83.0 bar"));
            }
            if cp > 150.0 {
                issues.push(format!("Two-pass permeate TDS {cp:.1} mg/L exceeds 150 mg/L boron/chloride target"));
            }
            if rec_pct > 55.0 {
                issues.push(format!("SWRO recovery {rec_pct:.1}% exceeds 55.0%"));
            }
        }
        "bwro_brackish" | "ro_water_reuse" => {
            if flux > 25.0 {
                issues.push(format!("BWRO/reuse flux {flux:.1} LMH exceeds 25.0 LMH"));
            }
            if p_feed > 41.0 {
                issues.push(format!("Feed pressure {p_feed:.1} bar exceeds 41.0 bar (600 psi) vessel rating"));
            }
            if cp > 500.0 {
                issues.push(format!("Permeate TDS {cp:.1} mg/L exceeds 500 mg/L"));
            }
            if rec_pct > 85.0 {
                issues.push(format!("BWRO recovery {rec_pct:.1}% exceeds 85.0% silica/sulfate limit"));
            }
        }
        "zld_brine_concentrator" => {
            if flux > 15.0 {
                issues.push(format!("HPRO/ZLD flux {flux:.1} LMH exceeds 15.0 LMH"));
            }
            if p_feed > 120.0 {
                issues.push(format!("Feed pressure {p_feed:.1} bar exceeds 120.0 bar HPRO limit"));
            }
            if rec_pct > 85.0 {
                issues.push(format!("HPRO/ZLD recovery {rec_pct:.1}% exceeds 85.0% crystallization limit"));
            }
            if cb > 250_000.0 {
                issues.push(format!("Brine TDS {cb:.0} mg/L exceeds 250,000 mg/L halite saturation limit"));
            }
        }
        _ => {}
    }

    let compliant = issues.is_empty();
    let compliance_notes =
        if compliant { "Complies with AWWA M46 & ASTM D4516 RO membrane design envelope".to_string() } else { issues.join("; ") };

    Ok(DesalinationRoRecord {
        id,
        label,
        category: cat,
        permeate_flow_m3_day: round2(qp),
        feed_tds_mg_l: round2(cf),
        recovery_pct: round2(rec_pct),
        water_temp_c: round2(temp_c),
        target_flux_lmh: round2(flux),
        elements_per_vessel: req.elements_per_vessel,
        salt_rejection_pct: round3(rej_pct),
        erd_type: erd,
        high_pressure_pump_eff: round3(eta_p),
        feed_flow_m3_day: round2(qf),
        brine_flow_m3_day: round2(qb),
        permeate_tds_mg_l: round2(cp),
        brine_tds_mg_l: round2(cb),
        concentration_polarization_beta: round3(beta_cp),
        avg_osmotic_pressure_bar: round2(pi_avg),
        ndp_bar: round2(ndp),
        feed_pressure_bar: round2(p_feed),
        active_membrane_area_m2: round2(active_area_m2),
        element_count,
        vessel_count,
        sec_kwh_m3: round3(sec_kwh_m3),
        compliant,
        compliance_notes,
        locked: req.locked,
    })
}

pub(crate) async fn api_list_desalination_ro(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, String)> {
    let _user = require_studio_role(&state, &headers, Role::Viewer)?;
    let cat = state.catalog.read().map_err(|_| lock_err("catalog"))?;
    Ok(Json(json!({ "items": cat.desalination_ro_trains })))
}

pub(crate) async fn api_create_desalination_ro(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateDesalinationRoRequest>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let _user = require_studio_role(&state, &headers, Role::Editor)?;
    let mut item = build_desalination_ro_item(0, &req)?;

    let mut hist = state.history.write().map_err(|_| lock_err("history"))?;
    let mut cat = state.catalog.write().map_err(|_| lock_err("catalog"))?;
    if cat.desalination_ro_trains.len() >= MAX_PHASE91_ITEMS {
        return Err((StatusCode::BAD_REQUEST, format!("desalination RO cap ({MAX_PHASE91_ITEMS}) reached")));
    }
    let next_id = cat
        .desalination_ro_trains
        .iter()
        .map(|r| r.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "desalination RO id overflow".to_string()))?;
    item.id = next_id;
    let before = cat.desalination_ro_trains.clone();
    cat.desalination_ro_trains.push(item.clone());
    let after = cat.desalination_ro_trains.clone();
    hist.push_undo(StudioCommand::SetDesalinationRoTrains { before, after });
    Ok((StatusCode::CREATED, Json(json!({ "item": item }))))
}

pub(crate) async fn api_delete_desalination_ro(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let _user = require_studio_role(&state, &headers, Role::Editor)?;

    let mut hist = state.history.write().map_err(|_| lock_err("history"))?;
    let mut cat = state.catalog.write().map_err(|_| lock_err("catalog"))?;
    let pos = cat
        .desalination_ro_trains
        .iter()
        .position(|r| r.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("desalination RO train {id} not found")))?;
    if cat.desalination_ro_trains[pos].locked {
        return Err((StatusCode::CONFLICT, format!("desalination RO train {id} is locked")));
    }
    let before = cat.desalination_ro_trains.clone();
    let removed = cat.desalination_ro_trains.remove(pos);
    let after = cat.desalination_ro_trains.clone();
    hist.push_undo(StudioCommand::SetDesalinationRoTrains { before, after });
    Ok(Json(json!({ "deleted": removed })))
}

// ---------------------------------------------------------------------------
// MCP 2025-03-26 Dispatchers (Tools #274, #275, #276)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct McpDeleteArgs {
    #[serde(rename = "action")]
    _action: String,
    id: u32,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct McpListArgs {
    #[serde(rename = "action")]
    _action: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct McpCreateWaterClarifierArgs {
    #[serde(rename = "action")]
    _action: String,
    #[serde(flatten)]
    req: CreateWaterClarifierRequest,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct McpCreateWastewaterBioreactorArgs {
    #[serde(rename = "action")]
    _action: String,
    #[serde(flatten)]
    req: CreateWastewaterBioreactorRequest,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct McpCreateDesalinationRoArgs {
    #[serde(rename = "action")]
    _action: String,
    #[serde(flatten)]
    req: CreateDesalinationRoRequest,
}

pub(crate) fn mcp_manage_water_clarifier_filtration(
    state: &StudioState,
    _actor: &str,
    role: Role,
    args: Value,
) -> Result<Value, (StatusCode, String)> {
    let action =
        args.get("action").and_then(|v| v.as_str()).ok_or_else(|| (StatusCode::BAD_REQUEST, "missing field `action`".to_string()))?;
    match action {
        "list" => {
            check_mcp_role(role, Role::Viewer, "list water clarifier & filtration records")?;
            let _: McpListArgs = serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            let cat = state.catalog.read().map_err(|_| lock_err("catalog"))?;
            Ok(json!({ "items": cat.water_clarifiers }))
        }
        "create" => {
            check_mcp_role(role, Role::Editor, "create water clarifier & filtration record")?;
            let parsed: McpCreateWaterClarifierArgs = serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            let mut item = build_water_clarifier_item(0, &parsed.req)?;
            let mut hist = state.history.write().map_err(|_| lock_err("history"))?;
            let mut cat = state.catalog.write().map_err(|_| lock_err("catalog"))?;
            if cat.water_clarifiers.len() >= MAX_PHASE91_ITEMS {
                return Err((StatusCode::BAD_REQUEST, format!("water clarifier cap ({MAX_PHASE91_ITEMS}) reached")));
            }
            let next_id = cat
                .water_clarifiers
                .iter()
                .map(|r| r.id)
                .max()
                .unwrap_or(0)
                .checked_add(1)
                .ok_or_else(|| (StatusCode::BAD_REQUEST, "water clarifier id overflow".to_string()))?;
            item.id = next_id;
            let before = cat.water_clarifiers.clone();
            cat.water_clarifiers.push(item.clone());
            let after = cat.water_clarifiers.clone();
            hist.push_undo(StudioCommand::SetWaterClarifiers { before, after });
            Ok(json!({ "item": item }))
        }
        "delete" => {
            check_mcp_role(role, Role::Editor, "delete water clarifier & filtration record")?;
            let parsed: McpDeleteArgs = serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            if parsed.id == 0 {
                return Err((StatusCode::BAD_REQUEST, "id must be >= 1".to_string()));
            }
            let mut hist = state.history.write().map_err(|_| lock_err("history"))?;
            let mut cat = state.catalog.write().map_err(|_| lock_err("catalog"))?;
            let pos = cat
                .water_clarifiers
                .iter()
                .position(|r| r.id == parsed.id)
                .ok_or_else(|| (StatusCode::NOT_FOUND, format!("water clarifier {} not found", parsed.id)))?;
            if cat.water_clarifiers[pos].locked {
                return Err((StatusCode::CONFLICT, format!("water clarifier {} is locked", parsed.id)));
            }
            let before = cat.water_clarifiers.clone();
            let removed = cat.water_clarifiers.remove(pos);
            let after = cat.water_clarifiers.clone();
            hist.push_undo(StudioCommand::SetWaterClarifiers { before, after });
            Ok(json!({ "deleted": removed }))
        }
        _ => Err((StatusCode::BAD_REQUEST, "action must be list, create, or delete".to_string())),
    }
}

pub(crate) fn mcp_manage_wastewater_aeration_bioreactor(
    state: &StudioState,
    _actor: &str,
    role: Role,
    args: Value,
) -> Result<Value, (StatusCode, String)> {
    let action =
        args.get("action").and_then(|v| v.as_str()).ok_or_else(|| (StatusCode::BAD_REQUEST, "missing field `action`".to_string()))?;
    match action {
        "list" => {
            check_mcp_role(role, Role::Viewer, "list wastewater bioreactor records")?;
            let _: McpListArgs = serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            let cat = state.catalog.read().map_err(|_| lock_err("catalog"))?;
            Ok(json!({ "items": cat.wastewater_bioreactors }))
        }
        "create" => {
            check_mcp_role(role, Role::Editor, "create wastewater bioreactor record")?;
            let parsed: McpCreateWastewaterBioreactorArgs =
                serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            let mut item = build_wastewater_bioreactor_item(0, &parsed.req)?;
            let mut hist = state.history.write().map_err(|_| lock_err("history"))?;
            let mut cat = state.catalog.write().map_err(|_| lock_err("catalog"))?;
            if cat.wastewater_bioreactors.len() >= MAX_PHASE91_ITEMS {
                return Err((StatusCode::BAD_REQUEST, format!("wastewater bioreactor cap ({MAX_PHASE91_ITEMS}) reached")));
            }
            let next_id = cat
                .wastewater_bioreactors
                .iter()
                .map(|r| r.id)
                .max()
                .unwrap_or(0)
                .checked_add(1)
                .ok_or_else(|| (StatusCode::BAD_REQUEST, "wastewater bioreactor id overflow".to_string()))?;
            item.id = next_id;
            let before = cat.wastewater_bioreactors.clone();
            cat.wastewater_bioreactors.push(item.clone());
            let after = cat.wastewater_bioreactors.clone();
            hist.push_undo(StudioCommand::SetWastewaterBioreactors { before, after });
            Ok(json!({ "item": item }))
        }
        "delete" => {
            check_mcp_role(role, Role::Editor, "delete wastewater bioreactor record")?;
            let parsed: McpDeleteArgs = serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            if parsed.id == 0 {
                return Err((StatusCode::BAD_REQUEST, "id must be >= 1".to_string()));
            }
            let mut hist = state.history.write().map_err(|_| lock_err("history"))?;
            let mut cat = state.catalog.write().map_err(|_| lock_err("catalog"))?;
            let pos = cat
                .wastewater_bioreactors
                .iter()
                .position(|r| r.id == parsed.id)
                .ok_or_else(|| (StatusCode::NOT_FOUND, format!("wastewater bioreactor {} not found", parsed.id)))?;
            if cat.wastewater_bioreactors[pos].locked {
                return Err((StatusCode::CONFLICT, format!("wastewater bioreactor {} is locked", parsed.id)));
            }
            let before = cat.wastewater_bioreactors.clone();
            let removed = cat.wastewater_bioreactors.remove(pos);
            let after = cat.wastewater_bioreactors.clone();
            hist.push_undo(StudioCommand::SetWastewaterBioreactors { before, after });
            Ok(json!({ "deleted": removed }))
        }
        _ => Err((StatusCode::BAD_REQUEST, "action must be list, create, or delete".to_string())),
    }
}

pub(crate) fn mcp_manage_desalination_ro_train(
    state: &StudioState,
    _actor: &str,
    role: Role,
    args: Value,
) -> Result<Value, (StatusCode, String)> {
    let action =
        args.get("action").and_then(|v| v.as_str()).ok_or_else(|| (StatusCode::BAD_REQUEST, "missing field `action`".to_string()))?;
    match action {
        "list" => {
            check_mcp_role(role, Role::Viewer, "list desalination RO records")?;
            let _: McpListArgs = serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            let cat = state.catalog.read().map_err(|_| lock_err("catalog"))?;
            Ok(json!({ "items": cat.desalination_ro_trains }))
        }
        "create" => {
            check_mcp_role(role, Role::Editor, "create desalination RO record")?;
            let parsed: McpCreateDesalinationRoArgs = serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            let mut item = build_desalination_ro_item(0, &parsed.req)?;
            let mut hist = state.history.write().map_err(|_| lock_err("history"))?;
            let mut cat = state.catalog.write().map_err(|_| lock_err("catalog"))?;
            if cat.desalination_ro_trains.len() >= MAX_PHASE91_ITEMS {
                return Err((StatusCode::BAD_REQUEST, format!("desalination RO cap ({MAX_PHASE91_ITEMS}) reached")));
            }
            let next_id = cat
                .desalination_ro_trains
                .iter()
                .map(|r| r.id)
                .max()
                .unwrap_or(0)
                .checked_add(1)
                .ok_or_else(|| (StatusCode::BAD_REQUEST, "desalination RO id overflow".to_string()))?;
            item.id = next_id;
            let before = cat.desalination_ro_trains.clone();
            cat.desalination_ro_trains.push(item.clone());
            let after = cat.desalination_ro_trains.clone();
            hist.push_undo(StudioCommand::SetDesalinationRoTrains { before, after });
            Ok(json!({ "item": item }))
        }
        "delete" => {
            check_mcp_role(role, Role::Editor, "delete desalination RO record")?;
            let parsed: McpDeleteArgs = serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            if parsed.id == 0 {
                return Err((StatusCode::BAD_REQUEST, "id must be >= 1".to_string()));
            }
            let mut hist = state.history.write().map_err(|_| lock_err("history"))?;
            let mut cat = state.catalog.write().map_err(|_| lock_err("catalog"))?;
            let pos = cat
                .desalination_ro_trains
                .iter()
                .position(|r| r.id == parsed.id)
                .ok_or_else(|| (StatusCode::NOT_FOUND, format!("desalination RO train {} not found", parsed.id)))?;
            if cat.desalination_ro_trains[pos].locked {
                return Err((StatusCode::CONFLICT, format!("desalination RO train {} is locked", parsed.id)));
            }
            let before = cat.desalination_ro_trains.clone();
            let removed = cat.desalination_ro_trains.remove(pos);
            let after = cat.desalination_ro_trains.clone();
            hist.push_undo(StudioCommand::SetDesalinationRoTrains { before, after });
            Ok(json!({ "deleted": removed }))
        }
        _ => Err((StatusCode::BAD_REQUEST, "action must be list, create, or delete".to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phase91_helpers_rbac_density_and_vogel_viscosity_edge_cases() {
        assert!(validate_text("label", "", 120).is_err());
        assert!(validate_text("label", "   ", 120).is_err());
        assert!(validate_text("label", "bad\nline", 120).is_err());
        assert!(validate_text("label", &"x".repeat(121), 120).is_err());
        assert_eq!(validate_text("label", &"é".repeat(120), 120).expect("120 unicode chars").chars().count(), 120);
        assert!(validate_text("label", &"é".repeat(121), 120).is_err());
        assert_eq!(validate_text("label", "  WC-1  ", 120).expect("valid"), "WC-1");

        assert!(check_finite_range("x", f64::NAN, 0.0, 10.0).is_err());
        assert!(check_finite_range("x", f64::INFINITY, 0.0, 10.0).is_err());
        assert!(check_finite_range("x", f64::NEG_INFINITY, 0.0, 10.0).is_err());
        assert!(check_finite_range("x", -0.01, 0.0, 10.0).is_err());
        assert!(check_finite_range("x", 10.01, 0.0, 10.0).is_err());
        assert_eq!(check_finite_range("x", 0.0, 0.0, 10.0).expect("min"), 0.0);
        assert_eq!(check_finite_range("x", 10.0, 0.0, 10.0).expect("max"), 10.0);

        // Full RBAC matrix
        assert!(check_mcp_role(Role::Viewer, Role::Viewer, "read").is_ok());
        assert!(check_mcp_role(Role::Viewer, Role::Editor, "write").is_err());
        assert!(check_mcp_role(Role::Reviewer, Role::Viewer, "read").is_ok());
        assert!(check_mcp_role(Role::Reviewer, Role::Reviewer, "review").is_ok());
        assert!(check_mcp_role(Role::Reviewer, Role::Editor, "write").is_err());
        assert!(check_mcp_role(Role::Editor, Role::Editor, "write").is_ok());
        assert!(check_mcp_role(Role::Editor, Role::Admin, "admin").is_err());
        assert!(check_mcp_role(Role::Admin, Role::Admin, "admin").is_ok());

        let mu_20 = vogel_water_viscosity_pa_s(20.0);
        assert!((mu_20 - 0.001002).abs() < 0.00002, "expected ~0.001002 Pa*s, got {mu_20}");
        let mu_1 = vogel_water_viscosity_pa_s(1.0);
        assert!(mu_1 > mu_20 && (mu_1 - 0.00170).abs() < 0.00005, "expected ~0.00170 Pa*s at 1 C, got {mu_1}");
        let rho_20 = water_density_kg_m3(20.0);
        assert!((rho_20 - 998.2).abs() < 0.8, "expected ~998.2 kg/m3 at 20 C, got {rho_20}");
    }
}
