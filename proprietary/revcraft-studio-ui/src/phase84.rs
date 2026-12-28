//! Phase 84 — Revit Sustainability, Embodied Carbon & Whole-Building Energy/LCA Suite (`252 -> 255` MCP tools).
//!
//! - Embodied Carbon & LCA (`EC`): `GET/POST/DELETE /api/studio/sustainability/embodied-carbon`,
//!   MCP `#253 revcraft_manage_embodied_carbon` (EN 15978 / EC3 upfront A1–A5, cradle-to-grave A–C
//!   with explicit Reference Study Period & B4/C1–C4 scope completeness, separate biogenic carbon
//!   disclosure, and fail-closed Type III EPD verified mass coverage).
//! - Building Energy & ASHRAE 90.1 / EUI Benchmarking (`BE`): `GET/POST/DELETE /api/studio/sustainability/energy-eui`,
//!   MCP `#254 revcraft_manage_energy_benchmark` (Site & Source EUI in kWh/m²/yr and kBtu/ft²/yr,
//!   climate-zone-adjusted ASHRAE 90.1/CBECS baseline EUI, fuel-specific fossil emission & source
//!   factors, non-offsetting on-site renewable electricity vs fossil combustion, ASHRAE 90.1-2022
//!   prescriptive WWR <= 40% check, and EPA eGRID2023 operational carbon intensity).
//! - Water, Waste & Circularity (`WD`): `GET/POST/DELETE /api/studio/sustainability/water-circularity`,
//!   MCP `#255 revcraft_manage_water_circularity` (LEED v5 / BREEAM v6 / Living Building screening
//!   targets for potable water reduction with demand-capped non-potable reuse, C&D waste diversion
//!   with zero-waste attestation guard, and fail-closed recycled content & ISO 20887 circularity).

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

const MAX_EMBODIED_CARBON: usize = 512;
const MAX_ENERGY_BENCHMARKS: usize = 512;
const MAX_WATER_CIRCULARITY: usize = 512;
const MAX_NAME_LEN: usize = 120;
const KWH_M2_TO_KBTU_FT2: f64 = 0.316998;
const SOURCE_RATIO_ELECTRIC: f64 = 2.80;

fn validate_text(raw: &str, label: &str) -> Result<String, (StatusCode, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_NAME_LEN {
        return Err((StatusCode::BAD_REQUEST, format!("{label} must be 1..={MAX_NAME_LEN} chars")));
    }
    Ok(trimmed.to_string())
}

fn check_finite_range(v: f64, min: f64, max: f64, field: &str) -> Result<f64, (StatusCode, String)> {
    if !v.is_finite() || v < min || v > max {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must be finite in [{min}, {max}]")));
    }
    Ok(v)
}

fn normalize_building_type(raw: &str) -> Result<String, (StatusCode, String)> {
    let s = raw.trim().to_ascii_lowercase();
    match s.as_str() {
        "office" | "residential_multifamily" | "school" | "hospital" | "warehouse" | "laboratory" => Ok(s),
        _ => Err((
            StatusCode::BAD_REQUEST,
            "building_type must be one of: office, residential_multifamily, school, hospital, warehouse, laboratory".to_string(),
        )),
    }
}

fn normalize_structural_system(raw: &str) -> Result<String, (StatusCode, String)> {
    let s = raw.trim().to_ascii_lowercase();
    match s.as_str() {
        "concrete_cast_in_place" | "steel_frame" | "mass_timber" | "hybrid_timber_concrete" | "masonry" => Ok(s),
        _ => Err((
            StatusCode::BAD_REQUEST,
            "structural_system must be one of: concrete_cast_in_place, steel_frame, mass_timber, hybrid_timber_concrete, masonry"
                .to_string(),
        )),
    }
}

fn default_upfront_carbon_target(building_type: &str) -> f64 {
    match building_type {
        "office" => 500.0,
        "residential_multifamily" => 450.0,
        "school" => 425.0,
        "hospital" => 600.0,
        "warehouse" => 350.0,
        "laboratory" => 650.0,
        _ => 500.0,
    }
}

fn default_baseline_site_eui_zone4a(building_type: &str) -> f64 {
    match building_type {
        "office" => 160.0,
        "residential_multifamily" => 140.0,
        "school" => 150.0,
        "hospital" => 420.0,
        "warehouse" => 85.0,
        "laboratory" => 380.0,
        _ => 160.0,
    }
}

fn normalize_climate_zone(raw: &str) -> Result<String, (StatusCode, String)> {
    let s = raw.trim().to_ascii_uppercase();
    match s.as_str() {
        "1A" | "2A" | "3A" | "3B" | "3C" | "4A" | "4C" | "5A" | "6A" | "7" => Ok(s),
        _ => Err((StatusCode::BAD_REQUEST, "climate_zone must be one of: 1A, 2A, 3A, 3B, 3C, 4A, 4C, 5A, 6A, 7".to_string())),
    }
}

/// ASHRAE 90.1 / CBECS climate-zone EUI adjustment factor relative to Zone 4A (1.00).
fn climate_zone_eui_multiplier(zone: &str) -> f64 {
    match zone {
        "1A" => 1.08,
        "2A" => 1.04,
        "3A" => 0.98,
        "3B" => 0.94,
        "3C" => 0.88,
        "4A" => 1.00,
        "4C" => 0.93,
        "5A" => 1.08,
        "6A" => 1.16,
        "7" => 1.24,
        _ => 1.00,
    }
}

/// Returns `(normalized_fuel_type, emission_factor_kgco2e_per_kwh, source_site_ratio)`.
fn normalize_fossil_fuel_type(raw: &str) -> Result<(String, f64, f64), (StatusCode, String)> {
    let s = raw.trim().to_ascii_lowercase();
    match s.as_str() {
        "natural_gas" => Ok((s, 0.181, 1.05)),
        "propane" => Ok((s, 0.215, 1.01)),
        "fuel_oil" => Ok((s, 0.253, 1.01)),
        "district_steam" => Ok((s, 0.226, 1.20)),
        _ => Err((StatusCode::BAD_REQUEST, "fossil_fuel_type must be one of: natural_gas, propane, fuel_oil, district_steam".to_string())),
    }
}

struct RatingSystemBenchmarks {
    rating_system: String,
    min_water_reduction_pct: f64,
    min_cd_diversion_pct: f64,
    min_recycled_content_pct: f64,
    min_disassembly_pct: f64,
}

