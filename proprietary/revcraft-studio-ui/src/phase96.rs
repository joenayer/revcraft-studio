//! Phase 96: Offshore Wind, Subsea Pipelines & Geothermal Energy Suite (288 -> 291 MCP tools).
//! - OW #289: Offshore Wind Monopile Foundation & Morison Wave-Current Stability (DNV-ST-0126 / API RP 2GEO)
//! - SP #290: Subsea Pipeline Wall Sizing, DNV-ST-F101 Collapse & On-Bottom Stability
//! - GT #291: Binary / Flash Geothermal Power Plant & API 5CT Wellbore Casing

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use revcraft_cloud_workshare::Role;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{StudioCommand, StudioState, require_studio_role, require_studio_role_with_member_role};

const MAX_PHASE96_ITEMS: usize = 512;

fn lock_err(name: &str) -> (StatusCode, String) {
    (StatusCode::INTERNAL_SERVER_ERROR, format!("{name} lock poisoned"))
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

fn round4(v: f64) -> f64 {
    (v * 10000.0).round() / 10000.0
}

fn validate_name(raw: &str, field: &str) -> Result<String, (StatusCode, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 120 {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must be 1..=120 non-whitespace characters")));
    }
    if trimmed.chars().any(|c| c.is_control()) {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must not contain control characters")));
    }
    Ok(trimmed.to_string())
}

fn validate_range(val: f64, min: f64, max: f64, field: &str) -> Result<f64, (StatusCode, String)> {
    if !val.is_finite() || val < min || val > max {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must be finite and within [{min}, {max}]")));
    }
    Ok(val)
}

fn pipe_hoop_stress_mpa(p_i_mpa: f64, p_e_mpa: f64, od_mm: f64, t_mm: f64) -> f64 {
    if od_mm / t_mm >= 20.0 {
        ((p_i_mpa - p_e_mpa) * od_mm / (2.0 * t_mm)).max(0.0)
    } else {
        // Exact two-pressure Lamé inner-wall hoop stress: sigma_theta(r_i) = (p_i*(r_o^2+r_i^2) - 2*p_e*r_o^2) / (r_o^2 - r_i^2)
        let r_o = od_mm / 2.0;
        let r_i = (r_o - t_mm).max(1.0);
        ((p_i_mpa * (r_o * r_o + r_i * r_i) - 2.0 * p_e_mpa * r_o * r_o) / (r_o * r_o - r_i * r_i)).max(0.0)
    }
}

// ============================================================================
// 1. OW #289: Offshore Wind Monopile Foundation (DNV-ST-0126 / API RP 2GEO)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct OffshoreMonopileRecord {
    pub id: u32,
    pub name: String,
    pub foundation_class: String,
    pub water_depth_m: f64,
    pub hub_height_m: f64,
    pub pile_diameter_m: f64,
    pub wall_thickness_mm: f64,
    pub embedment_depth_m: f64,
    pub sig_wave_height_m: f64,
    pub wave_period_s: f64,
    pub rotor_thrust_kn: f64,
    pub steel_yield_mpa: f64,
    pub soil_undrained_su_kpa: f64,
    pub morison_wave_force_kn: f64,
    pub mudline_moment_knm: f64,
    pub mudline_dc_ratio: f64,
    pub geotech_overturning_fs: f64,
    pub natural_freq_hz: f64,
    pub dnv_compliant: bool,
    pub locked: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateOffshoreMonopileRequest {
    pub name: String,
    pub foundation_class: String,
    pub water_depth_m: f64,
    pub hub_height_m: f64,
    pub pile_diameter_m: f64,
    pub wall_thickness_mm: f64,
    pub embedment_depth_m: f64,
    pub sig_wave_height_m: f64,
    pub wave_period_s: f64,
    pub rotor_thrust_kn: f64,
    pub steel_yield_mpa: f64,
    pub soil_undrained_su_kpa: f64,
    #[serde(default)]
    pub locked: bool,
}

fn ow_thresholds(class: &str) -> Result<(f64, f64, f64), (StatusCode, String)> {
    match class {
        "monopile_fixed" => Ok((1.50, 0.85, 0.22)),
        "jacket_suction_bucket" => Ok((1.50, 0.85, 0.25)),
        "gravity_base_offshore" => Ok((1.60, 0.80, 0.22)),
        "floating_spar_anchor" => Ok((1.65, 0.80, 0.15)),
        other => Err((
            StatusCode::BAD_REQUEST,
            format!(
                "invalid foundation_class '{other}'; expected monopile_fixed|jacket_suction_bucket|gravity_base_offshore|floating_spar_anchor"
            ),
        )),
    }
}

/// Linear Airy wave dispersion relation `omega^2 = g * k * tanh(k * d)` solved via Newton-Raphson.
fn solve_wave_number(omega: f64, depth: f64) -> f64 {
    let g = 9.80665_f64;
    let mut k = (omega * omega / g).max(1e-4);
    for _ in 0..12 {
        let kd = (k * depth).min(50.0);
        let th = kd.tanh();
        let sech2 = 1.0 - th * th;
        let f = g * k * th - omega * omega;
        let df = g * (th + kd * sech2);
        if df.abs() < 1e-12 {
            break;
        }
        let next = (k - f / df).max(1e-5);
        if (next - k).abs() < 1e-9 {
            k = next;
            break;
        }
        k = next;
    }
    k
}

pub fn compute_offshore_monopile(id: u32, req: CreateOffshoreMonopileRequest) -> Result<OffshoreMonopileRecord, (StatusCode, String)> {
    let name = validate_name(&req.name, "name")?;
    let (min_fs_ot, max_dc, min_fnat) = ow_thresholds(&req.foundation_class)?;
    let d_w = validate_range(req.water_depth_m, 10.0, 150.0, "water_depth_m")?;
    let h_hub = validate_range(req.hub_height_m, 60.0, 220.0, "hub_height_m")?;
    let d_p = validate_range(req.pile_diameter_m, 3.0, 12.0, "pile_diameter_m")?;
    let t_mm = validate_range(req.wall_thickness_mm, 25.0, 150.0, "wall_thickness_mm")?;
    let l_emb = validate_range(req.embedment_depth_m, 10.0, 80.0, "embedment_depth_m")?;
    let h_s = validate_range(req.sig_wave_height_m, 1.0, 20.0, "sig_wave_height_m")?;
    let t_p = validate_range(req.wave_period_s, 4.0, 20.0, "wave_period_s")?;
    let f_rotor = validate_range(req.rotor_thrust_kn, 500.0, 6000.0, "rotor_thrust_kn")?;
    let fy = validate_range(req.steel_yield_mpa, 275.0, 550.0, "steel_yield_mpa")?;
    let su = validate_range(req.soil_undrained_su_kpa, 15.0, 400.0, "soil_undrained_su_kpa")?;

    let pi = std::f64::consts::PI;
    let rho_sw = 1025.0_f64;
    let omega = 2.0 * pi / t_p;
    let k = solve_wave_number(omega, d_w);
    let kd = (k * d_w).min(50.0);
    let th_kd = kd.tanh().max(0.15);
    let u_max = (pi * h_s / t_p) / th_kd;
    let a_max = (2.0 * pi * pi * h_s / (t_p * t_p)) / th_kd;

    // Exact Airy linear wave depth-decay integrals over [0, d_w] in 90-deg quadrature:
    //   drag_fac  = 1/(2 cosh^2(kd)) + tanh(kd)/(2 kd)
    //   inert_fac = tanh(kd)/kd
    //   z_inert   = d_w * [1 - (cosh(kd) - 1)/(kd sinh(kd))]
    let (drag_fac, inert_fac, z_inert_frac) = if kd > 25.0 {
        (0.5 / kd, 1.0 / kd, 1.0 - 1.0 / kd)
    } else {
        let th = kd.tanh();
        let ch = kd.cosh();
        let sh = kd.sinh();
        (1.0 / (2.0 * ch * ch) + th / (2.0 * kd), th / kd, 1.0 - (ch - 1.0) / (kd * sh))
    };
    let f_drag_n = 0.5 * rho_sw * 0.70 * d_p * u_max * u_max * (drag_fac * d_w);
    let f_inert_n = rho_sw * 2.0 * (pi * d_p * d_p / 4.0) * a_max * (inert_fac * d_w);
    let f_wave_kn = f_drag_n.hypot(f_inert_n) / 1000.0;

    let l_tot = d_w + h_hub;
    let m_mudline = f_rotor * l_tot + f_wave_kn * (z_inert_frac * d_w);

    let t_m = t_mm / 1000.0;
    let d_i = (d_p - 2.0 * t_m).max(0.5);
    let z_p = (d_p.powi(3) - d_i.powi(3)) / 6.0;
    let phi_mp = 0.90 * z_p * (fy * 1000.0);
    let dc_ratio = m_mudline / phi_mp;

    // Exact Broms (1964) short rigid free-head pile equilibrium in uniform clay (p_u = 9*s_u*D below 1.5*D):
    //   H_u = p_u * (sqrt((2*e_eff + l_eff)^2 + l_eff^2) - (2*e_eff + l_eff)), M_soil = H_u * e_load
    let l_eff = (l_emb - 1.5 * d_p).max(1.0);
    let h_total = f_rotor + f_wave_kn;
    let e_load = m_mudline / h_total;
    let e_eff = e_load + 1.5 * d_p;
    let p_u = 9.0 * su * d_p;
    let x_b = 2.0 * e_eff + l_eff;
    let h_u = p_u * ((x_b * x_b + l_eff * l_eff).sqrt() - x_b);
    let m_soil = h_u * e_load;
    let fs_ot = (m_soil / m_mudline).min(99.99);

    // First bending natural frequency (cantilever Rayleigh model, E = 210 GPa)
    let e_steel = 210.0e9_f64;
    let i_sec = pi * (d_p.powi(4) - d_i.powi(4)) / 64.0;
    let m_rna_kg = (f_rotor / 2.5).max(200.0) * 1000.0;
    let f_nat = (1.0 / (2.0 * pi)) * (3.0 * e_steel * i_sec / (m_rna_kg * l_tot.powi(3))).sqrt();

    let dnv_compliant = dc_ratio <= max_dc && fs_ot >= min_fs_ot && f_nat >= min_fnat;

    Ok(OffshoreMonopileRecord {
        id,
        name,
        foundation_class: req.foundation_class,
        water_depth_m: round2(d_w),
        hub_height_m: round2(h_hub),
        pile_diameter_m: round2(d_p),
        wall_thickness_mm: round2(t_mm),
        embedment_depth_m: round2(l_emb),
        sig_wave_height_m: round2(h_s),
        wave_period_s: round2(t_p),
        rotor_thrust_kn: round2(f_rotor),
        steel_yield_mpa: round2(fy),
        soil_undrained_su_kpa: round2(su),
        morison_wave_force_kn: round2(f_wave_kn),
        mudline_moment_knm: round2(m_mudline),
        mudline_dc_ratio: round4(dc_ratio),
        geotech_overturning_fs: round3(fs_ot),
        natural_freq_hz: round4(f_nat),
        dnv_compliant,
        locked: req.locked,
    })
}

pub(crate) fn list_offshore_monopiles_inner(state: &StudioState) -> Result<Vec<OffshoreMonopileRecord>, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| lock_err("catalog"))?;
    Ok(cat.offshore_monopiles.clone())
}

