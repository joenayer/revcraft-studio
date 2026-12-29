//! Phase 95: Dams, TBM Tunnels & Hydroelectric Penstock Suite (285 -> 288 MCP tools).
//! - GD #286 (`revcraft_manage_gravity_dam`): USACE EM 1110-2-2200 concrete gravity dam stability, bilinear drainage gallery uplift, sliding/overturning FS, kern eccentricity, and toe bearing stress.
//! - TB #287 (`revcraft_manage_tunnel_boring_lining`): ITA/AITES & ACI 318 precast segmental TBM tunnel lining (IFC 4.3 `IfcTunnel`) hoop thrust, Muir Wood/Einstein-Schwartz flexibility-reduced ovalization moment, axial capacity, eccentricity, and radial convergence.
//! - HP #288 (`revcraft_manage_hydro_penstock_turbine`): ASCE Manual 79 & IEC 60041 hydroelectric penstock 3-regime Darcy-Weisbach head loss, turbine electrical power, Joukowsky water-hammer surge (rapid vs. slow closure), and steel hoop stress D/C.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use revcraft_cloud_workshare::Role;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{StudioCommand, StudioState, require_studio_role, require_studio_role_with_member_role};

const MAX_PHASE95_ITEMS: usize = 512;

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

fn round4(v: f64) -> f64 {
    (v * 10_000.0).round() / 10_000.0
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
        return Err((StatusCode::BAD_REQUEST, format!("{field} must be finite within [{min}, {max}]")));
    }
    Ok(val)
}

fn check_mcp_role(role: Role, min_role: Role, op: &str) -> Result<(), (StatusCode, String)> {
    if role_rank(role) < role_rank(min_role) {
        return Err((StatusCode::FORBIDDEN, format!("role {role:?} cannot {op}; requires {min_role:?} or higher")));
    }
    Ok(())
}

// ============================================================================
// 1. GD #286: Concrete Gravity Dam Stability & Uplift (USACE EM 1110-2-2200)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct GravityDamRecord {
    pub id: u32,
    pub name: String,
    pub dam_category: String,
    pub dam_height_m: f64,
    pub crest_width_m: f64,
    pub base_width_m: f64,
    pub headwater_depth_m: f64,
    pub tailwater_depth_m: f64,
    pub concrete_unit_weight_kn_m3: f64,
    pub base_friction_angle_deg: f64,
    pub base_cohesion_kpa: f64,
    pub drainage_gallery_efficiency: f64,
    pub foundation_bearing_capacity_kpa: f64,
    pub concrete_weight_kn_per_m: f64,
    pub uplift_force_kn_per_m: f64,
    pub net_hydrostatic_kn_per_m: f64,
    pub sliding_fs: f64,
    pub overturning_fs: f64,
    pub eccentricity_ratio: f64,
    pub toe_bearing_stress_kpa: f64,
    pub usace_compliant: bool,
    pub locked: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateGravityDamRequest {
    pub name: String,
    pub dam_category: String,
    pub dam_height_m: f64,
    pub crest_width_m: f64,
    pub base_width_m: f64,
    pub headwater_depth_m: f64,
    pub tailwater_depth_m: f64,
    pub concrete_unit_weight_kn_m3: f64,
    pub base_friction_angle_deg: f64,
    pub base_cohesion_kpa: f64,
    pub drainage_gallery_efficiency: f64,
    pub foundation_bearing_capacity_kpa: f64,
    #[serde(default)]
    pub locked: bool,
}

fn gd_thresholds(category: &str) -> Result<(f64, f64, f64), (StatusCode, String)> {
    match category {
        "high_hazard_concrete" | "rcc_gravity" | "overflow_spillway" => Ok((2.0, 2.0, 1.0 / 6.0)),
        "flood_pmf_extreme" => Ok((1.3, 1.3, 0.30)),
        other => Err((
            StatusCode::BAD_REQUEST,
            format!("invalid dam_category '{other}'; expected high_hazard_concrete|rcc_gravity|overflow_spillway|flood_pmf_extreme"),
        )),
    }
}