/// Screening thresholds for LEED v5, BREEAM v6, and Living Building Challenge portfolio checks.
fn normalize_rating_system(raw: &str) -> Result<RatingSystemBenchmarks, (StatusCode, String)> {
    let rating_system = raw.trim().to_ascii_lowercase();
    match rating_system.as_str() {
        "leed_v5" => Ok(RatingSystemBenchmarks {
            rating_system,
            min_water_reduction_pct: 35.0,
            min_cd_diversion_pct: 75.0,
            min_recycled_content_pct: 20.0,
            min_disassembly_pct: 20.0,
        }),
        "breeam_v6" => Ok(RatingSystemBenchmarks {
            rating_system,
            min_water_reduction_pct: 40.0,
            min_cd_diversion_pct: 80.0,
            min_recycled_content_pct: 20.0,
            min_disassembly_pct: 25.0,
        }),
        "living_building" => Ok(RatingSystemBenchmarks {
            rating_system,
            min_water_reduction_pct: 50.0,
            min_cd_diversion_pct: 90.0,
            min_recycled_content_pct: 30.0,
            min_disassembly_pct: 40.0,
        }),
        _ => Err((StatusCode::BAD_REQUEST, "rating_system must be one of: leed_v5, breeam_v6, living_building".to_string())),
    }
}

fn default_rsp_yr() -> u32 {
    60
}

fn default_climate_zone() -> String {
    "4A".to_string()
}

fn default_fossil_fuel_type() -> String {
    "natural_gas".to_string()
}

/// EPA eGRID2023 US national average grid emission factor (kgCO2e/kWh).
fn default_grid_ef() -> f64 {
    0.352
}

/// Fail-closed default WWR (%) above the 40% ASHRAE 90.1-2022 prescriptive threshold when omitted.
fn default_wwr_pct() -> f64 {
    45.0
}

fn default_target_eui_reduction() -> f64 {
    30.0
}

fn default_max_carbon_intensity() -> f64 {
    45.0
}

fn default_rating_system() -> String {
    "leed_v5".to_string()
}

fn default_non_potable_demand_share_pct() -> f64 {
    50.0
}

// ============================================================================
// 1. Embodied Carbon & LCA (EC, #253)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EmbodiedCarbonAssessment {
    pub id: u32,
    pub name: String,
    pub building_type: String,
    pub structural_system: String,
    pub reference_study_period_yr: u32,
    pub gross_floor_area_m2: f64,
    pub a1_a3_product_tco2e: f64,
    pub a4_a5_construction_tco2e: f64,
    pub b4_replacement_tco2e: f64,
    pub c1_c4_eol_tco2e: f64,
    pub biogenic_sequestration_tco2e: f64,
    pub epd_verified_mass_pct: f64,
    pub upfront_total_tco2e: f64,
    pub whole_life_total_tco2e: f64,
    pub upfront_intensity_kgco2e_m2: f64,
    pub whole_life_intensity_kgco2e_m2: f64,
    pub biogenic_intensity_kgco2e_m2: f64,
    pub target_upfront_kgco2e_m2: f64,
    pub target_whole_life_kgco2e_m2: f64,
    pub upfront_reduction_vs_target_pct: f64,
    pub whole_life_scope_complete: bool,
    pub upfront_target_ok: bool,
    pub whole_life_target_ok: bool,
    pub epd_coverage_ok: bool,
    pub code_compliant: bool,
    pub warnings: Vec<String>,
    pub locked: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateEmbodiedCarbonRequest {
    pub name: String,
    pub building_type: String,
    pub structural_system: String,
    #[serde(default = "default_rsp_yr")]
    pub reference_study_period_yr: u32,
    pub gross_floor_area_m2: f64,
    pub a1_a3_product_tco2e: f64,
    pub a4_a5_construction_tco2e: f64,
    #[serde(default)]
    pub b4_replacement_tco2e: f64,
    #[serde(default)]
    pub c1_c4_eol_tco2e: f64,
    #[serde(default)]
    pub biogenic_sequestration_tco2e: f64,
    /// Fail-closed default (0.0%) so omitted EPD data cannot silently pass the >= 75% gate.
    #[serde(default)]
    pub epd_verified_mass_pct: f64,
    #[serde(default)]
    pub target_upfront_kgco2e_m2: Option<f64>,
    #[serde(default)]
    pub target_whole_life_kgco2e_m2: Option<f64>,
    #[serde(default)]
    pub locked: bool,
}