pub(crate) fn create_offshore_monopile_inner(
    state: &StudioState,
    req: CreateOffshoreMonopileRequest,
) -> Result<OffshoreMonopileRecord, (StatusCode, String)> {
    let mut rec = compute_offshore_monopile(0, req)?;
    let mut hist = state.history.write().map_err(|_| lock_err("history"))?;
    let mut cat = state.catalog.write().map_err(|_| lock_err("catalog"))?;
    if cat.offshore_monopiles.len() >= MAX_PHASE96_ITEMS {
        return Err((StatusCode::BAD_REQUEST, format!("offshore monopile cap ({MAX_PHASE96_ITEMS}) reached")));
    }
    let next_id = cat
        .offshore_monopiles
        .iter()
        .map(|r| r.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "offshore monopile id overflow".to_string()))?;
    rec.id = next_id;
    let before = cat.offshore_monopiles.clone();
    cat.offshore_monopiles.push(rec.clone());
    let after = cat.offshore_monopiles.clone();
    hist.push_undo(StudioCommand::OffshoreMonopilesChanged { before, after });
    Ok(rec)
}

pub(crate) fn delete_offshore_monopile_inner(
    state: &StudioState,
    id: u32,
    role: Role,
) -> Result<OffshoreMonopileRecord, (StatusCode, String)> {
    if id == 0 {
        return Err((StatusCode::BAD_REQUEST, "id must be >= 1".to_string()));
    }
    let mut hist = state.history.write().map_err(|_| lock_err("history"))?;
    let mut cat = state.catalog.write().map_err(|_| lock_err("catalog"))?;
    let idx = cat
        .offshore_monopiles
        .iter()
        .position(|r| r.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("offshore monopile {id} not found")))?;
    if cat.offshore_monopiles[idx].locked && role != Role::Admin {
        return Err((StatusCode::CONFLICT, format!("offshore monopile {id} is locked; Admin role required")));
    }
    let before = cat.offshore_monopiles.clone();
    let removed = cat.offshore_monopiles.remove(idx);
    let after = cat.offshore_monopiles.clone();
    hist.push_undo(StudioCommand::OffshoreMonopilesChanged { before, after });
    Ok(removed)
}