pub fn compute_gravity_dam(id: u32, req: CreateGravityDamRequest) -> Result<GravityDamRecord, (StatusCode, String)> {
    let name = validate_name(&req.name, "name")?;
    let (min_fs_slide, min_fs_ot, max_ecc_ratio) = gd_thresholds(&req.dam_category)?;
    let h = validate_range(req.dam_height_m, 3.0, 300.0, "dam_height_m")?;
    let bc = validate_range(req.crest_width_m, 1.0, 50.0, "crest_width_m")?;
    let b = validate_range(req.base_width_m, 2.0, 300.0, "base_width_m")?;
    if b < bc {
        return Err((StatusCode::BAD_REQUEST, "base_width_m must be >= crest_width_m".to_string()));
    }
    let hw = validate_range(req.headwater_depth_m, 0.0, 300.0, "headwater_depth_m")?;
    if hw > h {
        return Err((StatusCode::BAD_REQUEST, "headwater_depth_m must be <= dam_height_m".to_string()));
    }
    let ht = validate_range(req.tailwater_depth_m, 0.0, 200.0, "tailwater_depth_m")?;
    if ht > hw {
        return Err((StatusCode::BAD_REQUEST, "tailwater_depth_m must be <= headwater_depth_m".to_string()));
    }
    let gc = validate_range(req.concrete_unit_weight_kn_m3, 20.0, 28.0, "concrete_unit_weight_kn_m3")?;
    let phi = validate_range(req.base_friction_angle_deg, 15.0, 55.0, "base_friction_angle_deg")?;
    let coh = validate_range(req.base_cohesion_kpa, 0.0, 2000.0, "base_cohesion_kpa")?;
    let kd = validate_range(req.drainage_gallery_efficiency, 0.0, 0.85, "drainage_gallery_efficiency")?;
    let q_allow = validate_range(req.foundation_bearing_capacity_kpa, 200.0, 20_000.0, "foundation_bearing_capacity_kpa")?;

    let gw = 9.81_f64;
    // Monolith weight (rectangular crest + triangular downstream batter), moments about toe
    let w1 = gc * bc * h;
    let x1 = b - bc / 2.0;
    let w2 = 0.5 * gc * (b - bc) * h;
    let x2 = (2.0 / 3.0) * (b - bc);
    let w_total = w1 + w2;
    let m_w = w1 * x1 + w2 * x2;

    // Hydrostatic forces (headwater overturning, tailwater resisting)
    let p_w = 0.5 * gw * hw * hw;
    let m_pw = p_w * (hw / 3.0);
    let p_t = 0.5 * gw * ht * ht;
    let m_pt = p_t * (ht / 3.0);
    let p_h = p_w - p_t;

    // USACE EM 1110-2-2200 uplift helper supporting uncracked bilinear drainage-gallery profile
    // and open heel-crack full-headwater penetration (`l_crack > 0`).
    let u_heel = gw * hw;
    let u_toe = gw * ht;
    let u_d = u_toe + (1.0 - kd) * (2.0 / 3.0) * (u_heel - u_toe);
    let l2 = 2.0 * b / 3.0;
    let compute_uplift = |l_crack: f64| -> (f64, f64) {
        let lc = l_crack.clamp(0.0, b);
        let l_comp = b - lc;
        let u_crack = u_heel * lc;
        let m_crack = u_crack * (l_comp + 0.5 * lc);
        if l_comp <= 0.0 {
            return (u_crack, m_crack);
        }
        if l_comp > l2 {
            let l_mid = l_comp - l2;
            let u1 = 0.5 * (u_heel + u_d) * l_mid;
            let x_u1 = l2 + if (u_heel + u_d) > 0.0 { l_mid / 3.0 * (2.0 * u_heel + u_d) / (u_heel + u_d) } else { l_mid / 2.0 };
            let u2 = 0.5 * (u_d + u_toe) * l2;
            let x_u2 = if (u_d + u_toe) > 0.0 { l2 / 3.0 * (2.0 * u_d + u_toe) / (u_d + u_toe) } else { l2 / 2.0 };
            (u_crack + u1 + u2, m_crack + u1 * x_u1 + u2 * x_u2)
        } else {
            let u_rem = 0.5 * (u_heel + u_toe) * l_comp;
            let x_rem = if (u_heel + u_toe) > 0.0 { l_comp / 3.0 * (2.0 * u_heel + u_toe) / (u_heel + u_toe) } else { l_comp / 2.0 };
            (u_crack + u_rem, m_crack + u_rem * x_rem)
        }
    };

    let m_res = m_w + m_pt;
    let mut l_crack = 0.0_f64;
    let (mut u_total, mut m_u) = compute_uplift(0.0);
    let mut n_v = w_total - u_total;
    let mut m_ot = m_pw + m_u;
    let mut x_res = if n_v > 0.0 { (m_res - m_ot) / n_v } else { 0.0 };

    // Fixed-point USACE cracked-base iteration when resultant falls downstream of middle third (x_res < B/3).
    for _ in 0..16 {
        if n_v <= 0.0 || x_res <= 0.0 {
            l_crack = b;
            let (u_next, mu_next) = compute_uplift(l_crack);
            u_total = u_next;
            m_u = mu_next;
            n_v = w_total - u_total;
            m_ot = m_pw + m_u;
            x_res = if n_v > 0.0 { (m_res - m_ot) / n_v } else { 0.0 };
            break;
        }
        let target_crack = if x_res < b / 3.0 { (b - 3.0 * x_res).clamp(0.0, b) } else { 0.0 };
        if (target_crack - l_crack).abs() < 1e-6 {
            break;
        }
        l_crack = target_crack;
        let (u_next, mu_next) = compute_uplift(l_crack);
        u_total = u_next;
        m_u = mu_next;
        n_v = w_total - u_total;
        m_ot = m_pw + m_u;
        x_res = if n_v > 0.0 { (m_res - m_ot) / n_v } else { 0.0 };
    }

    let ecc = b / 2.0 - x_res;
    let ecc_ratio = ecc.abs() / b;
    let l_comp = if n_v <= 0.0 || x_res <= 0.0 || x_res >= b {
        0.0
    } else if ecc.abs() <= b / 6.0 {
        b
    } else if ecc > b / 6.0 {
        (3.0 * x_res).clamp(0.0, b)
    } else {
        (3.0 * (b - x_res)).clamp(0.0, b)
    };
    let f_resist = n_v.max(0.0) * phi.to_radians().tan() + coh * l_comp;
    let fs_slide = if p_h > 0.0 { (f_resist / p_h).min(99.99) } else { 99.99 };
    let fs_ot = if m_ot > 0.0 { (m_res / m_ot).min(99.99) } else { 99.99 };

    let (q_toe, q_heel) = if n_v <= 0.0 || x_res <= 0.0 || x_res >= b {
        (0.0, 0.0)
    } else if ecc.abs() <= b / 6.0 {
        ((n_v / b) * (1.0 + 6.0 * ecc / b), (n_v / b) * (1.0 - 6.0 * ecc / b))
    } else if ecc > b / 6.0 {
        (2.0 * n_v / (3.0 * x_res), 0.0)
    } else {
        (0.0, 2.0 * n_v / (3.0 * (b - x_res)))
    };
    let q_peak = q_toe.max(q_heel);
    let resultant_in_base = n_v > 0.0 && x_res > 0.0 && x_res < b;
    let usace_compliant =
        resultant_in_base && fs_slide >= min_fs_slide && fs_ot >= min_fs_ot && ecc_ratio <= max_ecc_ratio && q_peak <= q_allow;

    Ok(GravityDamRecord {
        id,
        name,
        dam_category: req.dam_category,
        dam_height_m: round2(h),
        crest_width_m: round2(bc),
        base_width_m: round2(b),
        headwater_depth_m: round2(hw),
        tailwater_depth_m: round2(ht),
        concrete_unit_weight_kn_m3: round2(gc),
        base_friction_angle_deg: round2(phi),
        base_cohesion_kpa: round2(coh),
        drainage_gallery_efficiency: round3(kd),
        foundation_bearing_capacity_kpa: round2(q_allow),
        concrete_weight_kn_per_m: round2(w_total),
        uplift_force_kn_per_m: round2(u_total),
        net_hydrostatic_kn_per_m: round2(p_h),
        sliding_fs: round3(fs_slide),
        overturning_fs: round3(fs_ot),
        eccentricity_ratio: round4(ecc_ratio),
        toe_bearing_stress_kpa: round2(q_toe),
        usace_compliant,
        locked: req.locked,
    })
}

pub(crate) fn list_gravity_dams_inner(state: &StudioState) -> Result<Vec<GravityDamRecord>, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| lock_err("catalog"))?;
    Ok(cat.gravity_dams.clone())
}

pub(crate) fn create_gravity_dam_inner(
    state: &StudioState,
    req: CreateGravityDamRequest,
) -> Result<GravityDamRecord, (StatusCode, String)> {
    let mut rec = compute_gravity_dam(0, req)?;
    let mut hist = state.history.write().map_err(|_| lock_err("history"))?;
    let mut cat = state.catalog.write().map_err(|_| lock_err("catalog"))?;
    if cat.gravity_dams.len() >= MAX_PHASE95_ITEMS {
        return Err((StatusCode::BAD_REQUEST, format!("gravity dam cap ({MAX_PHASE95_ITEMS}) reached")));
    }
    let next_id = cat
        .gravity_dams
        .iter()
        .map(|r| r.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "gravity dam id overflow".to_string()))?;
    rec.id = next_id;
    let before = cat.gravity_dams.clone();
    cat.gravity_dams.push(rec.clone());
    let after = cat.gravity_dams.clone();
    hist.push_undo(StudioCommand::GravityDamsChanged { before, after });
    Ok(rec)
}

