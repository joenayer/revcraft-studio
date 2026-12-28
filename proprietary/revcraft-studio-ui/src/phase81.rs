//! Phase 81 — Revit Site, Civil & Landscape Engineering Suite (`243 -> 246` MCP tools).
//!
//! - Site Grading & Cut/Fill Earthworks (`SG`): `GET/POST/DELETE /api/studio/site/grading`, MCP `#244 revcraft_manage_site_grading`
//!   (IBC §1804.4 pad/swale minimum drainage slopes `>= 2%`, soil-class max embankment slopes, shrinkage-adjusted cut/fill earthwork balance).
//! - Stormwater Drainage & Detention (`SW`): `GET/POST/DELETE /api/studio/site/stormwater`, MCP `#245 revcraft_manage_stormwater`
//!   (Rational Method `Q = C*I*A/360` SI peak runoff, Manning's full-pipe / trapezoidal open-channel capacity & velocity checks,
//!   single-duration rectangular Rational detention storage estimate `max(0, Q_peak - Q_allow) * t_d` and outlet-pipe capacity check).
//! - Parking, Roadways & ADA Accessibility (`PK`): `GET/POST/DELETE /api/studio/site/parking`, MCP `#246 revcraft_manage_parking_ada`
//!   (ADA 2010 Standards Table 208.2 / §208.2.1 / §208.2.4 accessible & van-accessible stall counts, drive-aisle widths by angle,
//!   §403.3 / §405.2 running & §502.4 cross-slope compliance).

use std::f64::consts::PI;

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

const MAX_SITE_GRADINGS: usize = 512;
const MAX_SITE_STORMWATER: usize = 512;
const MAX_SITE_PARKING: usize = 512;
const MAX_NAME_LEN: usize = 120;

fn validate_name(raw: &str, label: &str) -> Result<String, (StatusCode, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_NAME_LEN {
        return Err((StatusCode::BAD_REQUEST, format!("{label} name must be 1..={MAX_NAME_LEN} chars")));
    }
    Ok(trimmed.to_string())
}

fn check_finite_range(v: f64, min: f64, max: f64, field: &str) -> Result<f64, (StatusCode, String)> {
    if !v.is_finite() || v < min || v > max {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must be finite in [{min}, {max}]")));
    }
    Ok(v)
}

fn check_finite_gt(v: f64, min_exclusive: f64, max: f64, field: &str) -> Result<f64, (StatusCode, String)> {
    if !v.is_finite() || v <= min_exclusive || v > max {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must be finite in ({min_exclusive}, {max}]")));
    }
    Ok(v)
}

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

// ============================================================================
// 1. Site Grading & Cut/Fill Earthworks (SG)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SiteGrading {
    pub id: u32,
    pub name: String,
    pub grading_kind: String,
    pub area_m2: f64,
    pub existing_elev_m: f64,
    pub proposed_elev_m: f64,
    pub elev_delta_m: f64,
    pub cut_volume_m3: f64,
    pub fill_volume_m3: f64,
    pub shrinkage_factor: f64,
    pub adjusted_fill_m3: f64,
    pub net_earthwork_m3: f64,
    pub balance_ratio_pct: f64,
    pub slope_pct: f64,
    pub min_slope_pct: f64,
    pub max_slope_pct: f64,
    pub soil_class: String,
    pub slope_ok: bool,
    pub earthwork_balanced: bool,
    pub code_compliant: bool,
    pub warnings: Vec<String>,
    pub locked: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateSiteGradingRequest {
    pub name: String,
    pub grading_kind: String,
    pub area_m2: f64,
    pub existing_elev_m: f64,
    pub proposed_elev_m: f64,
    pub cut_volume_m3: f64,
    pub fill_volume_m3: f64,
    pub shrinkage_factor: f64,
    pub slope_pct: f64,
    pub soil_class: String,
    #[serde(default)]
    pub locked: Option<bool>,
}

fn max_soil_slope_pct(soil_class: &str) -> Result<f64, (StatusCode, String)> {
    match soil_class {
        "rock" => Ok(100.0),
        "dense_gravel" => Ok(50.0),
        "stiff_clay" => Ok(50.0),
        "sandy_loam" => Ok(33.33),
        "soft_clay" => Ok(25.0),
        _ => Err((
            StatusCode::BAD_REQUEST,
            format!("Unsupported soil_class '{soil_class}' (expected rock|dense_gravel|stiff_clay|sandy_loam|soft_clay)"),
        )),
    }
}

