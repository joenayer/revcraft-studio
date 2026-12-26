//! Layer 1: Building Energy Modeling (ISO 13790 / ISO 52016-1 Monthly Heat Balance),
//! NYCECC 2020 / Climate Zone 4A Envelope Compliance, and BRE / CIBSE Split-Flux Daylight Factor.

use super::BimModel;
use super::analysis::{HeatFlowDirection, compute_thermal_properties};
use serde::{Deserialize, Serialize};
use std::fmt::Write as _;

/// Standard air volumetric heat capacity `rho_a * c_a` (J/(m^3*K)).
pub const RHO_CP_AIR_J_M3K: f64 = 1200.0;
/// Conversion from I-P U-factor (`Btu/(h*ft^2*F)`) to SI (`W/(m^2*K)`).
pub const IP_TO_SI_U: f64 = 5.678_263_341_1;
/// Conversion from `kWh/(m^2*yr)` to `kBtu/(ft^2*yr)`.
pub const KWH_M2_TO_KBTU_FT2: f64 = 0.316_998;
/// Default ISO 13790 numerical parameter `a_H,0` / `a_C,0`.
pub const DEFAULT_A_0: f64 = 1.0;
/// Default ISO 13790 reference time constant `tau_H,0` / `tau_C,0` (h).
pub const DEFAULT_TAU_0_H: f64 = 15.0;
/// Default medium-mass internal thermal capacity per m^2 floor area (`J/(m^2*K)`).
pub const DEFAULT_CM_PER_M2_MEDIUM: f64 = 165_000.0;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct EnvelopeComponent {
    pub area_m2: f64,
    pub u_w_m2k: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ThermalBridge {
    pub length_m: f64,
    pub psi_w_mk: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ThermalZoneInput {
    pub floor_area_m2: f64,
    pub volume_m3: f64,
    pub roof: EnvelopeComponent,
    pub ground_floor: EnvelopeComponent,
    pub net_walls: EnvelopeComponent,
    pub glazing: EnvelopeComponent,
    pub bridges: Vec<ThermalBridge>,
    pub ach_mech: f64,
    pub eta_hr: f64,
    pub ach_inf: f64,
    pub c_m_j_k: f64,
    pub phi_int_w_m2: f64,
    pub t_set_heat_c: f64,
    pub t_set_cool_c: f64,
    pub cop_heat: f64,
    pub cop_cool: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct MonthlyClimate {
    pub month: u8,
    pub hours: f64,
    pub t_ext_c: f64,
    pub q_sol_kwh: f64,
    pub q_plug_kwh: f64,
    pub q_light_kwh: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MonthlyEnergyResult {
    pub month: u8,
    pub q_ht_heat_kwh: f64,
    pub q_ht_cool_kwh: f64,
    pub q_gn_kwh: f64,
    pub gamma_h: f64,
    pub eta_h_gn: f64,
    pub eta_c_ls: f64,
    pub q_h_nd_kwh: f64,
    pub q_c_nd_kwh: f64,
}

/// Prescriptive envelope baseline preset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EnvelopePreset {
    /// NYCECC 2020 Table 5.5-4 (Climate Zone 4A, NYC / Brooklyn commercial).
    Nycecc2020Zone4A,
    /// Base ASHRAE 90.1-2022 Zone 4A reference limits (IEAD roof / steel-framed wall).
    Ashrae901Zone4A,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EnvelopeCheckItem {
    pub element: String,
    pub actual_value: f64,
    pub limit_value: f64,
    pub unit: String,
    pub pass: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EnvelopeComplianceReport {
    pub preset: EnvelopePreset,
    pub wwr_pct: f64,
    pub all_pass: bool,
    pub checks: Vec<EnvelopeCheckItem>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DaylightWindow {
    pub net_area_m2: f64,
    pub t_vis: f64,
    pub sky_angle_deg: f64,
    pub maintenance_factor: f64,
    pub reflectance: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DaylightRoomInput {
    pub room_name: String,
    pub width_m: f64,
    pub depth_m: f64,
    pub height_m: f64,
    pub r_ceiling: f64,
    pub r_wall: f64,
    pub r_floor: f64,
    pub windows: Vec<DaylightWindow>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DaylightBand {
    BelowMinimum,
    Adequate,
    WellDaylit,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DaylightResult {
    pub room_name: String,
    pub a_tot_m2: f64,
    pub r_mean: f64,
    pub df_avg_pct: f64,
    pub band: DaylightBand,
    pub passes_cibse_office_2pct: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BemReport {
    pub project_name: String,
    pub floor_area_m2: f64,
    pub volume_m3: f64,
    pub h_tr_w_k: f64,
    pub h_ve_w_k: f64,
    pub h_tot_w_k: f64,
    pub tau_hours: f64,
    pub annual_heating_nd_kwh: f64,
    pub annual_cooling_nd_kwh: f64,
    pub site_eui_kwh_m2_yr: f64,
    pub site_eui_kbtu_ft2_yr: f64,
    pub monthly: Vec<MonthlyEnergyResult>,
    pub envelope: EnvelopeComplianceReport,
    pub daylight_rooms: Vec<DaylightResult>,
}

fn round4(v: f64) -> f64 {
    if !v.is_finite() {
        return 0.0;
    }
    let r = (v * 10_000.0).round() / 10_000.0;
    if r.abs() < 1e-12 { 0.0 } else { r }
}

/// Transmission heat transfer coefficient `H_tr` (W/K) per EN ISO 13789.
pub fn transmission_h_tr(z: &ThermalZoneInput) -> f64 {
    let base = z.roof.area_m2.max(0.0) * z.roof.u_w_m2k.max(0.0)
        + z.ground_floor.area_m2.max(0.0) * z.ground_floor.u_w_m2k.max(0.0)
        + z.net_walls.area_m2.max(0.0) * z.net_walls.u_w_m2k.max(0.0)
        + z.glazing.area_m2.max(0.0) * z.glazing.u_w_m2k.max(0.0);
    let bridges: f64 = z.bridges.iter().map(|b| b.length_m.max(0.0) * b.psi_w_mk.max(0.0)).sum();
    base + bridges
}

/// Ventilation & infiltration heat transfer coefficient `H_ve` (W/K).
/// Heat recovery efficiency `eta_hr` applies strictly to mechanical airflow `ach_mech`.
pub fn ventilation_h_ve(volume_m3: f64, ach_mech: f64, eta_hr: f64, ach_inf: f64) -> f64 {
    let hr = eta_hr.clamp(0.0, 1.0);
    let ach_eff = ach_mech.max(0.0) * (1.0 - hr) + ach_inf.max(0.0);
    let v_dot = volume_m3.max(0.0) * ach_eff / 3600.0;
    RHO_CP_AIR_J_M3K * v_dot
}

/// Building thermal time constant `tau` (hours).
pub fn time_constant_hours(c_m_j_k: f64, h_tot_w_k: f64) -> f64 {
    if !(c_m_j_k.is_finite() && h_tot_w_k.is_finite() && h_tot_w_k > 1e-9) {
        return 0.0;
    }
    (c_m_j_k.max(0.0)) / (3600.0 * h_tot_w_k)
}

/// ISO 13790 / ISO 52016-1 monthly utilization factor `eta(gamma, a)` with exact
/// `gamma = 1` singularity branch and large-`gamma` overflow guard.
pub fn utilization_factor(gamma: f64, a_param: f64) -> f64 {
    if !gamma.is_finite() || !a_param.is_finite() || a_param <= 0.0 {
        return 0.0;
    }
    if gamma <= 0.0 {
        return 1.0;
    }
    if (gamma - 1.0).abs() < 1e-9 {
        return a_param / (a_param + 1.0);
    }
    let num = 1.0 - gamma.powf(a_param);
    let den = 1.0 - gamma.powf(a_param + 1.0);
    if !num.is_finite() || !den.is_finite() || den.abs() < 1e-15 {
        return if gamma > 1.0 { 1.0 / gamma } else { 1.0 };
    }
    (num / den).clamp(0.0, 1.0)
}

/// Evaluates one month of ISO 13790 / ISO 52016-1 heating & cooling demand.
pub fn eval_month(z: &ThermalZoneInput, m: &MonthlyClimate) -> MonthlyEnergyResult {
    let h_tr = transmission_h_tr(z);
    let h_ve = ventilation_h_ve(z.volume_m3, z.ach_mech, z.eta_hr, z.ach_inf);
    let h_tot = h_tr + h_ve;
    let tau = time_constant_hours(z.c_m_j_k, h_tot);
    let a_param = DEFAULT_A_0 + tau / DEFAULT_TAU_0_H;

    let hours = m.hours.max(0.0);
    let q_int = z.phi_int_w_m2.max(0.0) * z.floor_area_m2.max(0.0) * hours / 1000.0;
    let q_gn = q_int + m.q_sol_kwh.max(0.0);

    // Heating balance
    let q_ht_heat = h_tot * (z.t_set_heat_c - m.t_ext_c) * hours / 1000.0;
    let (gamma_h, eta_h_gn, q_h_nd) = if q_ht_heat <= 0.0 {
        (0.0, 0.0, 0.0)
    } else {
        let g = q_gn / q_ht_heat;
        let eta = utilization_factor(g, a_param);
        (g, eta, (q_ht_heat - eta * q_gn).max(0.0))
    };

    // Cooling balance
    let q_ht_cool = h_tot * (z.t_set_cool_c - m.t_ext_c) * hours / 1000.0;
    let (eta_c_ls, q_c_nd) = if q_gn <= 0.0 {
        (0.0, 0.0)
    } else if q_ht_cool <= 0.0 {
        (1.0, (q_gn - q_ht_cool).max(0.0))
    } else {
        let lambda_c = q_ht_cool / q_gn;
        let eta = utilization_factor(lambda_c, a_param);
        (eta, (q_gn - eta * q_ht_cool).max(0.0))
    };

    MonthlyEnergyResult {
        month: m.month,
        q_ht_heat_kwh: q_ht_heat,
        q_ht_cool_kwh: q_ht_cool,
        q_gn_kwh: q_gn,
        gamma_h,
        eta_h_gn,
        eta_c_ls,
        q_h_nd_kwh: q_h_nd,
        q_c_nd_kwh: q_c_nd,
    }
}

/// Checks building envelope against NYCECC 2020 Table 5.5-4 or ASHRAE 90.1 Zone 4A limits.
pub fn check_envelope_compliance(
    preset: EnvelopePreset,
    wall_u: f64,
    roof_u: f64,
    floor_u: f64,
    window_u: f64,
    wwr_pct: f64,
) -> EnvelopeComplianceReport {
    let (max_wall, max_roof, max_floor, max_win) = match preset {
        EnvelopePreset::Nycecc2020Zone4A => (
            0.061 * IP_TO_SI_U, // 0.3464 W/(m2*K) steel-framed wall
            0.030 * IP_TO_SI_U, // 0.1703 W/(m2*K) IEAD roof
            0.057 * IP_TO_SI_U, // 0.3237 W/(m2*K) mass floor
            0.300 * IP_TO_SI_U, // 1.7035 W/(m2*K) metal fixed fenestration
        ),
        EnvelopePreset::Ashrae901Zone4A => (
            0.064 * IP_TO_SI_U, // 0.3634 W/(m2*K)
            0.032 * IP_TO_SI_U, // 0.1817 W/(m2*K)
            0.057 * IP_TO_SI_U, // 0.3237 W/(m2*K)
            0.360 * IP_TO_SI_U, // 2.0442 W/(m2*K)
        ),
    };
    let checks = vec![
        EnvelopeCheckItem {
            element: "Opaque Wall U-Value".into(),
            actual_value: round4(wall_u),
            limit_value: round4(max_wall),
            unit: "W/(m²·K)".into(),
            pass: wall_u <= max_wall + 1e-6,
        },
        EnvelopeCheckItem {
            element: "Roof U-Value".into(),
            actual_value: round4(roof_u),
            limit_value: round4(max_roof),
            unit: "W/(m²·K)".into(),
            pass: roof_u <= max_roof + 1e-6,
        },
        EnvelopeCheckItem {
            element: "Floor U-Value".into(),
            actual_value: round4(floor_u),
            limit_value: round4(max_floor),
            unit: "W/(m²·K)".into(),
            pass: floor_u <= max_floor + 1e-6,
        },
        EnvelopeCheckItem {
            element: "Fenestration U-Value".into(),
            actual_value: round4(window_u),
            limit_value: round4(max_win),
            unit: "W/(m²·K)".into(),
            pass: window_u <= max_win + 1e-6,
        },
        EnvelopeCheckItem {
            element: "Window-to-Wall Ratio (WWR)".into(),
            actual_value: round4(wwr_pct),
            limit_value: 40.0,
            unit: "%".into(),
            pass: wwr_pct <= 40.0 + 1e-6,
        },
    ];
    let all_pass = checks.iter().all(|c| c.pass);
    EnvelopeComplianceReport { preset, wwr_pct: round4(wwr_pct), all_pass, checks }
}

/// Computes BRE / CIBSE split-flux Average Daylight Factor (`DF_avg` %) for a room.
/// Note: `DF_avg` is a static screening metric (BS 8206-2 / CIBSE LG10), distinct from
/// climate-based hourly grid simulations required for full EN 17037 or LEED v4.1 EQ Daylight.
pub fn split_flux_daylight_factor(room: &DaylightRoomInput) -> DaylightResult {
    let w = room.width_m.max(0.1);
    let d = room.depth_m.max(0.1);
    let h = room.height_m.max(0.1);
    let a_ceil = w * d;
    let a_floor = w * d;
    let a_wall_gross = 2.0 * (w + d) * h;
    let a_glaz_raw: f64 = room.windows.iter().map(|win| win.net_area_m2.max(0.0)).sum();
    let a_glaz = a_glaz_raw.min(a_wall_gross);
    let a_wall_net = (a_wall_gross - a_glaz).max(0.0);
    let a_tot = a_ceil + a_floor + a_wall_net + a_glaz;

    let glaz_refl_sum: f64 = room.windows.iter().map(|win| win.net_area_m2.max(0.0) * win.reflectance.clamp(0.0, 0.99)).sum();
    let r_mean = if a_tot > 1e-9 {
        ((a_ceil * room.r_ceiling.clamp(0.0, 0.99)
            + a_floor * room.r_floor.clamp(0.0, 0.99)
            + a_wall_net * room.r_wall.clamp(0.0, 0.99)
            + glaz_refl_sum)
            / a_tot)
            .clamp(0.0, 0.99)
    } else {
        0.5
    };

    let num: f64 = room
        .windows
        .iter()
        .map(|win| {
            win.t_vis.clamp(0.0, 1.0)
                * win.net_area_m2.max(0.0)
                * win.sky_angle_deg.clamp(0.0, 180.0)
                * win.maintenance_factor.clamp(0.0, 1.0)
        })
        .sum();
    let den = a_tot * (1.0 - r_mean * r_mean);
    let df_avg_pct = if den > 1e-9 { num / den } else { 0.0 };
    let band = if df_avg_pct >= 5.0 {
        DaylightBand::WellDaylit
    } else if df_avg_pct >= 2.0 {
        DaylightBand::Adequate
    } else {
        DaylightBand::BelowMinimum
    };

    DaylightResult {
        room_name: room.room_name.clone(),
        a_tot_m2: a_tot,
        r_mean,
        df_avg_pct,
        band,
        passes_cibse_office_2pct: df_avg_pct >= 2.0,
    }
}

/// Default 12-month NYC / Brooklyn (Climate Zone 4A) representative climate profile.
pub fn nyc_zone4a_climate(glazing_area_m2: f64, floor_area_m2: f64) -> [MonthlyClimate; 12] {
    let months: [(u8, f64, f64, f64); 12] = [
        (1, 744.0, 0.5, 45.0),
        (2, 672.0, 2.0, 58.0),
        (3, 744.0, 6.0, 82.0),
        (4, 720.0, 11.8, 98.0),
        (5, 744.0, 17.4, 112.0),
        (6, 720.0, 22.4, 118.0),
        (7, 744.0, 25.0, 122.0),
        (8, 744.0, 24.2, 110.0),
        (9, 720.0, 20.1, 90.0),
        (10, 744.0, 13.8, 72.0),
        (11, 720.0, 8.4, 50.0),
        (12, 744.0, 3.1, 40.0),
    ];
    let shgc = 0.36;
    let mut out = [MonthlyClimate { month: 1, hours: 744.0, t_ext_c: 0.5, q_sol_kwh: 0.0, q_plug_kwh: 0.0, q_light_kwh: 0.0 }; 12];
    for (i, &(m, hours, t_ext, irr_kwh_m2)) in months.iter().enumerate() {
        out[i] = MonthlyClimate {
            month: m,
            hours,
            t_ext_c: t_ext,
            q_sol_kwh: glazing_area_m2.max(0.0) * shgc * irr_kwh_m2,
            q_plug_kwh: floor_area_m2.max(0.0) * 1.6,
            q_light_kwh: floor_area_m2.max(0.0) * 1.2,
        };
    }
    out
}

/// Runs full Building Energy Modeling (ISO 13790/52016 + NYCECC 2020 Zone 4A + BRE Daylight)
/// directly on a `BimModel`.
pub fn analyze_model_bem(model: &BimModel, preset: EnvelopePreset) -> BemReport {
    let floor_area: f64 = model.floors.values().map(|f| crate::geom::polygon_area_2d(&f.boundary).abs()).sum::<f64>().max(1.0);
    let roof_area: f64 = model
        .roofs
        .values()
        .map(|r| crate::geom::polygon_area_2d(&r.boundary).abs())
        .sum::<f64>()
        .max(floor_area / (model.floors.len().max(1) as f64));
    let ground_area = floor_area / (model.floors.len().max(1) as f64);

    let mut wall_gross_area = 0.0_f64;
    let mut wall_u_weighted = 0.0_f64;
    for w in model.walls.values() {
        let len = w.length_m();
        let a = (len * w.height_m).max(0.0);
        let u = model
            .assemblies
            .get(&w.assembly_type)
            .map_or(0.32, |wt| compute_thermal_properties(wt, HeatFlowDirection::Horizontal).u_value_w_m2k);
        wall_gross_area += a;
        wall_u_weighted += a * u;
    }
    let avg_wall_u = if wall_gross_area > 1e-6 { wall_u_weighted / wall_gross_area } else { 0.32 };
    let glazing_area: f64 = model.windows.values().map(|win| (win.width_m * win.height_m).max(0.0)).sum();
    let net_wall_area = (wall_gross_area - glazing_area).max(0.0);
    let wwr_pct = if wall_gross_area > 1e-6 { (glazing_area / wall_gross_area * 100.0).min(100.0) } else { 0.0 };

    let avg_height = model.walls.values().map(|w| w.height_m).fold(0.0_f64, f64::max).max(3.0);
    let volume_m3 = floor_area * avg_height;
    let roof_u = 0.165;
    let floor_u = 0.25;
    let window_u = 1.60;

    let zone = ThermalZoneInput {
        floor_area_m2: floor_area,
        volume_m3,
        roof: EnvelopeComponent { area_m2: roof_area, u_w_m2k: roof_u },
        ground_floor: EnvelopeComponent { area_m2: ground_area, u_w_m2k: floor_u },
        net_walls: EnvelopeComponent { area_m2: net_wall_area, u_w_m2k: avg_wall_u },
        glazing: EnvelopeComponent { area_m2: glazing_area, u_w_m2k: window_u },
        bridges: vec![ThermalBridge { length_m: (ground_area.sqrt() * 4.0), psi_w_mk: 0.08 }],
        ach_mech: 0.50,
        eta_hr: 0.75,
        ach_inf: 0.15,
        c_m_j_k: DEFAULT_CM_PER_M2_MEDIUM * floor_area,
        phi_int_w_m2: 4.5,
        t_set_heat_c: 20.0,
        t_set_cool_c: 24.0,
        cop_heat: 3.2,
        cop_cool: 3.8,
    };

    let h_tr = transmission_h_tr(&zone);
    let h_ve = ventilation_h_ve(zone.volume_m3, zone.ach_mech, zone.eta_hr, zone.ach_inf);
    let h_tot = h_tr + h_ve;
    let tau = time_constant_hours(zone.c_m_j_k, h_tot);

    let climate = nyc_zone4a_climate(glazing_area, floor_area);
    let mut monthly = Vec::with_capacity(12);
    let mut annual_heat = 0.0_f64;
    let mut annual_cool = 0.0_f64;
    let mut total_site_kwh = 0.0_f64;
    for mc in &climate {
        let res = eval_month(&zone, mc);
        annual_heat += res.q_h_nd_kwh;
        annual_cool += res.q_c_nd_kwh;
        total_site_kwh += res.q_h_nd_kwh / zone.cop_heat + res.q_c_nd_kwh / zone.cop_cool + mc.q_plug_kwh + mc.q_light_kwh;
        monthly.push(res);
    }
    let eui_si = total_site_kwh / floor_area;
    let eui_ip = eui_si * KWH_M2_TO_KBTU_FT2;

    let envelope = check_envelope_compliance(preset, avg_wall_u, roof_u, floor_u, window_u, wwr_pct);

    // Per-room BRE split-flux daylight factor screening
    let mut daylight_rooms = Vec::new();
    let total_rooms = model.rooms.len().max(1) as f64;
    for r in model.rooms.values() {
        let area = crate::geom::polygon_area_2d(&r.boundary).abs().max(1.0);
        let side = area.sqrt();
        let room_glaz = (glazing_area / total_rooms).max(0.0);
        let input = DaylightRoomInput {
            room_name: r.name.clone(),
            width_m: side,
            depth_m: side,
            height_m: r.height_m.max(2.4),
            r_ceiling: 0.75,
            r_wall: 0.50,
            r_floor: 0.25,
            windows: if room_glaz > 0.0 {
                vec![DaylightWindow {
                    net_area_m2: room_glaz,
                    t_vis: 0.72,
                    sky_angle_deg: 90.0,
                    maintenance_factor: 0.85,
                    reflectance: 0.10,
                }]
            } else {
                vec![]
            },
        };
        daylight_rooms.push(split_flux_daylight_factor(&input));
    }

    BemReport {
        project_name: model.project_name.clone(),
        floor_area_m2: round4(floor_area),
        volume_m3: round4(volume_m3),
        h_tr_w_k: round4(h_tr),
        h_ve_w_k: round4(h_ve),
        h_tot_w_k: round4(h_tot),
        tau_hours: round4(tau),
        annual_heating_nd_kwh: round4(annual_heat),
        annual_cooling_nd_kwh: round4(annual_cool),
        site_eui_kwh_m2_yr: round4(eui_si),
        site_eui_kbtu_ft2_yr: round4(eui_ip),
        monthly,
        envelope,
        daylight_rooms,
    }
}

/// Formats a `BemReport` as Markdown.
pub fn bem_report_to_markdown(rep: &BemReport) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "# RevCraft Building Energy Model (ISO 13790 / NYCECC 2020) & Daylight");
    let _ = writeln!(
        out,
        "\n- **Project**: `{}` ({:.1} m², {:.1} m³)\n- **Heat Transfer**: $H_{{tr}} = {:.2}$ W/K, $H_{{ve}} = {:.2}$ W/K, $H_{{tot}} = {:.2}$ W/K ($\\tau = {:.1}$ h)\n- **Annual Demand**: Heating = **{:.1} kWh**, Cooling = **{:.1} kWh**\n- **Site EUI**: **{:.2} kWh/(m²·yr)** (**{:.2} kBtu/(ft²·yr)**)\n",
        rep.project_name,
        rep.floor_area_m2,
        rep.volume_m3,
        rep.h_tr_w_k,
        rep.h_ve_w_k,
        rep.h_tot_w_k,
        rep.tau_hours,
        rep.annual_heating_nd_kwh,
        rep.annual_cooling_nd_kwh,
        rep.site_eui_kwh_m2_yr,
        rep.site_eui_kbtu_ft2_yr
    );
    let _ = writeln!(out, "## Envelope Compliance ({:?})", rep.envelope.preset);
    let _ = writeln!(out, "| Element | Actual | Limit | Unit | Status |");
    let _ = writeln!(out, "|---|---:|---:|---|---|");
    for c in &rep.envelope.checks {
        let _ = writeln!(
            out,
            "| {} | {:.4} | {:.4} | {} | {} |",
            c.element,
            c.actual_value,
            c.limit_value,
            c.unit,
            if c.pass { "PASS" } else { "FAIL" }
        );
    }
    if !rep.daylight_rooms.is_empty() {
        let _ = writeln!(out, "\n## BRE / CIBSE Split-Flux Daylight Screening");
        let _ = writeln!(out, "| Room | A_tot (m²) | R_mean | DF_avg (%) | Band | ≥2.0% |");
        let _ = writeln!(out, "|---|---:|---:|---:|---|---|");
        for d in &rep.daylight_rooms {
            let _ = writeln!(
                out,
                "| `{}` | {:.1} | {:.3} | {:.2}% | {:?} | {} |",
                d.room_name,
                d.a_tot_m2,
                d.r_mean,
                d.df_avg_pct,
                d.band,
                if d.passes_cibse_office_2pct { "PASS" } else { "FAIL" }
            );
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso13790_single_zone_thermal_balance_matches_verified_benchmark() {
        let z = ThermalZoneInput {
            floor_area_m2: 80.0,
            volume_m3: 240.0,
            roof: EnvelopeComponent { area_m2: 80.0, u_w_m2k: 0.18 },
            ground_floor: EnvelopeComponent { area_m2: 80.0, u_w_m2k: 0.25 },
            net_walls: EnvelopeComponent { area_m2: 96.0, u_w_m2k: 0.30 },
            glazing: EnvelopeComponent { area_m2: 12.0, u_w_m2k: 1.60 },
            bridges: vec![ThermalBridge { length_m: 1.0, psi_w_mk: 4.0 }],
            ach_mech: 0.50,
            eta_hr: 0.75,
            ach_inf: 0.15,
            c_m_j_k: 13_200_000.0,
            phi_int_w_m2: 4.0,
            t_set_heat_c: 20.0,
            t_set_cool_c: 24.0,
            cop_heat: 3.0,
            cop_cool: 3.5,
        };

        let h_tr = transmission_h_tr(&z);
        let h_ve = ventilation_h_ve(z.volume_m3, z.ach_mech, z.eta_hr, z.ach_inf);
        let h_tot = h_tr + h_ve;
        let tau = time_constant_hours(z.c_m_j_k, h_tot);
        let a_h = DEFAULT_A_0 + tau / DEFAULT_TAU_0_H;

        assert!((h_tr - 86.4).abs() < 1e-6, "h_tr={h_tr}");
        assert!((h_ve - 22.0).abs() < 1e-6, "h_ve={h_ve}");
        assert!((h_tot - 108.4).abs() < 1e-6, "h_tot={h_tot}");
        assert!((tau - 33.825_338).abs() < 1e-4, "tau={tau}");
        assert!((a_h - 3.255_023).abs() < 1e-4, "a_h={a_h}");
        assert!((utilization_factor(1.0, a_h) - 0.764_984).abs() < 1e-5);

        // January heating
        let jan =
            eval_month(&z, &MonthlyClimate { month: 1, hours: 744.0, t_ext_c: 0.5, q_sol_kwh: 480.0, q_plug_kwh: 0.0, q_light_kwh: 0.0 });
        assert!((jan.q_ht_heat_kwh - 1_572.667_2).abs() < 1e-3);
        assert!((jan.q_gn_kwh - 718.08).abs() < 1e-3);
        assert!((jan.gamma_h - 0.456_600).abs() < 1e-5);
        assert!((jan.eta_h_gn - 0.956_082).abs() < 1e-5);
        assert!((jan.q_h_nd_kwh - 886.123_615).abs() < 1e-3);

        // July cooling (T_e >= T_set,C)
        let jul =
            eval_month(&z, &MonthlyClimate { month: 7, hours: 744.0, t_ext_c: 25.0, q_sol_kwh: 900.0, q_plug_kwh: 0.0, q_light_kwh: 0.0 });
        assert!((jul.q_ht_cool_kwh - (-80.649_6)).abs() < 1e-3);
        assert!((jul.q_c_nd_kwh - 1_218.729_6).abs() < 1e-3);

        // May shoulder cooling
        let may =
            eval_month(&z, &MonthlyClimate { month: 5, hours: 744.0, t_ext_c: 18.0, q_sol_kwh: 720.0, q_plug_kwh: 0.0, q_light_kwh: 0.0 });
        assert!((may.eta_c_ls - 0.943_329).abs() < 1e-5);
        assert!((may.q_c_nd_kwh - 501.605_534).abs() < 1e-3);
    }

    #[test]
    fn bre_split_flux_daylight_factor_matches_verified_benchmark() {
        let make_room = |m: f64| DaylightRoomInput {
            room_name: "Studio_101".into(),
            width_m: 6.0,
            depth_m: 5.0,
            height_m: 3.0,
            r_ceiling: 0.75,
            r_wall: 0.50,
            r_floor: 0.25,
            windows: vec![
                DaylightWindow { net_area_m2: 3.0, t_vis: 0.72, sky_angle_deg: 90.0, maintenance_factor: m, reflectance: 0.10 },
                DaylightWindow { net_area_m2: 3.0, t_vis: 0.72, sky_angle_deg: 90.0, maintenance_factor: m, reflectance: 0.10 },
            ],
        };
        let r85 = split_flux_daylight_factor(&make_room(0.85));
        assert!((r85.a_tot_m2 - 126.0).abs() < 1e-6);
        assert!((r85.r_mean - 0.480_952).abs() < 1e-5);
        assert!((r85.df_avg_pct - 3.412_136).abs() < 1e-4);
        assert_eq!(r85.band, DaylightBand::Adequate);
        assert!(r85.passes_cibse_office_2pct);

        let r100 = split_flux_daylight_factor(&make_room(1.0));
        assert!((r100.df_avg_pct - 4.014_278).abs() < 1e-4);
    }
}