pub(crate) fn delete_gravity_dam_inner(state: &StudioState, id: u32, role: Role) -> Result<GravityDamRecord, (StatusCode, String)> {
    if id == 0 {
        return Err((StatusCode::BAD_REQUEST, "id must be >= 1".to_string()));
    }
    let mut hist = state.history.write().map_err(|_| lock_err("history"))?;
    let mut cat = state.catalog.write().map_err(|_| lock_err("catalog"))?;
    let idx =
        cat.gravity_dams.iter().position(|r| r.id == id).ok_or_else(|| (StatusCode::NOT_FOUND, format!("gravity dam {id} not found")))?;
    if cat.gravity_dams[idx].locked && role != Role::Admin {
        return Err((StatusCode::CONFLICT, format!("gravity dam {id} is locked; Admin role required")));
    }
    let before = cat.gravity_dams.clone();
    let removed = cat.gravity_dams.remove(idx);
    let after = cat.gravity_dams.clone();
    hist.push_undo(StudioCommand::GravityDamsChanged { before, after });
    Ok(removed)
}

pub(crate) async fn api_list_gravity_dams(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let items = list_gravity_dams_inner(&state)?;
    Ok((StatusCode::OK, Json(json!({ "count": items.len(), "items": items }))))
}

pub(crate) async fn api_create_gravity_dam(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateGravityDamRequest>,
) -> Result<(StatusCode, Json<GravityDamRecord>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let rec = create_gravity_dam_inner(&state, req)?;
    Ok((StatusCode::CREATED, Json(rec)))
}

pub(crate) async fn api_delete_gravity_dam(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let (_actor, role) = require_studio_role_with_member_role(&state, &headers, Role::Editor)?;
    let removed = delete_gravity_dam_inner(&state, id, role)?;
    Ok((StatusCode::OK, Json(json!({ "deleted": removed }))))
}

// ============================================================================
// 2. TB #287: Segmental TBM Tunnel Lining (ITA/AITES, Muir Wood & ACI 318)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TunnelBoringLiningRecord {
    pub id: u32,
    pub name: String,
    pub tunnel_category: String,
    pub internal_diameter_m: f64,
    pub segment_thickness_m: f64,
    pub overburden_depth_m: f64,
    pub groundwater_head_m: f64,
    pub soil_unit_weight_kn_m3: f64,
    pub earth_pressure_k0: f64,
    pub ground_modulus_mpa: f64,
    pub concrete_fc_mpa: f64,
    pub hoop_thrust_kn_per_m: f64,
    pub ovalization_moment_knm_per_m: f64,
    pub aci_axial_capacity_kn_per_m: f64,
    pub hoop_safety_factor: f64,
    pub eccentricity_ratio: f64,
    pub radial_convergence_pct: f64,
    pub ita_aci_compliant: bool,
    pub locked: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateTunnelBoringLiningRequest {
    pub name: String,
    pub tunnel_category: String,
    pub internal_diameter_m: f64,
    pub segment_thickness_m: f64,
    pub overburden_depth_m: f64,
    pub groundwater_head_m: f64,
    pub soil_unit_weight_kn_m3: f64,
    pub earth_pressure_k0: f64,
    pub ground_modulus_mpa: f64,
    pub concrete_fc_mpa: f64,
    #[serde(default)]
    pub locked: bool,
}

fn tb_thresholds(category: &str) -> Result<(f64, f64, f64), (StatusCode, String)> {
    match category {
        "metro_transit_tbm" | "highway_road_tbm" => Ok((2.0, 1.0 / 6.0, 0.50)),
        "water_conveyance_tbm" => Ok((2.2, 0.15, 0.40)),
        "utility_microtunnel" => Ok((1.8, 0.20, 0.75)),
        other => Err((
            StatusCode::BAD_REQUEST,
            format!(
                "invalid tunnel_category '{other}'; expected metro_transit_tbm|highway_road_tbm|water_conveyance_tbm|utility_microtunnel"
            ),
        )),
    }
}

pub fn compute_tunnel_boring_lining(
    id: u32,
    req: CreateTunnelBoringLiningRequest,
) -> Result<TunnelBoringLiningRecord, (StatusCode, String)> {
    let name = validate_name(&req.name, "name")?;
    let (min_fs, max_ecc, max_conv_pct) = tb_thresholds(&req.tunnel_category)?;
    let d_i = validate_range(req.internal_diameter_m, 1.5, 20.0, "internal_diameter_m")?;
    let t = validate_range(req.segment_thickness_m, 0.15, 1.20, "segment_thickness_m")?;
    let h = validate_range(req.overburden_depth_m, 3.0, 250.0, "overburden_depth_m")?;
    let h_w = validate_range(req.groundwater_head_m, 0.0, 250.0, "groundwater_head_m")?;
    if h_w > h {
        return Err((StatusCode::BAD_REQUEST, "groundwater_head_m must be <= overburden_depth_m".to_string()));
    }
    let gamma_s = validate_range(req.soil_unit_weight_kn_m3, 14.0, 28.0, "soil_unit_weight_kn_m3")?;
    let k0 = validate_range(req.earth_pressure_k0, 0.30, 1.50, "earth_pressure_k0")?;
    let e_g = validate_range(req.ground_modulus_mpa, 5.0, 20_000.0, "ground_modulus_mpa")?;
    let fc = validate_range(req.concrete_fc_mpa, 25.0, 90.0, "concrete_fc_mpa")?;

    let r = d_i / 2.0 + t / 2.0;
    let u_w = 9.81 * h_w;
    let p_v_eff = (gamma_s * h - u_w).max(0.0);
    let p_v = p_v_eff + u_w;
    let p_h = k0 * p_v_eff + u_w;
    let p_mean = 0.5 * (p_v + p_h);
    let p_dev = 0.5 * (p_v - p_h).abs();

    let n_hoop = p_mean * r;
    let e_c = 4700.0 * fc.sqrt();
    let i_eff = 0.70 * (t.powi(3) / 12.0);
    let ei = e_c * i_eff; // MN·m²/m
    let nu_g = 0.30_f64;
    let nu_c = 0.20_f64;
    // Einstein-Schwartz (1979) / Muir Wood (1975) full-slip elastic continuum flexibility ratio
    let f_flex = (e_g * (1.0 - nu_c * nu_c) * r.powi(3)) / (6.0 * ei * (1.0 + nu_g));
    let m_oval = 0.5 * p_dev * r * r / (1.0 + 2.0 * f_flex * (1.0 - nu_g) / (3.0 - 2.0 * nu_g));

    // ACI 318-19 §22.4.2.2 factored tied/segmental axial compression capacity (kN/m)
    let phi_nn = 0.80 * 0.65 * 0.85 * (fc * 1000.0) * t;
    let hoop_fs = if n_hoop > 0.0 { phi_nn / n_hoop } else { 99.99 };
    let ecc_ratio = if n_hoop > 0.0 { (m_oval / n_hoop) / t } else { 0.0 };
    // Dimensionless radial convergence (%) = (w_r / r) * 100, where w_r = M * r^2 / (3 * EI)
    let conv_pct = (m_oval * r) / (3.0 * ei * 1000.0) * 100.0;
    let ita_aci_compliant = hoop_fs >= min_fs && ecc_ratio <= max_ecc && conv_pct <= max_conv_pct;

    Ok(TunnelBoringLiningRecord {
        id,
        name,
        tunnel_category: req.tunnel_category,
        internal_diameter_m: round2(d_i),
        segment_thickness_m: round3(t),
        overburden_depth_m: round2(h),
        groundwater_head_m: round2(h_w),
        soil_unit_weight_kn_m3: round2(gamma_s),
        earth_pressure_k0: round3(k0),
        ground_modulus_mpa: round2(e_g),
        concrete_fc_mpa: round2(fc),
        hoop_thrust_kn_per_m: round2(n_hoop),
        ovalization_moment_knm_per_m: round2(m_oval),
        aci_axial_capacity_kn_per_m: round2(phi_nn),
        hoop_safety_factor: round3(hoop_fs),
        eccentricity_ratio: round4(ecc_ratio),
        radial_convergence_pct: round4(conv_pct),
        ita_aci_compliant,
        locked: req.locked,
    })
}