fn compute_site_grading(id: u32, req: &CreateSiteGradingRequest) -> Result<SiteGrading, (StatusCode, String)> {
    let name = validate_name(&req.name, "Site grading")?;
    let grading_kind = req.grading_kind.trim().to_ascii_lowercase();
    if !matches!(grading_kind.as_str(), "building_pad" | "embankment_slope" | "drainage_swale" | "retention_basin") {
        return Err((
            StatusCode::BAD_REQUEST,
            format!(
                "Unsupported grading_kind '{}' (expected building_pad|embankment_slope|drainage_swale|retention_basin)",
                req.grading_kind
            ),
        ));
    }
    let soil_class = req.soil_class.trim().to_ascii_lowercase();
    let soil_max_slope = max_soil_slope_pct(&soil_class)?;

    let area_m2 = check_finite_gt(req.area_m2, 0.0, 1_000_000.0, "area_m2")?;
    let existing_elev_m = check_finite_range(req.existing_elev_m, -500.0, 6_000.0, "existing_elev_m")?;
    let proposed_elev_m = check_finite_range(req.proposed_elev_m, -500.0, 6_000.0, "proposed_elev_m")?;
    let cut_volume_m3 = check_finite_range(req.cut_volume_m3, 0.0, 10_000_000.0, "cut_volume_m3")?;
    let fill_volume_m3 = check_finite_range(req.fill_volume_m3, 0.0, 10_000_000.0, "fill_volume_m3")?;
    let shrinkage_factor = check_finite_range(req.shrinkage_factor, 0.5, 2.0, "shrinkage_factor")?;
    let slope_pct = check_finite_range(req.slope_pct, 0.0, 100.0, "slope_pct")?;

    let elev_delta_m = proposed_elev_m - existing_elev_m;
    let adjusted_fill_m3 = fill_volume_m3 * shrinkage_factor;
    let net_earthwork_m3 = cut_volume_m3 - adjusted_fill_m3;
    let total_earthwork = cut_volume_m3 + adjusted_fill_m3;
    let balance_ratio_pct = if total_earthwork > 0.0 { (net_earthwork_m3.abs() / total_earthwork) * 100.0 } else { 0.0 };
    let earthwork_balanced = balance_ratio_pct <= 15.0;

    // IBC §1804.4: minimum 2% for impervious pad drainage / swales within 10 ft of foundation (5% for pervious soil).
    let (min_slope_pct, max_slope_pct) = match grading_kind.as_str() {
        "building_pad" => (2.0, 10.0),
        "drainage_swale" => (2.0, 5.0),
        _ => (0.0, soil_max_slope),
    };
    let slope_ok = slope_pct >= min_slope_pct && slope_pct <= max_slope_pct;

    let mut warnings = Vec::new();
    if slope_pct < min_slope_pct {
        warnings.push(format!("Slope {slope_pct:.2}% is below minimum drainage grade {min_slope_pct:.2}% for {grading_kind}"));
    }
    if slope_pct > max_slope_pct {
        warnings.push(format!("Slope {slope_pct:.2}% exceeds maximum allowable slope {max_slope_pct:.2}% for {grading_kind}/{soil_class}"));
    }
    if !earthwork_balanced {
        let dir = if net_earthwork_m3 > 0.0 { "export" } else { "import" };
        warnings.push(format!(
            "Earthwork imbalance {balance_ratio_pct:.2}% exceeds 15.0% target (net {dir} {:.1} m^3)",
            net_earthwork_m3.abs()
        ));
    }
    let code_compliant = slope_ok && earthwork_balanced;

    Ok(SiteGrading {
        id,
        name,
        grading_kind,
        area_m2: round2(area_m2),
        existing_elev_m: round3(existing_elev_m),
        proposed_elev_m: round3(proposed_elev_m),
        elev_delta_m: round3(elev_delta_m),
        cut_volume_m3: round2(cut_volume_m3),
        fill_volume_m3: round2(fill_volume_m3),
        shrinkage_factor: round3(shrinkage_factor),
        adjusted_fill_m3: round2(adjusted_fill_m3),
        net_earthwork_m3: round2(net_earthwork_m3),
        balance_ratio_pct: round2(balance_ratio_pct),
        slope_pct: round2(slope_pct),
        min_slope_pct: round2(min_slope_pct),
        max_slope_pct: round2(max_slope_pct),
        soil_class,
        slope_ok,
        earthwork_balanced,
        code_compliant,
        warnings,
        locked: req.locked.unwrap_or(false),
    })
}

fn create_site_grading_inner(state: &StudioState, req: &CreateSiteGradingRequest) -> Result<SiteGrading, (StatusCode, String)> {
    // Canonical lock order: history -> catalog
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "History lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Catalog lock poisoned".to_string()))?;
    if cat.site_gradings.len() >= MAX_SITE_GRADINGS {
        return Err((StatusCode::BAD_REQUEST, format!("Site grading cap ({MAX_SITE_GRADINGS}) reached")));
    }
    let next_id = cat
        .site_gradings
        .iter()
        .map(|g| g.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "Site grading ID overflow".to_string()))?;
    let item = compute_site_grading(next_id, req)?;
    let before = cat.site_gradings.clone();
    cat.site_gradings.push(item.clone());
    let after = cat.site_gradings.clone();
    hist.push_undo(StudioCommand::SetSiteGradings { before, after });
    Ok(item)
}

fn delete_site_grading_inner(state: &StudioState, id: u32) -> Result<SiteGrading, (StatusCode, String)> {
    // Canonical lock order: history -> catalog
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "History lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Catalog lock poisoned".to_string()))?;
    let pos =
        cat.site_gradings.iter().position(|g| g.id == id).ok_or_else(|| (StatusCode::NOT_FOUND, format!("Site grading {id} not found")))?;
    if cat.site_gradings[pos].locked {
        return Err((StatusCode::CONFLICT, format!("Site grading {id} is locked")));
    }
    let before = cat.site_gradings.clone();
    let removed = cat.site_gradings.remove(pos);
    let after = cat.site_gradings.clone();
    hist.push_undo(StudioCommand::SetSiteGradings { before, after });
    Ok(removed)
}

pub(crate) async fn api_list_site_grading(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Catalog lock poisoned".to_string()))?;
    let items = cat.site_gradings.clone();
    Ok((StatusCode::OK, Json(json!({ "count": items.len(), "gradings": items }))))
}

pub(crate) async fn api_create_site_grading(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateSiteGradingRequest>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let item = create_site_grading_inner(&state, &req)?;
    Ok((StatusCode::CREATED, Json(json!({ "grading": item }))))
}