fn build_embodied_carbon(id: u32, req: &CreateEmbodiedCarbonRequest) -> Result<EmbodiedCarbonAssessment, (StatusCode, String)> {
    let name = validate_text(&req.name, "Embodied carbon assessment name")?;
    let building_type = normalize_building_type(&req.building_type)?;
    let structural_system = normalize_structural_system(&req.structural_system)?;
    if req.reference_study_period_yr < 10 || req.reference_study_period_yr > 120 {
        return Err((StatusCode::BAD_REQUEST, "reference_study_period_yr must be in 10..=120".to_string()));
    }
    let gross_floor_area_m2 = check_finite_range(req.gross_floor_area_m2, 10.0, 10_000_000.0, "gross_floor_area_m2")?;
    let a1_a3_product_tco2e = check_finite_range(req.a1_a3_product_tco2e, 0.0, 100_000_000.0, "a1_a3_product_tco2e")?;
    let a4_a5_construction_tco2e = check_finite_range(req.a4_a5_construction_tco2e, 0.0, 100_000_000.0, "a4_a5_construction_tco2e")?;
    if a1_a3_product_tco2e + a4_a5_construction_tco2e <= 1e-6 {
        return Err((
            StatusCode::BAD_REQUEST,
            "upfront embodied carbon (a1_a3_product_tco2e + a4_a5_construction_tco2e) must be > 0".to_string(),
        ));
    }
    let b4_replacement_tco2e = check_finite_range(req.b4_replacement_tco2e, 0.0, 100_000_000.0, "b4_replacement_tco2e")?;
    let c1_c4_eol_tco2e = check_finite_range(req.c1_c4_eol_tco2e, 0.0, 100_000_000.0, "c1_c4_eol_tco2e")?;
    let biogenic_sequestration_tco2e =
        check_finite_range(req.biogenic_sequestration_tco2e, 0.0, 100_000_000.0, "biogenic_sequestration_tco2e")?;
    let epd_verified_mass_pct = check_finite_range(req.epd_verified_mass_pct, 0.0, 100.0, "epd_verified_mass_pct")?;
    let target_upfront_kgco2e_m2 = match req.target_upfront_kgco2e_m2 {
        Some(v) => check_finite_range(v, 10.0, 10_000.0, "target_upfront_kgco2e_m2")?,
        None => default_upfront_carbon_target(&building_type),
    };
    let target_whole_life_kgco2e_m2 = match req.target_whole_life_kgco2e_m2 {
        Some(v) => check_finite_range(v, 10.0, 15_000.0, "target_whole_life_kgco2e_m2")?,
        None => target_upfront_kgco2e_m2 * 1.5,
    };
    if target_whole_life_kgco2e_m2 < target_upfront_kgco2e_m2 - 1e-6 {
        return Err((StatusCode::BAD_REQUEST, "target_whole_life_kgco2e_m2 cannot be less than target_upfront_kgco2e_m2".to_string()));
    }

    // Per EN 15978 / ISO 21930: A1-A5 + B4 + C1-C4 is embodied lifecycle carbon (excluding operational B6-B7);
    // biogenic sequestration is reported separately and NEVER netted against upfront or whole-life compliance.
    let upfront_total_tco2e = a1_a3_product_tco2e + a4_a5_construction_tco2e;
    let whole_life_total_tco2e = upfront_total_tco2e + b4_replacement_tco2e + c1_c4_eol_tco2e;
    let upfront_intensity_kgco2e_m2 = (upfront_total_tco2e * 1000.0) / gross_floor_area_m2;
    let whole_life_intensity_kgco2e_m2 = (whole_life_total_tco2e * 1000.0) / gross_floor_area_m2;
    let biogenic_intensity_kgco2e_m2 = (biogenic_sequestration_tco2e * 1000.0) / gross_floor_area_m2;
    let upfront_reduction_vs_target_pct = ((target_upfront_kgco2e_m2 - upfront_intensity_kgco2e_m2) / target_upfront_kgco2e_m2) * 100.0;

    let whole_life_scope_complete = b4_replacement_tco2e > 1e-6 && c1_c4_eol_tco2e > 1e-6;
    let upfront_target_ok = upfront_intensity_kgco2e_m2 <= target_upfront_kgco2e_m2 + 1e-6;
    let whole_life_target_ok = whole_life_scope_complete && whole_life_intensity_kgco2e_m2 <= target_whole_life_kgco2e_m2 + 1e-6;
    let epd_coverage_ok = epd_verified_mass_pct >= 75.0 - 1e-6;
    let code_compliant = upfront_target_ok && whole_life_target_ok && epd_coverage_ok;

    let mut warnings = Vec::new();
    if !upfront_target_ok {
        warnings.push(format!(
            "Upfront A1-A5 embodied carbon {upfront_intensity_kgco2e_m2:.1} kgCO2e/m2 exceeds target {target_upfront_kgco2e_m2:.1} kgCO2e/m2 (biogenic carbon reported separately per EN 15978)"
        ));
    }
    if !whole_life_scope_complete {
        warnings.push(format!(
            "EN 15978 cradle-to-grave scope incomplete over {}-yr RSP: both B4 replacement and C1-C4 end-of-life modules must be populated (> 0)",
            req.reference_study_period_yr
        ));
    } else if whole_life_intensity_kgco2e_m2 > target_whole_life_kgco2e_m2 + 1e-6 {
        warnings.push(format!(
            "Embodied lifecycle A1-A5+B4+C1-C4 carbon {whole_life_intensity_kgco2e_m2:.1} kgCO2e/m2 exceeds target {target_whole_life_kgco2e_m2:.1} kgCO2e/m2"
        ));
    }
    if !epd_coverage_ok {
        warnings.push(format!("Type III EPD verified mass coverage {epd_verified_mass_pct:.1}% is below 75.0% EC3 / LEED v5 minimum"));
    }

    Ok(EmbodiedCarbonAssessment {
        id,
        name,
        building_type,
        structural_system,
        reference_study_period_yr: req.reference_study_period_yr,
        gross_floor_area_m2,
        a1_a3_product_tco2e,
        a4_a5_construction_tco2e,
        b4_replacement_tco2e,
        c1_c4_eol_tco2e,
        biogenic_sequestration_tco2e,
        epd_verified_mass_pct,
        upfront_total_tco2e,
        whole_life_total_tco2e,
        upfront_intensity_kgco2e_m2,
        whole_life_intensity_kgco2e_m2,
        biogenic_intensity_kgco2e_m2,
        target_upfront_kgco2e_m2,
        target_whole_life_kgco2e_m2,
        upfront_reduction_vs_target_pct,
        whole_life_scope_complete,
        upfront_target_ok,
        whole_life_target_ok,
        epd_coverage_ok,
        code_compliant,
        warnings,
        locked: req.locked,
    })
}

fn create_embodied_carbon_inner(
    state: &StudioState,
    req: &CreateEmbodiedCarbonRequest,
) -> Result<EmbodiedCarbonAssessment, (StatusCode, String)> {
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "History lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Catalog lock poisoned".to_string()))?;
    if cat.embodied_carbon_assessments.len() >= MAX_EMBODIED_CARBON {
        return Err((StatusCode::BAD_REQUEST, format!("Maximum embodied carbon assessments ({MAX_EMBODIED_CARBON}) reached")));
    }
    let next_id = cat
        .embodied_carbon_assessments
        .iter()
        .map(|c| c.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "Embodied carbon assessment ID overflow".to_string()))?;
    let item = build_embodied_carbon(next_id, req)?;
    let before = cat.embodied_carbon_assessments.clone();
    cat.embodied_carbon_assessments.push(item.clone());
    let after = cat.embodied_carbon_assessments.clone();
    hist.push_undo(StudioCommand::SetEmbodiedCarbon { before, after });
    Ok(item)
}

fn delete_embodied_carbon_inner(state: &StudioState, id: u32) -> Result<EmbodiedCarbonAssessment, (StatusCode, String)> {
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "History lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Catalog lock poisoned".to_string()))?;
    let pos = cat
        .embodied_carbon_assessments
        .iter()
        .position(|c| c.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("Embodied carbon assessment #{id} not found")))?;
    if cat.embodied_carbon_assessments[pos].locked {
        return Err((StatusCode::CONFLICT, format!("Embodied carbon assessment #{id} is locked and cannot be deleted")));
    }
    let before = cat.embodied_carbon_assessments.clone();
    let removed = cat.embodied_carbon_assessments.remove(pos);
    let after = cat.embodied_carbon_assessments.clone();
    hist.push_undo(StudioCommand::SetEmbodiedCarbon { before, after });
    Ok(removed)
}

pub(crate) async fn api_list_embodied_carbon(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Catalog lock poisoned".to_string()))?;
    let items = cat.embodied_carbon_assessments.clone();
    Ok(Json(json!({ "count": items.len(), "embodied_carbon_assessments": items })))
}

pub(crate) async fn api_create_embodied_carbon(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateEmbodiedCarbonRequest>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let item = create_embodied_carbon_inner(&state, &req)?;
    Ok((StatusCode::CREATED, Json(json!({ "embodied_carbon": item }))))
}

pub(crate) async fn api_delete_embodied_carbon(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let removed = delete_embodied_carbon_inner(&state, id)?;
    Ok(Json(json!({ "deleted": removed })))
}

