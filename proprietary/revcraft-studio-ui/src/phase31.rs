//! Phase 31 — Revit Phased Renovation & Phase Filter Engine, Material Library & Fill Patterns,
//! Model Warnings & Resolution Tracker, and Structural Member Code Check (ACI 318-19 / Eurocode 2).

use std::collections::{BTreeMap, BTreeSet};

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use revcraft_cloud_workshare::Role;
use revcraft_engineering::bim::structural_code::{
    DesignCode, StructuralCodeReport, check_model_structural_codes, structural_report_to_markdown,
};
use revcraft_engineering::bridge::rvt_writer_to_bim_model;
use revcraft_rvt_writer::RvtWriter;
use serde::{Deserialize, Serialize};

use crate::phase5::StudioCatalog;
use crate::{StudioCommand, StudioState, ensure_workset_not_locked_by_other, ft_to_m, require_studio_role, workset_for_category};

const MAX_PHASE_FILTERS: usize = 64;
const MAX_MATERIALS: usize = 256;
const MAX_FILL_PATTERNS: usize = 128;
const MAX_WARNING_RESOLUTIONS: usize = 1024;
const OVERLAP_CENTROID_TOL_M: f64 = 0.05;
const OVERLAP_DIM_TOL_M: f64 = 0.05;
const MIN_ELEMENT_DIM_M: f64 = 0.01;
const LINK_DRIFT_TOL_M: f64 = 0.005;

fn check_clean_label(field: &str, raw: &str, max_len: usize) -> Result<String, (StatusCode, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > max_len {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must be 1..={max_len} chars")));
    }
    if trimmed.chars().any(|c| c.is_control()) {
        return Err((StatusCode::BAD_REQUEST, format!("{field} contains control characters")));
    }
    Ok(trimmed.to_string())
}

fn check_optional_printable(field: &str, raw: &str, max_len: usize) -> Result<String, (StatusCode, String)> {
    let trimmed = raw.trim();
    if trimmed.len() > max_len {
        return Err((StatusCode::BAD_REQUEST, format!("{field} exceeds {max_len} chars")));
    }
    if trimmed.chars().any(|c| c.is_control()) {
        return Err((StatusCode::BAD_REQUEST, format!("{field} contains control characters")));
    }
    Ok(trimmed.to_string())
}

fn check_hex_color(field: &str, raw: &str) -> Result<String, (StatusCode, String)> {
    let t = raw.trim();
    let bytes = t.as_bytes();
    if bytes.len() != 7 || bytes[0] != b'#' || !bytes[1..].iter().all(|b| b.is_ascii_hexdigit()) {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must be #RRGGBB hex")));
    }
    Ok(t.to_ascii_uppercase())
}

fn normalize_phase_display(field: &str, raw: Option<&str>) -> Result<String, (StatusCode, String)> {
    let v = raw.unwrap_or("by_category").trim().to_ascii_lowercase();
    match v.as_str() {
        "by_category" | "overridden" | "not_displayed" => Ok(v),
        _ => Err((StatusCode::BAD_REQUEST, format!("{field} must be 'by_category', 'overridden', or 'not_displayed'"))),
    }
}

fn parse_known_phase_rank(field: &str, name: &str) -> Result<i32, (StatusCode, String)> {
    match name.trim().to_ascii_lowercase().as_str() {
        "existing" => Ok(0),
        "demolition" => Ok(1),
        "new construction" | "new" => Ok(2),
        "future" | "phase 2" => Ok(3),
        other => Err((
            StatusCode::BAD_REQUEST,
            format!("{field} '{other}' is not a recognized project phase (expected Existing, Demolition, New Construction, or Future)"),
        )),
    }
}

fn phase_rank_known(name: &str) -> i32 {
    parse_known_phase_rank("phase", name).unwrap_or(2)
}