pub(crate) async fn api_list_offshore_monopiles(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let items = list_offshore_monopiles_inner(&state)?;
    Ok((StatusCode::OK, Json(json!({ "count": items.len(), "items": items }))))
}

pub(crate) async fn api_create_offshore_monopile(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateOffshoreMonopileRequest>,
) -> Result<(StatusCode, Json<OffshoreMonopileRecord>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let rec = create_offshore_monopile_inner(&state, req)?;
    Ok((StatusCode::CREATED, Json(rec)))
}

pub(crate) async fn api_delete_offshore_monopile(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let (_actor, role) = require_studio_role_with_member_role(&state, &headers, Role::Editor)?;
    let removed = delete_offshore_monopile_inner(&state, id, role)?;
    Ok((StatusCode::OK, Json(json!({ "deleted": removed }))))
}

// ============================================================================
// 2. SP #290: Subsea Pipeline Wall, Collapse & On-Bottom Stability (DNV-ST-F101)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SubseaPipelineRecord {
    pub id: u32,
    pub name: String,
    pub service_class: String,
    pub outer_diameter_mm: f64,
    pub wall_thickness_mm: f64,
    pub water_depth_m: f64,
    pub internal_pressure_mpa: f64,
    pub steel_smys_mpa: f64,
    pub concrete_coating_mm: f64,
    pub seabed_current_ms: f64,
    pub soil_friction_mu: f64,
    pub external_pressure_mpa: f64,
    pub collapse_pressure_mpa: f64,
    pub burst_dc_ratio: f64,
    pub collapse_dc_ratio: f64,
    pub on_bottom_stability_fs: f64,
    pub dnv_f101_compliant: bool,
    pub locked: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateSubseaPipelineRequest {
    pub name: String,
    pub service_class: String,
    pub outer_diameter_mm: f64,
    pub wall_thickness_mm: f64,
    pub water_depth_m: f64,
    pub internal_pressure_mpa: f64,
    pub steel_smys_mpa: f64,
    pub concrete_coating_mm: f64,
    pub seabed_current_ms: f64,
    pub soil_friction_mu: f64,
    #[serde(default)]
    pub locked: bool,
}

fn sp_thresholds(service: &str) -> Result<(f64, f64, f64, f64), (StatusCode, String)> {
    match service {
        "export_gas_trunkline" => Ok((1.15, 1.308, 0.72, 1.20)),
        "oil_flowline_infield" => Ok((1.15, 1.138, 0.77, 1.15)),
        "water_injection_line" => Ok((1.15, 1.046, 0.80, 1.10)),
        "co2_sequestration_subsea" => Ok((1.15, 1.308, 0.72, 1.25)),
        other => Err((
            StatusCode::BAD_REQUEST,
            format!(
                "invalid service_class '{other}'; expected export_gas_trunkline|oil_flowline_infield|water_injection_line|co2_sequestration_subsea"
            ),
        )),
    }
}

