//! Phase 22 — Building Energy Modeling (BEM), Analytical MEP Spaces (`OST_MEPSpaces`),
//! HVAC Thermal Zones (`OST_HVAC_Zones`), ISO 13790 / ISO 52016-1 Monthly & Annual Heat Balance,
//! NYCECC 2020 / ASHRAE 90.1-2022 Zone 4A Envelope Compliance, BRE/CIBSE Split-Flux Daylight Factor,
//! Clean-Room gbXML 6.01 & Native IFC4 Export, and 1-Step Undo/Redo.

use axum::{
    Json,
    extract::{Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use revcraft_cloud_workshare::Role;
use revcraft_rvt_writer::{
    CategoryId, EnergySpaceSpec, EnvelopeSurfaceKind, HvacServiceKind, HvacZoneSpec, SpaceConditionKind, ThermalEnvelopeSurfaceSpec,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

use crate::{
    MAX_COORD_M, StudioCommand, StudioState, ensure_workset_not_locked_by_other,
    phase5::{StudioEnergySpaceRecord, StudioHvacZoneRecord},
    require_studio_role,
};

/// Active energy-space cap; `MAX_TOTAL_ENERGY_SPACE_RECORDS` caps active + tombstoned
/// catalog entries strictly below the `MAX_WRITER_ENERGY_SPACES` RvtWriter ceiling.
pub const MAX_STUDIO_ENERGY_SPACES: usize = 256;
const MAX_TOTAL_ENERGY_SPACE_RECORDS: usize = MAX_STUDIO_ENERGY_SPACES * 4;
const MAX_WRITER_ENERGY_SPACES: usize = 2048;

/// Active HVAC-zone cap; `MAX_TOTAL_HVAC_ZONE_RECORDS` caps active + tombstoned
/// catalog entries strictly below the `MAX_WRITER_HVAC_ZONES` RvtWriter ceiling.
pub const MAX_STUDIO_HVAC_ZONES: usize = 128;
const MAX_TOTAL_HVAC_ZONE_RECORDS: usize = MAX_STUDIO_HVAC_ZONES * 4;
const MAX_WRITER_HVAC_ZONES: usize = 1024;

const MAX_NAME_LEN: usize = 64;
const MAX_NUMBER_LEN: usize = 32;
const MAX_ENVELOPE_SURFACES_API: usize = 64;
const MAX_ZONE_SPACES_API: usize = 256;
const MAX_AREA_M2: f64 = 1_000_000.0;
const MAX_VOLUME_M3: f64 = 50_000_000.0;
const MAX_CAPACITY_W: f64 = 100_000_000.0;
const MAX_AIRFLOW_L_S: f64 = 1_000_000.0;

/// IP-to-SI U-value conversion: `U_SI [W/(m^2*K)] = 5.6782633411 * U_IP [Btu/(h*ft^2*F)]`.
const IP_TO_SI_U: f64 = 5.678_263_341_1;
/// EUI conversion: `1 kWh/(m^2*yr) = 0.316998 kBtu/(ft^2*yr)`.
const KWH_M2_TO_KBTU_FT2: f64 = 0.316_998;
/// ISO 13790 air volumetric heat capacity `rho * c_p = 1200 J/(m^3*K)`.
const ISO_RHO_CP_J_M3K: f64 = 1200.0;
/// Medium-weight building internal heat capacity `C_m` per m^2 floor area (ISO 13790 Table 12: 165,000 J/(m^2*K)).
const ISO_CM_PER_M2_J_K: f64 = 165_000.0;

pub const DEFAULT_WINTER_OUTDOOR_C: f64 = -10.0;
pub const DEFAULT_SUMMER_OUTDOOR_C: f64 = 33.5;
pub const DEFAULT_LPD_LIMIT_W_M2: f64 = 9.0;

/// NYC / Brooklyn Climate Zone 4A representative monthly mean outdoor temperatures (C).
const ZONE_4A_MONTHLY_TEMP_C: [f64; 12] = [0.3, 1.8, 6.2, 12.1, 17.6, 22.8, 25.6, 24.9, 20.8, 14.5, 8.9, 3.2];
const MONTH_DAYS: [f64; 12] = [31.0, 28.0, 31.0, 30.0, 31.0, 30.0, 31.0, 31.0, 30.0, 31.0, 30.0, 31.0];
/// Zone 4A representative monthly mean incident solar irradiance on vertical fenestration (W/m^2).
const ZONE_4A_MONTHLY_SOLAR_W_M2: [f64; 12] = [55.0, 80.0, 110.0, 130.0, 145.0, 155.0, 150.0, 135.0, 115.0, 90.0, 60.0, 48.0];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnergyCodePreset {
    Nycecc2020,
    Ashrae901,
}

impl EnergyCodePreset {
    pub fn parse(raw: Option<&str>) -> Result<Self, (StatusCode, String)> {
        match raw.map(str::trim).filter(|s| !s.is_empty()).map(str::to_ascii_lowercase).as_deref() {
            None | Some("nycecc2020") | Some("nycecc-2020") | Some("nycecc-2020-4a") => Ok(Self::Nycecc2020),
            Some("ashrae901") | Some("ashrae-90.1") | Some("ashrae-90.1-2022") | Some("ashrae-90.1-2022-4a") => Ok(Self::Ashrae901),
            Some(other) => {
                Err((StatusCode::BAD_REQUEST, format!("unsupported energy code preset '{other}' (use nycecc2020 or ashrae901)")))
            }
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Nycecc2020 => "NYCECC-2020-4A",
            Self::Ashrae901 => "ASHRAE-90.1-2022-4A",
        }
    }

    const fn roof_u_max_si(self) -> f64 {
        0.032 * IP_TO_SI_U
    }

    const fn wall_u_max_si(self) -> f64 {
        match self {
            Self::Nycecc2020 => 0.055 * IP_TO_SI_U,
            Self::Ashrae901 => 0.064 * IP_TO_SI_U,
        }
    }

    const fn fenestration_u_max_si(self) -> f64 {
        match self {
            Self::Nycecc2020 => 0.36 * IP_TO_SI_U,
            Self::Ashrae901 => 0.38 * IP_TO_SI_U,
        }
    }

    const fn fenestration_shgc_max(self) -> f64 {
        0.36
    }

    const fn wwr_max_pct(self) -> f64 {
        40.0
    }
}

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

fn parse_condition(raw: Option<&str>) -> Result<SpaceConditionKind, (StatusCode, String)> {
    match raw.map(str::trim).filter(|s| !s.is_empty()).map(str::to_ascii_lowercase).as_deref() {
        None | Some("conditioned") => Ok(SpaceConditionKind::Conditioned),
        Some("unconditioned") => Ok(SpaceConditionKind::Unconditioned),
        Some("plenum") => Ok(SpaceConditionKind::Plenum),
        Some("vented") => Ok(SpaceConditionKind::Vented),
        Some(other) => {
            Err((StatusCode::BAD_REQUEST, format!("unsupported condition '{other}' (use conditioned, unconditioned, plenum, or vented)")))
        }
    }
}

fn parse_surface_kind(raw: &str) -> Result<EnvelopeSurfaceKind, (StatusCode, String)> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "exterior_wall" | "exteriorwall" | "wall" => Ok(EnvelopeSurfaceKind::ExteriorWall),
        "roof" => Ok(EnvelopeSurfaceKind::Roof),
        "slab_on_grade" | "slabongrade" | "slab" => Ok(EnvelopeSurfaceKind::SlabOnGrade),
        "exposed_floor" | "exposedfloor" | "floor" => Ok(EnvelopeSurfaceKind::ExposedFloor),
        "glazing" | "window" => Ok(EnvelopeSurfaceKind::Glazing),
        "skylight" => Ok(EnvelopeSurfaceKind::Skylight),
        other => Err((
            StatusCode::BAD_REQUEST,
            format!(
                "unsupported envelope surface kind '{other}' (use exterior_wall, roof, slab_on_grade, exposed_floor, glazing, or skylight)"
            ),
        )),
    }
}

fn parse_service_kind(raw: &str) -> Result<HvacServiceKind, (StatusCode, String)> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "vav" => Ok(HvacServiceKind::Vav),
        "fcu" => Ok(HvacServiceKind::Fcu),
        "radiant" => Ok(HvacServiceKind::Radiant),
        "heat_pump" | "heatpump" => Ok(HvacServiceKind::HeatPump),
        "doas" => Ok(HvacServiceKind::Doas),
        "natural_ventilation" | "naturalventilation" => Ok(HvacServiceKind::NaturalVentilation),
        other => Err((
            StatusCode::BAD_REQUEST,
            format!("unsupported HVAC service_kind '{other}' (use vav, fcu, radiant, heat_pump, doas, or natural_ventilation)"),
        )),
    }
}