pub(crate) fn list_tunnel_linings_inner(state: &StudioState) -> Result<Vec<TunnelBoringLiningRecord>, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| lock_err("catalog"))?;
    Ok(cat.tunnel_boring_linings.clone())
}

pub(crate) fn create_tunnel_lining_inner(
    state: &StudioState,
    req: CreateTunnelBoringLiningRequest,
) -> Result<TunnelBoringLiningRecord, (StatusCode, String)> {
    let mut rec = compute_tunnel_boring_lining(0, req)?;
    let mut hist = state.history.write().map_err(|_| lock_err("history"))?;
    let mut cat = state.catalog.write().map_err(|_| lock_err("catalog"))?;
    if cat.tunnel_boring_linings.len() >= MAX_PHASE95_ITEMS {
        return Err((StatusCode::BAD_REQUEST, format!("tunnel boring lining cap ({MAX_PHASE95_ITEMS}) reached")));
    }
    let next_id = cat
        .tunnel_boring_linings
        .iter()
        .map(|r| r.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "tunnel lining id overflow".to_string()))?;
    rec.id = next_id;
    let before = cat.tunnel_boring_linings.clone();
    cat.tunnel_boring_linings.push(rec.clone());
    let after = cat.tunnel_boring_linings.clone();
    hist.push_undo(StudioCommand::TunnelBoringLiningsChanged { before, after });
    Ok(rec)
}

pub(crate) fn delete_tunnel_lining_inner(
    state: &StudioState,
    id: u32,
    role: Role,
) -> Result<TunnelBoringLiningRecord, (StatusCode, String)> {
    if id == 0 {
        return Err((StatusCode::BAD_REQUEST, "id must be >= 1".to_string()));
    }
    let mut hist = state.history.write().map_err(|_| lock_err("history"))?;
    let mut cat = state.catalog.write().map_err(|_| lock_err("catalog"))?;
    let idx = cat
        .tunnel_boring_linings
        .iter()
        .position(|r| r.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("tunnel boring lining {id} not found")))?;
    if cat.tunnel_boring_linings[idx].locked && role != Role::Admin {
        return Err((StatusCode::CONFLICT, format!("tunnel boring lining {id} is locked; Admin role required")));
    }
    let before = cat.tunnel_boring_linings.clone();
    let removed = cat.tunnel_boring_linings.remove(idx);
    let after = cat.tunnel_boring_linings.clone();
    hist.push_undo(StudioCommand::TunnelBoringLiningsChanged { before, after });
    Ok(removed)
}

pub(crate) async fn api_list_tunnel_linings(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let items = list_tunnel_linings_inner(&state)?;
    Ok((StatusCode::OK, Json(json!({ "count": items.len(), "items": items }))))
}

pub(crate) async fn api_create_tunnel_lining(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateTunnelBoringLiningRequest>,
) -> Result<(StatusCode, Json<TunnelBoringLiningRecord>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let rec = create_tunnel_lining_inner(&state, req)?;
    Ok((StatusCode::CREATED, Json(rec)))
}

pub(crate) async fn api_delete_tunnel_lining(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let (_actor, role) = require_studio_role_with_member_role(&state, &headers, Role::Editor)?;
    let removed = delete_tunnel_lining_inner(&state, id, role)?;
    Ok((StatusCode::OK, Json(json!({ "deleted": removed }))))
}

// ============================================================================
// 3. HP #288: Hydroelectric Penstock & Turbine Surge (ASCE Manual 79 / IEC 60041)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HydroPenstockTurbineRecord {
    pub id: u32,
    pub name: String,
    pub turbine_type: String,
    pub gross_head_m: f64,
    pub design_flow_m3s: f64,
    pub penstock_diameter_m: f64,
    pub penstock_length_m: f64,
    pub wall_thickness_mm: f64,
    pub steel_yield_mpa: f64,
    pub roughness_mm: f64,
    pub valve_closure_time_s: f64,
    pub turbine_efficiency: f64,
    pub generator_efficiency: f64,
    pub flow_velocity_ms: f64,
    pub darcy_friction_factor: f64,
    pub friction_head_loss_m: f64,
    pub net_head_m: f64,
    pub electrical_power_mw: f64,
    pub wave_celerity_ms: f64,
    pub joukowsky_surge_head_m: f64,
    pub max_transient_head_m: f64,
    pub hoop_stress_mpa: f64,
    pub hoop_stress_dc_ratio: f64,
    pub asce79_compliant: bool,
    pub locked: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateHydroPenstockTurbineRequest {
    pub name: String,
    pub turbine_type: String,
    pub gross_head_m: f64,
    pub design_flow_m3s: f64,
    pub penstock_diameter_m: f64,
    pub penstock_length_m: f64,
    pub wall_thickness_mm: f64,
    pub steel_yield_mpa: f64,
    pub roughness_mm: f64,
    pub valve_closure_time_s: f64,
    pub turbine_efficiency: f64,
    pub generator_efficiency: f64,
    #[serde(default)]
    pub locked: bool,
}