/// DNV-ST-F101 combined elastic-plastic collapse pressure `p_c` via bisection on `(0, min(p_el, p_p))`.
fn solve_dnv_collapse_pressure(p_el: f64, p_p: f64, od_over_t: f64) -> f64 {
    let f0 = 0.005_f64; // standard DNV-ST-F101 ovality
    let mut lo = 0.0_f64;
    let mut hi = p_el.min(p_p);
    for _ in 0..48 {
        let mid = 0.5 * (lo + hi);
        // g(p) = (p - p_el)(p^2 - p_p^2) - p * p_el * p_p * f0 * (D/t); g(0) = p_el*p_p^2 > 0, g(hi) < 0
        let g = (mid - p_el) * (mid * mid - p_p * p_p) - mid * p_el * p_p * f0 * od_over_t;
        if g > 0.0 {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    0.5 * (lo + hi)
}

pub fn compute_subsea_pipeline(id: u32, req: CreateSubseaPipelineRequest) -> Result<SubseaPipelineRecord, (StatusCode, String)> {
    let name = validate_name(&req.name, "name")?;
    let (gamma_m, gamma_sc, allow_hoop_frac, min_obs_fs) = sp_thresholds(&req.service_class)?;
    let od = validate_range(req.outer_diameter_mm, 150.0, 1500.0, "outer_diameter_mm")?;
    // Range invariant: max(2 * t) = 120 mm < 150 mm = min(od), so inner diameter (od - 2*t) >= 30 mm > 0.
    let t = validate_range(req.wall_thickness_mm, 6.0, 60.0, "wall_thickness_mm")?;
    let depth = validate_range(req.water_depth_m, 10.0, 3000.0, "water_depth_m")?;
    let p_i = validate_range(req.internal_pressure_mpa, 0.5, 40.0, "internal_pressure_mpa")?;
    let smys = validate_range(req.steel_smys_mpa, 310.0, 555.0, "steel_smys_mpa")?;
    let t_conc = validate_range(req.concrete_coating_mm, 0.0, 150.0, "concrete_coating_mm")?;
    let u_curr = validate_range(req.seabed_current_ms, 0.05, 3.0, "seabed_current_ms")?;
    let mu = validate_range(req.soil_friction_mu, 0.20, 0.90, "soil_friction_mu")?;

    let g = 9.80665_f64;
    let rho_sw = 1025.0_f64;
    let p_e = rho_sw * g * depth / 1.0e6;
    let sigma_hoop = pipe_hoop_stress_mpa(p_i, p_e, od, t);
    let burst_dc = sigma_hoop / (allow_hoop_frac * smys);

    let e_steel_mpa = 207_000.0_f64;
    let nu = 0.30_f64;
    let t_over_d = t / od;
    let alpha_fab = 0.85_f64; // DNV-ST-F101 Table 5-4 UOE welded pipe fabrication factor
    let p_el = 2.0 * e_steel_mpa * t_over_d.powi(3) / (1.0 - nu * nu);
    let p_p = 2.0 * smys * alpha_fab * t_over_d;
    let p_c = solve_dnv_collapse_pressure(p_el, p_p, od / t);
    let collapse_dc = (p_e * gamma_m * gamma_sc) / p_c.max(1e-6);

    // On-bottom submerged weight & Morison drag/lift
    let pi = std::f64::consts::PI;
    let d_o_m = od / 1000.0;
    let d_i_m = (od - 2.0 * t) / 1000.0;
    let d_coat_m = (od + 2.0 * t_conc) / 1000.0;
    let a_steel = pi * (d_o_m * d_o_m - d_i_m * d_i_m) / 4.0;
    let a_conc = pi * (d_coat_m * d_coat_m - d_o_m * d_o_m) / 4.0;
    let a_disp = pi * d_coat_m * d_coat_m / 4.0;
    let w_sub_n = (a_steel * 7850.0 + a_conc * 2400.0 - a_disp * rho_sw) * g;
    let f_drag = 0.5 * rho_sw * 0.70 * d_coat_m * u_curr * u_curr;
    let f_lift = 0.5 * rho_sw * 0.90 * d_coat_m * u_curr * u_curr;
    let obs_fs = if f_drag > 0.0 { (mu * (w_sub_n - f_lift).max(0.0) / f_drag).min(99.99) } else { 99.99 };

    let dnv_f101_compliant = burst_dc <= 1.0 && collapse_dc <= 1.0 && obs_fs >= min_obs_fs;

    Ok(SubseaPipelineRecord {
        id,
        name,
        service_class: req.service_class,
        outer_diameter_mm: round2(od),
        wall_thickness_mm: round2(t),
        water_depth_m: round2(depth),
        internal_pressure_mpa: round2(p_i),
        steel_smys_mpa: round2(smys),
        concrete_coating_mm: round2(t_conc),
        seabed_current_ms: round3(u_curr),
        soil_friction_mu: round3(mu),
        external_pressure_mpa: round3(p_e),
        collapse_pressure_mpa: round3(p_c),
        burst_dc_ratio: round4(burst_dc),
        collapse_dc_ratio: round4(collapse_dc),
        on_bottom_stability_fs: round3(obs_fs),
        dnv_f101_compliant,
        locked: req.locked,
    })
}

pub(crate) fn list_subsea_pipelines_inner(state: &StudioState) -> Result<Vec<SubseaPipelineRecord>, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| lock_err("catalog"))?;
    Ok(cat.subsea_pipelines.clone())
}