pub(crate) async fn api_delete_site_grading(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let removed = delete_site_grading_inner(&state, id)?;
    Ok((StatusCode::OK, Json(json!({ "deleted": removed }))))
}

// ============================================================================
// 2. Stormwater Drainage & Detention (SW)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SiteStormwater {
    pub id: u32,
    pub name: String,
    pub conveyance_kind: String,
    pub catchment_area_ha: f64,
    pub runoff_coeff_c: f64,
    pub rainfall_intensity_mm_hr: f64,
    pub manning_n: f64,
    pub channel_slope_m_m: f64,
    pub pipe_diameter_mm: f64,
    pub channel_bottom_width_m: f64,
    pub channel_depth_m: f64,
    pub channel_side_slope_z: f64,
    pub storm_duration_min: f64,
    pub pre_dev_runoff_m3_s: f64,
    pub peak_runoff_m3_s: f64,
    pub capacity_m3_s: f64,
    pub velocity_m_s: f64,
    pub detention_required_m3: f64,
    pub detention_provided_m3: f64,
    pub capacity_ok: bool,
    pub velocity_ok: bool,
    pub detention_ok: bool,
    pub code_compliant: bool,
    pub warnings: Vec<String>,
    pub locked: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateStormwaterRequest {
    pub name: String,
    pub conveyance_kind: String,
    pub catchment_area_ha: f64,
    pub runoff_coeff_c: f64,
    pub rainfall_intensity_mm_hr: f64,
    pub manning_n: f64,
    pub channel_slope_m_m: f64,
    pub pipe_diameter_mm: f64,
    pub channel_bottom_width_m: f64,
    pub channel_depth_m: f64,
    pub channel_side_slope_z: f64,
    pub storm_duration_min: f64,
    pub detention_provided_m3: f64,
    pub pre_dev_runoff_m3_s: f64,
    #[serde(default)]
    pub locked: Option<bool>,
}