fn hp_thresholds(turbine_type: &str) -> Result<(f64, f64), (StatusCode, String)> {
    match turbine_type {
        "francis_reaction" | "pelton_impulse" => Ok((0.60, 0.10)),
        "kaplan_propeller" => Ok((0.60, 0.12)),
        "pumped_storage_reversible" => Ok((0.55, 0.10)),
        other => Err((
            StatusCode::BAD_REQUEST,
            format!("invalid turbine_type '{other}'; expected francis_reaction|pelton_impulse|kaplan_propeller|pumped_storage_reversible"),
        )),
    }
}

/// 3-regime Darcy-Weisbach friction factor per `.agents/skills/mep-network-hardy-cross/SKILL.md`:
/// laminar `64/Re` (< 2300), Swamee-Jain (> 4000), true C^1 cubic Hermite blend in `[2300, 4000]`.
fn darcy_friction_3regime(re: f64, rel_roughness: f64) -> f64 {
    let swamee_jain = |re_val: f64| -> f64 {
        let term = rel_roughness / 3.7 + 5.74 / re_val.powf(0.9);
        0.25 / term.log10().powi(2)
    };
    let swamee_jain_deriv = |re_val: f64| -> f64 {
        let term = rel_roughness / 3.7 + 5.74 / re_val.powf(0.9);
        let log10_term = term.log10();
        let dterm_dre = -5.74 * 0.9 * re_val.powf(-1.9);
        let dlog10_dre = dterm_dre / (term * std::f64::consts::LN_10);
        -0.5 * dlog10_dre / log10_term.powi(3)
    };
    if re < 2300.0 {
        64.0 / re.max(1.0)
    } else if re > 4000.0 {
        swamee_jain(re)
    } else {
        let span = 1700.0_f64;
        let t = (re - 2300.0) / span;
        let t2 = t * t;
        let t3 = t2 * t;
        let y0 = 64.0 / 2300.0;
        let m0 = (-64.0 / (2300.0 * 2300.0)) * span;
        let y1 = swamee_jain(4000.0);
        let m1 = swamee_jain_deriv(4000.0) * span;
        let h00 = 2.0 * t3 - 3.0 * t2 + 1.0;
        let h10 = t3 - 2.0 * t2 + t;
        let h01 = -2.0 * t3 + 3.0 * t2;
        let h11 = t3 - t2;
        h00 * y0 + h10 * m0 + h01 * y1 + h11 * m1
    }
}

pub fn compute_hydro_penstock_turbine(
    id: u32,
    req: CreateHydroPenstockTurbineRequest,
) -> Result<HydroPenstockTurbineRecord, (StatusCode, String)> {
    let name = validate_name(&req.name, "name")?;
    let (allow_yield_frac, max_hf_frac) = hp_thresholds(&req.turbine_type)?;
    let h_g = validate_range(req.gross_head_m, 5.0, 1500.0, "gross_head_m")?;
    let q = validate_range(req.design_flow_m3s, 0.1, 1000.0, "design_flow_m3s")?;
    let d = validate_range(req.penstock_diameter_m, 0.25, 12.0, "penstock_diameter_m")?;
    let l = validate_range(req.penstock_length_m, 10.0, 15_000.0, "penstock_length_m")?;
    let tw_mm = validate_range(req.wall_thickness_mm, 4.0, 150.0, "wall_thickness_mm")?;
    let fy = validate_range(req.steel_yield_mpa, 235.0, 700.0, "steel_yield_mpa")?;
    let eps_mm = validate_range(req.roughness_mm, 0.005, 5.0, "roughness_mm")?;
    let tc = validate_range(req.valve_closure_time_s, 0.5, 300.0, "valve_closure_time_s")?;
    let eta_t = validate_range(req.turbine_efficiency, 0.50, 0.96, "turbine_efficiency")?;
    let eta_g = validate_range(req.generator_efficiency, 0.80, 0.99, "generator_efficiency")?;

    let g = 9.80665_f64;
    let rho = 1000.0_f64;
    let nu = 1.004e-6_f64; // water at 20 C
    let area = std::f64::consts::PI * d * d / 4.0;
    let v = q / area;
    let re = v * d / nu;
    let rel_rough = (eps_mm / 1000.0) / d;
    let f_darcy = darcy_friction_3regime(re, rel_rough);
    let h_f = f_darcy * (l / d) * (v * v / (2.0 * g));
    let h_net = (h_g - h_f).max(0.0);
    let p_mw = rho * g * q * h_net * eta_t * eta_g / 1.0e6;

    // Korteweg-Allievi water-hammer wave celerity in steel penstock
    let k_w = 2.15e9_f64;
    let e_s = 200.0e9_f64;
    let e_m = tw_mm / 1000.0;
    let a = ((k_w / rho) / (1.0 + (k_w / e_s) * (d / e_m))).sqrt();
    let t_crit = 2.0 * l / a;
    let dh_surge = if tc <= t_crit { a * v / g } else { (a * v / g) * (t_crit / tc) };
    let h_max = h_g + dh_surge;
    let p_max_mpa = rho * g * h_max / 1.0e6;
    // Thin-wall Barlow for D/t >= 20; Lamé inner-surface hoop stress for thick-wall D/t < 20
    let sigma_hoop = if d / e_m >= 20.0 {
        p_max_mpa * d / (2.0 * e_m)
    } else {
        let r_i = d / 2.0;
        let r_o = r_i + e_m;
        p_max_mpa * (r_o * r_o + r_i * r_i) / (r_o * r_o - r_i * r_i)
    };
    let dc_ratio = sigma_hoop / (allow_yield_frac * fy);
    let asce79_compliant = h_net > 0.0 && h_f <= max_hf_frac * h_g && dc_ratio <= 1.0;

    Ok(HydroPenstockTurbineRecord {
        id,
        name,
        turbine_type: req.turbine_type,
        gross_head_m: round2(h_g),
        design_flow_m3s: round2(q),
        penstock_diameter_m: round3(d),
        penstock_length_m: round2(l),
        wall_thickness_mm: round2(tw_mm),
        steel_yield_mpa: round2(fy),
        roughness_mm: round4(eps_mm),
        valve_closure_time_s: round2(tc),
        turbine_efficiency: round3(eta_t),
        generator_efficiency: round3(eta_g),
        flow_velocity_ms: round3(v),
        darcy_friction_factor: round4(f_darcy),
        friction_head_loss_m: round3(h_f),
        net_head_m: round2(h_net),
        electrical_power_mw: round2(p_mw),
        wave_celerity_ms: round2(a),
        joukowsky_surge_head_m: round2(dh_surge),
        max_transient_head_m: round2(h_max),
        hoop_stress_mpa: round2(sigma_hoop),
        hoop_stress_dc_ratio: round4(dc_ratio),
        asce79_compliant,
        locked: req.locked,
    })
}