fn alloc_next_writer_id(w: &revcraft_rvt_writer::RvtWriter) -> Result<u32, (StatusCode, String)> {
    w.max_used_id().max(100).checked_add(1).ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "element id space exhausted".to_string()))
}

fn default_occupant_count() -> f64 {
    0.0
}
fn default_lighting_w_m2() -> f64 {
    8.0
}
fn default_equipment_w_m2() -> f64 {
    10.0
}
fn default_outdoor_air() -> f64 {
    8.5
}
fn default_heating_setpoint() -> f64 {
    20.0
}
fn default_cooling_setpoint() -> f64 {
    24.0
}
fn default_infiltration_ach() -> f64 {
    0.3
}
fn default_reflectance() -> f64 {
    0.5
}
fn default_sky_angle() -> f64 {
    80.0
}
fn default_maintenance_factor() -> f64 {
    0.85
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateEnvelopeSurfaceInput {
    pub kind: String,
    pub area_m2: f64,
    pub u_value_w_m2k: f64,
    #[serde(default)]
    pub shgc: Option<f64>,
    #[serde(default)]
    pub visible_transmittance: Option<f64>,
    pub azimuth_deg: f64,
    pub tilt_deg: f64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateEnergySpaceRequest {
    pub name: String,
    pub number: String,
    #[serde(default)]
    pub level_id: Option<u32>,
    #[serde(default)]
    pub room_id: Option<u32>,
    #[serde(default)]
    pub condition: Option<String>,
    pub floor_area_m2: f64,
    pub volume_m3: f64,
    #[serde(default = "default_occupant_count")]
    pub occupant_count: f64,
    #[serde(default = "default_lighting_w_m2")]
    pub lighting_w_m2: f64,
    #[serde(default = "default_equipment_w_m2")]
    pub equipment_w_m2: f64,
    #[serde(default = "default_outdoor_air")]
    pub outdoor_air_l_s_person: f64,
    #[serde(default = "default_heating_setpoint")]
    pub heating_setpoint_c: f64,
    #[serde(default = "default_cooling_setpoint")]
    pub cooling_setpoint_c: f64,
    #[serde(default = "default_infiltration_ach")]
    pub infiltration_ach: f64,
    #[serde(default)]
    pub envelope_surfaces: Vec<CreateEnvelopeSurfaceInput>,
    pub bbox_min_m: [f64; 3],
    pub bbox_max_m: [f64; 3],
    #[serde(default = "default_reflectance")]
    pub interior_reflectance: f64,
    #[serde(default = "default_sky_angle")]
    pub sky_angle_deg: f64,
    #[serde(default = "default_maintenance_factor")]
    pub maintenance_factor: f64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateHvacZoneRequest {
    pub name: String,
    pub service_kind: String,
    pub space_ids: Vec<u32>,
    pub design_supply_airflow_l_s: f64,
    pub cooling_capacity_w: f64,
    pub heating_capacity_w: f64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnergyScheduleQuery {
    #[serde(default)]
    pub winter_c: Option<f64>,
    #[serde(default)]
    pub summer_c: Option<f64>,
    #[serde(default)]
    pub lpd_limit_w_m2: Option<f64>,
    #[serde(default)]
    pub code: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CreateEnergySpaceResponse {
    pub space_id: u32,
    pub name: String,
    pub number: String,
    pub level_id: u32,
    pub surface_count: usize,
    pub space_count: usize,
    pub envelope_compliant: bool,
    pub daylight_factor_pct: f64,
    pub daylight_band: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct CreateHvacZoneResponse {
    pub zone_id: u32,
    pub name: String,
    pub service_kind: String,
    pub space_count: usize,
    pub zone_count: usize,
    pub undersized_heating: bool,
    pub undersized_cooling: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct StudioEnergySpaceScheduleRow {
    pub space_id: u32,
    pub number: String,
    pub name: String,
    pub condition: String,
    pub floor_area_m2: f64,
    pub ua_w_k: f64,
    pub total_heating_load_w: f64,
    pub total_cooling_load_w: f64,
    pub lpd_compliant: bool,
    pub annual_heating_kwh: f64,
    pub annual_cooling_kwh: f64,
    pub wwr_pct: f64,
    pub daylight_factor_pct: f64,
    pub daylight_band: String,
    pub envelope_issues: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct StudioHvacZoneScheduleRow {
    pub zone_id: u32,
    pub name: String,
    pub service_kind: String,
    pub space_count: usize,
    pub total_area_m2: f64,
    pub total_heating_load_w: f64,
    pub total_cooling_load_w: f64,
    pub heating_capacity_w: f64,
    pub cooling_capacity_w: f64,
    pub undersized_heating: bool,
    pub undersized_cooling: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct StudioEnergyScheduleResponse {
    pub code_preset: String,
    pub winter_outdoor_c: f64,
    pub summer_outdoor_c: f64,
    pub lpd_limit_w_m2: f64,
    pub space_count: usize,
    pub zone_count: usize,
    pub total_conditioned_area_m2: f64,
    pub total_heating_load_w: f64,
    pub total_cooling_load_w: f64,
    pub lpd_violations: usize,
    pub annual_heating_kwh: f64,
    pub annual_cooling_kwh: f64,
    pub eui_kwh_m2_yr: f64,
    pub eui_kbtu_ft2_yr: f64,
    pub building_wwr_pct: f64,
    pub wwr_compliant: bool,
    pub envelope_violations: usize,
    pub envelope_compliant: bool,
    pub spaces: Vec<StudioEnergySpaceScheduleRow>,
    pub zones: Vec<StudioHvacZoneScheduleRow>,
}

fn utilization_factor(ratio: f64, a: f64) -> f64 {
    if !ratio.is_finite() || ratio <= 0.0 {
        1.0
    } else if (ratio - 1.0).abs() < 1e-9 {
        a / (a + 1.0)
    } else {
        let num = 1.0 - ratio.powf(a);
        let den = 1.0 - ratio.powf(a + 1.0);
        if den.abs() < 1e-12 { a / (a + 1.0) } else { (num / den).clamp(0.0, 1.0) }
    }
}

fn compute_iso13790_annual_kwh(sp: &EnergySpaceSpec) -> (f64, f64) {
    if sp.condition != SpaceConditionKind::Conditioned
        || !sp.floor_area_m2.is_finite()
        || sp.floor_area_m2 <= 0.0
        || !sp.volume_m3.is_finite()
        || sp.volume_m3 <= 0.0
    {
        return (0.0, 0.0);
    }
    let h_tr: f64 = sp.envelope_surfaces.iter().map(|s| s.area_m2 * s.u_value_w_m2k).sum();
    let mech_ach = (sp.occupant_count * sp.outdoor_air_l_s_person * 3.6) / sp.volume_m3;
    let h_ve = ISO_RHO_CP_J_M3K * sp.volume_m3 * (mech_ach + sp.infiltration_ach) / 3600.0;
    let h_tot = h_tr + h_ve;
    if !h_tot.is_finite() || h_tot <= 1e-9 {
        return (0.0, 0.0);
    }
    let c_m = ISO_CM_PER_M2_J_K * sp.floor_area_m2;
    let tau_h = c_m / (3600.0 * h_tot);
    let a = 1.0 + tau_h / 15.0;

    let internal_gains_w = (sp.lighting_w_m2 + sp.equipment_w_m2) * sp.floor_area_m2 + sp.occupant_count * 75.0;
    let solar_eff_area: f64 =
        sp.envelope_surfaces.iter().filter(|s| s.kind.is_fenestration()).map(|s| s.area_m2 * s.shgc.unwrap_or(0.36) * 0.85).sum();

    let mut q_h_annual = 0.0;
    let mut q_c_annual = 0.0;
    for m in 0..12 {
        let hours = MONTH_DAYS[m] * 24.0;
        let t_ext = ZONE_4A_MONTHLY_TEMP_C[m];
        let q_gn_kwh = ((internal_gains_w + solar_eff_area * ZONE_4A_MONTHLY_SOLAR_W_M2[m]) * hours) / 1000.0;

        let dt_h = (sp.heating_setpoint_c - t_ext).max(0.0);
        if dt_h > 0.0 {
            let q_h_ht = (h_tot * dt_h * hours) / 1000.0;
            if q_h_ht > 1e-9 {
                let gamma_h = q_gn_kwh / q_h_ht;
                let eta_h = utilization_factor(gamma_h, a);
                q_h_annual += (q_h_ht - eta_h * q_gn_kwh).max(0.0);
            }
        }

        // ISO 13790 §12.2.1.2 monthly cooling heat balance:
        // When t_ext > cooling_setpoint_c (e.g., NYC Zone 4A July 25.6C / Aug 24.9C > 24.0C),
        // conductive + ventilation heat transfer from hot outdoor air is a positive heat gain.
        if t_ext > sp.cooling_setpoint_c {
            let q_c_outdoor_gain = (h_tot * (t_ext - sp.cooling_setpoint_c) * hours) / 1000.0;
            q_c_annual += (q_gn_kwh + q_c_outdoor_gain).max(0.0);
        } else {
            let q_c_ht = (h_tot * (sp.cooling_setpoint_c - t_ext) * hours) / 1000.0;
            if q_gn_kwh > 1e-9 {
                let lambda_c = q_c_ht / q_gn_kwh;
                let eta_c = utilization_factor(lambda_c, a);
                q_c_annual += (q_gn_kwh - eta_c * q_c_ht).max(0.0);
            }
        }
    }
    (q_h_annual, q_c_annual)
}

fn compute_daylight_factor(sp: &EnergySpaceSpec, rec: Option<&StudioEnergySpaceRecord>) -> (f64, &'static str) {
    let dx = (sp.bbox_max_m[0] - sp.bbox_min_m[0]).max(0.1);
    let dy = (sp.bbox_max_m[1] - sp.bbox_min_m[1]).max(0.1);
    let dz = (sp.bbox_max_m[2] - sp.bbox_min_m[2]).max(0.1);
    let a_tot = 2.0 * (dx * dy + dx * dz + dy * dz);
    let r = rec.map(|v| v.interior_reflectance).unwrap_or_else(default_reflectance);
    let theta = rec.map(|v| v.sky_angle_deg).unwrap_or_else(default_sky_angle);
    let maint = rec.map(|v| v.maintenance_factor).unwrap_or_else(default_maintenance_factor);

    let mut num = 0.0;
    for (idx, surf) in sp.envelope_surfaces.iter().enumerate() {
        if surf.kind.is_fenestration() {
            let tv = rec.and_then(|v| v.visible_transmittances.get(idx).copied()).unwrap_or(0.65);
            num += tv * surf.area_m2 * theta * maint;
        }
    }
    let denom = a_tot * (1.0 - r * r);
    let df_pct = if denom > 1e-9 { (num / denom) * 100.0 } else { 0.0 };
    let band = if df_pct < 2.0 {
        "ElectricDominated"
    } else if df_pct <= 5.0 {
        "Daylit"
    } else {
        "GlareOverheatRisk"
    };
    (df_pct, band)
}

fn check_space_envelope(sp: &EnergySpaceSpec, preset: EnergyCodePreset) -> (f64, Vec<String>) {
    let mut issues = Vec::new();
    let mut wall_area = 0.0;
    let mut glazing_area = 0.0;
    for (idx, s) in sp.envelope_surfaces.iter().enumerate() {
        match s.kind {
            EnvelopeSurfaceKind::Roof => {
                if s.u_value_w_m2k > preset.roof_u_max_si() + 1e-6 {
                    issues.push(format!(
                        "surface[{idx}] roof U={:.3} exceeds {} limit {:.3} W/(m^2*K)",
                        s.u_value_w_m2k,
                        preset.label(),
                        preset.roof_u_max_si()
                    ));
                }
            }
            EnvelopeSurfaceKind::ExteriorWall => {
                wall_area += s.area_m2;
                if s.u_value_w_m2k > preset.wall_u_max_si() + 1e-6 {
                    issues.push(format!(
                        "surface[{idx}] wall U={:.3} exceeds {} limit {:.3} W/(m^2*K)",
                        s.u_value_w_m2k,
                        preset.label(),
                        preset.wall_u_max_si()
                    ));
                }
            }
            EnvelopeSurfaceKind::Glazing | EnvelopeSurfaceKind::Skylight => {
                if s.kind == EnvelopeSurfaceKind::Glazing {
                    glazing_area += s.area_m2;
                }
                if s.u_value_w_m2k > preset.fenestration_u_max_si() + 1e-6 {
                    issues.push(format!(
                        "surface[{idx}] fenestration U={:.3} exceeds {} limit {:.3} W/(m^2*K)",
                        s.u_value_w_m2k,
                        preset.label(),
                        preset.fenestration_u_max_si()
                    ));
                }
                if let Some(shgc) = s.shgc
                    && shgc > preset.fenestration_shgc_max() + 1e-6
                {
                    issues.push(format!(
                        "surface[{idx}] SHGC={shgc:.2} exceeds {} limit {:.2}",
                        preset.label(),
                        preset.fenestration_shgc_max()
                    ));
                }
            }
            EnvelopeSurfaceKind::SlabOnGrade | EnvelopeSurfaceKind::ExposedFloor => {}
        }
    }
    let gross_wall = wall_area + glazing_area;
    let wwr_pct = if gross_wall > 1e-9 { (glazing_area / gross_wall) * 100.0 } else { 0.0 };
    (wwr_pct, issues)
}

pub(crate) fn compute_energy_schedule(
    w: &revcraft_rvt_writer::RvtWriter,
    cat: &crate::phase5::StudioCatalog,
    winter_c: f64,
    summer_c: f64,
    lpd_limit_w_m2: f64,
    preset: EnergyCodePreset,
) -> Result<StudioEnergyScheduleResponse, (StatusCode, String)> {
    // When no explicit energy_spaces have been authored, synthesize from active placed Rooms +
    // model Walls/Windows (matching gbXML synthesis in #8) so real models report live energy metrics.
    if w.energy_spaces.is_empty() {
        const FT_TO_M: f64 = 0.3048;
        let room_elems: Vec<&revcraft_rvt_writer::ElementSpec> =
            w.elements.iter().filter(|e| e.placed && e.category == CategoryId::Room).collect();
        if !room_elems.is_empty() {
            let mut total_model_wall_m2 = 0.0_f64;
            let mut total_model_win_m2 = 0.0_f64;
            for el in &w.elements {
                if !el.placed {
                    continue;
                }
                let dx = (el.bbox.max[0] - el.bbox.min[0]).abs() * FT_TO_M;
                let dy = (el.bbox.max[1] - el.bbox.min[1]).abs() * FT_TO_M;
                let dz = (el.bbox.max[2] - el.bbox.min[2]).abs() * FT_TO_M;
                if !dx.is_finite() || !dy.is_finite() || !dz.is_finite() {
                    continue;
                }
                match el.category {
                    CategoryId::Wall => total_model_wall_m2 += dx.max(dy) * dz.max(2.4),
                    CategoryId::Window => total_model_win_m2 += dx.max(dy) * dz.max(0.6),
                    _ => {}
                }
            }
            let room_areas: Vec<(&revcraft_rvt_writer::ElementSpec, f64, f64)> = room_elems
                .iter()
                .filter_map(|el| {
                    let dx = ((el.bbox.max[0] - el.bbox.min[0]).abs() * FT_TO_M).max(0.1);
                    let dy = ((el.bbox.max[1] - el.bbox.min[1]).abs() * FT_TO_M).max(0.1);
                    let dz = ((el.bbox.max[2] - el.bbox.min[2]).abs() * FT_TO_M).max(2.4);
                    let area = dx * dy;
                    let vol = area * dz;
                    if area.is_finite() && vol.is_finite() && area > 0.0 { Some((*el, area, vol)) } else { None }
                })
                .collect();
            let total_room_area: f64 = room_areas.iter().map(|(_, a, _)| *a).sum();
            if total_room_area.is_finite() && total_room_area > 0.0 {
                let mut synth_writer = revcraft_rvt_writer::RvtWriter::new_project(2024, "synth.rvt");
                for lvl in &w.levels {
                    synth_writer.levels.push(lvl.clone());
                }
                let default_lvl = w.levels.first().map_or(1, |l| l.id);
                let safe_wall_m2 = if total_model_wall_m2.is_finite() { total_model_wall_m2 } else { 0.0 };
                let safe_win_m2 = if total_model_win_m2.is_finite() { total_model_win_m2 } else { 0.0 };
                for (idx, (el, area_m2, volume_m3)) in room_areas.iter().enumerate() {
                    let share = area_m2 / total_room_area;
                    let wall_a = (safe_wall_m2 * share).max((area_m2.sqrt() * 4.0) * 2.8 * 0.25);
                    let win_a = safe_win_m2 * share;
                    if !wall_a.is_finite() || !win_a.is_finite() {
                        continue;
                    }
                    let mut surfaces = vec![ThermalEnvelopeSurfaceSpec {
                        kind: EnvelopeSurfaceKind::ExteriorWall,
                        area_m2: wall_a,
                        u_value_w_m2k: preset.wall_u_max_si().min(0.36),
                        shgc: None,
                        azimuth_deg: 180.0,
                        tilt_deg: 90.0,
                    }];
                    if win_a > 0.05 {
                        surfaces.push(ThermalEnvelopeSurfaceSpec {
                            kind: EnvelopeSurfaceKind::Glazing,
                            area_m2: win_a,
                            u_value_w_m2k: preset.fenestration_u_max_si().min(2.0),
                            shgc: Some(preset.fenestration_shgc_max().min(0.36)),
                            azimuth_deg: 180.0,
                            tilt_deg: 90.0,
                        });
                    }
                    let meta = cat.element_meta.get(&el.id);
                    let name = meta
                        .and_then(|m| if !m.comments.trim().is_empty() { Some(m.comments.trim().to_string()) } else { None })
                        .unwrap_or_else(|| format!("Room {}", el.id));
                    let number = meta
                        .and_then(|m| if !m.mark.trim().is_empty() { Some(m.mark.trim().to_string()) } else { None })
                        .unwrap_or_else(|| format!("RM-{}", idx + 1));
                    let sp = EnergySpaceSpec {
                        id: el.id,
                        name,
                        number,
                        level_id: default_lvl,
                        room_id: Some(el.id),
                        condition: SpaceConditionKind::Conditioned,
                        infiltration_ach: 0.35,
                        floor_area_m2: *area_m2,
                        volume_m3: *volume_m3,
                        occupant_count: (area_m2 / 18.6).ceil().max(1.0),
                        lighting_w_m2: lpd_limit_w_m2.min(8.5),
                        equipment_w_m2: 8.0,
                        outdoor_air_l_s_person: 8.5,
                        heating_setpoint_c: 21.0,
                        cooling_setpoint_c: 24.0,
                        bbox_min_m: [el.bbox.min[0] * FT_TO_M, el.bbox.min[1] * FT_TO_M, el.bbox.min[2] * FT_TO_M],
                        bbox_max_m: [el.bbox.max[0] * FT_TO_M, el.bbox.max[1] * FT_TO_M, el.bbox.max[2] * FT_TO_M],
                        envelope_surfaces: surfaces,
                        partition_id: None,
                    };
                    synth_writer.add_energy_space(sp);
                }
                if !synth_writer.energy_spaces.is_empty() {
                    return compute_energy_schedule_direct(&synth_writer, cat, winter_c, summer_c, lpd_limit_w_m2, preset);
                }
            }
        }
    }

    compute_energy_schedule_direct(w, cat, winter_c, summer_c, lpd_limit_w_m2, preset)
}

fn compute_energy_schedule_direct(
    w: &revcraft_rvt_writer::RvtWriter,
    cat: &crate::phase5::StudioCatalog,
    winter_c: f64,
    summer_c: f64,
    lpd_limit_w_m2: f64,
    preset: EnergyCodePreset,
) -> Result<StudioEnergyScheduleResponse, (StatusCode, String)> {
    let perf = w
        .analyze_energy_performance(winter_c, summer_c, lpd_limit_w_m2)
        .map_err(|e| (StatusCode::BAD_REQUEST, format!("energy analysis failed: {e}")))?;

    let spec_by_id: BTreeMap<u32, &EnergySpaceSpec> = w.energy_spaces.iter().map(|s| (s.id, s)).collect();
    let mut spaces = Vec::with_capacity(perf.spaces.len());
    let mut annual_heating_kwh = 0.0;
    let mut annual_cooling_kwh = 0.0;
    let mut total_wall_area = 0.0;
    let mut total_glazing_area = 0.0;
    let mut envelope_violations = 0usize;

    for s in &perf.spaces {
        let Some(&spec) = spec_by_id.get(&s.space_id) else {
            continue;
        };
        for surf in &spec.envelope_surfaces {
            if surf.kind == EnvelopeSurfaceKind::ExteriorWall {
                total_wall_area += surf.area_m2;
            } else if surf.kind == EnvelopeSurfaceKind::Glazing {
                total_glazing_area += surf.area_m2;
            }
        }
        let (qh, qc) = compute_iso13790_annual_kwh(spec);
        annual_heating_kwh += qh;
        annual_cooling_kwh += qc;
        let (df_pct, df_band) = compute_daylight_factor(spec, cat.energy_spaces.get(&spec.id));
        let (wwr_pct, issues) = check_space_envelope(spec, preset);
        envelope_violations += issues.len();
        spaces.push(StudioEnergySpaceScheduleRow {
            space_id: s.space_id,
            number: s.number.clone(),
            name: s.name.clone(),
            condition: s.condition.gbxml_label().to_string(),
            floor_area_m2: round2(s.floor_area_m2),
            ua_w_k: round3(s.ua_w_k),
            total_heating_load_w: round2(s.total_heating_load_w),
            total_cooling_load_w: round2(s.total_cooling_load_w),
            lpd_compliant: s.lpd_compliant,
            annual_heating_kwh: round2(qh),
            annual_cooling_kwh: round2(qc),
            wwr_pct: round2(wwr_pct),
            daylight_factor_pct: round2(df_pct),
            daylight_band: df_band.to_string(),
            envelope_issues: issues,
        });
    }

    let gross_wall = total_wall_area + total_glazing_area;
    let building_wwr_pct = if gross_wall > 1e-9 { (total_glazing_area / gross_wall) * 100.0 } else { 0.0 };
    let wwr_compliant = building_wwr_pct <= preset.wwr_max_pct() + 1e-6;
    if !wwr_compliant {
        envelope_violations += 1;
    }

    let eui_kwh_m2_yr = if perf.total_conditioned_area_m2 > 1e-9 {
        (annual_heating_kwh + annual_cooling_kwh) / perf.total_conditioned_area_m2
    } else {
        0.0
    };
    let eui_kbtu_ft2_yr = eui_kwh_m2_yr * KWH_M2_TO_KBTU_FT2;

    let zones = perf
        .zones
        .into_iter()
        .map(|z| StudioHvacZoneScheduleRow {
            zone_id: z.zone_id,
            name: z.name,
            service_kind: z.service_kind.label().to_string(),
            space_count: z.space_count,
            total_area_m2: round2(z.total_area_m2),
            total_heating_load_w: round2(z.total_heating_load_w),
            total_cooling_load_w: round2(z.total_cooling_load_w),
            heating_capacity_w: round2(z.heating_capacity_w),
            cooling_capacity_w: round2(z.cooling_capacity_w),
            undersized_heating: z.undersized_heating,
            undersized_cooling: z.undersized_cooling,
        })
        .collect();

    Ok(StudioEnergyScheduleResponse {
        code_preset: preset.label().to_string(),
        winter_outdoor_c: winter_c,
        summer_outdoor_c: summer_c,
        lpd_limit_w_m2,
        space_count: spaces.len(),
        zone_count: w.hvac_zones.len(),
        total_conditioned_area_m2: round2(perf.total_conditioned_area_m2),
        total_heating_load_w: round2(perf.total_heating_load_w),
        total_cooling_load_w: round2(perf.total_cooling_load_w),
        lpd_violations: perf.lpd_violations,
        annual_heating_kwh: round2(annual_heating_kwh),
        annual_cooling_kwh: round2(annual_cooling_kwh),
        eui_kwh_m2_yr: round2(eui_kwh_m2_yr),
        eui_kbtu_ft2_yr: round2(eui_kbtu_ft2_yr),
        building_wwr_pct: round2(building_wwr_pct),
        wwr_compliant,
        envelope_violations,
        envelope_compliant: envelope_violations == 0,
        spaces,
        zones,
    })
}

pub(crate) fn create_studio_energy_space_inner(
    state: &StudioState,
    actor: &str,
    req: CreateEnergySpaceRequest,
) -> Result<CreateEnergySpaceResponse, (StatusCode, String)> {
    let name = validate_clean_str("name", &req.name, MAX_NAME_LEN)?;
    let number = validate_clean_str("number", &req.number, MAX_NUMBER_LEN)?;
    let condition = parse_condition(req.condition.as_deref())?;

    if !req.floor_area_m2.is_finite() || req.floor_area_m2 <= 0.0 || req.floor_area_m2 > MAX_AREA_M2 {
        return Err((StatusCode::BAD_REQUEST, format!("floor_area_m2 must be in (0, {MAX_AREA_M2}]")));
    }
    if !req.volume_m3.is_finite() || req.volume_m3 <= 0.0 || req.volume_m3 > MAX_VOLUME_M3 {
        return Err((StatusCode::BAD_REQUEST, format!("volume_m3 must be in (0, {MAX_VOLUME_M3}]")));
    }
    if !req.interior_reflectance.is_finite() || req.interior_reflectance <= 0.0 || req.interior_reflectance > 0.95 {
        return Err((StatusCode::BAD_REQUEST, "interior_reflectance must be in (0, 0.95]".to_string()));
    }
    if !req.sky_angle_deg.is_finite() || req.sky_angle_deg <= 0.0 || req.sky_angle_deg > 90.0 {
        return Err((StatusCode::BAD_REQUEST, "sky_angle_deg must be in (0, 90]".to_string()));
    }
    if !req.maintenance_factor.is_finite() || req.maintenance_factor <= 0.0 || req.maintenance_factor > 1.0 {
        return Err((StatusCode::BAD_REQUEST, "maintenance_factor must be in (0, 1]".to_string()));
    }
    for i in 0..3 {
        let lo = req.bbox_min_m[i];
        let hi = req.bbox_max_m[i];
        if !lo.is_finite() || !hi.is_finite() || lo.abs() > MAX_COORD_M || hi.abs() > MAX_COORD_M || lo >= hi {
            return Err((StatusCode::BAD_REQUEST, format!("bbox axis {i} must be finite within ±{MAX_COORD_M} m with min < max")));
        }
    }
    if req.envelope_surfaces.len() > MAX_ENVELOPE_SURFACES_API {
        return Err((StatusCode::BAD_REQUEST, format!("envelope_surfaces exceeds cap {MAX_ENVELOPE_SURFACES_API}")));
    }

    let mut surfaces = Vec::with_capacity(req.envelope_surfaces.len());
    let mut visible_transmittances = Vec::with_capacity(req.envelope_surfaces.len());
    for s in &req.envelope_surfaces {
        let kind = parse_surface_kind(&s.kind)?;
        let tv = s.visible_transmittance.unwrap_or(0.65);
        if !tv.is_finite() || tv <= 0.0 || tv > 1.0 {
            return Err((StatusCode::BAD_REQUEST, "visible_transmittance must be in (0, 1]".to_string()));
        }
        let spec = ThermalEnvelopeSurfaceSpec {
            kind,
            area_m2: s.area_m2,
            u_value_w_m2k: s.u_value_w_m2k,
            shgc: s.shgc,
            azimuth_deg: s.azimuth_deg,
            tilt_deg: s.tilt_deg,
        };
        spec.validate().map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
        surfaces.push(spec);
        visible_transmittances.push(tv);
    }

    let probe_spec = EnergySpaceSpec {
        id: 1,
        name: name.clone(),
        number: number.clone(),
        level_id: req.level_id.unwrap_or(1),
        room_id: req.room_id,
        condition,
        floor_area_m2: req.floor_area_m2,
        volume_m3: req.volume_m3,
        occupant_count: req.occupant_count,
        lighting_w_m2: req.lighting_w_m2,
        equipment_w_m2: req.equipment_w_m2,
        outdoor_air_l_s_person: req.outdoor_air_l_s_person,
        heating_setpoint_c: req.heating_setpoint_c,
        cooling_setpoint_c: req.cooling_setpoint_c,
        infiltration_ach: req.infiltration_ach,
        envelope_surfaces: surfaces,
        bbox_min_m: req.bbox_min_m,
        bbox_max_m: req.bbox_max_m,
        partition_id: None,
    };
    probe_spec.validate().map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;

    // Check MEP workset lease BEFORE acquiring write locks
    ensure_workset_not_locked_by_other(state, actor, "MEP")?;

    // Canonical lock order: writer -> history -> catalog
    let mut w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    if cat.energy_spaces.len() >= MAX_TOTAL_ENERGY_SPACE_RECORDS || w.energy_spaces.len() >= MAX_WRITER_ENERGY_SPACES {
        return Err((StatusCode::BAD_REQUEST, format!("maximum energy space limit ({MAX_STUDIO_ENERGY_SPACES}) reached")));
    }

    let level_id = match req.level_id {
        Some(lid) => {
            if !w.levels.iter().any(|l| l.id == lid) {
                return Err((StatusCode::BAD_REQUEST, format!("unknown level_id {lid}")));
            }
            lid
        }
        None => w
            .levels
            .iter()
            .min_by(|a, b| a.elevation_feet.total_cmp(&b.elevation_feet))
            .map(|l| l.id)
            .ok_or_else(|| (StatusCode::BAD_REQUEST, "no levels exist in model".to_string()))?,
    };

    if let Some(rid) = req.room_id
        && !w.elements.iter().any(|e| e.id == rid && e.category == CategoryId::Room)
    {
        return Err((StatusCode::BAD_REQUEST, format!("unknown room_id {rid}")));
    }

    if w.energy_spaces.iter().any(|sp| sp.number.eq_ignore_ascii_case(&number)) {
        return Err((StatusCode::CONFLICT, format!("energy space number '{number}' already exists")));
    }

    let space_id = alloc_next_writer_id(&w)?;
    let mut spec = probe_spec;
    spec.id = space_id;
    spec.level_id = level_id;
    spec.validate().map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;

    let record = StudioEnergySpaceRecord {
        id: space_id,
        visible_transmittances,
        interior_reflectance: req.interior_reflectance,
        sky_angle_deg: req.sky_angle_deg,
        maintenance_factor: req.maintenance_factor,
    };

    let (df_pct, df_band) = compute_daylight_factor(&spec, Some(&record));
    let (_wwr, issues) = check_space_envelope(&spec, EnergyCodePreset::Nycecc2020);
    let surface_count = spec.envelope_surfaces.len();

    w.add_energy_space(spec.clone());
    cat.energy_spaces.insert(space_id, record.clone());
    hist.push_undo(StudioCommand::EnergySpaceCreated { record, spec });

    let space_count = w.energy_spaces.len();
    drop(cat);
    drop(hist);
    drop(w);

    Ok(CreateEnergySpaceResponse {
        space_id,
        name,
        number,
        level_id,
        surface_count,
        space_count,
        envelope_compliant: issues.is_empty(),
        daylight_factor_pct: round2(df_pct),
        daylight_band: df_band.to_string(),
    })
}

pub(crate) fn create_studio_hvac_zone_inner(
    state: &StudioState,
    actor: &str,
    req: CreateHvacZoneRequest,
) -> Result<CreateHvacZoneResponse, (StatusCode, String)> {
    let name = validate_clean_str("name", &req.name, MAX_NAME_LEN)?;
    let service_kind = parse_service_kind(&req.service_kind)?;

    if req.space_ids.is_empty() || req.space_ids.len() > MAX_ZONE_SPACES_API {
        return Err((StatusCode::BAD_REQUEST, format!("space_ids must contain 1..={MAX_ZONE_SPACES_API} ids")));
    }
    let mut seen = BTreeSet::new();
    for &sid in &req.space_ids {
        if !seen.insert(sid) {
            return Err((StatusCode::BAD_REQUEST, format!("duplicate space_id {sid} in space_ids")));
        }
    }
    if !req.design_supply_airflow_l_s.is_finite() || req.design_supply_airflow_l_s < 0.0 || req.design_supply_airflow_l_s > MAX_AIRFLOW_L_S
    {
        return Err((StatusCode::BAD_REQUEST, format!("design_supply_airflow_l_s must be in [0, {MAX_AIRFLOW_L_S}]")));
    }
    if !req.cooling_capacity_w.is_finite() || req.cooling_capacity_w < 0.0 || req.cooling_capacity_w > MAX_CAPACITY_W {
        return Err((StatusCode::BAD_REQUEST, format!("cooling_capacity_w must be in [0, {MAX_CAPACITY_W}]")));
    }
    if !req.heating_capacity_w.is_finite() || req.heating_capacity_w < 0.0 || req.heating_capacity_w > MAX_CAPACITY_W {
        return Err((StatusCode::BAD_REQUEST, format!("heating_capacity_w must be in [0, {MAX_CAPACITY_W}]")));
    }

    let probe_spec = HvacZoneSpec {
        id: 1,
        name: name.clone(),
        service_kind,
        space_ids: req.space_ids,
        design_supply_airflow_l_s: req.design_supply_airflow_l_s,
        cooling_capacity_w: req.cooling_capacity_w,
        heating_capacity_w: req.heating_capacity_w,
        partition_id: None,
    };
    probe_spec.validate().map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;

    // Check MEP workset lease BEFORE acquiring write locks
    ensure_workset_not_locked_by_other(state, actor, "MEP")?;

    // Canonical lock order: writer -> history -> catalog
    let mut w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    if cat.hvac_zones.len() >= MAX_TOTAL_HVAC_ZONE_RECORDS || w.hvac_zones.len() >= MAX_WRITER_HVAC_ZONES {
        return Err((StatusCode::BAD_REQUEST, format!("maximum HVAC zone limit ({MAX_STUDIO_HVAC_ZONES}) reached")));
    }
    if w.hvac_zones.iter().any(|z| z.name.eq_ignore_ascii_case(&name)) {
        return Err((StatusCode::CONFLICT, format!("HVAC zone '{name}' already exists")));
    }

    let valid_spaces: BTreeSet<u32> = w.energy_spaces.iter().map(|s| s.id).collect();
    for &sid in &probe_spec.space_ids {
        if !valid_spaces.contains(&sid) {
            return Err((StatusCode::BAD_REQUEST, format!("unknown energy space_id {sid}")));
        }
    }

    let zone_id = alloc_next_writer_id(&w)?;
    let mut spec = probe_spec;
    spec.id = zone_id;
    spec.validate().map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;

    let space_count = spec.space_ids.len();
    let record = StudioHvacZoneRecord { id: zone_id };

    w.add_hvac_zone(spec.clone());
    let schedule = match compute_energy_schedule(
        &w,
        &cat,
        DEFAULT_WINTER_OUTDOOR_C,
        DEFAULT_SUMMER_OUTDOOR_C,
        DEFAULT_LPD_LIMIT_W_M2,
        EnergyCodePreset::Nycecc2020,
    ) {
        Ok(s) => s,
        Err(e) => {
            w.hvac_zones.retain(|z| z.id != zone_id);
            return Err(e);
        }
    };
    cat.hvac_zones.insert(zone_id, record.clone());
    hist.push_undo(StudioCommand::HvacZoneCreated { record, spec });
    let (undersized_heating, undersized_cooling) = schedule
        .zones
        .iter()
        .find(|z| z.zone_id == zone_id)
        .map(|z| (z.undersized_heating, z.undersized_cooling))
        .unwrap_or((false, false));
    let zone_count = w.hvac_zones.len();

    drop(cat);
    drop(hist);
    drop(w);

    Ok(CreateHvacZoneResponse {
        zone_id,
        name,
        service_kind: service_kind.label().to_string(),
        space_count,
        zone_count,
        undersized_heating,
        undersized_cooling,
    })
}

pub(crate) const MIN_OUTDOOR_TEMP_C: f64 = -80.0;
pub(crate) const MAX_OUTDOOR_TEMP_C: f64 = 70.0;
pub(crate) const MAX_LPD_LIMIT_W_M2: f64 = 500.0;

fn validate_outdoor_temp_c(field: &str, value: f64) -> Result<(), (StatusCode, String)> {
    if !value.is_finite() || !(MIN_OUTDOOR_TEMP_C..=MAX_OUTDOOR_TEMP_C).contains(&value) {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("{field} must be a finite temperature between {MIN_OUTDOOR_TEMP_C} and {MAX_OUTDOOR_TEMP_C} C (got {value})"),
        ));
    }
    Ok(())
}

pub(crate) fn get_studio_energy_schedule_inner(
    state: &StudioState,
    q: EnergyScheduleQuery,
) -> Result<StudioEnergyScheduleResponse, (StatusCode, String)> {
    let preset = EnergyCodePreset::parse(q.code.as_deref())?;
    let winter_c = q.winter_c.unwrap_or(DEFAULT_WINTER_OUTDOOR_C);
    let summer_c = q.summer_c.unwrap_or(DEFAULT_SUMMER_OUTDOOR_C);
    let lpd_limit = q.lpd_limit_w_m2.unwrap_or(DEFAULT_LPD_LIMIT_W_M2);
    validate_outdoor_temp_c("winter_c", winter_c)?;
    validate_outdoor_temp_c("summer_c", summer_c)?;
    if winter_c > summer_c {
        return Err((StatusCode::BAD_REQUEST, format!("winter_c ({winter_c} C) must be less than or equal to summer_c ({summer_c} C)")));
    }
    if !lpd_limit.is_finite() || lpd_limit <= 0.0 || lpd_limit > MAX_LPD_LIMIT_W_M2 {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("lpd_limit_w_m2 must be a finite number in (0, {MAX_LPD_LIMIT_W_M2}] (got {lpd_limit})"),
        ));
    }

    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    compute_energy_schedule(&w, &cat, winter_c, summer_c, lpd_limit, preset)
}

pub(crate) async fn create_studio_energy_space(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateEnergySpaceRequest>,
) -> Result<(StatusCode, Json<CreateEnergySpaceResponse>), (StatusCode, String)> {
    let principal = require_studio_role(&state, &headers, Role::Editor)?;
    let resp = create_studio_energy_space_inner(&state, &principal.user, req)?;
    Ok((StatusCode::CREATED, Json(resp)))
}

pub(crate) async fn create_studio_hvac_zone(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateHvacZoneRequest>,
) -> Result<(StatusCode, Json<CreateHvacZoneResponse>), (StatusCode, String)> {
    let principal = require_studio_role(&state, &headers, Role::Editor)?;
    let resp = create_studio_hvac_zone_inner(&state, &principal.user, req)?;
    Ok((StatusCode::CREATED, Json(resp)))
}

pub(crate) async fn get_studio_energy_schedule(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Query(q): Query<EnergyScheduleQuery>,
) -> Result<Json<StudioEnergyScheduleResponse>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    Ok(Json(get_studio_energy_schedule_inner(&state, q)?))
}

pub(crate) async fn export_studio_gbxml(State(state): State<StudioState>, headers: HeaderMap) -> Result<Response, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let xml = {
        let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
        let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
        let mut room_meta: BTreeMap<u32, (String, String)> = BTreeMap::new();
        for (&eid, meta) in &cat.element_meta {
            let name = if !meta.comments.trim().is_empty() {
                meta.comments.trim().to_string()
            } else if !meta.mark.trim().is_empty() {
                meta.mark.trim().to_string()
            } else {
                format!("Room {eid}")
            };
            let number = if !meta.mark.trim().is_empty() { meta.mark.trim().to_string() } else { format!("RM-{eid}") };
            room_meta.insert(eid, (name, number));
        }
        w.export_gbxml_with_room_meta(&room_meta).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("gbXML export failed: {e}")))?
    };
    Ok((
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "application/xml; charset=utf-8"),
            (header::CONTENT_DISPOSITION, "attachment; filename=\"revcraft-energy.xml\""),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        xml,
    )
        .into_response())
}