pub(crate) fn create_subsea_pipeline_inner(
    state: &StudioState,
    req: CreateSubseaPipelineRequest,
) -> Result<SubseaPipelineRecord, (StatusCode, String)> {
    let mut rec = compute_subsea_pipeline(0, req)?;
    let mut hist = state.history.write().map_err(|_| lock_err("history"))?;
    let mut cat = state.catalog.write().map_err(|_| lock_err("catalog"))?;
    if cat.subsea_pipelines.len() >= MAX_PHASE96_ITEMS {
        return Err((StatusCode::BAD_REQUEST, format!("subsea pipeline cap ({MAX_PHASE96_ITEMS}) reached")));
    }
    let next_id = cat
        .subsea_pipelines
        .iter()
        .map(|r| r.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "subsea pipeline id overflow".to_string()))?;
    rec.id = next_id;
    let before = cat.subsea_pipelines.clone();
    cat.subsea_pipelines.push(rec.clone());
    let after = cat.subsea_pipelines.clone();
    hist.push_undo(StudioCommand::SubseaPipelinesChanged { before, after });
    Ok(rec)
}

pub(crate) fn delete_subsea_pipeline_inner(state: &StudioState, id: u32, role: Role) -> Result<SubseaPipelineRecord, (StatusCode, String)> {
    if id == 0 {
        return Err((StatusCode::BAD_REQUEST, "id must be >= 1".to_string()));
    }
    let mut hist = state.history.write().map_err(|_| lock_err("history"))?;
    let mut cat = state.catalog.write().map_err(|_| lock_err("catalog"))?;
    let idx = cat
        .subsea_pipelines
        .iter()
        .position(|r| r.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("subsea pipeline {id} not found")))?;
    if cat.subsea_pipelines[idx].locked && role != Role::Admin {
        return Err((StatusCode::CONFLICT, format!("subsea pipeline {id} is locked; Admin role required")));
    }
    let before = cat.subsea_pipelines.clone();
    let removed = cat.subsea_pipelines.remove(idx);
    let after = cat.subsea_pipelines.clone();
    hist.push_undo(StudioCommand::SubseaPipelinesChanged { before, after });
    Ok(removed)
}

pub(crate) async fn api_list_subsea_pipelines(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let items = list_subsea_pipelines_inner(&state)?;
    Ok((StatusCode::OK, Json(json!({ "count": items.len(), "items": items }))))
}

pub(crate) async fn api_create_subsea_pipeline(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateSubseaPipelineRequest>,
) -> Result<(StatusCode, Json<SubseaPipelineRecord>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let rec = create_subsea_pipeline_inner(&state, req)?;
    Ok((StatusCode::CREATED, Json(rec)))
}

pub(crate) async fn api_delete_subsea_pipeline(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let (_actor, role) = require_studio_role_with_member_role(&state, &headers, Role::Editor)?;
    let removed = delete_subsea_pipeline_inner(&state, id, role)?;
    Ok((StatusCode::OK, Json(json!({ "deleted": removed }))))
}