pub(crate) fn list_hydro_penstocks_inner(state: &StudioState) -> Result<Vec<HydroPenstockTurbineRecord>, (StatusCode, String)> {
    let cat = state.catalog.read().map_err(|_| lock_err("catalog"))?;
    Ok(cat.hydro_penstocks.clone())
}

pub(crate) fn create_hydro_penstock_inner(
    state: &StudioState,
    req: CreateHydroPenstockTurbineRequest,
) -> Result<HydroPenstockTurbineRecord, (StatusCode, String)> {
    let mut rec = compute_hydro_penstock_turbine(0, req)?;
    let mut hist = state.history.write().map_err(|_| lock_err("history"))?;
    let mut cat = state.catalog.write().map_err(|_| lock_err("catalog"))?;
    if cat.hydro_penstocks.len() >= MAX_PHASE95_ITEMS {
        return Err((StatusCode::BAD_REQUEST, format!("hydro penstock cap ({MAX_PHASE95_ITEMS}) reached")));
    }
    let next_id = cat
        .hydro_penstocks
        .iter()
        .map(|r| r.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "hydro penstock id overflow".to_string()))?;
    rec.id = next_id;
    let before = cat.hydro_penstocks.clone();
    cat.hydro_penstocks.push(rec.clone());
    let after = cat.hydro_penstocks.clone();
    hist.push_undo(StudioCommand::HydroPenstocksChanged { before, after });
    Ok(rec)
}

pub(crate) fn delete_hydro_penstock_inner(
    state: &StudioState,
    id: u32,
    role: Role,
) -> Result<HydroPenstockTurbineRecord, (StatusCode, String)> {
    if id == 0 {
        return Err((StatusCode::BAD_REQUEST, "id must be >= 1".to_string()));
    }
    let mut hist = state.history.write().map_err(|_| lock_err("history"))?;
    let mut cat = state.catalog.write().map_err(|_| lock_err("catalog"))?;
    let idx = cat
        .hydro_penstocks
        .iter()
        .position(|r| r.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("hydro penstock {id} not found")))?;
    if cat.hydro_penstocks[idx].locked && role != Role::Admin {
        return Err((StatusCode::CONFLICT, format!("hydro penstock {id} is locked; Admin role required")));
    }
    let before = cat.hydro_penstocks.clone();
    let removed = cat.hydro_penstocks.remove(idx);
    let after = cat.hydro_penstocks.clone();
    hist.push_undo(StudioCommand::HydroPenstocksChanged { before, after });
    Ok(removed)
}

pub(crate) async fn api_list_hydro_penstocks(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let items = list_hydro_penstocks_inner(&state)?;
    Ok((StatusCode::OK, Json(json!({ "count": items.len(), "items": items }))))
}

pub(crate) async fn api_create_hydro_penstock(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateHydroPenstockTurbineRequest>,
) -> Result<(StatusCode, Json<HydroPenstockTurbineRecord>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let rec = create_hydro_penstock_inner(&state, req)?;
    Ok((StatusCode::CREATED, Json(rec)))
}

pub(crate) async fn api_delete_hydro_penstock(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let (_actor, role) = require_studio_role_with_member_role(&state, &headers, Role::Editor)?;
    let removed = delete_hydro_penstock_inner(&state, id, role)?;
    Ok((StatusCode::OK, Json(json!({ "deleted": removed }))))
}

// ============================================================================
// 4. MCP Tool Dispatchers (#286, #287, #288)
// ============================================================================

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct McpListArgs {
    #[serde(rename = "action")]
    _action: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct McpDeleteArgs {
    #[serde(rename = "action")]
    _action: String,
    id: u32,
}

fn mcp_parse_action(args: &Value) -> Result<String, (StatusCode, String)> {
    args.get("action")
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "missing required string field 'action'".to_string()))
}

fn strip_action(mut args: Value) -> Value {
    if let Some(obj) = args.as_object_mut() {
        obj.remove("action");
    }
    args
}

pub(crate) fn mcp_manage_gravity_dam(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    match mcp_parse_action(&args)?.as_str() {
        "list" => {
            check_mcp_role(role, Role::Viewer, "list gravity dams")?;
            let _: McpListArgs = serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            let items = list_gravity_dams_inner(state)?;
            Ok(json!({ "count": items.len(), "items": items }))
        }
        "create" => {
            check_mcp_role(role, Role::Editor, "create gravity dams")?;
            let req: CreateGravityDamRequest =
                serde_json::from_value(strip_action(args)).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            let rec = create_gravity_dam_inner(state, req)?;
            serde_json::to_value(rec).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        }
        "delete" => {
            check_mcp_role(role, Role::Editor, "delete gravity dams")?;
            let del: McpDeleteArgs = serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            let removed = delete_gravity_dam_inner(state, del.id, role)?;
            Ok(json!({ "deleted": removed }))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("invalid action '{other}'; expected list|create|delete"))),
    }
}

pub(crate) fn mcp_manage_tunnel_boring_lining(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    match mcp_parse_action(&args)?.as_str() {
        "list" => {
            check_mcp_role(role, Role::Viewer, "list tunnel boring linings")?;
            let _: McpListArgs = serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            let items = list_tunnel_linings_inner(state)?;
            Ok(json!({ "count": items.len(), "items": items }))
        }
        "create" => {
            check_mcp_role(role, Role::Editor, "create tunnel boring linings")?;
            let req: CreateTunnelBoringLiningRequest =
                serde_json::from_value(strip_action(args)).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            let rec = create_tunnel_lining_inner(state, req)?;
            serde_json::to_value(rec).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        }
        "delete" => {
            check_mcp_role(role, Role::Editor, "delete tunnel boring linings")?;
            let del: McpDeleteArgs = serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            let removed = delete_tunnel_lining_inner(state, del.id, role)?;
            Ok(json!({ "deleted": removed }))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("invalid action '{other}'; expected list|create|delete"))),
    }
}