fn compute_stormwater(id: u32, req: &CreateStormwaterRequest) -> Result<SiteStormwater, (StatusCode, String)> {
    let name = validate_name(&req.name, "Stormwater element")?;
    let conveyance_kind = req.conveyance_kind.trim().to_ascii_lowercase();
    if !matches!(conveyance_kind.as_str(), "circular_pipe" | "trapezoidal_channel" | "detention_basin") {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("Unsupported conveyance_kind '{}' (expected circular_pipe|trapezoidal_channel|detention_basin)", req.conveyance_kind),
        ));
    }

    let catchment_area_ha = check_finite_gt(req.catchment_area_ha, 0.0, 10_000.0, "catchment_area_ha")?;
    let runoff_coeff_c = check_finite_gt(req.runoff_coeff_c, 0.0, 1.0, "runoff_coeff_c")?;
    let rainfall_intensity_mm_hr = check_finite_gt(req.rainfall_intensity_mm_hr, 0.0, 500.0, "rainfall_intensity_mm_hr")?;
    let manning_n = check_finite_range(req.manning_n, 0.008, 0.15, "manning_n")?;
    let channel_slope_m_m = check_finite_gt(req.channel_slope_m_m, 0.0, 0.25, "channel_slope_m_m")?;
    let pipe_diameter_mm = check_finite_range(req.pipe_diameter_mm, 0.0, 5_000.0, "pipe_diameter_mm")?;
    let channel_bottom_width_m = check_finite_range(req.channel_bottom_width_m, 0.0, 100.0, "channel_bottom_width_m")?;
    let channel_depth_m = check_finite_range(req.channel_depth_m, 0.0, 20.0, "channel_depth_m")?;
    let channel_side_slope_z = check_finite_range(req.channel_side_slope_z, 0.0, 10.0, "channel_side_slope_z")?;
    let storm_duration_min = check_finite_range(req.storm_duration_min, 5.0, 1_440.0, "storm_duration_min")?;
    let detention_provided_m3 = check_finite_range(req.detention_provided_m3, 0.0, 1_000_000.0, "detention_provided_m3")?;
    let pre_dev_runoff_m3_s = check_finite_range(req.pre_dev_runoff_m3_s, 0.0, 1_000.0, "pre_dev_runoff_m3_s")?;

    // Exact SI Rational Method: Q [m^3/s] = (C * I [mm/hr] * A [ha]) / 360.0
    let peak_runoff_m3_s = (runoff_coeff_c * rainfall_intensity_mm_hr * catchment_area_ha) / 360.0;

    let (capacity_m3_s, velocity_m_s, capacity_ok, velocity_ok, vel_min, vel_max) = match conveyance_kind.as_str() {
        "circular_pipe" => {
            if pipe_diameter_mm <= 0.0 {
                return Err((StatusCode::BAD_REQUEST, "circular_pipe requires pipe_diameter_mm > 0".to_string()));
            }
            let d_m = pipe_diameter_mm / 1000.0;
            let area = 0.25 * PI * d_m * d_m;
            let rh = d_m / 4.0;
            let q_cap = (1.0 / manning_n) * area * rh.powf(2.0 / 3.0) * channel_slope_m_m.sqrt();
            let v = q_cap / area;
            (q_cap, v, q_cap >= peak_runoff_m3_s, (0.6..=4.5).contains(&v), 0.6, 4.5)
        }
        "trapezoidal_channel" => {
            if channel_bottom_width_m <= 0.0 || channel_depth_m <= 0.0 {
                return Err((
                    StatusCode::BAD_REQUEST,
                    "trapezoidal_channel requires channel_bottom_width_m > 0 and channel_depth_m > 0".to_string(),
                ));
            }
            let area = (channel_bottom_width_m + channel_side_slope_z * channel_depth_m) * channel_depth_m;
            let wetted_p = channel_bottom_width_m + 2.0 * channel_depth_m * (1.0 + channel_side_slope_z * channel_side_slope_z).sqrt();
            let rh = area / wetted_p;
            let q_cap = (1.0 / manning_n) * area * rh.powf(2.0 / 3.0) * channel_slope_m_m.sqrt();
            let v = q_cap / area;
            (q_cap, v, q_cap >= peak_runoff_m3_s, (0.3..=2.5).contains(&v), 0.3, 2.5)
        }
        _ => {
            // detention_basin: when an outlet pipe is specified, verify it can pass the allowable release rate
            // (or peak runoff when pre_dev_runoff_m3_s == 0.0) without violating pipe velocity bounds.
            if pipe_diameter_mm > 0.0 {
                let d_m = pipe_diameter_mm / 1000.0;
                let area = 0.25 * PI * d_m * d_m;
                let rh = d_m / 4.0;
                let q_cap = (1.0 / manning_n) * area * rh.powf(2.0 / 3.0) * channel_slope_m_m.sqrt();
                let v = q_cap / area;
                let required_outlet_q = if pre_dev_runoff_m3_s > 0.0 { pre_dev_runoff_m3_s } else { peak_runoff_m3_s };
                (q_cap, v, q_cap >= required_outlet_q, (0.6..=4.5).contains(&v), 0.6, 4.5)
            } else {
                (peak_runoff_m3_s, 0.0, true, true, 0.0, 0.0)
            }
        }
    };

    // Single-duration rectangular Rational detention storage estimate [m^3]
    // (full Modified Rational critical-duration hydrograph routing requires a site IDF curve).
    let detention_required_m3 = (peak_runoff_m3_s - pre_dev_runoff_m3_s).max(0.0) * (storm_duration_min * 60.0);
    let detention_ok = if conveyance_kind == "detention_basin" || detention_provided_m3 > 0.0 {
        detention_provided_m3 + 1e-6 >= detention_required_m3
    } else {
        true
    };

    let mut warnings = Vec::new();
    if !capacity_ok {
        warnings.push(format!("Conveyance capacity {capacity_m3_s:.3} m^3/s is below peak runoff {peak_runoff_m3_s:.3} m^3/s"));
    }
    if !velocity_ok {
        warnings.push(format!("Flow velocity {velocity_m_s:.2} m/s outside allowable [{vel_min:.1}, {vel_max:.1}] m/s range"));
    }
    if !detention_ok {
        warnings.push(format!("Detention provided {detention_provided_m3:.1} m^3 is below required {detention_required_m3:.1} m^3"));
    }
    let code_compliant = capacity_ok && velocity_ok && detention_ok;

    Ok(SiteStormwater {
        id,
        name,
        conveyance_kind,
        catchment_area_ha: round3(catchment_area_ha),
        runoff_coeff_c: round3(runoff_coeff_c),
        rainfall_intensity_mm_hr: round2(rainfall_intensity_mm_hr),
        manning_n: round3(manning_n),
        channel_slope_m_m,
        pipe_diameter_mm: round2(pipe_diameter_mm),
        channel_bottom_width_m: round2(channel_bottom_width_m),
        channel_depth_m: round2(channel_depth_m),
        channel_side_slope_z: round2(channel_side_slope_z),
        storm_duration_min: round2(storm_duration_min),
        pre_dev_runoff_m3_s: round3(pre_dev_runoff_m3_s),
        peak_runoff_m3_s: round3(peak_runoff_m3_s),
        capacity_m3_s: round3(capacity_m3_s),
        velocity_m_s: round3(velocity_m_s),
        detention_required_m3: round2(detention_required_m3),
        detention_provided_m3: round2(detention_provided_m3),
        capacity_ok,
        velocity_ok,
        detention_ok,
        code_compliant,
        warnings,
        locked: req.locked.unwrap_or(false),
    })
}

fn create_stormwater_inner(state: &StudioState, req: &CreateStormwaterRequest) -> Result<SiteStormwater, (StatusCode, String)> {
    // Canonical lock order: history -> catalog
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "History lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Catalog lock poisoned".to_string()))?;
    if cat.site_stormwater.len() >= MAX_SITE_STORMWATER {
        return Err((StatusCode::BAD_REQUEST, format!("Stormwater cap ({MAX_SITE_STORMWATER}) reached")));
    }
    let next_id = cat
        .site_stormwater
        .iter()
        .map(|s| s.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "Stormwater ID overflow".to_string()))?;
    let item = compute_stormwater(next_id, req)?;
    let before = cat.site_stormwater.clone();
    cat.site_stormwater.push(item.clone());
    let after = cat.site_stormwater.clone();
    hist.push_undo(StudioCommand::SetSiteStormwater { before, after });
    Ok(item)
}

fn delete_stormwater_inner(state: &StudioState, id: u32) -> Result<SiteStormwater, (StatusCode, String)> {
    // Canonical lock order: history -> catalog
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "History lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Catalog lock poisoned".to_string()))?;
    let pos = cat
        .site_stormwater
        .iter()
        .position(|s| s.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("Stormwater element {id} not found")))?;
    if cat.site_stormwater[pos].locked {
        return Err((StatusCode::CONFLICT, format!("Stormwater element {id} is locked")));
    }
    let before = cat.site_stormwater.clone();
    let removed = cat.site_stormwater.remove(pos);
    let after = cat.site_stormwater.clone();
    hist.push_undo(StudioCommand::SetSiteStormwater { before, after });
    Ok(removed)
}