// ============================================================================
// 2. Building Energy & ASHRAE 90.1 / EUI Benchmarking (BE, #254)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EnergyBenchmark {
    pub id: u32,
    pub name: String,
    pub building_type: String,
    pub climate_zone: String,
    pub fossil_fuel_type: String,
    pub gross_floor_area_m2: f64,
    pub annual_electricity_kwh: f64,
    pub annual_fossil_fuel_kwh: f64,
    pub onsite_renewable_kwh: f64,
    pub onsite_renewable_used_kwh: f64,
    pub exported_renewable_kwh: f64,
    pub grid_emission_factor_kg_per_kwh: f64,
    pub wwr_pct: f64,
    pub baseline_site_eui_kwh_m2: f64,
    pub target_eui_reduction_pct: f64,
    pub max_carbon_intensity_kgco2e_m2: f64,
    pub gross_site_eui_kwh_m2: f64,
    pub net_site_eui_kwh_m2: f64,
    pub net_site_eui_kbtu_ft2: f64,
    pub source_eui_kwh_m2: f64,
    pub eui_reduction_pct: f64,
    pub operational_carbon_kgco2e_m2: f64,
    pub net_zero_energy: bool,
    pub eui_target_ok: bool,
    pub wwr_ok: bool,
    pub carbon_intensity_ok: bool,
    pub code_compliant: bool,
    pub warnings: Vec<String>,
    pub locked: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateEnergyBenchmarkRequest {
    pub name: String,
    pub building_type: String,
    #[serde(default = "default_climate_zone")]
    pub climate_zone: String,
    #[serde(default = "default_fossil_fuel_type")]
    pub fossil_fuel_type: String,
    pub gross_floor_area_m2: f64,
    pub annual_electricity_kwh: f64,
    #[serde(default)]
    pub annual_fossil_fuel_kwh: f64,
    #[serde(default)]
    pub onsite_renewable_kwh: f64,
    #[serde(default = "default_grid_ef")]
    pub grid_emission_factor_kg_per_kwh: f64,
    #[serde(default = "default_wwr_pct")]
    pub wwr_pct: f64,
    #[serde(default)]
    pub baseline_site_eui_kwh_m2: Option<f64>,
    #[serde(default = "default_target_eui_reduction")]
    pub target_eui_reduction_pct: f64,
    #[serde(default = "default_max_carbon_intensity")]
    pub max_carbon_intensity_kgco2e_m2: f64,
    #[serde(default)]
    pub locked: bool,
}

fn build_energy_benchmark(id: u32, req: &CreateEnergyBenchmarkRequest) -> Result<EnergyBenchmark, (StatusCode, String)> {
    let name = validate_text(&req.name, "Energy benchmark name")?;
    let building_type = normalize_building_type(&req.building_type)?;
    let climate_zone = normalize_climate_zone(&req.climate_zone)?;
    let (fossil_fuel_type, fossil_ef, fossil_source_ratio) = normalize_fossil_fuel_type(&req.fossil_fuel_type)?;
    let gross_floor_area_m2 = check_finite_range(req.gross_floor_area_m2, 10.0, 10_000_000.0, "gross_floor_area_m2")?;
    let annual_electricity_kwh = check_finite_range(req.annual_electricity_kwh, 0.0, 1_000_000_000.0, "annual_electricity_kwh")?;
    let annual_fossil_fuel_kwh = check_finite_range(req.annual_fossil_fuel_kwh, 0.0, 1_000_000_000.0, "annual_fossil_fuel_kwh")?;
    if annual_electricity_kwh + annual_fossil_fuel_kwh <= 1e-6 {
        return Err((
            StatusCode::BAD_REQUEST,
            "total annual site energy (annual_electricity_kwh + annual_fossil_fuel_kwh) must be > 0".to_string(),
        ));
    }
    let onsite_renewable_kwh = check_finite_range(req.onsite_renewable_kwh, 0.0, 1_000_000_000.0, "onsite_renewable_kwh")?;
    let grid_emission_factor_kg_per_kwh =
        check_finite_range(req.grid_emission_factor_kg_per_kwh, 0.0, 2.0, "grid_emission_factor_kg_per_kwh")?;
    let wwr_pct = check_finite_range(req.wwr_pct, 0.0, 100.0, "wwr_pct")?;
    let baseline_site_eui_kwh_m2 = match req.baseline_site_eui_kwh_m2 {
        Some(v) => check_finite_range(v, 10.0, 5_000.0, "baseline_site_eui_kwh_m2")?,
        None => default_baseline_site_eui_zone4a(&building_type) * climate_zone_eui_multiplier(&climate_zone),
    };
    let target_eui_reduction_pct = check_finite_range(req.target_eui_reduction_pct, 0.0, 100.0, "target_eui_reduction_pct")?;
    let max_carbon_intensity_kgco2e_m2 =
        check_finite_range(req.max_carbon_intensity_kgco2e_m2, 0.0, 1_000.0, "max_carbon_intensity_kgco2e_m2")?;

    // On-site renewable electricity offsets electric load first; surplus is exported and NEVER
    // cancels on-site fossil fuel combustion 1:1 in site energy or net-zero claims.
    let gross_site_energy_kwh = annual_electricity_kwh + annual_fossil_fuel_kwh;
    let onsite_renewable_used_kwh = onsite_renewable_kwh.min(annual_electricity_kwh);
    let exported_renewable_kwh = (onsite_renewable_kwh - annual_electricity_kwh).max(0.0);
    let net_grid_electricity_kwh = (annual_electricity_kwh - onsite_renewable_used_kwh).max(0.0);
    let net_site_energy_kwh = net_grid_electricity_kwh + annual_fossil_fuel_kwh;

    let gross_site_eui_kwh_m2 = gross_site_energy_kwh / gross_floor_area_m2;
    let net_site_eui_kwh_m2 = net_site_energy_kwh / gross_floor_area_m2;
    let net_site_eui_kbtu_ft2 = net_site_eui_kwh_m2 * KWH_M2_TO_KBTU_FT2;

    // Source energy credits exported renewable electricity against grid source energy.
    let source_energy_kwh = (net_grid_electricity_kwh * SOURCE_RATIO_ELECTRIC + annual_fossil_fuel_kwh * fossil_source_ratio
        - exported_renewable_kwh * SOURCE_RATIO_ELECTRIC)
        .max(0.0);
    let source_eui_kwh_m2 = source_energy_kwh / gross_floor_area_m2;

    let eui_reduction_pct = ((baseline_site_eui_kwh_m2 - net_site_eui_kwh_m2) / baseline_site_eui_kwh_m2) * 100.0;
    let operational_carbon_kgco2e_m2 =
        (net_grid_electricity_kwh * grid_emission_factor_kg_per_kwh + annual_fossil_fuel_kwh * fossil_ef) / gross_floor_area_m2;
    // Net-zero site energy requires zero on-site fossil combustion and full renewable electric coverage.
    let net_zero_energy =
        gross_site_energy_kwh > 0.0 && annual_fossil_fuel_kwh <= 1e-6 && onsite_renewable_kwh >= annual_electricity_kwh - 1e-6;

    let eui_target_ok = eui_reduction_pct >= target_eui_reduction_pct - 1e-6;
    let wwr_ok = wwr_pct <= 40.0 + 1e-6;
    let carbon_intensity_ok = operational_carbon_kgco2e_m2 <= max_carbon_intensity_kgco2e_m2 + 1e-6;
    let code_compliant = eui_target_ok && wwr_ok && carbon_intensity_ok;

    let mut warnings = Vec::new();
    if !eui_target_ok {
        warnings.push(format!(
            "Net Site EUI {net_site_eui_kwh_m2:.1} kWh/m2/yr ({eui_reduction_pct:.1}% vs Zone {climate_zone} baseline {baseline_site_eui_kwh_m2:.1}) is below {target_eui_reduction_pct:.1}% reduction target"
        ));
    }
    if !wwr_ok {
        warnings.push(format!(
            "Window-to-wall ratio {wwr_pct:.1}% exceeds ASHRAE 90.1-2022 prescriptive path limit of 40.0% for Climate Zone {climate_zone} (Appendix G performance path required)"
        ));
    }
    if !carbon_intensity_ok {
        warnings.push(format!(
            "Operational carbon intensity {operational_carbon_kgco2e_m2:.2} kgCO2e/m2/yr exceeds limit {max_carbon_intensity_kgco2e_m2:.2} kgCO2e/m2/yr"
        ));
    }

    Ok(EnergyBenchmark {
        id,
        name,
        building_type,
        climate_zone,
        fossil_fuel_type,
        gross_floor_area_m2,
        annual_electricity_kwh,
        annual_fossil_fuel_kwh,
        onsite_renewable_kwh,
        onsite_renewable_used_kwh,
        exported_renewable_kwh,
        grid_emission_factor_kg_per_kwh,
        wwr_pct,
        baseline_site_eui_kwh_m2,
        target_eui_reduction_pct,
        max_carbon_intensity_kgco2e_m2,
        gross_site_eui_kwh_m2,
        net_site_eui_kwh_m2,
        net_site_eui_kbtu_ft2,
        source_eui_kwh_m2,
        eui_reduction_pct,
        operational_carbon_kgco2e_m2,
        net_zero_energy,
        eui_target_ok,
        wwr_ok,
        carbon_intensity_ok,
        code_compliant,
        warnings,
        locked: req.locked,
    })
}