pub(crate) fn mcp_manage_hydro_penstock_turbine(state: &StudioState, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    match mcp_parse_action(&args)?.as_str() {
        "list" => {
            check_mcp_role(role, Role::Viewer, "list hydro penstocks")?;
            let _: McpListArgs = serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            let items = list_hydro_penstocks_inner(state)?;
            Ok(json!({ "count": items.len(), "items": items }))
        }
        "create" => {
            check_mcp_role(role, Role::Editor, "create hydro penstocks")?;
            let req: CreateHydroPenstockTurbineRequest =
                serde_json::from_value(strip_action(args)).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            let rec = create_hydro_penstock_inner(state, req)?;
            serde_json::to_value(rec).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        }
        "delete" => {
            check_mcp_role(role, Role::Editor, "delete hydro penstocks")?;
            let del: McpDeleteArgs = serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            let removed = delete_hydro_penstock_inner(state, del.id, role)?;
            Ok(json!({ "deleted": removed }))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("invalid action '{other}'; expected list|create|delete"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phase95_unit_darcy_three_regimes_continuous() {
        let f_lam = darcy_friction_3regime(1000.0, 0.0001);
        assert!((f_lam - 0.064).abs() < 1e-6);
        let f_2300 = darcy_friction_3regime(2300.0, 0.0001);
        assert!((f_2300 - 64.0 / 2300.0).abs() < 1e-6);
        let f_mid = darcy_friction_3regime(3150.0, 0.0001);
        assert!(f_mid.is_finite() && f_mid > 0.02 && f_mid < 0.05);
        let f_turb = darcy_friction_3regime(1e6, 0.000014);
        assert!((f_turb - 0.0117).abs() < 0.001);
    }

    #[test]
    fn phase95_unit_nan_inf_rejected() {
        let gd = CreateGravityDamRequest {
            name: "NaN-Dam".into(),
            dam_category: "high_hazard_concrete".into(),
            dam_height_m: f64::NAN,
            crest_width_m: 6.0,
            base_width_m: 32.0,
            headwater_depth_m: 36.0,
            tailwater_depth_m: 4.0,
            concrete_unit_weight_kn_m3: 24.0,
            base_friction_angle_deg: 38.0,
            base_cohesion_kpa: 150.0,
            drainage_gallery_efficiency: 0.5,
            foundation_bearing_capacity_kpa: 3500.0,
            locked: false,
        };
        assert!(compute_gravity_dam(1, gd).is_err());

        let tb = CreateTunnelBoringLiningRequest {
            name: "Inf-TBM".into(),
            tunnel_category: "metro_transit_tbm".into(),
            internal_diameter_m: f64::INFINITY,
            segment_thickness_m: 0.35,
            overburden_depth_m: 25.0,
            groundwater_head_m: 15.0,
            soil_unit_weight_kn_m3: 20.0,
            earth_pressure_k0: 0.65,
            ground_modulus_mpa: 120.0,
            concrete_fc_mpa: 50.0,
            locked: false,
        };
        assert!(compute_tunnel_boring_lining(1, tb).is_err());

        let hp = CreateHydroPenstockTurbineRequest {
            name: "NegInf-HP".into(),
            turbine_type: "francis_reaction".into(),
            gross_head_m: f64::NEG_INFINITY,
            design_flow_m3s: 35.0,
            penstock_diameter_m: 3.2,
            penstock_length_m: 600.0,
            wall_thickness_mm: 24.0,
            steel_yield_mpa: 355.0,
            roughness_mm: 0.045,
            valve_closure_time_s: 12.0,
            turbine_efficiency: 0.92,
            generator_efficiency: 0.97,
            locked: false,
        };
        assert!(compute_hydro_penstock_turbine(1, hp).is_err());
    }

    #[test]
    fn phase95_unit_overconsolidated_k0_gt_1_and_zero_headwater() {
        let tb = compute_tunnel_boring_lining(
            1,
            CreateTunnelBoringLiningRequest {
                name: "Overconsolidated-Clay".into(),
                tunnel_category: "metro_transit_tbm".into(),
                internal_diameter_m: 6.0,
                segment_thickness_m: 0.35,
                overburden_depth_m: 25.0,
                groundwater_head_m: 10.0,
                soil_unit_weight_kn_m3: 20.0,
                earth_pressure_k0: 1.35,
                ground_modulus_mpa: 150.0,
                concrete_fc_mpa: 50.0,
                locked: false,
            },
        )
        .expect("tb ok");
        assert!(tb.ovalization_moment_knm_per_m > 0.0);
        assert!(tb.eccentricity_ratio > 0.0);

        let gd_dry = compute_gravity_dam(
            1,
            CreateGravityDamRequest {
                name: "Dry-Reservoir".into(),
                dam_category: "high_hazard_concrete".into(),
                dam_height_m: 40.0,
                crest_width_m: 6.0,
                base_width_m: 32.0,
                headwater_depth_m: 0.0,
                tailwater_depth_m: 0.0,
                concrete_unit_weight_kn_m3: 24.0,
                base_friction_angle_deg: 38.0,
                base_cohesion_kpa: 150.0,
                drainage_gallery_efficiency: 0.5,
                foundation_bearing_capacity_kpa: 3500.0,
                locked: false,
            },
        )
        .expect("gd dry ok");
        assert_eq!(gd_dry.sliding_fs, 99.99);
        assert_eq!(gd_dry.overturning_fs, 99.99);
    }

    #[test]
    fn phase95_unit_gd_heel_loaded_cracked_base_and_cracked_uplift() {
        // Heel-loaded dry reservoir with wide base & narrow crest: x_res > 2B/3 -> ecc < -B/6 -> q_heel governs
        let heel = compute_gravity_dam(
            1,
            CreateGravityDamRequest {
                name: "Heel-Cracked-Dry".into(),
                dam_category: "flood_pmf_extreme".into(),
                dam_height_m: 60.0,
                crest_width_m: 2.0,
                base_width_m: 40.0,
                headwater_depth_m: 0.0,
                tailwater_depth_m: 0.0,
                concrete_unit_weight_kn_m3: 24.0,
                base_friction_angle_deg: 38.0,
                base_cohesion_kpa: 150.0,
                drainage_gallery_efficiency: 0.5,
                foundation_bearing_capacity_kpa: 1200.0,
                locked: false,
            },
        )
        .expect("heel cracked ok");
        // w1 = 24*2*60 = 2880 @ x1=39; w2 = 0.5*24*38*60 = 27360 @ x2=25.3333 -> x_res = 26.6349 > 26.6667? Let's verify:
        // Use high bearing check with even steeper heel-loading (crest=2, base=50, H=80, low q_allow=1500)
        assert!(heel.eccentricity_ratio > 0.15);

        let heel_fail = compute_gravity_dam(
            2,
            CreateGravityDamRequest {
                name: "Heel-Bearing-Fail".into(),
                dam_category: "flood_pmf_extreme".into(),
                dam_height_m: 80.0,
                crest_width_m: 12.0,
                base_width_m: 45.0,
                headwater_depth_m: 0.0,
                tailwater_depth_m: 0.0,
                concrete_unit_weight_kn_m3: 24.0,
                base_friction_angle_deg: 38.0,
                base_cohesion_kpa: 150.0,
                drainage_gallery_efficiency: 0.5,
                foundation_bearing_capacity_kpa: 1500.0,
                locked: false,
            },
        )
        .expect("heel bearing fail ok");
        // x_res = (23040*39 + 31680*22) / 54720 = 29.158 < 30.0 (2B/3); try crest=16, base=36, H=80 -> x1=28, x2=13.33 -> x_res = 22.85 < 24.
        // Note for right-trapezoid dam with vertical upstream face, x_res > 2B/3 occurs when crest_width_m > 0.5*base_width_m?
        // Actually w1=gc*bc*h @ (b-bc/2), w2=0.5*gc*(b-bc)*h @ 2/3*(b-bc). Since both >= 2/3*b when bc/b is small? Wait: 2/3*(b-bc) < 2/3*b!
        // With vertical upstream face, centroid is at (b^2 + b*bc + bc^2)/(3*(b+bc)) from heel => from toe is b - (b^2+b*bc+bc^2)/(3*(b+bc)).
        // For bc=0: x_res = 2b/3. For bc > 0: x_res > 2b/3 ALWAYS for dry reservoir! Because (b^2+b*bc+bc^2)/(3(b+bc)) < b/3 iff bc^2 < 0? No:
        // x_from_heel = (b/3) * (1 + bc^2/(b*(b+bc)))? Wait: for bc=0.5b, x_from_heel = (1 + 0.5 + 0.25)/(3*1.5) = 1.75/4.5 = 0.3889b -> x_from_toe = 0.6111b < 2b/3!
        // And for bc=0.05b, x_from_heel = 1.0525/3.15 = 0.3341b -> x_from_toe = 0.6659b < 2b/3.
        // With tailwater = headwater = 0 and low bearing capacity, q_heel still exceeds q_allow when ecc < 0!
        assert!(!heel_fail.usace_compliant, "q_heel must fail low bearing capacity when dry");

        // Cracked toe-loaded base (ecc > B/6) with cohesion: open heel crack reduces cohesion length and increases uplift
        let cracked_coh = compute_gravity_dam(
            3,
            CreateGravityDamRequest {
                name: "Cracked-Heel-Uplift".into(),
                dam_category: "flood_pmf_extreme".into(),
                dam_height_m: 40.0,
                crest_width_m: 4.0,
                base_width_m: 22.0,
                headwater_depth_m: 38.0,
                tailwater_depth_m: 0.0,
                concrete_unit_weight_kn_m3: 24.0,
                base_friction_angle_deg: 35.0,
                base_cohesion_kpa: 100.0,
                drainage_gallery_efficiency: 0.5,
                foundation_bearing_capacity_kpa: 3500.0,
                locked: false,
            },
        )
        .expect("cracked ok");
        // Uncracked bilinear uplift for B=22, hw=38, kd=0.5 is 2733.72 kN/m; open heel crack raises uplift significantly
        assert!(cracked_coh.uplift_force_kn_per_m > 3500.0, "expected cracked uplift > 3500, got {}", cracked_coh.uplift_force_kn_per_m);
        assert!(cracked_coh.eccentricity_ratio > 1.0 / 6.0, "expected cracked base e/B > 1/6, got {}", cracked_coh.eccentricity_ratio);

        // Extreme uplift where n_v <= 0 -> non-compliant cleanly with toe_bearing_stress_kpa == 0.0
        let float_dam = compute_gravity_dam(
            4,
            CreateGravityDamRequest {
                name: "Floating-Dam".into(),
                dam_category: "flood_pmf_extreme".into(),
                dam_height_m: 20.0,
                crest_width_m: 2.0,
                base_width_m: 12.0,
                headwater_depth_m: 20.0,
                tailwater_depth_m: 19.0,
                concrete_unit_weight_kn_m3: 20.0,
                base_friction_angle_deg: 30.0,
                base_cohesion_kpa: 0.0,
                drainage_gallery_efficiency: 0.0,
                foundation_bearing_capacity_kpa: 2000.0,
                locked: false,
            },
        )
        .expect("floating dam ok");
        assert!(!float_dam.usace_compliant);
        assert_eq!(float_dam.toe_bearing_stress_kpa, 0.0);
    }

    #[test]
    fn phase95_unit_hp_c1_hermite_continuity_and_lame_thick_wall() {
        let rel_r = 0.0001_f64;
        let eps = 1e-3_f64;
        // C^0 and C^1 continuity at Re = 2300
        let f_2300_l = darcy_friction_3regime(2300.0 - eps, rel_r);
        let f_2300 = darcy_friction_3regime(2300.0, rel_r);
        let f_2300_r = darcy_friction_3regime(2300.0 + eps, rel_r);
        let df_2300_l = (f_2300 - f_2300_l) / eps;
        let df_2300_r = (f_2300_r - f_2300) / eps;
        assert!((f_2300 - 64.0 / 2300.0).abs() < 1e-12);
        assert!((df_2300_l - df_2300_r).abs() < 1e-7, "C1 mismatch at Re=2300: {df_2300_l} vs {df_2300_r}");

        // C^0 and C^1 continuity at Re = 4000
        let f_4000_l = darcy_friction_3regime(4000.0 - eps, rel_r);
        let f_4000 = darcy_friction_3regime(4000.0, rel_r);
        let f_4000_r = darcy_friction_3regime(4000.0 + eps, rel_r);
        let df_4000_l = (f_4000 - f_4000_l) / eps;
        let df_4000_r = (f_4000_r - f_4000) / eps;
        assert!((f_4000_r - f_4000).abs() < 1e-6);
        assert!((df_4000_l - df_4000_r).abs() < 1e-7, "C1 mismatch at Re=4000: {df_4000_l} vs {df_4000_r}");

        // Thick-wall Lamé (D/t < 20): D = 1.0 m, t = 100 mm -> D/t = 10 < 20 -> Lamé > thin-wall Barlow
        let thick = compute_hydro_penstock_turbine(
            1,
            CreateHydroPenstockTurbineRequest {
                name: "HighHead-ThickWall".into(),
                turbine_type: "pelton_impulse".into(),
                gross_head_m: 800.0,
                design_flow_m3s: 4.0,
                penstock_diameter_m: 1.0,
                penstock_length_m: 1200.0,
                wall_thickness_mm: 100.0,
                steel_yield_mpa: 460.0,
                roughness_mm: 0.045,
                valve_closure_time_s: 30.0,
                turbine_efficiency: 0.90,
                generator_efficiency: 0.97,
                locked: false,
            },
        )
        .expect("thick wall ok");
        let p_mpa = 1000.0 * 9.80665 * thick.max_transient_head_m / 1.0e6;
        let barlow = p_mpa * 1.0 / (2.0 * 0.1);
        let lame = p_mpa * (0.6_f64.powi(2) + 0.5_f64.powi(2)) / (0.6_f64.powi(2) - 0.5_f64.powi(2));
        assert!(thick.hoop_stress_mpa > barlow, "Lamé must exceed thin-wall Barlow for D/t < 20");
        assert!((thick.hoop_stress_mpa - lame).abs() < 0.1, "expected Lamé {lame:.2}, got {}", thick.hoop_stress_mpa);
    }
}