pub(crate) async fn api_list_stormwater(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Catalog lock poisoned".to_string()))?;
    let items = cat.site_stormwater.clone();
    Ok((StatusCode::OK, Json(json!({ "count": items.len(), "stormwater": items }))))
}

pub(crate) async fn api_create_stormwater(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateStormwaterRequest>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let item = create_stormwater_inner(&state, &req)?;
    Ok((StatusCode::CREATED, Json(json!({ "stormwater": item }))))
}

pub(crate) async fn api_delete_stormwater(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let removed = delete_stormwater_inner(&state, id)?;
    Ok((StatusCode::OK, Json(json!({ "deleted": removed }))))
}

// ============================================================================
// 3. Parking, Roadways & ADA Accessibility (PK)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SiteParkingAda {
    pub id: u32,
    pub name: String,
    pub facility_kind: String,
    pub total_spaces: u32,
    pub accessible_spaces_provided: u32,
    pub min_accessible_spaces: u32,
    pub van_accessible_spaces_provided: u32,
    pub min_van_spaces: u32,
    pub stall_width_m: f64,
    pub drive_aisle_width_m: f64,
    pub min_drive_aisle_m: f64,
    pub parking_angle_deg: f64,
    pub accessible_route_slope_pct: f64,
    pub max_running_slope_pct: f64,
    pub cross_slope_pct: f64,
    pub is_ramp: bool,
    pub accessible_count_ok: bool,
    pub van_count_ok: bool,
    pub aisle_ok: bool,
    pub running_slope_ok: bool,
    pub cross_slope_ok: bool,
    pub code_compliant: bool,
    pub warnings: Vec<String>,
    pub locked: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateParkingAdaRequest {
    pub name: String,
    pub facility_kind: String,
    pub total_spaces: u32,
    pub accessible_spaces_provided: u32,
    pub van_accessible_spaces_provided: u32,
    pub stall_width_m: f64,
    pub drive_aisle_width_m: f64,
    pub parking_angle_deg: f64,
    pub accessible_route_slope_pct: f64,
    pub cross_slope_pct: f64,
    pub is_ramp: bool,
    #[serde(default)]
    pub locked: Option<bool>,
}

/// Exact ADA 2010 Standards Table 208.2 minimum accessible parking spaces.
fn ada_table_208_2_min_accessible(total_spaces: u32) -> u32 {
    match total_spaces {
        0 => 0,
        1..=25 => 1,
        26..=50 => 2,
        51..=75 => 3,
        76..=100 => 4,
        101..=150 => 5,
        151..=200 => 6,
        201..=300 => 7,
        301..=400 => 8,
        401..=500 => 9,
        501..=1000 => (total_spaces.saturating_mul(2)).div_ceil(100),
        _ => 20u32.saturating_add((total_spaces - 1000).div_ceil(100)),
    }
}