fn create_energy_benchmark_inner(state: &StudioState, req: &CreateEnergyBenchmarkRequest) -> Result<EnergyBenchmark, (StatusCode, String)> {
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "History lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Catalog lock poisoned".to_string()))?;
    if cat.energy_benchmarks.len() >= MAX_ENERGY_BENCHMARKS {
        return Err((StatusCode::BAD_REQUEST, format!("Maximum energy benchmarks ({MAX_ENERGY_BENCHMARKS}) reached")));
    }
    let next_id = cat
        .energy_benchmarks
        .iter()
        .map(|b| b.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "Energy benchmark ID overflow".to_string()))?;
    let item = build_energy_benchmark(next_id, req)?;
    let before = cat.energy_benchmarks.clone();
    cat.energy_benchmarks.push(item.clone());
    let after = cat.energy_benchmarks.clone();
    hist.push_undo(StudioCommand::SetEnergyBenchmarks { before, after });
    Ok(item)
}

fn delete_energy_benchmark_inner(state: &StudioState, id: u32) -> Result<EnergyBenchmark, (StatusCode, String)> {
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "History lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Catalog lock poisoned".to_string()))?;
    let pos = cat
        .energy_benchmarks
        .iter()
        .position(|b| b.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("Energy benchmark #{id} not found")))?;
    if cat.energy_benchmarks[pos].locked {
        return Err((StatusCode::CONFLICT, format!("Energy benchmark #{id} is locked and cannot be deleted")));
    }
    let before = cat.energy_benchmarks.clone();
    let removed = cat.energy_benchmarks.remove(pos);
    let after = cat.energy_benchmarks.clone();
    hist.push_undo(StudioCommand::SetEnergyBenchmarks { before, after });
    Ok(removed)
}

pub(crate) async fn api_list_energy_benchmarks(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Catalog lock poisoned".to_string()))?;
    let items = cat.energy_benchmarks.clone();
    Ok(Json(json!({ "count": items.len(), "energy_benchmarks": items })))
}

pub(crate) async fn api_create_energy_benchmark(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateEnergyBenchmarkRequest>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let item = create_energy_benchmark_inner(&state, &req)?;
    Ok((StatusCode::CREATED, Json(json!({ "energy_benchmark": item }))))
}

pub(crate) async fn api_delete_energy_benchmark(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let removed = delete_energy_benchmark_inner(&state, id)?;
    Ok(Json(json!({ "deleted": removed })))
}

// ============================================================================
// 3. Water, Waste & Circularity (WD, #255)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WaterCircularityRecord {
    pub id: u32,
    pub name: String,
    pub rating_system: String,
    pub baseline_potable_water_m3_yr: f64,
    pub design_potable_water_m3_yr: f64,
    pub non_potable_reuse_m3_yr: f64,
    pub non_potable_demand_share_pct: f64,
    pub effective_non_potable_reuse_m3_yr: f64,
    pub net_potable_water_m3_yr: f64,
    pub potable_water_reduction_pct: f64,
    pub min_water_reduction_pct: f64,
    pub cd_waste_total_tonnes: f64,
    pub cd_waste_diverted_tonnes: f64,
    pub zero_waste_attested: bool,
    pub cd_diversion_pct: f64,
    pub min_cd_diversion_pct: f64,
    pub recycled_content_mass_pct: f64,
    pub min_recycled_content_pct: f64,
    pub reusable_disassembly_mass_pct: f64,
    pub min_disassembly_pct: f64,
    pub water_reduction_ok: bool,
    pub cd_diversion_ok: bool,
    pub recycled_content_ok: bool,
    pub circularity_ok: bool,
    pub code_compliant: bool,
    pub warnings: Vec<String>,
    pub locked: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateWaterCircularityRequest {
    pub name: String,
    #[serde(default = "default_rating_system")]
    pub rating_system: String,
    pub baseline_potable_water_m3_yr: f64,
    pub design_potable_water_m3_yr: f64,
    #[serde(default)]
    pub non_potable_reuse_m3_yr: f64,
    /// Maximum fraction (%) of design water demand eligible for non-potable reuse (toilets/cooling/irrigation).
    #[serde(default = "default_non_potable_demand_share_pct")]
    pub non_potable_demand_share_pct: f64,
    pub cd_waste_total_tonnes: f64,
    pub cd_waste_diverted_tonnes: f64,
    /// Explicit attestation required to award 100% diversion when `cd_waste_total_tonnes == 0`.
    #[serde(default)]
    pub zero_waste_attested: bool,
    /// Fail-closed default (0.0%) so omitted circularity inputs cannot silently pass LEED/BREEAM gates.
    #[serde(default)]
    pub recycled_content_mass_pct: f64,
    /// Fail-closed default (0.0%) so omitted disassembly inputs cannot silently pass ISO 20887 gates.
    #[serde(default)]
    pub reusable_disassembly_mass_pct: f64,
    #[serde(default)]
    pub locked: bool,
}