// ============================================================================
// 3. GT #291: Binary / Flash Geothermal Power Plant & API 5CT Wellbore Casing
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct GeothermalPlantRecord {
    pub id: u32,
    pub name: String,
    pub cycle_type: String,
    pub well_depth_m: f64,
    pub reservoir_temp_c: f64,
    pub reinjection_temp_c: f64,
    pub mass_flow_kg_s: f64,
    pub wellhead_pressure_mpa: f64,
    pub casing_od_mm: f64,
    pub casing_thickness_mm: f64,
    pub casing_yield_mpa: f64,
    pub ambient_temp_c: f64,
    pub brine_thermal_mw: f64,
    pub carnot_efficiency_pct: f64,
    pub net_thermal_efficiency_pct: f64,
    pub net_electrical_mw: f64,
    pub casing_hoop_stress_mpa: f64,
    pub casing_dc_ratio: f64,
    pub geothermal_compliant: bool,
    pub locked: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateGeothermalPlantRequest {
    pub name: String,
    pub cycle_type: String,
    pub well_depth_m: f64,
    pub reservoir_temp_c: f64,
    pub reinjection_temp_c: f64,
    pub mass_flow_kg_s: f64,
    pub wellhead_pressure_mpa: f64,
    pub casing_od_mm: f64,
    pub casing_thickness_mm: f64,
    pub casing_yield_mpa: f64,
    pub ambient_temp_c: f64,
    #[serde(default)]
    pub locked: bool,
}

fn gt_params(cycle: &str) -> Result<(f64, f64, f64, f64), (StatusCode, String)> {
    // (utilization_factor, min_net_eff_pct, min_reinj_c, max_casing_dc)
    match cycle {
        "binary_orc" => Ok((0.42, 10.0, 65.0, 0.80)),
        "single_flash_steam" => Ok((0.48, 14.0, 90.0, 0.80)),
        "double_flash_steam" => Ok((0.56, 17.0, 85.0, 0.80)),
        "egs_closed_loop" => Ok((0.44, 11.0, 60.0, 0.75)),
        other => Err((
            StatusCode::BAD_REQUEST,
            format!("invalid cycle_type '{other}'; expected binary_orc|single_flash_steam|double_flash_steam|egs_closed_loop"),
        )),
    }
}

pub fn compute_geothermal_plant(id: u32, req: CreateGeothermalPlantRequest) -> Result<GeothermalPlantRecord, (StatusCode, String)> {
    let name = validate_name(&req.name, "name")?;
    let (util_fac, min_eff_pct, min_reinj_c, max_casing_dc) = gt_params(&req.cycle_type)?;
    let depth = validate_range(req.well_depth_m, 500.0, 6000.0, "well_depth_m")?;
    let t_res = validate_range(req.reservoir_temp_c, 90.0, 350.0, "reservoir_temp_c")?;
    let t_inj = validate_range(req.reinjection_temp_c, 40.0, 180.0, "reinjection_temp_c")?;
    if t_inj >= t_res {
        return Err((StatusCode::BAD_REQUEST, "reinjection_temp_c must be < reservoir_temp_c".to_string()));
    }
    let m_dot = validate_range(req.mass_flow_kg_s, 10.0, 500.0, "mass_flow_kg_s")?;
    let p_wh = validate_range(req.wellhead_pressure_mpa, 0.5, 25.0, "wellhead_pressure_mpa")?;
    let od = validate_range(req.casing_od_mm, 139.7, 406.4, "casing_od_mm")?;
    let t_cas = validate_range(req.casing_thickness_mm, 6.0, 25.0, "casing_thickness_mm")?;
    let fy_cas = validate_range(req.casing_yield_mpa, 379.0, 758.0, "casing_yield_mpa")?;
    let t_amb = validate_range(req.ambient_temp_c, -10.0, 45.0, "ambient_temp_c")?;

    // Brine thermal duty and T_res-basis Carnot utilization factor convention (IEC / ASME)
    let cp_brine = 4.18_f64; // kJ/(kg·K)
    let q_th_mw = m_dot * cp_brine * (t_res - t_inj) / 1000.0;
    let eta_carnot = (1.0 - (t_amb + 273.15) / (t_res + 273.15)).clamp(0.0, 0.99);
    let eta_net = eta_carnot * util_fac;
    let p_elec_mw = q_th_mw * eta_net;

    // API 5CT wellhead-pressure burst check with 12.5% minimum-wall manufacturing tolerance (0.875 * t_cas)
    let t_min = 0.875 * t_cas;
    let sigma_cas = pipe_hoop_stress_mpa(p_wh, 0.0, od, t_min);
    let casing_dc = sigma_cas / fy_cas;

    let geothermal_compliant = (eta_net * 100.0) >= min_eff_pct && t_inj >= min_reinj_c && casing_dc <= max_casing_dc;

    Ok(GeothermalPlantRecord {
        id,
        name,
        cycle_type: req.cycle_type,
        well_depth_m: round2(depth),
        reservoir_temp_c: round2(t_res),
        reinjection_temp_c: round2(t_inj),
        mass_flow_kg_s: round2(m_dot),
        wellhead_pressure_mpa: round2(p_wh),
        casing_od_mm: round2(od),
        casing_thickness_mm: round2(t_cas),
        casing_yield_mpa: round2(fy_cas),
        ambient_temp_c: round2(t_amb),
        brine_thermal_mw: round2(q_th_mw),
        carnot_efficiency_pct: round2(eta_carnot * 100.0),
        net_thermal_efficiency_pct: round2(eta_net * 100.0),
        net_electrical_mw: round2(p_elec_mw),
        casing_hoop_stress_mpa: round2(sigma_cas),
        casing_dc_ratio: round4(casing_dc),
        geothermal_compliant,
        locked: req.locked,
    })
}

pub(crate) fn list_geothermal_plants_inner(state: &StudioState) -> Result<Vec<GeothermalPlantRecord>, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| lock_err("catalog"))?;
    Ok(cat.geothermal_plants.clone())
}

pub(crate) fn create_geothermal_plant_inner(
    state: &StudioState,
    req: CreateGeothermalPlantRequest,
) -> Result<GeothermalPlantRecord, (StatusCode, String)> {
    let mut rec = compute_geothermal_plant(0, req)?;
    let mut hist = state.history.write().map_err(|_| lock_err("history"))?;
    let mut cat = state.catalog.write().map_err(|_| lock_err("catalog"))?;
    if cat.geothermal_plants.len() >= MAX_PHASE96_ITEMS {
        return Err((StatusCode::BAD_REQUEST, format!("geothermal plant cap ({MAX_PHASE96_ITEMS}) reached")));
    }
    let next_id = cat
        .geothermal_plants
        .iter()
        .map(|r| r.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "geothermal plant id overflow".to_string()))?;
    rec.id = next_id;
    let before = cat.geothermal_plants.clone();
    cat.geothermal_plants.push(rec.clone());
    let after = cat.geothermal_plants.clone();
    hist.push_undo(StudioCommand::GeothermalPlantsChanged { before, after });
    Ok(rec)
}

pub(crate) fn delete_geothermal_plant_inner(
    state: &StudioState,
    id: u32,
    role: Role,
) -> Result<GeothermalPlantRecord, (StatusCode, String)> {
    if id == 0 {
        return Err((StatusCode::BAD_REQUEST, "id must be >= 1".to_string()));
    }
    let mut hist = state.history.write().map_err(|_| lock_err("history"))?;
    let mut cat = state.catalog.write().map_err(|_| lock_err("catalog"))?;
    let idx = cat
        .geothermal_plants
        .iter()
        .position(|r| r.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("geothermal plant {id} not found")))?;
    if cat.geothermal_plants[idx].locked && role != Role::Admin {
        return Err((StatusCode::CONFLICT, format!("geothermal plant {id} is locked; Admin role required")));
    }
    let before = cat.geothermal_plants.clone();
    let removed = cat.geothermal_plants.remove(idx);
    let after = cat.geothermal_plants.clone();
    hist.push_undo(StudioCommand::GeothermalPlantsChanged { before, after });
    Ok(removed)
}