fn compute_parking_ada(id: u32, req: &CreateParkingAdaRequest) -> Result<SiteParkingAda, (StatusCode, String)> {
    let name = validate_name(&req.name, "Parking facility")?;
    let facility_kind = req.facility_kind.trim().to_ascii_lowercase();
    if !matches!(facility_kind.as_str(), "surface_lot" | "parking_garage" | "hospital_outpatient" | "drop_off_zone") {
        return Err((
            StatusCode::BAD_REQUEST,
            format!(
                "Unsupported facility_kind '{}' (expected surface_lot|parking_garage|hospital_outpatient|drop_off_zone)",
                req.facility_kind
            ),
        ));
    }
    if req.total_spaces == 0 || req.total_spaces > 100_000 {
        return Err((StatusCode::BAD_REQUEST, "total_spaces must be in 1..=100000".to_string()));
    }
    if req.accessible_spaces_provided > req.total_spaces {
        return Err((StatusCode::BAD_REQUEST, "accessible_spaces_provided cannot exceed total_spaces".to_string()));
    }
    if req.van_accessible_spaces_provided > req.accessible_spaces_provided {
        return Err((StatusCode::BAD_REQUEST, "van_accessible_spaces_provided cannot exceed accessible_spaces_provided".to_string()));
    }

    let stall_width_m = check_finite_gt(req.stall_width_m, 0.0, 10.0, "stall_width_m")?;
    let drive_aisle_width_m = check_finite_gt(req.drive_aisle_width_m, 0.0, 30.0, "drive_aisle_width_m")?;
    let parking_angle_deg = check_finite_range(req.parking_angle_deg, 0.0, 90.0, "parking_angle_deg")?;
    let accessible_route_slope_pct = check_finite_range(req.accessible_route_slope_pct, 0.0, 25.0, "accessible_route_slope_pct")?;
    let cross_slope_pct = check_finite_range(req.cross_slope_pct, 0.0, 15.0, "cross_slope_pct")?;

    let table_min = ada_table_208_2_min_accessible(req.total_spaces);
    let min_accessible_spaces = if facility_kind == "hospital_outpatient" {
        // ADA 2010 §208.2.1: 10% of patient and visitor parking spaces
        let outpatient_min = req.total_spaces.div_ceil(10);
        table_min.max(outpatient_min)
    } else {
        table_min
    };
    // ADA 2010 §208.2.4: at least 1 for every 6 or fraction of 6 accessible spaces
    let min_van_spaces = min_accessible_spaces.div_ceil(6);

    let min_drive_aisle_m = if parking_angle_deg >= 75.0 {
        7.3
    } else if parking_angle_deg >= 55.0 {
        5.5
    } else if parking_angle_deg >= 40.0 {
        4.0
    } else {
        3.6
    };
    let max_running_slope_pct = if req.is_ramp { 8.33 } else { 5.0 };
    let max_cross_slope_pct = 2.08;

    let accessible_count_ok = req.accessible_spaces_provided >= min_accessible_spaces;
    let van_count_ok = req.van_accessible_spaces_provided >= min_van_spaces;
    let aisle_ok = drive_aisle_width_m >= min_drive_aisle_m && stall_width_m >= 2.60;
    let running_slope_ok = accessible_route_slope_pct <= max_running_slope_pct;
    let cross_slope_ok = cross_slope_pct <= max_cross_slope_pct;

    let mut warnings = Vec::new();
    if !accessible_count_ok {
        warnings.push(format!("Accessible spaces {} below ADA 2010 minimum {}", req.accessible_spaces_provided, min_accessible_spaces));
    }
    if !van_count_ok {
        warnings
            .push(format!("Van-accessible spaces {} below ADA §208.2.4 minimum {}", req.van_accessible_spaces_provided, min_van_spaces));
    }
    if !aisle_ok {
        warnings.push(format!(
            "Stall ({stall_width_m:.2} m, min 2.60 m) or drive aisle ({drive_aisle_width_m:.2} m, min {min_drive_aisle_m:.1} m) undersized"
        ));
    }
    if !running_slope_ok {
        warnings.push(format!("Accessible running slope {accessible_route_slope_pct:.2}% exceeds ADA max {max_running_slope_pct:.2}%"));
    }
    if !cross_slope_ok {
        warnings.push(format!("Accessible cross slope {cross_slope_pct:.2}% exceeds ADA 1:48 max {max_cross_slope_pct:.2}%"));
    }
    let code_compliant = accessible_count_ok && van_count_ok && aisle_ok && running_slope_ok && cross_slope_ok;

    Ok(SiteParkingAda {
        id,
        name,
        facility_kind,
        total_spaces: req.total_spaces,
        accessible_spaces_provided: req.accessible_spaces_provided,
        min_accessible_spaces,
        van_accessible_spaces_provided: req.van_accessible_spaces_provided,
        min_van_spaces,
        stall_width_m: round2(stall_width_m),
        drive_aisle_width_m: round2(drive_aisle_width_m),
        min_drive_aisle_m: round2(min_drive_aisle_m),
        parking_angle_deg: round2(parking_angle_deg),
        accessible_route_slope_pct: round2(accessible_route_slope_pct),
        max_running_slope_pct: round2(max_running_slope_pct),
        cross_slope_pct: round2(cross_slope_pct),
        is_ramp: req.is_ramp,
        accessible_count_ok,
        van_count_ok,
        aisle_ok,
        running_slope_ok,
        cross_slope_ok,
        code_compliant,
        warnings,
        locked: req.locked.unwrap_or(false),
    })
}

fn create_parking_ada_inner(state: &StudioState, req: &CreateParkingAdaRequest) -> Result<SiteParkingAda, (StatusCode, String)> {
    // Canonical lock order: history -> catalog
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "History lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Catalog lock poisoned".to_string()))?;
    if cat.site_parking.len() >= MAX_SITE_PARKING {
        return Err((StatusCode::BAD_REQUEST, format!("Parking facility cap ({MAX_SITE_PARKING}) reached")));
    }
    let next_id = cat
        .site_parking
        .iter()
        .map(|p| p.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "Parking facility ID overflow".to_string()))?;
    let item = compute_parking_ada(next_id, req)?;
    let before = cat.site_parking.clone();
    cat.site_parking.push(item.clone());
    let after = cat.site_parking.clone();
    hist.push_undo(StudioCommand::SetSiteParking { before, after });
    Ok(item)
}

fn delete_parking_ada_inner(state: &StudioState, id: u32) -> Result<SiteParkingAda, (StatusCode, String)> {
    // Canonical lock order: history -> catalog
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "History lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Catalog lock poisoned".to_string()))?;
    let pos = cat
        .site_parking
        .iter()
        .position(|p| p.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("Parking facility {id} not found")))?;
    if cat.site_parking[pos].locked {
        return Err((StatusCode::CONFLICT, format!("Parking facility {id} is locked")));
    }
    let before = cat.site_parking.clone();
    let removed = cat.site_parking.remove(pos);
    let after = cat.site_parking.clone();
    hist.push_undo(StudioCommand::SetSiteParking { before, after });
    Ok(removed)
}

pub(crate) async fn api_list_parking_ada(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Catalog lock poisoned".to_string()))?;
    let items = cat.site_parking.clone();
    Ok((StatusCode::OK, Json(json!({ "count": items.len(), "parking": items }))))
}

pub(crate) async fn api_create_parking_ada(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateParkingAdaRequest>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let item = create_parking_ada_inner(&state, &req)?;
    Ok((StatusCode::CREATED, Json(json!({ "parking": item }))))
}

pub(crate) async fn api_delete_parking_ada(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let removed = delete_parking_ada_inner(&state, id)?;
    Ok((StatusCode::OK, Json(json!({ "deleted": removed }))))
}