fn build_water_circularity(id: u32, req: &CreateWaterCircularityRequest) -> Result<WaterCircularityRecord, (StatusCode, String)> {
    let name = validate_text(&req.name, "Water & circularity record name")?;
    let RatingSystemBenchmarks {
        rating_system,
        min_water_reduction_pct,
        min_cd_diversion_pct,
        min_recycled_content_pct,
        min_disassembly_pct,
    } = normalize_rating_system(&req.rating_system)?;
    let baseline_potable_water_m3_yr =
        check_finite_range(req.baseline_potable_water_m3_yr, 1.0, 10_000_000.0, "baseline_potable_water_m3_yr")?;
    let design_potable_water_m3_yr = check_finite_range(req.design_potable_water_m3_yr, 0.0, 10_000_000.0, "design_potable_water_m3_yr")?;
    let non_potable_reuse_m3_yr = check_finite_range(req.non_potable_reuse_m3_yr, 0.0, 10_000_000.0, "non_potable_reuse_m3_yr")?;
    let non_potable_demand_share_pct = check_finite_range(req.non_potable_demand_share_pct, 0.0, 100.0, "non_potable_demand_share_pct")?;
    let cd_waste_total_tonnes = check_finite_range(req.cd_waste_total_tonnes, 0.0, 10_000_000.0, "cd_waste_total_tonnes")?;
    let cd_waste_diverted_tonnes = check_finite_range(req.cd_waste_diverted_tonnes, 0.0, 10_000_000.0, "cd_waste_diverted_tonnes")?;
    if cd_waste_diverted_tonnes > cd_waste_total_tonnes + 1e-6 {
        return Err((StatusCode::BAD_REQUEST, "cd_waste_diverted_tonnes cannot exceed cd_waste_total_tonnes".to_string()));
    }
    let recycled_content_mass_pct = check_finite_range(req.recycled_content_mass_pct, 0.0, 100.0, "recycled_content_mass_pct")?;
    let reusable_disassembly_mass_pct = check_finite_range(req.reusable_disassembly_mass_pct, 0.0, 100.0, "reusable_disassembly_mass_pct")?;

    // Cap non-potable reuse credit at eligible non-potable end-use demand (cannot displace drinking/shower potable fixtures).
    let max_non_potable_m3 = design_potable_water_m3_yr * (non_potable_demand_share_pct / 100.0);
    let effective_non_potable_reuse_m3_yr = non_potable_reuse_m3_yr.min(max_non_potable_m3);
    let net_potable_water_m3_yr = (design_potable_water_m3_yr - effective_non_potable_reuse_m3_yr).max(0.0);
    let potable_water_reduction_pct = ((baseline_potable_water_m3_yr - net_potable_water_m3_yr) / baseline_potable_water_m3_yr) * 100.0;

    let (cd_diversion_pct, cd_diversion_ok) = if cd_waste_total_tonnes <= 1e-6 {
        if req.zero_waste_attested { (100.0, true) } else { (0.0, false) }
    } else {
        let pct = ((cd_waste_diverted_tonnes / cd_waste_total_tonnes) * 100.0).min(100.0);
        (pct, pct >= min_cd_diversion_pct - 1e-6)
    };

    let water_reduction_ok = potable_water_reduction_pct >= min_water_reduction_pct - 1e-6;
    let recycled_content_ok = recycled_content_mass_pct >= min_recycled_content_pct - 1e-6;
    let circularity_ok = reusable_disassembly_mass_pct >= min_disassembly_pct - 1e-6;
    let code_compliant = water_reduction_ok && cd_diversion_ok && recycled_content_ok && circularity_ok;

    let mut warnings = Vec::new();
    if non_potable_reuse_m3_yr > max_non_potable_m3 + 1e-6 {
        warnings.push(format!(
            "Non-potable reuse {non_potable_reuse_m3_yr:.1} m3/yr capped at eligible non-potable demand {max_non_potable_m3:.1} m3/yr ({non_potable_demand_share_pct:.0}% of design demand)"
        ));
    }
    if !water_reduction_ok {
        warnings.push(format!(
            "Potable water reduction {potable_water_reduction_pct:.1}% is below {rating_system} screening threshold {min_water_reduction_pct:.1}%"
        ));
    }
    if cd_waste_total_tonnes <= 1e-6 && !req.zero_waste_attested {
        warnings.push("C&D waste total is 0 without zero_waste_attested=true; cannot claim 100% diversion on unreported waste".to_string());
    } else if !cd_diversion_ok {
        warnings.push(format!(
            "C&D waste diversion {cd_diversion_pct:.1}% is below {rating_system} screening threshold {min_cd_diversion_pct:.1}%"
        ));
    }
    if !recycled_content_ok {
        warnings.push(format!(
            "Recycled content {recycled_content_mass_pct:.1}% is below {rating_system} threshold {min_recycled_content_pct:.1}%"
        ));
    }
    if !circularity_ok {
        warnings.push(format!(
            "ISO 20887 design-for-disassembly mass {reusable_disassembly_mass_pct:.1}% is below {rating_system} threshold {min_disassembly_pct:.1}%"
        ));
    }

    Ok(WaterCircularityRecord {
        id,
        name,
        rating_system,
        baseline_potable_water_m3_yr,
        design_potable_water_m3_yr,
        non_potable_reuse_m3_yr,
        non_potable_demand_share_pct,
        effective_non_potable_reuse_m3_yr,
        net_potable_water_m3_yr,
        potable_water_reduction_pct,
        min_water_reduction_pct,
        cd_waste_total_tonnes,
        cd_waste_diverted_tonnes,
        zero_waste_attested: req.zero_waste_attested,
        cd_diversion_pct,
        min_cd_diversion_pct,
        recycled_content_mass_pct,
        min_recycled_content_pct,
        reusable_disassembly_mass_pct,
        min_disassembly_pct,
        water_reduction_ok,
        cd_diversion_ok,
        recycled_content_ok,
        circularity_ok,
        code_compliant,
        warnings,
        locked: req.locked,
    })
}

fn create_water_circularity_inner(
    state: &StudioState,
    req: &CreateWaterCircularityRequest,
) -> Result<WaterCircularityRecord, (StatusCode, String)> {
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "History lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Catalog lock poisoned".to_string()))?;
    if cat.water_circularity_records.len() >= MAX_WATER_CIRCULARITY {
        return Err((StatusCode::BAD_REQUEST, format!("Maximum water & circularity records ({MAX_WATER_CIRCULARITY}) reached")));
    }
    let next_id = cat
        .water_circularity_records
        .iter()
        .map(|w| w.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "Water & circularity record ID overflow".to_string()))?;
    let item = build_water_circularity(next_id, req)?;
    let before = cat.water_circularity_records.clone();
    cat.water_circularity_records.push(item.clone());
    let after = cat.water_circularity_records.clone();
    hist.push_undo(StudioCommand::SetWaterCircularity { before, after });
    Ok(item)
}