pub(crate) async fn api_list_geothermal_plants(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let items = list_geothermal_plants_inner(&state)?;
    Ok((StatusCode::OK, Json(json!({ "count": items.len(), "items": items }))))
}

pub(crate) async fn api_create_geothermal_plant(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateGeothermalPlantRequest>,
) -> Result<(StatusCode, Json<GeothermalPlantRecord>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let rec = create_geothermal_plant_inner(&state, req)?;
    Ok((StatusCode::CREATED, Json(rec)))
}

pub(crate) async fn api_delete_geothermal_plant(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let (_actor, role) = require_studio_role_with_member_role(&state, &headers, Role::Editor)?;
    let removed = delete_geothermal_plant_inner(&state, id, role)?;
    Ok((StatusCode::OK, Json(json!({ "deleted": removed }))))
}

// ============================================================================
// MCP Tool Dispatchers (OW #289, SP #290, GT #291)
// ============================================================================

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct McpListArgs {}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct McpDeleteArgs {
    id: u32,
}

fn require_editor(role: Role, op: &str) -> Result<(), (StatusCode, String)> {
    if matches!(role, Role::Editor | Role::Admin) {
        Ok(())
    } else {
        Err((StatusCode::FORBIDDEN, format!("{op} requires Editor or Admin role")))
    }
}

fn strip_action_field(args: Value) -> Result<(String, Value), (StatusCode, String)> {
    let mut map = match args {
        Value::Object(m) => m,
        _ => return Err((StatusCode::BAD_REQUEST, "arguments must be a JSON object".to_string())),
    };
    let action = map
        .get("action")
        .and_then(Value::as_str)
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "missing string 'action'".to_string()))?
        .to_string();
    map.remove("action");
    Ok((action, Value::Object(map)))
}