// ============================================================================
// 4. MCP Handlers (#244, #245, #246)
// ============================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SiteGradingMcpRequest {
    pub action: String,
    #[serde(default)]
    pub grading_id: Option<u32>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub grading_kind: Option<String>,
    #[serde(default)]
    pub area_m2: Option<f64>,
    #[serde(default)]
    pub existing_elev_m: Option<f64>,
    #[serde(default)]
    pub proposed_elev_m: Option<f64>,
    #[serde(default)]
    pub cut_volume_m3: Option<f64>,
    #[serde(default)]
    pub fill_volume_m3: Option<f64>,
    #[serde(default)]
    pub shrinkage_factor: Option<f64>,
    #[serde(default)]
    pub slope_pct: Option<f64>,
    #[serde(default)]
    pub soil_class: Option<String>,
    #[serde(default)]
    pub locked: Option<bool>,
}

pub(crate) fn mcp_manage_site_grading(
    state: &StudioState,
    _actor: &str,
    role: Role,
    req: SiteGradingMcpRequest,
) -> Result<(Value, String), (StatusCode, String)> {
    match req.action.as_str() {
        "list" => {
            let _ = role;
            let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Catalog lock poisoned".to_string()))?;
            let items = cat.site_gradings.clone();
            let count = items.len();
            Ok((json!({ "count": count, "gradings": items }), format!("Listed {count} site grading record(s)")))
        }
        "create" => {
            ensure_editor(role)?;
            let create_req = CreateSiteGradingRequest {
                name: req.name.ok_or_else(|| (StatusCode::BAD_REQUEST, "name is required".to_string()))?,
                grading_kind: req.grading_kind.ok_or_else(|| (StatusCode::BAD_REQUEST, "grading_kind is required".to_string()))?,
                area_m2: req.area_m2.ok_or_else(|| (StatusCode::BAD_REQUEST, "area_m2 is required".to_string()))?,
                existing_elev_m: req.existing_elev_m.ok_or_else(|| (StatusCode::BAD_REQUEST, "existing_elev_m is required".to_string()))?,
                proposed_elev_m: req.proposed_elev_m.ok_or_else(|| (StatusCode::BAD_REQUEST, "proposed_elev_m is required".to_string()))?,
                cut_volume_m3: req.cut_volume_m3.ok_or_else(|| (StatusCode::BAD_REQUEST, "cut_volume_m3 is required".to_string()))?,
                fill_volume_m3: req.fill_volume_m3.ok_or_else(|| (StatusCode::BAD_REQUEST, "fill_volume_m3 is required".to_string()))?,
                shrinkage_factor: req.shrinkage_factor.unwrap_or(1.15),
                slope_pct: req.slope_pct.ok_or_else(|| (StatusCode::BAD_REQUEST, "slope_pct is required".to_string()))?,
                soil_class: req.soil_class.unwrap_or_else(|| "stiff_clay".to_string()),
                locked: req.locked,
            };
            let item = create_site_grading_inner(state, &create_req)?;
            let summary = format!(
                "Created site grading #{} '{}' (net {:.1} m^3, slope {:.2}%, compliant={})",
                item.id, item.name, item.net_earthwork_m3, item.slope_pct, item.code_compliant
            );
            Ok((json!({ "grading": item }), summary))
        }
        "delete" => {
            ensure_editor(role)?;
            let id = req.grading_id.ok_or_else(|| (StatusCode::BAD_REQUEST, "grading_id is required".to_string()))?;
            let removed = delete_site_grading_inner(state, id)?;
            Ok((json!({ "deleted": removed }), format!("Deleted site grading #{}", removed.id)))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("Unsupported action '{other}' (expected list|create|delete)"))),
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct StormwaterMcpRequest {
    pub action: String,
    #[serde(default)]
    pub stormwater_id: Option<u32>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub conveyance_kind: Option<String>,
    #[serde(default)]
    pub catchment_area_ha: Option<f64>,
    #[serde(default)]
    pub runoff_coeff_c: Option<f64>,
    #[serde(default)]
    pub rainfall_intensity_mm_hr: Option<f64>,
    #[serde(default)]
    pub manning_n: Option<f64>,
    #[serde(default)]
    pub channel_slope_m_m: Option<f64>,
    #[serde(default)]
    pub pipe_diameter_mm: Option<f64>,
    #[serde(default)]
    pub channel_bottom_width_m: Option<f64>,
    #[serde(default)]
    pub channel_depth_m: Option<f64>,
    #[serde(default)]
    pub channel_side_slope_z: Option<f64>,
    #[serde(default)]
    pub storm_duration_min: Option<f64>,
    #[serde(default)]
    pub detention_provided_m3: Option<f64>,
    #[serde(default)]
    pub pre_dev_runoff_m3_s: Option<f64>,
    #[serde(default)]
    pub locked: Option<bool>,
}

pub(crate) fn mcp_manage_stormwater(
    state: &StudioState,
    _actor: &str,
    role: Role,
    req: StormwaterMcpRequest,
) -> Result<(Value, String), (StatusCode, String)> {
    match req.action.as_str() {
        "list" => {
            let _ = role;
            let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Catalog lock poisoned".to_string()))?;
            let items = cat.site_stormwater.clone();
            let count = items.len();
            Ok((json!({ "count": count, "stormwater": items }), format!("Listed {count} stormwater record(s)")))
        }
        "create" => {
            ensure_editor(role)?;
            let create_req = CreateStormwaterRequest {
                name: req.name.ok_or_else(|| (StatusCode::BAD_REQUEST, "name is required".to_string()))?,
                conveyance_kind: req.conveyance_kind.ok_or_else(|| (StatusCode::BAD_REQUEST, "conveyance_kind is required".to_string()))?,
                catchment_area_ha: req
                    .catchment_area_ha
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "catchment_area_ha is required".to_string()))?,
                runoff_coeff_c: req.runoff_coeff_c.ok_or_else(|| (StatusCode::BAD_REQUEST, "runoff_coeff_c is required".to_string()))?,
                rainfall_intensity_mm_hr: req
                    .rainfall_intensity_mm_hr
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "rainfall_intensity_mm_hr is required".to_string()))?,
                manning_n: req.manning_n.unwrap_or(0.013),
                channel_slope_m_m: req.channel_slope_m_m.unwrap_or(0.01),
                pipe_diameter_mm: req.pipe_diameter_mm.unwrap_or(0.0),
                channel_bottom_width_m: req.channel_bottom_width_m.unwrap_or(0.0),
                channel_depth_m: req.channel_depth_m.unwrap_or(0.0),
                channel_side_slope_z: req.channel_side_slope_z.unwrap_or(0.0),
                storm_duration_min: req.storm_duration_min.unwrap_or(30.0),
                detention_provided_m3: req.detention_provided_m3.unwrap_or(0.0),
                pre_dev_runoff_m3_s: req.pre_dev_runoff_m3_s.unwrap_or(0.0),
                locked: req.locked,
            };
            let item = create_stormwater_inner(state, &create_req)?;
            let summary = format!(
                "Created stormwater #{} '{}' (Q_peak={:.3} m^3/s, Q_cap={:.3} m^3/s, compliant={})",
                item.id, item.name, item.peak_runoff_m3_s, item.capacity_m3_s, item.code_compliant
            );
            Ok((json!({ "stormwater": item }), summary))
        }
        "delete" => {
            ensure_editor(role)?;
            let id = req.stormwater_id.ok_or_else(|| (StatusCode::BAD_REQUEST, "stormwater_id is required".to_string()))?;
            let removed = delete_stormwater_inner(state, id)?;
            Ok((json!({ "deleted": removed }), format!("Deleted stormwater #{}", removed.id)))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("Unsupported action '{other}' (expected list|create|delete)"))),
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ParkingAdaMcpRequest {
    pub action: String,
    #[serde(default)]
    pub parking_id: Option<u32>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub facility_kind: Option<String>,
    #[serde(default)]
    pub total_spaces: Option<u32>,
    #[serde(default)]
    pub accessible_spaces_provided: Option<u32>,
    #[serde(default)]
    pub van_accessible_spaces_provided: Option<u32>,
    #[serde(default)]
    pub stall_width_m: Option<f64>,
    #[serde(default)]
    pub drive_aisle_width_m: Option<f64>,
    #[serde(default)]
    pub parking_angle_deg: Option<f64>,
    #[serde(default)]
    pub accessible_route_slope_pct: Option<f64>,
    #[serde(default)]
    pub cross_slope_pct: Option<f64>,
    #[serde(default)]
    pub is_ramp: Option<bool>,
    #[serde(default)]
    pub locked: Option<bool>,
}