fn delete_water_circularity_inner(state: &StudioState, id: u32) -> Result<WaterCircularityRecord, (StatusCode, String)> {
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "History lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Catalog lock poisoned".to_string()))?;
    let pos = cat
        .water_circularity_records
        .iter()
        .position(|w| w.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("Water & circularity record #{id} not found")))?;
    if cat.water_circularity_records[pos].locked {
        return Err((StatusCode::CONFLICT, format!("Water & circularity record #{id} is locked and cannot be deleted")));
    }
    let before = cat.water_circularity_records.clone();
    let removed = cat.water_circularity_records.remove(pos);
    let after = cat.water_circularity_records.clone();
    hist.push_undo(StudioCommand::SetWaterCircularity { before, after });
    Ok(removed)
}

pub(crate) async fn api_list_water_circularity(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Catalog lock poisoned".to_string()))?;
    let items = cat.water_circularity_records.clone();
    Ok(Json(json!({ "count": items.len(), "water_circularity_records": items })))
}

pub(crate) async fn api_create_water_circularity(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateWaterCircularityRequest>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let item = create_water_circularity_inner(&state, &req)?;
    Ok((StatusCode::CREATED, Json(json!({ "water_circularity": item }))))
}

pub(crate) async fn api_delete_water_circularity(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let removed = delete_water_circularity_inner(&state, id)?;
    Ok(Json(json!({ "deleted": removed })))
}

// ============================================================================
// 4. MCP Adapters (#253, #254, #255)
// ============================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EmbodiedCarbonMcpRequest {
    pub action: String,
    pub lca_id: Option<u32>,
    pub name: Option<String>,
    pub building_type: Option<String>,
    pub structural_system: Option<String>,
    pub reference_study_period_yr: Option<u32>,
    pub gross_floor_area_m2: Option<f64>,
    pub a1_a3_product_tco2e: Option<f64>,
    pub a4_a5_construction_tco2e: Option<f64>,
    pub b4_replacement_tco2e: Option<f64>,
    pub c1_c4_eol_tco2e: Option<f64>,
    pub biogenic_sequestration_tco2e: Option<f64>,
    pub epd_verified_mass_pct: Option<f64>,
    pub target_upfront_kgco2e_m2: Option<f64>,
    pub target_whole_life_kgco2e_m2: Option<f64>,
    pub locked: Option<bool>,
}

pub(crate) fn mcp_manage_embodied_carbon(
    state: &StudioState,
    _actor: &str,
    role: Role,
    req: EmbodiedCarbonMcpRequest,
) -> Result<(Value, String), (StatusCode, String)> {
    match req.action.trim().to_ascii_lowercase().as_str() {
        "list" => {
            let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Catalog lock poisoned".to_string()))?;
            let items = cat.embodied_carbon_assessments.clone();
            let summary = format!("Listed {} embodied carbon assessment(s).", items.len());
            Ok((json!({ "count": items.len(), "embodied_carbon_assessments": items }), summary))
        }
        "create" => {
            ensure_editor(role)?;
            let create_req = CreateEmbodiedCarbonRequest {
                name: req.name.ok_or_else(|| (StatusCode::BAD_REQUEST, "name is required for create".to_string()))?,
                building_type: req.building_type.unwrap_or_else(|| "office".to_string()),
                structural_system: req.structural_system.unwrap_or_else(|| "mass_timber".to_string()),
                reference_study_period_yr: req.reference_study_period_yr.unwrap_or_else(default_rsp_yr),
                gross_floor_area_m2: req
                    .gross_floor_area_m2
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "gross_floor_area_m2 is required for create".to_string()))?,
                a1_a3_product_tco2e: req
                    .a1_a3_product_tco2e
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "a1_a3_product_tco2e is required for create".to_string()))?,
                a4_a5_construction_tco2e: req
                    .a4_a5_construction_tco2e
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "a4_a5_construction_tco2e is required for create".to_string()))?,
                b4_replacement_tco2e: req.b4_replacement_tco2e.unwrap_or(0.0),
                c1_c4_eol_tco2e: req.c1_c4_eol_tco2e.unwrap_or(0.0),
                biogenic_sequestration_tco2e: req.biogenic_sequestration_tco2e.unwrap_or(0.0),
                epd_verified_mass_pct: req.epd_verified_mass_pct.unwrap_or(0.0),
                target_upfront_kgco2e_m2: req.target_upfront_kgco2e_m2,
                target_whole_life_kgco2e_m2: req.target_whole_life_kgco2e_m2,
                locked: req.locked.unwrap_or(false),
            };
            let item = create_embodied_carbon_inner(state, &create_req)?;
            let summary = format!(
                "Created embodied carbon LCA #{} '{}' (upfront {:.1} kgCO2e/m2, whole-life {:.1} kgCO2e/m2, {}).",
                item.id,
                item.name,
                item.upfront_intensity_kgco2e_m2,
                item.whole_life_intensity_kgco2e_m2,
                if item.code_compliant { "COMPLIANT" } else { "NON-COMPLIANT" }
            );
            Ok((json!({ "embodied_carbon": item }), summary))
        }
        "delete" => {
            ensure_editor(role)?;
            let id = req.lca_id.ok_or_else(|| (StatusCode::BAD_REQUEST, "lca_id is required for delete".to_string()))?;
            let removed = delete_embodied_carbon_inner(state, id)?;
            let summary = format!("Deleted embodied carbon assessment #{} '{}'.", removed.id, removed.name);
            Ok((json!({ "deleted": removed }), summary))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("Unknown embodied carbon action '{other}' (expected list|create|delete)"))),
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnergyBenchmarkMcpRequest {
    pub action: String,
    pub energy_id: Option<u32>,
    pub name: Option<String>,
    pub building_type: Option<String>,
    pub climate_zone: Option<String>,
    pub fossil_fuel_type: Option<String>,
    pub gross_floor_area_m2: Option<f64>,
    pub annual_electricity_kwh: Option<f64>,
    pub annual_fossil_fuel_kwh: Option<f64>,
    pub onsite_renewable_kwh: Option<f64>,
    pub grid_emission_factor_kg_per_kwh: Option<f64>,
    pub wwr_pct: Option<f64>,
    pub baseline_site_eui_kwh_m2: Option<f64>,
    pub target_eui_reduction_pct: Option<f64>,
    pub max_carbon_intensity_kgco2e_m2: Option<f64>,
    pub locked: Option<bool>,
}