pub(crate) fn mcp_manage_offshore_monopile(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let (action, rest) = strip_action_field(args)?;
    match action.as_str() {
        "list" => {
            let _: McpListArgs = serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            let items = list_offshore_monopiles_inner(state)?;
            Ok(json!({ "count": items.len(), "items": items }))
        }
        "create" => {
            require_editor(role, "create offshore monopile")?;
            let req: CreateOffshoreMonopileRequest = serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            let rec = create_offshore_monopile_inner(state, req)?;
            serde_json::to_value(rec).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        }
        "delete" => {
            require_editor(role, "delete offshore monopile")?;
            let del: McpDeleteArgs = serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            let removed = delete_offshore_monopile_inner(state, del.id, role)?;
            Ok(json!({ "deleted": removed }))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{other}'; expected list|create|delete"))),
    }
}

pub(crate) fn mcp_manage_subsea_pipeline(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let (action, rest) = strip_action_field(args)?;
    match action.as_str() {
        "list" => {
            let _: McpListArgs = serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            let items = list_subsea_pipelines_inner(state)?;
            Ok(json!({ "count": items.len(), "items": items }))
        }
        "create" => {
            require_editor(role, "create subsea pipeline")?;
            let req: CreateSubseaPipelineRequest = serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            let rec = create_subsea_pipeline_inner(state, req)?;
            serde_json::to_value(rec).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        }
        "delete" => {
            require_editor(role, "delete subsea pipeline")?;
            let del: McpDeleteArgs = serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            let removed = delete_subsea_pipeline_inner(state, del.id, role)?;
            Ok(json!({ "deleted": removed }))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{other}'; expected list|create|delete"))),
    }
}

pub(crate) fn mcp_manage_geothermal_plant(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let (action, rest) = strip_action_field(args)?;
    match action.as_str() {
        "list" => {
            let _: McpListArgs = serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            let items = list_geothermal_plants_inner(state)?;
            Ok(json!({ "count": items.len(), "items": items }))
        }
        "create" => {
            require_editor(role, "create geothermal plant")?;
            let req: CreateGeothermalPlantRequest = serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            let rec = create_geothermal_plant_inner(state, req)?;
            serde_json::to_value(rec).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        }
        "delete" => {
            require_editor(role, "delete geothermal plant")?;
            let del: McpDeleteArgs = serde_json::from_value(rest).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            let removed = delete_geothermal_plant_inner(state, del.id, role)?;
            Ok(json!({ "deleted": removed }))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported action '{other}'; expected list|create|delete"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phase96_unit_airy_dispersion_and_dnv_collapse_accuracy() {
        let omega = 2.0 * std::f64::consts::PI / 10.0;
        let d = 35.0;
        let k = solve_wave_number(omega, d);
        let residual = (9.80665 * k * (k * d).tanh() - omega * omega).abs();
        assert!(residual < 1e-8, "Airy dispersion residual too high: {residual}");

        let p_el = 20.0;
        let p_p = 30.0;
        let p_c = solve_dnv_collapse_pressure(p_el, p_p, 32.0);
        assert!(p_c > 0.0 && p_c < p_el);
        let g = (p_c - p_el) * (p_c * p_c - p_p * p_p) - p_c * p_el * p_p * 0.005 * 32.0;
        assert!(g.abs() < 1e-6, "DNV-ST-F101 collapse residual too high: {g}");
    }

    #[test]
    fn phase96_unit_lame_vs_barlow_and_nan_inf_rejected() {
        let barlow = pipe_hoop_stress_mpa(10.0, 0.0, 1000.0, 20.0);
        assert!((barlow - 250.0).abs() < 1e-6);
        let lame = pipe_hoop_stress_mpa(10.0, 0.0, 200.0, 20.0);
        let expected_lame = 10.0 * (100.0_f64.powi(2) + 80.0_f64.powi(2)) / (100.0_f64.powi(2) - 80.0_f64.powi(2));
        assert!((lame - expected_lame).abs() < 1e-6, "exact Lamé inner-wall stress mismatch: got {lame}, expected {expected_lame}");
        assert!(lame > 40.0 && lame < 50.0, "Lamé must sit between ID Barlow (40) and OD Barlow (50) for D/t=10");
        // Two-pressure Lamé with p_i == p_e yields hydrostatic compression (-p_e), clamped to 0.0 for burst tension
        assert_eq!(pipe_hoop_stress_mpa(10.0, 10.0, 200.0, 20.0), 0.0);
        let lame_2p = pipe_hoop_stress_mpa(15.0, 5.0, 200.0, 20.0);
        let expected_2p =
            (15.0 * (100.0_f64.powi(2) + 80.0_f64.powi(2)) - 2.0 * 5.0 * 100.0_f64.powi(2)) / (100.0_f64.powi(2) - 80.0_f64.powi(2));
        assert!((lame_2p - expected_2p).abs() < 1e-6, "two-pressure Lamé mismatch: {lame_2p} vs {expected_2p}");

        // Verify Broms (1964) short rigid pile equilibrium in compute_offshore_monopile
        let ok_ow = compute_offshore_monopile(
            1,
            CreateOffshoreMonopileRequest {
                name: "Broms-Check".into(),
                foundation_class: "monopile_fixed".into(),
                water_depth_m: 35.0,
                hub_height_m: 115.0,
                pile_diameter_m: 9.0,
                wall_thickness_mm: 95.0,
                embedment_depth_m: 42.0,
                sig_wave_height_m: 8.5,
                wave_period_s: 11.0,
                rotor_thrust_kn: 2200.0,
                steel_yield_mpa: 355.0,
                soil_undrained_su_kpa: 110.0,
                locked: false,
            },
        )
        .expect("valid OW");
        let l_eff = 42.0 - 1.5 * 9.0;
        let p_u = 9.0 * 110.0 * 9.0;
        let h_tot = 2200.0 + ok_ow.morison_wave_force_kn;
        let h_u = ok_ow.geotech_overturning_fs * h_tot;
        let z_r = 0.5 * (l_eff + h_u / p_u);
        assert!(z_r > 0.0 && z_r < l_eff, "Broms rotation point z_r={z_r} must lie inside (0, {l_eff})");
        // Verify moment equilibrium about mudline: H_u * e = p_u * [(l_eff - z_r)*(1.5D + (l_eff+z_r)/2) - z_r*(1.5D + z_r/2)]
        let m_applied_ult = ok_ow.geotech_overturning_fs * ok_ow.mudline_moment_knm;
        let m_soil_eq = p_u * ((l_eff - z_r) * (1.5 * 9.0 + 0.5 * (l_eff + z_r)) - z_r * (1.5 * 9.0 + 0.5 * z_r));
        assert!(
            ((m_applied_ult - m_soil_eq) / m_soil_eq).abs() < 1e-2,
            "Broms moment equilibrium mismatch: {m_applied_ult} vs {m_soil_eq}"
        );

        let bad_ow = CreateOffshoreMonopileRequest {
            name: "NaN-MP".into(),
            foundation_class: "monopile_fixed".into(),
            water_depth_m: f64::NAN,
            hub_height_m: 115.0,
            pile_diameter_m: 9.0,
            wall_thickness_mm: 95.0,
            embedment_depth_m: 42.0,
            sig_wave_height_m: 8.5,
            wave_period_s: 11.0,
            rotor_thrust_kn: 2200.0,
            steel_yield_mpa: 355.0,
            soil_undrained_su_kpa: 110.0,
            locked: false,
        };
        assert!(compute_offshore_monopile(1, bad_ow).is_err());

        let bad_sp = CreateSubseaPipelineRequest {
            name: "Inf-SP".into(),
            service_class: "export_gas_trunkline".into(),
            outer_diameter_mm: f64::INFINITY,
            wall_thickness_mm: 28.0,
            water_depth_m: 180.0,
            internal_pressure_mpa: 14.5,
            steel_smys_mpa: 450.0,
            concrete_coating_mm: 75.0,
            seabed_current_ms: 0.85,
            soil_friction_mu: 0.60,
            locked: false,
        };
        assert!(compute_subsea_pipeline(1, bad_sp).is_err());

        let bad_gt = CreateGeothermalPlantRequest {
            name: "NegInf-GT".into(),
            cycle_type: "binary_orc".into(),
            well_depth_m: f64::NEG_INFINITY,
            reservoir_temp_c: 210.0,
            reinjection_temp_c: 85.0,
            mass_flow_kg_s: 140.0,
            wellhead_pressure_mpa: 3.5,
            casing_od_mm: 244.5,
            casing_thickness_mm: 12.0,
            casing_yield_mpa: 552.0,
            ambient_temp_c: 15.0,
            locked: false,
        };
        assert!(compute_geothermal_plant(1, bad_gt).is_err());
    }
}