pub(crate) fn mcp_manage_parking_ada(
    state: &StudioState,
    _actor: &str,
    role: Role,
    req: ParkingAdaMcpRequest,
) -> Result<(Value, String), (StatusCode, String)> {
    match req.action.as_str() {
        "list" => {
            let _ = role;
            let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Catalog lock poisoned".to_string()))?;
            let items = cat.site_parking.clone();
            let count = items.len();
            Ok((json!({ "count": count, "parking": items }), format!("Listed {count} parking facility record(s)")))
        }
        "create" => {
            ensure_editor(role)?;
            let create_req = CreateParkingAdaRequest {
                name: req.name.ok_or_else(|| (StatusCode::BAD_REQUEST, "name is required".to_string()))?,
                facility_kind: req.facility_kind.ok_or_else(|| (StatusCode::BAD_REQUEST, "facility_kind is required".to_string()))?,
                total_spaces: req.total_spaces.ok_or_else(|| (StatusCode::BAD_REQUEST, "total_spaces is required".to_string()))?,
                accessible_spaces_provided: req
                    .accessible_spaces_provided
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "accessible_spaces_provided is required".to_string()))?,
                van_accessible_spaces_provided: req
                    .van_accessible_spaces_provided
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "van_accessible_spaces_provided is required".to_string()))?,
                stall_width_m: req.stall_width_m.unwrap_or(2.75),
                drive_aisle_width_m: req.drive_aisle_width_m.unwrap_or(7.3),
                parking_angle_deg: req.parking_angle_deg.unwrap_or(90.0),
                accessible_route_slope_pct: req.accessible_route_slope_pct.unwrap_or(3.0),
                cross_slope_pct: req.cross_slope_pct.unwrap_or(1.5),
                is_ramp: req.is_ramp.unwrap_or(false),
                locked: req.locked,
            };
            let item = create_parking_ada_inner(state, &create_req)?;
            let summary = format!(
                "Created parking #{} '{}' (ADA {}/{}, van {}/{}, compliant={})",
                item.id,
                item.name,
                item.accessible_spaces_provided,
                item.min_accessible_spaces,
                item.van_accessible_spaces_provided,
                item.min_van_spaces,
                item.code_compliant
            );
            Ok((json!({ "parking": item }), summary))
        }
        "delete" => {
            ensure_editor(role)?;
            let id = req.parking_id.ok_or_else(|| (StatusCode::BAD_REQUEST, "parking_id is required".to_string()))?;
            let removed = delete_parking_ada_inner(state, id)?;
            Ok((json!({ "deleted": removed }), format!("Deleted parking facility #{}", removed.id)))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("Unsupported action '{other}' (expected list|create|delete)"))),
    }
}