pub(crate) fn mcp_manage_energy_benchmark(
    state: &StudioState,
    _actor: &str,
    role: Role,
    req: EnergyBenchmarkMcpRequest,
) -> Result<(Value, String), (StatusCode, String)> {
    match req.action.trim().to_ascii_lowercase().as_str() {
        "list" => {
            let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Catalog lock poisoned".to_string()))?;
            let items = cat.energy_benchmarks.clone();
            let summary = format!("Listed {} building energy benchmark(s).", items.len());
            Ok((json!({ "count": items.len(), "energy_benchmarks": items }), summary))
        }
        "create" => {
            ensure_editor(role)?;
            let create_req = CreateEnergyBenchmarkRequest {
                name: req.name.ok_or_else(|| (StatusCode::BAD_REQUEST, "name is required for create".to_string()))?,
                building_type: req.building_type.unwrap_or_else(|| "office".to_string()),
                climate_zone: req.climate_zone.unwrap_or_else(default_climate_zone),
                fossil_fuel_type: req.fossil_fuel_type.unwrap_or_else(default_fossil_fuel_type),
                gross_floor_area_m2: req
                    .gross_floor_area_m2
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "gross_floor_area_m2 is required for create".to_string()))?,
                annual_electricity_kwh: req
                    .annual_electricity_kwh
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "annual_electricity_kwh is required for create".to_string()))?,
                annual_fossil_fuel_kwh: req.annual_fossil_fuel_kwh.unwrap_or(0.0),
                onsite_renewable_kwh: req.onsite_renewable_kwh.unwrap_or(0.0),
                grid_emission_factor_kg_per_kwh: req.grid_emission_factor_kg_per_kwh.unwrap_or_else(default_grid_ef),
                wwr_pct: req.wwr_pct.unwrap_or_else(default_wwr_pct),
                baseline_site_eui_kwh_m2: req.baseline_site_eui_kwh_m2,
                target_eui_reduction_pct: req.target_eui_reduction_pct.unwrap_or_else(default_target_eui_reduction),
                max_carbon_intensity_kgco2e_m2: req.max_carbon_intensity_kgco2e_m2.unwrap_or_else(default_max_carbon_intensity),
                locked: req.locked.unwrap_or(false),
            };
            let item = create_energy_benchmark_inner(state, &create_req)?;
            let summary = format!(
                "Created energy benchmark #{} '{}' (net EUI {:.1} kWh/m2/yr, {:.1} kBtu/ft2/yr, {}).",
                item.id,
                item.name,
                item.net_site_eui_kwh_m2,
                item.net_site_eui_kbtu_ft2,
                if item.code_compliant { "COMPLIANT" } else { "NON-COMPLIANT" }
            );
            Ok((json!({ "energy_benchmark": item }), summary))
        }
        "delete" => {
            ensure_editor(role)?;
            let id = req.energy_id.ok_or_else(|| (StatusCode::BAD_REQUEST, "energy_id is required for delete".to_string()))?;
            let removed = delete_energy_benchmark_inner(state, id)?;
            let summary = format!("Deleted energy benchmark #{} '{}'.", removed.id, removed.name);
            Ok((json!({ "deleted": removed }), summary))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("Unknown energy benchmark action '{other}' (expected list|create|delete)"))),
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WaterCircularityMcpRequest {
    pub action: String,
    pub circularity_id: Option<u32>,
    pub name: Option<String>,
    pub rating_system: Option<String>,
    pub baseline_potable_water_m3_yr: Option<f64>,
    pub design_potable_water_m3_yr: Option<f64>,
    pub non_potable_reuse_m3_yr: Option<f64>,
    pub non_potable_demand_share_pct: Option<f64>,
    pub cd_waste_total_tonnes: Option<f64>,
    pub cd_waste_diverted_tonnes: Option<f64>,
    pub zero_waste_attested: Option<bool>,
    pub recycled_content_mass_pct: Option<f64>,
    pub reusable_disassembly_mass_pct: Option<f64>,
    pub locked: Option<bool>,
}

pub(crate) fn mcp_manage_water_circularity(
    state: &StudioState,
    _actor: &str,
    role: Role,
    req: WaterCircularityMcpRequest,
) -> Result<(Value, String), (StatusCode, String)> {
    match req.action.trim().to_ascii_lowercase().as_str() {
        "list" => {
            let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Catalog lock poisoned".to_string()))?;
            let items = cat.water_circularity_records.clone();
            let summary = format!("Listed {} water & circularity record(s).", items.len());
            Ok((json!({ "count": items.len(), "water_circularity_records": items }), summary))
        }
        "create" => {
            ensure_editor(role)?;
            let create_req = CreateWaterCircularityRequest {
                name: req.name.ok_or_else(|| (StatusCode::BAD_REQUEST, "name is required for create".to_string()))?,
                rating_system: req.rating_system.unwrap_or_else(default_rating_system),
                baseline_potable_water_m3_yr: req
                    .baseline_potable_water_m3_yr
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "baseline_potable_water_m3_yr is required for create".to_string()))?,
                design_potable_water_m3_yr: req
                    .design_potable_water_m3_yr
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "design_potable_water_m3_yr is required for create".to_string()))?,
                non_potable_reuse_m3_yr: req.non_potable_reuse_m3_yr.unwrap_or(0.0),
                non_potable_demand_share_pct: req.non_potable_demand_share_pct.unwrap_or_else(default_non_potable_demand_share_pct),
                cd_waste_total_tonnes: req
                    .cd_waste_total_tonnes
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "cd_waste_total_tonnes is required for create".to_string()))?,
                cd_waste_diverted_tonnes: req
                    .cd_waste_diverted_tonnes
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "cd_waste_diverted_tonnes is required for create".to_string()))?,
                zero_waste_attested: req.zero_waste_attested.unwrap_or(false),
                recycled_content_mass_pct: req.recycled_content_mass_pct.unwrap_or(0.0),
                reusable_disassembly_mass_pct: req.reusable_disassembly_mass_pct.unwrap_or(0.0),
                locked: req.locked.unwrap_or(false),
            };
            let item = create_water_circularity_inner(state, &create_req)?;
            let summary = format!(
                "Created water & circularity #{} '{}' (water -{:.1}%, C&D {:.1}%, {}).",
                item.id,
                item.name,
                item.potable_water_reduction_pct,
                item.cd_diversion_pct,
                if item.code_compliant { "COMPLIANT" } else { "NON-COMPLIANT" }
            );
            Ok((json!({ "water_circularity": item }), summary))
        }
        "delete" => {
            ensure_editor(role)?;
            let id = req.circularity_id.ok_or_else(|| (StatusCode::BAD_REQUEST, "circularity_id is required for delete".to_string()))?;
            let removed = delete_water_circularity_inner(state, id)?;
            let summary = format!("Deleted water & circularity record #{} '{}'.", removed.id, removed.name);
            Ok((json!({ "deleted": removed }), summary))
        }
        other => Err((StatusCode::BAD_REQUEST, format!("Unknown water & circularity action '{other}' (expected list|create|delete)"))),
    }
}