// =========================================================================
// 1. Revit Phased Renovation & Phase Filter Engine
// =========================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhaseFilterSpec {
    pub id: u32,
    pub name: String,
    pub new_display: String,
    pub existing_display: String,
    pub demolished_display: String,
    pub temporary_display: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ElementPhaseAssignment {
    pub element_id: u32,
    pub phase_created: String,
    pub phase_demolished: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreatePhaseFilterRequest {
    pub kind: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub new_display: Option<String>,
    #[serde(default)]
    pub existing_display: Option<String>,
    #[serde(default)]
    pub demolished_display: Option<String>,
    #[serde(default)]
    pub temporary_display: Option<String>,
    #[serde(default)]
    pub element_id: Option<u32>,
    #[serde(default)]
    pub phase_created: Option<String>,
    #[serde(default)]
    pub phase_demolished: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ElementPhaseStatusRow {
    pub element_id: u32,
    pub phase_created: String,
    pub phase_demolished: Option<String>,
    pub phase_status: String,
    pub visibility: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioPhaseFilterSummary {
    pub active_phase: String,
    pub active_filter_name: String,
    pub filters: Vec<PhaseFilterSpec>,
    pub total_filters: usize,
    pub new_count: usize,
    pub existing_count: usize,
    pub demolished_count: usize,
    pub temporary_count: usize,
    pub hidden_count: usize,
    pub overridden_count: usize,
    pub elements: Vec<ElementPhaseStatusRow>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioPhaseFilterMutationResponse {
    pub created_id: u32,
    pub message: String,
    pub summary: StudioPhaseFilterSummary,
    pub undo_depth: usize,
}

fn classify_element_phase_status(created: &str, demolished: Option<&str>, active_phase: &str) -> &'static str {
    let active_r = phase_rank_known(active_phase);
    let created_r = phase_rank_known(created);
    let demo_r = demolished.map(phase_rank_known);
    match demo_r {
        Some(dr) if created_r == active_r && dr == active_r => "temporary",
        Some(dr) if dr == active_r && created_r < active_r => "demolished",
        Some(dr) if dr < active_r => "previously_demolished",
        _ if created_r == active_r => "new",
        _ if created_r < active_r => "existing",
        _ => "future",
    }
}

pub(crate) fn build_phase_filter_summary(
    w: &RvtWriter,
    cat: &StudioCatalog,
    active_phase: Option<&str>,
    filter_name: Option<&str>,
) -> StudioPhaseFilterSummary {
    let phase = active_phase.unwrap_or("New Construction").trim();
    let phase = if phase.is_empty() { "New Construction" } else { phase };

    let filters: Vec<PhaseFilterSpec> = cat.phase_filters.values().cloned().collect();
    let active_filter = filter_name.and_then(|n| filters.iter().find(|f| f.name.eq_ignore_ascii_case(n.trim()))).or_else(|| filters.last());

    let (active_filter_name, new_d, ex_d, dem_d, tmp_d) = if let Some(f) = active_filter {
        (f.name.clone(), f.new_display.as_str(), f.existing_display.as_str(), f.demolished_display.as_str(), f.temporary_display.as_str())
    } else {
        ("Show All (Default)".to_string(), "by_category", "by_category", "overridden", "overridden")
    };

    let mut new_count = 0usize;
    let mut existing_count = 0usize;
    let mut demolished_count = 0usize;
    let mut temporary_count = 0usize;
    let mut hidden_count = 0usize;
    let mut overridden_count = 0usize;
    let mut elements = Vec::with_capacity(w.elements.len());

    for el in &w.elements {
        let (created, demolished) = if let Some(a) = cat.element_phases.get(&el.id) {
            (a.phase_created.clone(), a.phase_demolished.clone())
        } else {
            ("New Construction".to_string(), None)
        };
        let status = classify_element_phase_status(&created, demolished.as_deref(), phase);
        let visibility = match status {
            "new" => {
                new_count += 1;
                new_d
            }
            "existing" => {
                existing_count += 1;
                ex_d
            }
            "demolished" => {
                demolished_count += 1;
                dem_d
            }
            "temporary" => {
                temporary_count += 1;
                tmp_d
            }
            _ => "not_displayed",
        };
        if visibility == "not_displayed" {
            hidden_count += 1;
        } else if visibility == "overridden" {
            overridden_count += 1;
        }
        elements.push(ElementPhaseStatusRow {
            element_id: el.id,
            phase_created: created,
            phase_demolished: demolished,
            phase_status: status.to_string(),
            visibility: visibility.to_string(),
        });
    }

    StudioPhaseFilterSummary {
        active_phase: phase.to_string(),
        active_filter_name,
        total_filters: filters.len(),
        filters,
        new_count,
        existing_count,
        demolished_count,
        temporary_count,
        hidden_count,
        overridden_count,
        elements,
    }
}

pub(crate) fn get_studio_phase_filters_inner(
    state: &StudioState,
    active_phase: Option<&str>,
    filter_name: Option<&str>,
) -> Result<StudioPhaseFilterSummary, (StatusCode, String)> {
    if let Some(p) = active_phase
        && !p.trim().is_empty()
    {
        parse_known_phase_rank("active_phase", p)?;
    }
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    Ok(build_phase_filter_summary(&w, &cat, active_phase, filter_name))
}

pub(crate) fn create_studio_phase_filter_inner(
    state: &StudioState,
    actor: &str,
    req: CreatePhaseFilterRequest,
) -> Result<StudioPhaseFilterMutationResponse, (StatusCode, String)> {
    let kind = req.kind.trim().to_ascii_lowercase();
    if kind != "filter" && kind != "assign" {
        return Err((StatusCode::BAD_REQUEST, "kind must be 'filter' or 'assign'".to_string()));
    }

    let target_workset: &'static str = if kind == "assign" {
        let element_id = req.element_id.ok_or_else(|| (StatusCode::BAD_REQUEST, "element_id is required for kind='assign'".to_string()))?;
        let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
        let el = w
            .elements
            .iter()
            .find(|e| e.id == element_id)
            .ok_or_else(|| (StatusCode::BAD_REQUEST, format!("element_id {element_id} does not exist")))?;
        workset_for_category(el.category)
    } else {
        "Architecture"
    };

    ensure_workset_not_locked_by_other(state, actor, target_workset)?;

    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut history = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let (created_id, message) = match kind.as_str() {
        "filter" => {
            let name_raw =
                req.name.as_deref().ok_or_else(|| (StatusCode::BAD_REQUEST, "name is required for kind='filter'".to_string()))?;
            let name = check_clean_label("name", name_raw, 128)?;
            if cat.phase_filters.len() >= MAX_PHASE_FILTERS {
                return Err((StatusCode::BAD_REQUEST, format!("phase filter limit ({MAX_PHASE_FILTERS}) reached")));
            }
            if cat.phase_filters.values().any(|f| f.name.eq_ignore_ascii_case(&name)) {
                return Err((StatusCode::CONFLICT, format!("phase filter '{name}' already exists")));
            }
            let new_display = normalize_phase_display("new_display", req.new_display.as_deref())?;
            let existing_display = normalize_phase_display("existing_display", req.existing_display.as_deref())?;
            let demolished_display = normalize_phase_display("demolished_display", req.demolished_display.as_deref())?;
            let temporary_display = normalize_phase_display("temporary_display", req.temporary_display.as_deref())?;

            let id = cat.phase_filters.keys().next_back().map_or(1, |k| k.saturating_add(1));
            let spec = PhaseFilterSpec { id, name: name.clone(), new_display, existing_display, demolished_display, temporary_display };
            cat.phase_filters.insert(id, spec.clone());
            history.push_undo(StudioCommand::PhaseFilterCreated { spec });
            (id, format!("Created phase filter '{name}'"))
        }
        "assign" => {
            let element_id =
                req.element_id.ok_or_else(|| (StatusCode::BAD_REQUEST, "element_id is required for kind='assign'".to_string()))?;
            if !w.elements.iter().any(|e| e.id == element_id) {
                return Err((StatusCode::BAD_REQUEST, format!("element_id {element_id} does not exist")));
            }
            let created_raw =
                req.phase_created.as_deref().ok_or_else(|| (StatusCode::BAD_REQUEST, "phase_created is required".to_string()))?;
            let phase_created = check_clean_label("phase_created", created_raw, 64)?;
            let created_rank = parse_known_phase_rank("phase_created", &phase_created)?;
            let phase_demolished = match req.phase_demolished.as_deref() {
                Some(raw) if !raw.trim().is_empty() => {
                    let dem = check_clean_label("phase_demolished", raw, 64)?;
                    let dem_rank = parse_known_phase_rank("phase_demolished", &dem)?;
                    if dem_rank < created_rank {
                        return Err((
                            StatusCode::BAD_REQUEST,
                            format!("phase_demolished '{dem}' cannot precede phase_created '{phase_created}'"),
                        ));
                    }
                    Some(dem)
                }
                _ => None,
            };
            let after = ElementPhaseAssignment { element_id, phase_created, phase_demolished };
            let before = cat.element_phases.insert(element_id, after.clone());
            history.push_undo(StudioCommand::ElementPhaseAssigned { element_id, workset: target_workset, before, after });
            (element_id, format!("Assigned phasing to element #{element_id}"))
        }
        _ => unreachable!(),
    };

    let summary = build_phase_filter_summary(&w, &cat, None, None);
    let undo_depth = history.undo_stack.len();
    Ok(StudioPhaseFilterMutationResponse { created_id, message, summary, undo_depth })
}

pub(crate) async fn get_studio_phase_filters(State(state): State<StudioState>, headers: HeaderMap) -> Response {
    if let Err((st, msg)) = require_studio_role(&state, &headers, Role::Viewer) {
        return (st, msg).into_response();
    }
    match get_studio_phase_filters_inner(&state, None, None) {
        Ok(summary) => (StatusCode::OK, Json(summary)).into_response(),
        Err((st, msg)) => (st, msg).into_response(),
    }
}

pub(crate) async fn create_studio_phase_filter(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreatePhaseFilterRequest>,
) -> Response {
    let principal = match require_studio_role(&state, &headers, Role::Editor) {
        Ok(p) => p,
        Err((st, msg)) => return (st, msg).into_response(),
    };
    match create_studio_phase_filter_inner(&state, &principal.user, req) {
        Ok(resp) => (StatusCode::CREATED, Json(resp)).into_response(),
        Err((st, msg)) => (st, msg).into_response(),
    }
}

// =========================================================================
// 2. Material Library & Custom Fill/Hatch Pattern Manager
// =========================================================================

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FillPatternSpec {
    pub id: u32,
    pub name: String,
    pub target: String,
    pub angle_deg: f64,
    pub line_spacing_mm: f64,
    pub crosshatch_angle_deg: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MaterialSpec {
    pub id: u32,
    pub name: String,
    pub material_class: String,
    pub thermal_conductivity_w_mk: f64,
    pub density_kg_m3: f64,
    pub specific_heat_j_kgk: f64,
    pub youngs_modulus_gpa: f64,
    pub embodied_carbon_kgco2e_per_kg: f64,
    pub appearance_hex: String,
    pub surface_pattern_id: Option<u32>,
    pub cut_pattern_id: Option<u32>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateMaterialRequest {
    pub kind: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub target: Option<String>,
    #[serde(default)]
    pub angle_deg: Option<f64>,
    #[serde(default)]
    pub line_spacing_mm: Option<f64>,
    #[serde(default)]
    pub crosshatch_angle_deg: Option<f64>,
    #[serde(default)]
    pub material_class: Option<String>,
    #[serde(default)]
    pub thermal_conductivity_w_mk: Option<f64>,
    #[serde(default)]
    pub density_kg_m3: Option<f64>,
    #[serde(default)]
    pub specific_heat_j_kgk: Option<f64>,
    #[serde(default)]
    pub youngs_modulus_gpa: Option<f64>,
    #[serde(default)]
    pub embodied_carbon_kgco2e_per_kg: Option<f64>,
    #[serde(default)]
    pub appearance_hex: Option<String>,
    #[serde(default)]
    pub surface_pattern_id: Option<u32>,
    #[serde(default)]
    pub cut_pattern_id: Option<u32>,
    #[serde(default)]
    pub element_id: Option<u32>,
    #[serde(default)]
    pub material_id: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioMaterialsSummary {
    pub materials: Vec<MaterialSpec>,
    pub fill_patterns: Vec<FillPatternSpec>,
    pub assignments: BTreeMap<u32, u32>,
    pub total_materials: usize,
    pub total_fill_patterns: usize,
    pub assigned_element_count: usize,
    pub volume_basis: String,
    pub gross_bbox_mass_kg_est: f64,
    pub gross_bbox_embodied_carbon_kgco2e_est: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioMaterialMutationResponse {
    pub created_id: u32,
    pub message: String,
    pub summary: StudioMaterialsSummary,
    pub undo_depth: usize,
}

fn default_active_material_profile(
    cat: revcraft_rvt_writer::CategoryId,
) -> (&'static str, &'static str, f64, f64, f64, f64, f64, &'static str) {
    use revcraft_rvt_writer::CategoryId;
    // (name, material_class, thermal_conductivity_w_mk, density_kg_m3, specific_heat_j_kgk, youngs_modulus_gpa, embodied_carbon_kgco2e_per_kg, appearance_hex)
    match cat {
        CategoryId::Wall => ("Concrete & Gypsum Assembly", "concrete", 1.65, 2400.0, 880.0, 30.0, 0.14, "#A8A8A8"),
        CategoryId::Floor | CategoryId::StructuralFoundation => {
            ("Cast-in-Place Concrete", "concrete", 1.65, 2400.0, 880.0, 30.0, 0.14, "#9E9E9E")
        }
        CategoryId::Roof => ("Insulated Roof Deck", "concrete", 0.25, 1200.0, 920.0, 12.0, 0.18, "#6D6D6D"),
        CategoryId::Door => ("Solid Core Timber", "timber", 0.14, 550.0, 1600.0, 11.0, 0.45, "#8D6E63"),
        CategoryId::Window | CategoryId::CurtainPanel => ("Architectural Glass", "glass", 1.00, 2500.0, 840.0, 70.0, 1.44, "#81D4FA"),
        CategoryId::StructuralColumn | CategoryId::Beam | CategoryId::Rebar => {
            ("Structural Steel", "metal", 50.0, 7850.0, 490.0, 200.0, 1.55, "#607D8B")
        }
        CategoryId::CurtainWallMullion => ("Anodized Aluminum", "metal", 160.0, 2700.0, 900.0, 69.0, 6.67, "#B0BEC5"),
        CategoryId::Duct => ("Galvanized Steel", "metal", 52.0, 7850.0, 480.0, 200.0, 2.03, "#90A4AE"),
        CategoryId::Pipe => ("Copper Pipe", "metal", 385.0, 8960.0, 385.0, 110.0, 2.71, "#B87333"),
        CategoryId::Stair | CategoryId::Railing => ("Architectural Steel", "metal", 50.0, 7850.0, 490.0, 200.0, 1.55, "#546E7A"),
        _ => ("General Assembly", "other", 1.20, 2400.0, 880.0, 20.0, 0.14, "#BDBDBD"),
    }
}

pub(crate) fn build_materials_summary(w: &RvtWriter, cat: &StudioCatalog) -> StudioMaterialsSummary {
    let mut gross_bbox_mass_kg_est = 0.0_f64;
    let mut gross_bbox_embodied_carbon_kgco2e_est = 0.0_f64;
    let fill_patterns: Vec<FillPatternSpec> = cat.fill_patterns.values().cloned().collect();

    if cat.materials.is_empty() && cat.element_materials.is_empty() {
        let mut mat_idx_by_key: BTreeMap<String, usize> = BTreeMap::new();
        let mut materials: Vec<MaterialSpec> = Vec::new();
        let mut assignments: BTreeMap<u32, u32> = BTreeMap::new();

        let mut physical_elements: Vec<&revcraft_rvt_writer::ElementSpec> = w
            .elements
            .iter()
            .filter(|e| e.placed && e.category != revcraft_rvt_writer::CategoryId::Room && crate::is_3d_model_category(e.category))
            .collect();
        physical_elements.sort_by_key(|e| e.id);

        for el in physical_elements {
            let (def_name, mat_class, k_w_mk, density, specific_heat, youngs, carbon_per_kg, hex) =
                default_active_material_profile(el.category);
            let mat_name = cat
                .schedule_extra_meta
                .get(&el.id)
                .and_then(|m| m.material_override.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(def_name);
            let key = mat_name.to_ascii_lowercase();
            let mat_idx = if let Some(&existing_idx) = mat_idx_by_key.get(&key) {
                existing_idx
            } else {
                let idx = materials.len();
                let next_id = u32::try_from(idx.saturating_add(1)).unwrap_or(u32::MAX);
                mat_idx_by_key.insert(key, idx);
                materials.push(MaterialSpec {
                    id: next_id,
                    name: mat_name.to_string(),
                    material_class: mat_class.to_string(),
                    thermal_conductivity_w_mk: k_w_mk,
                    density_kg_m3: density,
                    specific_heat_j_kgk: specific_heat,
                    youngs_modulus_gpa: youngs,
                    embodied_carbon_kgco2e_per_kg: carbon_per_kg,
                    appearance_hex: hex.to_string(),
                    surface_pattern_id: None,
                    cut_pattern_id: None,
                });
                idx
            };
            let mat_spec = &materials[mat_idx];
            assignments.insert(el.id, mat_spec.id);

            let dx = (ft_to_m(el.bbox.max[0]) - ft_to_m(el.bbox.min[0])).abs();
            let dy = (ft_to_m(el.bbox.max[1]) - ft_to_m(el.bbox.min[1])).abs();
            let dz = (ft_to_m(el.bbox.max[2]) - ft_to_m(el.bbox.min[2])).abs();
            let vol_m3 = dx * dy * dz;
            if vol_m3.is_finite() && vol_m3 > 0.0 {
                let mass_kg = vol_m3 * mat_spec.density_kg_m3;
                if mass_kg.is_finite() && (gross_bbox_mass_kg_est + mass_kg).is_finite() {
                    gross_bbox_mass_kg_est += mass_kg;
                }
                let embodied = mass_kg * mat_spec.embodied_carbon_kgco2e_per_kg;
                if embodied.is_finite() && (gross_bbox_embodied_carbon_kgco2e_est + embodied).is_finite() {
                    gross_bbox_embodied_carbon_kgco2e_est += embodied;
                }
            }
        }

        return StudioMaterialsSummary {
            total_materials: materials.len(),
            total_fill_patterns: fill_patterns.len(),
            assigned_element_count: assignments.len(),
            materials,
            fill_patterns,
            assignments,
            volume_basis: "gross_aabb_estimate".to_string(),
            gross_bbox_mass_kg_est,
            gross_bbox_embodied_carbon_kgco2e_est,
        };
    }

    for (&el_id, &mat_id) in &cat.element_materials {
        let Some(mat) = cat.materials.get(&mat_id) else {
            continue;
        };
        let Some(el) = w.elements.iter().find(|e| e.id == el_id) else {
            continue;
        };
        let dx = (ft_to_m(el.bbox.max[0]) - ft_to_m(el.bbox.min[0])).abs();
        let dy = (ft_to_m(el.bbox.max[1]) - ft_to_m(el.bbox.min[1])).abs();
        let dz = (ft_to_m(el.bbox.max[2]) - ft_to_m(el.bbox.min[2])).abs();
        let vol_m3 = dx * dy * dz;
        if vol_m3.is_finite() && vol_m3 > 0.0 && mat.density_kg_m3.is_finite() && mat.density_kg_m3 > 0.0 {
            let mass_kg = vol_m3 * mat.density_kg_m3;
            if mass_kg.is_finite() && (gross_bbox_mass_kg_est + mass_kg).is_finite() {
                gross_bbox_mass_kg_est += mass_kg;
                let embodied = mass_kg * mat.embodied_carbon_kgco2e_per_kg;
                if embodied.is_finite() && (gross_bbox_embodied_carbon_kgco2e_est + embodied).is_finite() {
                    gross_bbox_embodied_carbon_kgco2e_est += embodied;
                }
            }
        }
    }

    let materials: Vec<MaterialSpec> = cat.materials.values().cloned().collect();
    StudioMaterialsSummary {
        total_materials: materials.len(),
        total_fill_patterns: fill_patterns.len(),
        assigned_element_count: cat.element_materials.len(),
        materials,
        fill_patterns,
        assignments: cat.element_materials.clone(),
        volume_basis: "gross_aabb_estimate".to_string(),
        gross_bbox_mass_kg_est,
        gross_bbox_embodied_carbon_kgco2e_est,
    }
}

pub(crate) fn get_studio_materials_inner(state: &StudioState) -> Result<StudioMaterialsSummary, (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    Ok(build_materials_summary(&w, &cat))
}

pub(crate) fn create_studio_material_inner(
    state: &StudioState,
    actor: &str,
    req: CreateMaterialRequest,
) -> Result<StudioMaterialMutationResponse, (StatusCode, String)> {
    let kind = req.kind.trim().to_ascii_lowercase();
    if !matches!(kind.as_str(), "material" | "fill_pattern" | "assign") {
        return Err((StatusCode::BAD_REQUEST, "kind must be 'material', 'fill_pattern', or 'assign'".to_string()));
    }

    let target_workset: &'static str = if kind == "assign" {
        let element_id = req.element_id.ok_or_else(|| (StatusCode::BAD_REQUEST, "element_id is required for assign".to_string()))?;
        let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
        let el = w
            .elements
            .iter()
            .find(|e| e.id == element_id)
            .ok_or_else(|| (StatusCode::BAD_REQUEST, format!("element_id {element_id} does not exist")))?;
        workset_for_category(el.category)
    } else {
        "Architecture"
    };

    ensure_workset_not_locked_by_other(state, actor, target_workset)?;

    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut history = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let (created_id, message) = match kind.as_str() {
        "fill_pattern" => {
            let name_raw = req.name.as_deref().ok_or_else(|| (StatusCode::BAD_REQUEST, "name is required for fill_pattern".to_string()))?;
            let name = check_clean_label("name", name_raw, 128)?;
            if cat.fill_patterns.len() >= MAX_FILL_PATTERNS {
                return Err((StatusCode::BAD_REQUEST, format!("fill pattern limit ({MAX_FILL_PATTERNS}) reached")));
            }
            if cat.fill_patterns.values().any(|p| p.name.eq_ignore_ascii_case(&name)) {
                return Err((StatusCode::CONFLICT, format!("fill pattern '{name}' already exists")));
            }
            let target = req.target.as_deref().unwrap_or("drafting").trim().to_ascii_lowercase();
            if target != "drafting" && target != "model" {
                return Err((StatusCode::BAD_REQUEST, "target must be 'drafting' or 'model'".to_string()));
            }
            let angle_deg = req.angle_deg.unwrap_or(45.0);
            if !angle_deg.is_finite() || !(-360.0..=360.0).contains(&angle_deg) {
                return Err((StatusCode::BAD_REQUEST, "angle_deg must be finite within [-360, 360]".to_string()));
            }
            let line_spacing_mm = req.line_spacing_mm.unwrap_or(3.0);
            if !line_spacing_mm.is_finite() || !(0.1..=5000.0).contains(&line_spacing_mm) {
                return Err((StatusCode::BAD_REQUEST, "line_spacing_mm must be in [0.1, 5000]".to_string()));
            }
            if let Some(ca) = req.crosshatch_angle_deg
                && (!ca.is_finite() || !(-360.0..=360.0).contains(&ca))
            {
                return Err((StatusCode::BAD_REQUEST, "crosshatch_angle_deg must be finite within [-360, 360]".to_string()));
            }
            let id = cat.fill_patterns.keys().next_back().map_or(1, |k| k.saturating_add(1));
            let spec = FillPatternSpec {
                id,
                name: name.clone(),
                target,
                angle_deg,
                line_spacing_mm,
                crosshatch_angle_deg: req.crosshatch_angle_deg,
            };
            cat.fill_patterns.insert(id, spec.clone());
            history.push_undo(StudioCommand::FillPatternCreated { spec });
            (id, format!("Created fill pattern '{name}'"))
        }
        "material" => {
            let name_raw = req.name.as_deref().ok_or_else(|| (StatusCode::BAD_REQUEST, "name is required for material".to_string()))?;
            let name = check_clean_label("name", name_raw, 128)?;
            if cat.materials.len() >= MAX_MATERIALS {
                return Err((StatusCode::BAD_REQUEST, format!("material limit ({MAX_MATERIALS}) reached")));
            }
            if cat.materials.values().any(|m| m.name.eq_ignore_ascii_case(&name)) {
                return Err((StatusCode::CONFLICT, format!("material '{name}' already exists")));
            }
            let material_class = req.material_class.as_deref().unwrap_or("generic").trim().to_ascii_lowercase();
            if !matches!(
                material_class.as_str(),
                "concrete" | "steel" | "wood" | "masonry" | "glass" | "insulation" | "gypsum" | "metal" | "generic"
            ) {
                return Err((StatusCode::BAD_REQUEST, format!("unsupported material_class '{material_class}'")));
            }
            let k = req.thermal_conductivity_w_mk.unwrap_or(1.0);
            let rho = req.density_kg_m3.unwrap_or(2000.0);
            let cp = req.specific_heat_j_kgk.unwrap_or(900.0);
            let e_gpa = req.youngs_modulus_gpa.unwrap_or(30.0);
            let carbon = req.embodied_carbon_kgco2e_per_kg.unwrap_or(0.15);
            if !k.is_finite() || !(0.005..=500.0).contains(&k) {
                return Err((StatusCode::BAD_REQUEST, "thermal_conductivity_w_mk must be in [0.005, 500]".to_string()));
            }
            if !rho.is_finite() || !(1.0..=25_000.0).contains(&rho) {
                return Err((StatusCode::BAD_REQUEST, "density_kg_m3 must be in [1, 25000]".to_string()));
            }
            if !cp.is_finite() || !(50.0..=10_000.0).contains(&cp) {
                return Err((StatusCode::BAD_REQUEST, "specific_heat_j_kgk must be in [50, 10000]".to_string()));
            }
            if !e_gpa.is_finite() || !(0.001..=1000.0).contains(&e_gpa) {
                return Err((StatusCode::BAD_REQUEST, "youngs_modulus_gpa must be in [0.001, 1000]".to_string()));
            }
            if !carbon.is_finite() || !(-5.0..=100.0).contains(&carbon) {
                return Err((StatusCode::BAD_REQUEST, "embodied_carbon_kgco2e_per_kg must be in [-5, 100]".to_string()));
            }
            let appearance_hex = match req.appearance_hex.as_deref() {
                Some(h) => check_hex_color("appearance_hex", h)?,
                None => "#CCCCCC".to_string(),
            };
            if let Some(pid) = req.surface_pattern_id
                && !cat.fill_patterns.contains_key(&pid)
            {
                return Err((StatusCode::BAD_REQUEST, format!("surface_pattern_id {pid} does not exist")));
            }
            if let Some(pid) = req.cut_pattern_id
                && !cat.fill_patterns.contains_key(&pid)
            {
                return Err((StatusCode::BAD_REQUEST, format!("cut_pattern_id {pid} does not exist")));
            }
            let id = cat.materials.keys().next_back().map_or(1, |k| k.saturating_add(1));
            let spec = MaterialSpec {
                id,
                name: name.clone(),
                material_class,
                thermal_conductivity_w_mk: k,
                density_kg_m3: rho,
                specific_heat_j_kgk: cp,
                youngs_modulus_gpa: e_gpa,
                embodied_carbon_kgco2e_per_kg: carbon,
                appearance_hex,
                surface_pattern_id: req.surface_pattern_id,
                cut_pattern_id: req.cut_pattern_id,
            };
            cat.materials.insert(id, spec.clone());
            history.push_undo(StudioCommand::MaterialCreated { spec });
            (id, format!("Created material '{name}'"))
        }
        "assign" => {
            let element_id = req.element_id.ok_or_else(|| (StatusCode::BAD_REQUEST, "element_id is required for assign".to_string()))?;
            let material_id = req.material_id.ok_or_else(|| (StatusCode::BAD_REQUEST, "material_id is required for assign".to_string()))?;
            if !w.elements.iter().any(|e| e.id == element_id) {
                return Err((StatusCode::BAD_REQUEST, format!("element_id {element_id} does not exist")));
            }
            if !cat.materials.contains_key(&material_id) {
                return Err((StatusCode::BAD_REQUEST, format!("material_id {material_id} does not exist")));
            }
            let previous = cat.element_materials.insert(element_id, material_id);
            history.push_undo(StudioCommand::ElementMaterialAssigned {
                element_id,
                workset: target_workset,
                previous,
                new_material_id: material_id,
            });
            (element_id, format!("Assigned material #{material_id} to element #{element_id}"))
        }
        _ => unreachable!(),
    };

    let summary = build_materials_summary(&w, &cat);
    let undo_depth = history.undo_stack.len();
    Ok(StudioMaterialMutationResponse { created_id, message, summary, undo_depth })
}

pub(crate) async fn get_studio_materials(State(state): State<StudioState>, headers: HeaderMap) -> Response {
    if let Err((st, msg)) = require_studio_role(&state, &headers, Role::Viewer) {
        return (st, msg).into_response();
    }
    match get_studio_materials_inner(&state) {
        Ok(summary) => (StatusCode::OK, Json(summary)).into_response(),
        Err((st, msg)) => (st, msg).into_response(),
    }
}

pub(crate) async fn create_studio_material(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateMaterialRequest>,
) -> Response {
    let principal = match require_studio_role(&state, &headers, Role::Editor) {
        Ok(p) => p,
        Err((st, msg)) => return (st, msg).into_response(),
    };
    match create_studio_material_inner(&state, &principal.user, req) {
        Ok(resp) => (StatusCode::CREATED, Json(resp)).into_response(),
        Err((st, msg)) => (st, msg).into_response(),
    }
}

// =========================================================================
// 3. Model Warnings & Resolution Tracker
// =========================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WarningResolutionSpec {
    pub warning_key: String,
    pub status: String,
    pub resolution_note: String,
    pub updated_by: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateModelWarningRequest {
    pub warning_key: String,
    pub status: String,
    #[serde(default)]
    pub resolution_note: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioModelWarningRow {
    pub warning_key: String,
    pub code: String,
    pub severity: String,
    pub element_ids: Vec<u32>,
    pub message: String,
    pub status: String,
    pub resolution_note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioModelWarningsSummary {
    pub warnings: Vec<StudioModelWarningRow>,
    pub total_warnings: usize,
    pub unresolved_count: usize,
    pub acknowledged_count: usize,
    pub resolved_count: usize,
    pub critical_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioModelWarningMutationResponse {
    pub warning_key: String,
    pub summary: StudioModelWarningsSummary,
    pub undo_depth: usize,
}

fn build_model_warnings_summary(w: &RvtWriter, cat: &StudioCatalog) -> StudioModelWarningsSummary {
    let mut raw: Vec<(String, String, String, Vec<u32>, String)> = Vec::new();

    // (a) Degenerate geometry + category-partitioned 3D spatial grid bucketing for duplicate overlapping elements (O(N) avg)
    #[derive(Clone, Copy)]
    struct ElemGeom {
        center: [f64; 3],
        dims: [f64; 3],
        cell: (i64, i64, i64),
    }
    const CELL_M: f64 = 0.10;
    let mut geom_cache: Vec<ElemGeom> = Vec::with_capacity(w.elements.len());
    let mut spatial_buckets: BTreeMap<(String, i64, i64, i64), Vec<usize>> = BTreeMap::new();

    for (idx, a) in w.elements.iter().enumerate() {
        let ac = [
            0.5 * (ft_to_m(a.bbox.min[0]) + ft_to_m(a.bbox.max[0])),
            0.5 * (ft_to_m(a.bbox.min[1]) + ft_to_m(a.bbox.max[1])),
            0.5 * (ft_to_m(a.bbox.min[2]) + ft_to_m(a.bbox.max[2])),
        ];
        let ad = [
            (ft_to_m(a.bbox.max[0]) - ft_to_m(a.bbox.min[0])).abs(),
            (ft_to_m(a.bbox.max[1]) - ft_to_m(a.bbox.min[1])).abs(),
            (ft_to_m(a.bbox.max[2]) - ft_to_m(a.bbox.min[2])).abs(),
        ];
        if ad[0] < MIN_ELEMENT_DIM_M || ad[1] < MIN_ELEMENT_DIM_M || ad[2] < MIN_ELEMENT_DIM_M {
            raw.push((
                format!("thin-elem-{}", a.id),
                "unconnected_zero_thickness_element".to_string(),
                "warning".to_string(),
                vec![a.id],
                format!("Element #{} ({:?}) has a degenerate dimension < {:.3} m", a.id, a.category, MIN_ELEMENT_DIM_M),
            ));
        }
        let cell = ((ac[0] / CELL_M).floor() as i64, (ac[1] / CELL_M).floor() as i64, (ac[2] / CELL_M).floor() as i64);
        geom_cache.push(ElemGeom { center: ac, dims: ad, cell });
        spatial_buckets.entry((format!("{:?}", a.category), cell.0, cell.1, cell.2)).or_default().push(idx);
    }

    for (i, a) in w.elements.iter().enumerate() {
        let ElemGeom { center: ac, dims: ad, cell: (cx, cy, cz) } = geom_cache[i];
        let cat_key = format!("{:?}", a.category);
        for dx in -1..=1 {
            for dy in -1..=1 {
                for dz in -1..=1 {
                    let Some(bucket) = spatial_buckets.get(&(cat_key.clone(), cx + dx, cy + dy, cz + dz)) else {
                        continue;
                    };
                    for &j in bucket {
                        if j <= i {
                            continue;
                        }
                        let b = &w.elements[j];
                        let ElemGeom { center: bc, dims: bd, .. } = geom_cache[j];
                        let dist = ((ac[0] - bc[0]).powi(2) + (ac[1] - bc[1]).powi(2) + (ac[2] - bc[2]).powi(2)).sqrt();
                        let dim_delta = (ad[0] - bd[0]).abs().max((ad[1] - bd[1]).abs()).max((ad[2] - bd[2]).abs());
                        if dist <= OVERLAP_CENTROID_TOL_M && dim_delta <= OVERLAP_DIM_TOL_M {
                            let (lo, hi) = if a.id <= b.id { (a.id, b.id) } else { (b.id, a.id) };
                            raw.push((
                                format!("dup-overlap-{lo}-{hi}"),
                                "duplicate_overlapping_elements".to_string(),
                                "critical".to_string(),
                                vec![lo, hi],
                                format!("Identical/overlapping {:?} instances #{lo} and #{hi} at same location", a.category),
                            ));
                        }
                    }
                }
            }
        }
    }

    // (b) Identical Mark collisions in element_meta
    let mut marks: BTreeMap<String, Vec<u32>> = BTreeMap::new();
    for (&el_id, meta) in &cat.element_meta {
        let m = meta.mark.trim();
        if !m.is_empty() {
            marks.entry(m.to_ascii_uppercase()).or_default().push(el_id);
        }
    }
    for (mark, ids) in marks {
        if ids.len() > 1 {
            raw.push((
                format!("dup-mark-{mark}"),
                "identical_mark_collision".to_string(),
                "warning".to_string(),
                ids.clone(),
                format!("Elements {ids:?} share duplicate Mark '{mark}'"),
            ));
        }
    }

    // (c) Linked model Copy/Monitor level drift > 5mm
    let host_levels: BTreeMap<String, f64> = w.levels.iter().map(|l| (l.name.to_ascii_lowercase(), ft_to_m(l.elevation_feet))).collect();
    for link in cat.linked_models.values() {
        for ml in &link.monitored_levels {
            if let Some(&host_elev) = host_levels.get(&ml.level_name.to_ascii_lowercase()) {
                let delta = (ml.elevation_m - host_elev).abs();
                if delta > LINK_DRIFT_TOL_M {
                    raw.push((
                        format!("link-drift-{}-{}", link.id, ml.level_name.to_ascii_lowercase().replace(' ', "_")),
                        "linked_model_level_drift".to_string(),
                        "critical".to_string(),
                        vec![],
                        format!("Linked model '{}' level '{}' drifted {:.1} mm from host", link.name, ml.level_name, delta * 1000.0),
                    ));
                }
            }
        }
    }

    // (d) NEC 80% overloaded electrical circuits
    for c in &w.electrical_circuit_loads {
        let denom = if c.phases == 3 { c.voltage_v * 3.0_f64.sqrt() } else { c.voltage_v };
        if denom > 0.0 {
            let amps = (c.apparent_load_va * c.demand_factor) / denom;
            if amps > c.breaker_rating_a * 0.80 {
                raw.push((
                    format!("nec-overload-{}", c.id),
                    "overloaded_electrical_circuit".to_string(),
                    "critical".to_string(),
                    vec![c.id],
                    format!(
                        "Circuit '{}' on panel '{}' draws {:.1} A (> 80% of {:.0} A breaker)",
                        c.circuit_number, c.panel_name, amps, c.breaker_rating_a
                    ),
                ));
            }
        }
    }

    let mut seen_keys = BTreeSet::new();
    let mut warnings = Vec::with_capacity(raw.len());
    let mut unresolved_count = 0usize;
    let mut acknowledged_count = 0usize;
    let mut resolved_count = 0usize;
    let mut critical_count = 0usize;

    for (key, code, severity, element_ids, message) in raw {
        if !seen_keys.insert(key.clone()) {
            continue;
        }
        let (status, resolution_note) = if let Some(res) = cat.warning_resolutions.get(&key) {
            (res.status.clone(), res.resolution_note.clone())
        } else {
            ("unresolved".to_string(), String::new())
        };
        match status.as_str() {
            "resolved" => resolved_count += 1,
            "acknowledged" => acknowledged_count += 1,
            _ => unresolved_count += 1,
        }
        if severity == "critical" && status != "resolved" {
            critical_count += 1;
        }
        warnings.push(StudioModelWarningRow { warning_key: key, code, severity, element_ids, message, status, resolution_note });
    }

    StudioModelWarningsSummary {
        total_warnings: warnings.len(),
        warnings,
        unresolved_count,
        acknowledged_count,
        resolved_count,
        critical_count,
    }
}

pub(crate) fn get_studio_model_warnings_inner(state: &StudioState) -> Result<StudioModelWarningsSummary, (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    Ok(build_model_warnings_summary(&w, &cat))
}

pub(crate) fn update_studio_model_warning_inner(
    state: &StudioState,
    actor: &str,
    req: UpdateModelWarningRequest,
) -> Result<StudioModelWarningMutationResponse, (StatusCode, String)> {
    let warning_key = check_clean_label("warning_key", &req.warning_key, 128)?;
    let status = req.status.trim().to_ascii_lowercase();
    if !matches!(status.as_str(), "unresolved" | "acknowledged" | "resolved") {
        return Err((StatusCode::BAD_REQUEST, "status must be 'unresolved', 'acknowledged', or 'resolved'".to_string()));
    }
    let resolution_note = match req.resolution_note.as_deref() {
        Some(n) => check_optional_printable("resolution_note", n, 512)?,
        None => String::new(),
    };

    let target_workset: &'static str = if warning_key.starts_with("nec-overload-") { "MEP" } else { "Architecture" };
    ensure_workset_not_locked_by_other(state, actor, target_workset)?;

    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut history = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let current_scan = build_model_warnings_summary(&w, &cat);
    if !current_scan.warnings.iter().any(|row| row.warning_key == warning_key) {
        return Err((StatusCode::BAD_REQUEST, format!("warning_key '{warning_key}' does not match any active model warning")));
    }

    if !cat.warning_resolutions.contains_key(&warning_key) && cat.warning_resolutions.len() >= MAX_WARNING_RESOLUTIONS {
        return Err((StatusCode::BAD_REQUEST, format!("warning resolution limit ({MAX_WARNING_RESOLUTIONS}) reached")));
    }

    let after = WarningResolutionSpec { warning_key: warning_key.clone(), status, resolution_note, updated_by: actor.to_string() };
    let before = cat.warning_resolutions.insert(warning_key.clone(), after.clone());
    history.push_undo(StudioCommand::ModelWarningStatusSet { warning_key: warning_key.clone(), workset: target_workset, before, after });

    let summary = build_model_warnings_summary(&w, &cat);
    let undo_depth = history.undo_stack.len();
    Ok(StudioModelWarningMutationResponse { warning_key, summary, undo_depth })
}

pub(crate) async fn get_studio_model_warnings(State(state): State<StudioState>, headers: HeaderMap) -> Response {
    if let Err((st, msg)) = require_studio_role(&state, &headers, Role::Viewer) {
        return (st, msg).into_response();
    }
    match get_studio_model_warnings_inner(&state) {
        Ok(summary) => (StatusCode::OK, Json(summary)).into_response(),
        Err((st, msg)) => (st, msg).into_response(),
    }
}

pub(crate) async fn update_studio_model_warning(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<UpdateModelWarningRequest>,
) -> Response {
    let principal = match require_studio_role(&state, &headers, Role::Editor) {
        Ok(p) => p,
        Err((st, msg)) => return (st, msg).into_response(),
    };
    match update_studio_model_warning_inner(&state, &principal.user, req) {
        Ok(resp) => (StatusCode::CREATED, Json(resp)).into_response(),
        Err((st, msg)) => (st, msg).into_response(),
    }
}

// =========================================================================
// 4. Structural Member Code Check API (ACI 318-19 / Eurocode 2)
// =========================================================================

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StructuralCodeCheckRequest {
    #[serde(default)]
    pub design_code: Option<String>,
    #[serde(default)]
    pub include_markdown: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioStructuralCodeCheckResponse {
    pub design_code: String,
    pub report: StructuralCodeReport,
    pub compliant: bool,
    pub markdown: Option<String>,
}

pub(crate) fn run_studio_structural_code_check_inner(
    state: &StudioState,
    req: StructuralCodeCheckRequest,
) -> Result<StudioStructuralCodeCheckResponse, (StatusCode, String)> {
    let code_str = req.design_code.as_deref().unwrap_or("both").trim().to_ascii_lowercase();
    let code = match code_str.as_str() {
        "ec2" | "eurocode" | "eurocode2" | "en1992" => DesignCode::Eurocode2,
        "aci" | "aci318" | "aci318-19" => DesignCode::Aci318_19,
        "both" | "" => DesignCode::Both,
        other => {
            return Err((StatusCode::BAD_REQUEST, format!("unsupported design_code '{other}' (expected ec2, aci318, or both)")));
        }
    };

    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let bim = rvt_writer_to_bim_model(&w);
    drop(w);

    let report = check_model_structural_codes(&bim, code);
    let compliant = report.total_fail == 0;
    let markdown = req.include_markdown.then(|| structural_report_to_markdown(&report));
    Ok(StudioStructuralCodeCheckResponse { design_code: format!("{code:?}"), report, compliant, markdown })
}

pub(crate) async fn get_studio_structural_code_check(State(state): State<StudioState>, headers: HeaderMap) -> Response {
    if let Err((st, msg)) = require_studio_role(&state, &headers, Role::Viewer) {
        return (st, msg).into_response();
    }
    match run_studio_structural_code_check_inner(&state, StructuralCodeCheckRequest::default()) {
        Ok(resp) => (StatusCode::OK, Json(resp)).into_response(),
        Err((st, msg)) => (st, msg).into_response(),
    }
}

pub(crate) async fn post_studio_structural_code_check(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<StructuralCodeCheckRequest>,
) -> Response {
    if let Err((st, msg)) = require_studio_role(&state, &headers, Role::Viewer) {
        return (st, msg).into_response();
    }
    match run_studio_structural_code_check_inner(&state, req) {
        Ok(resp) => (StatusCode::OK, Json(resp)).into_response(),
        Err((st, msg)) => (st, msg).into_response(),
    }
}
